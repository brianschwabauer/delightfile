//! The list under `Go to:`: the folders the path being typed could go on to.
//!
//! Typing `/home/me/` lists the folders in `/home/me`, and `/home/me/Do` the
//! ones of them that start with `Do`. It is a list of what is there rather
//! than of what was visited (`Z` is that), and of folders only, because a
//! folder is what a path goes on through.
//!
//! **The lit row is what `Enter` goes to**, and a row is only lit when it is a
//! better answer than the text. `Do` names nothing, so the first folder that
//! starts with it is lit and `Enter` takes it. `/home/me/` and a name typed
//! out in full are places of their own, so nothing is lit and `Enter` goes
//! where the text says, as it always has. `↑` and `↓` light a row whatever the
//! text says. `Tab` writes the lit row, or the first, into the field with a
//! separator after it, so the folders inside it are listed next.
//!
//! The list is about the last part of the path, so it is up only while the
//! caret is at the end of the line with nothing selected. The prompt opens
//! with the whole path selected, so it opens with no list.
//!
//! The folder is read on a thread of its own. The window's [`Scanner`] would
//! not do: a second scan of a folder cancels the first, and the folder being
//! typed about is often the one a pane is still reading. A read answers for
//! one folder, and a folder is read once however many letters are typed about
//! what is in it.
//!
//! [`Scanner`]: df_core::fs::Scanner

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use df_core::fs::natural_cmp;
use df_core::input::InputBuffer;

use crate::chrome::{CARD_PAD, CARD_ROW, CARD_ROW_RADIUS, FONT, PAD_X};
use crate::hover::{pressed_rect, Hovers};
use crate::ripple::Ripples;
use crate::scrollbar::{Linger, Surface};
use crate::ui::{Control, Painting};

/// How many rows the list shows before it scrolls. At most: a window too
/// short for that many under the top row gets as many as fit.
pub const ROWS: usize = 10;
const WIDTH: f32 = 320.0;
/// How far under the top row the card hangs: what the tray and the menus
/// leave under what they drop out of.
const HANG: f32 = 4.0;
/// The gap between the card and the window's edges.
const MARGIN: f32 = 10.0;

/// One name in the folder being typed about.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Child {
    name: String,
    /// `name` in lower case, which is how what was typed is matched.
    folded: String,
    path: PathBuf,
    is_dir: bool,
    is_hidden: bool,
}

/// The folder being typed about, and what is in it once it has been read.
struct Folder {
    dir: PathBuf,
    /// Empty until the read lands, and for a folder that could not be read:
    /// `Enter` is what says a path is wrong, and half a path usually is.
    children: Vec<Child>,
    reading: Option<Receiver<Vec<Child>>>,
}

/// Where the list is, this frame.
#[derive(Debug, Clone, PartialEq)]
pub struct Geometry {
    pub card: egui::Rect,
    pub rows: Vec<egui::Rect>,
    /// The band the list's bar is pointed at by, while it is longer than it
    /// shows ([`crate::scrollbar::band`]).
    band: Option<egui::Rect>,
}

impl Geometry {
    /// What `pos` is on: the bar, a row by its place among the rows drawn, or
    /// nothing for the card's own padding.
    pub fn hit(&self, pos: egui::Pos2) -> Option<Control> {
        if self.band.is_some_and(|band| band.contains(pos)) {
            return Some(Control::Bar(crate::scrollbar::Bar::Card(Surface::Paths)));
        }
        self.rows
            .iter()
            .position(|row| row.contains(pos))
            .map(Control::PathRow)
    }
}

/// The list, and what it was worked out from.
#[derive(Default)]
pub struct PathMenu {
    /// The line the rows answer, or `None` while the caret is not at its end.
    line: Option<String>,
    /// Whether hidden folders are listed before a `.` is typed.
    hidden: bool,
    folder: Option<Folder>,
    /// The folders that fit what was typed, as places in the children.
    rows: Vec<usize>,
    /// The lit row: what `Enter` goes to instead of the text.
    cursor: Option<usize>,
    /// The first row drawn.
    first: usize,
    /// The part of a row the wheel has rolled and not spent.
    carry: f32,
    bar: Linger,
    /// Where the list was measured this frame; `None` while it is not up.
    geometry: Option<Geometry>,
}

/// A line split where its last part starts: what is before it, separator and
/// all, and the part itself.
fn split(line: &str) -> (&str, &str) {
    let at = line
        .char_indices()
        .rev()
        .find(|(_, c)| std::path::is_separator(*c))
        .map_or(0, |(at, c)| at + c.len_utf8());
    line.split_at(at)
}

/// The line the list can be about: the whole of it, with the caret at its end
/// and nothing selected.
fn completable(buffer: &InputBuffer) -> Option<&str> {
    let text = buffer.text();
    let at_end = buffer.cursor_byte() == text.len() && buffer.selection().is_none();
    (at_end && !text.trim().is_empty()).then_some(text)
}

/// Every name in `dir`. Only a folder, or a link to one, is asked anything
/// more than its name and kind, so a long folder on a slow disk is one read
/// and not a `stat` per file.
fn read(dir: &Path) -> Vec<Child> {
    let Ok(reader) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut children: Vec<Child> = reader
        .flatten()
        .map(|item| {
            let name = item.file_name();
            let path = item.path();
            let is_dir = item.file_type().is_ok_and(|kind| {
                kind.is_dir()
                    || (kind.is_symlink() && std::fs::metadata(&path).is_ok_and(|m| m.is_dir()))
            });
            let is_hidden = is_dir
                && item
                    .metadata()
                    .is_ok_and(|meta| df_core::platform::meta::is_hidden(OsStr::new(&name), &meta));
            let name = name.to_string_lossy().into_owned();
            Child {
                folded: name.to_lowercase(),
                name,
                path,
                is_dir,
                is_hidden,
            }
        })
        .collect();
    children.sort_by(|a, b| natural_cmp(&a.name, &b.name, false));
    children
}

impl PathMenu {
    /// Bring the list up to date with the field. `folder_of` is the folder
    /// the first part of the line names, or `None` for a line that is not
    /// about this disk. `wake` is rung when a read it starts has landed.
    ///
    /// Asked at every key and once a frame, and does nothing while the line
    /// is the one it last answered.
    pub fn sync(
        &mut self,
        buffer: &InputBuffer,
        hidden: bool,
        folder_of: impl FnOnce(&str) -> Option<PathBuf>,
        wake: impl FnOnce() + Send + 'static,
    ) {
        self.poll();
        let line = completable(buffer);
        if line == self.line.as_deref() && hidden == self.hidden {
            return;
        }
        self.line = line.map(str::to_string);
        self.hidden = hidden;
        if let Some(line) = line {
            match folder_of(split(line).0) {
                Some(dir) if self.folder.as_ref().is_some_and(|f| f.dir == dir) => {}
                Some(dir) => self.folder = Some(Folder::open(dir, wake)),
                None => self.folder = None,
            }
        }
        self.list();
    }

    /// Take the read that has landed, if one has. Returns whether it did, so
    /// the window repaints.
    pub fn poll(&mut self) -> bool {
        let Some(folder) = &mut self.folder else {
            return false;
        };
        let Some(reading) = &folder.reading else {
            return false;
        };
        match reading.try_recv() {
            Ok(children) => {
                folder.children = children;
                folder.reading = None;
                self.list();
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                folder.reading = None;
                false
            }
        }
    }

    /// Work the rows out again, from the top, with the first lit if `Enter`
    /// should take it (see the module's header).
    fn list(&mut self) {
        self.rows.clear();
        self.cursor = None;
        self.first = 0;
        self.carry = 0.0;
        self.bar = Linger::default();
        let (Some(line), Some(folder)) = (&self.line, &self.folder) else {
            return;
        };
        let (base, part) = split(line);
        // What a paste brought in front of a path is not part of a name.
        let part = if base.is_empty() {
            part.trim_start()
        } else {
            part
        };
        let folded = part.to_lowercase();
        let hidden = self.hidden || part.starts_with('.');
        self.rows = folder
            .children
            .iter()
            .enumerate()
            .filter(|(_, child)| {
                child.is_dir && (hidden || !child.is_hidden) && child.folded.starts_with(&folded)
            })
            .map(|(at, _)| at)
            .collect();
        // Places with no name in the folder: here, up, and home.
        let place = matches!(part, "" | "." | "..") || (base.is_empty() && part == "~");
        let named = place || folder.children.iter().any(|child| child.name == part);
        if !named && !self.rows.is_empty() {
            self.cursor = Some(0);
        }
    }

    fn child(&self, row: usize) -> Option<&Child> {
        self.folder.as_ref()?.children.get(*self.rows.get(row)?)
    }

    /// The folder the lit row names, which `Enter` goes to.
    pub fn chosen(&self) -> Option<&Path> {
        self.child(self.cursor?).map(|child| child.path.as_path())
    }

    /// A press on the row drawn at `offset`: it is the lit one.
    pub fn light(&mut self, offset: usize) {
        let row = self.first + offset;
        if row < self.rows.len() {
            self.cursor = Some(row);
        }
    }

    /// `↓`, or `↑` for `up`: light the next row, round past either end, and
    /// bring it into view. The first press lights the end it came in by.
    pub fn step(&mut self, up: bool) {
        let count = self.rows.len();
        if count == 0 {
            return;
        }
        let row = match (self.cursor, up) {
            (None, false) => 0,
            (None, true) => count - 1,
            (Some(row), false) => (row + 1) % count,
            (Some(row), true) => (row + count - 1) % count,
        };
        self.cursor = Some(row);
        let shown = self.shown();
        self.first = self.first.clamp((row + 1).saturating_sub(shown), row);
    }

    /// `Tab`: put the lit row, or the first, in place of the line's last part,
    /// with a separator after it — the one the line already uses, where a
    /// platform has two.
    pub fn complete(&self, buffer: &mut InputBuffer) {
        let (Some(line), Some(child)) = (&self.line, self.child(self.cursor.unwrap_or(0))) else {
            return;
        };
        let (base, _) = split(line);
        let separator = base
            .chars()
            .next_back()
            .unwrap_or(std::path::MAIN_SEPARATOR);
        let (from, to) = (base.chars().count(), line.chars().count());
        buffer.set_selection(from, to);
        buffer.insert_text(&format!("{}{separator}", child.name));
    }

    /// The char the line's last part starts at, which the card hangs under,
    /// while there is anything to list.
    pub fn anchor(&self) -> Option<usize> {
        let line = self.line.as_ref().filter(|_| !self.rows.is_empty())?;
        Some(split(line).0.chars().count())
    }

    /// Measure the card, hung from `row` (the top row) with its names under
    /// `x`, where the part of the path they would finish starts. `None` takes
    /// it down.
    pub fn measure(&mut self, area: egui::Rect, row: egui::Rect, x: Option<f32>) {
        self.geometry = x.map(|x| {
            let fit = fit(area, row).min(self.rows.len());
            self.first = self.first.min(self.rows.len() - fit);
            geometry(area, row, x, fit, self.rows.len())
        });
    }

    pub fn geometry(&self) -> Option<&Geometry> {
        self.geometry.as_ref()
    }

    fn shown(&self) -> usize {
        self.geometry
            .as_ref()
            .map_or(ROWS, |geometry| geometry.rows.len())
            .max(1)
    }

    // ── Scrolling ───────────────────────────────────────────────────────────

    /// A wheel roll over the card, in whole rows ([`crate::mouse::roll`]).
    pub fn wheel(&mut self, points: f32) {
        let rows = crate::mouse::wheel_rows(points, CARD_ROW);
        let last = self.rows.len().saturating_sub(self.shown());
        self.first = crate::mouse::roll(self.first, last, &mut self.carry, rows);
    }

    /// The bar's thumb or track put the list at `first`.
    pub fn scroll_to(&mut self, first: usize) -> bool {
        let last = self.rows.len().saturating_sub(self.shown());
        let before = std::mem::replace(&mut self.first, first.min(last));
        before != self.first
    }

    pub fn bar(&self) -> Option<crate::scrollbar::Geometry> {
        let geometry = self.geometry.as_ref()?;
        crate::scrollbar::card(
            geometry.card,
            body(&geometry.rows)?,
            self.first as f32,
            geometry.rows.len() as f32,
            self.rows.len() as f32,
        )
    }

    pub fn saw(&mut self, now: std::time::Instant) {
        self.bar.saw(self.first as f32, now);
    }

    pub fn scrolled_at(&self) -> Option<std::time::Instant> {
        self.bar.scrolled_at()
    }

    pub fn let_go(&mut self, now: std::time::Instant) {
        self.bar.let_go(now);
    }

    /// The names listed, and the lit one.
    #[cfg(test)]
    pub fn listed(&self) -> (Vec<&str>, Option<&str>) {
        let name = |row| self.child(row).map(|child| child.name.as_str());
        (
            (0..self.rows.len()).filter_map(name).collect(),
            self.cursor.and_then(name),
        )
    }

    /// Whether a folder is still being read.
    #[cfg(test)]
    pub fn reading(&self) -> bool {
        self.folder.as_ref().is_some_and(|f| f.reading.is_some())
    }
}

impl Folder {
    /// Start reading `dir`. The thread is let go of: a folder on a mount that
    /// has stopped answering must not hold up the next one typed, or the quit.
    fn open(dir: PathBuf, wake: impl FnOnce() + Send + 'static) -> Folder {
        let (send, receive) = std::sync::mpsc::channel();
        let at = dir.clone();
        let spawned = std::thread::Builder::new()
            .name("df-pathmenu".to_string())
            .spawn(move || {
                // Nobody listening is the field having moved on.
                if send.send(read(&at)).is_ok() {
                    wake();
                }
            });
        if let Err(e) = &spawned {
            log::warn!("no list under the path: {e}");
        }
        Folder {
            dir,
            children: Vec::new(),
            reading: spawned.is_ok().then_some(receive),
        }
    }
}

/// How many rows there is room for under `row`: [`ROWS`], or as many as fit
/// above the window's foot, and never none.
fn fit(area: egui::Rect, row: egui::Rect) -> usize {
    let room = area.bottom() - MARGIN - (row.bottom() + HANG + CARD_PAD * 2.0);
    ((room.max(0.0) / CARD_ROW).floor() as usize).clamp(1, ROWS)
}

/// The rows as one rect.
fn body(rows: &[egui::Rect]) -> Option<egui::Rect> {
    let (top, bottom) = (rows.first()?, rows.last()?);
    Some(egui::Rect::from_min_max(top.min, bottom.max))
}

/// The card, `shown` rows of `total`, with its names' left edge under `x` and
/// the whole of it inside the window.
fn geometry(area: egui::Rect, row: egui::Rect, x: f32, shown: usize, total: usize) -> Geometry {
    let width = WIDTH.min(area.width() - MARGIN * 2.0).max(0.0);
    let lowest = area.left() + MARGIN;
    let highest = (area.right() - MARGIN - width).max(lowest);
    let left = (x - CARD_PAD - PAD_X).clamp(lowest, highest);
    let card = egui::Rect::from_min_size(
        egui::pos2(left, row.bottom() + HANG),
        egui::vec2(width, CARD_PAD * 2.0 + shown as f32 * CARD_ROW),
    );
    let rows: Vec<egui::Rect> = (0..shown)
        .map(|at| {
            egui::Rect::from_min_size(
                card.min + egui::vec2(CARD_PAD, CARD_PAD + at as f32 * CARD_ROW),
                egui::vec2((width - CARD_PAD * 2.0).max(0.0), CARD_ROW),
            )
        })
        .collect();
    let band =
        body(&rows).and_then(|body| crate::scrollbar::band(card, body, shown as f32, total as f32));
    Geometry { card, rows, band }
}

pub fn paint(
    paint: &Painting<'_>,
    menu: &PathMenu,
    hovers: &Hovers<Control>,
    ripples: &Ripples<Control>,
) {
    let Some(geometry) = &menu.geometry else {
        return;
    };
    let (painter, palette) = (paint.painter, paint.palette);
    crate::chrome::card(paint, geometry.card, 1.0);
    for (offset, rect) in geometry.rows.iter().enumerate() {
        let row = menu.first + offset;
        let Some(child) = menu.child(row) else {
            break;
        };
        let key = Control::PathRow(offset);
        let lit = menu.cursor == Some(row);
        let hover = hovers.hover(key);
        let rect = pressed_rect(*rect, hovers.press(key));
        if lit || hover > 0.0 {
            let ground = if lit { palette.surface1 } else { palette.crust };
            let fill = crate::theme::mix(ground, palette.surface0, hover);
            painter.rect_filled(rect, CARD_ROW_RADIUS, fill);
        }
        let inside = painter.with_clip_rect(rect);
        for splash in ripples.splashes(key, paint.now) {
            inside.circle_filled(
                splash.center,
                splash.radius,
                crate::theme::splash(palette, splash.alpha),
            );
        }
        // Blue, as a folder's name is in the panes and the finder.
        crate::chrome::truncated_in(
            &inside,
            egui::pos2(rect.left() + PAD_X, rect.center().y),
            &child.name,
            crate::theme::ink(palette, palette.blue),
            (rect.width() - PAD_X * 2.0).max(0.0),
            egui::FontId::proportional(FONT),
        );
    }
    if let Some(bar) = menu.bar() {
        crate::scrollbar::paint_card(paint, &bar, Surface::Paths, hovers, menu.scrolled_at(), 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))
    }

    fn top_row() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(8.0, 8.0), egui::vec2(984.0, 32.0))
    }

    #[test]
    fn a_line_is_split_at_its_last_separator() {
        assert_eq!(split("/home/me/Do"), ("/home/me/", "Do"));
        assert_eq!(split("/home/me/"), ("/home/me/", ""));
        assert_eq!(split("Do"), ("", "Do"));
        assert_eq!(split("/é/日本"), ("/é/", "日本"));
        if cfg!(windows) {
            assert_eq!(split(r"C:\Users/me\Do"), (r"C:\Users/me\", "Do"));
        }
    }

    /// Only with the caret at the end of the line and nothing selected.
    #[test]
    fn the_list_is_about_the_end_of_the_line() {
        let mut buffer = InputBuffer::new("/home/me", 8);
        assert_eq!(completable(&buffer), Some("/home/me"));
        buffer.set_selection(0, 8);
        assert_eq!(completable(&buffer), None, "opened, and not typed in");
        buffer.move_to(3, false);
        assert_eq!(completable(&buffer), None);
        assert_eq!(completable(&InputBuffer::new("  ", 2)), None);
    }

    /// The card hangs under the top row with its names under the part they
    /// would finish, and stays inside the window at either edge, in a narrow
    /// one and in a short one.
    #[test]
    fn the_card_hangs_under_the_part_it_finishes_and_stays_in_the_window() {
        let g = geometry(area(), top_row(), 300.0, 4, 4);
        assert_eq!(g.rows[0].left() + PAD_X, 300.0);
        assert!(g.card.top() > top_row().bottom());
        assert!(g.rows.iter().all(|row| g.card.contains_rect(*row)));
        assert_eq!(g.band, None, "everything is shown");
        assert_eq!(g.hit(g.rows[2].center()), Some(Control::PathRow(2)));
        assert_eq!(g.hit(g.card.min + egui::vec2(2.0, 2.0)), None);

        for x in [-400.0, 990.0] {
            let card = geometry(area(), top_row(), x, 4, 4).card;
            assert!(area().contains_rect(card), "{x}: {card:?}");
        }
        let small = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(220.0, 150.0));
        let shown = fit(small, top_row());
        assert!((1..ROWS).contains(&shown), "{shown}");
        let g = geometry(small, top_row(), 100.0, shown, 50);
        assert!(small.contains_rect(g.card), "{:?}", g.card);
        assert!(g.band.is_some_and(|band| g.card.contains_rect(band)));
    }
}
