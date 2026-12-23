//! Every command delightfile can be asked to run, as one flat enum.
//!
//! It is flat and `Copy` on purpose. A command is an *identity*, not a payload:
//! the keymap, the which-key card, the `?` help browser and the command palette
//! all need to compare, sort and list commands, and the moment one variant
//! carries a `String` the whole registry stops being cheap to pass around. The
//! two variants that do carry data (`Goto`, `TabSwitch`) carry a small index
//! into a table that lives in config, which keeps the enum `Copy` and keeps the
//! bookmark *paths* where a user can change them (PLAN §3).
//!
//! Every variant has a stable kebab-case id, because that id is the vocabulary
//! of `keymap.toml` — see [`super`]'s header for the file format. Ids are not
//! generated from the variant name at runtime; they are written out, so
//! renaming a variant cannot silently break a user's config.

macro_rules! commands {
    ($($variant:ident => $id:literal),* $(,)?) => {
        /// One thing delightfile can do.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Command {
            $($variant,)*
            /// Jump to bookmark *n* of the `[goto]` table (PLAN §3), 0-based.
            /// The index rather than the path so the enum stays `Copy` and the
            /// paths stay editable.
            Goto(u8),
            /// Switch to tab *n*, 0-based — the `1`–`9` row.
            TabSwitch(u8),
        }

        impl Command {
            /// The stable id used in `keymap.toml` and the command palette.
            pub fn id(self) -> String {
                match self {
                    $(Command::$variant => $id.to_string(),)*
                    Command::Goto(n) => format!("goto-{}", n + 1),
                    Command::TabSwitch(n) => format!("tab-switch-{}", n + 1),
                }
            }

            /// The inverse of [`Command::id`].
            pub fn from_id(id: &str) -> Option<Command> {
                Some(match id {
                    $($id => Command::$variant,)*
                    _ => return indexed_from_id(id),
                })
            }

            /// Every non-indexed command, for the palette's "what else is
            /// there" list and for the round-trip test.
            pub fn all() -> Vec<Command> {
                vec![$(Command::$variant,)*]
            }
        }
    };
}

/// The two commands whose id carries a slot number.
fn indexed_from_id(id: &str) -> Option<Command> {
    if let Some(n) = id.strip_prefix("goto-").and_then(parse_slot) {
        return Some(Command::Goto(n));
    }
    id.strip_prefix("tab-switch-")
        .and_then(parse_slot)
        .map(Command::TabSwitch)
}

/// `"3"` → `Some(2)`. 1-based in the id because a person writing `goto-1`
/// means the first one; rejected past 99 so a typo cannot become a slot.
fn parse_slot(text: &str) -> Option<u8> {
    let n: u8 = text.parse().ok()?;
    if n == 0 || n > 99 {
        return None;
    }
    Some(n - 1)
}

commands! {
    // ── Global ────────────────────────────────────────────────────────────
    Escape => "escape",
    Quit => "quit",
    QuitNoCwdFile => "quit-no-cwd-file",
    CloseTab => "close-tab",
    NewWindow => "new-window",
    CommandPalette => "command-palette",
    Help => "help",
    // `F10`: the menu under the button at the top row's leading end — every
    // command a person might not know the key for, in one place the pointer
    // can reach (and F10, because it is the key that opens a program's menu
    // on every desktop this runs on).
    AppMenu => "app-menu",
    Undo => "undo",
    Redo => "redo",
    // The journal as a list: every step `u` could take back and `U` could do
    // again, and a way to walk any number of them at once. **Unbound by
    // default** — the app menu's Edit ▸ Undo history… and the palette are its
    // doors, and a `keymap.toml` line puts it on a key.
    UndoHistory => "undo-history",

    // ── Cursor & navigation (PLAN §4.1) ───────────────────────────────────
    CursorUp => "cursor-up",
    CursorDown => "cursor-down",
    CursorTop => "cursor-top",
    CursorBottom => "cursor-bottom",
    HalfPageUp => "half-page-up",
    HalfPageDown => "half-page-down",
    PageUp => "page-up",
    PageDown => "page-down",
    Leave => "leave",
    // The same way up, for the hands that press Backspace and the toolbar's
    // arrow. Apart from `Leave` because of the grid, where `←` is the tile to
    // the left and these still mean the folder above.
    GoUp => "go-up",
    // `→`. A directory is a place and an archive is a place; a file is not, so
    // on one this does nothing at all (PLAN §2.1). It is deliberately not
    // "open": `→` is a navigation key, and a navigation key that could launch
    // a video player is a key you stop pressing.
    EnterDirectory => "enter-directory",
    HistoryBack => "history-back",
    HistoryForward => "history-forward",
    GotoGitRoot => "goto-git-root",
    GotoInteractive => "goto-interactive",
    // `g b`: put the folder on screen on the Places list, or take it off. The
    // pins live in the state file rather than in `[goto]`, which is the
    // owner's to write (see `crate::state::pins`).
    PinToggle => "pin-toggle",
    // `Ctrl+l`: the `Go to:` prompt the last breadcrumb opens on a click,
    // seeded with where you are. The keyboard's door to it, because a file
    // manager that is keyboard-first cannot have a path field only the mouse
    // can reach.
    GotoPath => "goto-path",
    FollowSymlink => "follow-symlink",
    FuzzyJump => "fuzzy-jump",
    ZoxideJump => "zoxide-jump",

    // `F5`: read the folder again. The watcher keeps a local folder current by
    // itself; this is for the ones nothing watches — a server, a network
    // share — and for the hand that presses it anyway.
    Refresh => "refresh",

    // ── Selection ─────────────────────────────────────────────────────────
    ToggleSelect => "toggle-select",
    SelectAll => "select-all",
    InvertSelection => "invert-selection",
    VisualMode => "visual-mode",
    VisualUnset => "visual-unset",

    // ── File operations (PLAN §5) ─────────────────────────────────────────
    Open => "open",
    OpenInteractive => "open-interactive",
    // `Ctrl+Enter`: what a picker session's primary button does — Select,
    // Choose folder or Save, by the dialog. The keyboard's door to it,
    // because `Enter` walks into a folder and a folder dialog still has to be
    // answerable without the mouse. Nothing at all outside a picker.
    Choose => "choose",
    // `Alt+Enter`: go to the folder the file under the cursor is in, with the
    // cursor on it. Only a search's hits have rows that are somewhere else —
    // in the listing and in the panel alike — so everywhere else it says the
    // file is already in its folder.
    Reveal => "reveal",
    Yank => "yank",
    YankCut => "yank-cut",
    Unyank => "unyank",
    Paste => "paste",
    PasteForce => "paste-force",
    // `alt+p`: the yank, synced rather than pasted — only what differs is
    // copied, flushed to the disk, and read back to prove it (`df_core::sync`).
    PasteSync => "paste-sync",
    CopyToClipboard => "copy-to-clipboard",
    // The three link operations. **Unbound by default**: `-` and `_` are the
    // view-scale keys now (PLAN §4.1), and a symlink is a thing people do
    // deliberately once a month rather than reach for by muscle memory. They
    // are still commands, so a `keymap.toml` can put them back on any key —
    // which is the whole reason the id vocabulary exists.
    SymlinkAbsolute => "symlink-absolute",
    SymlinkRelative => "symlink-relative",
    Hardlink => "hardlink",
    Trash => "trash",
    DeletePermanently => "delete-permanently",
    Create => "create",
    // `Ctrl+Shift+N`: the same prompt, making a folder of whatever name it is
    // given, so nobody has to know that `a` makes one of a name ending in `/`.
    NewFolder => "new-folder",
    Rename => "rename",
    RenameEmptyStem => "rename-empty-stem",
    // `T`: the `Tags:` prompt over the selection or the row under the cursor
    // (`crate::fs::tags`) — the tags a file carries in its `user.xdg.tags`.
    Tag => "tag",
    Shell => "shell",
    ShellBlock => "shell-block",
    // `Ctrl+t`: the `terminal-here` opener, handed the folder on screen — the
    // same opener the `*/` rule offers on a folder's row, run the way `o` runs
    // one, so a terminal of your own choosing is one key from any folder.
    TerminalHere => "terminal-here",
    // `M`: the Places card — drives, phones and cameras, network shares and
    // cloud remotes, pins. The id is the one it had when the card was only
    // the disks, so a `keymap.toml` that names it still does.
    MountManager => "mount-manager",
    // Archives, browsed as directories and unpacked (PLAN §7.3). Both act on
    // the hovered archive in a real directory, and on the archive being
    // browsed when the list pane is inside one.
    ArchiveExtractHere => "archive-extract-here",
    ArchiveExtractSubfolder => "archive-extract-subfolder",
    // The other direction: the selection packed into one new archive, its
    // format chosen by the extension typed into the prompt.
    ArchiveCreate => "archive-create",
    // The selection, or the row under the cursor, through the print card to
    // CUPS — what the `print` opener does from `O`.
    // **Unbound by default**: `Ctrl+p` is the command palette and stays so,
    // the app menu's Edit ▸ Print… and the palette are its doors, and a
    // `keymap.toml` line puts it on a key.
    Print => "print",
    // Photo edits over the selection, or the row under the cursor, done by
    // delightviewer's headless modes (`df-app`'s `photoedit`): the look copied
    // in the viewer pasted onto every picture, the edited ones (and the RAWs)
    // exported as JPEGs beside them, or their stored edits forgotten. Pictures
    // only, on local files. **Unbound by default**: the palette and the row
    // menu's Photo edits list are their doors, and a `keymap.toml` line puts
    // any of them on a key.
    PasteLook => "paste-look",
    ExportEdits => "export-edits",
    ClearEdits => "clear-edits",
    // `C`: the permissions card over the selection, or the row under the
    // cursor — the nine bits as a grid, the octal under it, and for a
    // folder, everything inside it too (`ops::mode`).
    Permissions => "permissions",
    // The trash, browsed as a directory (PLAN §7.4). `OpenTrash` is `g t` — the
    // slot yazi spent on `/tmp`, which this plan dropped. Restore and purge are
    // *not* commands of their own: inside the trash view `Enter`/`r` restore and
    // `D` purges, so the keys keep the meanings they already have and the trash
    // needs no second keymap to learn.
    OpenTrash => "open-trash",
    EmptyTrash => "empty-trash",
    // The snapshots the machine already keeps (ZFS, snapper, Timeshift), read
    // as earlier versions (`plans/snapshots/`). `g S` lists the snapshots that
    // hold this folder and goes into one; `g V` lists the earlier versions of
    // the file under the cursor. Restoring is not a command of its own: in a
    // snapshot `r` restores, the trash view's rule again.
    Snapshots => "snapshots",
    Versions => "versions",
    // Carrying files from several directories (PLAN §7.1): `b` adds the
    // targets to the clipboard or takes them back out, and `B` shows the tray
    // that lists what it holds. The clipboard is the one carried set — there
    // is no second container for these to fill.
    YankToggle => "yank-toggle",
    YankShow => "yank-show",

    // ── View ──────────────────────────────────────────────────────────────
    ToggleHidden => "toggle-hidden",
    Spot => "spot",
    TasksShow => "tasks-show",
    SeekPreviewUp => "seek-preview-up",
    SeekPreviewDown => "seek-preview-down",
    ToggleView => "toggle-view",
    // The view-scale ladder (`df_core::config::ViewScale`): one axis from the
    // compact list to the thumbnail grid, walked a step at a time. `ToggleView`
    // is still the jump between the grid and whatever list step you were last
    // at, which is the thing a toggle is good for and a ladder is not.
    ViewScaleUp => "view-scale-up",
    ViewScaleDown => "view-scale-down",
    // Straight to one step of the ladder rather than one step along it: the
    // app menu's View radios. **Unbound by default** — four more keys for
    // what `-` and `=` already reach would be four keys to learn for nothing —
    // but commands all the same, so a `keymap.toml` can put a favourite step
    // on a key of its own.
    ViewScaleCompact => "view-scale-compact",
    ViewScaleComfortable => "view-scale-comfortable",
    ViewScaleRoomy => "view-scale-roomy",
    ViewScaleGrid => "view-scale-grid",
    // The panes (PLAN §2): fold the parent or the preview away, or open it
    // again, and put both dividers back where the config's `ratio` has them.
    // The pointer's own way to all three is the dividers themselves — a
    // double click folds, a drag past a pane's minimum folds, and a drag back
    // to home snaps there — so these are **unbound by default**, as the view
    // steps are: they are the app menu's View rows, and commands so that a
    // `keymap.toml` can put any of them on a key.
    ToggleParent => "toggle-parent",
    TogglePreview => "toggle-preview",
    ResetPanes => "reset-panes",
    // What the left pane shows: the places, or the folder this one is in.
    // Remembered, and **unbound by default** for the reason the rows above are.
    ToggleSidebar => "toggle-sidebar",
    // The keyboard into the left pane's places: `F6` on the folder this one
    // is, `g ↑`/`g ↓` a step from it. From there the `[sidebar]` table has the
    // keys until one of them opens a place or goes back to the files.
    SidebarFocus => "sidebar-focus",
    SidebarUp => "sidebar-up",
    SidebarDown => "sidebar-down",
    // Whether an unmodified letter is a command or the start of a file's name
    // (`[mgr] type_to_jump`). Remembered too, and reached from the app menu's
    // Find list and the palette, which both work whichever way it is set.
    ToggleTypeToJump => "toggle-type-to-jump",
    // Light or dark for this session, over `[flavor] mode`: follow the
    // desktop, or hold one side whatever it says. **Unbound by default**, as
    // the panes' rows are — they are the app menu's Appearance radios — and
    // never written back: the config says what a window opens as, and this
    // says what this one is showing now.
    ThemeAuto => "theme-auto",
    ThemeDark => "theme-dark",
    ThemeLight => "theme-light",

    // ── Copy the path, in its four useful shapes, plus the contents ───────
    CopyPath => "copy-path",
    CopyDirname => "copy-dirname",
    CopyFilename => "copy-filename",
    CopyStem => "copy-stem",
    CopyFileText => "copy-file-text",

    // ── Linemode (PLAN §4.1 `m` chord) ────────────────────────────────────
    LinemodeSize => "linemode-size",
    LinemodePermissions => "linemode-permissions",
    LinemodeBtime => "linemode-btime",
    LinemodeMtime => "linemode-mtime",
    LinemodeOwner => "linemode-owner",
    LinemodeTags => "linemode-tags",
    LinemodeNone => "linemode-none",
    // Not a linemode but the thing that replaces one: PLAN §7.3's "what's big"
    // mode, where the right-hand column becomes a usage bar and directories
    // grow real recursive sizes.
    DiskUsage => "disk-usage",

    // ── Search, filter, find ──────────────────────────────────────────────
    Filter => "filter",
    FindNext => "find-next",
    FindPrev => "find-prev",
    FindArrowNext => "find-arrow-next",
    FindArrowPrev => "find-arrow-prev",
    SearchName => "search-name",
    SearchContent => "search-content",
    CancelSearch => "cancel-search",
    // Inside the search panel: the same query, asked of the other tool —
    // names become contents and contents names.
    SearchToggle => "search-toggle",

    // ── Sort (PLAN §4.1 `,` chord) ────────────────────────────────────────
    SortMtime => "sort-mtime",
    SortMtimeReverse => "sort-mtime-reverse",
    SortBtime => "sort-btime",
    SortBtimeReverse => "sort-btime-reverse",
    SortExtension => "sort-extension",
    SortExtensionReverse => "sort-extension-reverse",
    SortAlphabetical => "sort-alphabetical",
    SortAlphabeticalReverse => "sort-alphabetical-reverse",
    SortNatural => "sort-natural",
    SortNaturalReverse => "sort-natural-reverse",
    SortSize => "sort-size",
    SortSizeReverse => "sort-size-reverse",
    SortRandom => "sort-random",

    // ── Tabs (PLAN §2) ────────────────────────────────────────────────────
    TabCreate => "tab-create",
    TabPrev => "tab-prev",
    TabNext => "tab-next",
    TabSwapPrev => "tab-swap-prev",
    TabSwapNext => "tab-swap-next",

    // ── Transport, global on the hovered media file (PLAN §4.3) ───────────
    PlayPause => "play-pause",
    ShuttleReverse => "shuttle-reverse",
    ShuttleForward => "shuttle-forward",
    ToggleLoop => "toggle-loop",
    PrevEdge => "prev-edge",
    NextEdge => "next-edge",
    SkipBack => "skip-back",
    SkipForward => "skip-forward",
    VolumeUp => "volume-up",
    VolumeDown => "volume-down",
    FrameStepBack => "frame-step-back",
    FrameStepForward => "frame-step-forward",
    Mute => "mute",

    // ── The preview, driven from the list (PLAN §4.3) ─────────────────────
    // The keyboard never enters the preview pane, so these act on whatever the
    // list's cursor is standing on. Their keys are the modified ones, because
    // the plain ones belong to the list and always did.
    PreviewUp => "preview-up",
    PreviewDown => "preview-down",
    PreviewLeft => "preview-left",
    PreviewRight => "preview-right",
    PreviewHalfPageUp => "preview-half-page-up",
    PreviewHalfPageDown => "preview-half-page-down",
    PreviewPageDown => "preview-page-down",
    PreviewTop => "preview-top",
    PreviewBottom => "preview-bottom",
    PreviewZoomIn => "preview-zoom-in",
    PreviewZoomOut => "preview-zoom-out",
    PreviewZoomReset => "preview-zoom-reset",

    // ── Overlay contexts ──────────────────────────────────────────────────
    OverlayClose => "overlay-close",
    OverlaySubmit => "overlay-submit",
    OverlayPrev => "overlay-prev",
    OverlayNext => "overlay-next",
    // A `[pick]` card's paging, which stops at either end even where its
    // arrows wrap. Commands of their own rather than `[pick]` rows pointing
    // at the listing's `page-up`/`cursor-top`, for the reason the help
    // sheet's are (below): `Registry::binding_label` would teach `g g` as
    // "Home" in the palette, the which-key card and the sheet.
    OverlayPageUp => "overlay-page-up",
    OverlayPageDown => "overlay-page-down",
    OverlayHalfPageUp => "overlay-half-page-up",
    OverlayHalfPageDown => "overlay-half-page-down",
    OverlayTop => "overlay-top",
    OverlayBottom => "overlay-bottom",
    TaskInspect => "task-inspect",
    TaskCancel => "task-cancel",
    TaskPauseResume => "task-pause-resume",
    // The four answers to a name collision (PLAN §5). They are commands rather
    // than keys the dialog reads for itself so that they appear in the help
    // sheet and the which-key card like everything else — a dialog whose keys
    // are invisible to the registry is a dialog whose keys are undiscoverable.
    ConflictOverwrite => "conflict-overwrite",
    ConflictSkip => "conflict-skip",
    ConflictRename => "conflict-rename",
    ConflictApplyAll => "conflict-apply-all",
    SpotSwipePrev => "spot-swipe-prev",
    SpotSwipeNext => "spot-swipe-next",
    SpotCopyCell => "spot-copy-cell",
    HelpFilter => "help-filter",
    // The sheet's own paging, rather than `[help]` rows pointing at the
    // listing's `page-up`/`cursor-top`. Sharing those would have been fewer
    // variants and one wrong answer: `Registry::binding_label` teaches the
    // cheapest chord a command has, so a `[help]` row on `Home` would have
    // retaught `g g` as "Home" in the palette, the which-key card and the
    // sheet itself. A surface with its own paging gets its own commands, as
    // the preview pane's already do.
    HelpPageUp => "help-page-up",
    HelpPageDown => "help-page-down",
    HelpHalfPageUp => "help-half-page-up",
    HelpHalfPageDown => "help-half-page-down",
    HelpTop => "help-top",
    HelpBottom => "help-bottom",

    // ── Input: the shared line editor (PLAN §4.2) ─────────────────────────
    // Plain-editor commands only. The modal half — `input-insert`,
    // `input-visual`, `input-cut`, the operators — is gone with the modes
    // themselves: in a prompt with no Normal mode, `d` types a `d`.
    InputMoveLeft => "input-move-left",
    InputMoveRight => "input-move-right",
    InputMoveBol => "input-move-bol",
    InputMoveEol => "input-move-eol",
    InputWordForward => "input-word-forward",
    InputWordBackward => "input-word-backward",
    InputSelectLeft => "input-select-left",
    InputSelectRight => "input-select-right",
    InputSelectBol => "input-select-bol",
    InputSelectEol => "input-select-eol",
    InputSelectWordForward => "input-select-word-forward",
    InputSelectWordBackward => "input-select-word-backward",
    // The smaller word, which stops at `_` as well (see `crate::input`'s
    // header on the two sizes of word).
    InputSubwordForward => "input-subword-forward",
    InputSubwordBackward => "input-subword-backward",
    InputSelectSubwordForward => "input-select-subword-forward",
    InputSelectSubwordBackward => "input-select-subword-backward",
    InputBackspace => "input-backspace",
    InputDeleteUnder => "input-delete-under",
    InputKillBol => "input-kill-bol",
    InputKillEol => "input-kill-eol",
    InputKillWordBackward => "input-kill-word-backward",
    InputKillWordForward => "input-kill-word-forward",
    InputUndo => "input-undo",
    InputRedo => "input-redo",
    // The one input command the buffer cannot serve on its own: the text has to
    // be fetched from the system clipboard first, which is a round trip the app
    // makes and the editor knows nothing about.
    InputPaste => "input-paste",
    // Its other half: the field's selection, or the whole text when nothing
    // is selected, handed to the system clipboard, which the editor does not
    // own either. Ctrl+c, and Cmd+C on macOS.
    InputCopy => "input-copy",
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The id is the user-facing name of a command, so it has to survive a
    /// round trip — a `keymap.toml` written against the palette's list must
    /// parse back to the same command.
    #[test]
    fn every_id_round_trips() {
        for cmd in Command::all() {
            let id = cmd.id();
            assert_eq!(Command::from_id(&id), Some(cmd), "{id}");
        }
        for n in 0..9u8 {
            assert_eq!(
                Command::from_id(&Command::Goto(n).id()),
                Some(Command::Goto(n))
            );
            assert_eq!(
                Command::from_id(&Command::TabSwitch(n).id()),
                Some(Command::TabSwitch(n))
            );
        }
    }

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<String> = Command::all().iter().map(|c| c.id()).collect();
        ids.sort();
        let before = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), before, "two commands share an id");
    }

    #[test]
    fn unknown_ids_are_none() {
        assert_eq!(Command::from_id("nope"), None);
        assert_eq!(Command::from_id("goto-0"), None);
        assert_eq!(Command::from_id("goto-x"), None);
    }
}
