//! Prompts (PLAN §4.2): opening one, its keys and text, bulk rename, and
//! what each kind does on `Enter`.
//!
//! A child of `app` for the reason the other surfaces' glue is: it needs the
//! private fields.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use df_core::input::{InputAction, InputBuffer, InputEvent};
use df_core::keymap::{Chord, Command, Context, Key};
use df_core::ops::journal::{Fingerprint, MovedPath, OpRecord};

use super::{
    collapse_renames, compress, file_name, find_direction, first_under, home, plural,
    prompt_action, typed_path, App, Dialog, RanOut, SaveAs,
};
use crate::dialog::Step;
use crate::input::{click_outside_action, ClickOutside, Prompt, PromptKind};
use crate::pathmenu::PathMenu;
use crate::search;

impl App {
    /// Open a prompt. `origin` is where the cursor is, which is what `Esc` puts
    /// back and what every keystroke of a live find searches from.
    pub(super) fn open_prompt(&mut self, kind: PromptKind) {
        // Re-opening a filter edits the query that is applied rather than
        // starting from nothing — `f`, look, `f` again, refine. (Not the finds:
        // `/` is a new search, and the old one is on `n`.)
        let existing = match kind {
            PromptKind::Filter => self.tab().cwd.dir.filter().to_string(),
            PromptKind::HelpFilter => self.help_query.clone(),
            _ => String::new(),
        };
        let cursor = existing.chars().count();
        self.open_prompt_with(kind, InputBuffer::new(existing, cursor));
    }

    pub(super) fn open_prompt_with(&mut self, kind: PromptKind, buffer: InputBuffer) {
        let origin = self.tab().cwd.dir.cursor();
        self.prompt_opened += 1;
        self.prompt = Some(Prompt::with(kind, origin, buffer));
        self.sync_context();
        self.prompt_changed();
    }

    /// `Go to:`, seeded with where you are, all of it selected, as a browser's
    /// address bar opens: a path typed or pasted takes its place at once. The
    /// whole path rather than an empty field because the next folder is often
    /// a few characters away from this one, and `→` or `End` puts the caret
    /// after it to go on from.
    pub(super) fn open_path_prompt(&mut self) {
        let here = self.cwd().to_string_lossy().into_owned();
        let end = here.chars().count();
        let mut buffer = InputBuffer::new(here, end);
        buffer.set_selection(0, end);
        // Read afresh: a folder may have been made since the last time.
        self.path_menu = PathMenu::default();
        self.open_prompt_with(PromptKind::Path, buffer);
    }

    pub(super) fn path_prompt_open(&self) -> bool {
        self.prompt
            .as_ref()
            .is_some_and(|prompt| prompt.kind == PromptKind::Path)
    }

    /// Keep the folders under `Go to:` in step with what is typed, and put
    /// them away with the prompt ([`crate::pathmenu`]). Once a frame, for
    /// every way the text can change, and before each key, which may be about
    /// a row the key before it in the same frame brought.
    pub(super) fn sync_path_menu(&mut self) {
        if !self.path_prompt_open() {
            self.path_menu = PathMenu::default();
            return;
        }
        let cwd = self.cwd();
        let hidden = self.tab().cwd.dir.show_hidden();
        let waker = self.waker.named("pathmenu");
        let Some(prompt) = &self.prompt else { return };
        let remote = crate::remote::is_remote(Path::new(prompt.query().trim()));
        self.path_menu.sync(
            &prompt.buffer,
            hidden,
            |base| (!remote).then(|| typed_path(base, &cwd, home().as_deref())),
            move || waker.wake(),
        );
    }

    /// The keys that are the list's while `Go to:` is open: `↑` and `↓` walk
    /// it and `Tab` writes a row into the field. `Enter` is the prompt's, and
    /// asks the list what is lit ([`App::submit_prompt`]). Returns whether the
    /// key was one of them.
    fn path_menu_key(&mut self, chord: Chord) -> bool {
        self.sync_path_menu();
        // A row under a resting pointer stays unlit until the hand moves: the
        // keyboard has a lit row of its own here.
        self.row_hover.park();
        if chord == Chord::plain(Key::ArrowDown) {
            self.path_menu.step(false);
        } else if chord == Chord::plain(Key::ArrowUp) {
            self.path_menu.step(true);
        } else if chord == Chord::plain(Key::Tab) {
            if let Some(prompt) = &mut self.prompt {
                self.path_menu.complete(&mut prompt.buffer);
                prompt.error = None;
            }
        } else {
            return false;
        }
        true
    }

    /// `r` and `R`: the two rename presets, both anchored to the cursor's row.
    pub(super) fn open_rename(&mut self, empty_stem: bool, now: Instant) {
        // PLAN §5: a selection of more than one is a *bulk* rename, and it gets
        // the diff card rather than a popup that would ask about the first file
        // and quietly ignore the rest. One selected file is still the popup —
        // that is what `r` has always meant, and a card for one name would be a
        // modal to change one word.
        if self.tab().cwd.dir.selected_count() > 1 {
            self.open_bulk(now);
            return;
        }
        let Some(entry) = self.tab().cwd.dir.cursor_entry() else {
            return;
        };
        // A search hit's row name is its path from the root; what is being
        // renamed is the file, whose name is its last part.
        let name = match &self.tab().hits {
            Some(_) => file_name(&entry.path),
            None => entry.name.clone(),
        };
        let (kind, buffer) = if empty_stem {
            (
                PromptKind::RenameEmptyStem,
                InputBuffer::for_rename_empty(&name),
            )
        } else {
            (PromptKind::Rename, InputBuffer::for_rename_stem(&name))
        };
        self.open_prompt_with(kind, buffer);
    }

    /// Open the two-column rename diff over the selection (PLAN §5).
    pub(super) fn open_bulk(&mut self, now: Instant) {
        let dir = self.cwd();
        let listing = &self.tab().cwd.dir;
        // The selection in the order the pane draws it, not in the order it
        // was made and not in scan order. `entries()` is `read_dir` order,
        // which is whatever the filesystem keeps; `rows()` is the sort on
        // screen. The card is read against the pane behind it, and rows in a
        // different order from the pane would be a puzzle.
        //
        // **Only the rows on screen.** A row the `f` query has hidden keeps
        // its mark, and no verb acts on it while it is hidden
        // ([`df_core::fs::DirState::acts_on`]) — a card that renamed files the
        // person could not see would be `d`'s old mistake with a text field.
        let names: Vec<String> = listing
            .rows()
            .filter(|(entry, _)| listing.acts_on(&entry.name))
            .map(|(entry, _)| entry.name.clone())
            .collect();
        if names.len() < 2 {
            return;
        }
        // A search's hits are files from all over a tree: each is renamed in
        // its own folder, against what else that folder holds (PLAN §7.2,
        // [`crate::bulk::Bulk::across`]).
        if self.tab().hits.is_some() {
            let paths: Vec<PathBuf> = listing
                .rows()
                .filter(|(entry, _)| listing.acts_on(&entry.name))
                .map(|(entry, _)| entry.path.clone())
                .collect();
            let waker = self.waker.named("exif");
            let notify: df_core::fs::Notifier = Arc::new(move || waker.wake());
            let card = match self.bulk_draft.take() {
                Some(draft) => crate::bulk::Bulk::reopen_across(draft, &dir, &paths),
                None => None,
            }
            .unwrap_or_else(|| Box::new(crate::bulk::Bulk::across(dir, &paths, notify)));
            self.prompt_opened += 1;
            self.dialog = Some(Dialog::Bulk(card));
            self.sync_context();
            return;
        }
        // Every name in the directory, including the hidden ones and the ones
        // a filter is hiding: a name is taken whether or not you can see it.
        let siblings: Vec<String> = listing
            .entries()
            .iter()
            .map(|entry| entry.name.clone())
            .collect();
        // A card closed with work in it comes back for the same selection, in
        // the order it was left; any other selection starts afresh.
        if let Some(draft) = self.bulk_draft.take() {
            if let Some(card) = crate::bulk::Bulk::reopen(draft, &dir, &names, &siblings) {
                self.prompt_opened += 1;
                self.dialog = Some(Dialog::Bulk(card));
                self.sync_context();
                return;
            }
        }
        // A card that cannot be built is a card that would have renamed the
        // wrong thing — the constructor is the guard, and this is its sentence
        // (a remote pane: `r` on one row is a `RENAME` over the link, which
        // works, and a card of them is not implemented).
        let waker = self.waker.named("exif");
        let notify: df_core::fs::Notifier = Arc::new(move || waker.wake());
        match crate::bulk::Bulk::new(dir, names, &siblings, notify) {
            Ok(card) => {
                // A field opened: a paste still on its way to the last one
                // must not land in this one.
                self.prompt_opened += 1;
                self.dialog = Some(Dialog::Bulk(Box::new(card)));
                self.sync_context();
            }
            Err(why) => self.toasts.notice(why, now),
        }
    }

    /// One keystroke into the bulk-rename card.
    ///
    /// Returns whether it was taken. The card is two editors and a popover, so
    /// almost every key goes to whichever has the keyboard — the rule the
    /// top-row prompt follows, and the reason a `q` typed into a name is a
    /// `q`. The card decides ([`crate::bulk::Bulk::key`]); this carries out
    /// what it asks for. The clipboard is the part it cannot serve itself: a
    /// paste has to fetch the text from another application first, and a
    /// copy or a cut hands its text to [`App::offer`], as every other copy in
    /// the program does.
    pub(super) fn bulk_key(&mut self, chord: Chord, now: Instant) -> bool {
        if !matches!(self.dialog, Some(Dialog::Bulk(_))) {
            return false;
        }
        if self.keymap.lookup(Context::Input, chord) == Some(Command::InputPaste) {
            self.paste_into_prompt(now);
            return true;
        }
        let Some(Dialog::Bulk(bulk)) = &mut self.dialog else {
            return false;
        };
        match bulk.key(chord) {
            crate::bulk::Outcome::Consumed => true,
            crate::bulk::Outcome::Ignored => false,
            crate::bulk::Outcome::Submit => {
                self.submit_bulk(now);
                true
            }
            crate::bulk::Outcome::Close => {
                self.close_overlay(now);
                true
            }
            crate::bulk::Outcome::Copy(text) => {
                self.offer(None, text.as_bytes(), "Copied text".to_string(), now);
                true
            }
        }
    }

    /// Composed text or a paste, into the card's focused field.
    pub(super) fn bulk_text(&mut self, text: &str) {
        if let Some(Dialog::Bulk(bulk)) = &mut self.dialog {
            bulk.insert_text(text);
        }
    }

    /// `Enter` on a card with nothing wrong on it.
    pub(super) fn submit_bulk(&mut self, now: Instant) {
        let Some(Dialog::Bulk(bulk)) = &self.dialog else {
            return;
        };
        if !bulk.valid() {
            // Refused rather than partly done: the card already says which rows
            // are wrong and in what way, so there is nothing to add.
            return;
        }
        if bulk.changes() == 0 {
            self.close_overlay(now);
            return;
        }
        let renames = bulk.renames();
        let dir = bulk.dir.clone();
        // In a search's hits a row is named by its path from the root, and
        // the cursor follows the first changed file's row by its name before
        // the card (`run_bulk` follows it through the renames); in a folder it
        // goes to the new name.
        let cursor_on = match &self.tab().hits {
            Some(_) => bulk
                .first_changed()
                .map(|path| crate::hits::name_under(&dir, &path)),
            None => bulk.first_change(),
        };
        self.dialog = None;
        // The work is done, so there is no draft of it to come back to.
        self.bulk_draft = None;
        self.sync_context();
        self.run_bulk(renames, dir, cursor_on, now);
    }

    /// Carry the renames out, as one journal entry.
    ///
    /// On the calling thread, not on the pool: a rename is a `renameat2` and a
    /// card of forty of them is forty syscalls in the same directory — faster
    /// than the frame it was asked in. Sending it to a worker would buy nothing
    /// and cost the guarantee that the listing on screen after `Enter` is the
    /// listing the rename produced.
    ///
    /// Journalled as [`OpRecord::Renames`], which is one `u` for the whole card
    /// (PLAN §5). A failure part way records what did land, so `u` still takes
    /// back exactly what happened.
    pub(super) fn run_bulk(
        &mut self,
        renames: Vec<(PathBuf, PathBuf)>,
        dir: PathBuf,
        cursor_on: Option<String>,
        now: Instant,
    ) {
        let mut moved: Vec<MovedPath> = Vec::new();
        let mut failed: Option<String> = None;
        // How many of the renames ran, temporaries and all.
        let mut ran = 0;
        for (from, to) in &renames {
            if let Err(e) = df_core::ops::create::rename(from, to, false) {
                failed = Some(e.to_string());
                break;
            }
            ran += 1;
            match MovedPath::record(from, to) {
                Ok(record) => moved.push(record),
                // The rename happened but cannot be described, so it cannot be
                // undone. Stop rather than build a record with a hole in it.
                Err(e) => {
                    failed = Some(e.to_string());
                    break;
                }
            }
        }
        // The temporary legs of a swap are internal: the record has to describe
        // where each file *started* and where it *ended*, or `u` would put a
        // file back to a name that was only ever a detour. Collapsing the chain
        // is what makes a swap undoable in one press.
        let moved = collapse_renames(moved);
        let count = moved.len();
        // A search's hits have no scan to bring the new names: the rows are
        // renamed where they stand. Followed through the renames *as they
        // ran*, temporaries included — a swap only comes out swapped played in
        // that order, and a file renamed before its folder only lands in the
        // renamed folder that way.
        let cursor_on = match &self.tab().hits {
            Some(_) => {
                self.tabs.active_mut().follow_hits(&renames[..ran]);
                cursor_on.map(|name| {
                    let was = dir.join(&name);
                    let now_at = crate::hits::moved_to(&was, &renames[..ran]).unwrap_or(was);
                    crate::hits::name_under(&dir, &now_at)
                })
            }
            None => cursor_on,
        };
        if !moved.is_empty() {
            self.journal.record(OpRecord::Renames { moved });
        }
        match failed {
            Some(error) => self.toasts.error(error, now),
            None => self
                .toasts
                .undo(format!("Renamed {}", plural(count, "file", "files")), now),
        }
        self.rescan(&dir, now);
        if let Some(name) = cursor_on {
            // The cursor follows the first file that moved, so the card closes
            // onto the change it made rather than onto wherever the list
            // happens to sort it (`delightful-ui` §8).
            self.attach_view();
            self.tabs.active_mut().cwd.dir.aim_cursor(name);
        }
    }

    /// This window's keymap, asked [`prompt_action`]'s question.
    pub(super) fn prompt_action(&self, chord: Chord) -> Option<InputAction> {
        prompt_action(&self.keymap, chord)
    }

    /// One keystroke into the open prompt.
    ///
    /// The buffer takes **every** key — that is what df-core's editor is for,
    /// and it is why a stray `q` in a rename types a `q` instead of quitting.
    pub(super) fn prompt_key(&mut self, chord: Chord, now: Instant) {
        // The one `[input]` row the buffer cannot serve: the text has to be
        // fetched from another application first, and that is a round trip
        // rather than a keystroke (see [`App::paste_into_prompt`]). Checked
        // here rather than mapped into an [`InputAction`], because there is no
        // editing verb for "wait for a pipe".
        if self.keymap.lookup(Context::Input, chord) == Some(Command::InputCopy) {
            self.copy_from_prompt(now);
            return;
        }
        if self.keymap.lookup(Context::Input, chord) == Some(Command::InputPaste) {
            self.paste_into_prompt(now);
            return;
        }
        // `Tab` finishes a tag. The editor types nothing for it — completion
        // belongs to the prompt around it, not to the line — and `Tags:` is
        // the one prompt with a vocabulary to complete from.
        if chord == Chord::plain(Key::Tab)
            && self
                .prompt
                .as_ref()
                .is_some_and(|prompt| prompt.kind == PromptKind::Tags)
        {
            self.complete_tag();
            return;
        }
        if self.path_prompt_open() && self.path_menu_key(chord) {
            return;
        }
        let action = self.prompt_action(chord);
        let Some(prompt) = &mut self.prompt else {
            return;
        };
        let live = prompt.kind.is_live();
        let event = match action {
            Some(action) => prompt.act(action),
            None => prompt.feed(chord),
        };
        match event {
            InputEvent::Consumed => {
                if live {
                    self.prompt_changed();
                }
            }
            // Only `Enter` hands a spent filter on to the search panel. A
            // click away commits the prompt too ([`App::resolve_prompt_for_click`]),
            // but that is the hand going somewhere else, and opening a panel
            // under it would be answering a question it did not ask.
            InputEvent::Submit(text) if self.filter_ran_out() == Some(RanOut::Search) => {
                self.search_from_filter(text, now)
            }
            InputEvent::Submit(text) => self.submit_prompt(text, now),
            InputEvent::Cancel => self.cancel_prompt(),
        }
    }

    /// Whether the open filter has narrowed this folder to nothing, and if it
    /// has, what `Enter` will do about it.
    ///
    /// `None` while there is no filter prompt, while its field is empty, or
    /// while anything still matches: then `Enter` commits the filter exactly as
    /// it always has, and the prompt has nothing to add.
    ///
    /// The count is the listing's own rows, the ones on screen, because the
    /// filter is live — what the eye sees under the prompt is the answer, and
    /// a filter that has emptied the list has said "not in this folder" as
    /// plainly as it can. Where the search panel cannot go (an archive, a
    /// remote service, the trash: [`App::refusal`]'s places) the filter still
    /// ran out, and says so, but `Enter` has nowhere else to send it.
    pub(super) fn filter_ran_out(&self) -> Option<RanOut> {
        let prompt = self.prompt.as_ref()?;
        if prompt.kind != PromptKind::Filter
            || prompt.query().is_empty()
            || !self.tab().cwd.dir.is_empty()
        {
            return None;
        }
        Some(match self.refusal(Command::SearchName) {
            None => RanOut::Search,
            Some(_) => RanOut::Here,
        })
    }

    /// Keep the open prompt's hint in step with what the filter has found —
    /// here, once a frame, rather than at each keystroke, because a keystroke
    /// is not the only thing that changes the answer. A scan that lands while
    /// the prompt is open can bring the first match with it, and the hint has
    /// to go the moment it does.
    pub(super) fn sync_prompt_hint(&mut self) {
        let hint = self.filter_ran_out().map(RanOut::hint);
        let inked = self.archive_hint();
        if let Some(prompt) = &mut self.prompt {
            prompt.hint = hint;
            prompt.inked = inked;
        }
    }

    /// `Enter` on a filter that has run out of folder: the same letters,
    /// asked of everything below here by name (PLAN §7.2).
    ///
    /// The filter goes rather than staying behind the panel. The empty listing
    /// is what sent you looking, and coming back from the search — `Esc`, or
    /// `Enter` on a hit in this very folder — to a folder still filtered down
    /// to nothing would be coming back to the dead end. Names rather than
    /// contents because a filter is a filter on names; `Tab` is one key away
    /// if the thing turns out to be inside a file.
    pub(super) fn search_from_filter(&mut self, query: String, now: Instant) {
        self.dir().clear_filter();
        self.prompt = None;
        self.open_search(search::Mode::Names);
        if let Some(search) = &mut self.search {
            search.seed(&query, now);
        }
    }

    /// Already-composed text into the open prompt: an IME commit, a dead-key
    /// sequence, or the clipboard's answer to `Ctrl+v`.
    pub(super) fn prompt_text(&mut self, text: &str) {
        let Some(prompt) = &mut self.prompt else {
            return;
        };
        let live = prompt.kind.is_live();
        prompt.insert_text(text);
        if live {
            self.prompt_changed();
        }
    }

    /// Everything that has to happen when a live query changes:
    /// filter-as-you-type, find-as-you-type, and the help sheet narrowing under
    /// the cursor.
    pub(super) fn prompt_changed(&mut self) {
        let Some(prompt) = &self.prompt else { return };
        let (kind, query, origin) = (prompt.kind, prompt.query().to_string(), prompt.origin);
        match kind {
            PromptKind::Filter => self.dir().set_filter(query),
            PromptKind::FindNext | PromptKind::FindPrev => {
                let direction = find_direction(kind);
                // Find-as-you-type is a cursor command made one letter at a
                // time, so each letter ends a scroll — the same rule every
                // other cursor command follows (see [`crate::tab::Listing`]).
                self.attach_view();
                let dir = self.dir();
                // From the origin every time, not from the last match: typing a
                // second letter must narrow the search, never walk it forward
                // through the directory.
                dir.set_cursor(origin);
                if !query.is_empty() {
                    dir.find(&query, direction);
                }
            }
            PromptKind::HelpFilter => {
                self.help_query = query;
                // The line the cursor was on may not be in the sheet any more,
                // so it goes back to the first binding — which is also the one
                // the narrowed list is *about*.
                if let Some(mut help) = self.help {
                    let lines = self.help_lines();
                    help.reset(&lines);
                    self.help = Some(help);
                }
            }
            _ => {}
        }
        self.apply_visual();
    }

    /// `Enter`. A prompt whose work *failed* stays open with the reason beside
    /// it (PLAN §5: "errors as inline bar text, not toasts"), because the fix is
    /// almost always one more keystroke in the field you are already in.
    pub(super) fn submit_prompt(&mut self, text: String, now: Instant) {
        let Some(kind) = self.prompt.as_ref().map(|p| p.kind) else {
            return;
        };
        let error = match kind {
            PromptKind::Filter | PromptKind::HelpFilter => None,
            PromptKind::FindNext | PromptKind::FindPrev => {
                // What `n` and `N` repeat.
                self.last_find = Some((text.clone(), find_direction(kind)));
                None
            }
            PromptKind::Create => self.create(&text, now).err(),
            // A folder whatever is typed: a name that already ends in `/` is
            // the same folder, and a blank one is refused by `create`.
            PromptKind::NewFolder => {
                let name = text.trim().trim_end_matches('/');
                let name = if name.is_empty() {
                    String::new()
                } else {
                    format!("{name}/")
                };
                self.create(&name, now).err()
            }
            // A key that cannot be had is said in a toast and the field
            // stays as typed, as a refused save name is.
            PromptKind::Pin => {
                if !self.pin_submit(&text, now) {
                    return;
                }
                None
            }
            PromptKind::Rename | PromptKind::RenameEmptyStem => self.rename(&text, now).err(),
            PromptKind::Shell => {
                let paths = self.targets();
                self.run_shell(&text, paths, false, now);
                None
            }
            PromptKind::ShellBlock => {
                let paths = self.targets();
                self.run_shell(&text, paths, true, now);
                None
            }
            PromptKind::ConflictRename => {
                self.conflict_rename(&text, now);
                // The dialog owns the outcome: it either takes the name or puts
                // its own message on the prompt it re-opened.
                return;
            }
            // The lit folder, when one is, else what the text says.
            PromptKind::Path => match self.path_menu.chosen().map(Path::to_path_buf) {
                Some(path) => self.go_to(path, now).err(),
                None => self.go_to_path(&text, now).err(),
            },
            // An address that is not one stays in the field with the reason
            // beside it; one that is goes to the pool, and the prompt closes.
            PromptKind::Connect => match crate::mounts::connect_url(&text) {
                Ok(url) => {
                    self.connect(url, now);
                    None
                }
                Err(message) => Some(message),
            },
            PromptKind::SaveAs => match self.save_as(&text, now) {
                SaveAs::Done => None,
                SaveAs::Refused(message) => Some(message),
                // A toast has said why; the field stays exactly as typed,
                // because the fix is a different name and it is one edit away.
                SaveAs::Kept => return,
            },
            PromptKind::Archive => match self.archive_submit(&text, now) {
                compress::Answer::Done => None,
                compress::Answer::Refused(message) => Some(message),
                compress::Answer::Kept => return,
            },
            // Whatever cannot be written is said in a toast (see
            // [`App::tags_submit`]); the prompt closes either way.
            PromptKind::Tags => {
                self.tags_submit(&text, now);
                None
            }
        };
        match error {
            Some(message) => {
                if let Some(prompt) = &mut self.prompt {
                    prompt.error = Some(message);
                }
            }
            None => {
                self.prompt = None;
                self.sync_context();
            }
        }
    }

    /// `Esc`: undo what the prompt did and close it.
    pub(super) fn cancel_prompt(&mut self) {
        let Some(prompt) = self.prompt.take() else {
            return;
        };
        match prompt.kind {
            PromptKind::Filter => self.dir().clear_filter(),
            PromptKind::FindNext | PromptKind::FindPrev => {
                let origin = prompt.origin;
                self.dir().set_cursor(origin);
            }
            // The sheet widens back out, and its cursor goes back to the top
            // with it — the row it was on was in the *narrowed* list.
            PromptKind::HelpFilter => self.clear_help_filter(),
            PromptKind::Tags => self.tags_cancelled(),
            // A cancelled conflict rename goes back to the dialog, which is
            // still holding the unanswered conflict.
            _ => {}
        }
        self.sync_context();
    }

    /// A press has landed somewhere that is not the open prompt: settle the
    /// prompt first, so the press is handled as though it had never been
    /// open. Which way it settles is [`click_outside_action`]'s table.
    ///
    /// A commit goes through [`App::submit_prompt`] with the text as it
    /// stands, exactly as `Enter` would, so `n` repeats a find that was
    /// clicked away from and the filter chip takes over from the field.
    /// Both roads end in [`App::sync_context`], so the keyboard is back in
    /// the list before the press that closed the prompt is dispatched.
    pub(super) fn resolve_prompt_for_click(&mut self, now: Instant) {
        let Some((kind, text)) = self
            .prompt
            .as_ref()
            .map(|prompt| (prompt.kind, prompt.query().to_string()))
        else {
            return;
        };
        match click_outside_action(kind) {
            ClickOutside::Cancel => self.cancel_prompt(),
            ClickOutside::Commit => self.submit_prompt(text, now),
            ClickOutside::Keep => {}
        }
    }

    /// `a`. A trailing `/` means a directory, and missing parents are made
    /// (df-core's `create`, which records what it had to make so `u` can peel
    /// them off again).
    pub(super) fn create(&mut self, text: &str, now: Instant) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("no name given".to_string());
        }
        if let Some(at) = self.remote_at() {
            return self.remote_create(at, text);
        }
        let cwd = self.cwd();
        let path = cwd.join(text);
        let created = df_core::ops::create(&path).map_err(|e| e.to_string())?;
        let name = created
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Ok(fingerprint) = Fingerprint::of(&created.path) {
            self.journal.record(OpRecord::Create {
                path: created.path.clone(),
                is_dir: created.is_dir,
                fingerprint,
                created_parents: created.created_parents,
            });
        }
        self.toasts.undo(
            format!(
                "Created {} {name}",
                if created.is_dir { "folder" } else { "file" }
            ),
            now,
        );
        self.rescan(&cwd, now);
        self.attach_view();
        // The row that appears *here*: `a/b/c/` makes three levels and this
        // listing only ever shows the first of them. Aimed, because the scan
        // that brings it was asked for on the line above and has not landed.
        let row = first_under(&cwd, &created.path)
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned());
        if let Some(row) = row {
            self.dir().aim_cursor(row);
        }
        Ok(())
    }

    /// `r` / `R`.
    pub(super) fn rename(&mut self, text: &str, now: Instant) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("no name given".to_string());
        }
        if let Some(at) = self.remote_at() {
            return self.remote_rename(at, text);
        }
        let Some(from) = self
            .tab()
            .cwd
            .dir
            .cursor_entry()
            .map(|entry| entry.path.clone())
        else {
            return Err("Nothing under the cursor".to_string());
        };
        // In a search's hits the file is renamed where it is, beside its own
        // folder's files — not moved into the root the rows are named from.
        let to = match (&self.tab().hits, from.parent()) {
            (Some(_), Some(folder)) => folder.join(text),
            _ => self.cwd().join(text),
        };
        df_core::ops::rename(&from, &to, false).map_err(|e| e.to_string())?;
        if let Ok(moved) = MovedPath::record(&from, &to) {
            self.journal.record(OpRecord::Rename { moved });
        }
        let name = to
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.toasts.undo(format!("Renamed to {name}"), now);
        // …and its row follows: a hits listing has no scan to bring the new
        // name, so the row is renamed in place, and the cursor stays on it.
        if let Some(root) = self.tab().hits.as_ref().map(|v| v.root().to_path_buf()) {
            self.tabs
                .active_mut()
                .follow_hits(&[(from.clone(), to.clone())]);
            // The folder it is in may be the root, which the parent column
            // is listing.
            if let Some(folder) = to.parent() {
                self.rescan(folder, now);
            }
            self.attach_view();
            self.dir().aim_cursor(crate::hits::name_under(&root, &to));
            return Ok(());
        }
        let cwd = self.cwd();
        self.rescan(&cwd, now);
        self.attach_view();
        // Aimed: the new name is not a row until the rescan lands, and the old
        // one the cursor remembers is about to vanish.
        self.dir().aim_cursor(name);
        Ok(())
    }

    /// `Enter` on `Go to:`.
    ///
    /// A directory is gone to. A file is gone to *with the cursor on it* —
    /// its directory opens and the row is aimed at, the shape
    /// `delightfile <file>` and a tray row already have. Anything else keeps
    /// the field open with the reason beside it, because the fix is almost
    /// always one typo away in the text that is still under the caret.
    pub(super) fn go_to_path(&mut self, text: &str, now: Instant) -> Result<(), String> {
        // `sftp://host/srv` and `rclone://r2/bucket` are places too, and
        // `navigate` is where every door into one is routed. `typed_path` would
        // have joined the URL onto the directory on screen as if it were a
        // relative folder name.
        let typed = Path::new(text.trim());
        if crate::remote::is_remote(typed) {
            self.navigate(typed.to_path_buf(), now);
            return Ok(());
        }
        self.go_to(typed_path(text, &self.cwd(), home().as_deref()), now)
    }

    fn go_to(&mut self, path: PathBuf, now: Instant) -> Result<(), String> {
        if path.is_dir() {
            self.jump_to(path, now);
            return Ok(());
        }
        if path.exists() {
            self.reveal(&path, now);
            return Ok(());
        }
        Err("No such folder".to_string())
    }

    /// The conflict dialog's rename came back from the prompt.
    pub(super) fn conflict_rename(&mut self, text: &str, now: Instant) {
        let Some(Dialog::Conflict(dialog)) = &mut self.dialog else {
            self.prompt = None;
            self.sync_context();
            return;
        };
        match dialog.rename(text.trim()) {
            Step::NeedName(name) => {
                // Refused: put the message on the prompt and leave it open, with
                // what was typed still in it.
                if let Some(prompt) = &mut self.prompt {
                    prompt.error = dialog.error.clone();
                    let _ = name;
                }
            }
            Step::Continue => {
                self.prompt = None;
                self.sync_context();
            }
            Step::Settled => {
                let plan = match self.dialog.take() {
                    Some(Dialog::Conflict(dialog)) => Some(dialog.plan),
                    other => {
                        self.dialog = other;
                        None
                    }
                };
                self.prompt = None;
                if let Some(plan) = plan {
                    self.spawn_paste(plan, now);
                }
                self.sync_context();
            }
        }
    }
}
