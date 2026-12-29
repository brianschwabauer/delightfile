//! Playback in the preview (PLAN §4.3, §6): what is hovered, the scrub
//! gesture, mounting and closing the player, and its transport.
//!
//! A child of `app` for the reason the other surfaces' glue is: it needs the
//! private fields.

use std::path::{Path, PathBuf};
use std::time::Instant;

use df_core::preview::PreviewKind;

use super::{is_temporal, App, Pointer, SCRUB_SPRING};
use crate::playback::{Player, TemporalInfo};

impl App {
    /// The hovered file and what the preview pipeline would call it.
    ///
    /// Classified from the **name** rather than from the preview pane's answer,
    /// which is a debounced round trip through a worker: `→ ↓ l` typed at speed
    /// would otherwise find `l` inert on a file whose preview had not landed
    /// yet, and "the transport keys are always the transport keys" is the whole
    /// contract (PLAN §4.3). The name is what yazi's own opener rules go on and
    /// it is a pure function, so this is also what makes `media_hovered`
    /// testable.
    pub(super) fn hovered_kind(&self) -> Option<(PathBuf, PreviewKind)> {
        if self.tab().archive.is_some() || self.tab().remote.is_some() {
            // Inside an archive, and on a remote service, there is no file to
            // decode: the transport keys are inert and the `MediaHovered`
            // bindings are simply not there — which is how PLAN §4.3's reserved
            // keys stay reserved without a special case in the router. (The
            // trash *is* files on this machine, so it keeps its transport.)
            return None;
        }
        let entry = self.tab().cwd.dir.cursor_entry()?;
        let mime = df_core::fs::mime::hint_for_name(&entry.name);
        Some((entry.path.clone(), df_core::preview::kind_for(entry, mime)))
    }

    /// Is the cursor on something the transport could act on?
    pub(super) fn media_hovered(&self) -> bool {
        self.hovered_kind()
            .is_some_and(|(_, kind)| is_temporal(&kind))
    }

    /// **The pointer's half of the transport** (PLAN §7.5): the play/pause
    /// button, and the scrubber on the position strip.
    ///
    /// Ported from delightviewer's `media_pointer`, including the two rules
    /// that make it feel like a control rather than like a region that reacts:
    ///
    /// **The strip has to be *visible* to be pressable.** `strip_alpha` is
    /// sampled before the activity note below wakes it, so the press that
    /// brings a faded strip back is the press that brings it back and nothing
    /// else — a blind seek landing wherever the hand happened to be over the
    /// picture is the worst thing a scrubber can do.
    ///
    /// **A grab is captured.** Once the press has landed on the track, every
    /// pointer position until the release is a seek, clamped into the track's
    /// own x — so the drag can wander off the bar vertically, which every drag
    /// does, without the seek letting go.
    ///
    /// Returns true when the press belonged to the strip, so nothing under it
    /// acts on the same click.
    pub(super) fn media_pointer(
        &mut self,
        preview: egui::Rect,
        pointer: &Pointer,
        now: Instant,
    ) -> bool {
        // A spent spring is dropped rather than kept at its target: `animating`
        // reads the option, and an option that is never `None` is a window that
        // never stops asking for frames (PLAN §1).
        if self
            .scrub_spring
            .is_some_and(|(_, at)| now.saturating_duration_since(at) >= SCRUB_SPRING)
        {
            self.scrub_spring = None;
        }
        let alpha = match (self.transport().is_some(), &self.player) {
            (true, Some(player)) => player.strip_alpha(now),
            _ => {
                self.scrubbing = false;
                return false;
            }
        };
        // **The wake comes before everything else**, including the geometry.
        // A strip that has faded out reports no controls at all, so a pass that
        // gave up on the missing geometry first would be a strip nothing but a
        // transport key could ever bring back — the pointer would move over the
        // pane and the controls would stay gone. Any pointer activity over the
        // pane wakes it; `alpha` was read a line above, so the press that woke
        // it is still a press on an invisible strip and lands on nothing.
        //
        // …except a band's corner or a text selection passing over the pane on
        // its way somewhere: that is the hand drawing a rectangle or selecting
        // text, and a strip that faded in under it would be the transport
        // answering a gesture aimed elsewhere (see [`select::gesture_filter`]).
        let over_pane =
            self.gesture().is_none() && pointer.at.is_some_and(|at| preview.contains(at));
        if over_pane && (pointer.moved || pointer.down || pointer.pressed) {
            if let Some(player) = self.player.as_mut() {
                player.note_activity(now);
            }
        }
        let Some(hits) = self.transport_hits else {
            self.scrubbing = false;
            return false;
        };
        let Some(at) = pointer.at else {
            return self.scrubbing;
        };
        let live = alpha > 0.01;

        if pointer.pressed {
            self.scrub_spring = None;
            // The play glyph is a button, not a scrubber. Tested first and
            // returned from, so a press that lands in the two points where the
            // button's expanded box meets the track is a press of the button —
            // the thing under the finger, not the thing beside it.
            if live && hits.glyph.expand(2.0).contains(at) {
                if let Some(player) = self.player.as_mut() {
                    player.play_pause(now);
                }
                self.scrubbing = false;
                return true;
            }
            // Only the seek *bar* scrubs: the timecodes either side of it are
            // text, and a click on a number is a click on the pane.
            self.scrubbing = live && hits.bar.expand2(egui::vec2(4.0, 10.0)).contains(at);
        }
        if !self.scrubbing {
            return false;
        }
        if pointer.down || pointer.pressed {
            let fraction = ((at.x - hits.bar.left()) / hits.bar.width().max(1.0)).clamp(0.0, 1.0);
            if let Some(player) = self.player.as_mut() {
                player.seek_fraction(fraction, now);
            }
            // The Range's rubber band: past either end of the track the handle
            // keeps following the pointer, but asymptotically — so the drag
            // says "this is the end" by going elastic rather than by going
            // dead.
            self.scrub_overshoot = crate::playback::strip::overshoot_past(hits.bar, at.x);
        }
        if pointer.released {
            self.scrubbing = false;
            // Let go and it snaps back on `back-out`, the curve every other
            // spring in the program settles on (`crate::motion`).
            if self.scrub_overshoot != 0.0 {
                self.scrub_spring = Some((self.scrub_overshoot, now));
                self.scrub_overshoot = 0.0;
            }
        }
        true
    }

    /// Zoom and pan over whatever the preview pane is showing (PLAN §7.5),
    /// and the click that plays or pauses a clip.
    ///
    /// **Run late in the frame, unlike every other pointer handler**, because
    /// the one thing it needs is the size the picture is drawn at — and for a
    /// video that is the decoded frame's, which is not known until the frame
    /// has been converted into a texture a few lines above the call.
    ///
    /// `allowed` is false while a modal, a menu or the seek bar owns the
    /// pointer. Once a drag *has* started it keeps the pointer until the
    /// release wherever it wanders, which is the same capture the scrubber
    /// takes and for the same reason: a pan that let go the moment the hand
    /// left the pane would be a pan you cannot finish.
    pub(super) fn preview_gesture(&mut self, pointer: &Pointer, allowed: bool, now: Instant) {
        let Some((content, fitted)) = self.preview.picture_geometry() else {
            return;
        };
        let live = self.preview.gesture_live();
        let over = allowed && pointer.at.is_some_and(|at| content.contains(at));
        let mut input = crate::preview::gesture::Input::still(content.size(), fitted, now);
        if over || live {
            let centre = content.center();
            // Pane-centre-relative, which is the coordinate system the whole
            // gesture layer works in (see its header).
            input.pointer = pointer.at.map(|at| at - centre);
            input.pointer_down = pointer.down;
            // A press that landed somewhere else does not start a gesture here;
            // its *release* is still fed, so a machine that somehow latched
            // cannot stay latched.
            input.pointer_pressed = pointer.pressed && over;
            input.pointer_released = pointer.released;
            input.pointer_delta = pointer.delta;
            input.velocity = pointer.velocity;
            input.ctrl = pointer.toggle;
            input.zoom_delta = pointer.zoom_delta;
        }
        if over {
            input.wheel = pointer.wheel_raw.clone();
        }
        let Some(_double) = self.preview.gesture(&input, now) else {
            return;
        };
        // **A click on the picture plays or pauses it** — delightviewer's rule,
        // and the reason a clip does not make you find the little glyph on a
        // strip that has faded out.
        //
        // The second click of a double-click toggles it *back*, which is why
        // nothing here reads `_double`: the pair leaves the clip exactly as it
        // found it and the double-click's zoom is all that happened. Toggling
        // on the first click and undoing it on the second is what every video
        // player on the web does, and it is the only arrangement that keeps a
        // single click instant — the alternative is holding every play/pause
        // for the 300 ms it takes to know a second click is not coming.
        if let Some(player) = self.transport() {
            player.play_pause(now);
        }
    }

    /// How far the seek handle is displaced right now: the live drag's rubber
    /// band, or the tail of the spring that is putting it back.
    pub(super) fn scrub_overshoot_at(&self, now: Instant) -> f32 {
        if self.scrubbing {
            return self.scrub_overshoot;
        }
        match self.scrub_spring {
            Some((from, at)) => {
                let t =
                    now.saturating_duration_since(at).as_secs_f32() / SCRUB_SPRING.as_secs_f32();
                if t >= 1.0 {
                    0.0
                } else {
                    from * (1.0 - crate::motion::Easing::BackOut.apply(t))
                }
            }
            None => 0.0,
        }
    }

    /// Keep the controller pointed at the hovered file (PLAN §10's mount /
    /// teardown).
    ///
    /// Called once per frame *after* the keys are routed, like the preview's
    /// own `sync`, so a held `↓` mounts where it stopped rather than at every
    /// row it passed.
    pub(super) fn sync_playback(&mut self, now: Instant) {
        // A folded preview is off a playable file as far as the transport is
        // concerned: the sound stops now and the source goes with the grace,
        // exactly as it does when the cursor leaves a clip. Nothing is probed
        // for it either.
        let hovered = self
            .hovered_kind()
            .filter(|(_, kind)| is_temporal(kind) && self.preview_open())
            .map(|(path, _)| path);

        match hovered {
            Some(path) => {
                if self.player.as_ref().and_then(Player::path) == Some(path.as_path()) {
                    // Already mounted — including after a flick away and back
                    // inside the grace, which is the whole point of it. The
                    // transport is left exactly as the last key left it.
                    if let Some(player) = self.player.as_mut() {
                        player.stay();
                    }
                } else if let Some((_, probed)) = self.probes.iter().find(|(p, _)| *p == path) {
                    match probed.clone() {
                        // A file dv-media can open, and something in it to play.
                        Some(info) if info.playable() => self.mount(&path, &info, now),
                        // A `.mp4` that is really a text file, or a download
                        // that stopped half way: no transport, and the preview
                        // pane keeps whatever it was already showing.
                        _ => {
                            if let Some(player) = &mut self.player {
                                player.leave(now);
                            }
                        }
                    }
                } else {
                    if self.probing.as_deref() != Some(path.as_path()) {
                        self.prober.probe(&path);
                        self.probing = Some(path.clone());
                    }
                    if let Some(player) = &mut self.player {
                        player.leave(now);
                    }
                }
            }
            // Off a playable file entirely: the sound stops now, and the source
            // itself goes when the grace runs out.
            None => {
                if let Some(player) = &mut self.player {
                    player.leave(now);
                }
            }
        }

        // The teardown, on its own scheduled wake-up (see `next_deadline`).
        let expired = self
            .player
            .as_ref()
            .is_some_and(|player| player.grace_expired(now));
        if expired {
            self.close_player();
        }
    }

    /// Build the controller if this is the first playable file, and point it at
    /// `path` — paused, on its first frame.
    pub(super) fn mount(&mut self, path: &Path, info: &TemporalInfo, now: Instant) {
        if self.player.is_none() {
            let Some(gfx) = &self.gfx else {
                // No device yet: the cursor is on a clip before the window has
                // been mapped. The next frame's sync mounts it.
                return;
            };
            let (device, queue) = (gfx.device.clone(), gfx.queue.clone());
            self.player = Some(Player::new(&device, &queue, now));
        }
        if let Some(player) = &mut self.player {
            player.open(path, info, now);
        }
    }

    /// Drop the source and the frame texture it registered. Kept in one place
    /// because forgetting the `free_texture` half leaks a video-sized texture
    /// per clip.
    pub(super) fn close_player(&mut self) {
        let Some(gfx) = &mut self.gfx else { return };
        if let Some(player) = &mut self.player {
            player.close(&mut gfx.renderer);
        }
    }

    /// The transport, when there is one pointed at the file under the cursor.
    ///
    /// Every transport command goes through this rather than through
    /// `self.player` directly: a `k` that reached a controller still holding
    /// the *previous* file would play a file nobody is looking at.
    pub(super) fn transport(&mut self) -> Option<&mut Player> {
        // …and none at all behind a folded preview: its strip is not drawn,
        // and a key that reached a player there would play a file nobody can
        // see or stop.
        if !self.preview_open() {
            return None;
        }
        let hovered = self.tab().cwd.dir.cursor_entry().map(|e| e.path.clone())?;
        let player = self.player.as_mut()?;
        (player.path() == Some(hovered.as_path())).then_some(player)
    }
}
