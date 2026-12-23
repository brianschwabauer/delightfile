//! Running a snippet on Linux: the shell body Linux and macOS share
//! ([`crate::platform::unix::open`]), detached through `setsid`.
//!
//! Detaching (PLAN §6's "launched detached") is `setsid`: what is started gets
//! a session of its own, so quitting the file manager, or the terminal it was
//! run from, sends nothing to it and it stays up. It is a real program
//! rather than a `pre_exec` closure because the workspace lints
//! `unsafe_code = "warn"`, and this does not need unsafe to be correct.

use std::path::PathBuf;

pub use crate::platform::unix::open::*;

/// Wrap an argv so the child leaves delightfile's session.
///
/// Without `--fork`, on purpose. A child just started leads no process group,
/// so `setsid` makes the session and *execs* the program in place: the child
/// this process holds is the shell running the opener, and how it ended is
/// known ([`crate::open::watch`]). With `--fork` that was the grandchild's to
/// know, and an opener whose program was missing failed in silence.
///
/// `setsid` is util-linux and is on every machine this targets; if it is
/// somehow not there the command still runs — just in our session, which is
/// worse than detached and much better than not opening the file.
pub fn detached_argv(argv: Vec<String>) -> Vec<String> {
    if which("setsid").is_none() {
        return argv;
    }
    let mut out = vec!["setsid".to_string()];
    out.extend(argv);
    out
}

/// Nothing to set on the command: `setsid` in the argv is the detaching
/// ([`detached_argv`]).
pub fn detach(_command: &mut std::process::Command) {}

/// Is `name` on `$PATH`?
fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detaching_only_prefixes_what_it_can_find() {
        let argv = shell_argv("/bin/sh", "true", &[]);
        let detached = detached_argv(argv.clone());
        if which("setsid").is_some() {
            assert_eq!(detached[0], "setsid");
            assert_eq!(&detached[1..], &argv[..]);
        } else {
            assert_eq!(detached, argv, "no setsid: still open the file");
        }
    }

    /// A launched program is in a session of its own: neither quitting nor the
    /// terminal delightfile was run from reaches it.
    #[test]
    fn a_launched_program_has_its_own_session() {
        let dir = std::env::temp_dir().join(format!("df-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let note = dir.join("stat");
        let (tx, rx) = std::sync::mpsc::channel();
        spawn_detached(
            r#"cat /proc/$$/stat > "$1"; exit 3"#,
            std::slice::from_ref(&note),
            &dir,
            None,
            Box::new(move |code| tx.send(code).expect("sent")),
        )
        .expect("spawned");
        // The exit is the shell's own, seen through `setsid`.
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(10)), Ok(3));
        if which("setsid").is_some() {
            // `pid (comm) state ppid pgrp session …`
            let stat = std::fs::read_to_string(&note).expect("the note");
            let pid = stat.split(' ').next().expect("a pid");
            let session = stat.rsplit(") ").next().and_then(|s| s.split(' ').nth(3));
            assert_eq!(session, Some(pid));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
