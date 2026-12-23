//! Running a snippet on Linux and macOS: `$SHELL -c '<snippet>' delightfile
//! <path>…`, the mechanism `crate::open`'s essay describes, moved here
//! unchanged. How a child is detached from the window is each target's own:
//! `setsid` in front of the argv on Linux
//! ([`crate::platform::open::detached_argv`]), a process group of its own on
//! macOS ([`crate::platform::open::detach`]). Either way the child is
//! delightfile's until it exits, and [`crate::open::watch`] collects it then.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::open::Failed;
use crate::platform::open::{detach, detached_argv};

/// `$0` for every snippet delightfile runs.
const ARGV0: &str = "delightfile";

/// The shell, in `$SHELL` order of preference. POSIX `sh` is the fallback
/// because it is the one binary that is definitely there.
pub fn shell_program() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/bin/sh".to_string())
}

/// The shell an opener's command is for: the user's, unless it is one that does
/// not read `"$1"` and `"$@"`. fish spells them `$argv`, and csh and nushell
/// something else again, so under those every opener would open nothing; `sh`
/// reads them everywhere. A typed line is still the user's own shell's.
fn opener_shell(shell: String) -> String {
    const POSIX: [&str; 8] = ["sh", "bash", "zsh", "dash", "ash", "ksh", "mksh", "busybox"];
    let name = Path::new(&shell).file_name().and_then(|n| n.to_str());
    if name.is_some_and(|name| POSIX.contains(&name)) {
        shell
    } else {
        "/bin/sh".to_string()
    }
}

/// The full argv for running `snippet` over `paths`.
///
/// Pure, and the reason it is: the argument order *is* the contract with every
/// opener rule in the shipped config (`"$@"`, `"$1"`), and getting `$0` wrong
/// would silently shift every one of them by one.
pub fn shell_argv(shell: &str, snippet: &str, paths: &[PathBuf]) -> Vec<String> {
    let mut argv = vec![
        shell.to_string(),
        "-c".to_string(),
        snippet.to_string(),
        ARGV0.to_string(),
    ];
    argv.extend(paths.iter().map(|p| p.to_string_lossy().into_owned()));
    argv
}

fn command_from(argv: &[String], cwd: &Path) -> Option<Command> {
    let (program, args) = argv.split_first()?;
    let mut command = Command::new(program);
    command.args(args).current_dir(cwd);
    Some(command)
}

/// Start an opener's `snippet` and do not wait for it. `failed` is told when it
/// ends badly soon after ([`crate::open::watch`]).
///
/// `rows` is the file the listing's order is in ([`crate::open::write_rows`]).
pub fn spawn_detached(
    snippet: &str,
    paths: &[PathBuf],
    cwd: &Path,
    rows: Option<&Path>,
    failed: Failed,
) -> std::io::Result<()> {
    start(
        &opener_shell(shell_program()),
        snippet,
        paths,
        cwd,
        rows,
        failed,
    )
}

fn start(
    shell: &str,
    snippet: &str,
    paths: &[PathBuf],
    cwd: &Path,
    rows: Option<&Path>,
    failed: Failed,
) -> std::io::Result<()> {
    let argv = detached_argv(shell_argv(shell, snippet, paths));
    let mut command =
        command_from(&argv, cwd).ok_or_else(|| std::io::Error::other("empty command"))?;
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(rows) = rows {
        command.env(crate::open::ROWS_ENV, rows);
    }
    detach(&mut command);
    crate::open::watch(command.spawn()?, failed);
    Ok(())
}

/// Run a `block = true` opener's `snippet` to completion. Called on a task
/// worker, never on the UI thread.
pub fn run_blocking(snippet: &str, paths: &[PathBuf], cwd: &Path) -> std::io::Result<i32> {
    finish(&opener_shell(shell_program()), snippet, paths, cwd)
}

fn finish(shell: &str, snippet: &str, paths: &[PathBuf], cwd: &Path) -> std::io::Result<i32> {
    let argv = shell_argv(shell, snippet, paths);
    let mut command =
        command_from(&argv, cwd).ok_or_else(|| std::io::Error::other("empty command"))?;
    let status = command.status()?;
    // What a shell's `$?` would say, a signalled child's 128 + signal included.
    Ok(df_core::platform::process::exit_code(&status))
}

/// A typed `;` line: a snippet as an opener is, in the user's own shell.
pub fn spawn_typed(
    line: &str,
    paths: &[PathBuf],
    cwd: &Path,
    failed: Failed,
) -> std::io::Result<()> {
    start(&shell_program(), line, paths, cwd, None, failed)
}

/// A typed `:` line: a snippet as a blocking opener is, in the user's own shell.
pub fn run_typed(line: &str, paths: &[PathBuf], cwd: &Path) -> std::io::Result<i32> {
    finish(&shell_program(), line, paths, cwd)
}

/// `builtin:shell-open`, which no opener table here names: unsupported, and
/// the window says the builtin is not one it knows, as it always has.
pub fn shell_open(_target: &std::ffi::OsStr) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

/// `builtin:shell-open-with`, which no opener table here names either.
pub fn shell_open_with(_target: &std::ffi::OsStr) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

/// Whether `builtin:font-install` is something this platform does: not
/// here, where no opener table names it (Windows' is the shell's `install`
/// verb, W4.43).
pub const INSTALLS_FONTS: bool = false;

/// The shell's `install` verb, which Windows has and this platform has not:
/// unsupported ([`INSTALLS_FONTS`]).
pub fn install_verb(_path: &Path, _done: &dyn Fn() -> bool) -> std::io::Result<bool> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_opener_is_never_given_to_a_shell_that_cannot_read_it() {
        let shell = |s: &str| opener_shell(s.to_string());
        assert_eq!(shell("/usr/bin/zsh"), "/usr/bin/zsh");
        assert_eq!(shell("/bin/bash"), "/bin/bash");
        assert_eq!(shell("/usr/bin/fish"), "/bin/sh");
        assert_eq!(shell("/usr/bin/nu"), "/bin/sh");
        assert_eq!(shell("tcsh"), "/bin/sh");
    }

    /// The contract every opener rule in the shipped config depends on: the
    /// snippet is `-c`'s argument, `$0` is delightfile, and the paths start at
    /// `$1` — never spliced into the string.
    #[test]
    fn paths_reach_the_shell_as_arguments() {
        let paths = vec![
            PathBuf::from("/home/brian/a b.txt"),
            PathBuf::from("/home/brian/; rm -rf ~"),
        ];
        let argv = shell_argv("/bin/zsh", r#"zeditor "$@""#, &paths);
        assert_eq!(
            argv,
            vec![
                "/bin/zsh".to_string(),
                "-c".to_string(),
                r#"zeditor "$@""#.to_string(),
                "delightfile".to_string(),
                "/home/brian/a b.txt".to_string(),
                "/home/brian/; rm -rf ~".to_string(),
            ],
            "a semicolon in a file name is a character in an argument, not a command"
        );
        // `$1` is the first path, which is what the single-file openers use.
        assert_eq!(argv[4], "/home/brian/a b.txt");
        // …and with no selection the snippet still runs, with no positionals.
        assert_eq!(shell_argv("/bin/sh", "ls", &[]).len(), 4);
    }
}
