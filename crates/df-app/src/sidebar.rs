//! The left pane's places: home and its folders, the trash, what has been
//! pinned, and the drives. Where a person who has never pressed a key here
//! finds their way about, and what a dragged file can be dropped on from
//! anywhere.
//!
//! Every other file manager has this column, and this one had the folder
//! above the one on screen there instead: useful to a hand that moves through
//! folders with the arrows, and a list of strangers to everybody else. That
//! pane is still here, a `[mgr] sidebar = "parent"` or a click in the View
//! menu away.
//!
//! This file is the list and its geometry and its paint. What fills it, and
//! what a click on it does, are [`crate::app`]'s (`app/sidebar.rs`).

use std::path::PathBuf;

use df_core::path::UserFolder;

use crate::hover::{pressed_rect, Hovers};
use crate::icons::{self, Icon};
use crate::marks::Mark;
use crate::ripple::Ripples;
use crate::theme::{mix, Palette};
use crate::ui::{Control, Painting, Scale, ROW_PAD_X, ROW_RADIUS};

/// How big the column is drawn, whatever step the list beside it is at. It is
/// the one part of the window that is always the same, and names that grew and
/// were cut short because somebody asked for a grid of pictures would not be.
fn scale() -> Scale {
    Scale::new(df_core::config::ViewScale::Comfortable)
}

/// The least a row is tall: a target the hand need not aim at.
const ROW_MIN: f32 = 26.0;

/// A heading's text, and the band it stands in. The band is a row's height
/// with the text at its foot, so the air above a group is the heading's own.
const HEADING_FONT: f32 = 12.0;
const HEADING_HEIGHT: f32 = 30.0;

/// The eject button's side.
const EJECT: f32 = 24.0;

/// What a row stands for, which is what its icon is drawn from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Home,
    User(UserFolder),
    Trash,
    /// A folder put on the list by hand.
    Folder,
    /// One on another machine.
    Server,
    Drive {
        removable: bool,
    },
    Phone,
    Camera,
    Share,
}

/// The groups, top to bottom. The first has no heading: it is the top of the
/// column, and what its rows are is plain from their names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Home,
    Pinned,
    Drives,
}

impl Section {
    fn heading(self) -> Option<&'static str> {
        match self {
            Section::Home => None,
            Section::Pinned => Some("Pinned"),
            Section::Drives => Some("Drives"),
        }
    }
}

/// One row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub section: Section,
    pub kind: Kind,
    pub label: String,
    /// Where it goes: `None` for a drive that has to be mounted first.
    pub target: Option<PathBuf>,
    /// The drive's row on the mount worker's list, for one that is.
    pub device: Option<String>,
    /// Whether it wears the eject button.
    pub eject: bool,
    /// Something is being done to it: `mounting…`.
    pub busy: Option<&'static str>,
}

/// One row as it was laid out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Row {
    pub rect: egui::Rect,
    pub eject: Option<egui::Rect>,
}

/// The column as it was laid out this frame. The rows are index for index the
/// items it was asked about.
#[derive(Debug, Clone, PartialEq)]
pub struct Geometry {
    pub content: egui::Rect,
    pub rows: Vec<Row>,
    pub headings: Vec<(Section, egui::Rect)>,
    /// How far the column can scroll before its last row is at the foot.
    pub travel: f32,
}

impl Geometry {
    /// Nowhere: a folded pane, or one that shows the parent folder.
    pub fn nowhere() -> Geometry {
        Geometry {
            content: egui::Rect::NOTHING,
            rows: Vec::new(),
            headings: Vec::new(),
            travel: 0.0,
        }
    }

    /// How many rows are whole on screen: what a page of the column is.
    pub fn page(&self) -> usize {
        // Half a point of slack for a row that ends on the edge, whose sums
        // need not come out even.
        let shown = self.content.y_range().expand(0.5);
        self.rows
            .iter()
            .filter(|row| shown.contains(row.rect.top()) && shown.contains(row.rect.bottom()))
            .count()
    }

    /// The row under a point, and whether it is on the row's eject button.
    pub fn at(&self, at: egui::Pos2) -> Option<(usize, bool)> {
        if !self.content.contains(at) {
            return None;
        }
        self.rows
            .iter()
            .position(|row| row.rect.contains(at))
            .map(|index| {
                let eject = self.rows[index].eject;
                (index, eject.is_some_and(|rect| rect.contains(at)))
            })
    }
}

/// Lay the column out in `pane`, `scroll` points down it.
pub fn geometry(pane: egui::Rect, items: &[Item], scroll: f32) -> Geometry {
    if !pane.is_positive() {
        return Geometry::nowhere();
    }
    let content = crate::ui::content_rect(pane);
    let height = scale().row_height.max(ROW_MIN);
    let headed = |index: usize| {
        let section = items[index].section;
        (index == 0 || items[index - 1].section != section)
            .then_some(section)
            .filter(|section| section.heading().is_some())
    };
    let total: f32 = (0..items.len())
        .map(|index| height + headed(index).map_or(0.0, |_| HEADING_HEIGHT))
        .sum();
    let travel = (total - content.height()).max(0.0);
    let mut y = content.top() - scroll.clamp(0.0, travel);
    let mut rows = Vec::with_capacity(items.len());
    let mut headings = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if let Some(section) = headed(index) {
            headings.push((
                section,
                egui::Rect::from_min_size(
                    egui::pos2(content.left(), y),
                    egui::vec2(content.width(), HEADING_HEIGHT),
                ),
            ));
            y += HEADING_HEIGHT;
        }
        let rect = egui::Rect::from_min_size(
            egui::pos2(content.left(), y),
            egui::vec2(content.width(), height),
        );
        y += height;
        let inset = (height - EJECT) / 2.0;
        rows.push(Row {
            rect,
            eject: item.eject.then(|| {
                egui::Rect::from_min_size(
                    egui::pos2(rect.right() - inset - EJECT, rect.top() + inset),
                    egui::vec2(EJECT, EJECT),
                )
            }),
        });
    }
    Geometry {
        content,
        rows,
        headings,
        travel,
    }
}

/// A row's picture. One ink for all of them, unlike the list's: the colors
/// there say what kind of file each row is, and these are all places.
fn icon(kind: Kind, color: egui::Color32) -> Icon {
    let (glyph, mark) = match kind {
        Kind::Home => ('\u{f015}', Mark::Home), // nf-fa-home
        Kind::User(UserFolder::Desktop) => ('\u{f108}', Mark::Desktop), // nf-fa-desktop
        Kind::User(UserFolder::Documents) => ('\u{f0f6}', Mark::File), // nf-fa-file_text_o
        Kind::User(UserFolder::Downloads) => ('\u{f019}', Mark::Download), // nf-fa-download
        Kind::User(UserFolder::Music) => ('\u{f001}', Mark::Music), // nf-fa-music
        Kind::User(UserFolder::Pictures) => ('\u{f03e}', Mark::Picture), // nf-fa-picture_o
        Kind::User(UserFolder::Videos) => ('\u{f008}', Mark::Film), // nf-fa-film
        Kind::Trash => ('\u{f014}', Mark::Trash), // nf-fa-trash_o
        Kind::Folder => ('\u{f07b}', Mark::Folder), // nf-fa-folder
        Kind::Server | Kind::Share => ('\u{f233}', Mark::Server), // nf-fa-server
        Kind::Drive { removable: true } => ('\u{f287}', Mark::Usb), // nf-fa-usb
        Kind::Drive { removable: false } => ('\u{f0a0}', Mark::Drive), // nf-fa-hdd_o
        Kind::Phone => ('\u{f10b}', Mark::Phone), // nf-fa-mobile
        Kind::Camera => ('\u{f030}', Mark::Camera), // nf-fa-camera
    };
    Icon { glyph, color, mark }
}

/// The ink a heading and a busy row's note are set in.
fn quiet(palette: &Palette) -> egui::Color32 {
    crate::theme::quiet_on(palette, palette.mantle)
}

/// Where a row's name starts and has to stop.
fn name_span(rect: egui::Rect, eject: Option<egui::Rect>, scale: Scale) -> (f32, f32) {
    (
        rect.left() + ROW_PAD_X + scale.icon_column + 3.0,
        eject.map_or(rect.right() - ROW_PAD_X, |rect| rect.left() - 2.0),
    )
}

/// The least air between a key cap and the row's edge, and the name after it.
const KEY_INSET: f32 = 4.0;

/// How far right of the icons' middle a cap stands: a glyph's ink sits that far
/// over in its box, and the caps and the icons are one column to the eye.
const KEY_NUDGE: f32 = 2.0;

/// Whether a row's name is longer than the column lets it be.
pub fn cut_short(painter: &egui::Painter, row: &Row, item: &Item) -> bool {
    let scale = scale();
    let (left, right) = name_span(row.rect, row.eject, scale);
    let font = egui::FontId::proportional(scale.font);
    let galley = painter.layout_no_wrap(item.label.clone(), font, egui::Color32::WHITE);
    galley.size().x > right - left
}

/// How far the plate of the folder on screen goes towards the list's cursor,
/// and how far a hovered place goes towards the list's own hover.
///
/// Three loudnesses, in the order they matter. The keys act on the row in the
/// list, so its cursor is the brightest; where the window is comes next; and a
/// place the pointer is only passing over never outshines the one that is open.
const HERE_FILL: f32 = 0.7;
const HOVER_FILL: f32 = 0.6;

/// [`HERE_FILL`] while the arrows are walking the column: the row they are on
/// is the cursor then, and the open folder steps back from it.
const HERE_FILL_WALKED: f32 = 0.3;

/// What the rows say this frame besides what they are.
pub struct State<'a> {
    /// The row for the folder on screen, if it is one of them.
    pub here: Option<usize>,
    /// The row the arrows are on, while they are walking the column.
    pub walk: Option<usize>,
    /// The key that goes to each row, index for index, and how much of the
    /// caps is showing.
    pub keys: &'a [Option<String>],
    pub keys_alpha: f32,
    /// The place something has just been dropped into, and how big its icon is
    /// drawn while it takes it ([`crate::dnd::Bounce`]).
    pub bump: Option<(&'a std::path::Path, f32)>,
}

/// Draw the column.
pub fn paint(
    paint: &Painting<'_>,
    geometry: &Geometry,
    items: &[Item],
    state: &State<'_>,
    hovers: &Hovers<Control>,
    ripples: &Ripples<Control>,
) {
    let palette = paint.palette;
    let scale = scale();
    let painter = paint.painter.with_clip_rect(geometry.content);
    for (section, rect) in &geometry.headings {
        crate::chrome::truncated_in(
            &painter,
            // Over the icons' left edge, which stand in a column a little in
            // from the row's own.
            egui::pos2(
                rect.left() + ROW_PAD_X + scale.icon * 0.15,
                rect.bottom() - HEADING_FONT,
            ),
            section.heading().unwrap_or_default(),
            quiet(palette),
            rect.width() - ROW_PAD_X * 2.0,
            egui::FontId::proportional(HEADING_FONT),
        );
    }
    let icon_font = egui::FontId::new(scale.icon, icons::family());
    for (index, (item, row)) in items.iter().zip(&geometry.rows).enumerate() {
        if !row.rect.intersects(geometry.content) {
            continue;
        }
        let key = Control::Place(index);
        let eject = Control::PlaceEject(index);
        // The pointer on the row's own button is still on the row.
        let hover = hovers.hover(key).max(hovers.hover(eject));
        let on = state.here == Some(index);
        let walked = state.walk == Some(index);
        let ground = palette.mantle;
        let lit = match (walked, on, state.walk) {
            (true, ..) => 1.0,
            (_, true, None) => HERE_FILL,
            (_, true, Some(_)) => HERE_FILL_WALKED,
            _ => 0.0,
        };
        let base = mix(ground, crate::theme::cursor_fill(palette), lit);
        let lift = if on || walked {
            crate::ui::CURSOR_HOVER_LIFT
        } else {
            crate::ui::HOVER_LIFT * HOVER_FILL
        };
        let fill = crate::theme::lift(palette, base, hover * lift);
        let rect = pressed_rect(row.rect, hovers.press(key));
        if fill != ground {
            painter.rect_filled(rect, ROW_RADIUS, fill);
        }
        let inside = painter.with_clip_rect(rect.intersect(geometry.content));
        for splash in ripples.splashes(key, paint.now) {
            inside.circle_filled(
                splash.center,
                splash.radius,
                crate::theme::splash(palette, splash.alpha),
            );
        }
        // A drive that is not mounted is there and is not a place yet.
        let away = item.target.is_none();
        let ink = if on {
            crate::theme::ink(palette, palette.blue)
        } else if away {
            quiet(palette)
        } else {
            palette.subtext0
        };
        // Centered in a column rather than set from its left: a phone is half
        // as wide as a picture, and the names beside them start at one x.
        let middle = egui::pos2(rect.left() + ROW_PAD_X + scale.icon * 0.6, rect.center().y);
        let cap = state.keys.get(index).and_then(Option::as_deref);
        let capped = cap.map_or(0.0, |_| state.keys_alpha);
        let ink = crate::chrome::fade(ink, 1.0 - capped);
        icons::paint_scaled(
            &inside,
            middle,
            egui::Align2::CENTER_CENTER,
            icon(item.kind, ink),
            icon_font.clone(),
            paint.nerd,
            ink,
            state
                .bump
                .filter(|(path, _)| item.target.as_deref() == Some(*path))
                .map_or(1.0, |(_, scale)| scale),
        );
        let (mut left, right) = name_span(rect, row.eject, scale);
        // The key stands where the icon was. At the row's other end it cut
        // `Downloads` short in a column this wide, and left no name at all in
        // a narrow one, just when the names are being read.
        if let Some(key) = cap.filter(|_| capped > 0.0) {
            let font = crate::chrome::key_font(crate::chrome::FONT - 1.0);
            let width = crate::chrome::key_caps_width(&inside, key, &font);
            let from = (middle.x + KEY_NUDGE - width / 2.0).max(rect.left() + KEY_INSET);
            crate::chrome::key_caps(
                &inside,
                from,
                middle.y,
                key,
                font,
                crate::chrome::fade(crate::theme::ink(palette, palette.yellow), capped),
                crate::chrome::key_cap_fill(palette).gamma_multiply(capped),
            );
            // Only a key with a long name (`Space`) reaches the row's.
            left = left.max(from + width + KEY_INSET);
        }
        let text = match item.busy {
            Some(busy) => format!("{} · {busy}", item.label),
            None => item.label.clone(),
        };
        crate::chrome::truncated_in(
            &inside,
            egui::pos2(left, rect.center().y),
            &text,
            if away { quiet(palette) } else { palette.text },
            (right - left).max(0.0),
            egui::FontId::proportional(scale.font),
        );
        if let Some(button) = row.eject {
            crate::chrome::icon_button(
                &Painting {
                    painter: &painter,
                    palette: paint.palette,
                    theme: paint.theme,
                    tags: paint.tags,
                    nerd: paint.nerd,
                    show_symlink: paint.show_symlink,
                    now: paint.now,
                    tips: None,
                    held: None,
                    focus: None,
                },
                button,
                eject,
                crate::chrome::Icon::Eject,
                mix(ground, palette.text, 0.6),
                hovers,
                ripples,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(section: Section, label: &str, eject: bool) -> Item {
        Item {
            section,
            kind: Kind::Folder,
            label: label.to_string(),
            target: Some(PathBuf::from("/srv").join(label)),
            device: None,
            eject,
            busy: None,
        }
    }

    fn items() -> Vec<Item> {
        vec![
            item(Section::Home, "Home", false),
            item(Section::Home, "Trash", false),
            item(Section::Drives, "Stick", true),
        ]
    }

    fn pane(height: f32) -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(8.0, 40.0), egui::vec2(180.0, height))
    }

    /// Rows stack without overlapping, the first group has no heading, and the
    /// eject button has the same air above, below and beside it.
    #[test]
    fn the_rows_stack_under_their_headings() {
        let items = items();
        let geometry = geometry(pane(400.0), &items, 0.0);
        assert_eq!(geometry.rows.len(), 3);
        assert_eq!(geometry.travel, 0.0);
        assert_eq!(geometry.headings.len(), 1, "one heading: Drives");
        assert_eq!(geometry.rows[0].rect.top(), geometry.content.top());
        for row in &geometry.rows {
            assert!(row.rect.height() >= 24.0, "a row the hand has to aim at");
        }
        assert_eq!(geometry.rows[0].rect.bottom(), geometry.rows[1].rect.top());
        assert_eq!(geometry.headings[0].1.bottom(), geometry.rows[2].rect.top());
        let (row, eject) = (geometry.rows[2].rect, geometry.rows[2].eject);
        let eject = eject.expect("a stick can be ejected");
        assert_eq!(row.right() - eject.right(), eject.top() - row.top());
        assert_eq!(geometry.at(eject.center()), Some((2, true)));
        assert_eq!(geometry.at(row.left_center()), Some((2, false)));
        assert_eq!(geometry.at(geometry.headings[0].1.center()), None);
    }

    /// A window too short for the column scrolls it, to its last row and no
    /// further, and what is past the pane's edge is not pointed at.
    #[test]
    fn a_short_pane_scrolls_to_its_last_row() {
        let items = items();
        let short = pane(80.0);
        let top = geometry(short, &items, 0.0);
        assert!(top.travel > 0.0);
        assert_eq!(top.at(top.rows[2].rect.center()), None, "below the pane");
        let end = geometry(short, &items, 10_000.0);
        assert_eq!(end.rows[2].rect.bottom(), end.content.bottom());
    }

    #[test]
    fn a_folded_pane_has_nowhere_to_point() {
        let folded = egui::Rect::from_min_size(egui::pos2(8.0, 40.0), egui::vec2(0.0, 300.0));
        let geometry = geometry(folded, &items(), 0.0);
        assert_eq!(geometry.at(egui::pos2(8.0, 60.0)), None);
    }
}
