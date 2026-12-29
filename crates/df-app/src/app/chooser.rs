//! The file picker (`--portal`, `--chooser-file`): choosing, its type
//! filters, the save-as name, and the pick button.
//!
//! A child of `app` for the reason the other surfaces' glue is: it needs the
//! private fields.

use std::path::{Path, PathBuf};
use std::time::Instant;

use df_core::input::InputBuffer;
use df_core::text::grouped;

use super::{
    file_name, picker_line, save_target, App, Dialog, Quit, SaveAs, Showing, SAVE_NAMED_GREETING,
};
use crate::chrome;
use crate::cli::PickMode;
use crate::dialog::{Confirm, ConfirmKind};
use crate::input::PromptKind;
use crate::menu::{self, Menu};
use crate::tab::Virtual;

impl App {
    /// `Enter` in a `--chooser-file` session: hand these paths back to
    /// whatever opened the dialog, and end.
    ///
    /// Refused inside a virtual listing — see [`App::refuse_virtual_pick`].
    /// Refused too when a one-file dialog has somehow been handed several.
    /// Nothing in that mode marks a second row — not `Space`, not a click, not
    /// a band — so this is belt and braces: a selection that got there by a
    /// route nobody thought of must not reach a dialog that would take the
    /// first line and drop the rest without a word.
    pub(super) fn choose(&mut self, now: Instant) {
        if self.refuse_virtual_pick(now) {
            return;
        }
        let picked = self.targets();
        if picked.is_empty() {
            return;
        }
        if picked.len() > 1 && self.single_pick() {
            self.toasts.notice(self.one_only(), now);
            return;
        }
        self.pick(picked);
    }

    /// The pick itself: remember what was picked and end the session, which
    /// is where `finish` writes it.
    pub(super) fn pick(&mut self, paths: Vec<PathBuf>) {
        self.chosen = paths;
        self.quit = Some(Quit::Chosen);
    }

    /// Whether the listing on screen is one no pick can come from, saying so
    /// when it is.
    ///
    /// An archive member, a remote file and a trashed file all have paths
    /// that read perfectly well in this window and mean nothing to the program
    /// on the other end of the pipe — it will try to `open(2)` them. Saying so
    /// is the only honest answer; silently handing over a path that does not
    /// exist would surface as the *browser* failing to upload, three programs
    /// away from the mistake.
    pub(super) fn refuse_virtual_pick(&mut self, now: Instant) -> bool {
        let Some(kind) = self.tab().virtual_kind() else {
            return false;
        };
        let where_ = match kind {
            Virtual::Archive => "inside an archive",
            Virtual::Remote => "on a remote service",
            Virtual::Trash => "in the trash",
            // A search's hits are files at their own paths: a dialog can be
            // answered from a search as well as from a folder.
            Virtual::Hits => return false,
        };
        self.toasts.error(
            format!("Nothing {where_} can be picked — it has no path on this machine"),
            now,
        );
        true
    }

    /// The type filters the dialog offered, in its order. Empty outside a
    /// picker, and in a picker whose caller offered none.
    pub(super) fn type_filters(&self) -> &[crate::cli::TypeFilter] {
        self.chooser
            .as_ref()
            .map_or(&[], |chooser| chooser.filters.as_slice())
    }

    /// Which filter is the dialog's chosen one: `current_filter`, or the first
    /// when that names none.
    pub(super) fn active_type_index(&self) -> Option<usize> {
        let chooser = self.chooser.as_ref()?;
        match chooser.filters.len() {
            0 => None,
            count if chooser.current_filter < count => Some(chooser.current_filter),
            _ => Some(0),
        }
    }

    pub(super) fn active_type(&self) -> Option<&crate::cli::TypeFilter> {
        self.type_filters().get(self.active_type_index()?)
    }

    /// The filter narrowing the listings right now: the active one, while the
    /// ladder is on its first rung.
    pub(super) fn narrowing(&self) -> Option<&crate::cli::TypeFilter> {
        self.active_type()
            .filter(|_| self.showing == Showing::Filtered)
    }

    /// Put the ladder's rung into force: into `mgr`, which every listing
    /// opened from here on is built from, and into every listing already open,
    /// in every tab — the rung is the session's, not a tab's.
    ///
    /// It overrides `show_hidden` in both directions: a dialog asking for
    /// images opens without dotfiles for someone whose file manager shows
    /// them, and the last rung shows them to someone whose does not.
    ///
    /// A session without filters is left exactly as it is. `.` is its plain
    /// toggle, and this has nothing to say there.
    pub(super) fn apply_showing(&mut self) {
        if self.type_filters().is_empty() {
            return;
        }
        let show = self.showing == Showing::Everything;
        let types = self.narrowing().cloned();
        self.mgr.show_hidden = show;
        self.mgr.types = types.clone();
        for tab in self.tabs.iter_mut() {
            tab.cwd.dir.set_show_hidden(show);
            tab.cwd.dir.set_types(types.clone());
            if let Some(parent) = &mut tab.parent {
                parent.dir.set_show_hidden(show);
                parent.dir.set_types(types.clone());
            }
            tab.sync_parent_marker();
        }
    }

    pub(super) fn set_showing(&mut self, showing: Showing) {
        self.showing = showing;
        self.apply_showing();
    }

    /// `.` in a dialog with type filters: the next rung, said in a toast,
    /// since what changed is which rows are *missing* and that is the one
    /// change a glance at the list cannot confirm.
    pub(super) fn step_showing(&mut self, now: Instant) {
        self.set_showing(self.showing.next());
        let message = match (self.showing, self.active_type()) {
            (Showing::Filtered, Some(active)) => format!("{} only", active.name),
            (Showing::Everything, _) => "All files, hidden too".to_string(),
            _ => menu::ALL_FILES.to_string(),
        };
        self.toasts.notice(message, now);
    }

    /// A filter chosen from the chip's list or the app menu's: it becomes the
    /// dialog's active one, and the ladder goes back to its first rung so the
    /// choice is what is shown.
    pub(super) fn choose_type(&mut self, index: usize) {
        let Some(chooser) = self.chooser.as_mut() else {
            return;
        };
        if index >= chooser.filters.len() {
            return;
        }
        chooser.current_filter = index;
        self.set_showing(Showing::Filtered);
    }

    /// What the type chip says this frame, in a dialog with filters: the
    /// active filter's name, or "All files" on the two rungs that show more.
    pub(super) fn type_chip(&self) -> Option<chrome::Types<'_>> {
        let active = self.active_type()?;
        let narrowing = self.showing == Showing::Filtered;
        Some(chrome::Types {
            label: if narrowing {
                active.name.as_str()
            } else {
                menu::ALL_FILES
            },
            narrowing,
            open: self
                .menu
                .as_ref()
                .is_some_and(|menu| menu.live() && menu.kind == menu::Kind::Types),
        })
    }

    /// The type radios the chip's list and the app menu's "File type" list
    /// both show. Empty without filters.
    pub(super) fn type_items(&self) -> Vec<menu::Item> {
        if self.type_filters().is_empty() {
            return Vec::new();
        }
        let active = self
            .active_type_index()
            .filter(|_| self.showing == Showing::Filtered);
        menu::type_items(
            self.type_filters()
                .iter()
                .map(|filter| filter.name.as_str()),
            active,
        )
    }

    /// A click on the type chip: the dialog's filters, hanging from it.
    pub(super) fn open_types_menu(&mut self, chip: egui::Rect) {
        let items = self.type_items();
        if items.is_empty() {
            return;
        }
        // One menu at a time: this replaces whichever was up.
        self.show_menu(Menu::types(chip, items));
        self.clicks.reset();
    }

    /// Which dialog this is, when it is one.
    pub(super) fn pick_mode(&self) -> Option<PickMode> {
        self.chooser.as_ref().map(crate::cli::Chooser::mode)
    }

    /// Whether this is a dialog that takes one path, and so holds the
    /// selection to one row.
    pub(super) fn single_pick(&self) -> bool {
        self.chooser
            .as_ref()
            .is_some_and(|chooser| !chooser.multiple)
    }

    /// The refusal a one-path dialog gives a second one, in the noun the
    /// dialog is asking for.
    pub(super) fn one_only(&self) -> &'static str {
        match self.pick_mode() {
            Some(PickMode::Folder) => "This dialog takes one folder",
            _ => "This dialog takes one file",
        }
    }

    /// A selection command a one-path dialog has no use for — `Ctrl+a`,
    /// `Ctrl+r`, `v` — refused with a word rather than quietly marking rows
    /// the pick would then turn down. Returns whether it was refused.
    pub(super) fn refuse_many(&mut self, now: Instant) -> bool {
        if !self.single_pick() {
            return false;
        }
        self.toasts.notice(self.one_only(), now);
        true
    }

    /// `Enter` in a picker session, by dialog.
    ///
    /// A directory is still *entered*, which is the only way to walk to what
    /// you came for — except in a folder dialog with something selected, and
    /// a file dialog with something selected, where the selection wins over
    /// the row under the cursor exactly as [`Self::targets`] has it. A save
    /// ignores the selection: it takes one name, the row the cursor is on.
    pub(super) fn picker_enter(&mut self, now: Instant) {
        let Some(mode) = self.pick_mode() else {
            return;
        };
        let dir = &self.tab().cwd.dir;
        let cursor = dir
            .cursor_entry()
            .map(|entry| (entry.path.clone(), entry.is_dir()));
        let selecting = dir.selected_count() > 0 && mode != PickMode::Save;
        match cursor {
            Some((path, true)) if !selecting => self.navigate(path, now),
            _ => match mode {
                PickMode::File | PickMode::Files => self.choose(now),
                PickMode::Folder => self.choose_folder(now),
                PickMode::Save => {
                    if let Some((path, _)) = cursor {
                        self.pick_row(&path, now);
                    }
                }
            },
        }
    }

    /// One row, picked on its own — a double-click, the menu's "Open", or
    /// `Enter` in a save — by the rules of the dialog it was picked in.
    ///
    /// A file dialog takes the file. A folder dialog takes the folder the
    /// file is *in*: the row is how you said which directory you meant, and
    /// the directory is what the dialog can use. A save aims at that file,
    /// asking first if it is not the one the dialog suggested.
    pub(super) fn pick_row(&mut self, path: &Path, now: Instant) {
        let Some(mode) = self.pick_mode() else {
            return;
        };
        if self.refuse_virtual_pick(now) {
            return;
        }
        match mode {
            PickMode::File | PickMode::Files => self.pick(vec![path.to_path_buf()]),
            PickMode::Folder => {
                // The folder the row is in — which in a search's hits is the
                // hit's own, not the root the search ran in.
                let folder = match (&self.tab().hits, path.parent()) {
                    (Some(_), Some(parent)) => parent.to_path_buf(),
                    _ => self.cwd(),
                };
                self.pick(vec![folder]);
            }
            PickMode::Save => self.save_to(path.to_path_buf(), now),
        }
    }

    /// A folder dialog's "Choose folder": the selected folders when any are
    /// selected, the folder on screen when none are.
    ///
    /// Selected *files* do not count. A folder dialog's selection can only
    /// usefully hold folders, and a selection of three photos standing in for
    /// "the folder they are in" would be a guess at what was meant; with no
    /// folder among them the answer is the one with nothing to guess, the
    /// directory you are in.
    pub(super) fn choose_folder(&mut self, now: Instant) {
        if self.refuse_virtual_pick(now) {
            return;
        }
        let dir = &self.tab().cwd.dir;
        let mut folders: Vec<PathBuf> = dir
            .entries()
            .iter()
            // The marks the eye can see: one the `f` query hides is not
            // picked ([`df_core::fs::DirState::acts_on`]).
            .filter(|entry| entry.is_dir() && dir.acts_on(&entry.name))
            .map(|entry| entry.path.clone())
            .collect();
        if folders.is_empty() {
            // The folder on screen — which over a search's hits is not the
            // root they are named from but the folder the cursor's row is in,
            // the one a pick of that row answers with too (`pick_row`).
            let here = match &self.tab().hits {
                Some(_) => dir
                    .cursor_entry()
                    .and_then(|entry| entry.path.parent())
                    .map(Path::to_path_buf),
                None => None,
            };
            folders.push(here.unwrap_or_else(|| self.cwd()));
        }
        if folders.len() > 1 && self.single_pick() {
            self.toasts.notice(self.one_only(), now);
            return;
        }
        self.pick(folders);
    }

    /// A save aimed at `target`: picked outright when it is new or is the
    /// name the dialog suggested, and asked about first when it is somebody's
    /// existing file.
    ///
    /// `symlink_metadata` rather than `exists`: a link whose target has gone
    /// is still a name that is taken, and saving over it replaces the link.
    pub(super) fn save_to(&mut self, target: PathBuf, now: Instant) {
        if self.refuse_virtual_pick(now) {
            return;
        }
        let taken = target.symlink_metadata().is_ok();
        if taken && self.suggested.as_deref() != Some(target.as_path()) {
            self.dialog = Some(Dialog::Confirm(Confirm::new(
                ConfirmKind::Replace,
                vec![target],
            )));
            self.sync_context();
            return;
        }
        self.pick(vec![target]);
    }

    /// What a picker session does on the frame it appears: says which dialog
    /// it is, and — in a save whose caller suggested a name (`current_name`)
    /// — opens `Save as:` on that name, so `Enter` saves it here and the name
    /// is on screen before anything has been pressed. The name is of a file
    /// that does not exist yet, so there is no row for the cursor to say it
    /// with; `Esc` puts the field away to browse, and Save brings it back
    /// with the same name.
    pub(super) fn greet_picker(&mut self, now: Instant) {
        let Some(mode) = self.pick_mode() else {
            return;
        };
        let named = mode == PickMode::Save
            && self
                .chooser
                .as_ref()
                .is_some_and(|chooser| chooser.name.is_some());
        if named && self.prompt.is_none() && self.dialog.is_none() {
            self.open_save_as(now);
        }
        if self.prompt.as_ref().map(|prompt| prompt.kind) == Some(PromptKind::SaveAs) {
            self.toasts.notice(SAVE_NAMED_GREETING, now);
            return;
        }
        let filter = self.narrowing().map(|filter| filter.name.as_str());
        self.toasts.notice(picker_line(mode, filter), now);
    }

    /// A save dialog's Save button: `Save as:`, prefilled with the name the
    /// caller suggested (`current_name`, through the portal) or the file the
    /// dialog was opened on — or, when there is neither, the file under the
    /// cursor, since saving next to a file under a name like it is the common
    /// case — with the stem selected, so typing replaces the name and keeps
    /// the extension, the way every save dialog opens.
    pub(super) fn open_save_as(&mut self, now: Instant) {
        if self.refuse_virtual_pick(now) {
            return;
        }
        let name = self
            .chooser
            .as_ref()
            .and_then(|chooser| chooser.name.clone())
            .or_else(|| {
                self.suggested
                    .as_deref()
                    .and_then(Path::file_name)
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .or_else(|| {
                self.tab()
                    .cwd
                    .dir
                    .cursor_entry()
                    .filter(|entry| !entry.is_dir())
                    .map(|entry| entry.name.clone())
            })
            .unwrap_or_default();
        // `Rename`'s preset puts the caret before the extension; the stem
        // behind it is then selected, which is that preset plus the one thing
        // a save does differently — the name is usually replaced, not edited.
        let mut buffer = InputBuffer::for_rename_stem(&name);
        let stem_end = buffer.cursor();
        buffer.set_selection(0, stem_end);
        self.open_prompt_with(PromptKind::SaveAs, buffer);
    }

    /// `Enter` on `Save as:`. An empty name or a path keeps the field open
    /// with the reason beside it; a folder's name is refused with a toast and
    /// the field stays as typed; anything else is a save to that name in the
    /// directory on screen.
    pub(super) fn save_as(&mut self, text: &str, now: Instant) -> SaveAs {
        let target = match save_target(&self.cwd(), text) {
            Ok(target) => target,
            Err(message) => return SaveAs::Refused(message),
        };
        if target.is_dir() {
            let name = file_name(&target);
            self.toasts.error(
                format!("{name} is a folder — a save needs a file name"),
                now,
            );
            return SaveAs::Kept;
        }
        self.save_to(target, now);
        SaveAs::Done
    }

    /// What the top row's picker buttons say this frame, in a picker session.
    ///
    /// The caller's own verb when it gave one ("Upload", "Attach"), else the
    /// mode's; a multi-file pick counts its selection either way ("Upload 3").
    pub(super) fn pick_button(&self) -> Option<chrome::Pick> {
        let mode = self.pick_mode()?;
        let dir = &self.tab().cwd.dir;
        let selected = dir.selected_count();
        let verb = |default: &'static str| {
            self.chooser
                .as_ref()
                .and_then(|chooser| chooser.accept.clone())
                .unwrap_or_else(|| default.to_string())
        };
        let label = match mode {
            PickMode::File | PickMode::Files if selected > 1 => {
                format!("{} {}", verb("Select"), grouped(selected as u64))
            }
            PickMode::File | PickMode::Files => verb("Select"),
            PickMode::Folder => verb("Choose folder"),
            PickMode::Save => verb("Save"),
        };
        // Nothing in an archive, a server or the trash can be picked at all.
        // A file dialog needs a selection or a file under the cursor; a
        // folder always has the folder on screen, and a save always has a
        // name to be typed.
        let enabled = self.tab().virtual_kind().is_none_or(Virtual::real_rows)
            && match mode {
                PickMode::File | PickMode::Files => {
                    selected > 0 || dir.cursor_entry().is_some_and(|entry| !entry.is_dir())
                }
                PickMode::Folder | PickMode::Save => true,
            };
        Some(chrome::Pick { label, enabled })
    }

    /// The primary button, pressed: the same pick the dialog's `Enter` makes,
    /// minus the walking into folders — a button labelled "Select" is not a
    /// way to change directory.
    pub(super) fn press_pick(&mut self, now: Instant) {
        if !self.pick_button().is_some_and(|pick| pick.enabled) {
            return;
        }
        match self.pick_mode() {
            Some(PickMode::File | PickMode::Files) => self.choose(now),
            Some(PickMode::Folder) => self.choose_folder(now),
            Some(PickMode::Save) => self.open_save_as(now),
            None => {}
        }
    }
}
