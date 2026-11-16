//! Photo edits over a selection: the look pasted onto every picture in it,
//! the edited ones exported, or their edits forgotten (`paste-look`,
//! `export-edits`, `clear-edits`) — all three done by delightviewer.
//!
//! The edits are delightviewer's. It keeps them beside itself rather than
//! beside the pictures — under its own data folder, one entry per picture,
//! found by the picture's content rather than its name — so nothing in the
//! folder says which photographs have one, and nothing here could read or
//! write one without being a second copy of the viewer's own rules. So each
//! command runs the viewer's headless mode over the whole selection:
//! **one** `delightviewer --paste-look | --export | --clear-edits -- <file>…`
//! for all of it, the paths as arguments and never through a shell
//! ([`argv`]), found on `PATH` ([`find`]) before anything is started.
//!
//! **The line protocol.** The viewer answers one line per file, as each one
//! finishes, on stdout: `ok`, `skip` or `fail`, a tab, the file, a tab, and
//! the file it wrote or why ([`parse_line`]). Each line is a step of the
//! task's bar; the lines counted ([`Tally`]) are the toast at the end —
//! "Exported 12 photos, 1 skipped". The exit status only matters when no
//! line came at all: the run never started (no look copied, a command line
//! it did not take), and the last thing it said on stderr is why.
//!
//! A pause stops the viewer and a cancel kills it, as `rsync`'s are
//! (`df_core::sync::rsync`): a file it was halfway through writing is a
//! temporary name beside the destination until the rename, so a kill leaves
//! no half a JPEG under a real name.

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use df_core::keymap::Command;
use df_core::tasks::TaskCtx;

/// The program that owns the edits.
pub const PROGRAM: &str = "delightviewer";

/// What the commands say where there is no viewer to run.
pub const NOT_INSTALLED: &str = "Photo edits need delightviewer, which is not on PATH";

/// How often the wait looks up from the viewer's output to see whether the
/// task has been paused or cancelled.
const POLL: Duration = Duration::from_millis(50);

/// How much of the viewer's stderr is kept: its last line is all that is
/// ever shown, and a viewer that wrote megabytes there is not one to keep.
const KEEP_STDERR: u64 = 16 * 1024;

/// Which of the three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    /// The look copied in the viewer (`Ctrl`+`Shift`+`c` there) onto every
    /// picture, over its grade and finish; its crop and turn stay its own.
    PasteLook,
    /// Every edited picture, and every RAW, baked into a JPEG beside it under
    /// the viewer's `-vN` name.
    Export,
    /// Every picture's stored edit, forgotten.
    Clear,
}

impl Verb {
    /// The verb a command is, if it is one of the three.
    pub fn of(command: Command) -> Option<Verb> {
        match command {
            Command::PasteLook => Some(Verb::PasteLook),
            Command::ExportEdits => Some(Verb::Export),
            Command::ClearEdits => Some(Verb::Clear),
            _ => None,
        }
    }

    /// The viewer's flag for it.
    pub fn flag(self) -> &'static str {
        match self {
            Verb::PasteLook => "--paste-look",
            Verb::Export => "--export",
            Verb::Clear => "--clear-edits",
        }
    }

    /// The task's name in the `w` panel.
    pub fn task_name(self, files: usize) -> String {
        let photos = photos(files);
        match self {
            Verb::PasteLook => format!("Paste look onto {photos}"),
            Verb::Export => format!("Export {photos}"),
            Verb::Clear => format!("Clear the stored edits of {photos}"),
        }
    }
}

/// "1 photo", "12 photos", "no photos".
fn photos(n: usize) -> String {
    match n {
        0 => "no photos".to_string(),
        1 => "1 photo".to_string(),
        n => format!("{} photos", df_core::text::grouped(n as u64)),
    }
}

/// The viewer's arguments for `paths`: the mode, `--` so a file named like
/// an option is still a file, and the paths as they are, one argument each.
pub fn argv(verb: Verb, paths: &[PathBuf]) -> Vec<OsString> {
    let mut args = vec![OsString::from(verb.flag()), OsString::from("--")];
    args.extend(paths.iter().map(|path| path.as_os_str().to_os_string()));
    args
}

/// The viewer on `search` (a `PATH`), found without running it.
pub fn find(search: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(search)
        .flat_map(|dir| {
            df_core::platform::process::candidates(PROGRAM)
                .into_iter()
                .map(move |candidate| dir.join(candidate))
        })
        .find(|candidate| df_core::platform::process::is_executable(candidate))
}

// ── The protocol ────────────────────────────────────────────────────────────

/// One file's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// Done — with the file written, for an export.
    Ok {
        source: PathBuf,
        output: Option<PathBuf>,
    },
    /// Nothing to do there, and nothing wrong.
    Skip { source: PathBuf, reason: String },
    /// Something went wrong with that file.
    Fail { source: PathBuf, reason: String },
}

/// One line of the viewer's stdout, or `None` for one that is not the
/// protocol's — which is ignored rather than counted, so a viewer that one
/// day prints something else as well does not move the bar for it.
pub fn parse_line(line: &str) -> Option<Reply> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let mut fields = line.splitn(3, '\t');
    let (status, source, rest) = (fields.next()?, fields.next()?, fields.next()?);
    if source.is_empty() {
        return None;
    }
    let source = PathBuf::from(source);
    Some(match status {
        "ok" => Reply::Ok {
            source,
            output: (!rest.is_empty()).then(|| PathBuf::from(rest)),
        },
        "skip" => Reply::Skip {
            source,
            reason: rest.to_string(),
        },
        "fail" => Reply::Fail {
            source,
            reason: rest.to_string(),
        },
        _ => return None,
    })
}

/// The answers so far, counted — and what the toast at the end says of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tally {
    pub ok: usize,
    pub skipped: usize,
    pub failed: usize,
    /// Every different reason a file was skipped for, in the order first met.
    reasons: Vec<String>,
    /// The first failure: its file and why.
    first_failure: Option<(PathBuf, String)>,
}

impl Tally {
    pub fn add(&mut self, reply: &Reply) {
        match reply {
            Reply::Ok { .. } => self.ok += 1,
            Reply::Skip { reason, .. } => {
                self.skipped += 1;
                if !self.reasons.contains(reason) {
                    self.reasons.push(reason.clone());
                }
            }
            Reply::Fail { source, reason } => {
                self.failed += 1;
                if self.first_failure.is_none() {
                    self.first_failure = Some((source.clone(), reason.clone()));
                }
            }
        }
    }

    /// How many files have answered.
    pub fn answered(&self) -> usize {
        self.ok + self.skipped + self.failed
    }

    /// The toast: what was done, then what was skipped and what failed —
    /// with the reason when every skip had the same one and nothing was
    /// done (the whole selection had "nothing to export"), and the file and
    /// its reason when exactly one failed.
    pub fn summary(&self, verb: Verb) -> String {
        let done = photos(self.ok);
        let mut text = match verb {
            Verb::PasteLook => format!("Pasted the look onto {done}"),
            Verb::Export => format!("Exported {done}"),
            Verb::Clear => format!("Cleared the stored edits of {done}"),
        };
        if self.skipped > 0 {
            text.push_str(&format!(
                ", {} skipped",
                df_core::text::grouped(self.skipped as u64)
            ));
            if let ([reason], 0) = (self.reasons.as_slice(), self.ok) {
                text.push_str(&format!(" ({reason})"));
            }
        }
        if self.failed > 0 {
            text.push_str(&format!(
                ", {} failed",
                df_core::text::grouped(self.failed as u64)
            ));
            if let (1, Some((source, reason))) = (self.failed, &self.first_failure) {
                let name = source
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| source.to_string_lossy().into_owned());
                text.push_str(&format!(" — {name}: {reason}"));
            }
        }
        text
    }
}

// ── The run ─────────────────────────────────────────────────────────────────

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// The viewer went through the files; the tally says how each went.
    Done(Tally),
    /// The task was cancelled and the viewer killed.
    Cancelled,
    /// The viewer did not get as far as the files: why, in a sentence.
    Failed(String),
}

/// What a finished viewer amounts to: its lines counted, its exit status,
/// and the last thing it said on stderr. A run that answered for any file is
/// [`Ended::Done`], whatever the status — a failed file is the tally's to
/// say — and one that answered for none is the viewer's own error.
pub fn ended(tally: Tally, status: Option<i32>, stderr: &str) -> Ended {
    if tally.answered() > 0 || status == Some(0) {
        return Ended::Done(tally);
    }
    let said = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        // `--help` follows a usage error; the error is the line that starts
        // with `error:`, wherever it is.
        .find_map(|line| line.strip_prefix("error:"))
        .or_else(|| stderr.lines().map(str::trim).rfind(|line| !line.is_empty()))
        .map(str::trim);
    match (said, status) {
        (Some(said), _) => Ended::Failed(sentence(said)),
        (None, Some(code)) => Ended::Failed(format!("{PROGRAM} exited with status {code}")),
        (None, None) => Ended::Failed(format!("{PROGRAM} was stopped")),
    }
}

/// `text` with a capital, as a toast starts.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Run `program` over `paths` on a task: each line a step of its bar, a
/// pause a stopped viewer, a cancel a killed one.
pub fn run(program: &Path, verb: Verb, paths: &[PathBuf], ctx: &TaskCtx) -> Ended {
    let mut command = Process::new(program);
    df_core::platform::process::quiet(&mut command);
    let spawned = command
        .args(argv(verb, paths))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ended::Failed(NOT_INSTALLED.to_string())
        }
        Err(e) => return Ended::Failed(format!("{PROGRAM}: {e}")),
    };
    ctx.set_total(0, paths.len() as u64);

    // Each pipe on a thread of its own, so a full stderr can never stall
    // the stdout the bar is read from, and the wait below can look up
    // between lines.
    let (lines_tx, lines) = mpsc::channel::<String>();
    let stdout = child.stdout.take().map(|pipe| {
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines() {
                let Ok(line) = line else { break };
                if lines_tx.send(line).is_err() {
                    break;
                }
            }
        })
    });
    let stderr = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            let _ = pipe.by_ref().take(KEEP_STDERR).read_to_end(&mut kept);
            let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            String::from_utf8_lossy(&kept).into_owned()
        })
    });

    let flags = ctx.flags();
    let mut tally = Tally::default();
    let mut stopped = false;
    let count = |line: &str, tally: &mut Tally| {
        if let Some(reply) = parse_line(line) {
            tally.add(&reply);
            ctx.advance(0, 1);
        }
    };
    loop {
        match lines.recv_timeout(POLL) {
            Ok(line) => count(&line, &mut tally),
            // stdout closed: the viewer is done, or about to be.
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if ctx.is_cancelled() {
            // Woken first if a pause had stopped it, or the kill would wait
            // on a process that cannot run to die.
            signal(&child, false);
            let _ = child.kill();
            let _ = child.wait();
            return Ended::Cancelled;
        }
        if flags.is_paused() != stopped {
            stopped = flags.is_paused();
            signal(&child, stopped);
        }
    }
    if let Some(handle) = stdout {
        let _ = handle.join();
    }
    // Anything that arrived between the last look and the pipe closing.
    while let Ok(line) = lines.try_recv() {
        count(&line, &mut tally);
    }
    // Its stdout is closed, so it is ending; still waited for with an eye on
    // the cancel, in case closing is all it does.
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Ended::Failed(format!("{PROGRAM}: {e}"));
            }
        }
        if ctx.is_cancelled() {
            signal(&child, false);
            let _ = child.kill();
            let _ = child.wait();
            return Ended::Cancelled;
        }
        std::thread::sleep(POLL);
    };
    let said = stderr
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    ended(tally, status, &said)
}

/// Stop the viewer (`pause`) or let it run again. A refusal is logged and
/// nothing else — the run goes on.
fn signal(child: &Child, pause: bool) {
    let sent = if pause {
        df_core::platform::process::pause(child)
    } else {
        df_core::platform::process::resume(child)
    };
    if let Err(e) = sent {
        log::debug!("could not signal {PROGRAM} ({e})");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    /// One child for the whole selection: the mode, `--`, and each path as
    /// an argument of its own, spaces, tabs and leading hyphens and all.
    #[test]
    fn the_argv_is_the_mode_then_every_path() {
        let files = paths(&["/p/IMG 1.CR2", "/p/-odd.jpg", "/p/tab\tname.png"]);
        let os = |s: &str| OsString::from(s);
        assert_eq!(
            argv(Verb::Export, &files),
            vec![
                os("--export"),
                os("--"),
                os("/p/IMG 1.CR2"),
                os("/p/-odd.jpg"),
                os("/p/tab\tname.png"),
            ]
        );
        assert_eq!(argv(Verb::PasteLook, &files[..1])[0], os("--paste-look"));
        assert_eq!(argv(Verb::Clear, &files[..1])[0], os("--clear-edits"));
        for command in [
            Command::PasteLook,
            Command::ExportEdits,
            Command::ClearEdits,
        ] {
            assert!(Verb::of(command).is_some(), "{command:?}");
        }
        assert_eq!(Verb::of(Command::Print), None);
        assert_eq!(Verb::Export.task_name(12), "Export 12 photos");
        assert_eq!(Verb::PasteLook.task_name(1), "Paste look onto 1 photo");
    }

    #[test]
    fn protocol_lines_are_read_and_others_are_not() {
        assert_eq!(
            parse_line("ok\t/p/a.CR2\t/p/a-v1.jpg"),
            Some(Reply::Ok {
                source: PathBuf::from("/p/a.CR2"),
                output: Some(PathBuf::from("/p/a-v1.jpg")),
            })
        );
        assert_eq!(
            parse_line("ok\t/p/a.jpg\t"),
            Some(Reply::Ok {
                source: PathBuf::from("/p/a.jpg"),
                output: None,
            })
        );
        assert_eq!(
            parse_line("skip\t/p/b.png\tnothing to export\r"),
            Some(Reply::Skip {
                source: PathBuf::from("/p/b.png"),
                reason: "nothing to export".to_string(),
            })
        );
        assert_eq!(
            parse_line("fail\t/p/c.jpg\tdecode failed: bad\theader"),
            Some(Reply::Fail {
                source: PathBuf::from("/p/c.jpg"),
                reason: "decode failed: bad\theader".to_string(),
            }),
            "a reason is the rest of the line"
        );
        for junk in [
            "",
            "ok",
            "ok\t/p/a.jpg",
            "ok\t\tout",
            "done\t/p/a.jpg\t",
            "exported 3 of 3 files",
            "/p/a.jpg",
        ] {
            assert_eq!(parse_line(junk), None, "{junk:?}");
        }
    }

    fn tally(lines: &[&str]) -> Tally {
        let mut tally = Tally::default();
        for reply in lines.iter().filter_map(|line| parse_line(line)) {
            tally.add(&reply);
        }
        tally
    }

    #[test]
    fn the_lines_add_up_to_the_toast() {
        let mut lines = vec!["ok\t/p/a.CR2\t/p/a-v1.jpg"; 12];
        lines.push("skip\t/p/x.png\tnothing to export");
        let t = tally(&lines);
        assert_eq!((t.ok, t.skipped, t.failed), (12, 1, 0));
        assert_eq!(t.summary(Verb::Export), "Exported 12 photos, 1 skipped");

        let t = tally(&["ok\t/p/a.jpg\t"]);
        assert_eq!(t.summary(Verb::PasteLook), "Pasted the look onto 1 photo");
        assert_eq!(
            t.summary(Verb::Clear),
            "Cleared the stored edits of 1 photo"
        );

        // Nothing done, every file skipped for one reason: the reason.
        let t = tally(&[
            "skip\t/p/a.png\tnothing to export",
            "skip\t/p/b.png\tnothing to export",
        ]);
        assert_eq!(
            t.summary(Verb::Export),
            "Exported no photos, 2 skipped (nothing to export)"
        );
        // Two reasons, or some done: just the count.
        let t = tally(&["skip\t/p/a.png\tnothing to export", "skip\t/p/s\ta folder"]);
        assert_eq!(t.summary(Verb::Export), "Exported no photos, 2 skipped");

        // One failure names its file; more are counted.
        let t = tally(&[
            "ok\t/p/a.jpg\t/p/a-v1.jpg",
            "fail\t/p/IMG_3.CR2\tdecode failed: malformed CR2",
        ]);
        assert_eq!(
            t.summary(Verb::Export),
            "Exported 1 photo, 1 failed — IMG_3.CR2: decode failed: malformed CR2"
        );
        let t = tally(&["fail\t/p/a\tno such file", "fail\t/p/b\tno such file"]);
        assert_eq!(
            t.summary(Verb::Clear),
            "Cleared the stored edits of no photos, 2 failed"
        );
    }

    /// The exit status matters only when no file was answered for: then the
    /// viewer's own `error:` line is the toast, or its status.
    #[test]
    fn a_run_that_never_reached_the_files_says_why() {
        let t = tally(&["fail\t/p/a.jpg\tno such file"]);
        assert_eq!(ended(t.clone(), Some(1), "cleared…"), Ended::Done(t));
        assert_eq!(
            ended(Tally::default(), Some(0), ""),
            Ended::Done(Tally::default())
        );
        assert_eq!(
            ended(
                Tally::default(),
                Some(1),
                "error: no look has been copied (Ctrl+Shift+c in the viewer copies one)\n"
            ),
            Ended::Failed(
                "No look has been copied (Ctrl+Shift+c in the viewer copies one)".to_string()
            )
        );
        assert_eq!(
            ended(
                Tally::default(),
                Some(2),
                "error: unknown option --frob for --export\n\ndelightviewer — view any media file\n\nusage:\n"
            ),
            Ended::Failed("Unknown option --frob for --export".to_string())
        );
        assert_eq!(
            ended(Tally::default(), Some(3), ""),
            Ended::Failed("delightviewer exited with status 3".to_string())
        );
        assert_eq!(
            ended(Tally::default(), None, ""),
            Ended::Failed("delightviewer was stopped".to_string())
        );
    }

    /// A stand-in viewer, a shell script on a `PATH` of its own: found by
    /// name, run with the argv, its lines a step each, its exit and stderr
    /// read; and a cancel kills it rather than waiting it out.
    #[test]
    #[cfg(unix)]
    fn a_stand_in_viewer_drives_the_task() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;

        #[derive(Default)]
        struct Steps(AtomicU64, AtomicU64);
        impl df_core::tasks::ProgressSink for Steps {
            fn set_total(&self, _bytes: u64, files: u64) {
                self.0.store(files, Ordering::SeqCst);
            }
            fn advance(&self, _bytes: u64, files: u64) {
                self.1.fetch_add(files, Ordering::SeqCst);
            }
        }

        let dir = df_core::test_support::TempTree::new("photoedit-viewer");
        assert_eq!(find(dir.path().as_os_str()), None, "not there yet");
        let program = dir.path().join(PROGRAM);
        let script = "#!/bin/sh\n\
            [ \"$1\" = --export ] && [ \"$2\" = -- ] || { echo 'error: bad argv' >&2; exit 2; }\n\
            shift 2\n\
            for f in \"$@\"; do\n\
              case \"$f\" in\n\
                *.slow) sleep 10 ;;\n\
                *.png) printf 'skip\\t%s\\tnothing to export\\n' \"$f\" ;;\n\
                *) printf 'ok\\t%s\\t%s-v1.jpg\\n' \"$f\" \"$f\" ;;\n\
              esac\n\
            done\n\
            echo 'exported' >&2\n";
        std::fs::write(&program, script).expect("write");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        assert_eq!(find(dir.path().as_os_str()), Some(program.clone()));

        let steps = Arc::new(Steps::default());
        let ctx = TaskCtx::with_sink(Arc::new(df_core::tasks::TaskFlags::new()), steps.clone());
        let files = paths(&["/p/one two.jpg", "/p/b.png", "/p/c.CR2"]);
        let Ended::Done(t) = run(&program, Verb::Export, &files, &ctx) else {
            panic!("the run ends done");
        };
        assert_eq!((t.ok, t.skipped, t.failed), (2, 1, 0));
        assert_eq!(steps.0.load(Ordering::SeqCst), 3, "a step per file");
        assert_eq!(steps.1.load(Ordering::SeqCst), 3);

        // A command line the stand-in turns down: its error is the answer.
        assert_eq!(
            run(&program, Verb::Clear, &files, &TaskCtx::detached()),
            Ended::Failed("Bad argv".to_string())
        );

        // Cancelled mid-file: killed, not waited out.
        let ctx = TaskCtx::detached();
        let flags = ctx.flags();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            flags.cancel();
        });
        let started = std::time::Instant::now();
        let ended = run(&program, Verb::Export, &paths(&["/p/a.slow"]), &ctx);
        canceller.join().expect("join");
        assert_eq!(ended, Ended::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(5), "killed");

        // No such program.
        assert_eq!(
            run(
                &dir.path().join("gone"),
                Verb::Export,
                &files,
                &TaskCtx::detached()
            ),
            Ended::Failed(NOT_INSTALLED.to_string())
        );
    }
}
