//! Remote services (PLAN §7.6): the virtual filesystems a tab can list, their
//! listings and previews, and the creates, renames, deletes, downloads and
//! uploads done on them.
//!
//! A child of `app` for the reason the other surfaces' glue is: it needs the
//! private fields.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use df_core::ops::paste::PasteMode;
use df_core::tasks::{FnJob, Lane, TaskCtx};

use super::{
    apply_vfs, move_within, plural, spawnable_cwd, App, Dialog, PendingRemote, RemoteDone,
    RemotePreview, UploadProbe,
};
use crate::dialog::{self, ConflictDialog};
use crate::open;

impl App {
    /// The vfs, started the first time something asks for it.
    ///
    /// Lazy for the same reason `git` and `udisks` are: a session spent
    /// entirely in `~/Pictures` should not read `vfs.toml`, and it certainly
    /// should not hold a worker thread for a service it will never reach.
    pub(super) fn vfs(&mut self) -> Arc<df_core::vfs::Vfs> {
        if self.vfs.is_none() {
            let waker = self.waker.named("vfs");
            let notifier: df_core::fs::Notifier = Arc::new(move || waker.wake());
            let vfs = df_core::vfs::Vfs::start(notifier);
            for warning in vfs.warnings() {
                log::warn!("{warning}");
            }
            self.vfs = Some(Arc::new(vfs));
        }
        // The line above filled it; the fallback keeps this infallible rather
        // than panicking in the one place a panic would take the window.
        match &self.vfs {
            Some(vfs) => Arc::clone(vfs),
            None => Arc::new(df_core::vfs::Vfs::start(Arc::new(|| {}))),
        }
    }

    /// Where the tab is, remotely, or `None` when it is on this machine.
    pub(super) fn remote_at(&self) -> Option<df_core::vfs::VfsPath> {
        self.tab().remote.as_ref().map(|s| s.at.clone())
    }

    /// The directory a child process may be started in.
    ///
    /// **Not [`App::cwd`].** Three of the places the list pane can be are not
    /// directories on this machine — a remote service (`sftp://…`), the trash
    /// (`trash://`) and the inside of an archive (`…/x.zip/inner`) — and every
    /// one of them reaches `Command::current_dir` through the openers: `o` on a
    /// remote file downloads it and then *launches* on it, and a blocking
    /// opener runs a shell. A URL there is a spawn failure the user reads as
    /// "the opener is broken", and a plausible-looking path that is not a
    /// directory is worse: relative arguments would resolve somewhere else
    /// entirely. [`local_origin`](App::local_origin) already knows the real
    /// directory each of those three came from; this is the sentence that says
    /// which question is being asked.
    pub(super) fn child_cwd(&self) -> PathBuf {
        let cwd = self.cwd();
        spawnable_cwd(&cwd, &self.local_origin())
    }

    /// The local directory a jump away from here should be able to come back
    /// to: the one on screen, or the one the virtual listing already remembers.
    pub(super) fn local_origin(&self) -> PathBuf {
        if let Some(session) = &self.tab().remote {
            return session.origin.clone();
        }
        if let Some(view) = &self.tab().trash {
            return view.origin.clone();
        }
        if let Some(browse) = &self.tab().archive {
            return browse.real();
        }
        self.cwd()
    }

    /// Go to a remote place — `g 1`, a breadcrumb click, `←`, `→`, or a
    /// palette row.
    ///
    // VERIFY-LIVE: `g 1` against showandtour1 with the key in the agent. The
    // sticky "Connecting to showandtour1…" should appear, the pane should show
    // "loading…" after 150 ms rather than an empty directory, and both should
    // be replaced by rows in one step — no flash of "empty" in between. A
    // machine that is *down* should end in a readable toast within
    // `df_core::vfs::CONNECT_TIMEOUT` and never leave the sticky up.
    pub(super) fn enter_remote(&mut self, at: df_core::vfs::VfsPath, now: Instant) {
        let vfs = self.vfs();
        let Some(service) = vfs.service(&at.service) else {
            // Naming what *is* configured is the difference between an error
            // and an error a person can act on: the usual cause is a typo in a
            // bookmark, and the fix is in the sentence.
            let known: Vec<&str> = vfs.services().iter().map(|s| s.name.as_str()).collect();
            let known = if known.is_empty() {
                "vfs.toml and rclone.conf define no services".to_string()
            } else {
                format!("vfs.toml and rclone.conf have {}", known.join(", "))
            };
            self.toasts
                .error(format!("No service called {} — {known}", at.service), now);
            return;
        };
        // The service's name is what reaches it; the scheme only says which
        // backend that is, and the config is the authority on that. A bookmark
        // written `sftp://r2` for an rclone remote still lands on the remote —
        // with `rclone://` rows, so the breadcrumb, the cache and every path
        // the pane hands out agree with what the vfs actually is.
        let at = if at.kind == service.kind {
            at
        } else {
            df_core::vfs::VfsPath::for_service(service, at.path)
        };

        let origin = self.local_origin();
        let session = match self.tabs.active_mut().remote.take() {
            // Staying on the same service keeps the cache and the origin: this
            // is a step, not a new session.
            Some(mut session) if session.at.service == at.service => {
                session.at = at.clone();
                session
            }
            _ => crate::remote::Session::new(at.clone(), origin),
        };
        let (mgr, sort) = (self.mgr.clone(), self.sort());
        let wanted = self.tabs.active_mut().show_remote(session, &mgr, sort, now);
        // Leaving is leaving: a visual run is anchored to a row in a listing
        // that is no longer on screen.
        self.visual = None;
        self.close_player();
        self.preview.cancel();
        self.rewatch();
        self.remote_preview = None;
        self.remote_hover = None;
        if let Some(at) = wanted {
            self.scan_remote(at, now);
        }
    }

    /// Queue a listing and remember its token.
    ///
    // VERIFY-LIVE: hold `↓` through a large remote directory and then `→` into
    // one, twice quickly. Only the last directory's rows may land; the tokens
    // are what drop the rest, and a stale batch appearing in the wrong pane is
    // the failure this is guarding against.
    pub(super) fn scan_remote(&mut self, at: df_core::vfs::VfsPath, now: Instant) {
        let vfs = self.vfs();
        // The one wait the user can see, said out loud — and as a *sticky*
        // toast, which has no clock: a connect that takes twelve seconds must
        // not have its own notice expire underneath it. It comes down on the
        // service's first answer, whichever answer that is.
        if !self.remote_connected.contains(&at.service) {
            self.toasts
                .sticky(format!("Connecting to {}…", at.service), now);
        }
        let token = vfs.scan(at.clone());
        if let Some(session) = &mut self.tabs.active_mut().remote {
            // A listing this tab has walked away from is not wanted; dropping
            // the old token is also what stops its batches landing in the new
            // directory's pane.
            if let Some((old, _)) = session.pending.replace((token, at)) {
                if old != token {
                    vfs.cancel(old);
                }
            }
        }
    }

    /// Whatever the vfs has said since the last frame.
    pub(super) fn poll_vfs(&mut self, now: Instant) -> bool {
        let Some(vfs) = self.vfs.clone() else {
            return false;
        };
        let updates = vfs.drain();
        if updates.is_empty() {
            return false;
        }
        for update in updates {
            let service = update.dir().service.clone();
            let mut wanted = false;
            for tab in self.tabs.iter_mut() {
                wanted |= apply_vfs(tab, &update);
            }
            match update {
                df_core::vfs::VfsUpdate::Started { .. } => {
                    if self.remote_connected.insert(service) {
                        self.toasts.clear_sticky(now);
                    }
                }
                df_core::vfs::VfsUpdate::Failed { error, .. } => {
                    // The connection is up as far as the toast is concerned:
                    // whatever happens next, the "connecting…" notice has been
                    // answered and must come down (PLAN §7.6's "never hangs").
                    self.remote_connected.insert(service);
                    self.toasts.clear_sticky(now);
                    if wanted {
                        self.toasts.error(error.to_string(), now);
                    }
                }
                _ => {}
            }
        }
        true
    }

    /// Spawn a remote operation on the pool.
    ///
    /// Every remote verb goes through here, including the ones that are a
    /// single packet: an `ssh` round trip between two frames is a frozen
    /// window, and "this one is quick" is how that gets written by accident.
    pub(super) fn spawn_remote<F>(&mut self, name: String, lane: Lane, work: F)
    where
        F: FnOnce(&df_core::vfs::Vfs, &TaskCtx) -> std::result::Result<RemoteDone, String>
            + Send
            + 'static,
    {
        let vfs = self.vfs();
        let slot: Arc<std::sync::Mutex<Option<std::result::Result<RemoteDone, String>>>> =
            Arc::new(std::sync::Mutex::new(None));
        let job_slot = Arc::clone(&slot);
        let mut work = Some(work);
        let job = FnJob::new(name, lane, move |ctx| {
            // `FnJob` is `FnMut` because the engine may retry; a remote verb is
            // taken once and a retry finds nothing to do rather than sending a
            // second `RENAME` the user did not ask for.
            let Some(work) = work.take() else {
                return Ok(());
            };
            let result = work(&vfs, ctx);
            match job_slot.lock() {
                Ok(mut guard) => *guard = Some(result),
                Err(poisoned) => *poisoned.into_inner() = Some(result),
            }
            Ok(())
        });
        let id = self.engine.spawn(job);
        self.remote_ops.push(PendingRemote { id, slot });
    }

    /// Have any remote operations landed?
    pub(super) fn poll_remote_ops(&mut self, now: Instant) -> bool {
        if self.remote_ops.is_empty() {
            return false;
        }
        let mut landed: Vec<std::result::Result<RemoteDone, String>> = Vec::new();
        self.remote_ops.retain(|op| {
            let result = match op.slot.lock() {
                Ok(mut guard) => guard.take(),
                Err(poisoned) => poisoned.into_inner().take(),
            };
            match result {
                Some(result) => {
                    landed.push(result);
                    false
                }
                // Still running. A job that ends without filling its slot —
                // cancelled before a worker picked it up — is dropped by
                // [`App::task_event`], so this cannot leak.
                None => true,
            }
        });
        if landed.is_empty() {
            return false;
        }
        for result in landed {
            match result {
                Err(message) => {
                    // A cancelled operation is not a failure and stays quiet,
                    // the same rule `finish_op` follows.
                    if message != df_core::DfError::Cancelled.to_string() {
                        self.toasts.error(message, now);
                    }
                    if let Some(preview) = &mut self.remote_preview {
                        preview.loading = false;
                    }
                }
                Ok(done) => self.apply_remote_done(done, now),
            }
        }
        true
    }

    pub(super) fn apply_remote_done(&mut self, done: RemoteDone, now: Instant) {
        for at in done.invalidate.iter().chain(&done.stale) {
            if let Some(session) = &mut self.tabs.active_mut().remote {
                session.invalidate(at);
            }
            // Only re-list if it is the directory on screen; invalidating is
            // enough for anywhere else, and a listing nobody is looking at is a
            // round trip nobody asked for.
            if self.remote_at().as_ref() == Some(at) {
                let (mgr, sort) = (self.mgr.clone(), self.sort());
                if let Some(at) = self.tabs.active_mut().refresh_remote(&mgr, sort, now) {
                    self.scan_remote(at, now);
                }
            }
        }
        for dir in &done.dirs {
            self.rescan(dir, now);
        }
        if let Some((url, local)) = done.preview {
            self.temps.remember(url.clone(), local.clone());
            if self.remote_preview.as_ref().is_some_and(|p| p.url == url) {
                // The download landed on a worker; reading what it wrote goes
                // to one too (`preview::body`). The card keeps saying
                // "reading…" for the one extra hop, which is honest — it is
                // still reading.
                self.bodies
                    .request(crate::preview::body::Job::Remote { url, local });
            }
        }
        if let Some((url, local)) = done.open {
            self.temps.remember(url, local.clone());
            self.open_local_temp(local, now);
        }
        if let Some(probe) = done.upload {
            self.plan_upload(probe, now);
        }
        if !done.message.is_empty() {
            self.toasts.confirm(done.message, now);
        }
    }

    /// `o` / `Enter` on a remote file: the download, then the local opener.
    ///
    /// The temp file is kept and reused, so opening the same row twice costs
    /// one download — and it is *accounted for*, so quitting removes it
    /// (see [`crate::remote::Temps`]).
    ///
    // VERIFY-LIVE: `o` on a remote image. It should download once (visible in
    // the `w` panel with progress), open in the configured viewer, and open
    // *instantly* the second time. On quit, `$TMPDIR/delightfile-vfs-<pid>/`
    // must be gone.
    pub(super) fn open_remote(&mut self, at: df_core::vfs::VfsPath, name: String, now: Instant) {
        let url = at.to_url();
        if let Some(local) = self.temps.get(&url).map(Path::to_path_buf) {
            self.open_local_temp(local, now);
            return;
        }
        self.toasts.notice(format!("Downloading {name}…"), now);
        self.spawn_remote(format!("Download {name}"), Lane::Macro, move |vfs, ctx| {
            let local = vfs.download_to_temp(&at, ctx).map_err(|e| e.to_string())?;
            Ok(RemoteDone {
                open: Some((url, local)),
                ..RemoteDone::default()
            })
        });
    }

    /// Hand a downloaded file to the opener rules, as though it were local —
    /// which, by this point, it is.
    pub(super) fn open_local_temp(&mut self, local: PathBuf, now: Instant) {
        let entry = match df_core::fs::Entry::read(&local) {
            Ok(entry) => entry,
            Err(e) => {
                self.toasts.error(e.to_string(), now);
                return;
            }
        };
        let Some(choice) = open::choices_for(&self.config, &entry).into_iter().next() else {
            self.toasts
                .notice(format!("No opener rule matches {}", entry.name), now);
            return;
        };
        self.launch(&choice, vec![local], now);
    }

    /// The preview card's body: the row under the cursor, downloaded once it
    /// has been rested on.
    ///
    /// Two gates before a byte moves — [`crate::remote::previewable`] and the
    /// debounce — because this is the one place in the program where moving the
    /// cursor spends somebody's bandwidth.
    ///
    // VERIFY-LIVE: hold `↓` through a remote directory of source files. The
    // `w` panel must stay empty — not one download per row — and a pause of a
    // beat on one row must produce exactly one "Preview …" task.
    pub(super) fn sync_remote_preview(&mut self, now: Instant) -> bool {
        // The same for a folded preview as for leaving the service: no card,
        // no body, and — this one above all — no download.
        if self.tab().remote.is_none() || !self.preview_open() {
            let had = self.remote_preview.is_some() || self.remote_hover.is_some();
            self.remote_preview = None;
            self.remote_hover = None;
            // …and the read that was going to fill it is retired, the way the
            // archive card's is (see `sync_archive_preview`). The drain checks
            // the url before applying, so a late body was never *wrong* — it
            // was a worker reading a file for a card that has gone, which is
            // work nobody asked for (PLAN §1).
            if had {
                self.bodies.cancel(crate::preview::body::Which::Remote);
            }
            return had;
        }
        let Some(entry) = self.tab().cwd.dir.cursor_entry().cloned() else {
            let had = self.remote_preview.is_some();
            self.remote_preview = None;
            self.remote_hover = None;
            if had {
                self.bodies.cancel(crate::preview::body::Which::Remote);
            }
            return had;
        };
        let url = entry.path.to_string_lossy().into_owned();
        if self.remote_preview.as_ref().is_some_and(|p| p.url == url) {
            return false;
        }

        // A row with no body to fetch settles immediately: the card is the
        // facts and the reason there is nothing under them.
        if !crate::remote::previewable(&entry) {
            self.remote_hover = None;
            // The cursor moved onto a row with nothing to fetch, so whatever was
            // being fetched for the last one is nobody's now.
            self.bodies.cancel(crate::preview::body::Which::Remote);
            self.remote_preview = Some(RemotePreview {
                url,
                body: None,
                loading: false,
            });
            return true;
        }
        // Already downloaded — `o` on this row earlier in the session, or a
        // second visit. No round trip, and the body is there this frame.
        if let Some(local) = self.temps.get(&url).map(Path::to_path_buf) {
            self.remote_hover = None;
            // No round trip, but still a file read, and a temp file can be on
            // anything — so it goes to the same worker the archive bodies do
            // rather than into the middle of this frame.
            self.bodies.request(crate::preview::body::Job::Remote {
                url: url.clone(),
                local,
            });
            self.remote_preview = Some(RemotePreview {
                url,
                body: None,
                loading: true,
            });
            return true;
        }

        match &self.remote_hover {
            Some((resting, since)) if *resting == url => {
                if now.duration_since(*since) < crate::remote::PREVIEW_DEBOUNCE {
                    // Not yet. The deadline is scheduled by
                    // `remote_preview_deadline`, so this costs no frames.
                    return false;
                }
            }
            _ => {
                self.remote_hover = Some((url, now));
                return true;
            }
        }

        self.remote_hover = None;
        self.remote_preview = Some(RemotePreview {
            url: url.clone(),
            body: None,
            loading: true,
        });
        let at = df_core::vfs::VfsPath::parse(&url);
        let Some(at) = at else { return true };
        // `Lane::Micro`: it is a small read the user is waiting on, and putting
        // it behind a queued 4 GB download would make the pane lie for minutes.
        self.spawn_remote(
            format!("Preview {}", entry.name),
            Lane::Micro,
            move |vfs, ctx| {
                let local = vfs.download_to_temp(&at, ctx).map_err(|e| e.to_string())?;
                Ok(RemoteDone {
                    preview: Some((url, local)),
                    ..RemoteDone::default()
                })
            },
        );
        true
    }

    /// When the resting cursor is due its preview download, if one is pending.
    pub(super) fn remote_preview_deadline(&self, now: Instant) -> Option<Duration> {
        let (_, since) = self.remote_hover.as_ref()?;
        let due = (*since + crate::remote::PREVIEW_DEBOUNCE).saturating_duration_since(now);
        (!due.is_zero()).then_some(due)
    }

    /// `a` with a trailing `/` on a remote service. Files are not offered:
    /// SFTP can make an empty one, but "create a file here" on a machine you
    /// are not going to edit on is a gesture with no follow-through, and
    /// uploading is the way files get there.
    pub(super) fn remote_create(
        &mut self,
        at: df_core::vfs::VfsPath,
        text: &str,
    ) -> Result<(), String> {
        let name = text.trim().trim_end_matches('/');
        if name.is_empty() {
            return Err("no name given".to_string());
        }
        if !text.trim().ends_with('/') {
            return Err("only folders can be created remotely — end the name with /".to_string());
        }
        if name.contains('/') {
            return Err("one folder at a time: remote create makes no parents".to_string());
        }
        let target = at.join(name);
        let label = name.to_string();
        self.spawn_remote(format!("Make {label}"), Lane::Micro, move |vfs, ctx| {
            vfs.mkdir(&target, ctx).map_err(|e| e.to_string())?;
            Ok(RemoteDone {
                message: format!("Created folder {label}"),
                invalidate: Some(at),
                ..RemoteDone::default()
            })
        });
        Ok(())
    }

    /// `r` on a remote row.
    pub(super) fn remote_rename(
        &mut self,
        at: df_core::vfs::VfsPath,
        text: &str,
    ) -> Result<(), String> {
        let name = text.trim();
        if name.is_empty() {
            return Err("no name given".to_string());
        }
        if name.contains('/') {
            return Err("a rename is a name, not a path".to_string());
        }
        let Some(from) = self
            .tab()
            .cwd
            .dir
            .cursor_entry()
            .and_then(|entry| crate::remote::at_of(&entry.path))
        else {
            return Err("Nothing under the cursor".to_string());
        };
        let to = at.join(name);
        let old_url = from.to_url();
        let label = name.to_string();
        // The temp file was a copy of the *old* name, and an opener that
        // sniffs extensions must not be handed it under the new one.
        self.temps.forget(&old_url);
        self.spawn_remote(
            format!("Rename to {label}"),
            Lane::Micro,
            move |vfs, ctx| {
                vfs.rename(&from, &to, ctx).map_err(|e| e.to_string())?;
                Ok(RemoteDone {
                    message: format!("Renamed to {label}"),
                    invalidate: Some(at),
                    ..RemoteDone::default()
                })
            },
        );
        Ok(())
    }

    /// `d` on a remote selection, once the confirm has been answered.
    ///
    /// No trash, and the dialog said so. Directories go through `RMDIR` and
    /// files through `REMOVE`; a non-empty directory fails with the server's
    /// own words, which is the honest outcome — a recursive remote delete is a
    /// walk plus N round trips, and doing it silently behind one keystroke is
    /// how people lose a `node_modules` they meant to keep.
    ///
    // VERIFY-LIVE: `d` on a remote file and on a non-empty remote folder. The
    // dialog body must read "There is no trash on the server", the file must
    // go, and the folder must fail with the server's own words rather than
    // being emptied.
    pub(super) fn remote_delete(&mut self, paths: Vec<PathBuf>, now: Instant) {
        let Some(at) = self.remote_at() else { return };
        let targets: Vec<(df_core::vfs::VfsPath, bool)> = paths
            .iter()
            .filter_map(|path| {
                let entry = self
                    .tab()
                    .cwd
                    .dir
                    .entries()
                    .iter()
                    .find(|entry| &entry.path == path)?;
                Some((crate::remote::at_of(path)?, entry.is_dir()))
            })
            .collect();
        if targets.is_empty() {
            self.toasts.notice("Nothing selected", now);
            return;
        }
        for (place, _) in &targets {
            self.temps.forget(&place.to_url());
        }
        let count = targets.len();
        let here = at.clone();
        self.spawn_remote(
            format!("Delete {}", plural(count, "remote item", "remote items")),
            Lane::Macro,
            move |vfs, ctx| {
                let mut gone = 0;
                let mut failure: Option<String> = None;
                for (place, is_dir) in &targets {
                    let result = if *is_dir {
                        vfs.rmdir(place, ctx)
                    } else {
                        vfs.remove(place, ctx)
                    };
                    match result {
                        Ok(()) => gone += 1,
                        // The first failure is the one reported, and the rest
                        // of the selection still goes: a permission problem on
                        // one file is not a reason to keep the other thirty.
                        Err(e) => {
                            failure.get_or_insert_with(|| e.to_string());
                        }
                    }
                }
                match failure {
                    // Something went, and something did not: the count is the
                    // fact, and the error is the sentence.
                    Some(message) if gone > 0 => Err(format!(
                        "Deleted {} — {message}",
                        plural(gone, "item", "items")
                    )),
                    Some(message) => Err(message),
                    None => Ok(RemoteDone {
                        message: format!("Deleted {}", plural(gone, "remote item", "remote items")),
                        invalidate: Some(here),
                        ..RemoteDone::default()
                    }),
                }
            },
        );
    }

    /// `p` in a local directory with remote paths yanked.
    ///
    // VERIFY-LIVE: `y` on a remote selection, `←` out to a local folder, `p`.
    // The `w` panel should show byte progress per file, the local pane should
    // fill in as each lands (inotify), and a name that is already taken should
    // become `name_1` rather than overwriting.
    pub(super) fn remote_download(&mut self, sources: Vec<PathBuf>, dest: PathBuf, now: Instant) {
        let places: Vec<df_core::vfs::VfsPath> = sources
            .iter()
            .filter_map(|p| crate::remote::at_of(p))
            .collect();
        if places.is_empty() {
            self.toasts.notice("Nothing remote to download", now);
            return;
        }
        let count = places.len();
        let into = dest.clone();
        self.spawn_remote(
            format!(
                "Download {} → {}",
                plural(count, "file", "files"),
                dest.display()
            ),
            Lane::Macro,
            move |vfs, ctx| {
                let mut done = 0;
                let mut failure: Option<String> = None;
                for place in &places {
                    // The name is claimed through the same `name_1` ladder a
                    // paste uses, so a download never silently overwrites what
                    // is already in the directory (PLAN §5).
                    let local = match df_core::ops::paste::unique_name(
                        &into,
                        std::ffi::OsStr::new(place.name()),
                        &[],
                    ) {
                        Ok(path) => path,
                        Err(e) => {
                            failure.get_or_insert_with(|| e.to_string());
                            continue;
                        }
                    };
                    match vfs.download(place, &local, ctx) {
                        Ok(_) => done += 1,
                        Err(e) => {
                            failure.get_or_insert_with(|| e.to_string());
                        }
                    }
                }
                match failure {
                    Some(message) if done > 0 => Err(format!(
                        "Downloaded {} — {message}",
                        plural(done, "file", "files")
                    )),
                    Some(message) => Err(message),
                    None => Ok(RemoteDone {
                        message: format!("Downloaded {}", plural(done, "file", "files")),
                        dirs: vec![into],
                        ..RemoteDone::default()
                    }),
                }
            },
        );
    }

    /// `p` inside a remote directory with local paths yanked — and the same
    /// runner a drop from a local pane uses (PLAN §7.1's target seam hands both
    /// a `Vec<PathBuf>` and a destination, so there is one upload here rather
    /// than one per gesture).
    ///
    // VERIFY-LIVE: both doors. `y` locally then `p` in a remote folder, and a
    // drag from the parent column onto the remote list pane — the second must
    // say "Uploaded as a copy" and leave the local originals alone. The remote
    // listing must refresh itself when the upload lands, without an `R`.
    pub(super) fn remote_upload(
        &mut self,
        sources: Vec<PathBuf>,
        dest: df_core::vfs::VfsPath,
        now: Instant,
    ) {
        let files: Vec<PathBuf> = sources.iter().filter(|p| p.is_file()).cloned().collect();
        let folders = sources.len() - files.len();
        if files.is_empty() {
            // Said rather than silently doing nothing: a directory in the
            // clipboard is the common case and the reason is not obvious.
            self.toasts.notice(
                if folders > 0 {
                    "Only files upload — folders are not walked"
                } else {
                    "Nothing local to upload"
                },
                now,
            );
            return;
        }
        if folders > 0 {
            self.toasts.notice(
                format!(
                    "Skipping {}: only files upload",
                    plural(folders, "folder", "folders")
                ),
                now,
            );
        }
        // **The destination is asked about before a byte moves.** A download
        // has always claimed a free local name (see `remote_download`); this is
        // the same promise pointing the other way, and it is a round trip, so
        // it goes on the pool and comes back through `apply_remote_done` like
        // every other remote verb.
        let here = dest.clone();
        let names: Vec<String> = files
            .iter()
            .filter_map(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .collect();
        self.spawn_remote(
            format!("Check {}", dest.to_url()),
            Lane::Micro,
            move |vfs, ctx| {
                let mut taken = Vec::new();
                for name in &names {
                    let at = here.join(name);
                    match vfs.stat(&at, false, ctx) {
                        Ok(attrs) => taken.push(df_core::vfs::stat_entry(&at, attrs)),
                        // Nothing there is the answer this is hoping for.
                        Err(df_core::vfs::VfsError::Status { status, .. })
                            if status.code == df_core::vfs::StatusCode::NoSuchFile => {}
                        // Anything else — a permission problem on the
                        // directory, a dropped link — must not be read as "the
                        // name is free". The upload does not start.
                        Err(e) => return Err(e.to_string()),
                    }
                }
                Ok(RemoteDone {
                    upload: Some(UploadProbe {
                        dest: here,
                        sources: files,
                        taken,
                        mode: PasteMode::Copy,
                        source_facts: Vec::new(),
                        skipped_folders: 0,
                    }),
                    ..RemoteDone::default()
                })
            },
        );
    }

    /// The probe came back: plan the upload, and ask about anything in the way.
    ///
    /// The plan is a [`PastePlan`](df_core::ops::paste::PastePlan) with
    /// `sftp://…` paths in it, so the collision goes to the **same** dialog and
    /// the same state machine a local paste uses — Overwrite / Skip / Rename /
    /// apply-to-all, `Esc` cancels the whole thing — rather than to a second
    /// resolver that would have to be kept in step with the first.
    pub(super) fn plan_upload(&mut self, probe: UploadProbe, now: Instant) {
        if probe.skipped_folders > 0 {
            self.toasts.notice(
                format!(
                    "Skipping {}: only files copy on a server",
                    plural(probe.skipped_folders, "folder", "folders")
                ),
                now,
            );
        }
        if probe.sources.is_empty() {
            return;
        }
        let plan =
            crate::remote::plan_upload(&probe.sources, &probe.dest, &probe.taken, probe.mode);
        if plan.ready.is_empty() && plan.conflicts.is_empty() {
            // A cut pasted back into its own folder.
            self.toasts.notice("Already here", now);
            return;
        }
        if plan.is_settled() {
            self.spawn_paste(plan, now);
            return;
        }
        // The destinations' facts came off the wire; `Facts::read` would call
        // them missing, which is the one thing a card about overwriting must
        // not say.
        let facts: HashMap<PathBuf, dialog::Facts> = probe
            .taken
            .iter()
            .chain(&probe.source_facts)
            .map(|entry| (entry.path.clone(), dialog::Facts::of(entry.clone())))
            .collect();
        self.dialog = Some(Dialog::Conflict(Box::new(ConflictDialog::with_facts(
            plan, facts,
        ))));
        self.sync_context();
    }

    /// Carry out a settled upload plan.
    ///
    /// Two verbs, and which one an item gets is the answer the user gave:
    /// `overwrite` is [`Vfs::upload`](df_core::vfs::Vfs::upload), which is the
    /// atomic scratch-file-then-rename, and everything else is
    /// [`Vfs::upload_new`](df_core::vfs::Vfs::upload_new), which climbs the
    /// `name_1` ladder **on the server, immediately before the bytes move** —
    /// the plan's suggestion came from a listing, and a listing is a
    /// photograph.
    ///
    // VERIFY-LIVE: `y` a local file whose name is already on the server, `p` in
    // the remote folder. The dialog must show the remote file's real size and
    // date on the right; `o` must replace it, `r` must land `name_1`, `s` must
    // leave both alone, and `Esc` must cancel without a byte moving.
    pub(super) fn spawn_upload(&mut self, plan: df_core::ops::paste::PastePlan, now: Instant) {
        let Some(dest) = crate::remote::at_of(&plan.dest_dir) else {
            return;
        };
        if plan
            .ready
            .iter()
            .any(|item| crate::remote::is_remote(&item.src))
        {
            self.spawn_within(plan, dest, now);
            return;
        }
        let items: Vec<(PathBuf, df_core::vfs::VfsPath, bool)> = plan
            .ready
            .iter()
            .filter_map(|item| {
                Some((
                    item.src.clone(),
                    crate::remote::at_of(&item.dst)?,
                    item.taken != df_core::ops::Taken::Refuse,
                ))
            })
            .collect();
        if items.is_empty() {
            self.toasts.notice("Nothing left to upload", now);
            return;
        }
        let count = items.len();
        let here = dest.clone();
        self.spawn_remote(
            format!(
                "Upload {} → {}",
                plural(count, "file", "files"),
                dest.to_url()
            ),
            Lane::Macro,
            move |vfs, ctx| {
                let mut done = 0;
                let mut failure: Option<String> = None;
                for (local, remote, overwrite) in &items {
                    let result = if *overwrite {
                        vfs.upload(local, remote, ctx).map(|n| (n, remote.clone()))
                    } else {
                        vfs.upload_new(local, remote, ctx)
                    };
                    match result {
                        Ok(_) => done += 1,
                        Err(e) => {
                            failure.get_or_insert_with(|| e.to_string());
                        }
                    }
                }
                match failure {
                    Some(message) if done > 0 => Err(format!(
                        "Uploaded {} — {message}",
                        plural(done, "file", "files")
                    )),
                    Some(message) => Err(message),
                    None => Ok(RemoteDone {
                        message: format!("Uploaded {}", plural(done, "file", "files")),
                        invalidate: Some(here),
                        ..RemoteDone::default()
                    }),
                }
            },
        );
    }

    /// `p` in a remote folder with rows of the **same** server in the
    /// clipboard ([`crate::remote::Transfer::Within`]): a copy the server makes
    /// on its own disks, or a move that is its rename. Nothing comes through
    /// this machine.
    ///
    /// Asked about first, as an upload is, and through the same probe: the
    /// names it would take in `dest`, and the sources themselves — what kind
    /// each is (only files copy; a cut moves folders too) and the facts the
    /// conflict card shows on its left, which no local `stat` can read.
    ///
    // VERIFY-LIVE: on a server running OpenSSH 9.0 or later, `y` a large file,
    // `p` in another folder of it. The `w` panel should run at the server's
    // disk speed, not the link's, and the copy must keep the file's date. On
    // an older server the paste must say it cannot copy on its own and move
    // no byte. `x`, then `p` in another folder: the rows move at once, and the
    // folder they left refreshes.
    pub(super) fn remote_within(
        &mut self,
        mode: PasteMode,
        sources: Vec<PathBuf>,
        dest: df_core::vfs::VfsPath,
        now: Instant,
    ) {
        let places: Vec<(PathBuf, df_core::vfs::VfsPath)> = sources
            .iter()
            .filter_map(|p| Some((p.clone(), crate::remote::at_of(p)?)))
            .collect();
        if places.is_empty() {
            self.toasts.notice("Nothing to paste", now);
            return;
        }
        let here = dest.clone();
        self.spawn_remote(
            format!("Check {}", dest.to_url()),
            Lane::Micro,
            move |vfs, ctx| {
                let mut kept = Vec::new();
                let mut source_facts = Vec::new();
                let mut skipped_folders = 0;
                let mut names = Vec::new();
                for (path, place) in &places {
                    let attrs = vfs.stat(place, false, ctx).map_err(|e| e.to_string())?;
                    // A copy is of a file's bytes; a link or a folder has none
                    // to copy. A move renames whatever it is.
                    if mode == PasteMode::Copy && !attrs.is_file() {
                        skipped_folders += 1;
                        continue;
                    }
                    source_facts.push(df_core::vfs::stat_entry(place, attrs));
                    kept.push(path.clone());
                    names.push(place.name().to_string());
                }
                let mut taken = Vec::new();
                for name in &names {
                    let at = here.join(name);
                    match vfs.stat(&at, false, ctx) {
                        Ok(attrs) => taken.push(df_core::vfs::stat_entry(&at, attrs)),
                        Err(df_core::vfs::VfsError::Status { status, .. })
                            if status.code == df_core::vfs::StatusCode::NoSuchFile => {}
                        // As for an upload: anything but "nothing there" is not
                        // an answer to build on, and nothing moves.
                        Err(e) => return Err(e.to_string()),
                    }
                }
                Ok(RemoteDone {
                    upload: Some(UploadProbe {
                        dest: here,
                        sources: kept,
                        taken,
                        mode,
                        source_facts,
                        skipped_folders,
                    }),
                    ..RemoteDone::default()
                })
            },
        );
    }

    /// Carry out a settled plan between two folders of one server.
    ///
    /// A copy is [`Vfs::copy`](df_core::vfs::Vfs::copy) where the answer was
    /// to overwrite and [`Vfs::copy_new`](df_core::vfs::Vfs::copy_new)
    /// everywhere else, which claims its `name_1` on the server just before
    /// the copy, as an upload does. A move is the server's `RENAME` — to a
    /// name claimed the same way, or, for an overwrite, over a file that is
    /// removed first (SFTP v3 renames onto nothing), and never over a folder.
    /// A server that cannot copy on its own stops the run at once with that
    /// sentence: every file after would be told the same.
    pub(super) fn spawn_within(
        &mut self,
        plan: df_core::ops::paste::PastePlan,
        dest: df_core::vfs::VfsPath,
        now: Instant,
    ) {
        let items: Vec<(df_core::vfs::VfsPath, df_core::vfs::VfsPath, bool)> = plan
            .ready
            .iter()
            .filter_map(|item| {
                Some((
                    crate::remote::at_of(&item.src)?,
                    crate::remote::at_of(&item.dst)?,
                    item.taken != df_core::ops::Taken::Refuse,
                ))
            })
            .collect();
        if items.is_empty() {
            self.toasts.notice("Nothing left to paste", now);
            return;
        }
        let cut = plan.mode == PasteMode::Cut;
        let mut stale: Vec<df_core::vfs::VfsPath> = Vec::new();
        for (from, _, _) in &items {
            if cut {
                // What was downloaded under the old name is not that row any
                // more.
                self.temps.forget(&from.to_url());
            }
            if let Some(parent) = from.parent() {
                if cut && parent != dest && !stale.contains(&parent) {
                    stale.push(parent);
                }
            }
        }
        if cut {
            // Spent by its paste, as a local cut is.
            self.clipboard.clear();
        }
        let count = items.len();
        let (verb, done_verb) = if cut {
            ("Move", "Moved")
        } else {
            ("Copy", "Copied")
        };
        let noun = move |n: usize| {
            if cut {
                plural(n, "item", "items")
            } else {
                plural(n, "file", "files")
            }
        };
        let here = dest.clone();
        self.spawn_remote(
            format!("{verb} {} → {}", noun(count), dest.to_url()),
            Lane::Macro,
            move |vfs, ctx| {
                let mut done = 0;
                let mut failure: Option<String> = None;
                for (from, to, overwrite) in &items {
                    let result = if cut {
                        move_within(vfs, from, to, *overwrite, ctx)
                    } else if *overwrite {
                        vfs.copy(from, to, ctx).map(|_| ())
                    } else {
                        vfs.copy_new(from, to, ctx).map(|_| ())
                    };
                    match result {
                        Ok(()) => done += 1,
                        Err(df_core::vfs::VfsError::Cancelled) => {
                            return Err(df_core::DfError::Cancelled.to_string())
                        }
                        Err(e @ df_core::vfs::VfsError::NoServerCopy { .. }) => {
                            failure.get_or_insert_with(|| e.to_string());
                            break;
                        }
                        Err(e) => {
                            failure.get_or_insert_with(|| e.to_string());
                        }
                    }
                }
                match failure {
                    Some(message) if done > 0 => {
                        Err(format!("{done_verb} {} — {message}", noun(done)))
                    }
                    Some(message) => Err(message),
                    None => Ok(RemoteDone {
                        message: format!("{done_verb} {} on the server", noun(done)),
                        invalidate: Some(here),
                        stale,
                        ..RemoteDone::default()
                    }),
                }
            },
        );
    }
}
