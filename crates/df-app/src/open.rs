//! Opening things, and the `;` / `:` shell (PLAN §4.1, §6).
//!
//! Two jobs, one mechanism. An opener rule's `command` and a line typed at the
//! `;` prompt are both **shell snippets with positional parameters** — yazi's
//! `$1` and `$@` — so both are run the same way:
//!
//! ```text
//! $SHELL -c '<snippet>' delightfile <path> <path> …
//! ```
//!
//! The paths go past the shell as *arguments*, never spliced into the string.
//! That is the whole safety story: a file called `; rm -rf ~` is one argument
//! with a semicolon in its name, and no amount of quoting cleverness has to be
//! got right for it to stay that way. `delightfile` is `$0`, which is what the
//! shell puts in an error message, so a failing snippet says which program ran
//! it.
//!
//! How a snippet is run is the platform's ([`crate::platform::open`]): the
//! `$SHELL -c` above on Linux and macOS, with Linux detaching the child
//! through `setsid`. Windows has no shell that reads `"$@"`, so there an
//! opener is an argument list with the paths put in for `$1`, `$@` and
//! `$dir`, a typed line is `cmd`'s, and `builtin:shell-open` is what a
//! double-click in Explorer does (`plans/other-platforms/04-windows.md`
//! W4.3) — which is why the window says whose line it is running
//! ([`Line`]). What is the same everywhere — the opener rules, the picker,
//! the words a toast uses — is this module's, and the calls the window makes
//! are re-exported from here.

use std::path::PathBuf;

pub use crate::platform::open::{
    run_blocking, shell_open, shell_open_with, spawn_detached, INSTALLS_FONTS,
};
use crate::platform::open::{run_typed, spawn_typed};

/// Whose line a command is, which decides how it is run where that differs:
/// an opener's `command` from `delightfile.toml`, or a line typed at the `;`
/// or `:` prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    Opener,
    Typed,
}

/// Told the exit code of a launched program that ended badly, on the thread
/// that saw it.
pub type Failed = Box<dyn FnOnce(i32) + Send>;

/// How soon after starting a program has to end for its failure to be the
/// launch's: long enough for `xdg-open` to look for a program and give up, too
/// short for anyone to have used what opened and closed it.
const LAUNCH: std::time::Duration = std::time::Duration::from_secs(5);

/// See `child` to its end on a thread of its own: collected when it exits, so
/// an editor closed an hour from now leaves no zombie behind, and `failed` told
/// if it was over within [`LAUNCH`] and said so with its exit code.
///
/// Nobody is watching a launched program's output, so without this an opener
/// whose program is missing is a key that does nothing.
pub fn watch(mut child: std::process::Child, failed: Failed) {
    let started = std::time::Instant::now();
    let spawned = std::thread::Builder::new()
        .name("opener-watch".to_string())
        .spawn(move || {
            let Ok(status) = child.wait() else {
                return;
            };
            if !status.success() && started.elapsed() < LAUNCH {
                failed(df_core::platform::process::exit_code(&status));
            }
        });
    if let Err(e) = spawned {
        log::warn!("could not start a thread to watch a launched program: {e}");
    }
}

/// What a toast says of a launch that ended badly: `label` is the opener's name
/// for itself, or the typed line.
pub fn failure_text(label: &str, command: &str, code: i32) -> String {
    // xdg-open's own: 3, no way to open it; 4, the way there was did not work.
    if command.starts_with("xdg-open ") && matches!(code, 3 | 4) {
        return "No program is set to open this kind of file".to_string();
    }
    match code {
        // The shell's own: found but not runnable, and not found.
        126 | 127 => format!("{label}: the program is not installed"),
        code => format!("{label}: exit {code}"),
    }
}

/// The environment variable an opener's program finds the listing in: the path
/// of a file [`write_rows`] wrote.
pub const ROWS_ENV: &str = "DELIGHTFILE_ROWS";

/// Where this process leaves the listing for the programs it opens. One file,
/// written over by the next open: a program that wants it reads it as it
/// starts.
pub fn rows_file() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("delightfile")
        .join(format!("rows-{}", std::process::id()))
}

/// Write `rows` for the program about to be opened, so that a viewer walks the
/// files on screen, in the order they are in: each path ends in a NUL, the one
/// byte no path has in it.
///
/// Written beside and renamed, so a program started by the open before this one
/// reads a whole listing or the other.
pub fn write_rows(rows: &[&std::path::Path], file: &std::path::Path) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(rows.len() * 64);
    for row in rows {
        bytes.extend_from_slice(row.as_os_str().as_encoded_bytes());
        bytes.push(0);
    }
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let beside = file.with_extension("new");
    std::fs::write(&beside, bytes)?;
    std::fs::rename(&beside, file)
}

/// Start `line` over `paths` from `cwd`, and do not wait for it.
pub fn spawn(
    line: Line,
    text: &str,
    paths: &[PathBuf],
    cwd: &std::path::Path,
    failed: Failed,
) -> std::io::Result<()> {
    match line {
        Line::Opener => spawn_detached(text, paths, cwd, None, failed),
        Line::Typed => spawn_typed(text, paths, cwd, failed),
    }
}

/// Run `line` over `paths` from `cwd` to completion: its exit code. Called
/// on a task worker, never on the UI thread.
pub fn run(
    line: Line,
    text: &str,
    paths: &[PathBuf],
    cwd: &std::path::Path,
) -> std::io::Result<i32> {
    match line {
        Line::Opener => run_blocking(text, paths, cwd),
        Line::Typed => run_typed(text, paths, cwd),
    }
}

/// The builtin that is the system's own "open" (`builtin:shell-open`).
pub const SHELL_OPEN_BUILTIN: &str = "shell-open";

/// The builtin that is the system's own "Open with" chooser
/// (`builtin:shell-open-with`, Windows' `SHOpenWithDialog`, W4.41).
pub const SHELL_OPEN_WITH_BUILTIN: &str = "shell-open-with";

/// The builtin that installs a font for this user (`builtin:font-install`):
/// on Windows the shell's own `install` verb, what Explorer's "Install"
/// does (`plans/other-platforms/04-windows.md` W4.43).
pub const FONT_INSTALL_BUILTIN: &str = "font-install";

/// The builtin that prints (`builtin:print`): the print card over the files
/// ([`crate::printcard`]), then each to CUPS as a PDF ([`crate::print`]).
/// Only Linux's table names it, while only Linux prints
/// ([`crate::platform::print::SUPPORTED`]).
pub const PRINT_BUILTIN: &str = "print";

/// What `builtin:font-install` came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontInstall {
    /// The verb ran and the font is in a fonts folder now.
    Installed,
    /// The verb ran and said yes, and the font is not in a fonts folder
    /// `waited` later: the shell's own "replace it?" may still be up, or
    /// the verb did nothing.
    Asked { waited: std::time::Duration },
    /// This Windows has no `install` verb for the file, so it was opened
    /// in its default program, the Font Viewer, instead.
    Previewed,
}

/// `builtin:font-install` on one font, on a task worker: the platform's
/// `install` verb ([`crate::platform::open::install_verb`]), seen through
/// until the font is in a fonts folder ([`crate::platform::fonts::dirs`])
/// under its own file name — [`FontInstall::Installed`] — or the verb is
/// over without it — [`FontInstall::Asked`]; where the file's type has no
/// such verb, its default program, the Font Viewer, instead
/// ([`FontInstall::Previewed`]).
pub fn install_font(path: &std::path::Path) -> std::io::Result<FontInstall> {
    let installed = || {
        path.file_name().is_some_and(|name| {
            crate::platform::fonts::dirs()
                .iter()
                .any(|dir| dir.join(name).is_file())
        })
    };
    let start = std::time::Instant::now();
    if !crate::platform::open::install_verb(path, &installed)? {
        shell_open(path.as_os_str())?;
        return Ok(FontInstall::Previewed);
    }
    Ok(if installed() {
        FontInstall::Installed
    } else {
        FontInstall::Asked {
            waited: start.elapsed(),
        }
    })
}

use df_core::config::{Config, Opener};
use df_core::fs::Entry;

use crate::chrome::{self, CARD_PAD, FONT, PAD_X};
use crate::hover::{pressed_rect, Hovers};
use crate::ripple::Ripples;
use crate::theme::mix;
use crate::ui::{Control, Painting};

/// How a finished blocking command reads in a toast.
pub fn exit_text(snippet: &str, code: i32) -> String {
    let snippet = short(snippet);
    if code == 0 {
        format!("{snippet} — done")
    } else {
        format!("{snippet} — exit {code}")
    }
}

/// A snippet, cut to something that fits on one line of chrome.
pub fn short(snippet: &str) -> String {
    const MAX: usize = 42;
    let one_line: String = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= MAX {
        return one_line;
    }
    let cut: String = one_line.chars().take(MAX - 1).collect();
    format!("{cut}…")
}

// ── Opener rules (PLAN §6) ──────────────────────────────────────────────────

/// One way to open the file under the cursor, already detached from the config
/// so the picker can outlive the borrow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub name: String,
    pub command: String,
    pub description: String,
    pub block: bool,
}

impl Choice {
    fn from(opener: &Opener) -> Choice {
        Choice {
            name: opener.name.clone(),
            command: opener.command.clone(),
            description: opener.description.clone(),
            block: opener.block,
        }
    }

    /// The job name when this is something delightfile does itself rather than
    /// a shell command (`builtin:extract`).
    pub fn builtin(&self) -> Option<&str> {
        self.command.strip_prefix("builtin:")
    }
}

/// Every opener that matches `entry`, in picker order — the first is what plain
/// `o` runs.
///
/// A piece of a multi-part archive is matched as the archive it is a piece of:
/// `backup.7z.002` has no extension a rule could name and no bytes a sniffer
/// could recognise, but `o` on it should extract `backup.7z` like `o` on the
/// first piece does, so the rules are asked about `backup.7z`.
pub fn choices_for(config: &Config, entry: &Entry) -> Vec<Choice> {
    let whole = (!entry.is_dir())
        .then(|| df_core::archive::volume_of(&entry.name))
        .flatten()
        .map(|volume| volume.whole_name());
    config
        .openers_for(
            whole.as_deref().unwrap_or(&entry.name),
            entry.mime,
            entry.is_dir(),
        )
        .into_iter()
        .map(Choice::from)
        .collect()
}

/// The opener "Open terminal here" runs: the one the shipped `*/` rule offers
/// on a folder's row, whose `$1` is the folder itself.
///
/// Not `terminal-at`, its neighbour in the opener table: that one is for a
/// *file*, and opens in `$(dirname "$1")` — handed a folder, it would put the
/// terminal in the folder's parent.
pub const TERMINAL_OPENER: &str = "terminal-here";

/// An opener by its name in `[opener]`, detached from the config the way the
/// rules' choices are — the lookup for a verb that is about a folder rather
/// than about a file a rule matched.
pub fn named(config: &Config, name: &str) -> Option<Choice> {
    config.opener(name).map(Choice::from)
}

/// The built-in that only makes sense for several archives at once.
pub const MERGED_BUILTIN: &str = "extract-merged";

/// The choices worth offering when the targets hold `archives` archives:
/// "Extract all into one folder" of a single archive is "Extract to folder"
/// with a worse name, so it is dropped below two.
pub fn for_archives(mut choices: Vec<Choice>, archives: usize) -> Vec<Choice> {
    if archives < 2 {
        choices.retain(|choice| choice.builtin() != Some(MERGED_BUILTIN));
    }
    choices
}

// ── The `O` picker (`[pick]` context) ───────────────────────────────────────

/// The card that asks which opener to use, anchored to the row it is about.
#[derive(Debug, Clone)]
pub struct Picker {
    pub choices: Vec<Choice>,
    pub cursor: usize,
    /// The paths the chosen opener will be handed.
    pub paths: Vec<PathBuf>,
    /// The row the card points at — PLAN §6's "anchored to the hovered row".
    pub anchor: egui::Rect,
    /// The first choice drawn, when there are more than the window has room
    /// for.
    pub first: usize,
    /// How many choices the card showed when it was last drawn: a page, for
    /// the page keys ([`Picker::page`]).
    shown: Option<usize>,
    /// When the choices last scrolled, for their bar.
    bar: crate::scrollbar::Linger,
    /// The wheel's roll that has not come to a whole choice yet
    /// ([`crate::mouse::roll`]).
    carry: f32,
    /// The wheel has scrolled the choices off the cursor, and they stay where
    /// it left them until a key moves the cursor: the panes' rule
    /// ([`crate::tab::Listing::attach`]).
    detached: bool,
}

impl Picker {
    pub fn new(choices: Vec<Choice>, paths: Vec<PathBuf>, anchor: egui::Rect) -> Picker {
        Picker {
            choices,
            cursor: 0,
            paths,
            anchor,
            first: 0,
            shown: None,
            bar: crate::scrollbar::Linger::default(),
            carry: 0.0,
            detached: false,
        }
    }

    pub fn move_cursor(&mut self, delta: isize) {
        if self.choices.is_empty() {
            return;
        }
        let last = self.choices.len() as isize - 1;
        self.cursor = (self.cursor as isize + delta).clamp(0, last) as usize;
        self.detached = false;
    }

    /// Put the cursor on choice `index`, a page key's or a click's: a cursor
    /// command, so the view comes back to it.
    pub fn set_cursor(&mut self, index: usize) {
        self.cursor = index.min(self.choices.len().saturating_sub(1));
        self.detached = false;
    }

    pub fn chosen(&self) -> Option<&Choice> {
        self.choices.get(self.cursor)
    }

    /// The card was laid out showing `shown` choices: the view follows the
    /// cursor in those, so it never walks below the last one drawn — unless
    /// the wheel has taken it off the cursor, when it is only kept inside the
    /// choices.
    pub fn fit(&mut self, shown: usize, now: std::time::Instant) {
        self.shown = Some(shown);
        self.first = if self.detached {
            self.first.min(self.choices.len().saturating_sub(shown))
        } else {
            crate::viewport::first_visible(self.first, self.cursor, self.choices.len(), shown, 0)
        };
        self.bar.saw(self.first as f32, now);
    }

    /// The wheel over the card, in points: whole choices at a time
    /// ([`crate::mouse::roll`]), the view leaving the cursor where it was.
    /// Returns whether the choices moved.
    pub fn wheel(&mut self, points: f32, now: std::time::Instant) -> bool {
        let rows = crate::mouse::wheel_rows(points, chrome::CARD_ROW);
        let last = self.choices.len().saturating_sub(self.page());
        let first = crate::mouse::roll(self.first, last, &mut self.carry, rows);
        self.scroll_to(first, now)
    }

    /// Start the choices at `first`, kept inside them, off the cursor until
    /// a key moves it. Returns whether they moved.
    pub fn scroll_to(&mut self, first: usize, now: std::time::Instant) -> bool {
        let first = first.min(self.choices.len().saturating_sub(self.page()));
        if first == self.first {
            return false;
        }
        self.first = first;
        self.detached = true;
        self.bar.saw(first as f32, now);
        true
    }

    /// A page of choices, for the page keys: the rows the card showed when
    /// it was last drawn — every choice in a window tall enough for them, as
    /// many as fit in one that is not.
    pub fn page(&self) -> usize {
        self.shown.unwrap_or(self.choices.len())
    }

    /// When the choices last scrolled, for their bar's linger.
    pub fn scrolled_at(&self) -> Option<std::time::Instant> {
        self.bar.scrolled_at()
    }

    /// A hand let go of the bar: it lingers from now
    /// ([`crate::scrollbar::Linger::let_go`]).
    pub fn let_go(&mut self, now: std::time::Instant) {
        self.bar.let_go(now);
    }
}

/// The picker's card and its rows, anchored under (or over) the row it is
/// about. Shared by paint and hit test.
///
/// As many rows as there are choices, and as many as the window has room for
/// ([`crate::dialog::fit_rows`]): a longer list scrolls with the cursor
/// rather than hanging the card off the window's edge.
pub fn picker_geometry(
    area: egui::Rect,
    anchor: egui::Rect,
    count: usize,
) -> (egui::Rect, Vec<egui::Rect>) {
    /// Wide enough for "Open as a Zed workspace" whole.
    const WIDTH: f32 = 260.0;
    let fixed = CARD_PAD * 2.0;
    let (rows, fitted) =
        crate::dialog::fit_rows(area, WIDTH, fixed, chrome::CARD_ROW, count.max(1));
    let (width, height) = (fitted.width(), fitted.height());
    // Below the row, unless there is no room below — then above it, so the card
    // never covers the file it is offering to open.
    let below = anchor.bottom() + 4.0;
    let top = if below + height <= area.bottom() - chrome::CARD_MARGIN {
        below
    } else {
        (anchor.top() - 4.0 - height).max(area.top() + chrome::CARD_MARGIN)
    };
    let left = anchor
        .left()
        .min(area.right() - chrome::CARD_MARGIN - width)
        .max(area.left() + chrome::CARD_MARGIN);
    let card = egui::Rect::from_min_size(egui::pos2(left, top), egui::vec2(width, height));
    let rects = (0..count.min(rows))
        .map(|i| {
            egui::Rect::from_min_size(
                egui::pos2(
                    card.left() + CARD_PAD,
                    card.top() + CARD_PAD + i as f32 * chrome::CARD_ROW,
                ),
                egui::vec2(card.width() - CARD_PAD * 2.0, chrome::CARD_ROW),
            )
        })
        .collect();
    (card, rects)
}

/// The picker's bar, beside its rows, while there are more choices than it
/// shows.
pub fn picker_bar(
    card: egui::Rect,
    rects: &[egui::Rect],
    picker: &Picker,
) -> Option<crate::scrollbar::Geometry> {
    crate::scrollbar::card(
        card,
        body(rects)?,
        picker.first as f32,
        rects.len() as f32,
        picker.choices.len() as f32,
    )
}

/// Where the picker's bar is pointed at by, while there are more of its
/// `count` choices than rows ([`crate::scrollbar::band`]).
pub fn picker_band(card: egui::Rect, rects: &[egui::Rect], count: usize) -> Option<egui::Rect> {
    crate::scrollbar::band(card, body(rects)?, rects.len() as f32, count as f32)
}

/// The rows, as one rect.
fn body(rects: &[egui::Rect]) -> Option<egui::Rect> {
    let (first, last) = (rects.first()?, rects.last()?);
    Some(egui::Rect::from_min_max(first.min, last.max))
}

/// Draw the picker.
pub fn paint_picker(
    paint: &Painting<'_>,
    card: egui::Rect,
    rects: &[egui::Rect],
    picker: &Picker,
    hovers: &Hovers<Control>,
    ripples: &Ripples<Control>,
) {
    let painter = paint.painter;
    let palette = paint.palette;
    chrome::card(paint, card, 1.0);
    if picker.choices.is_empty() {
        painter.text(
            card.center(),
            egui::Align2::CENTER_CENTER,
            "No opener rule matches",
            egui::FontId::proportional(FONT),
            palette.faint,
        );
        return;
    }
    for (i, rect) in rects.iter().enumerate() {
        let Some(choice) = picker.choices.get(picker.first + i) else {
            break;
        };
        // The row's place among the drawn ones, which is what the hit test
        // reports.
        let key = Control::PanelRow(i);
        let on_cursor = picker.first + i == picker.cursor;
        let hover = hovers.hover(key);
        let rect = pressed_rect(*rect, hovers.press(key));
        if on_cursor || hover > 0.0 {
            painter.rect_filled(
                rect,
                chrome::CARD_ROW_RADIUS,
                mix(
                    if on_cursor {
                        palette.surface1
                    } else {
                        palette.crust
                    },
                    palette.surface0,
                    hover,
                ),
            );
        }
        let inside = painter.with_clip_rect(rect);
        for splash in ripples.splashes(key, paint.now) {
            inside.circle_filled(
                splash.center,
                splash.radius,
                crate::theme::splash(palette, splash.alpha),
            );
        }
        // The description is what the picker is read for. The opener's name
        // (`zed-workspace`) is config vocabulary, not something to read while
        // choosing, so it is shown only when it is the one thing telling two
        // rows apart: a description two openers share, or none at all.
        let shared = choice.description.is_empty()
            || picker
                .choices
                .iter()
                .filter(|other| other.description == choice.description)
                .nth(1)
                .is_some();
        let name_width = if shared {
            let name = inside.layout_no_wrap(
                choice.name.clone(),
                egui::FontId::monospace(FONT - 1.0),
                palette.faint,
            );
            let width = name.size().x;
            inside.galley(
                egui::pos2(
                    rect.right() - PAD_X - width,
                    rect.center().y - name.size().y / 2.0,
                ),
                name,
                palette.faint,
            );
            width + 8.0
        } else {
            0.0
        };
        let label = if choice.description.is_empty() {
            &choice.name
        } else {
            &choice.description
        };
        chrome::truncated(
            &inside,
            egui::pos2(rect.left() + PAD_X, rect.center().y),
            label,
            if on_cursor {
                palette.text
            } else {
                palette.subtext0
            },
            (rect.width() - PAD_X * 2.0 - name_width).max(0.0),
        );
    }
    if let Some(bar) = picker_bar(card, rects, picker) {
        crate::scrollbar::paint_card(
            paint,
            &bar,
            crate::scrollbar::Surface::Picker,
            hovers,
            picker.scrolled_at(),
            1.0,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shipped config, on Linux with every program its openers could use,
    /// so what is tested is the table and not this machine.
    fn shipped() -> Config {
        #[cfg(target_os = "linux")]
        return Config::with_openers(df_core::platform::defaults::openers_with_everything());
        #[cfg(not(target_os = "linux"))]
        Config::default()
    }

    /// "Open terminal here" is the folder's own opener, whose `$1` is the
    /// folder — not the file's, which would open in the folder's parent — and
    /// a config without it has nothing to find rather than something else.
    #[test]
    fn the_terminal_opener_is_the_one_a_folder_row_offers() {
        let config = shipped();
        let choice = named(&config, TERMINAL_OPENER).expect("shipped");
        assert_eq!(choice.name, "terminal-here");
        assert!(!choice.block, "a terminal must not hold the window");
        // The folder itself: ghostty's `--working-directory` on Linux, the
        // folder handed to Terminal.app on a Mac, and on Windows the folder
        // as Windows Terminal's or `cmd`'s argument, whichever is there.
        let folder = if cfg!(target_os = "macos") {
            r#""${TERMINAL_APP:-Terminal}" "$1""#
        } else if cfg!(windows) {
            r#" "$1""#
        } else {
            r#"--working-directory="$1""#
        };
        assert!(choice.command.contains(folder), "{}", choice.command);
        assert!(!choice.command.contains("dirname"), "{}", choice.command);
        let folder_rule = config.openers_for("Work", "inode/directory", true);
        assert!(folder_rule.iter().any(|o| o.name == TERMINAL_OPENER));

        let mut bare = Config::default();
        bare.openers.retain(|o| o.name != TERMINAL_OPENER);
        assert_eq!(named(&bare, TERMINAL_OPENER), None);
    }

    /// PLAN §6's rules, as shipped: the first choice is what `o` runs and the
    /// whole list is what `O` offers. Linux's; a Mac's and Windows' are the
    /// twins below.
    #[test]
    #[cfg(target_os = "linux")]
    fn opener_rules_pick_by_glob_then_mime() {
        let config = Config::with_openers(df_core::platform::defaults::openers_with_everything());
        let names = |name: &str, mime: &str, is_dir: bool| -> Vec<String> {
            config
                .openers_for(name, mime, is_dir)
                .into_iter()
                .map(|o| o.name.clone())
                .collect()
        };
        // A 3D model is `text/plain` to every sniffer on the machine, which is
        // exactly why the by-name rule comes first.
        assert_eq!(
            names("teapot.obj", "text/plain", false),
            vec!["delightviewer", "open", "terminal-at"]
        );
        // Text opens in Zed; the terminal editor and the system default are
        // what `O` offers after it, then a shell in the file's folder, and
        // printing last.
        assert_eq!(
            names("notes.txt", "text/plain", false),
            vec!["zed", "edit", "open", "terminal-at", "print"]
        );
        assert_eq!(
            names("index.html", "text/html", false),
            vec![
                "zed",
                "open-in-chrome",
                "edit",
                "open",
                "terminal-at",
                "print"
            ]
        );
        assert_eq!(
            names("Cargo.toml", "application/toml", false),
            vec!["zed", "edit", "open", "terminal-at", "print"]
        );
        assert_eq!(names("cat.png", "image/png", false)[0], "delightviewer");
        assert_eq!(
            names("mystery", "application/octet-stream", false),
            vec!["open", "terminal-at"]
        );
        let dir = names("Work", "inode/directory", true);
        assert!(dir.len() > 1, "a directory has a picker's worth of choices");
        assert_eq!(dir.last().map(String::as_str), Some("terminal-here"));

        // **`edit` does not hold the window.** A blocking `$EDITOR` from a
        // program with no tty was a terminal editor with nowhere to draw; it
        // runs in a terminal of its own now, detached like every other launch.
        let edit = config.opener("edit").expect("edit");
        assert!(!edit.block, "edit must not block: {}", edit.command);
        assert!(edit.command.starts_with("uwsm-app -- ghostty -e "));
        // …and nothing reveals: from a file manager, that opened another one.
        assert!(config.opener("reveal").is_none());
        assert!(
            config
                .rules
                .iter()
                .all(|rule| rule.openers.iter().all(|name| name != "reveal")),
            "a rule still names reveal"
        );
        // An archive gets the extract rule PLAN §6 says yazi was missing.
        let archive = names("backup.tar.gz", "application/gzip", false);
        assert_eq!(archive[0], "extract");
        assert_eq!(
            config.opener("extract").and_then(Opener::builtin),
            Some("extract"),
            "…and it is a built-in, not a shell command"
        );
    }

    /// The rules a Mac ships (05-defaults-and-config.md §2.1, §2.3, M2.17):
    /// what Linux hands to delightviewer opens in the default app through
    /// `open "$1"`, text still opens in Zed, and `edit` is a terminal of its
    /// own, never a wait.
    #[test]
    #[cfg(target_os = "macos")]
    fn opener_rules_pick_by_glob_then_mime_on_macos() {
        let config = Config::default();
        let first = |name: &str, mime: &str| -> Option<&Opener> {
            config.openers_for(name, mime, false).into_iter().next()
        };
        for (name, mime) in [
            ("cat.png", "image/png"),
            ("paper.pdf", "application/pdf"),
            ("mystery", "application/octet-stream"),
        ] {
            let open = first(name, mime).expect(name);
            assert_eq!(open.name, "open", "{name}");
            assert_eq!(open.command, r#"open "$1""#, "{name}");
        }
        assert_eq!(
            first("notes.txt", "text/plain").map(|o| o.name.as_str()),
            Some("zed")
        );
        let edit = config.opener("edit").expect("edit");
        assert!(!edit.block, "edit must not block: {}", edit.command);
        assert!(config.opener("reveal").is_none());
        let archive = first("backup.tar.gz", "application/gzip").expect("archive");
        assert_eq!(archive.builtin(), Some("extract"));
    }

    /// The rules Windows ships (05-defaults-and-config.md §2.2, §2.3, W4.41):
    /// Enter is what a double-click in Explorer does — the system's default
    /// app (`builtin:shell-open`) for every kind, text and archives
    /// included — `O` ends in "Open with…", and `edit` is VS Code, Notepad++
    /// or Notepad, whichever this machine has, never a wait.
    #[test]
    #[cfg(windows)]
    fn opener_rules_pick_by_glob_then_mime_on_windows() {
        let config = Config::default();
        let all =
            |name: &str, mime: &str| -> Vec<&Opener> { config.openers_for(name, mime, false) };
        for (name, mime) in [
            ("cat.png", "image/png"),
            ("paper.pdf", "application/pdf"),
            ("notes.txt", "text/plain"),
            ("backup.tar.gz", "application/gzip"),
            ("mystery", "application/octet-stream"),
        ] {
            let list = all(name, mime);
            let open = list.first().expect(name);
            assert_eq!(open.name, "open", "{name}");
            assert_eq!(open.builtin(), Some("shell-open"), "{name}");
            assert_eq!(
                list.last().map(|o| o.name.as_str()),
                Some("open-with"),
                "{name}"
            );
            assert_eq!(
                list.last().and_then(|o| o.builtin()),
                Some(SHELL_OPEN_WITH_BUILTIN),
                "{name}"
            );
        }
        let edit = config.opener("edit").expect("edit");
        assert!(!edit.block, "edit must not block: {}", edit.command);
        assert!(
            edit.command.starts_with("code ") || edit.command.contains("notepad"),
            "{}",
            edit.command
        );
        assert!(config.opener("reveal").is_none());
        let archive = all("backup.tar.gz", "application/gzip");
        assert_eq!(archive[1].builtin(), Some("extract"));
    }

    fn file(name: &str) -> Entry {
        use df_core::fs::Kind;
        let mime = df_core::fs::mime::hint_for_name(name);
        Entry {
            name: name.to_string(),
            path: PathBuf::from("/dl").join(name),
            kind: Kind::File,
            len: 10,
            mtime: None,
            btime: None,
            mode: 0o644,
            uid: 0,
            gid: 0,
            is_hidden: false,
            mime,
            file_kind: df_core::fs::classify(Kind::File, name, mime, 0o644),
            tags: Vec::new(),
        }
    }

    /// Every archive gets the three extract built-ins, a middle piece of a set
    /// included, and the merged one only when there is something to merge.
    #[test]
    fn archives_offer_the_extract_builtins_and_merging_needs_two() {
        let config = Config::default();
        let ids = |choices: &[Choice]| -> Vec<String> {
            choices.iter().map(|c| c.name.clone()).collect()
        };
        // The platform's list for an archive: Linux's and macOS's extract
        // first, Windows' open first (W4.41); the three built-ins in both.
        let all = ids(&choices_for(&config, &file("photos.zip")));
        for builtin in ["extract", "extract-here", "extract-merged"] {
            assert!(all.iter().any(|id| id == builtin), "{all:?}");
        }
        assert_eq!(ids(&choices_for(&config, &file("a.7z"))), all);
        // No extension a rule names and no mime: matched as `backup.7z`.
        assert_eq!(ids(&choices_for(&config, &file("backup.7z.002"))), all);
        assert_eq!(ids(&choices_for(&config, &file("photos.z01"))), all);
        assert_eq!(ids(&choices_for(&config, &file("bundle.tar.gz.003"))), all);

        let choices = choices_for(&config, &file("photos-1.zip"));
        let single: Vec<String> = all
            .iter()
            .filter(|id| *id != "extract-merged")
            .cloned()
            .collect();
        assert_eq!(ids(&for_archives(choices.clone(), 1)), single);
        assert_eq!(ids(&for_archives(choices, 2)), all);
        if cfg!(unix) {
            assert_eq!(
                choices_for(&config, &file("photos.zip"))[0].builtin(),
                Some("extract")
            );
        }
    }

    /// A PDF, a picture, a Word file and markdown each end their choices in
    /// printing, the built-in that puts up the print card; a folder does
    /// not offer it, whatever its name says. Linux's tables: a Mac's and
    /// Windows' do not name `print` while their platform does not print.
    #[test]
    #[cfg(target_os = "linux")]
    fn printable_files_end_in_print_and_folders_do_not() {
        let config = shipped();
        for name in ["paper.pdf", "cat.png", "letter.docx", "notes.md"] {
            let choices = choices_for(&config, &file(name));
            let last = choices.last().expect(name);
            assert_eq!(last.name, "print", "{name}");
            assert_eq!(last.builtin(), Some(PRINT_BUILTIN), "{name}");
            assert_eq!(last.description, "Print…", "{name}");
            assert!(!last.block, "{name}");
        }
        let mut folder = file("Papers.pdf");
        folder.kind = df_core::fs::Kind::Dir;
        folder.mime = df_core::fs::mime::DIR_MIME;
        let choices = choices_for(&config, &folder);
        assert!(!choices.is_empty(), "a folder still has its own choices");
        assert!(
            choices
                .iter()
                .all(|choice| choice.builtin() != Some(PRINT_BUILTIN)),
            "{choices:?}"
        );
    }

    #[test]
    fn a_blocking_command_reports_its_exit_status() {
        assert_eq!(exit_text("ls -la", 0), "ls -la — done");
        assert_eq!(exit_text("false", 1), "false — exit 1");
        let long = "a".repeat(80);
        let text = exit_text(&long, 0);
        assert!(text.contains('…'), "long snippets are cut: {text}");
        assert_eq!(short("git   log \n --oneline"), "git log --oneline");
    }

    /// The card points at its row and stays on screen, above the row when there
    /// is no room below it.
    #[test]
    fn the_picker_anchors_to_its_row() {
        let area = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1400.0, 900.0));
        let row = egui::Rect::from_min_size(egui::pos2(300.0, 200.0), egui::vec2(400.0, 22.0));
        let (card, rects) = picker_geometry(area, row, 4);
        assert_eq!(rects.len(), 4);
        assert!(card.top() >= row.bottom(), "below the row it is about");
        assert!(area.contains_rect(card));

        let low = egui::Rect::from_min_size(egui::pos2(300.0, 880.0), egui::vec2(400.0, 22.0));
        let (card, _) = picker_geometry(area, low, 4);
        assert!(card.bottom() <= low.top(), "…or above it when it must be");

        // A row at the right-hand edge does not push the card off screen.
        let right = egui::Rect::from_min_size(egui::pos2(1380.0, 200.0), egui::vec2(20.0, 22.0));
        let (card, _) = picker_geometry(area, right, 2);
        assert!(card.right() <= area.right());
    }

    /// A short window gets the choices it has room for, with the card inside
    /// the window, and the cursor scrolls in those; a tall one shows them
    /// all. The bar is there only while choices are left out.
    #[test]
    fn a_short_window_scrolls_the_pickers_choices() {
        let choices: Vec<Choice> = (0..20)
            .map(|n| Choice {
                name: format!("opener-{n}"),
                command: "true".to_string(),
                description: format!("Open with number {n}"),
                block: false,
            })
            .collect();
        let row = egui::Rect::from_min_size(egui::pos2(300.0, 120.0), egui::vec2(400.0, 22.0));
        let mut picker = Picker::new(choices, Vec::new(), row);
        let window = |height: f32| {
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1400.0, height))
        };

        let tall = window(900.0);
        let (card, rects) = picker_geometry(tall, row, picker.choices.len());
        assert_eq!(rects.len(), picker.choices.len(), "all twenty fit");
        assert_eq!(picker_bar(card, &rects, &picker), None);
        assert_eq!(picker_band(card, &rects, picker.choices.len()), None);

        let short = window(300.0);
        let (card, rects) = picker_geometry(short, row, picker.choices.len());
        assert!(short.contains_rect(card), "{card:?}");
        assert!(!rects.is_empty() && rects.len() < picker.choices.len());
        assert!(rects.iter().all(|rect| card.contains_rect(*rect)));
        assert!(picker_bar(card, &rects, &picker).is_some());
        assert!(picker_band(card, &rects, picker.choices.len()).is_some());
        assert_eq!(
            picker.page(),
            picker.choices.len(),
            "undrawn, a page is all"
        );
        for _ in 0..picker.choices.len() {
            picker.move_cursor(1);
            picker.fit(rects.len(), std::time::Instant::now());
            assert!((picker.first..picker.first + rects.len()).contains(&picker.cursor));
        }
        // …and a page is the choices it showed, for the page keys.
        assert_eq!(picker.page(), rects.len());
    }

    #[test]
    fn the_picker_paints_without_panicking() {
        let choices: Vec<Choice> = Config::default()
            .openers_for("cat.png", "image/png", false)
            .into_iter()
            .map(Choice::from)
            .collect();
        let anchor = egui::Rect::from_min_size(egui::pos2(300.0, 200.0), egui::vec2(400.0, 22.0));
        let mut picker = Picker::new(choices, vec![PathBuf::from("/tmp/cat.png")], anchor);
        picker.move_cursor(1);
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(Default::default(), |ui| {
            let palette = crate::theme::Palette::default();
            let theme = df_core::config::Theme::default();
            let painting = Painting {
                tips: None,
                held: None,
                painter: ui.painter(),
                palette: &palette,
                theme: &theme,
                tags: &crate::tags::BUILT_IN,
                nerd: false,
                show_symlink: true,
                now: std::time::Instant::now(),
                focus: None,
            };
            let area = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1400.0, 900.0));
            let (card, rects) = picker_geometry(area, anchor, picker.choices.len());
            paint_picker(
                &painting,
                card,
                &rects,
                &picker,
                &Hovers::new(),
                &Ripples::new(),
            );
            let empty = Picker::new(Vec::new(), Vec::new(), anchor);
            let (card, rects) = picker_geometry(area, anchor, 0);
            paint_picker(
                &painting,
                card,
                &rects,
                &empty,
                &Hovers::new(),
                &Ripples::new(),
            );
        });
    }
}
