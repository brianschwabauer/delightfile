//! The left pane's places ([`crate::sidebar`]): what is on the list, what a
//! click and a drop on a row do, and the switch back to the parent folder.

use std::path::{Path, PathBuf};
use std::time::Instant;

use df_core::config::{Config, Sidebar as Shows};
use df_core::keymap::{Chord, Command, Context, ContextStack, Dispatch, Key, WhenFlags};
use df_core::path::UserFolder;

use super::{home, App, Side};
use crate::mounts::{Device, Phone, Protocol, Request, Share};
use crate::sidebar::{Item, Kind, Section};
use crate::viewport::Jump;

/// What the column knows that is not asked for every frame.
#[derive(Default)]
pub(super) struct Places {
    /// The user's own folders that were there when they were last looked for.
    folders: Vec<(UserFolder, PathBuf)>,
    /// Whether `[goto]` is the owner's rather than the shipped table: places
    /// somebody chose are worth a row, and `~/.config` is not one a person
    /// new here was looking for.
    goto_chosen: bool,
    /// The mount worker's last word.
    devices: Vec<Device>,
    phones: Vec<Phone>,
    shares: Vec<Share>,
    /// Whether to ask it at all ([`App::new`] says so; a test's window never
    /// starts one), and whether it has been asked.
    pub listen: bool,
    asked: bool,
    /// A drive that was clicked while it was not mounted: gone to when it is.
    going: Option<String>,
    /// How far down the column is scrolled, in points.
    pub scroll: f32,
    /// How many rows the column showed when it was last laid out: a page.
    pub page: usize,
    /// The keyboard in the column, while it is ([`App::walk_sidebar`]).
    walk: Option<Walk>,
}

/// The row the arrows are on.
struct Walk {
    /// Which row it was, and what it stands for. A drive that comes or goes
    /// moves the rows under it, and the highlight stays on its place.
    at: usize,
    id: PathBuf,
    /// The arrows have just moved it, so the column scrolls to show it.
    reveal: bool,
}

/// What a row stands for, whatever row it is.
fn identity(item: &Item) -> PathBuf {
    match (&item.device, &item.target) {
        (Some(device), _) => PathBuf::from(device),
        (None, target) => target.clone().unwrap_or_default(),
    }
}

/// The row `step` from `at`, out of `rows`. A ring, as the list is
/// ([`df_core::fs::DirState::wrap_cursor`]); the page keys stop at the ends.
fn stepped(at: usize, step: isize, rows: usize) -> usize {
    let rows = rows.max(1) as isize;
    (at as isize + step).rem_euclid(rows) as usize
}

impl Places {
    pub(super) fn start(config: &Config) -> Places {
        Places {
            folders: df_core::path::user_folders(),
            goto_chosen: config.goto != Config::default().goto,
            ..Places::default()
        }
    }

    pub(super) fn listed(&mut self, devices: &[Device], phones: &[Phone], shares: &[Share]) {
        self.devices = devices.to_vec();
        self.phones = phones.to_vec();
        self.shares = shares.to_vec();
    }

    /// Whether the worker has been asked for the drives, and so should be
    /// asked again when they change.
    pub(super) fn follows_drives(&self) -> bool {
        self.asked
    }

    #[cfg(test)]
    pub(super) fn set_folders(&mut self, folders: Vec<(UserFolder, PathBuf)>) {
        self.folders = folders;
    }
}

/// Whether a disk is one a person put there, rather than a part of the system
/// they would have no reason to open: a stick or a disk that comes out, and
/// one mounted where such things are mounted. Every drive letter is one.
fn worth_listing(device: &Device) -> bool {
    if device.removable || device.ejectable {
        return true;
    }
    let Some(mount) = &device.mount else {
        return false;
    };
    !mount.starts_with("/")
        || ["/run/media", "/media", "/mnt", "/Volumes"]
            .iter()
            .any(|dir| mount.starts_with(dir))
}

impl App {
    /// Whether the left pane shows the places rather than the parent folder.
    pub(super) fn shows_places(&self) -> bool {
        // Walked, it is the places whatever it was: they are what there is to
        // walk, and the parent folder is back when the keyboard is.
        self.mgr.sidebar == Shows::Places || self.walking()
    }

    /// Whether the arrows are in the sidebar rather than in the list.
    pub(super) fn walking(&self) -> bool {
        self.sidebar.walk.is_some()
    }

    /// Which of `items` the arrows are on.
    pub(super) fn walk_row(&self, items: &[Item]) -> Option<usize> {
        let walk = self.sidebar.walk.as_ref()?;
        items
            .iter()
            .position(|item| identity(item) == walk.id)
            .or_else(|| items.len().checked_sub(1).map(|last| walk.at.min(last)))
    }

    fn walk_to(&mut self, items: &[Item], at: usize) {
        self.sidebar.walk = items.get(at).map(|item| Walk {
            at,
            id: identity(item),
            reveal: true,
        });
    }

    /// `F6`, `g ↑` and `g ↓`: the arrows go to the sidebar, `step` rows from
    /// the folder on screen. One that is not a place starts them at the top,
    /// or for `g ↑` at the bottom. A folded sidebar opens.
    pub(super) fn walk_sidebar(&mut self, step: isize, now: Instant) {
        if self.dividers.collapsed(Side::Parent) {
            self.toggle_pane(Side::Parent, now);
        }
        let items = self.sidebar_items();
        let at = match self.sidebar_here(&items) {
            Some(here) => stepped(here, step, items.len()),
            None if step < 0 => items.len().saturating_sub(1),
            None => 0,
        };
        self.walk_to(&items, at);
    }

    /// One keystroke while the arrows are in the sidebar. The files' own keys
    /// are not reachable from here: a `d` must not trash the row the list's
    /// cursor was left on while the bright one is somewhere else.
    pub(super) fn walk_key(&mut self, chord: Chord, page: usize, now: Instant) {
        use Command as C;
        let items = self.sidebar_items();
        // The keys on the rows' caps first: what is on screen is what works.
        let capped = self
            .place_keys()
            .into_iter()
            .find(|(next, _, target)| {
                *next == chord && items.iter().any(|i| i.target.as_ref() == Some(target))
            })
            .map(|(_, command, _)| command);
        if let Some(command) = capped {
            self.sidebar.walk = None;
            self.run(command, page, now);
            return;
        }
        let flags = WhenFlags {
            media_hovered: self.media_hovered(),
        };
        let stack = ContextStack::with(&[Context::Sidebar]);
        let command = match self
            .keymap
            .dispatch(&mut self.keys, &stack, flags, chord, now)
        {
            Dispatch::Match(command) => command,
            Dispatch::Pending { continuations, .. } => {
                self.which_rows = continuations.iter().map(crate::whichkey::Row::of).collect();
                self.which.rows_changed();
                return;
            }
            Dispatch::NoMatch => return,
        };
        let rows = items.len();
        let at = self.walk_row(&items).unwrap_or(0);
        let places_page = self.sidebar.page;
        let mut jump = |to: Jump| self.walk_to(&items, to.target(at, rows, places_page));
        match command {
            C::OverlayPrev => self.walk_to(&items, stepped(at, -1, rows)),
            C::OverlayNext => self.walk_to(&items, stepped(at, 1, rows)),
            C::OverlayPageUp => jump(Jump::Page(-1)),
            C::OverlayPageDown => jump(Jump::Page(1)),
            C::OverlayHalfPageUp => jump(Jump::HalfPage(-1)),
            C::OverlayHalfPageDown => jump(Jump::HalfPage(1)),
            C::OverlayTop => jump(Jump::Top),
            C::OverlayBottom => jump(Jump::Bottom),
            C::OverlaySubmit => {
                self.sidebar.walk = None;
                self.open_sidebar_row(at, now);
            }
            C::OverlayClose | C::Escape => self.sidebar.walk = None,
            // What works everywhere: help, the palette, the preview's keys.
            other => self.run(other, page, now),
        }
    }

    /// The arrows are back in the list once the hand is on the mouse, or
    /// something has opened over the panes.
    pub(super) fn settle_walk(&mut self, pressed: bool) {
        if pressed
            || self.prompt.is_some()
            || self.menu.is_some()
            || self.help.is_some()
            || self.overlay_open()
            || self.dividers.collapsed(Side::Parent)
        {
            self.sidebar.walk = None;
        }
    }

    /// Scroll the column to the row the arrows have just gone to, if it is
    /// past an edge. Whether it had to.
    pub(super) fn reveal_walk(
        &mut self,
        items: &[Item],
        geometry: &crate::sidebar::Geometry,
    ) -> bool {
        let row = self.walk_row(items).and_then(|at| geometry.rows.get(at));
        let (Some(row), Some(walk)) = (row, &mut self.sidebar.walk) else {
            return false;
        };
        if !std::mem::take(&mut walk.reveal) {
            return false;
        }
        let above = geometry.content.top() - row.rect.top();
        let below = row.rect.bottom() - geometry.content.bottom();
        let by = if above > 0.0 { -above } else { below.max(0.0) };
        self.sidebar.scroll = (self.sidebar.scroll + by).clamp(0.0, geometry.travel);
        by != 0.0
    }

    /// Every key under `g` that goes to a place: the key, what it runs, and
    /// where that goes.
    fn place_keys(&self) -> Vec<(Chord, Command, PathBuf)> {
        let prefix = [Chord::plain(Key::Char('g'))];
        self.keymap
            .continuations(&ContextStack::browser(), WhenFlags::NONE, &prefix)
            .into_iter()
            .filter(|key| key.rest.is_empty())
            .filter_map(|key| Some((key.next, key.command, self.goes_to(key.command)?)))
            .collect()
    }

    /// The place a command goes to, for one that goes to a place.
    fn goes_to(&self, command: Command) -> Option<PathBuf> {
        match command {
            Command::Goto(slot) => {
                let row = self.places.table().get(slot as usize)?;
                Some(PathBuf::from(row.expanded_path()))
            }
            Command::OpenTrash => Some(PathBuf::from(crate::trashview::URL)),
            _ => None,
        }
    }

    /// The key on each row, and how much of it shows: with the which-key card
    /// for a chord half pressed, by the card's own delay and fade, and all the
    /// while the arrows are in the column, where the key works by itself.
    pub(super) fn sidebar_keys(&self, items: &[Item], now: Instant) -> (Vec<Option<String>>, f32) {
        let (keys, alpha): (Vec<(String, PathBuf)>, f32) = if self.walking() {
            let keys = self.place_keys().into_iter();
            (keys.map(|(next, _, to)| (next.label(), to)).collect(), 1.0)
        } else if self.which.visible(now) {
            let rows = self.which_rows.iter();
            let keys = rows.filter_map(|row| Some((row.keys.clone(), self.goes_to(row.command)?)));
            (keys.collect(), self.which.alpha(now))
        } else {
            return (Vec::new(), 0.0);
        };
        let key = |item: &Item| {
            let to = item.target.as_ref()?;
            keys.iter()
                .find(|(_, place)| place == to)
                .map(|(key, _)| key.clone())
        };
        (items.iter().map(key).collect(), alpha)
    }

    /// The View menu's "Parent folder in the sidebar": the one or the other,
    /// and the pane open to show it.
    pub(super) fn toggle_sidebar(&mut self, now: Instant) {
        self.mgr.sidebar = self.mgr.sidebar.toggled();
        let mut choices = self.state.choices();
        choices.sidebar = Some(self.mgr.sidebar);
        self.state.set_choices(choices);
        self.state_changed(now);
        if self.dividers.collapsed(Side::Parent) {
            self.toggle_pane(Side::Parent, now);
        }
    }

    /// `F5`: read again what is on screen, and look again for the folders and
    /// drives beside it.
    pub(super) fn refresh_shown(&mut self, now: Instant) {
        self.sidebar.folders = df_core::path::user_folders();
        self.refresh_all(now);
        self.refresh_mounts();
    }

    /// Ask for the drives, once there is a first listing on screen for them to
    /// stand beside: they are the one part of the column that needs a worker,
    /// and nothing about the first frame waits for one.
    pub(super) fn tick_sidebar(&mut self) {
        if self.sidebar.listen
            && !self.sidebar.asked
            && self.logged_first_frame
            && self.shows_places()
            && !self.dividers.collapsed(Side::Parent)
        {
            self.sidebar.asked = true;
            self.udisks().ask(Request::List);
        }
    }

    /// The rows, top to bottom.
    pub(super) fn sidebar_items(&self) -> Vec<Item> {
        let mut items: Vec<Item> = Vec::new();
        let row = |section, kind, label: String, target: PathBuf| Item {
            section,
            kind,
            label,
            target: Some(target),
            device: None,
            eject: false,
            busy: None,
        };
        let home = home();
        if let Some(home) = &home {
            items.push(row(Section::Home, Kind::Home, "Home".into(), home.clone()));
        }
        for (which, path) in &self.sidebar.folders {
            items.push(row(
                Section::Home,
                Kind::User(*which),
                which.name().to_string(),
                path.clone(),
            ));
        }
        items.push(row(
            Section::Home,
            Kind::Trash,
            "Trash".to_string(),
            PathBuf::from(crate::trashview::URL),
        ));
        for place in self.places_pool() {
            let listed = items
                .iter()
                .any(|item| item.target.as_deref() == Some(place.target.as_path()));
            if listed || place.fallback || !(place.pinned || self.sidebar.goto_chosen) {
                continue;
            }
            let kind = if place.remote() {
                Kind::Server
            } else {
                Kind::Folder
            };
            let label = place.title(home.as_deref());
            items.push(row(Section::Pinned, kind, label, place.target));
        }
        let in_flight = self.in_flight();
        let busy = |id: &str| {
            in_flight
                .as_ref()
                .filter(|(row, _)| row == id)
                .map(|(_, doing)| *doing)
        };
        for device in self.sidebar.devices.iter().filter(|d| worth_listing(d)) {
            items.push(Item {
                section: Section::Drives,
                kind: Kind::Drive {
                    removable: device.removable,
                },
                label: device.label.clone(),
                target: device.mount.clone(),
                device: Some(device.object.clone()),
                eject: device.is_mounted() && (device.removable || device.ejectable),
                busy: busy(&device.object),
            });
        }
        for phone in &self.sidebar.phones {
            items.push(Item {
                section: Section::Drives,
                kind: match phone.protocol {
                    Protocol::Gphoto2 => Kind::Camera,
                    Protocol::Mtp => Kind::Phone,
                },
                label: phone.name.clone(),
                target: phone.mount.clone(),
                device: Some(phone.root.clone()),
                eject: phone.is_mounted(),
                busy: busy(&phone.root),
            });
        }
        for share in &self.sidebar.shares {
            items.push(Item {
                section: Section::Drives,
                kind: Kind::Share,
                label: share.label.clone(),
                target: Some(share.path.clone()),
                device: Some(share.url.clone()),
                eject: true,
                busy: busy(&share.url),
            });
        }
        items
    }

    /// Which row is the folder on screen. A search's hits and an archive's
    /// inside share their path with a folder and are not it.
    pub(super) fn sidebar_here(&self, items: &[Item]) -> Option<usize> {
        let tab = self.tab();
        if tab.hits.is_some() || tab.archive.is_some() {
            return None;
        }
        let here = if tab.trash.is_some() {
            Path::new(crate::trashview::URL)
        } else {
            tab.cwd.path()
        };
        items
            .iter()
            .position(|item| item.target.as_deref() == Some(here))
    }

    /// A click on a row: there, or for a drive that is not mounted, mounted
    /// and then there.
    pub(super) fn open_sidebar_row(&mut self, index: usize, now: Instant) {
        let items = self.sidebar_items();
        let Some(item) = items.get(index) else { return };
        if item.busy.is_some() {
            return;
        }
        if let Some(target) = &item.target {
            if self.sidebar_here(&items) != Some(index) {
                self.jump_to(target.clone(), now);
            }
            return;
        }
        let Some(id) = &item.device else { return };
        self.sidebar.going = Some(id.clone());
        if let Some(phone) = self.sidebar.phones.iter().find(|p| p.root == *id) {
            self.mount_phone(phone.clone());
        } else if let Some(device) = self.sidebar.devices.iter().find(|d| d.object == *id) {
            self.mount_device(device.clone());
        }
    }

    /// The eject button: safe to pull out, or the share let go of.
    pub(super) fn eject_sidebar_row(&mut self, index: usize) {
        let items = self.sidebar_items();
        let Some(item) = items.get(index).filter(|item| item.busy.is_none()) else {
            return;
        };
        let Some(id) = item.device.clone() else {
            return;
        };
        let request = match self.sidebar.devices.iter().find(|d| d.object == id) {
            Some(device) => match device.drive.clone().filter(|_| device.ejectable) {
                Some(drive) => Request::Eject { object: id, drive },
                None => Request::Unmount(id),
            },
            None => Request::GioUnmount(id),
        };
        self.act(request);
    }

    /// The drive under `id` is mounted at `path`: gone to, if that is what
    /// the click that mounted it asked. Not when the hand has moved on to a
    /// card or a prompt since, which are about the folder they opened over.
    pub(super) fn sidebar_mounted(&mut self, id: &str, path: &Path, now: Instant) -> bool {
        if self.sidebar.going.as_deref() != Some(id) {
            return false;
        }
        self.sidebar.going = None;
        if self.prompt.is_some() || self.overlay_open() {
            return false;
        }
        self.jump_to(path.to_path_buf(), now);
        true
    }

    /// Where a drop on row `index` goes, or `None` where nothing can: a drive
    /// that is not mounted, and the trash for what is already in it or was
    /// never on a disk with one.
    pub(super) fn sidebar_drop(&self, index: usize) -> Option<PathBuf> {
        let item = self.sidebar_items().into_iter().nth(index)?;
        if item.kind == Kind::Trash {
            let tab = self.tab();
            if tab.trash.is_some() || tab.archive.is_some() || tab.remote.is_some() {
                return None;
            }
        }
        item.target
    }
}
