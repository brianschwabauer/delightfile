//! What a fresh install ships on Linux: the openers, the rules that pick
//! among them, and the `g` bookmarks
//! (`plans/other-platforms/05-defaults-and-config.md` §2, §6).
//!
//! **A row is as many programs as can answer it, the best first**, as on
//! Windows: [`openers`] keeps, per row, the first whose program is on `PATH`
//! when the config is built (once a start), and a row none of whose programs
//! is here is not shipped, so `O` never offers a choice that would do nothing.
//! The best first is Brian's yazi config — Zed, ghostty, Chrome, delightviewer —
//! and on a machine with all of those the table is that config. Elsewhere the
//! two rows that lead a rule, `zed` and `delightviewer`, come down to the
//! desktop's own default (`xdg-open`), which is what Enter should do on a
//! machine this program knows nothing about.
//!
//! **Launching.** df-app runs an opener in a session of its own
//! (`df-app/src/platform/linux/open.rs`), so nothing here says `setsid`. Under
//! uwsm the program goes to the compositor through `uwsm-app`, which puts it
//! in a scope of its own; without uwsm it is run as it is.
//!
//! **Terminals** each have their own words for "run this" and "start there"
//! ([`TERMINALS`]). `$TERMINAL` decides when it is set and installed.

use std::path::Path;

pub use crate::config::{DEFAULT_BOOKMARKS as BOOKMARKS, DEFAULT_RULES as RULES};

/// One command a row may come down to.
struct Candidate {
    /// The program that has to be on `PATH`; empty for a builtin.
    program: &'static str,
    /// What follows the program in the command.
    args: &'static str,
    description: &'static str,
}

const fn run(program: &'static str, args: &'static str, description: &'static str) -> Candidate {
    Candidate {
        program,
        args,
        description,
    }
}

/// The desktop's own answer, which `zed` and `delightviewer` fall back to. The
/// same words as the `open` row, so a rule that names both offers it once
/// ([`crate::config::Config::openers_for`]).
const DESKTOP: Candidate = run("xdg-open", r#""$1""#, "Open");

/// The openers that are one program over the files: id, blocking, candidates.
///
/// `edit`, `terminal-here` and `terminal-at` are made in [`openers_with`], from
/// whichever terminal is here. `builtin:` names a job delightfile does itself:
/// the three extracts fill the gap PLAN §6 calls out — yazi shells out to a
/// plugin, and the config being ported has no archive rule at all — and `print`
/// puts up the print card (Linux's is the only platform that prints yet).
const CANDIDATES: &[(&str, bool, &[Candidate])] = &[
    (
        "zed",
        false,
        &[
            run("zeditor", r#""$@""#, "Open in Zed"),
            run("zed", r#""$@""#, "Open in Zed"),
            DESKTOP,
        ],
    ),
    (
        "zed-workspace",
        false,
        &[
            run("zeditor", r#""$1""#, "Open as a Zed workspace"),
            run("zed", r#""$1""#, "Open as a Zed workspace"),
            run("code", r#""$1""#, "Open in VS Code"),
        ],
    ),
    (
        "open-in-chrome",
        false,
        &[
            run("google-chrome-stable", r#""$@""#, "Open in Chrome"),
            run("google-chrome", r#""$@""#, "Open in Chrome"),
            run("chromium", r#""$@""#, "Open in Chromium"),
            run("firefox", r#""$@""#, "Open in Firefox"),
        ],
    ),
    (
        "delightviewer",
        false,
        &[run("delightviewer", r#"--autoplay "$1""#, "Open"), DESKTOP],
    ),
    (
        "delightviewer-edit",
        false,
        &[run("delightviewer", r#"--edit "$1""#, "Edit")],
    ),
    (
        "edit-image",
        false,
        &[
            run("pinta", r#""$@""#, "Edit in Pinta"),
            run("gimp", r#""$@""#, "Edit in GIMP"),
            run("krita", r#""$@""#, "Edit in Krita"),
        ],
    ),
    (
        "set-wallpaper",
        false,
        &[run(
            "system-cmd-wallpaper-set",
            r#""$1""#,
            "Set as wallpaper",
        )],
    ),
    (
        "optimize-avif",
        false,
        &[run(
            "system-cmd-image-optimize-yazi",
            r#""$@""#,
            "Optimize to AVIF",
        )],
    ),
    (
        "bulk-rename",
        true,
        &[
            run("zeditor", r#"--new --wait "$@""#, "Bulk rename in Zed"),
            run("zed", r#"--new --wait "$@""#, "Bulk rename in Zed"),
            run(
                "code",
                r#"--new-window --wait "$@""#,
                "Bulk rename in VS Code",
            ),
        ],
    ),
    ("open", false, &[DESKTOP]),
    (
        "play",
        false,
        &[
            run("mpv", r#"--force-window "$@""#, "Play in mpv"),
            run("vlc", r#""$@""#, "Play in VLC"),
        ],
    ),
    (
        "extract",
        false,
        &[run("", "builtin:extract", "Extract to folder")],
    ),
    (
        "extract-here",
        false,
        &[run("", "builtin:extract-here", "Extract here")],
    ),
    (
        "extract-merged",
        false,
        &[run(
            "",
            "builtin:extract-merged",
            "Extract all into one folder",
        )],
    ),
    ("print", false, &[run("", "builtin:print", "Print…")]),
];

/// A terminal, what comes between it and a command to run, and how it is told
/// the folder to start in (`{}` is the folder, quoted). A terminal with no way
/// to be told starts where it is run, which is that folder for `Ctrl+t`.
struct Terminal {
    program: &'static str,
    exec: &'static str,
    folder: &'static str,
}

const fn terminal(program: &'static str, exec: &'static str, folder: &'static str) -> Terminal {
    Terminal {
        program,
        exec,
        folder,
    }
}

/// The terminals known here, tried in this order when `$TERMINAL` does not say.
const TERMINALS: &[Terminal] = &[
    terminal("ghostty", "-e", "--working-directory={}"),
    terminal("kitty", "--", "--directory={}"),
    terminal("alacritty", "-e", "--working-directory {}"),
    terminal("foot", "--", "--working-directory={}"),
    terminal("wezterm", "start --", "start --cwd {}"),
    terminal("ptyxis", "--", "--new-window --working-directory={}"),
    terminal("gnome-terminal", "--", "--working-directory={}"),
    terminal("konsole", "-e", "--workdir {}"),
    terminal("xfce4-terminal", "-x", "--working-directory={}"),
    terminal("x-terminal-emulator", "-e", ""),
    terminal("xterm", "-e", ""),
];

/// The terminal to use: its command, and its row — `$TERMINAL`'s when it names
/// a program that is here, else the first of [`TERMINALS`] that is.
fn pick_terminal(
    has: &dyn Fn(&str) -> bool,
    chosen: Option<&str>,
) -> Option<(String, &'static Terminal)> {
    /// What an unknown terminal is assumed to take: `-e` is xterm's, and the
    /// convention everyone else followed.
    const UNKNOWN: &Terminal = &terminal("", "-e", "");
    if let Some(program) = chosen.map(str::trim).filter(|t| !t.is_empty() && has(t)) {
        let name = Path::new(program).file_name().and_then(|n| n.to_str());
        let row = TERMINALS
            .iter()
            .find(|t| Some(t.program) == name)
            .unwrap_or(UNKNOWN);
        return Some((quoted(program), row));
    }
    let row = TERMINALS.iter().find(|t| has(t.program))?;
    Some((row.program.to_string(), row))
}

/// `word` as one word of a shell line.
fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./+".contains(c);
    if word.chars().all(plain) {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// Whether `program` is there to be run: on `PATH`, or at the path it is.
fn installed(program: &str) -> bool {
    use crate::platform::process::is_executable;
    if program.contains('/') {
        return is_executable(Path::new(program));
    }
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| is_executable(&dir.join(program)))
    })
}

/// What goes in front of a program that is started and left: `uwsm-app` where
/// there is one.
fn launch(has: &dyn Fn(&str) -> bool) -> &'static str {
    if has("uwsm-app") {
        "uwsm-app -- "
    } else {
        ""
    }
}

/// `command` in a terminal of its own, for something that has questions to ask;
/// `None` where there is no terminal. Its `"$1"` and `"$@"` are the opener's.
pub fn in_terminal(command: &str) -> Option<String> {
    let chosen = std::env::var("TERMINAL").ok();
    in_terminal_with(&installed, chosen.as_deref(), command)
}

fn in_terminal_with(
    has: &dyn Fn(&str) -> bool,
    chosen: Option<&str>,
    command: &str,
) -> Option<String> {
    let (program, row) = pick_terminal(has, chosen)?;
    Some(format!("{}{program} {} {command}", launch(has), row.exec))
}

/// A row of the opener table: id, command, blocking, description.
pub type Row = (&'static str, String, bool, &'static str);

/// The openers a fresh install ships, one command per row: each row's first
/// command whose program is here, and no row where none of them is.
pub fn openers() -> Vec<Row> {
    let chosen = std::env::var("TERMINAL").ok();
    openers_with(&installed, chosen.as_deref())
}

/// The table on a machine with every program in it: what the rules are tested
/// against, whatever the machine the tests run on has.
pub fn openers_with_everything() -> Vec<Row> {
    openers_with(&|_| true, None)
}

fn openers_with(has: &dyn Fn(&str) -> bool, chosen: Option<&str>) -> Vec<Row> {
    let launch = launch(has);
    let mut rows: Vec<Row> = Vec::new();

    // `edit` gets a terminal, not a wait. yazi runs `$EDITOR` blocking because
    // yazi *is* a terminal and hands over its tty; a window has none to hand
    // over. The editor is read by a plain `sh` inside the terminal so that an
    // `$EDITOR` with arguments (`code --wait`) is split into words, which the
    // user's own shell may not do.
    let editor = ["vi", "nvim", "vim", "nano"]
        .into_iter()
        .find(|editor| has(editor))
        .unwrap_or("vi");
    let edit = format!(r#"sh -c '${{EDITOR:-{editor}}} "$@"' sh "$@""#);
    if let Some(command) = in_terminal_with(has, chosen, &edit) {
        rows.push(("edit", command, false, "Edit in $EDITOR"));
    }
    if let Some((program, terminal)) = pick_terminal(has, chosen) {
        // The folder, and the file's counterpart: a shell in the directory the
        // file is in, which is where you want one after looking at a file.
        for (id, folder, description) in [
            ("terminal-here", r#""$1""#, "Open a terminal here"),
            ("terminal-at", r#""$(dirname "$1")""#, "Terminal here"),
        ] {
            let folder = terminal.folder.replace("{}", folder);
            let command = format!("{launch}{program} {folder}");
            rows.push((id, command.trim_end().to_string(), false, description));
        }
    }

    for (id, block, candidates) in CANDIDATES {
        let Some(found) = candidates
            .iter()
            .find(|c| c.program.is_empty() || has(c.program))
        else {
            continue;
        };
        let command = match found.program {
            "" => found.args.to_string(),
            // `xdg-open` hands the file on and is done, and a blocking opener
            // is waited for: neither is a program to give a scope to.
            program if *block || program == DESKTOP.program => {
                format!("{program} {}", found.args)
            }
            program => format!("{launch}{program} {}", found.args),
        };
        rows.push((id, command, *block, found.description));
    }
    rows
}

/// The `g` bookmarks a fresh install ships: [`BOOKMARKS`], without a folder of
/// the user's home that is not there.
pub fn bookmarks() -> Vec<crate::config::Bookmark> {
    let home = super::dirs::home();
    BOOKMARKS
        .iter()
        .filter(|(_, path, _)| match (&home, path.strip_prefix("~/")) {
            (Some(home), Some(inside)) => home.join(inside).is_dir(),
            _ => true,
        })
        .map(|(key, path, description)| crate::config::Bookmark::row(key, path, description))
        .collect()
}

/// Rows the platform lays over the shipped keymap: none. Linux's keymap is
/// the table in `keymap/defaults.rs` as it stands.
pub const KEYMAP_OVERRIDES: &[(&str, &str, &str, &str)] = &[];

#[cfg(test)]
mod tests {
    use super::*;

    /// The command of row `id` on a machine that has `programs` and no others.
    fn command(programs: &[&str], chosen: Option<&str>, id: &str) -> Option<(String, String)> {
        openers_with(&|p| programs.contains(&p), chosen)
            .into_iter()
            .find(|row| row.0 == id)
            .map(|row| (row.1, row.3.to_string()))
    }

    /// Brian's machine: the programs his yazi config names, through uwsm.
    #[test]
    fn the_first_choice_wins_where_it_is_installed() {
        let here = [
            "uwsm-app",
            "zeditor",
            "ghostty",
            "delightviewer",
            "xdg-open",
            "vi",
        ];
        let command = |id| command(&here, Some("ghostty"), id).map(|c| c.0);
        assert_eq!(
            command("zed").as_deref(),
            Some(r#"uwsm-app -- zeditor "$@""#)
        );
        assert_eq!(
            command("delightviewer").as_deref(),
            Some(r#"uwsm-app -- delightviewer --autoplay "$1""#)
        );
        assert_eq!(
            command("terminal-at").as_deref(),
            Some(r#"uwsm-app -- ghostty --working-directory="$(dirname "$1")""#)
        );
        assert_eq!(
            command("edit").as_deref(),
            Some(r#"uwsm-app -- ghostty -e sh -c '${EDITOR:-vi} "$@"' sh "$@""#)
        );
        assert_eq!(
            command("bulk-rename").as_deref(),
            Some(r#"zeditor --new --wait "$@""#),
            "a blocking opener is waited for, not handed away"
        );
        assert_eq!(command("play"), None, "no player here, no row");
        assert_eq!(command("edit-image"), None);
    }

    /// A stock GNOME desktop: Enter on text and on a picture is the desktop's
    /// own open, and nothing mentions a program that is not there.
    #[test]
    fn a_plain_desktop_opens_with_its_own_defaults() {
        let here = ["xdg-open", "gnome-terminal", "firefox", "nano"];
        for id in ["zed", "delightviewer", "open"] {
            assert_eq!(
                command(&here, None, id),
                Some((r#"xdg-open "$1""#.to_string(), "Open".to_string())),
                "{id}"
            );
        }
        assert_eq!(
            command(&here, None, "terminal-here")
                .map(|c| c.0)
                .as_deref(),
            Some(r#"gnome-terminal --working-directory="$1""#)
        );
        assert_eq!(
            command(&here, None, "edit").map(|c| c.0).as_deref(),
            Some(r#"gnome-terminal -- sh -c '${EDITOR:-nano} "$@"' sh "$@""#)
        );
        assert_eq!(
            command(&here, None, "open-in-chrome")
                .map(|c| c.1)
                .as_deref(),
            Some("Open in Firefox")
        );
        for (id, command, ..) in openers_with(&|p| here.contains(&p), None) {
            for missing in [
                "uwsm",
                "zed",
                "ghostty",
                "chrome-",
                "delightviewer",
                "system-cmd",
            ] {
                assert!(!command.contains(missing), "{id}: {command}");
            }
        }
    }

    #[test]
    fn terminal_variable_decides_when_it_can() {
        let here = |p: &str| ["ghostty", "kitty", "/opt/my term", "st"].contains(&p);
        let picked = |chosen| pick_terminal(&here, chosen).map(|(program, _)| program);
        assert_eq!(picked(None).as_deref(), Some("ghostty"));
        assert_eq!(picked(Some("kitty")).as_deref(), Some("kitty"));
        assert_eq!(
            picked(Some("missing")).as_deref(),
            Some("ghostty"),
            "one that is not installed is not a terminal"
        );
        assert_eq!(
            picked(Some("/opt/my term")).as_deref(),
            Some("'/opt/my term'")
        );
        // One nobody here has heard of gets the flag everyone copied.
        assert_eq!(
            in_terminal_with(&here, Some("st"), "gio mount").as_deref(),
            Some("st -e gio mount")
        );
        assert!(pick_terminal(&|_| false, Some("ghostty")).is_none());
    }

    /// Every rule leads somewhere on a machine with nothing but `xdg-open`.
    #[test]
    fn no_rule_is_left_empty() {
        let ids: Vec<&str> = openers_with(&|p| p == "xdg-open", None)
            .iter()
            .map(|row| row.0)
            .collect();
        for (_, pattern, openers) in RULES {
            assert!(
                openers.iter().any(|id| ids.contains(id)),
                "{pattern} opens nothing"
            );
        }
    }
}
