//! The shipped keymap — PLAN §4.1–4.3.
//!
//! **Defaults ARE Brian's yazi config** (PLAN §3), so this table is his
//! `~/.config/yazi/keymap.toml` ported binding-for-binding, with the four
//! changes the plan calls for:
//!
//! 1. `hjkl` navigation is gone (PLAN's opening paragraph). Arrows move the
//!    cursor; `j` `k` `l` are delightviewer's shuttle keys, bound in Global so
//!    they work wherever you are, and `H`/`L` (yazi's history) retire in favour of
//!    `Alt+←`/`Alt+→`, which is what every other program on the machine uses.
//! 2. `[`/`]` are transport, so the tab keys move to `Alt+[`/`Alt+]` and the
//!    swaps stay on `{`/`}` (PLAN §2).
//! 3. Four commands yazi did not have: `u` undo and `U` redo (PLAN §5),
//!    `Ctrl+p` command palette (§4.4), and a `Ctrl+n` new window (§2).
//!
//! 4. The keys every other program has for what a file manager does, beside
//!    yazi's letters: `Ctrl+c`/`x`/`v`/`z`/`f`/`w`, `Delete`, `F2`, `F5`,
//!    `Backspace`, `Home` and `End`. Three of them were yazi's for something
//!    else: `Ctrl+c` closed the tab (`Ctrl+w` does), `Ctrl+f` paged down
//!    (`PgDn` does) and `Ctrl+Shift+z` undid (it redoes, as everywhere).
//!
//! **Row order is the which-key order** (PLAN §4), so the `g`, `m`, `c` and `,`
//! chords are grouped the way a person would want to read them, not sorted.
//!
//! ### Two ambiguities in PLAN §4, and how they were settled
//!
//! - §4.1 says the overlay contexts port yazi's defaults *verbatim*, but yazi
//!   navigates all of them with `j`/`k` and swipes the spot panel with `h`/`l`
//!   — which §4.3 hard-reserves. The reservation wins: it is the load-bearing
//!   half of "arrow onto a video and press `l`", and the plan's own premise is
//!   that `hjkl` is gone. Overlays navigate with `↑`/`↓` (which yazi also
//!   binds) and the spot panel swipes with `←`/`→` (likewise).
//! - §4.1 lists `?` on both the find row and the help row. yazi's `[mgr]` binds
//!   `?` to find-previous and reaches help through `~`/`F1`, but `?` is the key
//!   that means "what can I press" in every other program on the machine, and
//!   somebody who has just opened delightfile presses it long before they have
//!   any muscle memory to protect. So **`?` is help**, globally, and the find
//!   family keeps the rest of the vi set: `/` searches, `n` is the next match
//!   and `N` the previous one. `find-prev` is still a command id, so a
//!   `keymap.toml` can put backwards search back wherever it likes.

use std::path::Path;

use super::command::Command;
use super::key::parse_sequence;
use super::{Context, Registry, When};

/// Build the default registry. Panics if the table below breaks its own rules
/// (a duplicate binding, a reserved key, an unparseable chord) — that is a
/// programming error, and `defaults_are_installable` catches it in CI rather
/// than at a user's first keystroke.
pub(super) fn build() -> Registry {
    use Command as C;
    use Context::{Confirm, Files, Global, Help, Input, Palette, Pick, Sidebar, Spot, Tasks};
    use When::{Always, MediaHovered};

    // Hand-aligned on purpose. rustfmt turns a 200-row tuple list into 900
    // lines of one field per line, and this table's entire value is that a
    // person can read down a column and see what every key does.
    #[rustfmt::skip]
    let rows: &[(Context, &str, Command, &str, When)] = &[
        // ── Global ──────────────────────────────────────────────────────────
        // Esc is layered by the router, not by the table: one command whose
        // meaning is the §4.1 ladder (close the overlay → cancel the chord →
        // clear the filter → clear the selection).
        (Global, "esc",          C::Escape,         "Cancel, or step back",  Always),
        (Global, "ctrl+p",       C::CommandPalette, "Command palette",       Always),
        // `?` is the key everybody presses for help, so it is the one that
        // opens it — everywhere, not only in the file list. `~` stays as the
        // yazi alias it was ported as, and `F1` as the one key that means help
        // in every program ever written.
        (Global, "?",            C::Help,           "Help / keymap browser", Always),
        (Global, "~",            C::Help,           "Help / keymap browser", Always),
        (Global, "f1",           C::Help,           "Help / keymap browser", Always),
        (Global, "ctrl+n",       C::NewWindow,      "New window",            Always),
        // The key that opens a program's menu in GTK, Qt and Windows alike —
        // and one no file-manager habit has a claim on.
        (Global, "f10",          C::AppMenu,        "Open the app menu",     Always),

        // ── Transport, on the hovered media file, from anywhere (§4.3) ──────
        // Reserved keys, so Global is the only context they may live in — and
        // `MediaHovered` is how "on a non-media file these keys are inert" is
        // spelled: the row simply is not there, so nothing happens and the help
        // sheet does not offer it.
        (Global, "k",          C::PlayPause,      "Play / pause",             MediaHovered),
        (Global, "j",          C::ShuttleReverse, "Shuttle reverse",          MediaHovered),
        (Global, "l",          C::ShuttleForward, "Shuttle forward",          MediaHovered),
        (Global, "L",          C::ToggleLoop,     "Toggle loop",              MediaHovered),
        (Global, "[",          C::PrevEdge,       "Previous chapter / start", MediaHovered),
        (Global, "]",          C::NextEdge,       "Next chapter / end",       MediaHovered),
        (Global, "<",          C::SkipBack,       "Back 10 s",                MediaHovered),
        (Global, ">",          C::SkipForward,    "Forward 10 s",             MediaHovered),
        (Global, "shift+up",   C::VolumeUp,       "Volume up",                MediaHovered),
        (Global, "shift+down", C::VolumeDown,     "Volume down",              MediaHovered),

        // ── The preview, driven from the list (§4.3) ────────────────────────
        // The keyboard never leaves the list (PLAN §2.1), so every one of these
        // acts on the file the cursor is standing on and none of them may take
        // a key the list already owns. **Ctrl+arrow is the preview's arrow
        // family**: one modifier, four directions, and the pair that points
        // sideways reads as the frame step on a clip and as the page turn on
        // anything else — the same `MediaHovered` split the transport already
        // uses, declared media-first so a video wins.
        (Global, "ctrl+left",  C::FrameStepBack,    "Step back one frame",    MediaHovered),
        (Global, "ctrl+right", C::FrameStepForward, "Step forward one frame", MediaHovered),
        (Global, "ctrl+m",     C::Mute,             "Mute",                   MediaHovered),

        (Global, "ctrl+up",      C::PreviewUp,           "Preview: up a line / layer",   Always),
        (Global, "ctrl+down",    C::PreviewDown,         "Preview: down a line / layer", Always),
        (Global, "ctrl+left",    C::PreviewLeft,         "Preview: previous page",       Always),
        (Global, "ctrl+right",   C::PreviewRight,        "Preview: next page",           Always),
        (Global, "ctrl+shift+u", C::PreviewHalfPageUp,   "Preview: half page up",        Always),
        (Global, "ctrl+shift+d", C::PreviewHalfPageDown, "Preview: half page down",      Always),
        (Global, "shift+space",  C::PreviewPageDown,     "Preview: page down",           Always),
        (Global, "ctrl+home",    C::PreviewTop,          "Preview: top",                 Always),
        (Global, "ctrl+end",     C::PreviewBottom,       "Preview: bottom",              Always),
        // **The zoom family is on Ctrl.** The bare `+`/`=`/`-`/`0` it used to
        // wear are the view-scale ladder now (PLAN §4.1): those are keys you
        // press dozens of times a session on the thing you are looking *at*,
        // and the preview's zoom is a thing you reach for on the one file you
        // are peering into. One modifier for the whole family also ends the
        // odd-one-out `Alt+-` that the old symlink binding had forced on zoom
        // out — three keys, one Ctrl, no exceptions.
        (Global, "ctrl+=",       C::PreviewZoomIn,       "Preview: zoom in",             Always),
        (Global, "ctrl++",       C::PreviewZoomIn,       "Preview: zoom in",             Always),
        (Global, "ctrl+-",       C::PreviewZoomOut,      "Preview: zoom out",            Always),
        (Global, "ctrl+0",       C::PreviewZoomReset,    "Preview: reset zoom",          Always),

        // ── Files: quitting ─────────────────────────────────────────────────
        (Files, "q",      C::Quit,          "Quit",                                 Always),
        (Files, "Q",      C::QuitNoCwdFile, "Quit without writing cwd-file",        Always),
        // Not `Ctrl+c`, which was yazi's: a hand that means "copy" and closes
        // the window instead has lost its place for the oldest habit there is.
        (Files, "ctrl+w", C::CloseTab,      "Close tab, or quit if it is the last", Always),

        // ── Files: the cursor ───────────────────────────────────────────────
        (Files, "up",             C::CursorUp,       "Previous file",                     Always),
        (Files, "down",           C::CursorDown,     "Next file",                         Always),
        (Files, "ctrl+u",         C::HalfPageUp,     "Half page up",                      Always),
        (Files, "ctrl+d",         C::HalfPageDown,   "Half page down",                    Always),
        (Files, "ctrl+b",         C::PageUp,         "Page up",                           Always),
        // `Ctrl+f` was the other half of this pair. It is "find" in every other
        // program, and `PgDn` was always the key for the page.
        (Files, "pageup",         C::PageUp,         "Page up",                           Always),
        (Files, "pagedown",       C::PageDown,       "Page down",                         Always),
        (Files, "shift+pageup",   C::HalfPageUp,     "Half page up",                      Always),
        (Files, "shift+pagedown", C::HalfPageDown,   "Half page down",                    Always),
        (Files, "g g",            C::CursorTop,      "Go to top",                         Always),
        (Files, "G",              C::CursorBottom,   "Go to bottom",                      Always),
        (Files, "home",           C::CursorTop,      "Go to top",                         Always),
        (Files, "end",            C::CursorBottom,   "Go to bottom",                      Always),
        (Files, "left",           C::Leave,          "Up to the parent folder",           Always),
        (Files, "alt+up",         C::GoUp,           "Up to the parent folder",           Always),
        (Files, "backspace",      C::GoUp,           "Up to the parent folder",           Always),
        // `→` enters a directory (and an archive, §7.3). On a plain file there
        // is nothing to the right to go into, so it does nothing at all.
        (Files, "right",          C::EnterDirectory, "Open the folder",                   Always),
        (Files, "alt+left",       C::HistoryBack,    "Back to the previous folder",       Always),
        (Files, "alt+right",      C::HistoryForward, "Forward to the next folder",        Always),
        // No yazi ancestor. `Ctrl+l` is the location bar in every browser and
        // in the GTK and KDE file dialogs, so it is the key a hand already
        // reaches for when it wants to type where to go.
        (Files, "ctrl+l",         C::GotoPath,       "Type a path to go to",              Always),
        (Files, "f5",             C::Refresh,        "Read this folder again",            Always),

        // ── Files: selection ────────────────────────────────────────────────
        (Files, "space",  C::ToggleSelect,    "Toggle selection and advance", Always),
        (Files, "ctrl+a", C::SelectAll,       "Select all files",             Always),
        (Files, "ctrl+r", C::InvertSelection, "Invert the selection",         Always),
        (Files, "v",      C::VisualMode,      "Select as the cursor moves",   Always),
        (Files, "V",      C::VisualUnset,     "Unselect as the cursor moves", Always),
        // yazi parity: nudge the preview without leaving the list.
        (Files, "K",      C::SeekPreviewUp,   "Seek preview up 5",            Always),
        (Files, "J",      C::SeekPreviewDown, "Seek preview down 5",          Always),
        (Files, "tab",    C::Spot,            "File info",                    Always),
        // No yazi ancestor: grid view is delightfile's own. ctrl+g is free in
        // yazi's mgr table, and g alone is the goto prefix — close cousins.
        (Files, "ctrl+g", C::ToggleView,      "Toggle list / grid view",      Always),

        // ── Files: how big the list draws itself (§4.1) ─────────────────────
        // Explorer's view slider as two keys. `-` and `=` are the pair every
        // program on the machine uses for smaller/bigger, and `+` is the same
        // key with Shift on it — nobody who means "bigger" should have to
        // notice which one they hit. The ladder's top step *is* the grid, so
        // `=` off the largest list lands in the tiles and `-` climbs back out.
        // These take the keys the preview's zoom used to have; the zoom is on
        // Ctrl now (see the Global block above), and the symlink family that
        // used to own `-`/`_`/`Ctrl+-` is unbound (see `Command`).
        (Files, "-",      C::ViewScaleDown,   "Smaller rows / leave the grid", Always),
        (Files, "=",      C::ViewScaleUp,     "Bigger rows / into the grid",   Always),
        (Files, "+",      C::ViewScaleUp,     "Bigger rows / into the grid",   Always),

        // ── Files: opening ──────────────────────────────────────────────────
        (Files, "o",           C::Open,            "Open",       Always),
        (Files, "enter",       C::Open,            "Open",       Always),
        (Files, "O",           C::OpenInteractive, "Open with…", Always),
        (Files, "shift+enter", C::OpenInteractive, "Open with…", Always),
        // No yazi ancestor: yazi has no button to stand in for. `Ctrl+Enter`
        // is the "submit the form" key everywhere a plain `Enter` already
        // means something closer to hand — here, walking into a folder.
        (Files, "ctrl+enter",  C::Choose,
            "Choose — what the dialog's Select / Choose folder / Save button does", Always),
        // No yazi ancestor: a search's hits are rows from all over a tree
        // (PLAN §7.2), and this is the one row verb that is about *where* the
        // file is rather than what it is. `Alt` because `Enter` is open,
        // `Shift+Enter` open-with and `Ctrl+Enter` the dialog's button.
        (Files, "alt+enter",   C::Reveal,          "Go to this file's folder", Always),

        // ── Files: the clipboard and the file operations (§5) ────────────────
        // The letters are yazi's. The `Ctrl` keys beside them are everybody
        // else's, and do the same things.
        (Files, "y",      C::Yank,              "Copy",                                Always),
        (Files, "ctrl+c", C::Yank,              "Copy",                                Always),
        (Files, "x",      C::YankCut,           "Cut",                                 Always),
        (Files, "ctrl+x", C::YankCut,           "Cut",                                 Always),
        (Files, "p",      C::Paste,             "Paste",                               Always),
        (Files, "ctrl+v", C::Paste,             "Paste",                               Always),
        (Files, "P",      C::PasteForce,        "Paste, overwriting",                  Always),
        (Files, "alt+p",  C::PasteSync,         "Sync what was copied into this folder", Always),
        (Files, "Y",      C::CopyToClipboard,   "Copy what is in the file",            Always),
        (Files, "X",      C::Unyank,            "Forget what was copied",              Always),
        // No symlink or hardlink row. `-`/`_`/`Ctrl+-` were yazi's, and all
        // three are worth more as the view-scale ladder and the preview's zoom
        // than as an operation somebody performs deliberately once a month.
        // `symlink-absolute`, `symlink-relative` and `hardlink` are still
        // commands — a `keymap.toml` line puts any of them on any key.
        (Files, "d",      C::Trash,             "Move to trash",                       Always),
        (Files, "delete", C::Trash,             "Move to trash",                       Always),
        (Files, "D",      C::DeletePermanently, "Delete permanently",                  Always),
        (Files, "shift+delete", C::DeletePermanently, "Delete permanently",            Always),
        (Files, "a",      C::Create,            "New file, or a folder with / at the end", Always),
        (Files, "ctrl+shift+n", C::NewFolder,   "New folder",                          Always),
        (Files, "r",      C::Rename,            "Rename",                              Always),
        (Files, "f2",     C::Rename,            "Rename",                              Always),
        (Files, "R",      C::RenameEmptyStem,   "Rename, keeping the extension",       Always),
        // `T` for tags, beside `t` for a tab: yazi leaves it free, and the
        // shifted letter is the one a less frequent verb gets here (`D`, `R`).
        (Files, "T",      C::Tag,               "Tags…",                               Always),
        (Files, ";",      C::Shell,             "Shell command",                       Always),
        (Files, ":",      C::ShellBlock,        "Shell command (block)",               Always),
        // No yazi ancestor: yazi *is* the terminal. `t` is a new tab, so the
        // terminal is its Ctrl, which no other table in Files claims.
        (Files, "ctrl+t", C::TerminalHere,      "Open a terminal here",                Always),
        (Files, "u",      C::Undo,              "Undo",                                Always),
        (Files, "ctrl+z", C::Undo,              "Undo",                                Always),
        (Files, "U",      C::Redo,              "Redo",                                Always),
        (Files, "ctrl+shift+z", C::Redo,        "Redo",                                Always),
        (Files, "ctrl+y", C::Redo,              "Redo",                                Always),
        (Files, "w",      C::TasksShow,         "Task manager",                        Always),
        // Still `mount-manager` by id, so a keymap that names it keeps working;
        // what it opens is every place that is not this folder, drives first.
        (Files, "M",      C::MountManager,      "Places: drives, phones, network and pins", Always),
        (Files, "b",      C::YankToggle,        "Add to what is copied, or take back out", Always),
        (Files, "B",      C::YankShow,          "Show what is copied",                 Always),
        (Files, "e",      C::ArchiveExtractHere,      "Extract here",                  Always),
        (Files, "E",      C::ArchiveExtractSubfolder, "Extract to folder",             Always),
        (Files, "A",      C::ArchiveCreate,           "Archive the selection",         Always),
        // No yazi ancestor. `C` for chmod, one key from `c`'s copy chords,
        // which it cannot be mistaken for: those are two keys long.
        (Files, "C",      C::Permissions,             "Permissions…",                  Always),

        // ── Files: what is shown ────────────────────────────────────────────
        (Files, ".",      C::ToggleHidden,     "Show or hide hidden files", Always),
        (Files, "ctrl+h", C::ToggleHidden,     "Show or hide hidden files", Always),
        (Files, "m s", C::LinemodeSize,        "Show sizes", Always),
        (Files, "m p", C::LinemodePermissions, "Show permissions", Always),
        (Files, "m b", C::LinemodeBtime,       "Show dates created", Always),
        (Files, "m m", C::LinemodeMtime,       "Show dates modified", Always),
        (Files, "m o", C::LinemodeOwner,       "Show owners", Always),
        (Files, "m t", C::LinemodeTags,        "Show tags", Always),
        (Files, "m n", C::LinemodeNone,        "Show names only", Always),
        (Files, "m u", C::DiskUsage,           "Show disk usage",       Always),

        // ── Files: copy the path, four ways, and the contents ───────────────
        (Files, "c c", C::CopyPath,     "Copy the file path",                      Always),
        (Files, "c d", C::CopyDirname,  "Copy the folder's path",                 Always),
        (Files, "c f", C::CopyFilename, "Copy the filename",                       Always),
        (Files, "c n", C::CopyStem,     "Copy the filename without extension",     Always),
        (Files, "c t", C::CopyFileText, "Copy the text in the file", Always),

        // ── Files: filter, find, search, jump ───────────────────────────────
        (Files, "f",      C::Filter,        "Filter this folder, hide the rest", Always),
        // The vi set, minus the half of it that would cost the help key: `/`
        // searches forward, `n` is the next match and `N` the previous one.
        // Backwards *search* (`find-prev`) keeps its command id for anybody who
        // wants it back in `keymap.toml`; `?` is help (see Global above), which
        // is what the key is for in every other program on the machine.
        (Files, "/",      C::FindNext,      "Jump to a name in this folder",     Always),
        (Files, "n",      C::FindArrowNext, "Next match",                        Always),
        (Files, "N",      C::FindArrowPrev, "Previous match",                    Always),
        (Files, "s",      C::SearchName,    "Search everywhere by name",         Always),
        (Files, "ctrl+f", C::SearchName,    "Search everywhere by name",         Always),
        (Files, "S",      C::SearchContent, "Search everywhere inside files",    Always),
        (Files, "ctrl+s", C::CancelSearch,  "Cancel the search",                 Always),
        (Files, "z",      C::FuzzyJump,     "Jump to a file or folder",       Always),
        (Files, "Z",      C::ZoxideJump,    "Jump to a folder you use often",         Always),

        // ── Files: sort. The time and size sorts also switch the linemode, as
        // in the yazi config this is ported from — the column you just sorted
        // by is the column you want to see.
        (Files, ", m", C::SortMtime,               "Sort by modified",              Always),
        (Files, ", M", C::SortMtimeReverse,        "Sort by modified (reverse)",    Always),
        (Files, ", b", C::SortBtime,               "Sort by created",               Always),
        (Files, ", B", C::SortBtimeReverse,        "Sort by created (reverse)",     Always),
        (Files, ", e", C::SortExtension,           "Sort by extension",             Always),
        (Files, ", E", C::SortExtensionReverse,    "Sort by extension (reverse)",   Always),
        (Files, ", a", C::SortAlphabetical,        "Sort alphabetically",           Always),
        (Files, ", A", C::SortAlphabeticalReverse, "Sort alphabetically (reverse)", Always),
        (Files, ", n", C::SortNatural,             "Sort naturally",                Always),
        (Files, ", N", C::SortNaturalReverse,      "Sort naturally (reverse)",      Always),
        (Files, ", s", C::SortSize,                "Sort by size",                  Always),
        (Files, ", S", C::SortSizeReverse,         "Sort by size (reverse)",        Always),
        (Files, ", r", C::SortRandom,              "Sort randomly",                 Always),

        // ── Files: the goto chords that are not bookmarks. The bookmark rows
        // (`g h`, `g w`, …) are registered from the config table below, so the
        // paths stay editable in one place (PLAN §3).
        (Files, "g r",     C::GotoGitRoot,     "Go to the top of the git project",           Always),
        (Files, "g space", C::GotoInteractive, "Choose a place to go to",           Always),
        // `b` for bookmark. A `[goto]` row that takes `b` wins it, and this one
        // is left without a key (see `Registry::apply_bookmarks`).
        (Files, "g b",     C::PinToggle,       "Pin this folder, or unpin it", Always),
        (Files, "g f",     C::FollowSymlink,   "Go to what this link points to",   Always),
        // yazi binds `g t` to `/tmp`; PLAN §4.1 dropped that row, so the slot is
        // free and the trash — which PLAN §7.4 wants a virtual location for —
        // takes it. `t` for trash, one key from a list, next to the other places.
        (Files, "g t",     C::OpenTrash,       "Browse the trash",             Always),
        // The places in the left pane, walked with the arrows. `F6` is the key
        // that goes to the next pane nearly everywhere, and the way in that is
        // left while typing is names and `g` is one of the letters.
        (Files, "f6",      C::SidebarFocus,    "Sidebar: walk the places",      Always),
        (Files, "g up",    C::SidebarUp,       "Sidebar: up a place",           Always),
        (Files, "g down",  C::SidebarDown,     "Sidebar: down a place",         Always),
        // Earlier versions, from the snapshots the machine keeps. Capitals,
        // because the lowercase letters under `g` are the bookmarks' — `s`
        // and `v` among them on Linux and Windows.
        (Files, "g S",     C::Snapshots,       "Earlier versions of this folder", Always),
        (Files, "g V",     C::Versions,        "Earlier versions of this file",   Always),

        // ── Files: tabs (§2). `[`/`]` belong to transport, so Alt carries the
        // switch and the swaps keep the shifted brackets.
        (Files, "t",     C::TabCreate,    "New tab",                    Always),
        (Files, "1",     C::TabSwitch(0), "Switch to tab 1",            Always),
        (Files, "2",     C::TabSwitch(1), "Switch to tab 2",            Always),
        (Files, "3",     C::TabSwitch(2), "Switch to tab 3",            Always),
        (Files, "4",     C::TabSwitch(3), "Switch to tab 4",            Always),
        (Files, "5",     C::TabSwitch(4), "Switch to tab 5",            Always),
        (Files, "6",     C::TabSwitch(5), "Switch to tab 6",            Always),
        (Files, "7",     C::TabSwitch(6), "Switch to tab 7",            Always),
        (Files, "8",     C::TabSwitch(7), "Switch to tab 8",            Always),
        (Files, "9",     C::TabSwitch(8), "Switch to tab 9",            Always),
        (Files, "alt+[", C::TabPrev,      "Previous tab",               Always),
        (Files, "alt+]", C::TabNext,      "Next tab",                   Always),
        (Files, "{",     C::TabSwapPrev,  "Swap with the previous tab", Always),
        (Files, "}",     C::TabSwapNext,  "Swap with the next tab",     Always),

        // ── Input: the shared line editor (§4.2) ────────────────────────────
        // Readline's map, and nothing modal: there is no Normal mode to reach,
        // so every unmodified key types itself and only the modified chords are
        // commands. That is why no bare letter appears in this table.
        //
        // **This table is dispatched, not merely listed.** A prompt resolves
        // every chord against it before the editor's own built-in map (see the
        // app's `prompt_action`), so an `[input]` line in `keymap.toml` really
        // does move an editing key — and a chord with no row here falls back to
        // [`crate::input::InputBuffer::binding`], which is where the readline
        // vocabulary and "a printable key is text" live.
        // Copy, as a hand that has just selected a name means it. `Esc` cancels.
        (Input, "ctrl+c",      C::InputCopy,             "Copy",                               Always),
        (Input, "enter",       C::OverlaySubmit,         "Submit",                             Always),
        (Input, "esc",         C::Escape,                "Cancel",                             Always),
        (Input, "left",        C::InputMoveLeft,         "Back a character",                   Always),
        (Input, "right",       C::InputMoveRight,        "Forward a character",                Always),
        (Input, "ctrl+b",      C::InputMoveLeft,         "Back a character",                   Always),
        (Input, "ctrl+f",      C::InputMoveRight,        "Forward a character",                Always),
        (Input, "alt+b",       C::InputWordBackward,     "Back a word",                        Always),
        (Input, "alt+f",       C::InputWordForward,      "Forward a word",                     Always),
        (Input, "ctrl+left",   C::InputWordBackward,     "Back a word",                        Always),
        (Input, "ctrl+right",  C::InputWordForward,      "Forward a word",                     Always),
        (Input, "ctrl+a",      C::InputMoveBol,          "Start of line",                      Always),
        (Input, "ctrl+e",      C::InputMoveEol,          "End of line",                        Always),
        (Input, "home",        C::InputMoveBol,          "Start of line",                      Always),
        (Input, "end",         C::InputMoveEol,          "End of line",                        Always),
        (Input, "shift+left",  C::InputSelectLeft,       "Select a character back",            Always),
        (Input, "shift+right", C::InputSelectRight,      "Select a character forward",         Always),
        (Input, "shift+home",  C::InputSelectBol,        "Select to the start of the line",    Always),
        (Input, "shift+end",   C::InputSelectEol,        "Select to the end of the line",      Always),
        (Input, "ctrl+shift+left",  C::InputSelectWordBackward, "Select a word back",          Always),
        (Input, "ctrl+shift+right", C::InputSelectWordForward,  "Select a word forward",       Always),
        // The smaller word: the same motions, stopping at every `_` too. A
        // prompt takes every key before the browser sees it, so these do not
        // collide with `[files]`'s history on the same chords.
        (Input, "alt+left",    C::InputSubwordBackward,  "Back a word, stopping at _",         Always),
        (Input, "alt+right",   C::InputSubwordForward,   "Forward a word, stopping at _",      Always),
        (Input, "alt+shift+left",  C::InputSelectSubwordBackward, "Select a word back, stopping at _",    Always),
        (Input, "alt+shift+right", C::InputSelectSubwordForward,  "Select a word forward, stopping at _", Always),
        (Input, "backspace",   C::InputBackspace,        "Delete the character before",        Always),
        (Input, "delete",      C::InputDeleteUnder,      "Delete the character under",         Always),
        (Input, "ctrl+h",      C::InputBackspace,        "Delete the character before",        Always),
        (Input, "ctrl+d",      C::InputDeleteUnder,      "Delete the character under",         Always),
        (Input, "ctrl+u",      C::InputKillBol,          "Kill back to the start of the line", Always),
        (Input, "ctrl+k",      C::InputKillEol,          "Kill to the end of the line",        Always),
        (Input, "ctrl+w",      C::InputKillWordBackward, "Kill the word before",               Always),
        (Input, "alt+d",       C::InputKillWordForward,  "Kill the word after",                Always),
        (Input, "ctrl+z",      C::InputUndo,             "Undo",                               Always),
        (Input, "ctrl+y",      C::InputRedo,             "Redo",                               Always),
        // The two the editor has always answered to and the table never said
        // out loud. The sheet lists this table, so a row that is missing here
        // is a key nobody can find.
        (Input, "ctrl+shift+z", C::InputRedo,            "Redo",                               Always),
        (Input, "ctrl+[",      C::Escape,                "Cancel",                             Always),
        (Input, "ctrl+v",      C::InputPaste,            "Paste from the clipboard",           Always),

        // ── Confirm ─────────────────────────────────────────────────────────
        (Confirm, "esc",    C::OverlayClose,  "Cancel",        Always),
        (Confirm, "ctrl+c", C::OverlayClose,  "Cancel",        Always),
        (Confirm, "enter",  C::OverlaySubmit, "Confirm",       Always),
        (Confirm, "n",      C::OverlayClose,  "No",            Always),
        (Confirm, "y",      C::OverlaySubmit, "Yes",           Always),
        (Confirm, "up",     C::OverlayPrev,   "Previous line", Always),
        (Confirm, "down",   C::OverlayNext,   "Next line",     Always),
        // The conflict dialog's four answers (PLAN §5: "overwrite / skip /
        // rename / apply-to-all"). The dialog matched these keys literally
        // before they were rows, which worked and was invisible: a key with no
        // registry row is absent from the help sheet and from which-key, so the
        // only way to learn it was to be told. They are inert outside the
        // dialog because nothing else runs a conflict command.
        (Confirm, "o",      C::ConflictOverwrite, "Overwrite",    Always),
        (Confirm, "s",      C::ConflictSkip,      "Skip",         Always),
        (Confirm, "r",      C::ConflictRename,    "Rename",       Always),
        (Confirm, "a",      C::ConflictApplyAll,  "Apply to all", Always),

        // ── Pick (the `O` opener chooser) ───────────────────────────────────
        (Pick, "esc",    C::OverlayClose,  "Cancel",          Always),
        (Pick, "ctrl+c", C::OverlayClose,  "Cancel",          Always),
        (Pick, "enter",  C::OverlaySubmit, "Choose",          Always),
        (Pick, "up",     C::OverlayPrev,   "Previous option", Always),
        (Pick, "down",   C::OverlayNext,   "Next option",     Always),
        // The listing's paging keys, clamped at either end even on a card
        // whose arrows wrap. `Ctrl+↑`/`Ctrl+↓` are the preview's in Global,
        // but a card up runs only the overlay commands, so under one they
        // did nothing until these rows. The search panel's field is asked
        // first, so there `Home`, `End` and the four letters edit the query
        // and only `PgUp`/`PgDn` and `Ctrl+↑`/`Ctrl+↓` page.
        (Pick, "pageup",    C::OverlayPageUp,       "Page up",        Always),
        (Pick, "ctrl+b",    C::OverlayPageUp,       "Page up",        Always),
        (Pick, "pagedown",  C::OverlayPageDown,     "Page down",      Always),
        (Pick, "ctrl+f",    C::OverlayPageDown,     "Page down",      Always),
        (Pick, "ctrl+u",    C::OverlayHalfPageUp,   "Half page up",   Always),
        (Pick, "ctrl+up",   C::OverlayHalfPageUp,   "Half page up",   Always),
        (Pick, "ctrl+d",    C::OverlayHalfPageDown, "Half page down", Always),
        (Pick, "ctrl+down", C::OverlayHalfPageDown, "Half page down", Always),
        (Pick, "home",      C::OverlayTop,          "Go to top",      Always),
        (Pick, "end",       C::OverlayBottom,       "Go to bottom",   Always),
        // The search panel stacks on Pick; this puts ctrl+s on its help sheet.
        (Pick, "ctrl+s", C::CancelSearch,  "Cancel the search", Always),
        (Pick, "tab",    C::SearchToggle,  "Names ⟷ contents",  Always),
        // `Enter` in the search panel lists the hits in the pane; this is the
        // one-hit answer it used to be — the hit's folder, the cursor on it —
        // and the same key that answers it from the listing.
        (Pick, "alt+enter", C::Reveal,     "Go to this file's folder", Always),

        // ── Sidebar (`F6`, `g ↑`, `g ↓`) ────────────────────────────────────
        // `→` is back to the files because that is where they are. The key
        // that goes to a place under `g` goes there from here on its own: its
        // cap is on the row.
        (Sidebar, "esc",   C::OverlayClose,  "Back to the files",  Always),
        (Sidebar, "right", C::OverlayClose,  "Back to the files",  Always),
        (Sidebar, "f6",    C::OverlayClose,  "Back to the files",  Always),
        (Sidebar, "tab",   C::OverlayClose,  "Back to the files",  Always),
        (Sidebar, "enter", C::OverlaySubmit, "Open the place",     Always),
        (Sidebar, "up",    C::OverlayPrev,   "Previous place",     Always),
        (Sidebar, "down",  C::OverlayNext,   "Next place",         Always),
        (Sidebar, "home",  C::OverlayTop,    "First place",        Always),
        (Sidebar, "end",   C::OverlayBottom, "Last place",         Always),
        // The listing's paging keys, every one of them.
        (Sidebar, "pageup",         C::OverlayPageUp,       "Page up",        Always),
        (Sidebar, "ctrl+b",         C::OverlayPageUp,       "Page up",        Always),
        (Sidebar, "pagedown",       C::OverlayPageDown,     "Page down",      Always),
        (Sidebar, "ctrl+u",         C::OverlayHalfPageUp,   "Half page up",   Always),
        (Sidebar, "shift+pageup",   C::OverlayHalfPageUp,   "Half page up",   Always),
        (Sidebar, "ctrl+d",         C::OverlayHalfPageDown, "Half page down", Always),
        (Sidebar, "shift+pagedown", C::OverlayHalfPageDown, "Half page down", Always),

        // ── Tasks (`w`) ─────────────────────────────────────────────────────
        (Tasks, "esc",    C::OverlayClose, "Close the task manager", Always),
        (Tasks, "ctrl+c", C::OverlayClose, "Close the task manager", Always),
        (Tasks, "w",      C::OverlayClose, "Close the task manager", Always),
        (Tasks, "up",     C::OverlayPrev,  "Previous task",          Always),
        (Tasks, "down",   C::OverlayNext,  "Next task",              Always),
        (Tasks, "enter",  C::TaskInspect,  "Inspect the task",       Always),
        // PLAN §5's task engine is "pause/resume, cancel"; `p` is the half that
        // had no row, so it did not appear in the help sheet next to `x`.
        (Tasks, "p",      C::TaskPauseResume, "Pause / resume the task", Always),
        (Tasks, "x",      C::TaskCancel,   "Cancel the task",        Always),

        // ── Spot (`Tab`) ────────────────────────────────────────────────────
        (Spot, "esc",    C::OverlayClose,  "Close file info",            Always),
        (Spot, "ctrl+c", C::OverlayClose,  "Close file info",            Always),
        (Spot, "tab",    C::OverlayClose,  "Close file info",            Always),
        (Spot, "up",     C::OverlayPrev,   "Previous line",              Always),
        (Spot, "down",   C::OverlayNext,   "Next line",                  Always),
        (Spot, "left",   C::SpotSwipePrev, "Swipe to the previous file", Always),
        (Spot, "right",  C::SpotSwipeNext, "Swipe to the next file",     Always),
        (Spot, "c c",    C::SpotCopyCell,  "Copy the selected cell",     Always),
        // `Enter` on the focused row: the permissions card on the Permissions
        // row, the checksum on its row, and nothing where a row is only read.
        // `Space` does the smaller thing where there is one — a chip's bit —
        // and is matched by hand (the app's `overlay_literal`).
        (Spot, "enter",  C::OverlaySubmit, "Edit the permissions, or start the checksum", Always),
        // The card from anywhere on the panel, as `C` opens it from the list.
        (Spot, "C",      C::Permissions,   "Permissions…",               Always),

        // ── Help (`~` / `F1`) ───────────────────────────────────────────────
        // The sheet takes the keyboard whole while it is up, so every key that
        // walks a list has to have a row here. A page key with no row used to
        // fall through to the pane *behind* the scrim, and the list scrolled
        // under a sheet that could not show it — the reader's `PageDown` moved
        // something they could not see.
        (Help, "esc",     C::Escape,       "Clear the filter, or close", Always),
        (Help, "ctrl+c",  C::OverlayClose, "Close the help",             Always),
        // The key that opened it closes it, as `w` does for the task panel and
        // `Tab` for the spot card. Only `F1`: `?` and `~` are printable, and a
        // printable key in front of this sheet is filter text.
        (Help, "f1",      C::OverlayClose, "Close the help",             Always),
        (Help, "up",      C::OverlayPrev,  "Previous line",              Always),
        (Help, "down",    C::OverlayNext,  "Next line",                  Always),
        (Help, "pageup",  C::HelpPageUp,       "A page up",              Always),
        (Help, "pagedown",C::HelpPageDown,     "A page down",            Always),
        (Help, "ctrl+u",  C::HelpHalfPageUp,   "Half a page up",         Always),
        (Help, "ctrl+d",  C::HelpHalfPageDown, "Half a page down",       Always),
        // `home`/`end` rather than `g g`/`G`: the sheet's other job is to be
        // typed into, and a `g` that armed a chord would be a `g` the filter
        // never received.
        (Help, "home",    C::HelpTop,          "First binding",          Always),
        (Help, "end",     C::HelpBottom,       "Last binding",           Always),
        (Help, "f",       C::HelpFilter,   "Filter — or just type",      Always),

        // ── Palette (`Ctrl+p`, §4.4) ────────────────────────────────────────
        (Palette, "esc",    C::OverlayClose,  "Close the palette", Always),
        (Palette, "ctrl+c", C::OverlayClose,  "Close the palette", Always),
        (Palette, "ctrl+p", C::OverlayClose,  "Close the palette", Always),
        (Palette, "enter",  C::OverlaySubmit, "Run the command",   Always),
        (Palette, "up",     C::OverlayPrev,   "Previous command",  Always),
        (Palette, "down",   C::OverlayNext,   "Next command",      Always),
    ];

    let mut km = Registry::new();
    for (context, keys, command, description, when) in rows {
        let seq = parse_sequence(keys).unwrap_or_else(|e| panic!("default keymap: `{keys}`: {e}"));
        if let Err(e) = km.register(*context, seq, *command, *description, *when) {
            panic!("default keymap: `{keys}`: {e}");
        }
    }

    // The platform's conventions over the table, before any `keymap.toml`
    // (05-defaults-and-config.md §3): on macOS, where Cmd reads as `ctrl`,
    // Cmd+C copies rather than closing a tab, Cmd+W closes one, Cmd+V pastes,
    // Cmd+Q quits and Cmd+C in a field copies from it. Each replaces what the
    // table bound to its keys. Empty on Linux and Windows.
    for (context, keys, id, description) in crate::platform::defaults::KEYMAP_OVERRIDES {
        let context = Context::from_name(context)
            .unwrap_or_else(|| panic!("platform keymap: `{keys}`: no context `{context}`"));
        let seq = parse_sequence(keys).unwrap_or_else(|e| panic!("platform keymap: `{keys}`: {e}"));
        let command = Command::from_id(id)
            .unwrap_or_else(|| panic!("platform keymap: `{keys}`: no command `{id}`"));
        km.unbind(context, &seq);
        if let Err(e) = km.register(context, seq, command, *description, Always) {
            panic!("platform keymap: `{keys}`: {e}");
        }
    }

    // The `g <key>` bookmark rows come from the config table so that the paths
    // and the chords stay a single list (PLAN §3).
    let warnings = km.apply_bookmarks(&crate::config::default_bookmarks(), Path::new("<defaults>"));
    assert!(
        warnings.is_empty(),
        "default bookmarks are not bindable: {warnings:?}"
    );

    km
}
