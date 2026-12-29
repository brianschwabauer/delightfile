//! The menus (PLAN §7.5): the right-click menu, the app menu and the menu
//! bar, their keys and clicks, and what an item does.
//!
//! A child of `app` for the reason the other surfaces' glue is: it needs the
//! private fields.

use std::time::Instant;

use df_core::keymap::{Chord, Command, Context, Key};
use df_core::state::Side;

use super::{grey_out, menu_command, App, Piece, Showing};
use crate::archive::ExtractMode;
use crate::dialog::ConfirmKind;
use crate::menu::{self, Menu};
use crate::tab::Virtual;
use crate::ui::Control;

impl App {
    /// The folder menu (a right click on the list's empty space): make
    /// something here, put the clipboard down, select, and how the pane shows
    /// the folder. Built from the state it opens on, as the app menu is.
    pub(super) fn open_folder_menu(&mut self, at: egui::Pos2) {
        let facts = menu::FolderFacts {
            paste: self.can_paste(),
            clipboard: !self.clipboard.is_empty(),
            rows: !self.tab().cwd.dir.is_empty(),
            scale: self.scale_here(),
            hidden: self.mgr.show_hidden,
            linemode: self.mgr.linemode,
            sort: self.mgr.sort_by,
            reverse: self.mgr.sort_reverse,
        };
        let mut items = menu::folder_items(facts, &self.keymap, |command| {
            self.refusal(command).is_some()
        });
        items.push(menu::folder_pin_item(
            self.here_pinned(),
            &self.keymap,
            |command| self.refusal(command).is_some(),
        ));
        // One menu at a time: this replaces an app menu that was up.
        self.show_menu(Menu::context(at, items));
        // The click that opened the menu is not half of a double click on
        // whatever is underneath it.
        self.clicks.reset();
    }

    pub(super) fn open_menu(&mut self, at: egui::Pos2) {
        let entry = self.tab().cwd.dir.cursor_entry().cloned();
        let openers = entry
            .as_ref()
            .map(|entry| self.choices(entry))
            .unwrap_or_default();
        // Only in a real directory: an archive nested inside one has to come
        // out before it can be opened, so offering "Extract here" on it would
        // offer something that cannot be done.
        let archive = self.tab().virtual_kind().is_none_or(Virtual::real_rows)
            && entry.as_ref().is_some_and(crate::archive::extractable);
        let archives = if archive {
            self.archive_units(&self.targets()).units.len()
        } else {
            0
        };
        let facts = menu::Facts {
            has_row: entry.is_some(),
            is_dir: entry.as_ref().is_some_and(|entry| entry.is_dir()),
            targets: self.targets().len(),
            paste: self.can_paste(),
            trash: self.tab().trash.is_some(),
            trashed: self
                .tab()
                .trash
                .as_ref()
                .map(|v| v.items.len())
                .unwrap_or(0),
            archive,
            archives,
        };
        let names: Vec<String> = openers.iter().map(|choice| choice.name.clone()).collect();
        let mut items = menu::items(facts, &names);
        // Greyed where the gate would refuse it — an archive's rows, a remote
        // service's — rather than left live to toast "not here" when clicked.
        if self.refusal(Command::Tag).is_some() {
            for item in &mut items {
                if item.action == menu::Action::Run(Command::Tag) {
                    item.enabled = false;
                }
            }
        }
        // Over a search's hits the rows are the ordinary ones and the verbs
        // that make something here are refused (`crate::hits::refusal`): their
        // rows grey, rather than stay live only to toast "not here".
        if self.tab().hits.is_some() {
            for item in &mut items {
                if menu_command(item.action).is_some_and(|c| self.refusal(c).is_some()) {
                    item.enabled = false;
                }
            }
        }
        if facts.is_dir && !facts.trash {
            let pinnable = self.refusal(Command::PinToggle).is_none();
            menu::insert_pin_row(&mut items, self.row_pinned(), pinnable);
            let local = self.row_terminal_refusal().is_none();
            menu::insert_terminal_row(&mut items, local);
        }
        // The photo edits, on a picture and only on one — every target a
        // picture, as their gate asks — and grey where the gate would turn
        // them away for being somewhere other than this machine's disk.
        if !facts.trash && self.targets_are_pictures() {
            menu::insert_photo_rows(&mut items, &self.keymap, |command| {
                self.refusal(command).is_some()
            });
        }
        // Grey where the gate would turn it away, rather than live to toast
        // "not here" when clicked — the app menu's rule for its rows.
        if self.refusal(Command::Permissions).is_some() {
            for item in items
                .iter_mut()
                .filter(|item| item.action == menu::Action::Permissions)
            {
                item.enabled = false;
            }
        }
        // One menu at a time: this replaces an app menu that was up.
        self.show_menu(Menu::context(at, items));
        // The click that opened the menu is not half of a double click on
        // whatever is underneath it.
        self.clicks.reset();
    }

    /// The button, `F10`, or the palette: the app menu, hanging from the
    /// button.
    ///
    /// Built from the state it opens on, and not kept in step with it: every
    /// row closes the menu as it runs, so the menu never outlives the moment
    /// its ticks and greys were true.
    pub(super) fn open_app_menu(&mut self) {
        let items = self.app_menu_items();
        // One menu at a time: this replaces a context menu that was up.
        self.show_menu(Menu::app(self.menu_button, items));
        self.clicks.reset();
    }

    /// The app menu's rows, as the button, `F10` or the menu bar would open
    /// them now: their ticks, their greys, the places in Go.
    pub(super) fn app_menu_items(&self) -> Vec<menu::Item> {
        let facts = menu::AppFacts {
            picker: self.chooser.is_some(),
            // `GotoPath`'s own refusal, in `run`.
            local: self.tab().virtual_kind().is_none_or(Virtual::real_rows),
            targets: self.targets().len(),
            paste: self.can_paste(),
            clipboard: !self.clipboard.is_empty(),
            scale: self.scale_here(),
            hidden: self.mgr.show_hidden,
            linemode: self.mgr.linemode,
            sort: self.mgr.sort_by,
            reverse: self.mgr.sort_reverse,
            parent_open: !self.dividers.collapsed(Side::Parent),
            preview_open: self.preview_open(),
            places: self.mgr.sidebar == df_core::config::Sidebar::Places,
            type_to_jump: self.mgr.type_to_jump,
            appearance: self.theme_mode,
        };
        let mut items = menu::app_items(facts, self.type_items(), &self.keymap, |command| {
            self.refusal(command).is_some()
        });
        menu::insert_go(&mut items, self.place_rows());
        items
    }

    /// Whether a surface has the keyboard that the app menu cannot be opened
    /// over: a prompt, the help sheet, or a card ([`App::overlay_open`]).
    /// The ☰ button and `F10` are the browser's, and none of these is.
    pub(super) fn keyboard_taken(&self) -> bool {
        self.prompt.is_some() || self.help.is_some() || self.overlay_open()
    }

    /// The app menu's rows for the system's menu bar, where the app menu
    /// lives there and not behind a button (macOS, M2.37): the ☰ menu's own
    /// rows, and every one of them grey while a surface has the keyboard
    /// ([`App::keyboard_taken`]), as a Mac greys a window's menus under a
    /// sheet — the ☰ menu could not be opened then, and its rows are not
    /// the bar's to reach round it.
    pub(super) fn menu_bar_items(&self) -> Vec<menu::Item> {
        let mut items = self.app_menu_items();
        if self.keyboard_taken() {
            grey_out(&mut items);
        }
        items
    }

    /// Hand the menu bar the app menu as it stands at the end of this frame.
    /// Every frame, since the frame is where rows change; the bar builds a
    /// menu from the latest only as it opens, so a frame that changes
    /// nothing costs the rows and one comparison. Nothing at all where the
    /// app menu is the ☰ button's.
    pub(super) fn publish_menu_bar(&self) {
        if crate::platform::menubar::MENU_BUTTON {
            return;
        }
        crate::platform::menubar::publish(&self.menu_bar_items(), &self.keymap);
    }

    /// What was chosen in the system's menu bar since the last frame (macOS,
    /// M2.37), each done as a click on the ☰ menu's row is: the in-window
    /// menu put away first, then the row's action through the one door.
    /// Something chosen after a surface took the keyboard — a card that came
    /// up while the menu was open — is dropped, as a click on a grey row is:
    /// the rows went grey with it.
    pub(super) fn route_menu_bar(&mut self, page: usize, now: Instant) {
        for action in crate::platform::menubar::take() {
            if self.keyboard_taken() {
                log::debug!("menu bar: {action:?} dropped: a surface has the keyboard");
                continue;
            }
            self.close_menu(now);
            self.menu_action(action, page, now);
        }
    }

    /// Put `menu` up, in place of any that was. Its rows answer the pointer
    /// from the start: a park the last menu's arrows left behind was about
    /// that menu's rows, and carried over it would leave the row under a
    /// resting pointer dark in a menu no key has touched.
    pub(super) fn show_menu(&mut self, menu: Menu) {
        self.menu = Some(menu);
        self.menu_hover.unpark();
    }

    /// Dismiss it. The menu is *gone* now; only its pixels fade.
    pub(super) fn close_menu(&mut self, now: Instant) {
        if let Some(menu) = &mut self.menu {
            if menu.closing.is_none() {
                menu.closing = Some(now);
            }
        }
    }

    /// A click on a menu row.
    pub(super) fn menu_click(&mut self, control: Control, page: usize, now: Instant) {
        let Some(menu) = &mut self.menu else { return };
        let action = match control {
            Control::MenuItem(index) => match menu.items.get(index) {
                Some(item) if !item.enabled => return,
                Some(item) if item.has_submenu() => {
                    // The chevron row does not *do* anything; it flies its
                    // submenu out, and clicking it again puts it away.
                    if menu.submenu == Some(index) {
                        menu.close_submenu();
                    } else {
                        menu.cursor = Some(index);
                        menu.open_submenu();
                    }
                    return;
                }
                Some(item) => item.action,
                None => return,
            },
            Control::SubmenuItem(index) => {
                match menu.sub_items().and_then(|rows| rows.get(index)) {
                    Some(item) if item.enabled => item.action,
                    _ => return,
                }
            }
            _ => return,
        };
        // Closed *before* the action runs: an action that opens a dialog must
        // not open it behind the menu that asked for it.
        self.close_menu(now);
        self.menu_action(action, page, now);
    }

    /// The menu's own keys.
    ///
    /// **Matched literally, because df-core's keymap has no `[cmenu]`
    /// context.** The shipped registry has tables for the browser, the input
    /// line, the confirm dialog, the picker, the task panel, the spot card and
    /// the help sheet; a menu that arrived in a UI phase has none, and inventing
    /// one here would put a keymap change in the middle of a paint change. So
    /// these five are handled the way the conflict dialog's answers are (see
    /// [`App::overlay_literal`]) — and they are the five keys every menu
    /// everywhere already has, so there is nothing to configure yet. When
    /// `[cmenu]` lands, this is the one function that changes.
    ///
    /// The one key that is *not* literal is the app menu's own, read out of
    /// the registry so a rebound one still works: it puts the app menu away,
    /// and over the context menu it swaps one for the other — one menu at a
    /// time.
    pub(super) fn menu_key(&mut self, chord: Chord, page: usize, now: Instant) {
        let opens_app_menu = [Context::Global, Context::Files]
            .into_iter()
            .any(|context| self.keymap.lookup(context, chord) == Some(Command::AppMenu));
        if opens_app_menu {
            if self
                .menu
                .as_ref()
                .is_some_and(|m| m.kind == menu::Kind::App)
            {
                self.close_menu(now);
            } else {
                self.open_app_menu();
            }
            return;
        }
        let plain = chord.mods.is_none();
        let area = self.menu_area;
        let action = {
            let Some(menu) = &mut self.menu else { return };
            // Every key here that moves the keyboard's place in the menu
            // parks the pointer's hover until the hand moves (see the
            // `menu_hover` field): a pointer resting on a row would otherwise
            // take the cursor back to that row on the next frame, fly its list
            // out again, and undo the scroll that brought the keyboard's row
            // into view.
            match chord.key {
                // A row the card has scrolled out of view is brought whole
                // into it: the keyboard's row is always one you can see.
                Key::ArrowUp if plain => {
                    menu.move_cursor(-1);
                    menu.reveal(area, now);
                    self.menu_hover.park();
                    None
                }
                Key::ArrowDown if plain => {
                    menu.move_cursor(1);
                    menu.reveal(area, now);
                    self.menu_hover.park();
                    None
                }
                Key::ArrowRight if plain => {
                    if menu.open_submenu() {
                        self.menu_hover.park();
                    }
                    None
                }
                Key::ArrowLeft if plain => {
                    if menu.close_submenu() {
                        self.menu_hover.park();
                    } else {
                        self.close_menu(now);
                    }
                    None
                }
                // `Enter` on a chevron row opens its submenu rather than doing
                // nothing, which is what `→` does and what a hand expects from
                // the row it is sitting on.
                Key::Enter
                    if plain
                        && menu.submenu.is_none()
                        && menu
                            .cursor
                            .and_then(|at| menu.items.get(at))
                            .is_some_and(|item| item.enabled && item.has_submenu()) =>
                {
                    if menu.open_submenu() {
                        self.menu_hover.park();
                    }
                    None
                }
                Key::Enter if plain => menu.activate(),
                Key::Escape => {
                    // One rung of its own: the submenu goes first, then the
                    // menu — the same "one rung at a time" the `Esc` ladder is.
                    if menu.close_submenu() {
                        self.menu_hover.park();
                    } else {
                        self.close_menu(now);
                    }
                    None
                }
                _ => None,
            }
        };
        if let Some(action) = action {
            self.close_menu(now);
            self.menu_action(action, page, now);
        }
    }

    /// Do what a menu row says. Every arm is a key that already exists.
    pub(super) fn menu_action(&mut self, action: menu::Action, page: usize, now: Instant) {
        use menu::Action as A;
        // An app-menu row *is* a command, and goes through the door its key
        // goes through: `run` asks the gate below itself, captures a FLIP for
        // a sort, and has the only implementation there is.
        if let A::Run(command) = action {
            self.run(command, page, now);
            return;
        }
        // The menu is a **second dispatch** over the same verbs, and it used to
        // walk straight past the gates the keyboard goes through — so "Open
        // with…" on a remote row launched a viewer on the string
        // `sftp://host/photo.png`, and only `d` had a hand-written branch
        // keeping it honest. A row that is a command is now put through the
        // same one gate, so the next row added to the menu cannot forget.
        if let Some(command) = menu_command(action) {
            if self.refuse_where_we_are(command, now) {
                return;
            }
        }
        match action {
            A::Open => self.open_hovered(now),
            A::OpenWithMenu | A::Nothing | A::Run(_) => {}
            A::Place(index) => self.go_place(index, now),
            A::PinRow => self.pin_row(now),
            // The row the menu opened on is the cursor by now (see
            // `right_click`), and a folder: the row is only offered on one.
            A::TerminalRow => {
                if let Some(notice) = self.row_terminal_refusal() {
                    self.toasts.notice(notice.to_string(), now);
                    return;
                }
                if let Some(entry) = self.tab().cwd.dir.cursor_entry() {
                    let dir = entry.path.clone();
                    self.terminal_in(dir, now);
                }
            }
            A::FileType(index) => self.choose_type(index),
            A::AllFiles => self.set_showing(Showing::AllFiles),
            A::OpenWith(index) => {
                let Some(entry) = self.tab().cwd.dir.cursor_entry().cloned() else {
                    return;
                };
                // Re-derived rather than carried: `choices` is a pure function
                // of the config, the entry and the targets, and holding a copy
                // in the menu would be a second place for it to be wrong.
                let choices = self.choices(&entry);
                if let Some(choice) = choices.get(index).cloned() {
                    self.launch(&choice, self.targets(), now);
                }
            }
            A::ExtractHere => self.extract(ExtractMode::Here, now),
            A::ExtractSubfolder => self.extract(ExtractMode::Folder, now),
            A::ExtractMerged => self.extract(ExtractMode::Merged, now),
            A::Yank => self.set_clipboard(false, now),
            A::Cut => self.set_clipboard(true, now),
            A::Paste => self.paste(false, now),
            A::Rename => self.open_rename(false, now),
            A::Permissions => self.row_permissions(now),
            // The same door `d` goes through, and it has to be that one:
            // `Trash` is deliberately *not* inert remotely — it becomes a
            // `RemoteDelete` — so the gate above lets it through, and a plain
            // local trash would hand a `TrashJob` a list of `sftp://…` strings,
            // which are *relative* `PathBuf`s resolved against the process's
            // own directory. [`App::trash`] makes that choice for both.
            A::Trash => self.trash(now),
            A::CopyPath => self.copy_piece(Piece::Path, now),
            A::CopyName => self.copy_piece(Piece::Filename, now),
            A::Properties => self.toggle_spot(),
            A::Restore => self.trash_restore(now),
            A::Purge => self.open_confirm(ConfirmKind::Purge, now),
            A::EmptyTrash => self.open_confirm(ConfirmKind::EmptyTrash, now),
        }
    }
}
