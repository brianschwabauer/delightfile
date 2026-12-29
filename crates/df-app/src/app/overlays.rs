//! The modal surfaces' keys and text: the overlay stack, submitting and
//! closing it, and the fuzzy card (`Ctrl+p`, `z`, `Z`).
//!
//! A child of `app` for the reason the other surfaces' glue is: it needs the
//! private fields.

use std::collections::HashSet;
use std::time::Instant;

use df_core::input::{InputAction, InputBuffer, InputEvent};
use df_core::keymap::{Chord, Command, Context, ContextStack, Dispatch, Key, WhenFlags};

use super::{file_name, home, plural, unix_now, App, Dialog, PHOTO_EDIT_ROWS};
use crate::dialog::Step;
use crate::finder::{self, Choice, Finder, Source};
use crate::input::PromptKind;
use crate::viewport::Jump;

impl App {
    /// Whether a modal surface has the keyboard.
    ///
    /// The disks card belongs on this list and was missing from it, which is
    /// the whole of why `Esc` did not close it: every other function here —
    /// [`App::overlay_stack`], [`App::overlay_key`], [`App::close_overlay`],
    /// the `Esc` ladder's `overlay_open` rung — already knew about the card,
    /// and this predicate is the gate they are all behind. So `M` opened a
    /// surface that took no keys at all: `Esc` walked the ladder past it,
    /// `Enter` and the arrows went to the list underneath, and the only way
    /// out was the pointer.
    pub(super) fn overlay_open(&self) -> bool {
        self.dialog.is_some()
            || self.picker.is_some()
            || self.panel.is_some()
            || self.spot.is_some()
            || self.finder.is_some()
            || self.search.is_some()
            || self.mounts.is_some()
            || self.undo_history.is_some()
    }

    /// The context an open surface is matched in. Never stacked on `Files`:
    /// see [`App::route_keys`].
    pub(super) fn overlay_stack(&self) -> ContextStack {
        let context = if self.dialog.is_some() {
            Context::Confirm
        } else if self.finder.is_some() {
            Context::Palette
        } else if self.search.is_some() {
            // The search panel takes `[pick]`'s five keys — Esc, Ctrl+c, Enter
            // and the two arrows — because that is the same "choose one of
            // these" vocabulary, and a sixth context whose table would be an
            // exact copy of `[pick]`'s is a sixth table to keep in step.
            Context::Pick
        } else if self.mounts.is_some() {
            // The disks card is a "choose one of these" surface, so it takes
            // `[pick]`'s vocabulary — Esc, Enter and the two arrows — rather
            // than growing a table that would be a copy of it.
            Context::Pick
        } else if self.picker.is_some() {
            Context::Pick
        } else if self.undo_history.is_some() {
            // A "choose one of these" card as well: its arrows, its page
            // keys, `Enter` and `Esc` are `[pick]`'s.
            Context::Pick
        } else if self.spot.is_some() {
            Context::Spot
        } else {
            Context::Tasks
        };
        ContextStack::with(&[context])
    }

    pub(super) fn overlay_key(&mut self, chord: Chord, page: usize, now: Instant) {
        // The rename card is a grid of line editors, so it takes the keystroke
        // *before* the registry gets a look at it — otherwise typing `d` into a
        // name would be the `[confirm]` table's `d`.
        if self.bulk_key(chord, now) {
            return;
        }
        // The permissions card's arrows, `Space`, `Tab` and digits are its
        // own, for the same reason: `↑` in `[confirm]` scrolls a list the
        // card does not have, and a digit there is nothing at all.
        if self.permissions_key(chord, now) {
            return;
        }
        // The print card's too: its arrows walk its rows, and its range field
        // takes digits a table would make something else of.
        if self.print_key(chord, now) {
            return;
        }
        if self.overlay_literal(chord, now) {
            return;
        }
        // **The search field's editing keys are the field's.** `Home`, `End`,
        // `Ctrl+b`, `Ctrl+f`, `Ctrl+u` and `Ctrl+d` are in `[pick]` as page
        // keys and in the editor as caret and kill keys, and the panel is
        // always being typed into, so the editor is asked first — the help
        // filter's rule ([`App::help_key`]). The panel pages on the keys the
        // editor has no verb for: `PgUp`/`PgDn` and `Ctrl+↑`/`Ctrl+↓`. The
        // mount card and the opener picker have no field, and keep all ten.
        // Asked of the editor's own map rather than [`App::prompt_action`],
        // because that map is the one the field is fed through.
        let searching = self.search.is_some() && self.dialog.is_none() && self.finder.is_none();
        if searching && matches!(InputBuffer::binding(chord), Some(InputAction::Edit(_))) {
            self.overlay_text(chord);
            return;
        }
        let stack = self.overlay_stack();
        let dispatch = self
            .keymap
            .dispatch(&mut self.keys, &stack, WhenFlags::NONE, chord, now);
        let command = match dispatch {
            Dispatch::Match(command) => command,
            // A chord in the card's own table — the spot's `c c` — lists what
            // could finish it, as the browser's chords do. Left to the arm
            // below it drew the card with whatever the last chord had listed,
            // and a click on one of those rows pressed a key this chord has
            // no row for.
            Dispatch::Pending { continuations, .. } => {
                self.which_rows = continuations.iter().map(crate::whichkey::Row::of).collect();
                self.which.rows_changed();
                return;
            }
            // The two overlays with a field in them take every key the
            // registry did not claim — which is the same rule the bottom-bar
            // prompt follows, and the reason a `q` typed into a search is a
            // `q` and not a quit.
            Dispatch::NoMatch => {
                self.overlay_text(chord);
                return;
            }
        };
        self.overlay_command(command, page, now);
    }

    /// What a command does on the open surface: a key's, once the registry
    /// has matched it, and a hint's on the card's strip, pressed by the
    /// pointer ([`chrome::Hint`]). One match for both, so a hint cannot do
    /// something its key does not.
    pub(super) fn overlay_command(&mut self, command: Command, page: usize, now: Instant) {
        use Command as C;
        match command {
            // Only the overlay vocabulary is honoured. `Global` is still under
            // the stack — that is where `Esc` lives — but a `Ctrl+p` palette or
            // a `~` help sheet opening *behind* a modal card would be a second
            // surface nobody asked for.
            C::Escape | C::OverlayClose => self.close_overlay(now),
            C::OverlaySubmit => self.submit_overlay(page, now),
            C::OverlayPrev => self.overlay_move(-1),
            C::OverlayNext => self.overlay_move(1),
            C::OverlayPageUp => self.overlay_jump(Jump::Page(-1)),
            C::OverlayPageDown => self.overlay_jump(Jump::Page(1)),
            C::OverlayHalfPageUp => self.overlay_jump(Jump::HalfPage(-1)),
            C::OverlayHalfPageDown => self.overlay_jump(Jump::HalfPage(1)),
            C::OverlayTop => self.overlay_jump(Jump::Top),
            C::OverlayBottom => self.overlay_jump(Jump::Bottom),
            // `Tab` in the search panel: the same query, the other tool. The
            // row is in `[pick]`, which the mount card and the opener picker
            // stack on too, and there it finds no panel and does nothing.
            C::SearchToggle => {
                if let Some(search) = &mut self.search {
                    search.toggle(now);
                }
            }
            // `Alt+Enter` in the search panel: the highlighted hit's folder,
            // with the cursor on it — what `Enter` did before it listed them
            // all. Nothing on the other `[pick]` cards.
            C::Reveal => {
                if self.search.is_some() {
                    self.search_submit(now);
                }
            }
            C::TaskInspect => {
                if let Some(panel) = &mut self.panel {
                    panel.inspect = !panel.inspect;
                }
            }
            C::TaskCancel => self.cancel_selected_task(now),
            // The spot's own two: `←`/`→` walk the directory with the card
            // following, which is what makes it a panel rather than a dialog.
            C::SpotSwipePrev | C::SpotSwipeNext => {
                self.swipe_spot(if command == C::SpotSwipeNext { 1 } else { -1 })
            }
            // The card's own `c c`: the focused row's value, not the file's
            // path — the browser's `c c` is the one that copies that.
            C::SpotCopyCell => self.copy_spot_cell(now),
            // `C` over the spot panel: the card about the spotted file.
            C::Permissions if self.spot.is_some() => self.spot_permissions(now),
            // Three rows whose keys never reach this match: `overlay_literal`
            // takes `Ctrl+s`, `p` and `a` before the registry is asked. A hint
            // names them by the command their row gives them, so each is done
            // here by the call its literal key makes.
            C::CancelSearch => {
                if let Some(search) = &mut self.search {
                    search.cancel();
                }
            }
            C::TaskPauseResume => self.pause_selected_task(now),
            C::ConflictApplyAll => {
                if let Some(Dialog::Conflict(dialog)) = &mut self.dialog {
                    dialog.toggle_apply_all();
                }
            }
            other => log::trace!("`{}` is not an overlay key", other.id()),
        }
    }

    /// The keys a surface handles itself, because df-core's keymap has no row
    /// for them.
    ///
    /// Two of these are gaps in the shipped `[confirm]`/`[tasks]` tables rather
    /// than deliberate omissions: the conflict resolver's answers, and
    /// pausing a task. They are matched literally here and are noted so the
    /// keymap can grow rows for them without this code changing shape.
    pub(super) fn overlay_literal(&mut self, chord: Chord, now: Instant) -> bool {
        if self.sync_key(chord, now) {
            return true;
        }
        let plain = chord.mods.is_none() || chord.mods == df_core::keymap::Mods::SHIFT;
        // The mount card's own verbs. Matched literally for the same reason
        // the conflict resolver's answers were: `[pick]` is the shared "choose
        // one of these" table and it has no row for ejecting a drive or
        // connecting to a server.
        if self.mounts.is_some() && chord.mods.is_none() {
            match chord.key {
                Key::Char('e') => {
                    self.eject_selected(now);
                    return true;
                }
                Key::Char('u') => {
                    self.unmount_selected(now);
                    return true;
                }
                Key::Char('m') => {
                    self.mount_selected(now);
                    return true;
                }
                Key::Char('c') => {
                    self.open_connect();
                    return true;
                }
                Key::Char('r') => {
                    self.refresh_mounts();
                    return true;
                }
                Key::Char('d') => {
                    self.unpin_selected_place(now);
                    return true;
                }
                _ => {}
            }
        }
        if let Some(Dialog::Conflict(dialog)) = &mut self.dialog {
            match chord.key {
                Key::Char(c) if plain => {
                    if let Some(action) = dialog.action_for_key(c) {
                        dialog.set_action(action);
                        return true;
                    }
                    if c == 'a' {
                        dialog.toggle_apply_all();
                        return true;
                    }
                }
                // `←`/`→` walk the answers, which is what they mean on a
                // row of buttons everywhere else.
                Key::ArrowLeft if plain => {
                    dialog.cycle_action(-1);
                    return true;
                }
                Key::ArrowRight if plain => {
                    dialog.cycle_action(1);
                    return true;
                }
                _ => {}
            }
        }
        // `Ctrl+s` stops a running search without closing the panel — PLAN
        // §7.2's cancel. It is matched literally because df-core's `[pick]`
        // table has no row for it: the binding lives in `[files]`, which the
        // panel deliberately does not stack on (see `overlay_stack`). A
        // `[pick]` row for `cancel-search` would put it on the help sheet,
        // which is where it belongs.
        if let Some(search) = &mut self.search {
            if chord == Chord::ctrl(Key::Char('s')) {
                search.cancel();
                return true;
            }
        }
        if self.panel.is_some() && plain && chord.key == Key::Char('p') {
            self.pause_selected_task(now);
            return true;
        }
        // The spot's two keys df-core's `[spot]` table has no row for, and the
        // reason each is here rather than there:
        //
        // `Space` acts on the focused row — it is the *same* "do the thing
        // under the cursor" `Enter` is, and binding a second row for it in a
        // context where `Enter` is already the verb would put two identical
        // lines on the help sheet.
        //
        // `Shift+←`/`Shift+→` move the permission selection, because the plain
        // arrows are the file swipe and that is the binding the keymap
        // documents (PLAN §4.1's note on `h`/`l`).
        if self.spot.is_some() {
            if plain && chord.key == Key::Space {
                self.spot_action(now);
                return true;
            }
            let shifted = chord.mods == df_core::keymap::Mods::SHIFT;
            if shifted && matches!(chord.key, Key::ArrowLeft | Key::ArrowRight) {
                let delta = if chord.key == Key::ArrowRight { 1 } else { -1 };
                if let Some(spot) = &mut self.spot {
                    spot.move_bit(delta);
                }
                return true;
            }
        }
        false
    }

    /// A key the registry did not claim, offered to whichever overlay has a
    /// field in it.
    ///
    /// df-core's [`InputBuffer`] decides what each key *means*, including which
    /// ones are text — the same editor the rename prompt and the filter use
    /// (PLAN §4.2), so there is one set of Unicode edge cases in this program
    /// rather than three.
    pub(super) fn overlay_text(&mut self, chord: Chord) {
        if self.finder.is_some() {
            let consumed = self
                .finder
                .as_mut()
                .map(|finder| finder.buffer.feed(chord))
                .is_some_and(|event| matches!(event, InputEvent::Consumed));
            if consumed {
                self.finder_changed();
            }
            return;
        }
        let Some(search) = &mut self.search else {
            return;
        };
        if matches!(search.buffer.feed(chord), InputEvent::Consumed) {
            search.changed(Instant::now());
        }
    }

    /// Already-composed text into whichever overlay has a field in it: an
    /// input method's commit, or a key's own text of more than one character.
    /// [`App::overlay_text`]'s door takes one key at a time, and `私は` is not
    /// two keys.
    pub(super) fn overlay_composed(&mut self, text: &str) {
        if let Some(finder) = &mut self.finder {
            finder.buffer.insert_text(text);
            self.finder_changed();
            return;
        }
        if let Some(search) = &mut self.search {
            search.buffer.insert_text(text);
            search.changed(Instant::now());
        }
    }

    pub(super) fn overlay_move(&mut self, delta: isize) {
        if let Some(finder) = &mut self.finder {
            finder.move_cursor(delta);
            return;
        }
        if let Some(search) = &mut self.search {
            search.move_cursor(delta);
            self.search_follow = true;
            return;
        }
        match &mut self.dialog {
            Some(Dialog::Confirm(confirm)) => {
                confirm.scroll_by(delta);
                return;
            }
            Some(Dialog::Conflict(dialog)) => {
                dialog.move_cursor(delta);
                return;
            }
            // The rename card's arrows belong to its editors, which take them
            // before the registry is asked (`bulk_key`).
            Some(Dialog::Bulk(_)) => return,
            Some(Dialog::Sync(card)) => {
                card.scroll_by(delta);
                return;
            }
            // Its arrows are its own, taken before the registry
            // (`permissions_key`, `print_key`).
            Some(Dialog::Permissions(_)) | Some(Dialog::Print(_)) => return,
            None => {}
        }
        if let Some(card) = &mut self.mounts {
            card.move_cursor(delta);
            return;
        }
        if let Some(picker) = &mut self.picker {
            picker.move_cursor(delta);
            return;
        }
        if let Some(spot) = &mut self.spot {
            spot.move_cursor(delta);
            return;
        }
        let listed = self.history_len();
        if let Some(card) = &mut self.undo_history {
            card.move_cursor(delta, listed);
            return;
        }
        let rows = self.task_rows();
        if let Some(panel) = &mut self.panel {
            panel.move_cursor(delta, rows.len());
        }
    }

    /// `PageUp`/`PageDown`, `Ctrl+u`/`Ctrl+d` and `Home`/`End` on a `[pick]`
    /// card: a page of its rows, half of one, or an end, clamped where its
    /// arrows may wrap ([`Jump`]).
    ///
    /// Only the cards `[pick]` is matched for, in [`App::overlay_stack`]'s
    /// order, so a jump reaches the card that took the key and never one
    /// under it; a dialog or the palette on top takes it to nothing.
    pub(super) fn overlay_jump(&mut self, jump: Jump) {
        if self.dialog.is_some() || self.finder.is_some() {
            return;
        }
        if let Some(search) = &mut self.search {
            search.set_cursor(jump.target(search.cursor, search.hits.len(), self.search_rows));
            self.search_follow = true;
            return;
        }
        if let Some(card) = &mut self.mounts {
            card.jump(jump);
            return;
        }
        if let Some(picker) = &mut self.picker {
            // A page is the choices on screen: all of them in a window tall
            // enough, as many as fit in one that is not.
            let rows = picker.choices.len();
            picker.set_cursor(jump.target(picker.cursor, rows, picker.page()));
            return;
        }
        let rows = self.history_len();
        if let Some(card) = &mut self.undo_history {
            let target = jump.target(card.cursor, rows, card.page(rows));
            card.select(target, rows);
        }
    }

    /// `Enter` on whatever is up.
    pub(super) fn submit_overlay(&mut self, page: usize, now: Instant) {
        // First: a card opened from the spot panel holds the panel while it
        // is up, and must be what `Enter` answers.
        if matches!(self.dialog, Some(Dialog::Permissions(_))) {
            self.submit_permissions(now);
            return;
        }
        if matches!(self.dialog, Some(Dialog::Print(_))) {
            self.submit_print(now);
            return;
        }
        if self.finder.is_some() {
            self.finder_submit(page, now);
            return;
        }
        if self.search.is_some() {
            self.commit_search(now);
            return;
        }
        if self.mounts.is_some() {
            self.mount_action(now);
            return;
        }
        if self.spot.is_some() {
            self.spot_enter(now);
            return;
        }
        if self.undo_history.is_some() && self.dialog.is_none() && self.picker.is_none() {
            self.history_submit(now);
            return;
        }
        // The rename card's keyboard `Enter` is its line editor's submit (see
        // `bulk_key`) and never reaches here. The pointer's does — the card's
        // `Rename` button and its `Enter` hint — and it is the same submit.
        if let Some(Dialog::Bulk(_)) = &self.dialog {
            self.submit_bulk(now);
            return;
        }
        if let Some(Dialog::Sync(_)) = &self.dialog {
            self.submit_sync(now);
            return;
        }
        if let Some(Dialog::Confirm(_)) = &self.dialog {
            let Some(Dialog::Confirm(confirm)) = self.dialog.take() else {
                return;
            };
            self.sync_context();
            self.run_confirm(confirm, now);
            return;
        }
        if let Some(Dialog::Conflict(dialog)) = &mut self.dialog {
            match dialog.apply() {
                Step::Continue => {}
                Step::NeedName(suggested) => {
                    let buffer = InputBuffer::for_rename_stem(&suggested);
                    self.open_prompt_with(PromptKind::ConflictRename, buffer);
                }
                Step::Settled => {
                    let plan = match self.dialog.take() {
                        Some(Dialog::Conflict(dialog)) => Some(dialog.plan),
                        other => {
                            self.dialog = other;
                            None
                        }
                    };
                    self.sync_context();
                    if let Some(plan) = plan {
                        self.spawn_paste(plan, now);
                    }
                }
            }
            return;
        }
        if let Some(picker) = self.picker.take() {
            self.sync_context();
            if let Some(choice) = picker.chosen().cloned() {
                self.launch(&choice, picker.paths.clone(), now);
            }
        }
    }

    /// `Esc`, and every other way of saying "not this".
    pub(super) fn close_overlay(&mut self, now: Instant) {
        // A prompt the dialog opened is *inside* it, so the dialog's own Esc
        // takes that down first and the card stays up. This is the §4.1 ladder's
        // "dialog before prompt" read the only way it can happen.
        if self.prompt.is_some() && self.dialog.is_some() {
            self.prompt = None;
            self.sync_context();
            return;
        }
        match self.dialog.take() {
            Some(Dialog::Conflict(_)) => {
                // Cancelling a conflict cancels the whole paste (PLAN §5): the
                // clipboard is untouched, so `p` starts it again.
                self.toasts.notice("Paste cancelled", now);
            }
            Some(Dialog::Bulk(bulk)) => {
                // A card with work in it is kept, so the same `r` brings it
                // back: closing is not the same as throwing thirty names away.
                if bulk.changes() > 0 {
                    self.bulk_draft = Some(bulk);
                }
                self.toasts.notice("Rename cancelled", now);
            }
            Some(Dialog::Sync(card)) => self.sync_closed(&card, now),
            // Nothing was changed, so nothing is said; the spot panel the
            // card was opened from comes back, and it is the one surface the
            // clearing below must not take with it.
            Some(Dialog::Permissions(mut card)) => {
                self.permissions_closed(&mut card);
                self.sync_context();
                return;
            }
            // Nothing was printed, so nothing is said.
            Some(Dialog::Print(_)) | Some(Dialog::Confirm(_)) | None => {}
        }
        self.picker = None;
        self.panel = None;
        self.undo_history = None;
        self.finder = None;
        // Dropping the search kills its process — see `search::Running`'s
        // `Drop`. Closing the panel must not leave an `rg` walking a home
        // directory for a list nobody will ever see.
        self.search = None;
        // Dropping the panel stops its hasher: see `spot::Hasher`'s `Drop`.
        self.spot = None;
        // The card goes; the worker stays. A session that opens the disks card
        // three times should authenticate to the system bus once.
        self.mounts = None;
        self.sync_context();
    }

    // ── The fuzzy card: `Ctrl+p`, `z`, `Z` (PLAN §4.4, §7.2) ────────────────

    /// `Ctrl+p`. Every command that is live right now, plus the places and the
    /// tabs.
    pub(super) fn open_palette(&mut self) {
        let rows = self.palette_rows();
        self.finder = Some(Finder::new(Source::Commands, rows));
        self.sync_context();
    }

    /// What the palette lists.
    ///
    /// Read out of the registry, never out of a hand-written table — PLAN §4's
    /// "one registry feeds four surfaces", and this is the fourth. A command
    /// whose `when` predicate says it is not reachable right now is **absent**,
    /// not greyed: a palette is a list of things you can do.
    pub(super) fn palette_rows(&self) -> Vec<finder::Row> {
        let flags = WhenFlags {
            media_hovered: self.media_hovered(),
        };
        let mut rows: Vec<finder::Row> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for binding in self.keymap.active_bindings(&ContextStack::browser(), flags) {
            // A command bound twice — `~` and `F1` are both the help sheet —
            // is one thing you can do, and it appears once, under the first
            // chord the registry declares for it.
            if !seen.insert(binding.command.id()) {
                continue;
            }
            // The goto bookmarks come back below as places, with their paths
            // showing, which is more use than "Go to Work — g w".
            if matches!(binding.command, Command::Goto(_)) {
                continue;
            }
            rows.push(finder::Row {
                label: binding.description.clone(),
                detail: binding.label(),
                kind: finder::Kind::Command,
                choice: Choice::Run(binding.command),
            });
        }
        // "Empty trash", which is reachable only while the trash is on screen
        // and therefore has no chord to be found under: a key bound to
        // "destroy everything I have deleted" is a key somebody presses by
        // accident, and this one asks first *and* has to be typed for.
        // Where the trash is the system's own bin (Windows' Recycle Bin,
        // W4.8), there is no view to be on, and the row is always here; its
        // count is the card's to take, one shell call a palette need not
        // make each time it opens.
        if self.tab().trash.is_none() && crate::platform::trash::SYSTEM_BIN.is_some() {
            rows.push(finder::Row {
                label: "Empty trash".to_string(),
                detail: "Recycle Bin".to_string(),
                kind: finder::Kind::Command,
                choice: Choice::Run(Command::EmptyTrash),
            });
        }
        if self.tab().trash.is_some() {
            let n = self
                .tab()
                .trash
                .as_ref()
                .map(|v| v.items.len())
                .unwrap_or(0);
            rows.push(finder::Row {
                label: "Empty trash".to_string(),
                detail: plural(n, "item", "items"),
                kind: finder::Kind::Command,
                choice: Choice::Run(Command::EmptyTrash),
            });
        }
        // The undo history, which has no key by default and so no registry
        // row to be found under — unless a `keymap.toml` gave it one, when it
        // is already in the list with its chord.
        if !seen.contains(&Command::UndoHistory.id()) {
            rows.push(finder::Row {
                label: "Undo history…".to_string(),
                detail: String::new(),
                kind: finder::Kind::Command,
                choice: Choice::Run(Command::UndoHistory),
            });
        }
        // Printing, which has no key by default either — and no row at all
        // where the platform does not print.
        if crate::platform::print::SUPPORTED && !seen.contains(&Command::Print.id()) {
            rows.push(finder::Row {
                label: "Print…".to_string(),
                detail: String::new(),
                kind: finder::Kind::Command,
                choice: Choice::Run(Command::Print),
            });
        }
        // The photo edits, which have no keys by default either — unless a
        // `keymap.toml` gave them some — and are offered only where their
        // gate would let them run: a palette is a list of things you can do.
        for (label, command) in PHOTO_EDIT_ROWS {
            if !seen.contains(&command.id()) && self.refusal(command).is_none() {
                rows.push(finder::Row {
                    label: label.to_string(),
                    detail: String::new(),
                    kind: finder::Kind::Command,
                    choice: Choice::Run(command),
                });
            }
        }
        // Every command is here. What a person has used comes first.
        finder::in_order(&mut rows, &self.mru);
        // The view toggle, which has no registry row to be found under — see
        // `Choice::ToggleView`.
        rows.push(finder::Row {
            label: if self.is_grid() {
                "Show this tab as a list".to_string()
            } else {
                "Show this tab as a grid".to_string()
            },
            detail: String::new(),
            kind: finder::Kind::View,
            choice: Choice::ToggleView,
        });
        // Then the places: pins, bookmarks, then where this tab has been.
        rows.extend(finder::merge_places(
            self.state.pins(),
            self.tab().history.back_stack(),
            &self.config.goto,
            &[],
            home().as_deref(),
        ));
        // And the open tabs, when there is more than one to choose between.
        if self.tabs.len() > 1 {
            for (n, tab) in self.tabs.iter().enumerate() {
                rows.push(finder::Row {
                    label: format!("Tab {}: {}", n + 1, file_name(tab.cwd.path())),
                    detail: finder::shorten_home(tab.cwd.path(), home().as_deref()),
                    kind: finder::Kind::Tab,
                    choice: Choice::Tab(n),
                });
            }
        }
        rows
    }

    /// `z` and `Z`.
    pub(super) fn open_jump(&mut self, source: Source) {
        let rows = self.jump_rows(source, "");
        self.finder = Some(Finder::new(source, rows));
        self.sync_context();
    }

    /// The place list for a jump overlay.
    ///
    /// `z` merges everything and lets the fuzzy ranker sort it out; `Z` asks
    /// zoxide, whose own ordering is the answer and must survive (see
    /// [`Finder::ranking_query`]).
    pub(super) fn jump_rows(&mut self, source: Source, query: &str) -> Vec<finder::Row> {
        let home = home();
        match source {
            Source::Zoxide => {
                let dirs = self.zoxide_db().to_vec();
                let matches = df_core::zoxide::query(&dirs, query, unix_now());
                finder::zoxide_rows(&matches, home.as_deref())
            }
            _ => {
                let dirs = self.zoxide_db().to_vec();
                finder::merge_places(
                    self.state.pins(),
                    self.tab().history.back_stack(),
                    &self.config.goto,
                    &dirs,
                    home.as_deref(),
                )
            }
        }
    }

    /// zoxide's database, read once per session.
    pub(super) fn zoxide_db(&mut self) -> &[df_core::zoxide::ZoxideDir] {
        self.zoxide.get_or_insert_with(df_core::zoxide::load)
    }

    /// A keystroke landed in the card: re-rank, and for `Z` re-ask zoxide.
    pub(super) fn finder_changed(&mut self) {
        let Some(finder) = &self.finder else { return };
        let source = finder.source;
        if source == Source::Zoxide {
            let query = finder.query().to_string();
            let rows = self.jump_rows(source, &query);
            if let Some(finder) = &mut self.finder {
                finder.set_pool(rows);
                finder.top();
            }
            return;
        }
        if let Some(finder) = &mut self.finder {
            finder.requery();
        }
    }

    /// `Enter` on the card.
    pub(super) fn finder_submit(&mut self, page: usize, now: Instant) {
        let Some(finder) = &self.finder else { return };
        let Some(choice) = finder.chosen().map(|row| row.choice.clone()) else {
            return;
        };
        self.finder = None;
        self.sync_context();
        match choice {
            // Straight back through `run`, so there is exactly one
            // implementation of every command and the palette cannot drift
            // from the key that runs it.
            Choice::Run(command) => {
                self.mru.touch(command.id());
                self.run(command, page, now);
            }
            Choice::Cd(path) => self.jump_to(path, now),
            Choice::Reveal(path) => self.go_to_file(&path, now),
            Choice::Tab(n) => {
                if self.tabs.switch_to(n) {
                    self.tab_changed(now);
                }
            }
            Choice::ToggleView => self.toggle_view(now),
        }
    }
}
