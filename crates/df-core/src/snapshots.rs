//! The snapshots the machine already keeps, read as earlier versions of the
//! folder you are in (`plans/snapshots/README.md`).
//!
//! ## Two facts per backend, everything else once
//!
//! ZFS, snapper, Timeshift and a folder of dated copies look nothing alike from
//! the outside, but each one comes down to the same two facts:
//!
//! - **which snapshots hold a path**: a list of [`Snapshot`]s, each a folder
//!   (`root`) that is the snapshot's copy of some live folder (`live_root`), with
//!   when it was taken and what it was called; and
//! - **where a live path is inside one**: a prefix swap,
//!   [`Snapshot::path_of`], and its inverse [`Snapshot::live_of`] for a restore.
//!
//! The questions a person asks — what used to be in this folder
//! ([`deleted_in`]), what did this file look like before ([`versions_of`]),
//! what is different between then and now ([`compare`]) — are answered once,
//! here, against those facts, and know nothing about ZFS. A backend is the only
//! place a snapshot system is named: the probes in this module read each one's
//! folder layout, and `platform::snapshots` decides which probes a target runs.
//!
//! ## Found by walking up, not by asking
//!
//! Every backend leaves a folder you can recognise: ZFS answers
//! `.zfs/snapshot/` at a dataset's root, snapper keeps `.snapshots/<n>/` at a
//! subvolume's, Timeshift writes `timeshift/snapshots/` at a device's. So
//! [`walk`] stats a few names at each ancestor of the folder, and reads the
//! Timeshift folders of the mounted devices it is handed. No daemon is asked:
//! snapper's would want its own D-Bus permission and would never find ZFS. The
//! one process this module runs is `snapper --csvout list-configs`, and only to
//! name the config in the sentence that says how to unlock unreadable snapshots.
//!
//! ## Directory reads only
//!
//! The queries read the folder's copy in each snapshot (`read_dir`, `stat`),
//! never the whole snapshot. Sixty hourly snapshots of one folder is sixty
//! `read_dir` calls: milliseconds. A whole-filesystem diff (`snapper status`)
//! is what the per-folder shape exists to avoid — thirty seconds over a large
//! home folder for a two-hour window.
//!
//! Nothing here writes to a snapshot. A restore is the app's paste from a
//! snapshot path into [`Snapshot::live_of`] of it.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Which snapshot system made a [`Snapshot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// `<dataset>/.zfs/snapshot/<name>/`.
    Zfs,
    /// `<subvolume>/.snapshots/<n>/snapshot/`, with `<n>/info.xml`.
    Snapper,
    /// `<device>/timeshift/snapshots/<date>/localhost/` (rsync mode), or
    /// `<device>/timeshift-btrfs/snapshots/<date>/@` and `@home`.
    Timeshift,
}

impl Source {
    /// The name a person knows it by.
    pub fn name(self) -> &'static str {
        match self {
            Source::Zfs => "ZFS",
            Source::Snapper => "snapper",
            Source::Timeshift => "Timeshift",
        }
    }
}

/// One snapshot that holds a folder: `root` is its copy of `live_root`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub source: Source,
    /// When it was taken.
    pub taken: SystemTime,
    /// What it was called: snapper's description, the ZFS snapshot name,
    /// Timeshift's comment.
    pub label: String,
    /// Its own name for itself: snapper's number, the ZFS or Timeshift name.
    pub id: String,
    /// The snapshot's copy of `live_root`.
    pub root: PathBuf,
    /// The live folder `root` is a copy of.
    pub live_root: PathBuf,
}

impl Snapshot {
    /// Where `live` is inside this snapshot, or `None` when it is not under
    /// the snapshot's live root (or names a `..` that would leave it).
    pub fn path_of(&self, live: &Path) -> Option<PathBuf> {
        let rel = live.strip_prefix(&self.live_root).ok()?;
        plain(rel).then(|| self.root.join(rel))
    }

    /// The live path a path inside this snapshot is a copy of — where a
    /// restore puts it back.
    pub fn live_of(&self, inside: &Path) -> Option<PathBuf> {
        let rel = inside.strip_prefix(&self.root).ok()?;
        plain(rel).then(|| self.live_root.join(rel))
    }

    /// Whether `path` is inside this snapshot.
    pub fn holds(&self, path: &Path) -> bool {
        path.starts_with(&self.root)
    }
}

/// A relative path that only names folders and files: no `..`, no root.
fn plain(rel: &Path) -> bool {
    rel.components().all(|c| matches!(c, Component::Normal(_)))
}

/// Snapshots that exist but this user may not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    pub source: Source,
    /// The folder they cover.
    pub at: PathBuf,
    /// The sentence that says how to read them, with the command where there
    /// is one.
    pub hint: String,
}

/// What [`walk`] found around a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub snapshots: Vec<Snapshot>,
    pub unreadable: Vec<Unreadable>,
}

/// What holds a folder's earlier versions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Coverage {
    /// Snapshots that hold it, newest first.
    Here(Vec<Snapshot>),
    /// Snapshots exist but this user may not read them.
    Unreadable(Unreadable),
    /// No snapshot system this target knows about holds it.
    Nothing,
}

/// The snapshots that hold `folder`, newest first — or why there are none.
/// Some readable snapshots beat any number of unreadable ones.
pub fn covering(folder: &Path) -> Coverage {
    let found = crate::platform::snapshots::find(folder);
    coverage_of(found)
}

/// Whether this target looks for snapshots at all, so a caller can tell "none
/// here" from "not on this platform".
pub fn supported() -> bool {
    crate::platform::snapshots::SUPPORTED
}

/// [`covering`] from what a walk found.
pub fn coverage_of(found: Found) -> Coverage {
    let Found {
        mut snapshots,
        unreadable,
    } = found;
    if snapshots.is_empty() {
        return match unreadable.into_iter().next() {
            Some(u) => Coverage::Unreadable(u),
            None => Coverage::Nothing,
        };
    }
    snapshots.sort_by(|a, b| b.taken.cmp(&a.taken).then_with(|| b.id.cmp(&a.id)));
    Coverage::Here(snapshots)
}

// ── Finding them ────────────────────────────────────────────────────────────

/// Look for snapshots around `folder`: ZFS and snapper at each ancestor up to
/// and including `stop` (the filesystem root when `None`), and Timeshift under
/// each of `devices` (the roots of mounted filesystems; Timeshift writes its
/// folder at a device's top).
pub fn walk(folder: &Path, stop: Option<&Path>, devices: &[PathBuf]) -> Found {
    let mut found = Found::default();
    for ancestor in folder.ancestors() {
        probe_zfs(ancestor, &mut found);
        probe_snapper(ancestor, &mut found);
        if stop == Some(ancestor) {
            break;
        }
    }
    let mut seen = HashSet::new();
    for device in devices {
        if seen.insert(device.clone()) {
            probe_timeshift(device, folder, &mut found);
        }
    }
    found
}

/// `<dataset>/.zfs/snapshot/<name>/`: every name a snapshot of `dataset`. The
/// `.zfs` folder is left out of listings but answers a `stat`, so this is
/// cheap anywhere that is not a dataset root.
fn probe_zfs(dataset: &Path, found: &mut Found) {
    let dir = dataset.join(".zfs").join("snapshot");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        if let Some(snapshot) = zfs_snapshot(dataset, entry.path()) {
            found.snapshots.push(snapshot);
        }
    }
}

/// The ZFS snapshot whose root is `root`, of `dataset`.
fn zfs_snapshot(dataset: &Path, root: PathBuf) -> Option<Snapshot> {
    if !root.is_dir() {
        return None;
    }
    let name = root.file_name()?.to_string_lossy().into_owned();
    let taken = date_in_name(&name).or_else(|| modified(&root))?;
    Some(Snapshot {
        source: Source::Zfs,
        taken,
        label: name.clone(),
        id: name,
        root,
        live_root: dataset.to_path_buf(),
    })
}

/// `<subvolume>/.snapshots/<n>/snapshot/`, described by `<n>/info.xml`. A
/// `.snapshots` that will not list is the usual case on a fresh install —
/// snapper keeps it root's until its config says otherwise — and becomes an
/// [`Unreadable`] that names the command.
fn probe_snapper(subvolume: &Path, found: &mut Found) {
    let dir = subvolume.join(".snapshots");
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            found.unreadable.push(Unreadable {
                source: Source::Snapper,
                at: subvolume.to_path_buf(),
                hint: snapper_hint(subvolume),
            });
            return;
        }
        Err(_) => return,
    };
    for entry in entries.flatten() {
        if let Some(snapshot) = snapper_snapshot(subvolume, &entry.path()) {
            found.snapshots.push(snapshot);
        }
    }
}

/// The snapper snapshot numbered by the folder `numbered`, of `subvolume`.
fn snapper_snapshot(subvolume: &Path, numbered: &Path) -> Option<Snapshot> {
    let id = numbered.file_name()?.to_string_lossy().into_owned();
    id.parse::<u64>().ok()?;
    let root = numbered.join("snapshot");
    if !root.is_dir() {
        return None;
    }
    let info = std::fs::read_to_string(numbered.join("info.xml")).unwrap_or_default();
    // snapper writes its dates in UTC.
    let taken = xml_field(&info, "date")
        .and_then(|d| utc_date(&d))
        .or_else(|| modified(&root))?;
    Some(Snapshot {
        source: Source::Snapper,
        taken,
        label: xml_field(&info, "description").unwrap_or_default(),
        id,
        root,
        live_root: subvolume.to_path_buf(),
    })
}

/// How to read snapper's snapshots of `subvolume`: its own switch for exactly
/// this, `ALLOW_USERS` with `SYNC_ACL`. The config is named when snapper is
/// there to ask; the user from the environment.
fn snapper_hint(subvolume: &Path) -> String {
    let config = snapper_config(subvolume).unwrap_or_else(|| "<config>".to_string());
    let user = std::env::var("USER").unwrap_or_else(|_| "$USER".to_string());
    format!(
        "snapper keeps these snapshots to root. To read them: sudo snapper -c {config} set-config ALLOW_USERS={user} SYNC_ACL=yes"
    )
}

fn snapper_config(subvolume: &Path) -> Option<String> {
    let out = std::process::Command::new("snapper")
        .args(["--csvout", "list-configs"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .skip(1)
        .find_map(|line| {
            let (config, subvol) = line.split_once(',')?;
            (Path::new(subvol.trim()) == subvolume).then(|| config.trim().to_string())
        })
}

/// Timeshift on `device`: rsync mode keeps the whole system under
/// `timeshift/snapshots/<date>/localhost/`; btrfs mode keeps subvolumes
/// `@` (`/`) and `@home` (`/home`) under `timeshift-btrfs/snapshots/<date>/`.
/// Only the snapshots whose live root holds `folder` are kept.
fn probe_timeshift(device: &Path, folder: &Path, found: &mut Found) {
    let layouts: [(&str, &[(&str, &str)]); 2] = [
        ("timeshift", &[("localhost", "/")]),
        ("timeshift-btrfs", &[("@home", "/home"), ("@", "/")]),
    ];
    for (top, subvols) in layouts {
        let dir = device.join(top).join("snapshots");
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                found.unreadable.push(Unreadable {
                    source: Source::Timeshift,
                    at: device.to_path_buf(),
                    hint: "Timeshift keeps these snapshots to root.".to_string(),
                });
                continue;
            }
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            // The deepest live root that holds the folder: `@home` for a
            // folder under /home, never both it and `@`.
            let pick = subvols
                .iter()
                .find(|(sub, live)| folder.starts_with(live) && entry.path().join(sub).is_dir());
            if let Some((sub, live)) = pick {
                if let Some(snapshot) = timeshift_snapshot(&entry.path(), sub, Path::new(live)) {
                    found.snapshots.push(snapshot);
                }
            }
        }
    }
}

/// The Timeshift snapshot in the dated folder `dated`, its copy of `live`
/// being `dated/<sub>`.
fn timeshift_snapshot(dated: &Path, sub: &str, live: &Path) -> Option<Snapshot> {
    let id = dated.file_name()?.to_string_lossy().into_owned();
    let taken = date_in_name(&id).or_else(|| modified(dated))?;
    let info = std::fs::read_to_string(dated.join("info.json")).unwrap_or_default();
    let label = json_string(&info, "comments")
        .filter(|c| !c.is_empty())
        .or_else(|| json_string(&info, "tags").map(|t| timeshift_tags(&t)))
        .unwrap_or_default();
    Some(Snapshot {
        source: Source::Timeshift,
        taken,
        label,
        id,
        root: dated.join(sub),
        live_root: live.to_path_buf(),
    })
}

/// The snapshot `path` is inside, recognised from the path alone — how a tab
/// that went into one by any door (the `g s` card, a bookmark, a typed path,
/// history) knows where it is, without anybody having to tell it.
///
/// `…/.snapshots/<n>/snapshot/…` (snapper), `…/.zfs/snapshot/<name>/…` (ZFS),
/// `…/timeshift/snapshots/<date>/localhost/…` and
/// `…/timeshift-btrfs/snapshots/<date>/@home/…` or `/@/…` (Timeshift).
pub fn containing(path: &Path) -> Option<Snapshot> {
    let named = |p: Option<&Path>, name: &str| p.and_then(Path::file_name) == Some(name.as_ref());
    for root in path.ancestors() {
        let Some(parent) = root.parent() else { break };
        let name = root.file_name()?.to_str()?;
        let grand = parent.parent();
        // snapper: <subvolume>/.snapshots/<n>/snapshot
        if name == "snapshot" && named(grand, ".snapshots") {
            let subvolume = grand.and_then(Path::parent)?;
            return snapper_snapshot(subvolume, parent);
        }
        // ZFS: <dataset>/.zfs/snapshot/<name>
        if named(Some(parent), "snapshot") && named(grand, ".zfs") {
            let dataset = grand.and_then(Path::parent)?;
            return zfs_snapshot(dataset, root.to_path_buf());
        }
        // Timeshift: <device>/timeshift/snapshots/<date>/localhost, or
        // <device>/timeshift-btrfs/snapshots/<date>/@ and @home.
        let tops = grand.and_then(Path::parent);
        if named(grand, "snapshots") {
            let live = match name {
                "localhost" if named(tops, "timeshift") => Some("/"),
                "@" if named(tops, "timeshift-btrfs") => Some("/"),
                "@home" if named(tops, "timeshift-btrfs") => Some("/home"),
                _ => None,
            };
            if let Some(live) = live {
                return timeshift_snapshot(parent, name, Path::new(live));
            }
        }
    }
    None
}

/// Timeshift's tag letters, as words.
fn timeshift_tags(tags: &str) -> String {
    tags.split_whitespace()
        .map(|t| match t {
            "O" => "on demand",
            "B" => "boot",
            "H" => "hourly",
            "D" => "daily",
            "W" => "weekly",
            "M" => "monthly",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// `<name>text</name>`, unescaped — snapper's info.xml is flat and tiny.
fn xml_field(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find(&format!("</{name}>"))?;
    Some(
        xml[start..end]
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&"),
    )
}

/// `"key": "value"` from a flat JSON object (Timeshift's info.json), the
/// common escapes undone.
fn json_string(json: &str, key: &str) -> Option<String> {
    let at = json.find(&format!("\"{key}\""))?;
    let rest = &json[at + key.len() + 2..];
    let rest = &rest[rest.find(':')? + 1..];
    let rest = &rest[rest.find('"')? + 1..];
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

// ── Dates ───────────────────────────────────────────────────────────────────

/// snapper's `YYYY-MM-DD HH:MM:SS`, which it writes in UTC.
pub fn utc_date(text: &str) -> Option<SystemTime> {
    let civil = civil_at(text.trim(), 0)?;
    from_epoch(utc_seconds(civil))
}

/// The date and time people put in snapshot names, read as local time:
/// `2026-11-05_13-00-01` (Timeshift), `autosnap_2026-11-05_13:00:01_hourly`
/// (sanoid), `zfs-auto-snap_hourly-2026-11-05-1300`, `home.20261105T1300`
/// (btrbk). The first year from 1970 to 2199 that a month and a day follow is
/// the date; a time after it is optional.
pub fn date_in_name(name: &str) -> Option<SystemTime> {
    let bytes = name.as_bytes();
    (0..bytes.len()).find_map(|i| {
        let civil = civil_at(name, i)?;
        let utc = utc_seconds(civil);
        // The local wall clock: the offset at that moment, from the platform.
        let offset = crate::platform::time::local_civil(utc)
            .map(|local| {
                utc_seconds((
                    i64::from(local.year),
                    local.month,
                    local.day,
                    local.hour,
                    local.minute,
                    local.second,
                )) - utc
            })
            .unwrap_or(0);
        from_epoch(utc - offset)
    })
}

type CivilTime = (i64, u32, u32, u32, u32, u32);

/// A date (and maybe a time) starting at byte `at` of `text`. Separators
/// between the parts are any one of `-_.:T ` or none at all.
fn civil_at(text: &str, at: usize) -> Option<CivilTime> {
    let bytes = text.as_bytes();
    if at > 0 && bytes[at - 1].is_ascii_digit() {
        return None;
    }
    let mut i = at;
    let number = |digits: usize, i: &mut usize, sep: bool| -> Option<u32> {
        if sep && *i < bytes.len() && b"-_.:T ".contains(&bytes[*i]) {
            *i += 1;
        }
        let part = bytes.get(*i..*i + digits)?;
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        *i += digits;
        std::str::from_utf8(part).ok()?.parse().ok()
    };
    let year = number(4, &mut i, false)?;
    let month = number(2, &mut i, true)?;
    let day = number(2, &mut i, true)?;
    if !(1970..2200).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut clock = i;
    let (hour, minute, second) = match (number(2, &mut clock, true), number(2, &mut clock, true)) {
        (Some(h), Some(m)) if h < 24 && m < 60 => {
            let s = number(2, &mut clock, true).filter(|s| *s < 61).unwrap_or(0);
            (h, m, s)
        }
        _ => (0, 0, 0),
    };
    Some((i64::from(year), month, day, hour, minute, second))
}

fn utc_seconds((year, month, day, hour, minute, second): CivilTime) -> i64 {
    days_from_civil(year, month, day) * 86_400
        + i64::from(hour) * 3_600
        + i64::from(minute) * 60
        + i64::from(second)
}

/// Howard Hinnant's `days_from_civil`, as in `archive/zip.rs` and the trash.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn from_epoch(secs: i64) -> Option<SystemTime> {
    let secs = u64::try_from(secs).ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

// ── The questions ───────────────────────────────────────────────────────────

/// A name a snapshot has in a folder that the folder does not have now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gone {
    pub name: OsString,
    pub dir: bool,
    /// The newest snapshot that still has it.
    pub last_seen: Snapshot,
    /// It, inside that snapshot.
    pub path: PathBuf,
}

/// The names that are in some snapshot's copy of `folder` but not in `folder`
/// now, each with the newest snapshot that still has it. `snapshots` newest
/// first, as [`covering`] returns them; the answer keeps that order (the most
/// recently deleted first), names within a snapshot sorted.
pub fn deleted_in(folder: &Path, snapshots: &[Snapshot]) -> Vec<Gone> {
    let live = names_in(folder);
    let mut seen: HashSet<OsString> = HashSet::new();
    let mut gone = Vec::new();
    for snapshot in snapshots {
        let Some(copy) = snapshot.path_of(folder) else {
            continue;
        };
        let Ok(entries) = std::fs::read_dir(&copy) else {
            continue;
        };
        let mut here: Vec<Gone> = entries
            .flatten()
            .filter(|e| !live.contains(&e.file_name()) && !seen.contains(&e.file_name()))
            .map(|e| Gone {
                name: e.file_name(),
                dir: e.file_type().map(|t| t.is_dir()).unwrap_or(false),
                last_seen: snapshot.clone(),
                path: e.path(),
            })
            .collect();
        here.sort_by(|a, b| a.name.cmp(&b.name));
        seen.extend(here.iter().map(|g| g.name.clone()));
        gone.extend(here);
    }
    gone
}

fn names_in(folder: &Path) -> HashSet<OsString> {
    std::fs::read_dir(folder)
        .map(|entries| entries.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default()
}

/// One earlier version of a file or folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    /// The newest snapshot that holds this version.
    pub snapshot: Snapshot,
    /// It, inside that snapshot.
    pub path: PathBuf,
    pub dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// The versions of `path` the snapshots hold that differ from it now, newest
/// first. A run of snapshots holding the same version (same kind, size and
/// modification time) is one [`Version`], the newest snapshot of the run.
pub fn versions_of(path: &Path, snapshots: &[Snapshot]) -> Vec<Version> {
    let fingerprint = |p: &Path| {
        let meta = std::fs::symlink_metadata(p).ok()?;
        Some((meta.is_dir(), meta.len(), meta.modified().ok()))
    };
    let mut last = fingerprint(path);
    let mut versions = Vec::new();
    for snapshot in snapshots {
        let Some(copy) = snapshot.path_of(path) else {
            continue;
        };
        let Some(print) = fingerprint(&copy) else {
            continue;
        };
        if Some(print) == last {
            continue;
        }
        last = Some(print);
        let (dir, size, modified) = print;
        versions.push(Version {
            snapshot: snapshot.clone(),
            path: copy,
            dir,
            size,
            modified,
        });
    }
    versions
}

/// How a snapshot's copy of a folder differs from the folder now, by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Comparison {
    /// In the snapshot, not here now.
    pub deleted: Vec<OsString>,
    /// In both, different (kind, size or modification time).
    pub changed: Vec<OsString>,
    /// Here now, not in the snapshot.
    pub added: Vec<OsString>,
}

impl Comparison {
    /// Whether nothing differs.
    pub fn same(&self) -> bool {
        self.deleted.is_empty() && self.changed.is_empty() && self.added.is_empty()
    }
}

/// `folder` now against `snapshot`'s copy of it; `None` when the snapshot
/// does not hold the folder at all. Each list sorted. A folder's own contents
/// changing does not count it as changed: only what `stat` says about it.
pub fn compare(folder: &Path, snapshot: &Snapshot) -> Option<Comparison> {
    let copy = snapshot.path_of(folder)?;
    let then = stats_in(&copy)?;
    let now = stats_in(folder).unwrap_or_default();
    let mut out = Comparison::default();
    for (name, print) in &then {
        match now.get(name) {
            None => out.deleted.push(name.clone()),
            Some(current) if !print.0 && current != print => out.changed.push(name.clone()),
            Some(current) if print.0 != current.0 => out.changed.push(name.clone()),
            Some(_) => {}
        }
    }
    out.added = now
        .keys()
        .filter(|n| !then.contains_key(*n))
        .cloned()
        .collect();
    out.deleted.sort();
    out.changed.sort();
    out.added.sort();
    Some(out)
}

type Print = (bool, u64, Option<SystemTime>);

fn stats_in(folder: &Path) -> Option<HashMap<OsString, Print>> {
    let entries = std::fs::read_dir(folder).ok()?;
    Some(
        entries
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                Some((
                    e.file_name(),
                    (meta.is_dir(), meta.len(), meta.modified().ok()),
                ))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests;
