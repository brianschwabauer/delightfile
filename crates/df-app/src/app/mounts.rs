//! The Places card (`M`, PLAN §7.4): drives, phones and connections,
//! mounting and unmounting them, and what udisks and gio report.
//!
//! A child of `app` for the reason the other surfaces' glue is: it needs the
//! private fields.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use df_core::keymap::Command;
use df_core::tasks::{FnJob, Lane, TaskCtx, TaskId};

use super::{nearest_existing, App, PendingConnect};
use crate::input::PromptKind;
use crate::open;

impl App {
    /// The udisks2 worker, started the first time the card is opened.
    pub(super) fn udisks(&mut self) -> &mut crate::mounts::Mounts {
        let waker = self.waker.named("udisks");
        let gio = self.gio.clone();
        self.udisks.get_or_insert_with(|| {
            crate::mounts::Mounts::start(Arc::new(move || waker.wake()), gio)
        })
    }

    /// Ask the worker to act on a row: the row says what is being done to it
    /// until the answer comes back ([`crate::mounts::Card::start`]).
    pub(super) fn act(&mut self, request: crate::mounts::Request) {
        if let (Some(card), Some(row)) = (&mut self.mounts, request.row()) {
            card.start(row.to_string(), request.doing());
        }
        self.udisks().ask(request);
    }

    /// `M`: open the card and ask for the listing.
    ///
    /// A card is built anew each time, so a call the last one started and
    /// that is still out — a mount on the worker, a phone's mount on the
    /// pool — is put on the new one's row ([`App::in_flight`]): the row says
    /// so, and the card takes no second call while it is out, as the card
    /// that started it would not have.
    pub(super) fn open_mounts(&mut self) {
        let mut card = self.mount_card();
        card.set_clouds(self.cloud_rows());
        if let Some((row, doing)) = self.in_flight() {
            card.start(row, doing);
        }
        self.mounts = Some(card);
        self.udisks().ask(crate::mounts::Request::List);
        self.sync_context();
    }

    /// The call about a row that is still out, whichever card started it: the
    /// worker's oldest ([`crate::mounts::Mounts::in_flight`]), or a phone's
    /// mount on the pool.
    pub(super) fn in_flight(&self) -> Option<(String, &'static str)> {
        self.udisks
            .as_ref()
            .and_then(crate::mounts::Mounts::in_flight)
            .map(|(row, doing)| (row.to_string(), doing))
            .or_else(|| {
                self.connects
                    .iter()
                    .find(|pending| pending.phone.is_some())
                    .map(|pending| (pending.url.clone(), "mounting…"))
            })
    }

    /// The Network section's cloud rows: every rclone service the vfs knows,
    /// in its order.
    ///
    /// This is what starts the vfs when the card is the first thing to want
    /// it — a read of `vfs.toml` and `rclone.conf`, and no connection: a
    /// daemon is started by going to a remote, not by seeing it listed.
    pub(super) fn cloud_rows(&mut self) -> Vec<crate::mounts::Cloud> {
        self.vfs()
            .services()
            .iter()
            .filter(|service| service.kind == df_core::vfs::ServiceKind::Rclone)
            .map(|service| crate::mounts::Cloud {
                name: service.name.clone(),
                provider: service
                    .provider
                    .clone()
                    .unwrap_or_else(|| "rclone".to_string()),
            })
            .collect()
    }

    /// `Enter` on a row: mount it, or — if it is already mounted — go there.
    ///
    /// The two on one key, because they are the same intention. What a person
    /// wants from a disk in a file manager is to be *in* it; mounting is the
    /// step that has to happen first when it has not happened yet, and pressing
    /// `Enter` twice on a fresh USB stick doing both is the shortest true
    /// description of the job. A phone is the same.
    ///
    /// A share is always mounted — gvfs lists nothing else — so `Enter` on one
    /// is always "go there". The connect row's `Enter` is its prompt.
    pub(super) fn mount_action(&mut self, now: Instant) {
        use crate::mounts::Item;
        let Some(card) = &self.mounts else { return };
        match card.selected() {
            Some(Item::Disk(_)) => {}
            Some(Item::Phone(_)) => {
                self.phone_selected(true, now);
                return;
            }
            Some(Item::Place(_)) => {
                self.go_selected_place(now);
                return;
            }
            Some(Item::Share(_)) => {
                let Some(share) = card.selected_share() else {
                    return;
                };
                // Not into a share that is on its way out.
                if card.is_busy(&share.url) {
                    return;
                }
                let path = share.path.clone();
                self.close_overlay(now);
                self.jump_to(path, now);
                return;
            }
            // A cloud remote has nothing to mount: `Enter` is going there.
            Some(Item::Cloud(_)) => {
                let Some(target) = card.selected_cloud().map(crate::mounts::Cloud::target) else {
                    return;
                };
                self.close_overlay(now);
                self.navigate(target, now);
                return;
            }
            Some(Item::Connect) => {
                self.open_connect();
                return;
            }
            None => return,
        }
        if card.busy.is_some() {
            // One call at a time: two mounts of the same device is one of them
            // failing with `AlreadyMounted`.
            return;
        }
        let Some(device) = card.selected_device().cloned() else {
            return;
        };
        match &device.mount {
            Some(path) => {
                let path = path.clone();
                self.close_overlay(now);
                self.jump_to(path, now);
            }
            None => self.mount_device(device),
        }
    }

    /// Ask udisks2 to mount `device`, and draw its row busy until it answers.
    pub(super) fn mount_device(&mut self, device: crate::mounts::Device) {
        self.act(crate::mounts::Request::Mount(device.object));
    }

    /// `Enter` (`go`) or `m` on a phone or a camera: into it when it is
    /// mounted and `Enter` asked, and mounted when it is not.
    pub(super) fn phone_selected(&mut self, go: bool, now: Instant) {
        let Some(card) = &self.mounts else { return };
        let Some(phone) = card.selected_phone().cloned() else {
            return;
        };
        if card.busy.is_some() {
            return;
        }
        match &phone.mount {
            Some(path) if go => {
                let path = path.clone();
                self.close_overlay(now);
                self.jump_to(path, now);
            }
            Some(_) => self
                .toasts
                .notice(format!("{} is already mounted", phone.name), now),
            None => self.mount_phone(phone),
        }
    }

    /// `gio mount <root>` for a phone on the pool, through the connect
    /// machinery ([`crate::platform::mounts::mount_gio`]), its row saying
    /// `mounting…` until the job lands. A phone asks nothing of the keyboard —
    /// the "allow access?" it may ask is on its own screen — so there is no
    /// terminal to hand it to.
    ///
    /// Never twice: a mount of this root already on the pool — started by a
    /// card since closed and opened again — is the one the row is waiting
    /// on, and a second `gio mount` would only race it.
    pub(super) fn mount_phone(&mut self, phone: crate::mounts::Phone) {
        if let Some(card) = &mut self.mounts {
            card.start(phone.root.clone(), "mounting…");
        }
        if self
            .connects
            .iter()
            .any(|pending| pending.phone.is_some() && pending.url == phone.root)
        {
            return;
        }
        let slot: Arc<std::sync::Mutex<Option<crate::mounts::Connected>>> =
            Arc::new(std::sync::Mutex::new(None));
        let sink = Arc::clone(&slot);
        let (root, gio) = (phone.root.clone(), self.gio.clone());
        let job = FnJob::new(
            format!("Mount {}", phone.name),
            Lane::Micro,
            move |_ctx: &TaskCtx| {
                let result = crate::platform::mounts::mount_gio(&root, &gio);
                match sink.lock() {
                    Ok(mut guard) => *guard = Some(result),
                    Err(poisoned) => *poisoned.into_inner() = Some(result),
                }
                Ok(())
            },
        );
        let id = self.engine.spawn(job);
        self.connects.push(PendingConnect {
            id,
            url: phone.root,
            label: phone.name,
            phone: Some(phone.protocol),
            slot,
        });
    }

    /// `m`: mount, and only mount.
    ///
    /// `Enter` mounts an unmounted disk too, and goes into a mounted one; `m`
    /// is the key that never also *goes* anywhere, for a disk wanted mounted
    /// with the cursor left where it is. On the connect row it is that row's
    /// own action, since connecting is how a share gets mounted.
    pub(super) fn mount_selected(&mut self, now: Instant) {
        use crate::mounts::Item;
        let Some(card) = &self.mounts else { return };
        let label = match card.selected() {
            Some(Item::Connect) => {
                self.open_connect();
                return;
            }
            // A place is a folder, and a cloud remote is reached rather than
            // mounted: there is nothing to mount in either.
            Some(Item::Place(_) | Item::Cloud(_)) => return,
            Some(Item::Phone(_)) => {
                self.phone_selected(false, now);
                return;
            }
            Some(Item::Share(_)) => card.selected_share().map(|share| share.label.clone()),
            Some(Item::Disk(_)) => {
                let Some(device) = card.selected_device().cloned() else {
                    return;
                };
                if !device.is_mounted() {
                    if card.busy.is_none() {
                        self.mount_device(device);
                    }
                    return;
                }
                Some(device.label)
            }
            None => None,
        };
        if let Some(label) = label {
            self.toasts
                .notice(format!("{label} is already mounted"), now);
        }
    }

    /// `u` on a mounted row: put it away. A disk goes back to udisks2, and a
    /// share or a phone to gvfs, all through the one worker, so a share being
    /// unmounted is drawn busy exactly as a disk is.
    pub(super) fn unmount_selected(&mut self, now: Instant) {
        use crate::mounts::Item;
        let Some(card) = self.mounts.as_ref().filter(|card| card.busy.is_none()) else {
            return;
        };
        match card.selected() {
            Some(Item::Disk(_)) => {}
            Some(Item::Share(_)) => {
                let Some(url) = card.selected_share().map(|share| share.url.clone()) else {
                    return;
                };
                self.gio_unmount(url);
                return;
            }
            Some(Item::Phone(_)) => {
                self.unmount_phone(now);
                return;
            }
            Some(Item::Place(_) | Item::Cloud(_) | Item::Connect) | None => return,
        }
        let Some(device) = card.selected_device().cloned() else {
            return;
        };
        if !device.is_mounted() {
            self.toasts
                .notice(format!("{} is not mounted", device.label), now);
            return;
        }
        self.act(crate::mounts::Request::Unmount(device.object));
    }

    /// `u` or `e` on a phone or a camera: `gio mount -u` on its root. A phone
    /// has no drive of its own to eject — unmounting it is all "safely remove"
    /// means for one — so the two keys are one here.
    pub(super) fn unmount_phone(&mut self, now: Instant) {
        let Some(phone) = self
            .mounts
            .as_ref()
            .filter(|card| card.busy.is_none())
            .and_then(|card| card.selected_phone())
            .cloned()
        else {
            return;
        };
        if !phone.is_mounted() {
            self.toasts
                .notice(format!("{} is not mounted", phone.name), now);
            return;
        }
        self.gio_unmount(phone.root);
    }

    /// `gio mount -u <url>` on the worker, the row under `url` busy until it
    /// answers.
    pub(super) fn gio_unmount(&mut self, url: String) {
        self.act(crate::mounts::Request::GioUnmount(url));
    }

    /// `e`: eject the whole drive, which is what "safely remove" means.
    pub(super) fn eject_selected(&mut self, now: Instant) {
        use crate::mounts::Item;
        let Some(card) = self.mounts.as_ref().filter(|card| card.busy.is_none()) else {
            return;
        };
        match card.selected() {
            Some(Item::Disk(_)) => {}
            Some(Item::Phone(_)) => {
                self.unmount_phone(now);
                return;
            }
            Some(Item::Share(_)) => {
                // A share has no drive to eject. The key that does what the
                // hand reaching for `e` meant is named, rather than `e`
                // quietly unmounting — the card has a key for that already.
                if let Some(label) = card.selected_share().map(|share| share.label.clone()) {
                    self.toasts
                        .notice(format!("{label} cannot be ejected: u unmounts it"), now);
                }
                return;
            }
            Some(Item::Place(_) | Item::Cloud(_) | Item::Connect) | None => return,
        }
        let Some(device) = card.selected_device().cloned() else {
            return;
        };
        let Some(drive) = device.drive.clone().filter(|_| device.ejectable) else {
            self.toasts
                .notice(format!("{} cannot be ejected", device.label), now);
            return;
        };
        self.act(crate::mounts::Request::Eject {
            object: device.object,
            drive,
        });
    }

    /// `r`: list again. For the share that was connected in a terminal, which
    /// nothing announces to this program, and for the disk that was plugged in
    /// while the card was up. (A phone, and a share gvfs mounts or unmounts,
    /// are announced: [`App::gio_heard`] lists again for them.)
    pub(super) fn refresh_mounts(&mut self) {
        if self.mounts.is_some() || self.sidebar.follows_drives() {
            self.udisks().ask(crate::mounts::Request::List);
        }
    }

    /// `c`, or `Enter` on the connect row: the address prompt.
    ///
    /// The card comes down first. The prompt is in the top row and the card's
    /// scrim is over the top row, so a field left behind it would be typed
    /// into under a veil. A connection that works goes to the new share, which
    /// is past the card anyway, and the card lists it the next time it opens.
    pub(super) fn open_connect(&mut self) {
        self.mounts = None;
        self.open_prompt(PromptKind::Connect);
    }

    /// `Enter` in the connect prompt, with an address that passed
    /// [`crate::mounts::connect_url`]: `gio mount` it on the pool.
    pub(super) fn connect(&mut self, url: String, now: Instant) {
        let label = crate::mounts::Address::parse(&url)
            .map(|address| address.label())
            .unwrap_or_else(|| url.clone());
        let slot: Arc<std::sync::Mutex<Option<crate::mounts::Connected>>> =
            Arc::new(std::sync::Mutex::new(None));
        let sink = Arc::clone(&slot);
        let (job_url, gio) = (url.clone(), self.gio.clone());
        let job = FnJob::new(
            format!("Connect to {label}"),
            Lane::Micro,
            move |_ctx: &TaskCtx| {
                let result = crate::platform::mounts::connect(&job_url, &gio);
                match sink.lock() {
                    Ok(mut guard) => *guard = Some(result),
                    Err(poisoned) => *poisoned.into_inner() = Some(result),
                }
                Ok(())
            },
        );
        let id = self.engine.spawn(job);
        // The prompt closes on this `Enter` and a server can take seconds to
        // answer; without a word here the keystroke would look like it did
        // nothing at all (`delightful-ui` §4).
        self.toasts.notice(format!("Connecting to {label}…"), now);
        self.connects.push(PendingConnect {
            id,
            url,
            label,
            phone: None,
            slot,
        });
    }

    /// Take whatever the connections have come to. Returns whether any had.
    pub(super) fn poll_connects(&mut self, now: Instant) -> bool {
        if self.connects.is_empty() {
            return false;
        }
        let mut landed = Vec::new();
        self.connects.retain(|pending| {
            let result = match pending.slot.lock() {
                Ok(mut guard) => guard.take(),
                Err(poisoned) => poisoned.into_inner().take(),
            };
            match result {
                Some(result) => {
                    landed.push((
                        pending.url.clone(),
                        pending.label.clone(),
                        pending.phone,
                        result,
                    ));
                    false
                }
                None => true,
            }
        });
        let changed = !landed.is_empty();
        for (url, label, phone, result) in landed {
            match phone {
                Some(protocol) => self.phone_mounted(&url, &label, protocol, result, now),
                None => self.connected(url, label, result, now),
            }
        }
        changed
    }

    /// A connection's job is over without having said anything — cancelled
    /// before it ran — so it is forgotten, and a phone's row stops saying
    /// `mounting…` for a mount that is not coming.
    pub(super) fn forget_connect(&mut self, id: TaskId) {
        let gone: Vec<String> = self
            .connects
            .iter()
            .filter(|pending| pending.id == id && pending.phone.is_some())
            .map(|pending| pending.url.clone())
            .collect();
        self.connects.retain(|pending| pending.id != id);
        if let Some(card) = &mut self.mounts {
            if gone.iter().any(|root| card.is_busy(root)) {
                card.finish();
            }
        }
    }

    /// One connection's outcome: go there, hand it to a terminal, or say why
    /// not.
    pub(super) fn connected(
        &mut self,
        url: String,
        label: String,
        result: crate::mounts::Connected,
        now: Instant,
    ) {
        match result {
            crate::mounts::Connected::Mounted(path) => {
                // Back with no share to go to may not be connected at all
                // where the connecting is another program's, behind a dialog
                // this one cannot see (Finder's, 02-macos.md M2.15); the
                // platform says so in its own words.
                let said = match (&path, crate::platform::mounts::CONNECT_UNSEEN) {
                    (None, Some(asked)) => format!("{asked} {label}"),
                    _ => format!("Connected to {label}"),
                };
                self.toasts.notice(said, now);
                self.refresh_mounts();
                // Only when nothing else has the keyboard. The connection lands
                // seconds after its `Enter`, and a rename prompt or a delete
                // confirmation opened in those seconds is about the directory
                // it was opened in: moving the listing out from under it would
                // point it at a different file.
                if let Some(path) = path.filter(|_| self.free_to_move()) {
                    self.mounts = None;
                    self.sync_context();
                    self.jump_to(path, now);
                }
            }
            crate::mounts::Connected::NeedsTerminal => {
                // gio wanted to ask something and there was nobody to ask; a
                // terminal is somewhere it can. Nothing tells this program when
                // the user has finished typing there, so the share turns up
                // on the card's next listing — `M`, or `r` if it is up.
                //
                // A platform with no such terminal has no connect that asks
                // for one either; were one to, this says so rather than
                // leaving the question unanswered in silence.
                let Some(terminal) = crate::platform::mounts::terminal_mount() else {
                    self.toasts.error(
                        "The server has questions and there is no terminal here to ask them in",
                        now,
                    );
                    return;
                };
                let cwd = self.child_cwd();
                let failed = self.launch_failure("The terminal", &terminal);
                match open::spawn_detached(&terminal, &[PathBuf::from(url)], &cwd, None, failed) {
                    Ok(()) => self
                        .toasts
                        .notice("Enter your credentials in the terminal", now),
                    Err(e) => self.toasts.error(format!("{e}"), now),
                }
            }
            crate::mounts::Connected::Failed(message) => self.toasts.error(message, now),
        }
    }

    /// A phone's mount came back: its row is itself again and the card lists
    /// it mounted, or the row says why not — and when gvfs's words mean the
    /// phone would not open, what to do about it instead
    /// ([`crate::mounts::unlock_hint`]). The card stays where it was either
    /// way: `Enter` again goes in, as it does for a disk.
    pub(super) fn phone_mounted(
        &mut self,
        root: &str,
        label: &str,
        protocol: crate::mounts::Protocol,
        result: crate::mounts::Connected,
        now: Instant,
    ) {
        match result {
            crate::mounts::Connected::Mounted(_) => {
                if let Some(card) = self.mounts.as_mut().filter(|card| card.is_busy(root)) {
                    card.finish();
                }
                self.toasts.notice(format!("Mounted {label}"), now);
                self.refresh_mounts();
            }
            crate::mounts::Connected::Failed(message) => {
                let hint = crate::mounts::unlock_hint(protocol, &message);
                let said = hint.map_or(message, str::to_string);
                if let Some(card) = self.mounts.as_mut().filter(|card| card.is_busy(root)) {
                    card.fail(said.clone());
                }
                if hint.is_some() {
                    self.toasts.notice(said, now);
                } else {
                    self.toasts.error(said, now);
                }
            }
            // A device asks nothing ([`crate::platform::mounts::mount_gio`]
            // never says this); were it to, there is nobody to answer.
            crate::mounts::Connected::NeedsTerminal => {
                if let Some(card) = self.mounts.as_mut().filter(|card| card.is_busy(root)) {
                    card.fail("gio wanted an answer");
                }
            }
        }
    }

    /// Whether a finished connection may move the listing: no prompt, no
    /// dialog, and no surface up but the Places card — which the move closes,
    /// its job done — or the task panel, which is about tasks and not files.
    pub(super) fn free_to_move(&self) -> bool {
        self.prompt.is_none()
            && self.dialog.is_none()
            && self.picker.is_none()
            && self.spot.is_none()
            && self.finder.is_none()
            && self.search.is_none()
    }

    /// Take whatever the worker has said. Returns whether anything changed.
    ///
    /// Each answer comes with the request it answers. A listing fills the
    /// card, and a listing that failed says so and touches no row — it was
    /// about none, and a refresh gvfs's events asked for can fail while a
    /// mount is out without the mount's row being told it failed, or let go
    /// of while it is still waiting. Any other answer is its row's: the row
    /// stops saying what it was doing, or says why it could not, if the card
    /// on screen still has that row busy.
    pub(super) fn poll_mounts(&mut self, now: Instant) -> bool {
        use crate::mounts::{Reply, Request};
        let answers = match &mut self.udisks {
            Some(udisks) => udisks.drain(),
            None => return false,
        };
        if answers.is_empty() {
            return false;
        }
        let mut refresh = false;
        for crate::mounts::Answer { to, reply } in answers {
            let row = to.row().map(str::to_string);
            let busy_here = |app: &App| {
                row.as_deref()
                    .is_some_and(|row| app.mounts.as_ref().is_some_and(|card| card.is_busy(row)))
            };
            match reply {
                Reply::Listing {
                    devices,
                    phones,
                    shares,
                } => {
                    self.sidebar.listed(&devices, &phones, &shares);
                    if let Some(card) = &mut self.mounts {
                        card.update(devices, phones, shares);
                    }
                }
                // Asked for the left pane, which then has no drives in it: a
                // machine without udisks2 is not told so every time it opens
                // a window.
                Reply::Failed(message) if to == Request::List && self.mounts.is_none() => {
                    log::info!("no drives to list: {message}");
                }
                Reply::Failed(message) if to == Request::List => {
                    self.toasts.error(message, now);
                    if self.mounts.as_ref().is_some_and(|card| card.loading) {
                        // Nothing ever arrived, so there is no card to stay
                        // up.
                        self.mounts = None;
                        self.sync_context();
                    }
                }
                Reply::Failed(message) => {
                    // The card stays up: the failure is about one row, which
                    // says so, and closing the surface would take the other
                    // rows away too.
                    if busy_here(self) {
                        if let Some(card) = &mut self.mounts {
                            card.fail(message.clone());
                        }
                    }
                    self.toasts.error(message, now);
                }
                done => {
                    if busy_here(self) {
                        if let Some(card) = &mut self.mounts {
                            card.finish();
                        }
                    }
                    refresh = true;
                    if let (Some(row), Reply::Mounted(path)) = (&row, &done) {
                        if self.sidebar_mounted(row, path, now) {
                            continue;
                        }
                    }
                    let said = match done {
                        Reply::Mounted(path) => format!("Mounted at {}", path.display()),
                        Reply::Ejected => "Safe to remove".to_string(),
                        _ => "Unmounted".to_string(),
                    };
                    self.toasts.notice(said, now);
                }
            }
        }
        if refresh {
            self.refresh_mounts();
        }
        true
    }

    /// Take whatever gvfs has said since the last frame, and start the
    /// watcher again if its gio has died and a restart is due. Returns
    /// whether it said anything.
    pub(super) fn poll_gio(&mut self, now: Instant) -> bool {
        let events = match &self.gio_monitor {
            Some(monitor) => monitor.drain(),
            None => return false,
        };
        self.revive_gio(now);
        if events.is_empty() {
            return false;
        }
        self.gio_heard(events, now);
        true
    }

    /// A watcher whose gio has died is started again — once, the first frame
    /// that comes ten seconds or more after it started
    /// ([`crate::mounts::restart_due`]). Only one [`App::new`] started: a
    /// file dialog and a test never have one to start again. Here, on the
    /// event loop's thread, as the first was, for the tie to it.
    pub(super) fn revive_gio(&mut self, now: Instant) {
        let restarts = self.gio_restarts;
        let due = self.gio_monitor.as_mut().is_some_and(|monitor| {
            let gone = monitor.gone();
            crate::mounts::restart_due(gone, restarts, monitor.started(), now)
        });
        if !due {
            return;
        }
        self.gio_restarts += 1;
        log::info!("gio mount --monitor ended; starting it again");
        let waker = self.waker.named("gio");
        self.gio_monitor = crate::platform::mounts::Monitor::start(Arc::new(move || waker.wake()));
    }

    /// What gvfs said, acted on.
    ///
    /// A phone or a camera plugged in is said in a toast that names the key
    /// that reaches it — plugged in with the card shut, it would otherwise
    /// arrive without a word. A share or a phone going away takes any tab
    /// that was inside it out to the nearest folder still there
    /// ([`App::leave_gvfs_mount`]). And whatever it was, the card, if it is
    /// up, lists again, so it is never showing a phone that is not there.
    pub(super) fn gio_heard(&mut self, events: Vec<crate::mounts::Event>, now: Instant) {
        use crate::mounts::Change;
        for event in &events {
            match event.change {
                Change::VolumeAdded if event.protocol.is_some() => {
                    let message = match self.keymap.binding_label(Command::MountManager) {
                        Some(key) => format!("{} plugged in · {key} to open it", event.name),
                        None => format!("{} plugged in", event.name),
                    };
                    self.toasts.notice(message, now);
                }
                Change::VolumeRemoved | Change::MountRemoved => {
                    if let Some(root) = &event.root {
                        self.leave_gvfs_mount(root, now);
                    }
                }
                _ => {}
            }
        }
        self.refresh_mounts();
    }

    /// The gvfs mount at `root` has gone: every tab inside the directory
    /// gvfs-fuse showed it as goes up to the nearest folder still there — what
    /// a tab does when the folder it is in is deleted or a disk is unmounted
    /// under it, which a FUSE directory never tells the watcher.
    ///
    /// The directory is the one gvfs names such a mount ([`crate::mounts::Spec`]),
    /// and the one the card listed it at when that is another.
    pub(super) fn leave_gvfs_mount(&mut self, root: &str, now: Instant) {
        let Some(address) = crate::mounts::Address::parse(root) else {
            return;
        };
        let mut dirs = vec![self.gvfs.join(crate::mounts::Spec::of(&address).dir_name())];
        if let Some(card) = &self.mounts {
            let same = |url: &str| url.trim_end_matches('/') == root.trim_end_matches('/');
            dirs.extend(
                card.phones
                    .iter()
                    .filter(|phone| same(&phone.root))
                    .filter_map(|phone| phone.mount.clone()),
            );
            dirs.extend(
                card.shares
                    .iter()
                    .filter(|share| same(&share.url))
                    .map(|share| share.path.clone()),
            );
        }
        let inside = |cwd: &Path| dirs.iter().find(|dir| cwd.starts_with(dir)).cloned();
        let active = self.tabs.active_index();
        let (mgr, sort) = (self.mgr.clone(), self.sort());
        let mut moved_active = None;
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            let Some(dir) = inside(tab.cwd.path()) else {
                continue;
            };
            let up = nearest_existing(&dir);
            log::info!(
                "{} went with its mount; moving to {}",
                tab.cwd.path().display(),
                up.display()
            );
            if index == active {
                moved_active = Some(up);
            } else {
                tab.navigate(up, &mgr, sort, &self.scanner, now);
            }
        }
        if let Some(up) = moved_active {
            self.navigate(up, now);
        }
    }
}
