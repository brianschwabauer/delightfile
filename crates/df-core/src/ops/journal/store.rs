//! The journal on disk: one undo history for every delightfile process.
//!
//! A [`Journal`] made with [`Journal::shared`] keeps its two stacks in a file
//! as well as in memory, so a delightfile window and `delightfile op` (the
//! headless verbs the desktop launcher calls) share one history: `u` in a
//! window that has been open for an hour takes back the launcher's trash from
//! a minute ago, and `delightfile op undo` takes back the window's rename.
//!
//! ## The rule that makes two writers safe
//!
//! Every step that changes the stacks — [`Journal::record`], `undo`, `redo`,
//! `finish_redo`, `clear` — runs with an exclusive lock on a file beside the
//! journal, and **reads the file again under that lock before it does
//! anything**. So the step acts on the newest history anywhere, never on a
//! copy this process loaded a while ago, and nothing another process wrote in
//! between is lost when this one saves. The checks every undo and redo already
//! make ([`Fingerprint`], [`CopyManifest`]) still stand between a stale
//! picture of the world and the disk: undo stays global and linear, and an
//! entry whose world has moved on is refused, wherever it was recorded.
//!
//! Reading without changing anything (the history panel, the `u` hint) uses
//! the copy in memory; [`Journal::refresh`] brings it up to date when the
//! file has changed, for a caller that wants to show the newest.
//!
//! ## The format
//!
//! JSON lines, written with the crate's own codec ([`crate::vfs::json`]): the
//! undo stack oldest first, then the redo stack oldest first, one entry per
//! line, each carrying the format version `v`. Written to a temporary file and
//! renamed over the old one, so a reader sees one whole history or the other.
//!
//! - A line that does not parse is skipped and logged, never fatal: losing one
//!   step of undo is better than losing all of it, or refusing to start.
//! - A line from a newer format than [`FORMAT`] is skipped too, and makes this
//!   journal **read-only**: an older binary that rewrote the file would drop
//!   every entry it could not read.
//! - Paths are strings when they are UTF-8 and `{"bytes": "<hex>"}` when they
//!   are not, so a file whose name is not text keeps its undo.
//! - Times are wall-clock (`SystemTime`): an `Instant` means nothing to
//!   another process. In memory the stacks keep `Instant`s, converted at the
//!   edge.
//!
//! A redo whose copy is still running ([`RedoCopy`]) is not written down. It
//! belongs to the process running the copy, and it lands on the undo stack —
//! through this same locked path — when the copy is over.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::vfs::json::Json;
use crate::{DfError, Result};

use super::{
    CopyManifest, CopySource, CreatedLink, FileKind, Fingerprint, Journal, MovedPath, OpRecord,
    Stamped, TagChange, TrashedItem, Undone,
};
use crate::ops::mode::ModeChange;

/// The version every line is written with. Bump it when a line's shape
/// changes in a way an older reader would misread.
pub const FORMAT: i64 = 1;

/// Where the shared journal lives: `delightfile/journal` in the platform's
/// state directory, beside the state store. `None` without one, in which case
/// the journal is this process's alone, as it always was.
pub fn default_path() -> Option<PathBuf> {
    crate::platform::dirs::state_dir().map(|dir| dir.join("delightfile").join("journal"))
}

/// The file behind a shared journal, and what this process last saw of it.
#[derive(Debug, Clone)]
pub(super) struct Store {
    path: PathBuf,
    /// Size and modification time when this process last read or wrote the
    /// file: [`Journal::refresh`] reads again only when they have moved.
    seen: Option<(u64, Option<SystemTime>)>,
    /// A line from a newer format was found: never write, or it is lost.
    read_only: bool,
}

/// The exclusive lock, held until dropped.
struct Locked {
    _file: File,
}

impl Store {
    fn lock_path(&self) -> PathBuf {
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(".lock");
        self.path.with_file_name(name)
    }

    fn lock(&self) -> Result<Locked> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| DfError::io(parent, e))?;
        }
        let path = self.lock_path();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| DfError::io(&path, e))?;
        file.lock().map_err(|e| DfError::io(&path, e))?;
        Ok(Locked { _file: file })
    }

    fn stamp(&self) -> Option<(u64, Option<SystemTime>)> {
        std::fs::metadata(&self.path)
            .ok()
            .map(|meta| (meta.len(), meta.modified().ok()))
    }

    /// Read the file into `journal`'s stacks, replacing them. A missing file
    /// is an empty history.
    fn load(&mut self, journal: &mut Journal) {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                log::warn!("journal: could not read {}: {e}", self.path.display());
                return;
            }
        };
        self.seen = self.stamp();
        let decoded = decode(&text, &self.path);
        self.read_only |= decoded.newer;
        let now_wall = SystemTime::now();
        let now = Instant::now();
        let to_instant = |at: SystemTime| -> Instant {
            match now_wall.duration_since(at) {
                Ok(ago) => now.checked_sub(ago).unwrap_or(now),
                Err(_) => now,
            }
        };
        journal.entries = decoded
            .undo
            .into_iter()
            .map(|(at, item)| Stamped {
                item,
                at: to_instant(at),
            })
            .collect();
        journal.undone = decoded
            .redo
            .into_iter()
            .map(|(at, item)| Stamped {
                item,
                at: to_instant(at),
            })
            .collect();
        trim(&mut journal.entries, journal.depth);
        trim(&mut journal.undone, journal.depth);
    }

    /// Write `journal`'s stacks out whole: a temporary file, then a rename.
    fn save(&mut self, journal: &Journal) -> Result<()> {
        if self.read_only {
            return Ok(());
        }
        let now_wall = SystemTime::now();
        let now = Instant::now();
        let to_wall = |at: Instant| -> SystemTime {
            now_wall
                .checked_sub(now.saturating_duration_since(at))
                .unwrap_or(now_wall)
        };
        let mut text = String::new();
        for entry in &journal.entries {
            text.push_str(&line("undo", to_wall(entry.at), &entry.item, &[]).to_string());
            text.push('\n');
        }
        for entry in &journal.undone {
            let line = line(
                "redo",
                to_wall(entry.at),
                &entry.item.record,
                &entry.item.restored,
            );
            text.push_str(&line.to_string());
            text.push('\n');
        }
        let mut tmp_name = self.path.file_name().unwrap_or_default().to_os_string();
        tmp_name.push(".tmp");
        let tmp = self.path.with_file_name(tmp_name);
        let mut file = File::create(&tmp).map_err(|e| DfError::io(&tmp, e))?;
        file.write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| DfError::io(&tmp, e))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| DfError::io(&self.path, e))?;
        self.seen = self.stamp();
        Ok(())
    }
}

fn trim<T>(stack: &mut VecDeque<T>, depth: usize) {
    while stack.len() > depth {
        stack.pop_front();
    }
}

impl Journal {
    /// A journal kept in `path` as well as in memory, shared with every other
    /// process that opens the same file (see the module header). Loaded at
    /// once; an unreadable file is an empty history and a warning.
    pub fn shared(path: impl Into<PathBuf>) -> Journal {
        let mut journal = Journal::default();
        let mut store = Store {
            path: path.into(),
            seen: None,
            read_only: false,
        };
        store.load(&mut journal);
        journal.store = Some(store);
        journal
    }

    /// [`Journal::shared`] at [`default_path`], or a journal of this process's
    /// own when there is no state directory to keep it in.
    pub fn shared_default() -> Journal {
        match default_path() {
            Some(path) => Journal::shared(path),
            None => Journal::default(),
        }
    }

    /// The file behind this journal, when it is shared.
    pub fn file(&self) -> Option<&Path> {
        self.store.as_ref().map(|store| store.path.as_path())
    }

    /// Bring the in-memory stacks up to date with the file, if another
    /// process has written it since this one last read or wrote it. Cheap
    /// when nothing changed (one `stat`); true when the stacks were reloaded.
    /// A journal of this process's own never changes underneath it.
    pub fn refresh(&mut self) -> bool {
        let Some(mut store) = self.store.take() else {
            return false;
        };
        let changed = store.stamp() != store.seen;
        if changed {
            match store.lock() {
                Ok(_held) => store.load(self),
                Err(e) => log::warn!("journal: {e}"),
            }
        }
        self.store = Some(store);
        changed
    }

    /// Run `step` on the newest history: under the file's lock, after reading
    /// it again, and saving what `step` left before the lock is let go. A
    /// journal that is not shared just runs it.
    ///
    /// If the lock cannot be had (an unwritable state directory), the step
    /// still runs, on the copy in memory, and the file is left alone: undo
    /// keeps working for this process, as it did before the journal was
    /// shared, and the failure is logged.
    pub(super) fn locked<R>(&mut self, step: impl FnOnce(&mut Journal) -> R) -> R {
        let Some(mut store) = self.store.take() else {
            return step(self);
        };
        let held = match store.lock() {
            Ok(held) => Some(held),
            Err(e) => {
                log::warn!("journal: {e}; this step is not shared");
                None
            }
        };
        if held.is_some() {
            store.load(self);
        }
        let result = step(self);
        if held.is_some() {
            if let Err(e) = store.save(self) {
                log::warn!("journal: could not save: {e}");
            }
        }
        drop(held);
        self.store = Some(store);
        result
    }
}

// ------------------------------------------------------------------ decoding

struct Decoded {
    undo: Vec<(SystemTime, OpRecord)>,
    redo: Vec<(SystemTime, Undone)>,
    /// Some line was from a newer format.
    newer: bool,
}

fn decode(text: &str, path: &Path) -> Decoded {
    let mut out = Decoded {
        undo: Vec::new(),
        redo: Vec::new(),
        newer: false,
    };
    for (n, raw) in text.lines().enumerate() {
        if raw.trim().is_empty() {
            continue;
        }
        let parsed = Json::parse(raw)
            .map_err(|e| e.to_string())
            .and_then(|json| {
                let v = json.get("v").and_then(Json::as_i64).unwrap_or(0);
                if v > FORMAT {
                    return Ok(None);
                }
                entry(&json).map(Some)
            });
        match parsed {
            Ok(Some((stack, at, undone))) => {
                if stack == "redo" {
                    out.redo.push((at, undone));
                } else {
                    out.undo.push((at, undone.record));
                }
            }
            Ok(None) => {
                out.newer = true;
                log::warn!(
                    "journal: {} line {} is from a newer delightfile; this one will not write the journal",
                    path.display(),
                    n + 1
                );
            }
            Err(e) => log::warn!("journal: {} line {} skipped: {e}", path.display(), n + 1),
        }
    }
    out
}

type Decode<T> = std::result::Result<T, String>;

fn field<'a>(json: &'a Json, key: &str) -> Decode<&'a Json> {
    json.get(key).ok_or_else(|| format!("no `{key}`"))
}

fn text(json: &Json, key: &str) -> Decode<String> {
    field(json, key)?
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("`{key}` is not a string"))
}

fn array<'a>(json: &'a Json, key: &str) -> Decode<&'a [Json]> {
    field(json, key)?
        .as_array()
        .ok_or_else(|| format!("`{key}` is not an array"))
}

fn whole(json: &Json, key: &str) -> Decode<u64> {
    let value = field(json, key)?;
    if let Some(s) = value.as_str() {
        return s.parse().map_err(|_| format!("`{key}` is not a number"));
    }
    value
        .as_i64()
        .and_then(|n| u64::try_from(n).ok())
        .ok_or_else(|| format!("`{key}` is not a whole number"))
}

fn opt<'a>(json: &'a Json, key: &str) -> Option<&'a Json> {
    json.get(key).filter(|value| !value.is_null())
}

fn entry(json: &Json) -> Decode<(String, SystemTime, Undone)> {
    let stack = text(json, "stack")?;
    let at = time(field(json, "at")?)?;
    let record = record(field(json, "op")?)?;
    let restored = match json.get("restored").and_then(Json::as_array) {
        Some(list) => list
            .iter()
            .map(|pair| {
                Ok((
                    path(field(pair, "path")?)?,
                    fingerprint(field(pair, "fp")?)?,
                ))
            })
            .collect::<Decode<Vec<_>>>()?,
        None => Vec::new(),
    };
    Ok((stack, at, Undone { record, restored }))
}

fn path(json: &Json) -> Decode<PathBuf> {
    Ok(PathBuf::from(os(json)?))
}

fn os(json: &Json) -> Decode<std::ffi::OsString> {
    if let Some(s) = json.as_str() {
        return Ok(s.into());
    }
    let hex = json
        .get("bytes")
        .and_then(Json::as_str)
        .ok_or("a path is neither a string nor bytes")?;
    if hex.len() % 2 != 0 {
        return Err("odd-length bytes".to_string());
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
        .collect::<std::result::Result<Vec<u8>, _>>()
        .map_err(|_| "bad hex in bytes")?;
    crate::platform::os::from_bytes(&bytes).map_err(|e| e.to_string())
}

fn time(json: &Json) -> Decode<SystemTime> {
    let secs = field(json, "s")?.as_i64().ok_or("`s` is not a number")?;
    let nanos = field(json, "n")?.as_i64().ok_or("`n` is not a number")?;
    let nanos = u32::try_from(nanos).map_err(|_| "`n` is out of range")?;
    let base = if secs >= 0 {
        UNIX_EPOCH.checked_add(Duration::from_secs(secs.unsigned_abs()))
    } else {
        UNIX_EPOCH.checked_sub(Duration::from_secs(secs.unsigned_abs()))
    };
    base.and_then(|t| t.checked_add(Duration::from_nanos(u64::from(nanos))))
        .ok_or_else(|| "a time out of range".to_string())
}

fn fingerprint(json: &Json) -> Decode<Fingerprint> {
    let kind = match text(json, "kind")?.as_str() {
        "file" => FileKind::File,
        "dir" => FileKind::Dir,
        "symlink" => FileKind::Symlink,
        "other" => FileKind::Other,
        other => return Err(format!("unknown kind `{other}`")),
    };
    Ok(Fingerprint {
        kind,
        len: whole(json, "len")?,
        mtime: opt(json, "mtime").map(time).transpose()?,
        entries: opt(json, "entries")
            .map(|_| whole(json, "entries"))
            .transpose()?,
    })
}

fn moved(json: &Json) -> Decode<MovedPath> {
    Ok(MovedPath {
        from: path(field(json, "from")?)?,
        to: path(field(json, "to")?)?,
        fingerprint: fingerprint(field(json, "fp")?)?,
    })
}

fn moves(json: &Json, key: &str) -> Decode<Vec<MovedPath>> {
    array(json, key)?.iter().map(moved).collect()
}

fn manifest(json: &Json) -> Decode<CopyManifest> {
    let entries = array(json, "entries")?
        .iter()
        .map(|pair| {
            Ok((
                path(field(pair, "path")?)?,
                fingerprint(field(pair, "fp")?)?,
            ))
        })
        .collect::<Decode<Vec<_>>>()?;
    let source = match opt(json, "source") {
        Some(source) => Some(CopySource {
            path: path(field(source, "path")?)?,
            fingerprint: fingerprint(field(source, "fp")?)?,
        }),
        None => None,
    };
    Ok(CopyManifest {
        root: path(field(json, "root")?)?,
        entries,
        source,
    })
}

fn trashed(json: &Json) -> Decode<TrashedItem> {
    Ok(TrashedItem {
        trash_root: path(field(json, "trash_root")?)?,
        name: os(field(json, "name")?)?,
        original: path(field(json, "original")?)?,
        deleted_at: text(json, "deleted_at")?,
    })
}

fn link(json: &Json) -> Decode<CreatedLink> {
    Ok(CreatedLink {
        link: path(field(json, "link")?)?,
        target: opt(json, "target").map(path).transpose()?,
        original: opt(json, "original").map(path).transpose()?,
        fingerprint: fingerprint(field(json, "fp")?)?,
    })
}

fn strings(json: &Json, key: &str) -> Decode<Vec<String>> {
    array(json, key)?
        .iter()
        .map(|s| {
            s.as_str()
                .map(str::to_string)
                .ok_or_else(|| format!("`{key}` holds a non-string"))
        })
        .collect()
}

fn record(json: &Json) -> Decode<OpRecord> {
    Ok(match text(json, "kind")?.as_str() {
        "move" => OpRecord::Move {
            moves: moves(json, "moves")?,
        },
        "rename" => OpRecord::Rename {
            moved: moved(field(json, "moved")?)?,
        },
        "renames" => OpRecord::Renames {
            moved: moves(json, "moved")?,
        },
        "copy" => OpRecord::Copy {
            created: array(json, "created")?
                .iter()
                .map(manifest)
                .collect::<Decode<_>>()?,
        },
        "trash" => OpRecord::Trash {
            items: array(json, "items")?
                .iter()
                .map(trashed)
                .collect::<Decode<_>>()?,
        },
        "replace" => OpRecord::Replace {
            replaced: array(json, "replaced")?
                .iter()
                .map(trashed)
                .collect::<Decode<_>>()?,
            emptied: array(json, "emptied")?
                .iter()
                .map(path)
                .collect::<Decode<_>>()?,
            by: Box::new(record(field(json, "by")?)?),
        },
        "create" => OpRecord::Create {
            path: path(field(json, "path")?)?,
            is_dir: field(json, "is_dir")?
                .as_bool()
                .ok_or("`is_dir` is not a bool")?,
            fingerprint: fingerprint(field(json, "fp")?)?,
            created_parents: array(json, "created_parents")?
                .iter()
                .map(path)
                .collect::<Decode<_>>()?,
        },
        "link" => {
            let one = link(json)?;
            OpRecord::Link {
                link: one.link,
                target: one.target,
                original: one.original,
                fingerprint: one.fingerprint,
            }
        }
        "links" => OpRecord::Links {
            links: array(json, "links")?
                .iter()
                .map(link)
                .collect::<Decode<_>>()?,
        },
        "tags" => OpRecord::Tags {
            changes: array(json, "changes")?
                .iter()
                .map(|c| {
                    Ok(TagChange {
                        path: path(field(c, "path")?)?,
                        before: strings(c, "before")?,
                        after: strings(c, "after")?,
                    })
                })
                .collect::<Decode<_>>()?,
        },
        "mode" => OpRecord::Mode {
            changes: array(json, "changes")?
                .iter()
                .map(|c| {
                    Ok(ModeChange {
                        path: path(field(c, "path")?)?,
                        before: u32::try_from(whole(c, "before")?)
                            .map_err(|_| "`before` is out of range")?,
                        after: u32::try_from(whole(c, "after")?)
                            .map_err(|_| "`after` is out of range")?,
                        depth: usize::try_from(whole(c, "depth")?)
                            .map_err(|_| "`depth` is out of range")?,
                        dev: whole(c, "dev")?,
                        ino: whole(c, "ino")?,
                    })
                })
                .collect::<Decode<_>>()?,
        },
        other => return Err(format!("unknown operation `{other}`")),
    })
}

// ------------------------------------------------------------------ encoding

fn line(
    stack: &str,
    at: SystemTime,
    record: &OpRecord,
    restored: &[(PathBuf, Fingerprint)],
) -> Json {
    let mut json = Json::object([
        ("v", Json::from(FORMAT)),
        ("stack", Json::from(stack)),
        ("at", time_json(at)),
        ("op", record_json(record)),
    ]);
    if !restored.is_empty() {
        json.insert(
            "restored",
            Json::Array(
                restored
                    .iter()
                    .map(|(p, fp)| {
                        Json::object([("path", path_json(p)), ("fp", fingerprint_json(fp))])
                    })
                    .collect(),
            ),
        );
    }
    json
}

fn os_json(s: &std::ffi::OsStr) -> Json {
    if let Some(text) = s.to_str() {
        return Json::from(text);
    }
    match crate::platform::os::as_bytes(s) {
        Ok(bytes) => {
            let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            Json::object([("bytes", Json::from(hex))])
        }
        // Not reachable on the platforms delightfile runs on (every OsStr has
        // bytes); a lossy name is the least bad thing to write if it ever is.
        Err(_) => Json::from(s.to_string_lossy().into_owned()),
    }
}

fn path_json(p: &Path) -> Json {
    os_json(p.as_os_str())
}

fn opt_path_json(p: Option<&PathBuf>) -> Json {
    p.map_or(Json::Null, |p| path_json(p))
}

fn time_json(t: SystemTime) -> Json {
    let (secs, nanos) = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (
            i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
            d.subsec_nanos(),
        ),
        Err(e) => {
            // Before 1970: whole seconds back, then nanoseconds forward.
            let d = e.duration();
            let back = i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
            if d.subsec_nanos() == 0 {
                (-back, 0)
            } else {
                (-back - 1, 1_000_000_000 - d.subsec_nanos())
            }
        }
    };
    Json::object([("s", Json::from(secs)), ("n", Json::from(i64::from(nanos)))])
}

fn fingerprint_json(fp: &Fingerprint) -> Json {
    let kind = match fp.kind {
        FileKind::File => "file",
        FileKind::Dir => "dir",
        FileKind::Symlink => "symlink",
        FileKind::Other => "other",
    };
    Json::object([
        ("kind", Json::from(kind)),
        ("len", Json::from(fp.len.to_string())),
        ("mtime", fp.mtime.map_or(Json::Null, time_json)),
        (
            "entries",
            fp.entries.map_or(Json::Null, |n| Json::from(n.to_string())),
        ),
    ])
}

fn moved_json(m: &MovedPath) -> Json {
    Json::object([
        ("from", path_json(&m.from)),
        ("to", path_json(&m.to)),
        ("fp", fingerprint_json(&m.fingerprint)),
    ])
}

fn link_json(
    link: &Path,
    target: Option<&PathBuf>,
    original: Option<&PathBuf>,
    fp: &Fingerprint,
) -> Json {
    Json::object([
        ("link", path_json(link)),
        ("target", opt_path_json(target)),
        ("original", opt_path_json(original)),
        ("fp", fingerprint_json(fp)),
    ])
}

fn trashed_json(t: &TrashedItem) -> Json {
    Json::object([
        ("trash_root", path_json(&t.trash_root)),
        ("name", os_json(&t.name)),
        ("original", path_json(&t.original)),
        ("deleted_at", Json::from(t.deleted_at.as_str())),
    ])
}

fn record_json(record: &OpRecord) -> Json {
    match record {
        OpRecord::Move { moves } => Json::object([
            ("kind", Json::from("move")),
            ("moves", Json::Array(moves.iter().map(moved_json).collect())),
        ]),
        OpRecord::Rename { moved } => {
            Json::object([("kind", Json::from("rename")), ("moved", moved_json(moved))])
        }
        OpRecord::Renames { moved } => Json::object([
            ("kind", Json::from("renames")),
            ("moved", Json::Array(moved.iter().map(moved_json).collect())),
        ]),
        OpRecord::Copy { created } => Json::object([
            ("kind", Json::from("copy")),
            (
                "created",
                Json::Array(
                    created
                        .iter()
                        .map(|m| {
                            Json::object([
                                ("root", path_json(&m.root)),
                                (
                                    "entries",
                                    Json::Array(
                                        m.entries
                                            .iter()
                                            .map(|(p, fp)| {
                                                Json::object([
                                                    ("path", path_json(p)),
                                                    ("fp", fingerprint_json(fp)),
                                                ])
                                            })
                                            .collect(),
                                    ),
                                ),
                                (
                                    "source",
                                    m.source.as_ref().map_or(Json::Null, |s| {
                                        Json::object([
                                            ("path", path_json(&s.path)),
                                            ("fp", fingerprint_json(&s.fingerprint)),
                                        ])
                                    }),
                                ),
                            ])
                        })
                        .collect(),
                ),
            ),
        ]),
        OpRecord::Trash { items } => Json::object([
            ("kind", Json::from("trash")),
            (
                "items",
                Json::Array(items.iter().map(trashed_json).collect()),
            ),
        ]),
        OpRecord::Replace {
            replaced,
            emptied,
            by,
        } => Json::object([
            ("kind", Json::from("replace")),
            (
                "replaced",
                Json::Array(replaced.iter().map(trashed_json).collect()),
            ),
            (
                "emptied",
                Json::Array(emptied.iter().map(|p| path_json(p)).collect()),
            ),
            ("by", record_json(by)),
        ]),
        OpRecord::Create {
            path,
            is_dir,
            fingerprint,
            created_parents,
        } => Json::object([
            ("kind", Json::from("create")),
            ("path", path_json(path)),
            ("is_dir", Json::from(*is_dir)),
            ("fp", fingerprint_json(fingerprint)),
            (
                "created_parents",
                Json::Array(created_parents.iter().map(|p| path_json(p)).collect()),
            ),
        ]),
        OpRecord::Link {
            link,
            target,
            original,
            fingerprint,
        } => {
            let mut json = link_json(link, target.as_ref(), original.as_ref(), fingerprint);
            json.insert("kind", Json::from("link"));
            json
        }
        OpRecord::Links { links } => Json::object([
            ("kind", Json::from("links")),
            (
                "links",
                Json::Array(
                    links
                        .iter()
                        .map(|l| {
                            link_json(
                                &l.link,
                                l.target.as_ref(),
                                l.original.as_ref(),
                                &l.fingerprint,
                            )
                        })
                        .collect(),
                ),
            ),
        ]),
        OpRecord::Tags { changes } => Json::object([
            ("kind", Json::from("tags")),
            (
                "changes",
                Json::Array(
                    changes
                        .iter()
                        .map(|c| {
                            Json::object([
                                ("path", path_json(&c.path)),
                                (
                                    "before",
                                    Json::Array(
                                        c.before.iter().map(|s| Json::from(s.as_str())).collect(),
                                    ),
                                ),
                                (
                                    "after",
                                    Json::Array(
                                        c.after.iter().map(|s| Json::from(s.as_str())).collect(),
                                    ),
                                ),
                            ])
                        })
                        .collect(),
                ),
            ),
        ]),
        OpRecord::Mode { changes } => Json::object([
            ("kind", Json::from("mode")),
            (
                "changes",
                Json::Array(
                    changes
                        .iter()
                        .map(|c| {
                            Json::object([
                                ("path", path_json(&c.path)),
                                ("before", Json::from(u64::from(c.before))),
                                ("after", Json::from(u64::from(c.after))),
                                ("depth", Json::from(c.depth as u64)),
                                ("dev", Json::from(c.dev.to_string())),
                                ("ino", Json::from(c.ino.to_string())),
                            ])
                        })
                        .collect(),
                ),
            ),
        ]),
    }
}

/// A record as JSON, the shape the journal file stores it in: for
/// `delightfile op log --json`, so the launcher reads the same thing.
pub fn record_to_json(record: &OpRecord) -> Json {
    record_json(record)
}

/// A wall-clock time as the journal writes it.
pub fn time_to_json(t: SystemTime) -> Json {
    time_json(t)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // tests: panicking on setup failure is the point

    use super::*;
    use crate::ops::fixture::TempTree;
    use crate::ops::{copy, create, exists};
    use crate::tasks::TaskCtx;

    fn ctx() -> TaskCtx {
        TaskCtx::detached()
    }

    fn fp(kind: FileKind) -> Fingerprint {
        Fingerprint {
            kind,
            len: 12_345,
            mtime: Some(UNIX_EPOCH + Duration::new(1_762_000_000, 123_456_789)),
            entries: (kind == FileKind::Dir).then_some(3),
        }
    }

    /// One of every kind of record, with the awkward values in it: a time
    /// before 1970, a missing mtime, an inode past 2^53.
    fn every_record() -> Vec<OpRecord> {
        let moved = MovedPath {
            from: PathBuf::from("/a/x"),
            to: PathBuf::from("/b/x"),
            fingerprint: fp(FileKind::File),
        };
        let mut old = fp(FileKind::File);
        old.mtime = Some(UNIX_EPOCH - Duration::new(86_400, 250));
        let mut none = fp(FileKind::Symlink);
        none.mtime = None;
        vec![
            OpRecord::Move {
                moves: vec![moved.clone()],
            },
            OpRecord::Rename {
                moved: MovedPath {
                    fingerprint: old,
                    ..moved.clone()
                },
            },
            OpRecord::Renames {
                moved: vec![moved.clone(), moved.clone()],
            },
            OpRecord::Copy {
                created: vec![CopyManifest {
                    root: PathBuf::from("/dst/tree"),
                    entries: vec![
                        (PathBuf::new(), fp(FileKind::Dir)),
                        (PathBuf::from("inner/file.txt"), fp(FileKind::File)),
                    ],
                    source: Some(CopySource {
                        path: PathBuf::from("/src/tree"),
                        fingerprint: fp(FileKind::Dir),
                    }),
                }],
            },
            OpRecord::Trash {
                items: vec![TrashedItem {
                    trash_root: PathBuf::from("/home/u/.local/share/Trash"),
                    name: "notes_1.txt".into(),
                    original: PathBuf::from("/home/u/notes.txt"),
                    deleted_at: "2026-11-04T12:00:00".to_string(),
                }],
            },
            OpRecord::Replace {
                replaced: vec![TrashedItem {
                    trash_root: PathBuf::from("/home/u/.local/share/Trash"),
                    name: "x".into(),
                    original: PathBuf::from("/b/x"),
                    deleted_at: "2026-12-23T12:00:00".to_string(),
                }],
                emptied: vec![PathBuf::from("/a")],
                by: Box::new(OpRecord::Move {
                    moves: vec![moved.clone()],
                }),
            },
            OpRecord::Create {
                path: PathBuf::from("/a/new"),
                is_dir: true,
                fingerprint: fp(FileKind::Dir),
                created_parents: vec![PathBuf::from("/a")],
            },
            OpRecord::Link {
                link: PathBuf::from("/a/link"),
                target: Some(PathBuf::from("../x")),
                original: None,
                fingerprint: none.clone(),
            },
            OpRecord::Links {
                links: vec![CreatedLink {
                    link: PathBuf::from("/a/hard"),
                    target: None,
                    original: Some(PathBuf::from("/a/x")),
                    fingerprint: fp(FileKind::File),
                }],
            },
            OpRecord::Tags {
                changes: vec![TagChange {
                    path: PathBuf::from("/a/x"),
                    before: vec!["red".to_string()],
                    after: vec!["red".to_string(), "work \"quoted\"".to_string()],
                }],
            },
            OpRecord::Mode {
                changes: vec![ModeChange {
                    path: PathBuf::from("/a/x"),
                    before: 0o100644,
                    after: 0o100755,
                    depth: 1,
                    dev: 66,
                    ino: (1 << 60) + 7,
                }],
            },
        ]
    }

    #[test]
    fn every_record_survives_the_file() {
        for record in every_record() {
            let json = record_json(&record);
            let back = super::record(&Json::parse(&json.to_string()).unwrap()).unwrap();
            assert_eq!(back, record, "{json}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_name_that_is_not_text_survives_the_file() {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::OsStr::from_bytes(b"caf\xe9.txt");
        let path = Path::new("/a").join(name);
        let json = path_json(&path);
        assert!(json.get("bytes").is_some(), "{json}");
        assert_eq!(super::path(&json).unwrap(), path);
    }

    #[test]
    fn both_stacks_and_their_times_survive_a_reload() {
        let t = TempTree::new("js-reload");
        let file = t.join("journal");
        let mut j = Journal::shared(&file);
        for record in every_record() {
            j.record(record);
        }
        j.locked(|journal| {
            let top = journal.entries.pop_back().unwrap();
            journal.push_undone(
                Undone {
                    record: top.item,
                    restored: vec![(PathBuf::from("/a/x"), fp(FileKind::File))],
                },
                top.at,
            );
        });

        let again = Journal::shared(&file);
        assert_eq!(again.len(), every_record().len() - 1);
        assert_eq!(again.redo_len(), 1);
        assert_eq!(again.undone[0].item.restored.len(), 1);
        let a: Vec<_> = j.undoable().map(|(r, _)| r.clone()).collect();
        let b: Vec<_> = again.undoable().map(|(r, _)| r.clone()).collect();
        assert_eq!(a, b);
        // "3 min ago" means the same thing in either process.
        let (_, at) = again.undoable().next().unwrap();
        assert!(at.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn an_undo_in_one_process_takes_back_what_another_recorded() {
        let t = TempTree::new("js-two");
        let file = t.join("state/journal");
        let mut window = Journal::shared(&file);
        let mut launcher = Journal::shared(&file);

        let from = t.file("work/a.txt", b"a");
        let to = t.join("work/b.txt");
        create::rename(&from, &to, false).unwrap();
        launcher.record(OpRecord::Rename {
            moved: MovedPath::record(&from, &to).unwrap(),
        });

        // The window loaded the journal before the rename and never looked
        // again; its `u` still undoes the newest entry anywhere.
        assert!(window.is_empty());
        window.undo(&ctx()).unwrap();
        assert!(exists(&from) && !exists(&to));
        assert!(window.is_empty() && window.can_redo());

        // And the launcher sees it undone, and can redo it.
        assert!(launcher.refresh());
        assert!(launcher.is_empty());
        launcher.redo(&ctx()).unwrap();
        assert!(!exists(&from) && exists(&to));
        assert!(!window.refresh() || window.len() == 1);
        assert_eq!(window.len(), 1);
    }

    #[test]
    fn a_stale_window_does_not_undo_its_own_older_entry_first() {
        let t = TempTree::new("js-stale");
        let file = t.join("journal");
        let mut window = Journal::shared(&file);
        let mut launcher = Journal::shared(&file);

        let a = t.file("a.txt", b"a");
        let a2 = t.join("a2.txt");
        create::rename(&a, &a2, false).unwrap();
        window.record(OpRecord::Rename {
            moved: MovedPath::record(&a, &a2).unwrap(),
        });

        let b = t.file("b.txt", b"b");
        t.dir("dst");
        let b2 = t.join("dst/b.txt");
        copy::move_path(&b, &b2, &ctx(), false).unwrap();
        launcher.record(OpRecord::Move {
            moves: vec![MovedPath::record(&b, &b2).unwrap()],
        });

        window.undo(&ctx()).unwrap();
        assert!(
            exists(&b),
            "the launcher's move, the newest, came back first"
        );
        assert!(exists(&a2), "the window's own rename is still done");
        window.undo(&ctx()).unwrap();
        assert!(exists(&a));
    }

    #[test]
    fn a_refused_undo_from_another_process_stays_on_the_stack() {
        let t = TempTree::new("js-refused");
        let file = t.join("journal");
        let mut launcher = Journal::shared(&file);
        let mut window = Journal::shared(&file);

        let from = t.file("a.txt", b"a");
        let to = t.join("b.txt");
        create::rename(&from, &to, false).unwrap();
        launcher.record(OpRecord::Rename {
            moved: MovedPath::record(&from, &to).unwrap(),
        });
        std::fs::write(&to, b"edited since, and longer").unwrap();

        assert!(window.undo(&ctx()).is_err());
        assert!(launcher.refresh() || launcher.len() == 1);
        assert_eq!(Journal::shared(&file).len(), 1);
    }

    #[test]
    fn a_bad_line_is_skipped_and_the_rest_is_kept() {
        let t = TempTree::new("js-bad");
        let file = t.join("journal");
        let mut j = Journal::shared(&file);
        j.record(every_record().remove(0));
        j.record(every_record().remove(1));
        let mut text = std::fs::read_to_string(&file).unwrap();
        text.insert_str(0, "{not json\n");
        std::fs::write(&file, text).unwrap();

        let again = Journal::shared(&file);
        assert_eq!(again.len(), 2);
    }

    #[test]
    fn a_line_from_a_newer_format_makes_the_journal_read_only() {
        let t = TempTree::new("js-newer");
        let file = t.join("journal");
        let future = "{\"v\":99,\"stack\":\"undo\",\"what\":\"something new\"}\n";
        std::fs::write(&file, future).unwrap();

        let mut j = Journal::shared(&file);
        assert!(j.is_empty());
        j.record(every_record().remove(0));
        assert_eq!(j.len(), 1, "the step still happens for this process");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            future,
            "and the file is left alone"
        );
    }

    #[test]
    fn the_shared_file_keeps_only_the_depth() {
        let t = TempTree::new("js-depth");
        let file = t.join("journal");
        let mut j = Journal::shared(&file);
        for _ in 0..(crate::ops::JOURNAL_DEPTH + 10) {
            j.record(every_record().remove(0));
        }
        let lines = std::fs::read_to_string(&file).unwrap().lines().count();
        assert_eq!(lines, crate::ops::JOURNAL_DEPTH);
    }
}
