//! `delightfile op`: delightfile's file operations without a window.
//!
//! The desktop launcher (Brian's Quickshell shell) renames, moves, copies,
//! trashes and undoes through this rather than doing any of it itself, so
//! there is one operations engine and one undo history: every verb runs the
//! same df-core code the app runs (the same jobs, the same safety rails) and
//! records into the shared journal ([`df_core::ops::journal::store`]), which
//! is why `u` in an open window takes back what the launcher did, and `op
//! undo` takes back what the window did.
//!
//! No window, no GPU, no Wayland connection: `main` hands over before any of
//! that is built, so this works over ssh.
//!
//! ## Output
//!
//! Plain sentences by default. With `--json`, one JSON object per line:
//! progress lines for a copy or a move (`{"progress": bytes, "total": bytes,
//! "files": n, "files_total": n}`, at most ten a second), then one result line,
//! `{"ok": true, "message": "...", "made": [paths]}` or
//! `{"ok": false, "error": "...", "kind": "conflict|refused|io|cancelled"}`.
//!
//! ## Exit codes
//!
//! 0 done · 1 failed · 2 conflict (nothing was written) · 3 refused by a
//! safety rail (a folder into itself, a name with a slash) · 130 cancelled
//! (SIGINT/SIGTERM stop a copy through its task, cleaned up as the app's
//! cancel is).
//!
//! There is no `--force` and no permanent delete. A conflict is answered by
//! the caller — the launcher offers "Open in delightfile", whose dialog is the
//! place to resolve one — never by overwriting.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use df_core::ops::journal::store::{record_to_json, time_to_json};
use df_core::ops::{
    plan_paste, unique_name, Clipboard, Fingerprint, Journal, MovedPath, OpOutcome, OpRecord,
    PasteItem, PasteJob, PasteMode, PastePlan, Redo, Taken, TrashJob,
};
use df_core::tasks::{Job, ProgressSink, TaskCtx, TaskFlags};
use df_core::vfs::json::Json;
use df_core::DfError;

const USAGE: &str = "usage: delightfile op <verb> [--json] ...

  rename <path> <new-name>     rename in place
  move <dest-dir> <path...>    move into a folder
  copy <dest-dir> <path...>    copy into a folder
  duplicate <path>             copy beside itself, as name_1
  trash <path...>              to the trash (never a permanent delete)
  mkdir <parent> <name>        a new folder
  undo | redo                  the newest step of the shared history
  log [n]                      the history, newest first
  dirs [n] [query...]          zoxide's folders, best first

Exit: 0 done, 1 failed, 2 conflict (nothing written), 3 refused, 130 cancelled.
";

/// How a verb ended, before it is printed.
struct Done {
    message: String,
    made: Vec<PathBuf>,
    /// Paths that failed part way through, with why.
    errors: Vec<(PathBuf, String)>,
}

/// How a verb failed: the exit code is the kind.
struct Failed {
    kind: &'static str,
    code: i32,
    message: String,
    conflicts: Vec<PathBuf>,
}

impl Failed {
    fn io(message: impl Into<String>) -> Failed {
        Failed {
            kind: "io",
            code: 1,
            message: message.into(),
            conflicts: Vec::new(),
        }
    }

    fn refused(message: impl Into<String>) -> Failed {
        Failed {
            kind: "refused",
            code: 3,
            message: message.into(),
            conflicts: Vec::new(),
        }
    }

    fn usage(message: impl Into<String>) -> Failed {
        Failed {
            kind: "usage",
            code: 2,
            message: format!("{}\n\n{USAGE}", message.into()),
            conflicts: Vec::new(),
        }
    }
}

impl From<DfError> for Failed {
    fn from(e: DfError) -> Failed {
        match e {
            DfError::Cancelled => Failed {
                kind: "cancelled",
                code: 130,
                message: "cancelled".to_string(),
                conflicts: Vec::new(),
            },
            // A rail (a folder into itself, the home folder to the trash, a
            // missing destination): nothing was written.
            DfError::Op(message) => Failed::refused(message),
            other => Failed::io(other.to_string()),
        }
    }
}

type Outcome = Result<Done, Failed>;

/// Run `delightfile op <args>`; the return value is the exit code.
pub fn run(args: Vec<OsString>) -> i32 {
    let json = args.iter().any(|a| a == "--json");
    let args: Vec<OsString> = args.into_iter().filter(|a| a != "--json").collect();
    let Some(verb) = args.first().and_then(|v| v.to_str()).map(str::to_string) else {
        print!("{USAGE}");
        return 2;
    };
    let rest: Vec<PathBuf> = args[1..].iter().map(PathBuf::from).collect();

    // Only what is read-only may print before the end: `log` and `dirs` print
    // as they go and return their own code.
    match verb.as_str() {
        "log" => return log(&rest, json),
        "dirs" => return dirs(&rest, json),
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            return 0;
        }
        _ => {}
    }

    let flags = Arc::new(TaskFlags::new());
    let cancel = Arc::clone(&flags);
    crate::platform::process::on_interrupt(move || cancel.cancel());
    let sink: Arc<dyn ProgressSink> = Arc::new(Progress::new(json));
    let ctx = TaskCtx::with_sink(flags, sink);
    let mut journal = Journal::shared_default();

    let outcome = match verb.as_str() {
        "rename" => rename(&rest, &mut journal),
        "move" => paste(&rest, PasteMode::Cut, &mut journal, &ctx),
        "copy" => paste(&rest, PasteMode::Copy, &mut journal, &ctx),
        "duplicate" => duplicate(&rest, &mut journal, &ctx),
        "trash" => trash(&rest, &mut journal, &ctx),
        "mkdir" => mkdir(&rest, &mut journal),
        "undo" => undo(&mut journal, &ctx),
        "redo" => redo(&mut journal, &ctx),
        other => Err(Failed::usage(format!("unknown verb `{other}`"))),
    };
    finish(outcome, json)
}

fn path_json(path: &Path) -> Json {
    Json::from(path.to_string_lossy().into_owned())
}

fn finish(outcome: Outcome, json: bool) -> i32 {
    match outcome {
        Ok(done) => {
            let code = if done.errors.is_empty() { 0 } else { 1 };
            if json {
                let mut line = Json::object([
                    ("ok", Json::from(code == 0)),
                    ("message", Json::from(done.message.as_str())),
                    (
                        "made",
                        Json::Array(done.made.iter().map(|p| path_json(p)).collect()),
                    ),
                ]);
                if !done.errors.is_empty() {
                    line.insert("kind", Json::from("io"));
                    line.insert(
                        "error",
                        Json::from(
                            done.errors
                                .iter()
                                .map(|(p, e)| format!("{}: {e}", p.display()))
                                .collect::<Vec<_>>()
                                .join("; "),
                        ),
                    );
                }
                println!("{line}");
            } else {
                println!("{}", done.message);
                for (path, error) in &done.errors {
                    eprintln!("{}: {error}", path.display());
                }
            }
            code
        }
        Err(failed) => {
            if json {
                let mut line = Json::object([
                    ("ok", Json::from(false)),
                    ("kind", Json::from(failed.kind)),
                    ("error", Json::from(failed.message.as_str())),
                ]);
                if !failed.conflicts.is_empty() {
                    line.insert(
                        "conflicts",
                        Json::Array(failed.conflicts.iter().map(|p| path_json(p)).collect()),
                    );
                }
                println!("{line}");
            } else {
                eprintln!("error: {}", failed.message);
            }
            failed.code
        }
    }
}

/// Run a job here and now, on this thread, and read what it left.
fn run_job<J: Job>(
    mut job: J,
    slot: &Arc<Mutex<Option<OpOutcome>>>,
    ctx: &TaskCtx,
) -> Result<OpOutcome, Failed> {
    job.run(ctx).map_err(Failed::from)?;
    let outcome = slot
        .lock()
        .map_err(|_| Failed::io("the job's outcome was lost"))?
        .take();
    outcome.ok_or_else(|| Failed::io("the job reported nothing"))
}

/// Journal what a job did, and turn its outcome into a result.
fn landed(outcome: OpOutcome, made: Vec<PathBuf>, journal: &mut Journal) -> Outcome {
    if let Some(record) = outcome.record {
        journal.record(record);
    }
    if outcome.cancelled {
        return Err(DfError::Cancelled.into());
    }
    if !outcome.errors.is_empty() && made.is_empty() {
        return Err(Failed::io(
            outcome
                .errors
                .iter()
                .map(|(p, e)| format!("{}: {e}", p.display()))
                .collect::<Vec<_>>()
                .join("; "),
        ));
    }
    Ok(Done {
        message: outcome.message,
        made,
        errors: outcome.errors,
    })
}

fn rename(args: &[PathBuf], journal: &mut Journal) -> Outcome {
    let [from, name] = args else {
        return Err(Failed::usage("rename takes a path and a new name"));
    };
    let name = name.as_os_str();
    if Path::new(name).components().count() != 1 || Path::new(name).file_name() != Some(name) {
        return Err(Failed::refused(format!(
            "{} is not a plain name",
            name.to_string_lossy()
        )));
    }
    let to = from.with_file_name(name);
    if to == *from {
        return Ok(Done {
            message: "Nothing to rename".to_string(),
            made: vec![to],
            errors: Vec::new(),
        });
    }
    if df_core::ops::exists(&to) {
        return Err(Failed {
            kind: "conflict",
            code: 2,
            message: format!("{} already exists", to.display()),
            conflicts: vec![to],
        });
    }
    df_core::ops::rename(from, &to, false)?;
    if let Ok(moved) = MovedPath::record(from, &to) {
        journal.record(OpRecord::Rename { moved });
    }
    Ok(Done {
        message: format!("Renamed to {}", name.to_string_lossy()),
        made: vec![to],
        errors: Vec::new(),
    })
}

fn paste(args: &[PathBuf], mode: PasteMode, journal: &mut Journal, ctx: &TaskCtx) -> Outcome {
    let [dest, paths @ ..] = args else {
        return Err(Failed::usage(
            "give a destination folder and what to put there",
        ));
    };
    if paths.is_empty() {
        return Err(Failed::usage("nothing to move or copy"));
    }
    let clip = match mode {
        PasteMode::Copy => Clipboard::yank(paths.iter().cloned()),
        PasteMode::Cut => Clipboard::cut(paths.iter().cloned()),
    };
    let plan = plan_paste(&clip, dest, false)?;
    if !plan.conflicts.is_empty() {
        let names: Vec<String> = plan
            .conflicts
            .iter()
            .map(|c| {
                c.dst
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        return Err(Failed {
            kind: "conflict",
            code: 2,
            message: format!("already in {}: {}", dest.display(), names.join(", ")),
            conflicts: plan.conflicts.iter().map(|c| c.dst.clone()).collect(),
        });
    }
    run_plan(plan, journal, ctx)
}

fn run_plan(plan: PastePlan, journal: &mut Journal, ctx: &TaskCtx) -> Outcome {
    if plan.ready.is_empty() {
        return Ok(Done {
            message: "Nothing to do".to_string(),
            made: Vec::new(),
            errors: Vec::new(),
        });
    }
    let dsts: Vec<(PathBuf, PathBuf)> = plan
        .ready
        .iter()
        .map(|i| (i.src.clone(), i.dst.clone()))
        .collect();
    let job = PasteJob::new(plan);
    let slot = job.outcome();
    let outcome = run_job(job, &slot, ctx)?;
    let made = dsts
        .into_iter()
        .filter(|(src, dst)| {
            !outcome.errors.iter().any(|(p, _)| p == src || p == dst) && df_core::ops::exists(dst)
        })
        .map(|(_, dst)| dst)
        .collect();
    landed(outcome, made, journal)
}

fn duplicate(args: &[PathBuf], journal: &mut Journal, ctx: &TaskCtx) -> Outcome {
    let [src] = args else {
        return Err(Failed::usage("duplicate takes one path"));
    };
    let dir = src.parent().ok_or_else(|| {
        Failed::refused(format!("{} has no folder to duplicate into", src.display()))
    })?;
    let name = src
        .file_name()
        .ok_or_else(|| Failed::refused(format!("{} has no name", src.display())))?;
    let dst = unique_name(dir, name, &[])?;
    run_plan(
        PastePlan {
            mode: PasteMode::Copy,
            dest_dir: dir.to_path_buf(),
            ready: vec![PasteItem {
                src: src.clone(),
                dst,
                taken: Taken::Refuse,
            }],
            conflicts: Vec::new(),
            no_ops: Vec::new(),
        },
        journal,
        ctx,
    )
}

fn trash(args: &[PathBuf], journal: &mut Journal, ctx: &TaskCtx) -> Outcome {
    if args.is_empty() {
        return Err(Failed::usage("nothing to trash"));
    }
    let job = TrashJob::new(args.to_vec());
    let slot = job.outcome();
    let outcome = run_job(job, &slot, ctx)?;
    let made = match &outcome.record {
        Some(OpRecord::Trash { items }) => items.iter().map(|i| i.original.clone()).collect(),
        _ => Vec::new(),
    };
    landed(outcome, made, journal)
}

fn mkdir(args: &[PathBuf], journal: &mut Journal) -> Outcome {
    let [parent, name] = args else {
        return Err(Failed::usage("mkdir takes a parent folder and a name"));
    };
    if Path::new(name).components().count() != 1 || Path::new(name).file_name().is_none() {
        return Err(Failed::refused(format!(
            "{} is not a plain name",
            name.display()
        )));
    }
    let path = parent.join(name);
    if df_core::ops::exists(&path) {
        return Err(Failed {
            kind: "conflict",
            code: 2,
            message: format!("{} already exists", path.display()),
            conflicts: vec![path],
        });
    }
    // A trailing separator is how `create` is told "a folder".
    let mut marked = path.into_os_string();
    marked.push(std::path::MAIN_SEPARATOR_STR);
    let created = df_core::ops::create(Path::new(&marked))?;
    if let Ok(fingerprint) = Fingerprint::of(&created.path) {
        journal.record(OpRecord::Create {
            path: created.path.clone(),
            is_dir: created.is_dir,
            fingerprint,
            created_parents: created.created_parents,
        });
    }
    Ok(Done {
        message: format!("Created {}", name.display()),
        made: vec![created.path],
        errors: Vec::new(),
    })
}

fn undo(journal: &mut Journal, ctx: &TaskCtx) -> Outcome {
    let report = journal.undo(ctx)?;
    Ok(Done {
        message: report.description,
        made: report.touched,
        errors: Vec::new(),
    })
}

fn redo(journal: &mut Journal, ctx: &TaskCtx) -> Outcome {
    match journal.redo(ctx)? {
        Redo::Done(report) => Ok(Done {
            message: report.description,
            made: report.touched,
            errors: Vec::new(),
        }),
        // The one redo that is a job: run here, synchronously, with progress
        // lines, then tell the journal what landed.
        Redo::Copy(copy) => {
            let job = PasteJob::new(copy.plan());
            let slot = job.outcome();
            let outcome = match run_job(job, &slot, ctx) {
                Ok(outcome) => outcome,
                Err(failed) => {
                    journal.finish_redo(None);
                    return Err(failed);
                }
            };
            let made = copy
                .items
                .iter()
                .map(|(_, dst)| dst.clone())
                .filter(|dst| df_core::ops::exists(dst))
                .collect();
            let cancelled = outcome.cancelled;
            journal.finish_redo(outcome.record);
            if cancelled {
                return Err(DfError::Cancelled.into());
            }
            Ok(Done {
                message: copy.description,
                made,
                errors: outcome.errors,
            })
        }
    }
}

fn count_arg(args: &[PathBuf], default: usize) -> (usize, Vec<String>) {
    let mut n = default;
    let mut words = Vec::new();
    for arg in args {
        let text = arg.to_string_lossy();
        match text.parse::<usize>() {
            Ok(value) if words.is_empty() => n = value,
            _ => words.push(text.into_owned()),
        }
    }
    (n, words)
}

/// The shared history, newest first: what `u` takes back next, then what
/// `U` would do again.
fn log(args: &[PathBuf], json: bool) -> i32 {
    let (n, _) = count_arg(args, 20);
    let journal = Journal::shared_default();
    let now = Instant::now();
    let wall = SystemTime::now();
    let rows = journal
        .undoable()
        .map(|(r, at)| ("undo", r, at))
        .chain(journal.redoable().map(|(r, at)| ("redo", r, at)))
        .take(n);
    for (stack, record, at) in rows {
        let when = wall
            .checked_sub(now.saturating_duration_since(at))
            .unwrap_or(wall);
        if json {
            let line = Json::object([
                ("stack", Json::from(stack)),
                ("description", Json::from(record.describe())),
                ("at", time_to_json(when)),
                ("op", record_to_json(record)),
            ]);
            println!("{line}");
        } else {
            let ago = now.saturating_duration_since(at).as_secs();
            let ago = match ago {
                0..=59 => format!("{ago}s ago"),
                60..=3599 => format!("{}m ago", ago / 60),
                3600..=86_399 => format!("{}h ago", ago / 3600),
                _ => format!("{}d ago", ago / 86_400),
            };
            let mark = if stack == "undo" { " " } else { "↷" };
            println!("{mark} {ago:>8}  {}", record.describe());
        }
    }
    0
}

/// Folders worth moving or copying to: zoxide's, by its own frecency, or by
/// match quality then frecency when given words.
fn dirs(args: &[PathBuf], json: bool) -> i32 {
    let (n, words) = count_arg(args, 30);
    let all = df_core::zoxide::load();
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let ranked: Vec<(PathBuf, f64)> = if words.is_empty() {
        let mut scored: Vec<(PathBuf, f64)> =
            all.iter().map(|d| (d.path.clone(), d.score(now))).collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        scored
    } else {
        df_core::zoxide::query(&all, &words.join(" "), now)
            .into_iter()
            .map(|m| (m.dir.path, m.score))
            .collect()
    };
    for (path, score) in ranked.into_iter().filter(|(p, _)| p.is_dir()).take(n) {
        if json {
            println!(
                "{}",
                Json::object([("path", path_json(&path)), ("score", Json::from(score))])
            );
        } else {
            println!("{score:>8.1}  {}", path.display());
        }
    }
    0
}

/// A copy's progress as JSON lines, at most ten a second; nothing without
/// `--json` (a person watching a terminal sees the result line).
struct Progress {
    json: bool,
    state: Mutex<ProgressState>,
}

struct ProgressState {
    bytes: u64,
    files: u64,
    total: u64,
    files_total: u64,
    printed: Option<Instant>,
}

impl Progress {
    fn new(json: bool) -> Progress {
        Progress {
            json,
            state: Mutex::new(ProgressState {
                bytes: 0,
                files: 0,
                total: 0,
                files_total: 0,
                printed: None,
            }),
        }
    }

    fn print(&self, state: &mut ProgressState, force: bool) {
        // An undo's removals advance with no total: nothing to show a bar of.
        if !self.json || (state.total == 0 && state.files_total == 0) {
            return;
        }
        let due = state
            .printed
            .is_none_or(|at| at.elapsed() >= std::time::Duration::from_millis(100));
        if !force && !due {
            return;
        }
        state.printed = Some(Instant::now());
        println!(
            "{}",
            Json::object([
                ("progress", Json::from(state.bytes)),
                ("total", Json::from(state.total)),
                ("files", Json::from(state.files)),
                ("files_total", Json::from(state.files_total)),
            ])
        );
    }
}

impl ProgressSink for Progress {
    fn set_total(&self, bytes: u64, files: u64) {
        if let Ok(mut state) = self.state.lock() {
            state.total = bytes;
            state.files_total = files;
            self.print(&mut state, true);
        }
    }

    fn advance(&self, bytes: u64, files: u64) {
        if let Ok(mut state) = self.state.lock() {
            state.bytes += bytes;
            state.files += files;
            self.print(&mut state, false);
        }
    }
}
