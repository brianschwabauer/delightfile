//! Where a user's files of each kind live, by the XDG base-directory rules with
//! `$HOME` fallbacks — Linux's convention, and what yazi uses on macOS too, so
//! macOS gives the same answers but for its runtime directory
//! (`platform/macos/dirs.rs`).
//!
//! Each function is the rule one of the callers used inline before the seam,
//! so the answers are exactly the ones they gave: a set-but-empty variable
//! counts as unset, and a relative one is taken as it is (the trash, which the
//! spec says must ignore a relative `$XDG_DATA_HOME`, keeps its own rule).
//! Every function reads the environment when called; nothing is cached, so a
//! test that sets a variable sees it.

use std::ffi::OsString;
use std::path::PathBuf;

/// `$name`, unless it is unset or empty.
fn set(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

/// `$HOME`, as it is set (an empty one included).
pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// `$XDG_CONFIG_HOME`, else `$HOME/.config`.
pub fn config_dir() -> Option<PathBuf> {
    set("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".config")))
}

/// yazi's configuration folder, whose `vfs.toml` is read before ours:
/// `yazi` under [`config_dir`].
pub fn yazi_config_dir() -> Option<PathBuf> {
    Some(config_dir()?.join("yazi"))
}

/// `$XDG_STATE_HOME`, else `$HOME/.local/state` — `None` when `$HOME` is unset
/// or empty too, which leaves the state store session-only.
pub fn state_dir() -> Option<PathBuf> {
    if let Some(dir) = set("XDG_STATE_HOME") {
        return Some(PathBuf::from(dir));
    }
    let home = set("HOME")?;
    Some(PathBuf::from(home).join(".local").join("state"))
}

/// `$XDG_DATA_HOME`, else `$HOME/.local/share`.
pub fn data_dir() -> Option<PathBuf> {
    match set("XDG_DATA_HOME") {
        Some(dir) => Some(PathBuf::from(dir)),
        None => Some(home()?.join(".local/share")),
    }
}

/// `$XDG_CACHE_HOME`, else `$HOME/.cache`.
pub fn cache_dir() -> Option<PathBuf> {
    set("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".cache")))
}

/// `$XDG_RUNTIME_DIR`, as it is set. The callers differ on what makes one
/// usable (gvfs needs it absolute, the rclone socket only non-empty), so each
/// applies its own test; with none set, each has its own fallback. Linux's
/// alone: macOS, which sets no such variable, answers its `$TMPDIR`.
#[cfg(target_os = "linux")]
pub fn runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
}

/// A folder every desktop makes under home, wherever the user has put it:
/// `user-dirs.dirs` beside the configuration, which `xdg-user-dirs` writes and
/// every file manager reads, else its plain name under home. Linux's alone;
/// a Mac's are always the plain names (`platform/macos/dirs.rs`).
#[cfg(target_os = "linux")]
pub fn user_folder(which: crate::path::UserFolder) -> Option<PathBuf> {
    let home = home()?;
    let text = config_dir()
        .and_then(|dir| std::fs::read_to_string(dir.join("user-dirs.dirs")).ok())
        .unwrap_or_default();
    Some(user_folder_in(&text, which, &home).unwrap_or_else(|| home.join(which.name())))
}

/// The line of `user-dirs.dirs` that says where `which` is:
/// `XDG_DOWNLOAD_DIR="$HOME/Downloads"`, or an absolute path — the two forms
/// its own header allows.
#[cfg(target_os = "linux")]
fn user_folder_in(
    text: &str,
    which: crate::path::UserFolder,
    home: &std::path::Path,
) -> Option<PathBuf> {
    use crate::path::UserFolder as F;
    let key = match which {
        F::Desktop => "XDG_DESKTOP_DIR=",
        F::Documents => "XDG_DOCUMENTS_DIR=",
        F::Downloads => "XDG_DOWNLOAD_DIR=",
        F::Music => "XDG_MUSIC_DIR=",
        F::Pictures => "XDG_PICTURES_DIR=",
        F::Videos => "XDG_VIDEOS_DIR=",
    };
    let value = text
        .lines()
        .find_map(|line| line.trim_start().strip_prefix(key))?
        .trim()
        .trim_matches('"');
    match value.strip_prefix("$HOME") {
        // `"$HOME/"` is how a folder is turned off, and is home itself.
        Some(rest) => Some(home.join(rest.trim_matches('/'))),
        None if value.starts_with('/') => Some(PathBuf::from(value)),
        None => None,
    }
}

/// The system's temporary directory (`$TMPDIR`, else `/tmp`).
pub fn temp_dir() -> Option<PathBuf> {
    Some(std::env::temp_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `user-dirs.dirs` as `xdg-user-dirs` writes it, its two forms and the
    /// way it turns a folder off.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_users_folders_are_where_the_desktop_put_them() {
        use crate::path::UserFolder as F;
        let text = "# written by xdg-user-dirs\nXDG_DESKTOP_DIR=\"$HOME/\"\n\
                    XDG_DOWNLOAD_DIR=\"$HOME/In/Box\"\nXDG_MUSIC_DIR=\"/srv/music\"\n";
        let home = std::path::Path::new("/home/sam");
        let at = |which| user_folder_in(text, which, home);
        assert_eq!(at(F::Downloads), Some(PathBuf::from("/home/sam/In/Box")));
        assert_eq!(at(F::Music), Some(PathBuf::from("/srv/music")));
        assert_eq!(at(F::Desktop), Some(home.join("")));
        assert_eq!(at(F::Pictures), None);
    }

    /// The state file's pure rule (kept for tests and df-app's portal) and the
    /// directory the store actually uses cannot drift apart.
    #[test]
    fn the_state_directory_is_the_state_files_own_rule() {
        let rule = crate::state::state_path_from(
            std::env::var_os("XDG_STATE_HOME"),
            std::env::var_os("HOME"),
        );
        assert_eq!(
            state_dir().map(|dir| dir.join("delightfile").join("state")),
            rule
        );
    }
}
