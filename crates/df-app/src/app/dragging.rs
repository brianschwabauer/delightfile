//! Drag and drop (PLAN §7.1): dragging files out, carrying a tab off into a
//! window of its own, and where a drop lands.
//!
//! A child of `app` for the reason the other surfaces' glue is: it needs the
//! private fields.

use std::path::{Path, PathBuf};
use std::time::Instant;

use df_core::ops::paste::Clipboard;
use df_core::ops::LinkKind;
use df_core::state::View;

use super::{
    file_name, App, Drag, DragFrame, Face, Landing, Pointer, SpringHome, TabDrag, TabLanding,
};
use crate::dialog::{Confirm, ConfirmKind};
use crate::tab::Tab;
use crate::ui::{self, Column, Control};
use crate::{chrome, dnd, grid};

impl App {
    /// The yank chip has been dragged: pick up everything the clipboard
    /// carries.
    ///
    /// Deliberately a separate entry point from [`App::begin_drag`] and not a
    /// parameter on it: that one is about a *row*, and half of it (the pane
    /// geometry, the index, the "is the grabbed row in the selection" rule) has
    /// no meaning here. What they share is the `Drag` they build, which is the
    /// part that matters.
    ///
    /// Not with a server's files in it. `y` in a remote tab carries `sftp://…`
    /// display paths, and a drag hands its paths to whatever application it is
    /// dropped on as a `text/uri-list` — [`App::begin_drag`] refuses a remote
    /// row for exactly that reason, and a clipboard of them is the same
    /// fiction. `p` in a local folder is how those come down.
    pub(super) fn drag_clipboard(&mut self, chip: egui::Rect, at: egui::Pos2, now: Instant) {
        let paths = self.clipboard.paths.clone();
        if paths.is_empty() || paths.iter().any(|path| crate::remote::is_remote(path)) {
            return;
        }
        let label = paths
            .first()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "copied".to_string());
        self.drag = Some(Drag {
            paths,
            label,
            // The generic file glyph: a clipboard carries whatever it carries,
            // and a card wearing the first file's icon would claim they are
            // all that kind.
            face: Face::Clipboard,
            // The chip's middle, like every other `home` in this file: what
            // the ghost lands *on* is the thing it was picked up from, and
            // [`dnd::ghost_home`] is what turns that into the pointer
            // position that puts the card there.
            home: chip.center(),
            at,
            spring: dnd::SpringOpen::default(),
            last: now,
            handed_off: false,
        });
    }

    /// A press on a row has travelled far enough to be a drag. Pick the files
    /// up.
    ///
    /// **The selection is not changed.** Dragging a row that is not in the
    /// selection drags that row alone and leaves the selection where it was —
    /// which is what every file manager does, and the alternative (a drag that
    /// silently re-selects) would make "drag this one file out of a marked set"
    /// impossible to express.
    pub(super) fn begin_drag(
        &mut self,
        from: egui::Pos2,
        at: egui::Pos2,
        content: egui::Rect,
        scroll_rows: f32,
        metrics: Option<&grid::Metrics>,
        now: Instant,
    ) {
        if self.tab().archive.is_some() || self.tab().remote.is_some() {
            // The rows inside an archive name paths that do not exist, and a
            // remote row names a URL no other application can open; a drag out
            // of either would offer a `text/uri-list` of fictions (PLAN §7.1,
            // §7.3, §7.6). Extract, or `y` then `p` in a local folder, first.
            // The trash is exempt: its rows are real files.
            return;
        }
        let dir = &self.tab().cwd.dir;
        let Some(index) = grid::pane_at(content, metrics, scroll_rows, dir.len(), from, self.scale)
        else {
            return;
        };
        let Some(entry) = dir.row(index) else { return };
        let grabbed = entry.path.clone();
        let label = entry.name.clone();
        let face = Face::Row(Box::new(entry.clone()));
        let selected = dir.selected_paths();
        let paths = if selected.contains(&grabbed) {
            selected
        } else {
            vec![grabbed]
        };
        self.drag = Some(Drag {
            paths,
            label,
            face,
            home: grid::pane_rect(content, metrics, scroll_rows, index, self.scale).center(),
            at,
            spring: dnd::SpringOpen::default(),
            last: now,
            handed_off: false,
        });
        // A drag that starts is a drag the cancel of an older one has nothing
        // to say about.
        self.spring_back = None;
    }

    // ── Windows (PLAN §2) ───────────────────────────────────────────────────

    /// Open a window on `dir` — `Ctrl+N`, and the far end of a tab dragged out
    /// of the strip.
    ///
    // VERIFY-LIVE: `Ctrl+N` in a directory, then a file dragged from the new
    // window onto a folder row in the old one. The second window should open on
    // the same directory with its own tab strip; the drag between them should
    // ring the *receiving* window's edge (the drop-in path, not the local-drag
    // path — that is what the Wayland drop reader's `is_ours` checks the pid
    // for) and paste with the usual conflict dialog and undo toast.
    ///
    /// A whole new process, for the reasons set out in [`crate::window`]. The
    /// failure is a toast rather than a log line because there is nothing else
    /// on screen to notice: a window that did not appear looks exactly like a
    /// key that was not pressed.
    pub(super) fn open_window(&mut self, dir: &Path, now: Instant) -> bool {
        match self.windows.open(dir) {
            Ok(()) => {
                self.toasts
                    .notice(format!("New window: {}", file_name(dir)), now);
                true
            }
            Err(e) => {
                log::warn!("could not open a window on {}: {e}", dir.display());
                self.toasts
                    .error(format!("Could not open a new window: {e}"), now);
                false
            }
        }
    }

    /// The local directory a given tab would open a window on.
    ///
    /// [`App::local_origin`]'s rule, applied to a tab that is not necessarily
    /// the active one: a window is a second process, and an archive's inner
    /// path, a trash entry or a remote URL are not things a second process can
    /// be started in.
    pub(super) fn tab_origin(&self, index: usize) -> Option<PathBuf> {
        let tab = self.tabs.iter().nth(index)?;
        if let Some(session) = &tab.remote {
            return Some(session.origin.clone());
        }
        if let Some(view) = &tab.trash {
            return Some(view.origin.clone());
        }
        if let Some(browse) = &tab.archive {
            return Some(browse.real());
        }
        Some(tab.cwd.path().to_path_buf())
    }

    /// A press on a tab chip has travelled far enough to be a gesture: pick the
    /// chip up.
    ///
    /// The ghost appears at [`crate::mouse::DRAG_THRESHOLD`] like every other
    /// drag in the program, and only *arms* at
    /// [`crate::window::DETACH_THRESHOLD`] — so the hand sees it has hold of
    /// something long before the gesture can do anything, which is what makes
    /// the big threshold feel like a decision rather than a dead zone.
    pub(super) fn begin_tab_drag(
        &mut self,
        index: usize,
        from: egui::Pos2,
        at: egui::Pos2,
        strip: egui::Rect,
        now: Instant,
    ) {
        let Some(label) = self.tabs.iter().nth(index).map(Tab::title) else {
            return;
        };
        let chip = chrome::tab_rects(strip, &self.tab_widths())
            .get(index)
            .copied()
            .unwrap_or(egui::Rect::from_center_size(from, egui::Vec2::ZERO));
        self.tab_drag = Some(TabDrag {
            tab: index,
            from,
            at,
            home: chip.center(),
            strip,
            grab_dx: from.x - chip.left(),
            // It has not gone anywhere yet, so the slot it would drop into is
            // its own and nothing has slid. A finished tween is the honest
            // way to say "no slide is running".
            slot: index,
            slide_from: vec![0.0; self.tabs.len()],
            slide: crate::motion::Tween::new(
                0.0,
                1.0,
                chrome::TAB_SLIDE,
                crate::motion::Easing::OutQuint,
                now,
            ),
            label,
            face: Face::Folder,
        });
        // A gesture that starts is one the cancel of an older one has nothing
        // to say about — the ghost's flight home, and a chip still settling
        // into the slot a previous drag left it in.
        self.spring_back = None;
        self.tab_land = None;
    }

    /// How far each tab has slid from its own slot this frame, by tab index.
    ///
    /// A FLIP between two slot layouts: `slide_from` is where they were when
    /// the target changed, [`chrome::tab_shifted`] is where they are going,
    /// and the tween is the journey. Computed rather than stored, so a window
    /// resized mid-drag re-measures instead of animating towards a strip that
    /// is no longer there.
    pub(super) fn tab_offsets(&self, drag: &TabDrag, strip: egui::Rect, now: Instant) -> Vec<f32> {
        let count = self.tabs.len();
        let widths = self.tab_widths();
        let homes = chrome::tab_rects(strip, &widths);
        let targets = chrome::tab_shifted(strip, &widths, drag.tab, drag.slot);
        let t = drag.slide.value(now);
        (0..count)
            .map(|index| {
                let to = match (homes.get(index), targets.get(index)) {
                    (Some(home), Some(target)) => target.left() - home.left(),
                    _ => 0.0,
                };
                let from = drag.slide_from.get(index).copied().unwrap_or(0.0);
                from + (to - from) * t
            })
            .collect()
    }

    /// The chip that is off the ground this frame, if any: one in the hand
    /// being reordered, or one settling into the slot it was dropped in.
    ///
    /// One function because the painter draws them the same way — the only
    /// difference between a chip being carried and a chip landing is which
    /// number `settle` is at.
    /// The chip widths the strip was last measured at, or a uniform guess
    /// when the strip has changed under them (a tab opened or closed between
    /// the measuring frame and this event): a drag laid out from a list one
    /// entry short would put every chip after the gap in the wrong slot.
    pub(super) fn tab_widths(&self) -> Vec<f32> {
        if self.tab_widths.len() == self.tabs.len() {
            self.tab_widths.clone()
        } else {
            vec![chrome::TAB_MAX_WIDTH; self.tabs.len()]
        }
    }

    pub(super) fn tab_carry(&self, strip: egui::Rect, now: Instant) -> Option<chrome::Carry> {
        let widths = self.tab_widths();
        if let Some(drag) = self
            .tab_drag
            .as_ref()
            .filter(|drag| chrome::reordering(strip, drag.at))
        {
            return Some(chrome::Carry {
                tab: drag.tab,
                rect: chrome::tab_carry(strip, &widths, drag.tab, drag.grab_dx, drag.at.x),
                offsets: self.tab_offsets(drag, strip, now),
                settle: 0.0,
            });
        }
        let land = self.tab_land.as_ref()?;
        let slot = chrome::tab_rects(strip, &widths).get(land.tab).copied()?;
        let t = land.tween.value(now);
        Some(chrome::Carry {
            tab: land.tab,
            rect: egui::Rect::from_min_size(
                land.from.min + (slot.min - land.from.min) * t,
                slot.size(),
            ),
            offsets: land.offsets.iter().map(|dx| dx * (1.0 - t)).collect(),
            settle: t,
        })
    }

    /// The pointer has moved with a tab chip in the hand.
    ///
    /// All this does is keep the target slot honest: the chip's own position
    /// is read straight off the pointer by [`App::tab_carry`], and the
    /// *decision* — reorder or detach — is re-asked every frame rather than
    /// held.
    pub(super) fn carry_tab(&mut self, at: egui::Pos2, strip: Option<egui::Rect>, now: Instant) {
        let Some(strip) = strip else {
            if let Some(drag) = &mut self.tab_drag {
                drag.at = at;
            }
            return;
        };
        // Measured against the *old* slot, before it is changed: this is the
        // "first" half of the FLIP, and reading it afterwards would be reading
        // where the tabs are going rather than where they are.
        let Some(offsets) = self
            .tab_drag
            .as_ref()
            .map(|drag| self.tab_offsets(drag, strip, now))
        else {
            return;
        };
        let widths = self.tab_widths();
        let carried = self
            .tab_drag
            .as_ref()
            .map(|drag| chrome::tab_carry(strip, &widths, drag.tab, drag.grab_dx, at.x));
        let Some(drag) = &mut self.tab_drag else {
            return;
        };
        drag.at = at;
        drag.strip = strip;
        // Out of the band the strip closes back up: the chip is leaving, and
        // holding a slot open for a tab that is on its way to another window
        // would be the strip promising something the release will not do.
        let slot = match (chrome::reordering(strip, at), carried) {
            (true, Some(rect)) => chrome::tab_slot(strip, &widths, rect.center().x),
            _ => drag.tab,
        };
        if slot != drag.slot {
            drag.slot = slot;
            drag.slide_from = offsets;
            drag.slide = crate::motion::Tween::new(
                0.0,
                1.0,
                chrome::TAB_SLIDE,
                crate::motion::Easing::OutQuint,
                now,
            );
        }
    }

    /// Let a carried chip down into a slot, committing the new order if it is
    /// a new one.
    ///
    /// The remap is the part that is easy to leave out: every hover and ripple
    /// in the strip is keyed by [`Control::Tab`]'s *index*, so a reorder that
    /// moved only the tabs would leave the pointer's own highlight sitting on
    /// whichever tab inherited the number — a chip lighting up that nothing
    /// touched, and the one under the cursor going dark.
    pub(super) fn land_tab(&mut self, drag: &TabDrag, commit: bool, now: Instant) {
        let count = self.tabs.len();
        let widths = self.tab_widths();
        let homes = chrome::tab_rects(drag.strip, &widths);
        // Where the strip actually is on the frame the button came up, which
        // is not necessarily where it was heading: a quick drag lands with a
        // slide still running.
        let was = self.tab_offsets(drag, drag.strip, now);
        let rect = chrome::tab_carry(drag.strip, &widths, drag.tab, drag.grab_dx, drag.at.x);
        // Old index → new index. The identity when nothing is committed, which
        // is what makes the cancel and the drop one piece of code.
        let mut moved: Vec<usize> = (0..count).collect();
        let mut landing = drag.tab;
        if commit && self.tabs.reorder(drag.tab, drag.slot) {
            landing = drag.slot;
            for (slot, tab) in chrome::tab_order(count, drag.tab, drag.slot)
                .into_iter()
                .enumerate()
            {
                moved[tab] = slot;
            }
            // Every hover and ripple in the strip is keyed by
            // [`Control::Tab`]'s *index*, so a reorder that moved only the
            // tabs would leave the pointer's own highlight on whichever tab
            // inherited the number — a chip lighting up that nothing touched,
            // and the one under the cursor going dark.
            let remap = |control: Control| match control {
                Control::Tab(index) if index < count => Control::Tab(moved[index]),
                Control::TabClose(index) if index < count => Control::TabClose(moved[index]),
                other => other,
            };
            self.hovers.remap(&remap);
            self.ripples.remap(&remap);
        }
        // The reorder moved the tabs to exactly where the slide was carrying
        // them, so what is left to animate out is only the distance the slide
        // had not covered yet.
        let mut offsets = vec![0.0; count];
        for (old, new) in moved.into_iter().enumerate() {
            let (Some(from), Some(to)) = (homes.get(old), homes.get(new)) else {
                continue;
            };
            offsets[new] = from.left() + was.get(old).copied().unwrap_or(0.0) - to.left();
        }
        self.tab_land = Some(TabLanding {
            tab: landing,
            from: rect,
            offsets,
            tween: crate::motion::Tween::new(
                0.0,
                1.0,
                chrome::TAB_SLIDE,
                crate::motion::Easing::OutQuint,
                now,
            ),
        });
    }

    // VERIFY-LIVE: with three tabs open, press a chip and pull it *sideways*.
    // The chip should come off the ground and follow the pointer along the
    // strip while the other two slide aside to open a slot for it; letting go
    // drops it into that slot, and the tab on screen is still the tab that was
    // on screen. `Esc` mid-slide puts it back where it started.
    //
    // Then pull one *downwards* instead. Past a dozen points it should stop
    // reordering and become a ghost card, pick up the "New window" chip as it
    // clears [`crate::window::DETACH_THRESHOLD`], and on release open a window
    // on that tab's directory and leave one fewer chip behind. Let go short of
    // the threshold, or press `Esc`, and the ghost should fly home and land
    // **centred on the chip it came from** — the landing this file used to get
    // most of a card's width wrong (see [`dnd::ghost_home`]).
    /// Letting go of a tab chip (PLAN §2).
    ///
    /// Detaching the **last** tab is a notice rather than an action: with one
    /// process per window there is no window identity to move — closing the tab
    /// would quit this window and opening the new one would put the same
    /// directory back on screen, which is a lot of flicker to achieve nothing.
    /// `Ctrl+N` is what that gesture meant, and the notice says so.
    pub(super) fn release_tab_drag(&mut self, at: egui::Pos2, strip: egui::Rect, now: Instant) {
        let Some(drag) = self.tab_drag.take() else {
            return;
        };
        // Let go inside the band and the gesture was a reorder all along: the
        // chip drops into the slot the strip has been holding open for it,
        // which may well be the one it came from.
        if chrome::reordering(strip, at) {
            self.land_tab(&drag, true, now);
            return;
        }
        if crate::window::release(drag.from, at, strip) == crate::window::Release::SpringBack {
            self.spring_tab_home(drag, at, now);
            return;
        }
        if self.tabs.len() <= 1 {
            self.toasts.notice(
                format!(
                    "This is the only tab — {} opens another window",
                    crate::keys::written("ctrl+N")
                ),
                now,
            );
            self.spring_tab_home(drag, at, now);
            return;
        }
        let Some(dir) = self.tab_origin(drag.tab) else {
            self.spring_tab_home(drag, at, now);
            return;
        };
        // The tab only closes if the window really opened: a detach that lost
        // the tab *and* failed to show it anywhere would be the one outcome
        // this gesture may never have.
        if self.open_window(&dir, now) && self.tabs.close(drag.tab) {
            self.tab_changed(now);
        }
    }

    /// The tab ghost flies back to its chip: `Esc`, or a release that did not
    /// arm. The same spring the file ghost uses (`delightful-ui` §6).
    pub(super) fn spring_tab_home(&mut self, drag: TabDrag, at: egui::Pos2, now: Instant) {
        self.spring_back = Some(SpringHome {
            // [`dnd::ghost_home`], not `drag.home` itself: the tween moves the
            // *pointer*, and the card hangs off to the right of it.
            spring: dnd::SpringBack::new(
                at,
                dnd::ghost_home(drag.home, self.scale.row_height),
                1,
                now,
            ),
            label: drag.label,
            face: drag.face,
        });
    }

    /// One frame of a live drag: where it is, what it is over, and whether it
    /// has ended. Returns what the painter needs.
    pub(super) fn tick_drag(
        &mut self,
        zones: &dnd::Zones,
        pointer: &Pointer,
        window: egui::Rect,
        pages: (usize, usize),
        now: Instant,
    ) -> Option<DragFrame> {
        let drag = self.drag.as_ref()?;
        if drag.handed_off {
            // The compositor has the pointer. Nothing local moves the drag now;
            // it ends when [`crate::platform::desktop`] says it did.
            return None;
        }
        let verb = dnd::verb_for(pointer.toggle, pointer.alt);
        let at = pointer.at.unwrap_or(drag.at);
        let dt = now
            .saturating_duration_since(drag.last)
            .as_secs_f32()
            .min(0.25);
        if let Some(drag) = self.drag.as_mut() {
            drag.at = at;
            drag.last = now;
        }

        // Out of the window: hand it to the compositor and stop drawing it.
        // The implicit pointer grab means motion keeps arriving even outside
        // our own surface, so "left the window" is a question this side can
        // still answer — and the moment it becomes true is the moment the
        // pointer stops being ours (see [`crate::platform::desktop`]). Where
        // the platform takes a drag only inside the mouse event, the
        // `CursorMoved` arm of `window_event` hands it off instead.
        if !window.contains(at)
            && pointer.down
            && !crate::platform::desktop::HANDS_OFF_ON_CURSOR_MOVED
        {
            self.hand_off_drag(now);
            return None;
        }

        // Where a drop would land. Resolved from this frame's geometry, never
        // from the highlight, because a highlight is an animation and a drop is
        // a commitment.
        let target = {
            let tab = self.tab();
            dnd::target_at(zones, at, |column, index| match column {
                Column::List => tab.cwd.dir.row(index).is_some_and(|e| e.is_dir()),
                Column::Parent => tab
                    .parent
                    .as_ref()
                    .and_then(|p| p.dir.row(index))
                    .is_some_and(|e| e.is_dir()),
            })
        };
        let dest = target.and_then(|target| self.dest_of(target));
        let paths = self
            .drag
            .as_ref()
            .map(|d| d.paths.clone())
            .unwrap_or_default();
        let valid = dest
            .as_deref()
            .is_some_and(|dest| dnd::valid_dest(dest, &paths, verb));
        let lit = target.filter(|_| valid);

        // The hold-to-open timer, and the two panes' edge bands.
        //
        // A folder springs only where the files could be dropped: a hold over
        // one being dragged into itself is going nowhere. Another tab springs
        // whatever folder it shows, because going there is not dropping there:
        // it may be the way to a folder inside it, or a tab of the folder the
        // files came from.
        let active = self.tabs.active_index();
        let held = target.filter(|target| match target {
            dnd::Target::Row(..) => valid,
            // …the trash apart: a drop there is the end of the trip.
            dnd::Target::Place(_) => {
                valid && dest.as_deref() != Some(Path::new(crate::trashview::URL))
            }
            dnd::Target::Tab(index) => *index != active,
            _ => false,
        });
        let sprung = self.drag.as_mut().and_then(|drag| {
            drag.spring.aim(held, now);
            drag.spring.fired(now)
        });
        if let Some(dnd::Target::Tab(index)) = sprung {
            if self.tabs.switch_to(index) {
                self.tab_changed(now);
            }
        } else if let Some(dest) = sprung.and_then(|target| self.dest_of(target)) {
            // macOS's spring-loaded folder: the pane you are dragging over
            // *goes there*, so a drag can reach anywhere without being let go.
            self.navigate(dest, now);
        }
        self.autoscroll(zones, at, dt, pages, now);

        // The release is the drop.
        if pointer.released {
            let drag = self.drag.take();
            // The autoscroll scrolled through `Listing::wheel`, which detaches
            // — right for the duration of the gesture, wrong the moment it
            // ends. A drag is over when the hand lets go, and the view belongs
            // to the cursor again from then on.
            self.reattach_panes();
            self.targets.tick(None, None, now);
            match (drag, dest.filter(|_| valid)) {
                (Some(drag), Some(dest)) => {
                    let into = target
                        .and_then(|target| Some((target, zones.rect_of(target)?)))
                        .map_or(at, |(target, rect)| self.landing_at(target, rect, at));
                    self.land(drag, into, &dest, now);
                    self.drop_here(&paths, &dest, verb, now);
                }
                (Some(drag), None) => self.spring_home(drag, now),
                (None, _) => {}
            }
            return None;
        }
        let label = match dest.as_deref().filter(|_| valid) {
            Some(dest) if dest == Path::new(crate::trashview::URL) => "Move to trash",
            _ => verb.label(),
        };
        Some(DragFrame {
            at,
            label,
            target: lit,
        })
    }

    /// Where a target's files would go.
    pub(super) fn dest_of(&self, target: dnd::Target) -> Option<PathBuf> {
        match target {
            dnd::Target::Row(Column::List, index) => self
                .tab()
                .cwd
                .dir
                .row(index)
                .map(|entry| entry.path.clone()),
            dnd::Target::Row(Column::Parent, index) => self
                .tab()
                .parent
                .as_ref()
                .and_then(|parent| parent.dir.row(index))
                .map(|entry| entry.path.clone()),
            // A search's hits are not a folder to drop into — `p` is refused
            // there for the same reason (`crate::hits::refusal`) — and neither
            // is the chip that stands for them, nor a tab showing them. A
            // directory *row* among the hits is a folder, and takes a drop.
            dnd::Target::Pane(Column::List) => self.tab().hits.is_none().then(|| self.cwd()),
            dnd::Target::Pane(Column::Parent) => self
                .tab()
                .parent
                .as_ref()
                .map(|parent| parent.path().to_path_buf()),
            dnd::Target::Place(index) => self.sidebar_drop(index),
            dnd::Target::Crumb(index) => self
                .path_bar
                .1
                .get(index)
                .filter(|crumb| !crate::hits::is_chip(crumb))
                .map(|crumb| crumb.path.clone()),
            dnd::Target::Tab(index) => self
                .tabs
                .iter()
                .nth(index)
                .filter(|tab| tab.hits.is_none())
                .map(|tab| tab.cwd.path().to_path_buf()),
        }
    }

    /// Give both panes' views back to their cursors.
    ///
    /// The end of a drag. [`App::autoscroll`] moves a view with the same call
    /// the wheel uses and leaves it detached for the same reason, but a drag
    /// has a *finish* the wheel does not — and a listing still parked where the
    /// pointer happened to let go, with the cursor off screen, is not a state
    /// anybody asked for.
    pub(super) fn reattach_panes(&mut self) {
        let tab = self.tabs.active_mut();
        tab.cwd.attach();
        if let Some(parent) = &mut tab.parent {
            parent.attach();
        }
    }

    /// Scroll a listing the drag is hanging over the edge of.
    ///
    /// Through [`crate::tab::Listing::wheel`], which is the one place in the
    /// program that moves a view on its own: it carries the sub-row remainder
    /// and detaches the view from the cursor, so the scrolloff rule does not
    /// undo the travel on the next frame. A drag is a mouse gesture like the
    /// wheel, so it leaves the cursor alone for the same reason — the row you
    /// were on is still the row you were on when the drop lands.
    pub(super) fn autoscroll(
        &mut self,
        zones: &dnd::Zones,
        at: egui::Pos2,
        dt: f32,
        pages: (usize, usize),
        now: Instant,
    ) {
        // The same rule the wheel follows, and for the same reason: a drag held
        // at the edge of a listing that has nowhere left to go must not quietly
        // cancel an aim (see [`App::wheel`]). A drag *that scrolls* is a scroll.
        let list = dnd::autoscroll(zones.list_content, at) * dt;
        if list != 0.0 {
            let columns = self.columns;
            let cwd = &mut self.tabs.active_mut().cwd;
            if cwd.wheel(list, pages.0, columns, now) {
                cwd.dir.cancel_aim();
            }
        }
        let parent = dnd::autoscroll(zones.parent_content, at) * dt;
        if parent != 0.0 {
            if let Some(pane) = &mut self.tabs.active_mut().parent {
                if pane.wheel(parent, pages.1, 1, now) {
                    pane.dir.cancel_aim();
                }
            }
        }
    }

    /// Carry out a drop, through the pipeline `y`/`x`/`p` and `-` already use.
    ///
    /// Nothing here is new machinery: a move is a cut pasted somewhere else, a
    /// copy is a yank pasted somewhere else, and a link is `-` aimed at another
    /// directory. Conflicts open the same dialog, the journal gets the same
    /// records, and `u` takes any of it back.
    pub(super) fn drop_here(
        &mut self,
        paths: &[PathBuf],
        dest: &Path,
        verb: dnd::Verb,
        now: Instant,
    ) {
        // The trash takes files by its own road, whatever is held: there is no
        // copying or linking something into it.
        if dest == Path::new(crate::trashview::URL) {
            self.run_confirm(Confirm::new(ConfirmKind::Trash, paths.to_vec()), now);
            return;
        }
        // PLAN §7.1's target seam already hands this function a `Vec<PathBuf>`
        // and a destination, and PLAN §7.6's `p` already reads its meaning off
        // the two ends — so **dropping local files onto a remote pane uploads
        // them** with no drop-specific code at all (`paste_into` routes it).
        //
        // The one thing that does need saying: a *move* onto a remote service
        // would have to delete the local originals after an upload, and an
        // upload that half-succeeded would then delete files that never
        // arrived. So a drop onto a remote destination is always a copy, and
        // the notice says so rather than leaving the user to notice their
        // originals are still here.
        let verb = match (verb, crate::remote::at_of(dest)) {
            (dnd::Verb::Move, Some(_)) => {
                self.toasts.notice(
                    "Uploaded as a copy — a move into a remote folder is not supported",
                    now,
                );
                dnd::Verb::Copy
            }
            (dnd::Verb::Link, Some(_)) => {
                self.toasts.notice("Cannot link into a remote folder", now);
                return;
            }
            (verb, _) => verb,
        };
        match verb {
            dnd::Verb::Move => {
                let clip = Clipboard::cut(paths.to_vec());
                self.paste_into(&clip, dest.to_path_buf(), false, now);
            }
            dnd::Verb::Copy => {
                let clip = Clipboard::yank(paths.to_vec());
                self.paste_into(&clip, dest.to_path_buf(), false, now);
            }
            // The same default `-` has: a symlink, because a hard link across
            // filesystems is not a thing and a drag crosses them freely.
            dnd::Verb::Link => self.link_into(
                paths.to_vec(),
                dest.to_path_buf(),
                Some(LinkKind::Absolute),
                now,
            ),
        }
    }

    /// The middle of the picture a drop goes into: a row's icon, a tile's, a
    /// chip. A pane's own background is where the hand already is.
    pub(super) fn landing_at(
        &self,
        target: dnd::Target,
        rect: egui::Rect,
        at: egui::Pos2,
    ) -> egui::Pos2 {
        match target {
            dnd::Target::Pane(_) => at,
            dnd::Target::Row(Column::List, _) if self.view_of() == View::Grid => {
                egui::pos2(rect.center().x, rect.center().y - grid::TILE_LABEL / 2.0)
            }
            dnd::Target::Row(..) | dnd::Target::Place(_) => egui::pos2(
                // Near enough for a place too, whose icons are one size.
                rect.left() + ui::ROW_PAD_X + self.scale.icon / 2.0,
                rect.center().y,
            ),
            dnd::Target::Crumb(_) | dnd::Target::Tab(_) => rect.center(),
        }
    }

    /// A drop that is going somewhere: the ghost goes in, and the folder gives.
    /// With less motion asked for the ghost is gone at once, as it was before
    /// there was any of this, and the ring fading says where.
    pub(super) fn land(&mut self, drag: Drag, into: egui::Pos2, dest: &Path, now: Instant) {
        if crate::motion::reduced() {
            return;
        }
        self.landing = Some(Landing {
            flight: dnd::Landing::new(drag.at, into, drag.paths.len(), now),
            label: drag.label,
            face: drag.face,
        });
        self.bounce_at(dest, now + dnd::LANDING);
    }

    /// The folder's own half of it, which a drop from another application has
    /// too: that ghost is the compositor's.
    pub(super) fn bounce_at(&mut self, dest: &Path, from: Instant) {
        if !crate::motion::reduced() {
            self.bounce = Some((dest.to_path_buf(), dnd::Bounce::new(from)));
        }
    }

    /// `Esc`, or a release over nothing: the ghost flies home and nothing
    /// happens.
    pub(super) fn spring_home(&mut self, drag: Drag, now: Instant) {
        self.spring_back = Some(SpringHome {
            // `drag.home` is the middle of the row the drag came off (or, for
            // the clipboard, of the yank chip it was taken hold of); the tween
            // moves the *pointer*, which sits near the card's left edge. See
            // [`dnd::ghost_home`] — without it the card lands most of its own
            // width to the right of where it was picked up.
            spring: dnd::SpringBack::new(
                drag.at,
                dnd::ghost_home(drag.home, self.scale.row_height),
                drag.paths.len(),
                now,
            ),
            label: drag.label,
            face: drag.face,
        });
    }

    /// The pointer has left the window: give the drag to the compositor.
    ///
    // VERIFY-LIVE: the handoff itself. The ghost should vanish at the window's
    // edge and the compositor's drag icon should appear in its place, in one
    // motion with no gap — and dragging back *in* should light the targets
    // again through the data device rather than through egui.
    pub(super) fn hand_off_drag(&mut self, now: Instant) {
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        drag.handed_off = true;
        let paths = drag.paths.clone();
        let count = paths.len();
        let scale = self
            .gfx
            .as_ref()
            .map(|gfx| gfx.egui_ctx.pixels_per_point().round() as i32)
            .unwrap_or(1);
        let rgba = |color: egui::Color32| {
            crate::platform::icon::Rgba(color.r(), color.g(), color.b(), color.a())
        };
        // Two ways this can fail, and both mean the same thing to the gesture:
        // no protocol at all, or a thread that has since exited so the command
        // goes nowhere. It is not an error and it is not silence either — the
        // ghost springs home, which is what "that did not happen" looks like
        // everywhere else in this gesture. Without this the second case left
        // `self.drag` set with `handed_off` true, so the files stayed in a hand
        // the compositor was never given and no `DragEnded` was ever coming.
        // Drawn once, on the side the window is on as the drag leaves it: the
        // bitmap is the compositor's from then on, and a window turning light
        // or dark mid-drag cannot reach it.
        let handed = self.data_device.as_ref().is_some_and(|device| {
            device.drag(
                dnd::offer(&paths),
                count,
                rgba(self.palette.surface1),
                rgba(self.palette.text),
                scale,
            )
        });
        if !handed {
            if let Some(drag) = self.drag.take() {
                self.spring_home(drag, now);
            }
        }
    }
}
