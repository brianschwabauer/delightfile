//! The desktop's own thumbnail cache, `~/.cache/thumbnails`: the one every
//! freedesktop file manager reads and writes (the *Thumbnail Managing
//! Standard*, 0.9).
//!
//! [`super::cache`] is the handshake with yazi and delightviewer. It lives in
//! the temporary directory, which is emptied at every boot, and that is fine
//! for a picture that costs a few milliseconds to make again. A video's frame
//! and a PDF's page cost far more, so the grid keeps those here: made once,
//! still there next week, and already there when Nautilus or Dolphin made them
//! first.
//!
//! ## The scheme
//!
//! A PNG at `<size>/<md5 of the file's URI>.png`, 256, 512 or 1024 pixels at
//! most on a side by which folder it is in, carrying two text chunks: the URI
//! and the source's modification time in whole seconds. Unlike yazi's names,
//! these say nothing about the file's contents, so freshness is a comparison:
//! an entry whose `Thumb::MTime` is not the file's is stale and is a miss.
//!
//! The hash is of the URI as GLib spells it, byte for byte, because a `%3B`
//! where another program wrote `;` is another file name and nobody would find
//! the other's work ([`uri`]).
//!
//! The standard has everything here private to the user, 0700 and 0600, since a
//! thumbnail shows what a 0600 file holds. [`crate::platform::socket::private_dir`]
//! makes the folders so.

use std::path::{Path, PathBuf};

use crate::archive::write::crc32::crc32;
use crate::platform;

/// The folders a tile can use, best first: 512, 1024, 256 pixels. The 128-pixel
/// `normal` is left out; it would be drawn at more than twice its size.
const READ_SIZES: [&str; 3] = ["x-large", "xx-large", "large"];

/// The folder delightfile writes to, and the longest side a picture in it has.
const WRITE_SIZE: &str = "x-large";
pub const WRITE_SIDE: u32 = 512;

/// The most bytes of a thumbnail read to check it. A 1024-pixel PNG of noise is
/// 4 MB; anything past this is not a thumbnail.
const MAX_THUMB_BYTES: u64 = 8 * 1024 * 1024;

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

fn root() -> Option<PathBuf> {
    Some(platform::dirs::cache_dir()?.join("thumbnails"))
}

/// The current thumbnail for `path`, if any program has made one.
pub fn shared_thumb(path: &Path) -> Option<PathBuf> {
    find_in(&root()?, path)
}

fn find_in(root: &Path, path: &Path) -> Option<PathBuf> {
    let modified = modified_secs(path)?;
    let name = format!("{}.png", md5_hex(uri(path).as_bytes()));
    READ_SIZES
        .iter()
        .map(|size| root.join(size).join(&name))
        .find(|candidate| is_current(candidate, modified))
}

/// Keep `png` as the thumbnail of `path`. It must be a PNG no larger than
/// [`WRITE_SIDE`] on a side. A failure costs making the picture again.
///
/// `modified` is the source's [`modified_secs`] from *before* the picture was
/// made, so a file written while its thumbnail was being drawn is left with a
/// stale entry rather than a wrong one that looks current.
pub fn store_shared_thumb(path: &Path, modified: i64, png: &[u8]) -> std::io::Result<()> {
    let Some(root) = root() else {
        return Ok(());
    };
    store_in(&root, path, modified, png)
}

fn store_in(root: &Path, path: &Path, modified: i64, png: &[u8]) -> std::io::Result<()> {
    // A thumbnail of a thumbnail is what the standard asks nobody to make.
    if path.starts_with(root) {
        return Ok(());
    }
    let uri = uri(path);
    let Some(tagged) = with_text(
        png,
        &[
            ("Thumb::URI", &uri),
            ("Thumb::MTime", &modified.to_string()),
            ("Software", "delightfile"),
        ],
    ) else {
        return Err(std::io::Error::other("not a PNG"));
    };
    let dir = root.join(WRITE_SIZE);
    // A folder that is there is used as it stands: it may be a link the user
    // made to a bigger disk, and it is in their own home.
    if !dir.is_dir() {
        platform::socket::private_dir(&dir, platform::user::uid())?;
    }
    let target = dir.join(format!("{}.png", md5_hex(uri.as_bytes())));
    let temp = target.with_extension(format!("df{}.tmp", std::process::id()));
    let written = std::fs::write(&temp, &tagged).and_then(|()| std::fs::rename(&temp, &target));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// The file's modification time in whole seconds, which is all the standard
/// records. `None` when it cannot be stat'd.
pub fn modified_secs(path: &Path) -> Option<i64> {
    let meta = std::fs::metadata(path).ok()?;
    meta.is_file().then(|| platform::meta::mtime(&meta))
}

/// Whether the PNG at `thumb` says it was made from a file modified at
/// `modified`.
fn is_current(thumb: &Path, modified: i64) -> bool {
    let Ok(meta) = std::fs::metadata(thumb) else {
        return false;
    };
    if !meta.is_file() || meta.len() > MAX_THUMB_BYTES {
        return false;
    }
    let Ok(bytes) = std::fs::read(thumb) else {
        return false;
    };
    text_of(&bytes, "Thumb::MTime")
        // GNOME writes whole seconds; KDE has written a fraction.
        .and_then(|value| value.split('.').next()?.trim().parse::<i64>().ok())
        == Some(modified)
}

/// `path` as the `file://` URI GLib makes of it (`g_filename_to_uri`): every
/// byte kept but the ones its path table does not have, which are `%XX` in
/// capitals. Checked against `Gio.File.get_uri` over all of printable ASCII;
/// note `;`, which a URI path allows and GLib escapes.
fn uri(path: &Path) -> String {
    let mut out = String::from("file://");
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"!$&'()*+,-./:=@_~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

// ── The two text chunks ─────────────────────────────────────────────────────

/// The chunks of a PNG, as `(type, data)`. Stops at the first one that is cut
/// short, so a truncated file gives what it has.
fn chunks(png: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut rest = png.strip_prefix(PNG_SIGNATURE).unwrap_or(&[]);
    std::iter::from_fn(move || {
        let (head, after) = rest.split_at_checked(8)?;
        let (length, kind) = head.split_at(4);
        let length = u32::from_be_bytes(length.try_into().ok()?) as usize;
        let (data, after) = after.split_at_checked(length)?;
        rest = after.get(4..)?;
        Some((kind, data))
    })
}

/// The value of the text chunk called `key`.
fn text_of(png: &[u8], key: &str) -> Option<String> {
    chunks(png)
        .filter(|(kind, _)| *kind == b"tEXt")
        .find_map(|(_, data)| {
            let value = data.strip_prefix(key.as_bytes())?.strip_prefix(&[0])?;
            Some(String::from_utf8_lossy(value).into_owned())
        })
}

/// `png` with these text chunks put in behind its header. `None` when it is not
/// a PNG.
fn with_text(png: &[u8], text: &[(&str, &str)]) -> Option<Vec<u8>> {
    let (kind, header) = chunks(png).next()?;
    if kind != b"IHDR" {
        return None;
    }
    // Signature, then the header chunk: length, type, data, checksum.
    let after = PNG_SIGNATURE.len() + 8 + header.len() + 4;
    let mut out = png[..after].to_vec();
    for (key, value) in text {
        let mut body = b"tEXt".to_vec();
        body.extend_from_slice(key.as_bytes());
        body.push(0);
        body.extend_from_slice(value.as_bytes());
        let length = u32::try_from(body.len() - 4).ok()?;
        out.extend_from_slice(&length.to_be_bytes());
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }
    out.extend_from_slice(&png[after..]);
    Some(out)
}

// ── MD5 ─────────────────────────────────────────────────────────────────────

/// MD5 (RFC 1321) in hex. A file name, not a safeguard: the standard names
/// thumbnails with it.
fn md5_hex(bytes: &[u8]) -> String {
    const SHIFTS: [[u32; 4]; 4] = [
        [7, 12, 17, 22],
        [5, 9, 14, 20],
        [4, 11, 16, 23],
        [6, 10, 15, 21],
    ];
    let mut state: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    let mut message = bytes.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&(bytes.len() as u64).wrapping_mul(8).to_le_bytes());
    for block in message.as_chunks::<64>().0 {
        let words = block.as_chunks::<4>().0;
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64usize {
            let (mix, word) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            // The RFC's table: the integer part of 2^32 · |sin(i + 1)|.
            let sine = (((i + 1) as f64).sin().abs() * 4_294_967_296.0) as u32;
            let sum = a
                .wrapping_add(mix)
                .wrapping_add(sine)
                .wrapping_add(u32::from_le_bytes(words[word]));
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(sum.rotate_left(SHIFTS[i / 16][i % 4]));
        }
        for (total, part) in state.iter_mut().zip([a, b, c, d]) {
            *total = total.wrapping_add(part);
        }
    }
    state
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // tests: panicking on setup failure is the point

    use super::*;
    use crate::test_support::TempTree;

    /// A PNG as far as this module looks: signature, header, end.
    fn png() -> Vec<u8> {
        let mut out = PNG_SIGNATURE.to_vec();
        for (kind, data) in [(b"IHDR", vec![0u8; 13]), (b"IEND", Vec::new())] {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let mut body = kind.to_vec();
            body.extend_from_slice(&data);
            out.extend_from_slice(&body);
            out.extend_from_slice(&crc32(&body).to_be_bytes());
        }
        out
    }

    #[test]
    fn md5_gives_the_rfcs_own_answers() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            ),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    /// The example the standard itself gives.
    #[cfg(unix)]
    #[test]
    fn the_name_is_the_one_the_standard_gives() {
        assert_eq!(
            md5_hex(uri(Path::new("/home/jens/photos/me.png")).as_bytes()),
            "c6ee772d9e49320e97ec29a7eb5b1697"
        );
    }

    /// What `Gio.File.new_for_path(…).get_uri()` answers for the same path.
    #[cfg(unix)]
    #[test]
    fn a_uri_is_spelled_as_glib_spells_it() {
        assert_eq!(
            uri(Path::new(
                "/tmp/!\"#$%&'()*+,-.0:;<=>?@A[\\]^_`a{|}~ \u{e9}"
            )),
            "file:///tmp/!%22%23$%25&'()*+,-.0:%3B%3C=%3E%3F@A%5B%5C%5D%5E_%60a%7B%7C%7D~%20%C3%A9"
        );
    }

    #[test]
    fn a_stored_thumbnail_is_found_until_the_file_changes() {
        let tree = TempTree::new("shared-thumbs");
        let root = tree.path().join("cache/thumbnails");
        let film = tree.file("a film.mp4", b"frames");
        let modified = modified_secs(&film).unwrap();
        assert!(find_in(&root, &film).is_none());

        store_in(&root, &film, modified, &png()).unwrap();
        let found = find_in(&root, &film).expect("what was stored is found");
        let bytes = std::fs::read(&found).unwrap();
        assert_eq!(text_of(&bytes, "Thumb::URI").unwrap(), uri(&film));
        assert_eq!(
            chunks(&bytes).last().unwrap().0,
            b"IEND",
            "the chunks behind the text are whole"
        );

        // Any other time and it is stale, however it got there.
        store_in(&root, &film, modified - 1, &png()).unwrap();
        assert!(find_in(&root, &film).is_none());
    }

    #[test]
    fn a_thumbnail_is_not_made_of_a_thumbnail() {
        let tree = TempTree::new("shared-thumbs-self");
        let root = tree.path().join("thumbnails");
        let inside = tree.file("thumbnails/x-large/abc.png", b"x");
        store_in(&root, &inside, 0, &png()).unwrap();
        assert_eq!(std::fs::read_dir(root.join("x-large")).unwrap().count(), 1);
    }

    #[test]
    fn bytes_that_are_no_png_are_refused_and_never_panic() {
        let whole = with_text(&png(), &[("k", "v")]).unwrap();
        for cut in 0..whole.len() {
            let _ = text_of(&whole[..cut], "k");
        }
        assert!(with_text(b"GIF89a", &[]).is_none());
        assert_eq!(text_of(b"GIF89a", "k"), None);
    }
}
