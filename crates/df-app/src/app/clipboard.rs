//! The system clipboard (PLAN §7.4): the data device, copying out, pasting
//! in, and what a drop from another program brings.
//!
//! A child of `app` for the reason the other surfaces' glue is: it needs the
//! private fields.

use std::path::{Path, PathBuf};
use std::time::Instant;

use df_core::keymap::Command;
use df_core::ops::journal::{Fingerprint, OpRecord};
use df_core::ops::paste::Clipboard;
use df_core::text::grouped;
use winit::event::WindowEvent;

use super::{
    file_name, plural_verb, scannable, App, Dialog, Incoming, PendingCopy, PendingPaste,
    PendingTextPaste, Piece, WlCopy, CLIPBOARD_ANSWER, WL_COPY_SETTLE,
};
use crate::dnd;
use crate::spot::Spot;
use crate::ui::Column;

impl App {
    /// What [`crate::platform::desktop`] has to say, once a frame.
    pub(super) fn poll_data_device(&mut self, now: Instant) {
        // winit's drops first ([`App::winit_drop`]), read as the device's
        // drop events are read below. Only these four are ever queued, and
        // on Wayland none is.
        for event in std::mem::take(&mut self.native_drops) {
            match event {
                crate::platform::desktop::Event::Enter { at, ours } => {
                    self.incoming = Some(Incoming {
                        at: egui::pos2(at.0, at.1),
                        ours,
                    });
                }
                crate::platform::desktop::Event::Motion { at } => {
                    if let Some(incoming) = &mut self.incoming {
                        incoming.at = egui::pos2(at.0, at.1);
                    }
                }
                crate::platform::desktop::Event::Leave => self.incoming = None,
                crate::platform::desktop::Event::Drop { paths, ours } => {
                    let at = self.incoming.take().map(|incoming| incoming.at);
                    self.take_external_drop(paths, ours, at, now);
                }
                _ => {}
            }
        }
        let Some(device) = &self.data_device else {
            return;
        };
        let ready = device.ready();
        for event in device.poll() {
            match event {
                crate::platform::desktop::Event::Enter { at, ours } => {
                    self.incoming = Some(Incoming {
                        at: egui::pos2(at.0, at.1),
                        ours,
                    });
                }
                crate::platform::desktop::Event::Motion { at } => {
                    if let Some(incoming) = &mut self.incoming {
                        incoming.at = egui::pos2(at.0, at.1);
                    }
                }
                crate::platform::desktop::Event::Leave => self.incoming = None,
                crate::platform::desktop::Event::Drop { paths, ours } => {
                    let at = self.incoming.take().map(|incoming| incoming.at);
                    self.take_external_drop(paths, ours, at, now);
                }
                crate::platform::desktop::Event::DragEnded => {
                    // Our own drag, back from the compositor. Whatever it did
                    // out there, this side is done holding files.
                    self.drag = None;
                    self.press = None;
                    self.targets.tick(None, None, now);
                }
                crate::platform::desktop::Event::Selection { mimes } => {
                    self.clipboard_offered(mimes);
                }
                crate::platform::desktop::Event::Copied { ok } => self.copy_answered(ok, now),
                crate::platform::desktop::Event::Pasted { seq, bytes } => {
                    // A prompt's `Ctrl+v` first: it draws its sequence numbers
                    // from the same counter, so at most one of the two slots
                    // can be waiting on any given answer.
                    if self
                        .pending_text_paste
                        .as_ref()
                        .is_some_and(|p| p.seq == seq)
                    {
                        let Some(pending) = self.pending_text_paste.take() else {
                            continue;
                        };
                        match bytes {
                            Ok(bytes) => self.take_pasted_text(pending, bytes),
                            Err(failure) => {
                                log::warn!("clipboard: the paste came back incomplete: {failure}");
                                self.toasts.error(failure.to_string(), now);
                            }
                        }
                        continue;
                    }
                    // Only the paste that is still outstanding. An answer to a
                    // request the user has already superseded is dropped where
                    // it arrives rather than applied with somebody else's
                    // meaning — see [`PendingPaste::seq`].
                    if self.pending_paste.as_ref().is_none_or(|p| p.seq != seq) {
                        continue;
                    }
                    let Some(pending) = self.pending_paste.take() else {
                        continue;
                    };
                    match bytes {
                        Ok(bytes) => self.take_pasted(pending, bytes, now),
                        // The clipboard changed hands between `p` and the read
                        // that answered it, or the source stopped part way
                        // through. Either way nothing is written: the bytes
                        // that did arrive are half a file, and a half file
                        // written under a green toast is worse than no paste.
                        Err(failure) => {
                            log::warn!("clipboard: the paste came back incomplete: {failure}");
                            self.toasts.error(failure.to_string(), now);
                        }
                    }
                }
            }
        }
        // The thread stopped between one frame and the next. Everything that
        // was waiting on it is now waiting on nothing.
        if self.clipboard_ready && !ready {
            self.clipboard_thread_gone(now);
        }
        self.clipboard_ready = ready;
        self.expire_clipboard(now);
    }

    /// The wayland thread has gone. Answer everything it was holding.
    ///
    /// Out loud and, where it can be, *usefully*: a copy still has its bytes,
    /// so it goes back out through `wl-copy` and the toast the user was
    /// promised still arrives; a paste has only a mime, so it is re-asked
    /// through `wl-paste`, which is the same fallback a session that never had
    /// a data device uses. What must not happen is what used to: silence, a
    /// `pending_copy` entry nothing will ever pop, and a clipboard that has
    /// stopped working without saying so.
    pub(super) fn clipboard_thread_gone(&mut self, now: Instant) {
        self.clipboard_mirrored = false;
        let waiting = self.pending_copy.len()
            + usize::from(self.pending_paste.is_some())
            + usize::from(self.pending_text_paste.is_some());
        if waiting == 0 {
            return;
        }
        log::info!("clipboard: the wayland thread stopped with {waiting} request(s) in flight");
        let stranded: Vec<PendingCopy> = self.pending_copy.drain(..).collect();
        for copy in stranded {
            let Some(message) = copy.message else {
                continue;
            };
            self.copy_via_wl_copy(copy.mime.as_deref(), &copy.bytes, &message, now);
        }
        if let Some(pending) = self.pending_paste.take() {
            self.paste_via_wl_paste(pending, now);
        }
        if self.pending_text_paste.take().is_some() {
            // A prompt's paste has no bytes of its own to re-send and nothing
            // to undo — it is one keystroke, and the cheapest honest answer is
            // to say so rather than to make a second round trip on behalf of a
            // field that may not be open any more.
            self.toasts.notice(
                format!(
                    "The clipboard stopped answering — press {} again",
                    crate::keys::written("ctrl+v")
                ),
                now,
            );
        }
    }

    /// A copy or paste the compositor never answered. See [`CLIPBOARD_ANSWER`].
    ///
    /// One per frame at most, and the oldest first: `pending_copy` is a queue
    /// answered in order, so the one that has been waiting longest is the one
    /// at the front and nothing behind it can have expired first.
    pub(super) fn expire_clipboard(&mut self, now: Instant) {
        if self
            .pending_copy
            .front()
            .is_some_and(|copy| now.saturating_duration_since(copy.asked) >= CLIPBOARD_ANSWER)
        {
            // Popped through the ordinary "the compositor said no" path, which
            // is what a silence of ten seconds amounts to: it falls back to
            // `wl-copy` and the user still gets their toast.
            log::info!("clipboard: no answer to the copy in {CLIPBOARD_ANSWER:?}");
            self.copy_answered(false, now);
        }
        if self
            .pending_paste
            .as_ref()
            .is_some_and(|paste| now.saturating_duration_since(paste.asked) >= CLIPBOARD_ANSWER)
        {
            let Some(pending) = self.pending_paste.take() else {
                return;
            };
            log::info!(
                "clipboard: no answer to the paste in {CLIPBOARD_ANSWER:?}; trying wl-paste"
            );
            self.paste_via_wl_paste(pending, now);
        }
        // The prompt's, by the same clock and through the same fallback: the
        // field is usually still open, and the keystroke it answers is one the
        // user has already made.
        if self
            .pending_text_paste
            .as_ref()
            .is_some_and(|paste| now.saturating_duration_since(paste.asked) >= CLIPBOARD_ANSWER)
        {
            let Some(pending) = self.pending_text_paste.take() else {
                return;
            };
            log::info!(
                "clipboard: no answer to the prompt's paste in {CLIPBOARD_ANSWER:?}; trying wl-paste"
            );
            match crate::clipboard::text_offer(&self.clipboard_types)
                .map(|mime| crate::clipboard::paste(&mime))
            {
                Some(Ok(bytes)) => self.take_pasted_text(pending, bytes),
                Some(Err(error)) => self.clip_failed(error, now),
                None => {}
            }
        }
    }

    /// Re-ask for a paste through `wl-paste`, for a native one that never came
    /// back. The same shell-out [`App::paste_system`] falls back to when there
    /// is no data device at all.
    pub(super) fn paste_via_wl_paste(&mut self, pending: PendingPaste, now: Instant) {
        let mime = pending.offer.mime().to_string();
        match crate::clipboard::paste(&mime) {
            Ok(bytes) => {
                log::info!(
                    "clipboard: pasted {mime} via wl-paste ({} bytes)",
                    bytes.len()
                );
                self.take_pasted(pending, bytes, now);
            }
            Err(error) => self.clip_failed(error, now),
        }
    }

    /// A drag from another application, as winit reports it: queued as the
    /// desktop device's events are, for [`App::poll_data_device`] to take.
    ///
    /// winit says which files and when, and nothing else. A drag coming in is
    /// a `HoveredFile` for each file, a drop a `DroppedFile` for each, and
    /// there is no motion in between; so the first `HoveredFile` of a drag is
    /// `Enter` and the rest `Motion`, a drop's files are gathered into one
    /// `Drop`, and `ours` is always false — winit cannot tell another
    /// delightfile window's drag from anybody else's, so that lands as the
    /// copy any other drop is. `at` is where the pointer is, when that can be
    /// told; without it nothing is highlighted, and the drop lands in the
    /// folder on screen.
    pub(super) fn winit_drop(&mut self, event: WindowEvent, at: Option<(f32, f32)>) {
        use crate::platform::desktop::Event;
        let hovering = match self.native_drops.last() {
            Some(Event::Enter { .. } | Event::Motion { .. }) => true,
            Some(_) => false,
            None => self.incoming.is_some(),
        };
        match event {
            WindowEvent::HoveredFile(_) => {
                let Some(at) = at else {
                    return;
                };
                self.native_drops.push(if hovering {
                    Event::Motion { at }
                } else {
                    Event::Enter { at, ours: false }
                });
            }
            WindowEvent::HoveredFileCancelled => self.native_drops.push(Event::Leave),
            WindowEvent::DroppedFile(path) => match self.native_drops.last_mut() {
                Some(Event::Drop { paths, .. }) => paths.push(path),
                _ => self.native_drops.push(Event::Drop {
                    paths: vec![path],
                    ours: false,
                }),
            },
            _ => {}
        }
    }

    /// A drop from another application (PLAN §7.1's "drop in").
    ///
    /// Always a **copy**, whatever the source thought it was offering: the file
    /// is somebody else's until they say otherwise, and a drop that moved files
    /// out of another program's directory on its own initiative is not a
    /// behaviour a file manager gets to have.
    pub(super) fn take_external_drop(
        &mut self,
        paths: Vec<PathBuf>,
        ours: bool,
        at: Option<egui::Pos2>,
        now: Instant,
    ) {
        if ours {
            // Our own drag, dropped back on our own window after a trip
            // through the compositor. The local gesture is over — and the verb
            // went with it: once the compositor owns the pointer nothing tells
            // this side which modifiers are held, so the drop takes the same
            // copy every other external drop does rather than guessing at a
            // move it cannot undo the guess for.
            self.drag = None;
        }
        if paths.is_empty() {
            self.toasts
                .notice("Nothing in that drop this can open", now);
            return;
        }
        let dest = match at.and_then(|at| self.dropped_target(at)) {
            Some(dest) => dest,
            // Over nothing that names a folder, a drop lands in the one on
            // screen — and a search's hits are not one (`p`'s refusal).
            None if self.tab().hits.is_some() => {
                if let Some(notice) = self.refusal(Command::Paste) {
                    self.toasts.notice(notice, now);
                }
                return;
            }
            None => self.cwd(),
        };
        self.bounce_at(&dest, now);
        // The trash among them, which files are not copied into.
        self.drop_here(&paths, &dest, dnd::Verb::Copy, now);
    }

    /// Where an external drop at `at` lands.
    ///
    /// Recomputed from the *last frame's* geometry, which is the only geometry
    /// there is at the moment a `wl_data_device.drop` arrives — the frame that
    /// drew the highlight the user was aiming at.
    pub(super) fn dropped_target(&self, at: egui::Pos2) -> Option<PathBuf> {
        let target = dnd::target_at(self.zones.as_ref()?, at, |column, index| match column {
            Column::List => self.tab().cwd.dir.row(index).is_some_and(|e| e.is_dir()),
            Column::Parent => self
                .tab()
                .parent
                .as_ref()
                .and_then(|p| p.dir.row(index))
                .is_some_and(|e| e.is_dir()),
        })?;
        self.dest_of(target)
    }

    // ── The system clipboard (PLAN §7.4) ────────────────────────────────────

    /// `Y`: the native port of `clipboard.sh`.
    ///
    /// The selection is spent here as it is by `y` ([`App::set_clipboard`]):
    /// it said what to copy, and the copy is made.
    pub(super) fn yank_to_system(&mut self, now: Instant) {
        let paths = self.targets();
        if paths.is_empty() {
            self.toasts.notice("Nothing to copy", now);
            return;
        }
        self.spend_selection();
        let single = paths.first().filter(|_| paths.len() == 1).cloned();
        let (mime, size) = match &single {
            Some(path) => self.type_of(path),
            None => (df_core::fs::mime::UNKNOWN_MIME, 0),
        };
        match crate::clipboard::branch_for(paths.len(), mime, size) {
            crate::clipboard::Branch::Image(mime) => {
                let Some(path) = single else { return };
                let Some(bytes) = self.read_for_clipboard(&path, now) else {
                    return;
                };
                let label = crate::clipboard::image_label(mime);
                self.offer(Some(mime), &bytes, format!("Copied image ({label})"), now);
            }
            crate::clipboard::Branch::Text => {
                let Some(path) = single else { return };
                let Some(bytes) = self.read_for_clipboard(&path, now) else {
                    return;
                };
                let name = file_name(&path);
                self.offer(None, &bytes, format!("Copied text: {name}"), now);
            }
            crate::clipboard::Branch::Uris => {
                let list = crate::clipboard::uri_list(&paths);
                let message = match &single {
                    Some(path) => format!("Copied file reference: {}", file_name(path)),
                    None => format!("Copied {} paths", grouped(paths.len() as u64)),
                };
                self.offer(Some("text/uri-list"), list.as_bytes(), message, now);
            }
        }
    }

    /// `c t`: the native port of `copy-text.sh`.
    pub(super) fn copy_file_text(&mut self, now: Instant) {
        let paths = self.targets();
        let single = paths.first().filter(|_| paths.len() == 1).cloned();
        let Some(path) = single else {
            // The script's own fallback: more than one file (or none) is a
            // plain yank, because there is no such thing as the text of two
            // files.
            self.set_clipboard(false, now);
            if !paths.is_empty() {
                self.toasts
                    .notice("Copied the files — text comes from one file at a time", now);
            }
            return;
        };
        let (mime, _) = self.type_of(&path);
        if !crate::clipboard::is_text_like(mime) {
            self.set_clipboard(false, now);
            self.toasts.notice(
                format!("Copied the file — {} is not text", file_name(&path)),
                now,
            );
            return;
        }
        let Some(bytes) = self.read_for_clipboard(&path, now) else {
            return;
        };
        let name = file_name(&path);
        self.offer(None, &bytes, format!("Copied text contents: {name}"), now);
    }

    /// `c c` / `c d` / `c f` / `c n`.
    pub(super) fn copy_piece(&mut self, piece: Piece, now: Instant) {
        let Some(path) = self
            .tab()
            .cwd
            .dir
            .cursor_entry()
            .map(|entry| entry.path.clone())
        else {
            self.toasts.notice("Nothing under the cursor", now);
            return;
        };
        let text = match piece {
            Piece::Path => path.to_string_lossy().into_owned(),
            Piece::Dirname => path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| df_core::path::root_of(&path))
                .to_string_lossy()
                .into_owned(),
            Piece::Filename => file_name(&path),
            Piece::Stem => path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        let what = match piece {
            Piece::Path => "path",
            Piece::Dirname => "folder path",
            Piece::Filename => "name",
            Piece::Stem => "name without extension",
        };
        self.offer(None, text.as_bytes(), format!("Copied {what}"), now);
    }

    /// The spot panel's `c c`: the focused row's value.
    pub(super) fn copy_spot_cell(&mut self, now: Instant) {
        let Some((label, text)) = self.spot.as_ref().and_then(Spot::cell_text) else {
            self.toasts.notice("Nothing to copy on this row", now);
            return;
        };
        self.offer(
            None,
            text.as_bytes(),
            format!("Copied {}", label.to_lowercase()),
            now,
        );
    }

    /// Hand bytes to the clipboard and say what happened, either way.
    ///
    /// The toast is *not* shown here, on either path. `set_selection` is a
    /// request, and until the compositor has answered it the only honest thing
    /// to say is nothing: the message waits in [`App::pending_copy`] for
    /// [`crate::platform::desktop::Event::Copied`]. The fallback waits too, in
    /// [`WlCopy`] — the shell-out used to claim "Copied" the moment `wl-copy`'s
    /// parent exited, which it does *before* its forked server has taken
    /// anything, so the one toast that path could show was the one it had not
    /// earned.
    pub(super) fn offer(
        &mut self,
        mime: Option<&str>,
        bytes: &[u8],
        message: String,
        now: Instant,
    ) {
        // `ready()` *and* the send being accepted. The flag is cleared when the
        // wayland thread exits, but a thread that exits between the two lines
        // would leave a copy sitting in a channel with nobody to read it and a
        // toast waiting forever on an answer that is not coming.
        let taken = self.data_device.as_ref().is_some_and(|device| {
            device.ready()
                && device.set_selection(crate::clipboard::offer_mimes(mime), bytes.to_vec())
        });
        if taken {
            self.pending_copy.push_back(PendingCopy {
                message: Some(message),
                mime: mime.map(str::to_string),
                bytes: bytes.to_vec(),
                asked: now,
            });
            return;
        }
        // No data device: an X11 session, a compositor without the protocol, or
        // a thread that has stopped. `wl-copy` is the fallback and its failures
        // are failures.
        self.copy_via_wl_copy(mime, bytes, &message, now);
    }

    /// The `wl-copy` half of a copy, used both when there was never a data
    /// device and when there was one and it said no.
    ///
    /// **The toast is not shown here**, for the same reason the native path
    /// does not show one in [`App::offer`]: `wl-copy` has been started, and a
    /// process that has been started is not a clipboard that has been taken.
    /// [`App::settle_wl_copy`] says so a frame or two later, once the child has
    /// lived through [`WL_COPY_SETTLE`]. `true` means it was started.
    pub(super) fn copy_via_wl_copy(
        &mut self,
        mime: Option<&str>,
        bytes: &[u8],
        message: &str,
        now: Instant,
    ) -> bool {
        // The old server goes before the new one starts. Two `--foreground`
        // copies cannot both hold the selection, and the loser would sit there
        // for the rest of the session with nobody left to notice it.
        self.retire_wl_copy();
        match crate::clipboard::copy(mime, bytes) {
            Ok(Some(child)) => {
                log::info!("clipboard: handed {} bytes to wl-copy", bytes.len());
                self.wl_copy = Some(WlCopy {
                    child,
                    message: Some(message.to_string()),
                    started: now,
                });
                true
            }
            // A clipboard that copies before it returns (a platform's own,
            // not a process to watch): already settled, so there is nothing
            // to wait on and the toast is owed now.
            Ok(None) => {
                log::info!("clipboard: copied {} bytes", bytes.len());
                self.toasts.notice(message.to_string(), now);
                true
            }
            Err(error) => {
                self.clip_failed(error, now);
                false
            }
        }
    }

    /// Has the `wl-copy` we started earned its toast, or lost the copy?
    ///
    /// Once a frame, and cheap: a `try_wait` on a child that is nearly always
    /// still running. The frame it needs is asked for by
    /// [`App::next_deadline`], because a copy typed into an otherwise idle
    /// window would otherwise have nothing to wake it 150 ms later.
    pub(super) fn settle_wl_copy(&mut self, now: Instant) {
        let Some(state) = self.wl_copy.as_mut() else {
            return;
        };
        let exit = match state.child.try_wait() {
            Ok(exit) => exit,
            // A child we cannot ask after is a child we cannot answer for.
            Err(error) => {
                let owed = state.message.is_some();
                self.wl_copy = None;
                if owed {
                    self.toasts.error(format!("wl-copy: {error}"), now);
                }
                return;
            }
        };
        let settled = now.saturating_duration_since(state.started) >= WL_COPY_SETTLE;
        match exit {
            // Still serving, too soon to say so.
            None if !settled => {}
            // Still serving after the settle window. That is as close to "the
            // clipboard has it" as a separate process gets, and it is a great
            // deal closer than the old exit-zero was.
            None => {
                if let Some(message) = state.message.take() {
                    log::info!("clipboard: wl-copy is serving the selection");
                    self.toasts.notice(message, now);
                }
            }
            Some(status) => {
                let owed = state.message.take();
                self.wl_copy = None;
                match owed {
                    // Gone before it had served anything: no display, a
                    // compositor that refused it, an argument it did not like.
                    Some(_) if !status.success() => self.toasts.error(
                        format!("The clipboard refused the copy — wl-copy exited {status}"),
                        now,
                    ),
                    // Gone, but cleanly and quickly. Nothing to be gained by
                    // calling that a failure when the tool says it is not one.
                    Some(message) => self.toasts.notice(message, now),
                    // Nothing owed: this is the copy the user was already told
                    // about, ending because another client took the clipboard.
                    // That is the clipboard working.
                    None => log::info!("clipboard: wl-copy handed the selection on ({status})"),
                }
            }
        }
    }

    /// Kill and collect the `wl-copy` we are done with, if there is one.
    pub(super) fn retire_wl_copy(&mut self) {
        let Some(mut state) = self.wl_copy.take() else {
            return;
        };
        if state.message.is_some() {
            // Replaced inside its own settle window. The newer copy is the one
            // the user is waiting on, and two toasts for one keystroke's worth
            // of intent would be one too many.
            log::info!("clipboard: a newer copy replaced a wl-copy that had not settled");
        }
        crate::clipboard::reap(&mut state.child);
    }

    /// The compositor's answer to the oldest outstanding `set_selection`.
    ///
    /// A refusal is not the end of the copy. `set_selection` needs an input
    /// serial and a compositor that will take it, and the one refusal that
    /// happens in practice — a window that has been clicked into but never
    /// typed in, so the seat has handed out no serial this thread has seen — is
    /// exactly the case `wl-copy` handles, because it is a separate client with
    /// a seat of its own. So the fallback runs once, here, and the red toast is
    /// kept for the copy that failed *both* ways: a "the compositor refused the
    /// copy" on a machine where the text did reach the clipboard is a lie the
    /// user has no way to check.
    pub(super) fn copy_answered(&mut self, ok: bool, now: Instant) {
        let Some(pending) = self.pending_copy.pop_front() else {
            return;
        };
        let Some(message) = pending.message else {
            // The mirror of a `y`. The last one answered is the one being
            // carried, unless it has been put down since.
            self.clipboard_mirrored = ok && !self.clipboard.is_empty();
            return;
        };
        if ok {
            log::info!("clipboard: copied via wl_data_device");
            self.toasts.notice(message, now);
            return;
        }
        log::info!("clipboard: the compositor refused the selection; trying wl-copy");
        self.copy_via_wl_copy(pending.mime.as_deref(), &pending.bytes, &message, now);
    }

    pub(super) fn clip_failed(&mut self, error: crate::clipboard::ClipError, now: Instant) {
        // Red, whichever it is. A missing `wl-clipboard` is only ever reached
        // when the protocol was not there either, so it is not a degradation
        // any more — it is a copy that did not happen, and a quiet grey notice
        // for that is how a clipboard silently stops working.
        self.toasts.error(error.to_string(), now);
    }

    /// What a path is, and how big — the two inputs to
    /// [`crate::clipboard::branch_for`].
    ///
    /// The mime is sniffed from the file's own bytes rather than from its name,
    /// which is what `file -b --mime-type` does in the script; the *hint* is the
    /// listing's extension guess, which is what keeps a `.rs` reading as source
    /// rather than as plain text.
    pub(super) fn type_of(&self, path: &Path) -> (&'static str, u64) {
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        if path.is_dir() {
            // A directory has no contents to put on a clipboard, so it is
            // always a reference.
            return (df_core::fs::mime::UNKNOWN_MIME, size);
        }
        let hint = self
            .tab()
            .cwd
            .dir
            .entries()
            .iter()
            .find(|entry| entry.path == path)
            .map(|entry| entry.mime)
            .unwrap_or(df_core::fs::mime::UNKNOWN_MIME);
        let mime = df_core::preview::sniff_file(path, hint).unwrap_or(hint);
        (mime, size)
    }

    /// Read a file whose contents are going on the clipboard.
    ///
    /// Blocking, on the event loop, and bounded by
    /// [`crate::clipboard::SIZE_CAP`] — the branch that got here has already
    /// refused anything larger. Reading it on a worker would mean a clipboard
    /// that is set some time after the key was pressed, which is a race with
    /// whatever the user pastes into next.
    pub(super) fn read_for_clipboard(&mut self, path: &Path, now: Instant) -> Option<Vec<u8>> {
        match std::fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                self.toasts
                    .error(format!("{}: {error}", path.display()), now);
                None
            }
        }
    }

    /// `p` with nothing yanked: whatever the *system* clipboard is holding.
    ///
    /// **Precedence, stated once.** What is carried here is pasted while there
    /// is anything, and it is let go of when another program copies files
    /// ([`App::clipboard_offered`]), so between the two the last copy is the
    /// one pasted. Our own offer, still there after `X` or a cut that has been
    /// pasted, is not something to paste.
    pub(super) fn paste_system(&mut self, force: bool, now: Instant) {
        // The native path decides from the mirror and then *waits*: the read
        // is a pipe another application fills, and doing that here would park
        // the paint loop for as long as it felt like taking.
        let native = self.clipboard_seen && self.data_device.as_ref().is_some_and(|d| d.ready());
        if native {
            let offer = crate::clipboard::choose_offer(&self.clipboard_types)
                .filter(|_| !self.clipboard_is_ours());
            let Some(offer) = offer else {
                self.toasts.notice("Nothing copied yet", now);
                return;
            };
            let mime = offer.mime().to_string();
            self.paste_seq += 1;
            let seq = self.paste_seq;
            let pending = PendingPaste {
                seq,
                offer,
                force,
                tab: self.tab().id,
                dir: self.cwd(),
                asked: now,
            };
            // The send has to be accepted before the paste is recorded as
            // pending: a thread that has exited between the `ready()` above and
            // this line would leave the window waiting for a `Pasted` that is
            // never sent, and `p` would do nothing for the rest of the session.
            let asked = self
                .data_device
                .as_ref()
                .is_some_and(|device| device.receive(seq, mime.clone()));
            if asked {
                log::info!("clipboard: pasting {mime} via wl_data_device");
                self.pending_paste = Some(pending);
                return;
            }
            log::info!("clipboard: the data device is gone; pasting via wl-paste");
        }
        let types = match crate::clipboard::offered_types() {
            Ok(types) => types,
            Err(error) => {
                self.clip_failed(error, now);
                return;
            }
        };
        let Some(offer) = crate::clipboard::choose_offer(&types) else {
            self.toasts.notice("Nothing copied yet", now);
            return;
        };
        let mime = offer.mime().to_string();
        self.paste_seq += 1;
        let pending = PendingPaste {
            seq: self.paste_seq,
            offer,
            force,
            tab: self.tab().id,
            dir: self.cwd(),
            asked: now,
        };
        match crate::clipboard::paste(&mime) {
            Ok(bytes) => {
                log::info!(
                    "clipboard: pasted {mime} via wl-paste ({} bytes)",
                    bytes.len()
                );
                self.take_pasted(pending, bytes, now);
            }
            Err(error) => self.clip_failed(error, now),
        }
    }

    /// `input-copy` — Cmd+C in a prompt on macOS: the field's selection, or
    /// its whole line, to the system clipboard, the way every copy in the
    /// program goes ([`App::offer`]). An empty field has nothing to give and
    /// the press does nothing, as the bulk card's copy does.
    pub(super) fn copy_from_prompt(&mut self, now: Instant) {
        let Some(text) = self
            .prompt
            .as_ref()
            .and_then(|prompt| prompt.copy_text())
            .map(str::to_string)
        else {
            return;
        };
        self.offer(None, text.as_bytes(), "Copied text".to_string(), now);
    }

    /// `Ctrl+v` in a prompt, or in the bulk rename card: the system
    /// clipboard's **text**, typed into the field.
    ///
    /// The same two paths `p` takes and for the same reasons — the native data
    /// device when there is one, `wl-paste` when there is not — because the
    /// bytes come down a pipe another application fills, and waiting for it on
    /// the event loop would park the paint loop for as long as that application
    /// felt like taking. What is different is what is asked for and what
    /// becomes of it: text only (see [`crate::clipboard::text_offer`]), and it
    /// is inserted at the caret rather than written anywhere.
    pub(super) fn paste_into_prompt(&mut self, now: Instant) {
        // The prompt, or failing that the bulk rename card's focused field.
        let kind = match &self.prompt {
            Some(prompt) => Some(prompt.kind),
            None if matches!(self.dialog, Some(Dialog::Bulk(_))) => None,
            None => return,
        };
        let native = self.clipboard_seen && self.data_device.as_ref().is_some_and(|d| d.ready());
        if native {
            let Some(mime) = crate::clipboard::text_offer(&self.clipboard_types) else {
                self.toasts.notice("Nothing on the clipboard to type", now);
                return;
            };
            self.paste_seq += 1;
            let seq = self.paste_seq;
            // Recorded only once the send is accepted, exactly as
            // [`App::paste_system`] does it: a thread that has gone between the
            // `ready()` above and this line would leave the field waiting for a
            // `Pasted` that is never sent.
            let asked = self
                .data_device
                .as_ref()
                .is_some_and(|device| device.receive(seq, mime.clone()));
            if asked {
                log::info!("clipboard: pasting {mime} into the prompt via wl_data_device");
                self.pending_text_paste = Some(PendingTextPaste {
                    seq,
                    kind,
                    opened: self.prompt_opened,
                    asked: now,
                });
                return;
            }
            log::info!("clipboard: the data device is gone; pasting via wl-paste");
        }
        let types = match crate::clipboard::offered_types() {
            Ok(types) => types,
            Err(error) => {
                self.clip_failed(error, now);
                return;
            }
        };
        let Some(mime) = crate::clipboard::text_offer(&types) else {
            self.toasts.notice("Nothing on the clipboard to type", now);
            return;
        };
        match crate::clipboard::paste(&mime) {
            Ok(bytes) => self.type_pasted(&bytes),
            Err(error) => self.clip_failed(error, now),
        }
    }

    /// The clipboard's answer to a `Ctrl+v`, arriving a frame or several later.
    ///
    /// Dropped unless the field that asked is still the field on screen: a
    /// prompt that has closed and re-opened is a *different* prompt, and text
    /// appearing in it would be a paste nobody made into a box nobody pasted
    /// into.
    pub(super) fn take_pasted_text(&mut self, pending: PendingTextPaste, bytes: Vec<u8>) {
        let same = self.prompt_opened == pending.opened;
        let still_open = match pending.kind {
            Some(kind) => self.prompt.as_ref().is_some_and(|p| p.kind == kind && same),
            None => self.prompt.is_none() && matches!(self.dialog, Some(Dialog::Bulk(_))) && same,
        };
        if !still_open {
            log::debug!("clipboard: the prompt the paste was for is gone");
            return;
        }
        self.type_pasted(&bytes);
    }

    /// Clipboard bytes, as one line of text at the caret.
    ///
    /// **One line**, because a prompt is one line: a multi-line clipboard
    /// becomes spaces rather than a name with a newline in it, which is a name
    /// no filesystem should be asked to hold and a filter nothing would match.
    /// Every other control character is dropped for the reason [`Press`] drops
    /// them — an escape character in a query is a query that stops matching for
    /// no visible reason.
    pub(super) fn type_pasted(&mut self, bytes: &[u8]) {
        let text: String = String::from_utf8_lossy(bytes)
            .trim_end_matches(['\n', '\r'])
            .chars()
            .map(|c| {
                if c == '\n' || c == '\r' || c == '\t' {
                    ' '
                } else {
                    c
                }
            })
            .filter(|c| !c.is_control())
            .collect();
        if text.is_empty() {
            return;
        }
        if self.prompt.is_some() {
            self.prompt_text(&text);
        } else {
            self.bulk_text(&text);
        }
    }

    /// The bytes the clipboard finally handed over, whichever path fetched
    /// them, and what the paste that asked for them meant to do.
    ///
    /// **The destination is decided when the key is pressed, not here.** See
    /// [`PendingPaste::tab`]: this can be a frame or several after `p`, and the
    /// cursor can have moved on in the meantime.
    ///
    /// So the paste is *retargeted* rather than thrown away — it goes into
    /// [`PendingPaste::dir`], which is the directory the user aimed it at,
    /// whatever is on screen now. The old rule dropped it and asked for the key
    /// again, which meant a round trip through another application's pipe was
    /// spent for nothing every time somebody pressed `p` and kept browsing;
    /// bytes that have already been fetched are the one thing there is no
    /// reason to discard. A paste that lands somewhere other than the current
    /// view says where it went, because otherwise it would be a write nobody
    /// saw.
    ///
    /// The one case that is still dropped: the tab is gone *and* the directory
    /// is gone with it. There is nothing left to aim at.
    pub(super) fn take_pasted(&mut self, pending: PendingPaste, bytes: Vec<u8>, now: Instant) {
        let dir_there = pending.dir.is_dir();
        let tab_there = self.tabs.iter().any(|tab| tab.id == pending.tab);
        if !dir_there && !tab_there {
            self.toasts.error(
                format!("{} is gone — nothing pasted", file_name(&pending.dir)),
                now,
            );
            return;
        }
        // Said before the paste rather than after it: the file operations below
        // put up toasts of their own, and the one that says *where* has to be
        // the one underneath them rather than the last word.
        if self.cwd() != pending.dir {
            self.toasts.notice(
                format!(
                    "Pasted into {}, where p was pressed",
                    file_name(&pending.dir)
                ),
                now,
            );
        }
        let dest = pending.dir;
        match pending.offer {
            crate::clipboard::Offer::Files => {
                self.paste_clipboard_files(bytes, dest, pending.force, now)
            }
            crate::clipboard::Offer::Image(mime) => {
                let extension = crate::clipboard::image_extension(&mime);
                self.save_clipboard(bytes, extension, dest, now);
            }
            crate::clipboard::Offer::Text(_) => self.save_clipboard(bytes, "txt", dest, now),
        }
    }

    pub(super) fn paste_clipboard_files(
        &mut self,
        bytes: Vec<u8>,
        dest: PathBuf,
        force: bool,
        now: Instant,
    ) {
        let text = String::from_utf8_lossy(&bytes);
        let offered = crate::clipboard::parse_uri_list(&text);
        let count = offered.len();
        // Cross-checked against the filesystem: a clipboard outlives the files
        // in it, and a paste plan built over a path that is gone fails halfway
        // through instead of before it starts.
        let paths: Vec<PathBuf> = offered.into_iter().filter(|path| path.exists()).collect();
        if paths.is_empty() {
            self.toasts.notice(
                if count == 0 {
                    "The clipboard has no files on it".to_string()
                } else {
                    format!(
                        "{} clipboard {} no longer there",
                        grouped(count as u64),
                        plural_verb(count)
                    )
                },
                now,
            );
            return;
        }
        if paths.len() < count {
            self.toasts.notice(
                format!(
                    "{} of {} clipboard files are gone",
                    grouped((count - paths.len()) as u64),
                    grouped(count as u64)
                ),
                now,
            );
        }
        let clipboard = Clipboard::yank(paths);
        // `paste_into` rather than `paste_from`: the destination is the one the
        // key was aimed at, which is not necessarily the one on screen.
        self.paste_into(&clipboard, dest, force, now);
    }

    /// Save what the clipboard is holding as a file in this directory.
    ///
    /// The one paste that is a *local write* rather than a plan: `p` with an
    /// image on the system clipboard lands a file with `std::fs::write`, so
    /// unlike the file paste (which reads its meaning off both ends and can
    /// become an upload) it needs the pane to be a directory on this machine.
    pub(super) fn save_clipboard(
        &mut self,
        bytes: Vec<u8>,
        extension: &str,
        cwd: PathBuf,
        now: Instant,
    ) {
        if !scannable(&cwd) {
            self.toasts
                .notice("The clipboard can only be saved into a local folder", now);
            return;
        }
        if bytes.is_empty() {
            self.toasts.notice("The clipboard is empty", now);
            return;
        }
        let name = format!(
            "clipboard_{}.{extension}",
            crate::format::file_stamp(std::time::SystemTime::now())
        );
        let path = cwd.join(&name);
        if let Err(error) = std::fs::write(&path, &bytes) {
            self.toasts
                .error(format!("{}: {error}", path.display()), now);
            return;
        }
        // Journalled as a create, so `u` takes it back — a paste that made a
        // file and could not be undone would be the one mutation in the program
        // without an inverse.
        if let Ok(fingerprint) = Fingerprint::of(&path) {
            self.journal.record(OpRecord::Create {
                path: path.clone(),
                is_dir: false,
                fingerprint,
                created_parents: Vec::new(),
            });
        }
        self.toasts.undo(
            format!(
                "Pasted {} into {name}",
                crate::format::human_size(bytes.len() as u64)
            ),
            now,
        );
        self.rescan(&cwd, now);
        // The cursor only follows when the file landed where you are looking,
        // and it is aimed rather than placed: the rescan that brings the row
        // was asked for on the line above and has not landed yet.
        if self.cwd() == cwd {
            self.attach_view();
            self.dir().aim_cursor(name);
        }
    }
}
