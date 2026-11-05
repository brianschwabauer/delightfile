//! Snapshots on Linux: ZFS and snapper by walking up from the folder, and
//! Timeshift on every mounted device (`crate::snapshots` has the essay).

use std::path::{Path, PathBuf};

use crate::snapshots::Found;

/// This target looks for snapshots.
pub const SUPPORTED: bool = true;

/// The snapshots around `folder`.
pub fn find(folder: &Path) -> Found {
    crate::snapshots::walk(folder, None, &devices())
}

/// Filesystems a device holds — where Timeshift writes its folder at the top —
/// from `/proc/self/mounts`, with `/` always first. Virtual filesystems,
/// network shares and container overlays never hold one.
fn devices() -> Vec<PathBuf> {
    const DISKS: &[&str] = &[
        "btrfs", "ext4", "ext3", "ext2", "xfs", "zfs", "f2fs", "vfat", "exfat", "ntfs", "ntfs3",
        "fuseblk",
    ];
    let mut out = vec![PathBuf::from("/")];
    let Ok(mounts) = std::fs::read_to_string("/proc/self/mounts") else {
        return out;
    };
    for line in mounts.lines() {
        let mut fields = line.split(' ');
        let (Some(_), Some(at), Some(kind)) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        if DISKS.contains(&kind) {
            let at = PathBuf::from(unescape(at));
            if !out.contains(&at) {
                out.push(at);
            }
        }
    }
    out
}

/// The kernel's octal escapes in a mount point (`\040` for a space).
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let n = (bytes[i + 1] - b'0') * 64 + (bytes[i + 2] - b'0') * 8 + (bytes[i + 3] - b'0');
            out.push(n);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::unescape;

    #[test]
    fn mount_points_lose_their_escapes() {
        assert_eq!(
            unescape("/run/media/brian/My\\040Stick"),
            "/run/media/brian/My Stick"
        );
        assert_eq!(unescape("/home"), "/home");
        assert_eq!(unescape("/odd\\"), "/odd\\");
    }
}
