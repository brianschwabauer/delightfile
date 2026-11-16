//! Camera RAW previews — **the embedded JPEG, and deliberately nothing else.**
//!
//! A quick look at a RAW file is a quick look at the picture the camera
//! already made: every one of these formats carries a full-size JPEG rendered
//! by the camera's own processing, and that is what every quick-look on every
//! platform shows. Demosaicing the sensor data is a different program, one
//! that would need a colour pipeline, a white balance and half a second per
//! file to disagree with the camera about what the picture looks like.
//!
//! Ported from delightviewer's `dlv-doc/src/raw.rs`. The parsers are its; what
//! changed is the error shape — a RAW with no preview is `Ok(None)` here, as
//! an Affinity file with no thumbnail is ([`super::affinity`]) — the
//! [`Orientation`] it answers with, and the preview's own EXIF orientation,
//! which is read by hand rather than by a metadata crate.
//!
//! **Hand-rolled, no libraw**, because what is actually needed is a TIFF
//! directory walk, a box walk and one fixed header — three small parsers
//! against three stable layouts, where the dependency is a C library with a
//! demosaicer attached.
//!
//! Three shapes of file, and the whole module is those three:
//!
//! - **TIFF-based** — dng, cr2, nef, arw, orf, rw2, pef, srw. Walk the IFD
//!   chain *and* every SubIFD, and take the **largest** embedded JPEG of the
//!   ones offered, whether it is pointed at by `JPEGInterchangeFormat` (the
//!   thumbnail tag, which the big preview usually also uses) or by a
//!   single-strip `StripOffsets` on a JPEG-compressed sub-image.
//! - **ISO-BMFF** — cr3, whose preview sits in a `PRVW` box inside a top-level
//!   `uuid` box, with a smaller `THMB` in the `moov`.
//! - **A fixed header** — raf, which states the JPEG's offset and length at
//!   bytes 84 and 88.
//!
//! Every offset the file states is checked against the file's own length and
//! the bytes at it are checked for a JPEG's `FF D8 FF` before anything is
//! decoded — a RAW is a container full of offsets, and one that is not a
//! preview must fail as "no preview here" rather than as a decode error over
//! whatever it did point at. A JPEG whose frame header is the lossless `SOF3`
//! is not a preview either: it is the sensor data, which CR2 and DNG store
//! that way, and it is always the largest JPEG in the file.
//!
//! df-core decodes nothing ([`super`]'s "where df-core stops"): this hands
//! df-app the JPEG's bytes and which way up they go, and the pixels are
//! df-app's.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// The extensions treated as camera RAW.
///
/// `II*\0` is a TIFF and a NEF and an ARW alike, and only the name separates
/// them, so this list is what decides that a TIFF-shaped file is asked for its
/// embedded preview rather than decoded as a TIFF.
pub const RAW_EXTENSIONS: &[&str] = &[
    "dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2", "pef", "srw",
];

/// Is `path` named as one of [`RAW_EXTENSIONS`]?
pub fn is_raw_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|e| RAW_EXTENSIONS.contains(&e.as_str()))
}

/// Which way up a picture goes: EXIF's eight orientations (tag 0x0112).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Orientation {
    /// 1 — already upright.
    #[default]
    Normal,
    /// 2 — mirrored left-to-right.
    FlipH,
    /// 3 — half turn.
    Rotate180,
    /// 4 — mirrored top-to-bottom.
    FlipV,
    /// 5 — mirrored top-to-bottom, then a quarter turn clockwise: rows become
    /// columns.
    Transpose,
    /// 6 — a quarter turn clockwise.
    Rotate90,
    /// 7 — mirrored top-to-bottom, then three quarter turns clockwise.
    Transverse,
    /// 8 — three quarter turns clockwise.
    Rotate270,
}

impl Orientation {
    /// Map an EXIF tag value. Anything outside 1..=8 (including the 0 some
    /// broken writers emit) means "no idea" — show the pixels as they are.
    pub fn from_exif(value: u16) -> Orientation {
        match value {
            2 => Orientation::FlipH,
            3 => Orientation::Rotate180,
            4 => Orientation::FlipV,
            5 => Orientation::Transpose,
            6 => Orientation::Rotate90,
            7 => Orientation::Transverse,
            8 => Orientation::Rotate270,
            _ => Orientation::Normal,
        }
    }

    /// The same turn as **a left-to-right mirror (when the `bool` says so),
    /// then this many degrees clockwise** — the shape df-app's
    /// `preview::decode::rotate_rgba` takes a video's display matrix in, so a
    /// RAW's picture is turned by the code that turns a poster.
    ///
    /// The mirrored four are the flip TIFF names folded into a turn: a
    /// top-to-bottom flip is a left-to-right one and a half turn, so
    /// "top-to-bottom, then 90°" is "left-to-right, then 270°".
    pub fn turn(self) -> (u32, bool) {
        match self {
            Orientation::Normal => (0, false),
            Orientation::FlipH => (0, true),
            Orientation::Rotate180 => (180, false),
            Orientation::FlipV => (180, true),
            Orientation::Transpose => (270, true),
            Orientation::Rotate90 => (90, false),
            Orientation::Transverse => (90, true),
            Orientation::Rotate270 => (270, false),
        }
    }

    /// Does displaying this swap width and height? True for the four quarter
    /// turns.
    pub fn swaps_axes(self) -> bool {
        matches!(self.turn().0, 90 | 270)
    }
}

/// A RAW's embedded preview: the JPEG exactly as it sits in the file, plus
/// whatever the *container* said about which way up it is.
pub struct Preview {
    /// The JPEG bytes, unmodified. Decoding is df-app's.
    pub jpeg: Vec<u8>,
    /// The orientation the container declares (TIFF tag 0x0112 in IFD0).
    /// `None` for the containers that do not carry one where this module can
    /// reach it — cr3 and raf.
    pub container_orientation: Option<Orientation>,
}

/// The byte count, not the bytes. A failed assertion over a preview should
/// print a line, and `Vec<u8>`'s own `Debug` would print two hundred thousand
/// numbers.
impl std::fmt::Debug for Preview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Preview")
            .field("jpeg", &format_args!("{} bytes", self.jpeg.len()))
            .field("container_orientation", &self.container_orientation)
            .finish()
    }
}

impl Preview {
    /// Which way up the preview goes — **exactly one answer, deliberately.**
    ///
    /// This is the classic double-apply: a RAW says its orientation in IFD0,
    /// the embedded JPEG usually carries an EXIF block saying the *same*
    /// thing, and a viewer that honours both turns the picture twice. The
    /// pixels the camera wrote into the preview are almost always in sensor
    /// order — unturned — so one rotation is what is wanted and the only
    /// question is which tag to take it from.
    ///
    /// **The preview's own EXIF wins when it has one**, because it is the tag
    /// attached to these actual pixels; the container's is the fallback for a
    /// preview stored bare. The one case this gets wrong is a camera that
    /// stores an already-turned preview with no EXIF of its own, in a
    /// container claiming a rotation — and no format in the list is known to
    /// do that.
    pub fn orientation(&self) -> Orientation {
        exif_orientation(&self.jpeg)
            .or(self.container_orientation)
            .unwrap_or_default()
    }
}

/// The embedded preview of the RAW at `path`.
///
/// `Ok(None)` when the file parses but holds no preview — a fact about the
/// file, not a failure to read it. `Err` is the io failing.
pub fn preview(path: &Path) -> std::io::Result<Option<Preview>> {
    // Asked before the open, not after: opening a FIFO that nobody is writing
    // to blocks inside `open` itself, and a `.cr2` that is not a file at all
    // has no preview to offer.
    if !std::fs::metadata(path)?.is_file() {
        return Ok(None);
    }
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let head = read_at(&mut file, 0, 128.min(len as usize))?;

    let found = if head.starts_with(RAF_MAGIC) {
        raf_preview(&mut file, &head, len)?
    } else if is_bmff(&head) {
        bmff_preview(&mut file, len)?
    } else if byte_order(&head).is_some() {
        return tiff_preview(&mut file, &head, len);
    } else {
        None
    };

    Ok(found.map(|jpeg| Preview {
        jpeg,
        container_orientation: None,
    }))
}

// ── TIFF-based: dng, cr2, nef, arw, orf, rw2, pef, srw ──────────────────────

/// TIFF tags this module reads. Everything else in an IFD is skipped.
mod tag {
    pub const COMPRESSION: u16 = 0x0103;
    pub const STRIP_OFFSETS: u16 = 0x0111;
    pub const ORIENTATION: u16 = 0x0112;
    pub const STRIP_BYTE_COUNTS: u16 = 0x0117;
    pub const JPEG_OFFSET: u16 = 0x0201;
    pub const JPEG_LENGTH: u16 = 0x0202;
    pub const SUB_IFDS: u16 = 0x014A;
}

/// JPEG-compressed, in the two spellings TIFF has for it: 6 is the original
/// (deprecated) JPEG compression and 7 the "new-style" one every RAW uses.
const JPEG_COMPRESSIONS: [u64; 2] = [6, 7];

/// How many directories the walk will visit before giving up. A RAW has a
/// handful; a file with more than this is either damaged or hostile, and
/// either way the answer is "no preview" rather than a walk that never ends.
const MAX_IFDS: usize = 64;
/// How deep SubIFDs may nest. Two is the deepest any of these formats goes.
const MAX_IFD_DEPTH: u32 = 4;

/// The byte order a TIFF-shaped header declares — `true` for little-endian.
///
/// The magic number after it is *not* checked against 42: the RAW families
/// each put their own there (Olympus writes `RO`/`RS`, Panasonic writes 85),
/// and the thing that makes the rest of the parse safe is bounds-checking
/// every offset, not recognising the number.
fn byte_order(head: &[u8]) -> Option<bool> {
    match head.get(..2)? {
        b"II" => Some(true),
        b"MM" => Some(false),
        _ => None,
    }
}

fn tiff_preview(file: &mut File, head: &[u8], len: u64) -> std::io::Result<Option<Preview>> {
    let Some(le) = byte_order(head) else {
        return Ok(None);
    };
    let Some(first) = head.get(4..8).map(|b| u32_at(b, le) as u64) else {
        return Ok(None);
    };

    // Breadth-first over the IFD chain and its SubIFDs, largest JPEG wins.
    let mut queue: Vec<(u64, u32)> = vec![(first, 0)];
    let mut seen: Vec<u64> = Vec::new();
    let mut best: Option<(u64, u64)> = None;
    let mut orientation = None;

    while let Some((offset, depth)) = queue.pop() {
        if seen.len() >= MAX_IFDS || seen.contains(&offset) || past_end(offset, 2, len) {
            continue;
        }
        seen.push(offset);
        let Some(entries) = read_ifd(file, offset, le, len)? else {
            continue;
        };

        // IFD0's orientation is the document's. A SubIFD's belongs to that
        // sub-image and is not what the file as a whole is claiming.
        if offset == first {
            orientation = entries
                .iter()
                .find(|e| e.tag == tag::ORIENTATION)
                .and_then(|e| e.values(file, le, len).ok()?.first().copied())
                .map(|v| Orientation::from_exif(v as u16));
        }

        for entry in &entries {
            match entry.tag {
                tag::SUB_IFDS if depth < MAX_IFD_DEPTH => {
                    for sub in entry.values(file, le, len)? {
                        queue.push((sub, depth + 1));
                    }
                }
                _ => {}
            }
        }
        if let Some(next) = ifd_next(file, offset, entries.len(), le, len)? {
            if next != 0 {
                queue.push((next, depth));
            }
        }

        if let Some(span) = jpeg_span(file, &entries, le, len)? {
            if best.is_none_or(|(_, best_len)| span.1 > best_len) {
                best = Some(span);
            }
        }
    }

    let Some((offset, span)) = best else {
        return Ok(None);
    };
    Ok(Some(Preview {
        jpeg: read_at(file, offset, span as usize)?,
        container_orientation: orientation,
    }))
}

/// The JPEG this directory points at, if it points at one, as
/// `(offset, length)`. Two spellings, checked in the order they are trusted.
fn jpeg_span(
    file: &mut File,
    entries: &[Entry],
    le: bool,
    len: u64,
) -> std::io::Result<Option<(u64, u64)>> {
    let get = |t: u16| entries.iter().find(|e| e.tag == t);

    // 1. `JPEGInterchangeFormat` — nominally the thumbnail pointer, and in
    //    every TIFF-based RAW also how the full-size preview is pointed at.
    if let (Some(o), Some(l)) = (get(tag::JPEG_OFFSET), get(tag::JPEG_LENGTH)) {
        let offset = o.values(file, le, len)?.first().copied();
        let span = l.values(file, le, len)?.first().copied();
        if let (Some(offset), Some(span)) = (offset, span) {
            if is_jpeg_at(file, offset, span, len)? {
                return Ok(Some((offset, span)));
            }
        }
    }

    // 2. A JPEG-compressed sub-image stored as strips. **One** strip only: a
    //    multi-strip JPEG is a tiled sensor image, not a preview, and
    //    stitching one is the demosaic this module declines to be.
    let jpeg_compressed = get(tag::COMPRESSION)
        .map(|e| e.values(file, le, len))
        .transpose()?
        .and_then(|v| v.first().copied())
        .is_some_and(|c| JPEG_COMPRESSIONS.contains(&c));
    if jpeg_compressed {
        if let (Some(o), Some(l)) = (get(tag::STRIP_OFFSETS), get(tag::STRIP_BYTE_COUNTS)) {
            let offsets = o.values(file, le, len)?;
            let spans = l.values(file, le, len)?;
            if offsets.len() == 1 && spans.len() == 1 {
                let (offset, span) = (offsets[0], spans[0]);
                if is_jpeg_at(file, offset, span, len)? {
                    return Ok(Some((offset, span)));
                }
            }
        }
    }
    Ok(None)
}

/// One 12-byte IFD entry, with its value bytes still where the file put them.
struct Entry {
    tag: u16,
    kind: u16,
    count: u32,
    /// The entry's own four value bytes — the value itself when it fits, and
    /// the offset it lives at when it does not.
    inline: [u8; 4],
}

impl Entry {
    /// This entry's numbers, as `u64` whatever width they were written at.
    /// Only the integer types are read; a RATIONAL or a float here would be a
    /// tag this module does not ask for.
    fn values(&self, file: &mut File, le: bool, len: u64) -> std::io::Result<Vec<u64>> {
        let width = match self.kind {
            1 | 2 | 6 | 7 => 1usize,
            3 | 8 => 2,
            4 | 9 => 4,
            16 | 17 => 8,
            _ => return Ok(Vec::new()),
        };
        // A directory of a few dozen strip offsets is a real thing; a claimed
        // count of four billion is not, and reading it would be the parse
        // trusting the file about how much memory to spend.
        let count = (self.count as usize).min(1024);
        let total = width * count;
        let bytes = if total <= 4 {
            self.inline.to_vec()
        } else {
            let at = u32_at(&self.inline, le) as u64;
            if past_end(at, total as u64, len) {
                return Ok(Vec::new());
            }
            read_at(file, at, total)?
        };
        Ok(bytes
            .chunks_exact(width)
            .take(count)
            .map(|c| uint_at(c, le))
            .collect())
    }
}

/// Read the directory at `offset`: its entry count, then that many entries.
/// `None` when it does not fit inside the file, which is what a bad offset
/// looks like from here.
fn read_ifd(
    file: &mut File,
    offset: u64,
    le: bool,
    len: u64,
) -> std::io::Result<Option<Vec<Entry>>> {
    let count = u16_at(&read_at(file, offset, 2)?, le) as usize;
    let span = count * 12;
    if count == 0 || past_end(offset, 2 + span as u64, len) {
        return Ok(None);
    }
    let bytes = read_at(file, offset + 2, span)?;
    Ok(Some(
        bytes
            .as_chunks::<12>()
            .0
            .iter()
            .map(|e| Entry {
                tag: u16_at(&e[0..2], le),
                kind: u16_at(&e[2..4], le),
                count: u32_at(&e[4..8], le),
                inline: [e[8], e[9], e[10], e[11]],
            })
            .collect(),
    ))
}

/// The `next IFD` pointer that follows a directory's entries.
fn ifd_next(
    file: &mut File,
    offset: u64,
    entries: usize,
    le: bool,
    len: u64,
) -> std::io::Result<Option<u64>> {
    let Some(at) = offset.checked_add(2 + entries as u64 * 12) else {
        return Ok(None);
    };
    if past_end(at, 4, len) {
        return Ok(None);
    }
    Ok(Some(u32_at(&read_at(file, at, 4)?, le) as u64))
}

// ── ISO-BMFF: cr3 ───────────────────────────────────────────────────────────

/// The two boxes a CR3 keeps a picture in — the big preview and the thumbnail.
/// In both, the JPEG begins at byte 24 of the box, after a header of fixed
/// fields (dimensions and a length) that differ between them but occupy the
/// same room.
const PREVIEW_BOXES: [&[u8; 4]; 2] = [b"PRVW", b"THMB"];
/// Where each of them states the JPEG's length, as a big-endian `u32`.
const PREVIEW_LENGTH_AT: [u64; 2] = [20, 16];
/// The JPEG's own offset inside either box.
const PREVIEW_JPEG_AT: u64 = 24;
/// Boxes worth descending into. `uuid` is the one that matters — CR3 hangs its
/// preview off a top-level one — and `moov` carries the thumbnail's.
const CONTAINER_BOXES: [&[u8; 4]; 2] = [b"moov", b"uuid"];
/// How deep the box walk goes. The preview is two levels down.
const MAX_BOX_DEPTH: u32 = 4;
/// How many boxes the walk will look at in total, so a file claiming a
/// thousand of them cannot make this run forever.
const MAX_BOXES: usize = 512;

fn is_bmff(head: &[u8]) -> bool {
    head.len() >= 8 && &head[4..8] == b"ftyp"
}

/// The largest JPEG in any `PRVW`/`THMB` box in the file.
fn bmff_preview(file: &mut File, len: u64) -> std::io::Result<Option<Vec<u8>>> {
    let mut best: Option<(u64, u64)> = None;
    let mut budget = MAX_BOXES;
    walk_boxes(file, 0, len, 0, len, &mut budget, &mut best)?;
    match best {
        Some((offset, span)) => Ok(Some(read_at(file, offset, span as usize)?)),
        None => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_boxes(
    file: &mut File,
    start: u64,
    end: u64,
    depth: u32,
    len: u64,
    budget: &mut usize,
    best: &mut Option<(u64, u64)>,
) -> std::io::Result<()> {
    let mut at = start;
    while !past_end(at, 8, end) && *budget > 0 {
        *budget -= 1;
        let header = read_at(file, at, 8)?;
        let declared = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as u64;
        let kind: [u8; 4] = [header[4], header[5], header[6], header[7]];
        // 0 means "to the end of the file", 1 means a 64-bit size follows.
        let (size, body) = match declared {
            0 => (end - at, 8u64),
            1 if !past_end(at, 16, end) => {
                let ext = read_at(file, at + 8, 8)?;
                let mut wide = [0u8; 8];
                wide.copy_from_slice(&ext);
                (u64::from_be_bytes(wide), 16u64)
            }
            1 => return Ok(()),
            n => (n, 8u64),
        };
        // A box's stated size is 64 bits wide and entirely the file's own
        // number: `at + size` is where overflow would otherwise wrap the bounds
        // check into passing.
        if size < body || past_end(at, size, end) {
            return Ok(());
        }
        let stop = at + size;

        if let Some(slot) = PREVIEW_BOXES.iter().position(|b| b.as_slice() == kind) {
            if let Some(span) = preview_box(file, at, size, PREVIEW_LENGTH_AT[slot], len)? {
                if best.is_none_or(|(_, best_len)| span.1 > best_len) {
                    *best = Some(span);
                }
            }
        } else if depth < MAX_BOX_DEPTH && CONTAINER_BOXES.iter().any(|b| b.as_slice() == kind) {
            // A `uuid` box names itself with 16 bytes before its content.
            let skip = if &kind == b"uuid" { 16 } else { 0 };
            let inner = at + body + skip;
            if inner < stop {
                walk_boxes(file, inner, stop, depth + 1, len, budget, best)?;
            }
        }
        at = stop;
    }
    Ok(())
}

/// The JPEG inside a `PRVW`/`THMB` box, as `(offset, length)`.
///
/// The box states its own length for the picture and that is the number used —
/// but only once the bytes at 24 have been checked for a JPEG and the length
/// has been checked against the box. Where the stated length does not survive
/// that, the rest of the box is taken and trimmed back to the JPEG's own
/// end-of-image marker, which is the same picture read a slower way.
fn preview_box(
    file: &mut File,
    at: u64,
    size: u64,
    length_at: u64,
    len: u64,
) -> std::io::Result<Option<(u64, u64)>> {
    if size <= PREVIEW_JPEG_AT + 3 {
        return Ok(None);
    }
    let offset = at + PREVIEW_JPEG_AT;
    let room = size - PREVIEW_JPEG_AT;
    if !is_jpeg_at(file, offset, room, len)? {
        return Ok(None);
    }
    let stated = u32::from_be_bytes(
        read_at(file, at + length_at, 4)?
            .try_into()
            .unwrap_or([0; 4]),
    ) as u64;
    if stated >= 4 && stated <= room {
        return Ok(Some((offset, stated)));
    }
    let bytes = read_at(file, offset, room as usize)?;
    let end = bytes
        .windows(2)
        .rposition(|w| w == [0xff, 0xd9])
        .map(|i| i as u64 + 2)
        .unwrap_or(room);
    Ok(Some((offset, end)))
}

// ── A fixed header: raf ─────────────────────────────────────────────────────

/// Fujifilm's own name for the format, at byte zero.
pub const RAF_MAGIC: &[u8] = b"FUJIFILMCCD-RAW";
/// Where the header states the JPEG's offset and length, both big-endian
/// `u32`s. The 84 bytes before them are the version, the camera id and the
/// camera's name.
const RAF_JPEG_OFFSET_AT: usize = 84;
const RAF_JPEG_LENGTH_AT: usize = 88;

fn raf_preview(file: &mut File, head: &[u8], len: u64) -> std::io::Result<Option<Vec<u8>>> {
    let Some(bytes) = head.get(RAF_JPEG_OFFSET_AT..RAF_JPEG_LENGTH_AT + 4) else {
        return Ok(None);
    };
    let offset = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64;
    let span = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as u64;
    if !is_jpeg_at(file, offset, span, len)? {
        return Ok(None);
    }
    Ok(Some(read_at(file, offset, span as usize)?))
}

// ── Shared plumbing ─────────────────────────────────────────────────────────

/// Does `span` bytes at `at` run past `end` — **including when the sum itself
/// runs past a `u64`**?
///
/// Every offset and length in this module is a number the file chose, and a
/// TIFF `LONG8` value or a 64-bit BMFF box size can be `u64::MAX`. Adding one
/// to a start would panic in debug and wrap in release, and a wrapped sum is
/// small, so the bounds check the whole parse rests on would pass. An overflow
/// is a malformed file and is answered here as "outside", which is what every
/// caller already does something sensible with.
fn past_end(at: u64, span: u64, end: u64) -> bool {
    at.checked_add(span).is_none_or(|stop| stop > end)
}

/// Is there a JPEG *picture* of `span` bytes at `offset`, inside a file of
/// `len`?
///
/// Three checks, and each one matters. The bounds check is what makes every
/// offset in this module safe to act on; the `FF D8 FF` is what stops a tag
/// that points at sensor data from being handed to a decoder as if it were a
/// picture; and the frame header is what stops the sensor data that *is* a
/// JPEG. A CR2 (and a DNG) stores its mosaic as a lossless JPEG — ITU T.81
/// process 14, `SOF3` — in a single strip that starts `FF D8 FF` like any
/// other and is by far the largest one in the file, so without this the
/// "largest wins" rule picks the sensor and the preview fails to decode.
fn is_jpeg_at(file: &mut File, offset: u64, span: u64, len: u64) -> std::io::Result<bool> {
    if span < 4 || past_end(offset, span, len) {
        return Ok(false);
    }
    if read_at(file, offset, 3)? != [0xff, 0xd8, 0xff] {
        return Ok(false);
    }
    Ok(first_frame_marker(file, offset, span)? != Some(SOF3))
}

/// The lossless (Huffman) frame header: what a RAW's sensor stream starts
/// with, and what no preview does.
const SOF3: u8 = 0xc3;

/// How many marker segments the walk to the frame header reads. A camera's
/// JPEG has a handful before it — an APP1, the tables — and a stream with more
/// than this is answered as "no frame header found", which keeps it a
/// candidate exactly as it was before the walk existed.
const MAX_SEGMENTS: usize = 64;

/// The marker of the first frame header (`SOF0`…`SOF15`) in the JPEG at
/// `offset`, by walking its marker segments from the start-of-image.
///
/// `None` when the walk cannot say — a scan or an end-of-image before any
/// frame header, a malformed segment, or too many segments — and the caller
/// treats that as "not lossless", which is what it assumed before it asked.
fn first_frame_marker(file: &mut File, offset: u64, span: u64) -> std::io::Result<Option<u8>> {
    let end = offset.saturating_add(span);
    let mut at = offset.saturating_add(2);
    for _ in 0..MAX_SEGMENTS {
        if past_end(at, 4, end) {
            return Ok(None);
        }
        let head = read_at(file, at, 4)?;
        if head[0] != 0xff {
            return Ok(None);
        }
        match head[1] {
            // A fill byte before the marker proper.
            0xff => {
                at += 1;
                continue;
            }
            // Every SOFn — 0xC4, 0xC8 and 0xCC share the range and are the
            // Huffman table, a reserved code and the arithmetic table.
            m @ 0xc0..=0xcf if !matches!(m, 0xc4 | 0xc8 | 0xcc) => return Ok(Some(m)),
            // The markers that stand alone, with no length after them.
            0x01 | 0xd0..=0xd8 => {
                at += 2;
                continue;
            }
            // A scan or the end of the image with no frame header first.
            0xd9 | 0xda => return Ok(None),
            _ => {}
        }
        let length = u16::from_be_bytes([head[2], head[3]]) as u64;
        if length < 2 {
            return Ok(None);
        }
        at = at.saturating_add(2 + length);
    }
    Ok(None)
}

fn read_at(file: &mut File, offset: u64, span: usize) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; span];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

fn u16_at(bytes: &[u8], le: bool) -> u16 {
    let pair = [bytes[0], bytes[1]];
    if le {
        u16::from_le_bytes(pair)
    } else {
        u16::from_be_bytes(pair)
    }
}

fn u32_at(bytes: &[u8], le: bool) -> u32 {
    let quad = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if le {
        u32::from_le_bytes(quad)
    } else {
        u32::from_be_bytes(quad)
    }
}

/// A 1-, 2-, 4- or 8-byte unsigned integer, whichever the caller sliced.
fn uint_at(bytes: &[u8], le: bool) -> u64 {
    let mut wide = [0u8; 8];
    if le {
        wide[..bytes.len()].copy_from_slice(bytes);
        u64::from_le_bytes(wide)
    } else {
        wide[8 - bytes.len()..].copy_from_slice(bytes);
        u64::from_be_bytes(wide)
    }
}

// ── The preview's own EXIF ──────────────────────────────────────────────────

/// The EXIF orientation of a JPEG held in memory. `None` — the common case for
/// a bare preview — is not an error.
///
/// The marker walk up to the frame header, as df-app's `print::read_jpeg`
/// does it, stopping at the first `APP1` that starts `Exif\0\0`; that block is
/// a TIFF stream of its own, and the tag is read from its IFD0. Every read is
/// a `get`, so a preview cut short or lying about a length answers `None`.
fn exif_orientation(jpeg: &[u8]) -> Option<Orientation> {
    if !jpeg.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut at = 2usize;
    for _ in 0..MAX_SEGMENTS {
        if *jpeg.get(at)? != 0xff {
            return None;
        }
        // Any number of fill bytes may come before a marker.
        while *jpeg.get(at)? == 0xff {
            at += 1;
        }
        let marker = *jpeg.get(at)?;
        at += 1;
        match marker {
            // Markers with no segment after them.
            0x01 | 0xd0..=0xd8 => continue,
            // A frame header, a scan or the end of the image: the EXIF block,
            // when there is one, comes before all three.
            0xd9 | 0xda => return None,
            m @ 0xc0..=0xcf if !matches!(m, 0xc4 | 0xc8 | 0xcc) => return None,
            _ => {}
        }
        let length = usize::from(u16::from_be_bytes([*jpeg.get(at)?, *jpeg.get(at + 1)?]));
        if length < 2 {
            return None;
        }
        let body = jpeg.get(at + 2..at + length)?;
        if marker == 0xe1 {
            if let Some(tiff) = body.strip_prefix(b"Exif\0\0") {
                return tiff_orientation(tiff);
            }
        }
        at += length;
    }
    None
}

/// The orientation tag of an EXIF block's IFD0: `tiff` is the block after its
/// `Exif\0\0`. A SHORT, whose value sits in the first two bytes of the field.
fn tiff_orientation(tiff: &[u8]) -> Option<Orientation> {
    let le = byte_order(tiff)?;
    let u16_in = |at: usize| tiff.get(at..at.checked_add(2)?).map(|b| u16_at(b, le));
    let u32_in = |at: usize| tiff.get(at..at.checked_add(4)?).map(|b| u32_at(b, le));
    if u16_in(2)? != 42 {
        return None;
    }
    let directory = usize::try_from(u32_in(4)?).ok()?;
    let count = usize::from(u16_in(directory)?);
    (0..count).find_map(|n| {
        let entry = directory.checked_add(2 + n * 12)?;
        if u16_in(entry)? != tag::ORIENTATION || u16_in(entry + 2)? != 3 {
            return None;
        }
        let value = u16_in(entry + 8)?;
        (1..=8)
            .contains(&value)
            .then(|| Orientation::from_exif(value))
    })
}

// ── A JPEG on disk, by its header alone ─────────────────────────────────────

/// What the segments ahead of a JPEG's frame header say about its picture:
/// the size it is stored at, and which way up its EXIF says that goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JpegHead {
    pub width: u32,
    pub height: u32,
    /// [`Orientation::Normal`] for a JPEG with no EXIF block, or one whose
    /// block has no orientation tag.
    pub orientation: Orientation,
}

impl JpegHead {
    /// The size it is shown at, once turned.
    pub fn upright(&self) -> (u32, u32) {
        if self.orientation.swaps_axes() {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }
}

/// How much of an `APP1` segment [`jpeg_head`] reads for the orientation.
///
/// The tag sits in IFD0, which every writer puts straight after the TIFF
/// header, eight bytes in; the rest of the segment is the Exif IFD, the maker
/// notes and the camera's own thumbnail, up to 64 KB of things this does not
/// ask about. An IFD0 that starts past this reads as no orientation.
const EXIF_LOOK: usize = 4096;

/// The [`JpegHead`] of the file at `path`, read from its header and nothing
/// after it: a few small reads, one per segment ahead of the frame header,
/// and the front of the EXIF block. `None` for a file that is not a JPEG, and
/// for one whose header the walk cannot get through to a frame header.
///
/// The marker walk is [`exif_orientation`]'s, over the file rather than over
/// bytes in memory, because this is asked on the grid's path, of files the
/// grid is not otherwise going to open.
pub fn jpeg_head(path: &Path) -> Option<JpegHead> {
    // A FIFO blocks in `open` (see [`preview`]).
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if read_at(&mut file, 0, 2).ok()? != [0xff, 0xd8] {
        return None;
    }
    let mut orientation = None;
    let mut at = 2u64;
    for _ in 0..MAX_SEGMENTS {
        if past_end(at, 4, len) {
            return None;
        }
        let head = read_at(&mut file, at, 4).ok()?;
        if head[0] != 0xff {
            return None;
        }
        let marker = head[1];
        match marker {
            // A fill byte before the marker proper.
            0xff => {
                at += 1;
                continue;
            }
            // The markers that stand alone, with no length after them.
            0x01 | 0xd0..=0xd8 => {
                at += 2;
                continue;
            }
            // A scan or the end of the image with no frame header first.
            0xd9 | 0xda => return None,
            _ => {}
        }
        let length = u64::from(u16::from_be_bytes([head[2], head[3]]));
        if length < 2 {
            return None;
        }
        let body = at + 4;
        match marker {
            // Every SOFn: precision, then the height, then the width.
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                if length < 7 || past_end(body, 5, len) {
                    return None;
                }
                let frame = read_at(&mut file, body, 5).ok()?;
                let height = u32::from(u16::from_be_bytes([frame[1], frame[2]]));
                let width = u32::from(u16::from_be_bytes([frame[3], frame[4]]));
                return (width > 0 && height > 0).then(|| JpegHead {
                    width,
                    height,
                    orientation: orientation.unwrap_or_default(),
                });
            }
            // The first EXIF block is the one, as in [`exif_orientation`].
            0xe1 if orientation.is_none() => {
                let look = (length - 2)
                    .min(EXIF_LOOK as u64)
                    .min(len.saturating_sub(body));
                let exif = read_at(&mut file, body, look as usize).ok()?;
                if let Some(tiff) = exif.strip_prefix(b"Exif\0\0") {
                    orientation = Some(tiff_orientation(tiff).unwrap_or_default());
                }
            }
            _ => {}
        }
        at = at.saturating_add(2 + length);
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::test_support::TempTree;

    /// Something shaped like a baseline JPEG of `w × h`, `len` bytes long: the
    /// start-of-image, an `SOF0` frame header, filler, and the end-of-image.
    ///
    /// Not decodable — df-core has no decoder to prove that with, and none of
    /// these parsers decodes either. What they read is the `FF D8 FF`, the
    /// frame header's marker and the length, and those are real. df-app's
    /// tests run the same shapes with JPEGs a decoder opens.
    pub(crate) fn jpeg(w: u16, h: u16, len: usize) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8];
        out.extend_from_slice(&[0xff, 0xc0, 0x00, 0x11, 0x08]);
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        out.resize(len.max(out.len() + 2) - 2, 0x5a);
        out.extend_from_slice(&[0xff, 0xd9]);
        out
    }

    /// The same, wearing an EXIF orientation tag of its own.
    pub(crate) fn jpeg_with_orientation(w: u16, h: u16, len: usize, value: u16) -> Vec<u8> {
        let mut jpeg = jpeg(w, h, len);
        let mut tiff: Vec<u8> = Vec::new();
        tiff.extend_from_slice(b"II\x2a\x00");
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&(value as u32).to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());

        let mut app1: Vec<u8> = vec![0xff, 0xe1];
        app1.extend_from_slice(&((tiff.len() + 8) as u16).to_be_bytes());
        app1.extend_from_slice(b"Exif\0\0");
        app1.extend_from_slice(&tiff);
        jpeg.splice(2..2, app1);
        jpeg
    }

    /// One IFD entry, little-endian, with a value that fits inline.
    fn entry(tag: u16, kind: u16, count: u32, value: u32) -> Vec<u8> {
        let mut e = Vec::with_capacity(12);
        e.extend_from_slice(&tag.to_le_bytes());
        e.extend_from_slice(&kind.to_le_bytes());
        e.extend_from_slice(&count.to_le_bytes());
        e.extend_from_slice(&value.to_le_bytes());
        e
    }

    /// A TIFF directory: entry count, entries, next-IFD pointer.
    fn ifd(entries: &[Vec<u8>], next: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for e in entries {
            out.extend_from_slice(e);
        }
        out.extend_from_slice(&next.to_le_bytes());
        out
    }

    /// The shape every TIFF-based RAW in these tests has: a little-endian
    /// header, IFD0 carrying an orientation and a SubIFD pointer, a SubIFD
    /// pointing at the big preview, and IFD1 carrying a small thumbnail.
    ///
    /// Written by the test, so nothing about it is a surprise — and so the
    /// "largest wins" rule is exercised against a file where the largest
    /// picture is deliberately *not* the first one the walk reaches.
    pub(crate) fn tiff_raw(orientation: u16, big: &[u8], small: &[u8]) -> Vec<u8> {
        // Layout: header(8) IFD0 SubIFD IFD1 | small | big
        let ifd0_at = 8usize;
        let ifd0 = ifd(
            &[
                entry(tag::ORIENTATION, 3, 1, orientation as u32),
                entry(tag::SUB_IFDS, 4, 1, 0), // patched below
            ],
            0,
        );
        let sub_at = ifd0_at + ifd0.len();
        let sub = ifd(
            &[
                entry(tag::COMPRESSION, 3, 1, 7),
                entry(tag::STRIP_OFFSETS, 4, 1, 0),
                entry(tag::STRIP_BYTE_COUNTS, 4, 1, big.len() as u32),
            ],
            0,
        );
        let ifd1_at = sub_at + sub.len();
        let ifd1 = ifd(
            &[
                entry(tag::JPEG_OFFSET, 4, 1, 0),
                entry(tag::JPEG_LENGTH, 4, 1, small.len() as u32),
            ],
            0,
        );
        let small_at = ifd1_at + ifd1.len();
        let big_at = small_at + small.len();

        let mut out = Vec::new();
        out.extend_from_slice(b"II\x2a\x00");
        out.extend_from_slice(&(ifd0_at as u32).to_le_bytes());
        out.extend_from_slice(&ifd0);
        out.extend_from_slice(&sub);
        out.extend_from_slice(&ifd1);
        out.extend_from_slice(small);
        out.extend_from_slice(big);

        // IFD0's chain runs to IFD1, IFD0's SubIFD points at the sub, and both
        // pictures' offsets are now known.
        let patch = |out: &mut Vec<u8>, at: usize, v: u32| {
            out[at..at + 4].copy_from_slice(&v.to_le_bytes());
        };
        patch(&mut out, ifd0_at + 2 + 12 + 8, sub_at as u32); // SubIFDs value
        patch(&mut out, ifd0_at + 2 + 24, ifd1_at as u32); // IFD0 → IFD1
        patch(&mut out, sub_at + 2 + 12 + 8, big_at as u32); // StripOffsets
        patch(&mut out, ifd1_at + 2 + 8, small_at as u32); // JPEGInterchangeFormat
        out
    }

    /// A CR3-shaped file: an `ftyp` with the `crx ` brand, a `moov` holding a
    /// `THMB`, and a top-level `uuid` holding the big `PRVW`.
    pub(crate) fn cr3(big: &[u8], small: &[u8]) -> Vec<u8> {
        fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut out = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
            out.extend_from_slice(kind);
            out.extend_from_slice(payload);
            out
        }
        // A PRVW's picture starts at byte 24 of the box: 8 of header, then 12
        // of fields, then the stated length at 20.
        fn preview_payload(jpeg: &[u8], length_at: u64) -> Vec<u8> {
            let mut p = vec![0u8; 16];
            let at = length_at as usize - 8;
            p[at..at + 4].copy_from_slice(&(jpeg.len() as u32).to_be_bytes());
            p.extend_from_slice(jpeg);
            p
        }

        let mut out = Vec::new();
        let mut ftyp = b"crx ".to_vec();
        ftyp.extend_from_slice(&0u32.to_be_bytes());
        ftyp.extend_from_slice(b"crx isom");
        out.extend_from_slice(&boxed(b"ftyp", &ftyp));

        let mut moov_uuid = vec![0xaa; 16];
        moov_uuid.extend_from_slice(&boxed(b"THMB", &preview_payload(small, 16)));
        let moov = boxed(b"uuid", &moov_uuid);
        out.extend_from_slice(&boxed(b"moov", &moov));

        let mut top_uuid = vec![0xbb; 16];
        top_uuid.extend_from_slice(&boxed(b"PRVW", &preview_payload(big, 20)));
        out.extend_from_slice(&boxed(b"uuid", &top_uuid));
        out
    }

    /// A RAF-shaped file: the magic, 84 bytes of camera identity, then the
    /// offset and length of a plain JPEG.
    pub(crate) fn raf(jpeg: &[u8]) -> Vec<u8> {
        let mut out = RAF_MAGIC.to_vec();
        out.resize(RAF_JPEG_OFFSET_AT, 0);
        let at = 128u32;
        out.extend_from_slice(&at.to_be_bytes());
        out.extend_from_slice(&(jpeg.len() as u32).to_be_bytes());
        out.resize(at as usize, 0);
        out.extend_from_slice(jpeg);
        out
    }

    fn written(name: &str, bytes: &[u8]) -> (TempTree, std::path::PathBuf) {
        let tree = TempTree::new("raw");
        let path = tree.file(name, bytes);
        (tree, path)
    }

    fn found(path: &Path) -> Preview {
        preview(path).expect("read").expect("a preview")
    }

    #[test]
    fn the_extension_list_is_the_ten_raw_families() {
        assert!(is_raw_extension(Path::new("IMG_0001.CR2")));
        assert!(is_raw_extension(Path::new("a.dng")));
        assert!(!is_raw_extension(Path::new("a.tif")));
        assert!(!is_raw_extension(Path::new("noext")));
        assert_eq!(RAW_EXTENSIONS.len(), 10);
    }

    /// Every EXIF value maps to the turn `rotate_rgba` is given, and the four
    /// quarter turns are the four that swap width and height.
    #[test]
    fn every_orientation_is_one_mirror_and_one_turn() {
        let table = [
            (1, Orientation::Normal, (0, false)),
            (2, Orientation::FlipH, (0, true)),
            (3, Orientation::Rotate180, (180, false)),
            (4, Orientation::FlipV, (180, true)),
            (5, Orientation::Transpose, (270, true)),
            (6, Orientation::Rotate90, (90, false)),
            (7, Orientation::Transverse, (90, true)),
            (8, Orientation::Rotate270, (270, false)),
        ];
        for (value, orientation, turn) in table {
            assert_eq!(Orientation::from_exif(value), orientation, "{value}");
            assert_eq!(orientation.turn(), turn, "{value}");
            assert_eq!(orientation.swaps_axes(), value >= 5, "{value}");
        }
        for nonsense in [0, 9, 0xffff] {
            assert_eq!(Orientation::from_exif(nonsense), Orientation::Normal);
        }
    }

    /// The whole TIFF walk in one file: the SubIFD's strip preview is bigger
    /// than IFD1's `JPEGInterchangeFormat` thumbnail, so "largest wins" has to
    /// reach through a SubIFD to find it.
    #[test]
    fn a_tiff_raw_gives_up_its_largest_embedded_jpeg() {
        let big = jpeg(120, 80, 4000);
        let small = jpeg(16, 12, 300);
        let (_dir, path) = written("shot.nef", &tiff_raw(1, &big, &small));
        assert_eq!(
            found(&path).jpeg,
            big,
            "the SubIFD's strip preview is the big one"
        );
    }

    /// A lossless JPEG of `len` bytes, the shape a CR2's sensor strip has: the
    /// start-of-image, a Huffman table, then an `SOF3` frame header — and
    /// nothing a decoder could make a picture of.
    fn lossless(len: usize) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8];
        // DHT, a token one: its length, then two bytes of table.
        out.extend_from_slice(&[0xff, 0xc4, 0x00, 0x04, 0x00, 0x00]);
        // SOF3: 14 bits, 8 × 4, two components.
        out.extend_from_slice(&[
            0xff, 0xc3, 0x00, 0x0e, 0x0e, 0x00, 0x08, 0x00, 0x04, 0x02, 0x01, 0x11, 0x00, 0x02,
            0x11, 0x00,
        ]);
        out.resize(len, 0x5a);
        out
    }

    /// **The CR2 shape**: the sensor stream is a JPEG-compressed single strip,
    /// starts `FF D8 FF`, and is far larger than the camera's picture. It is
    /// not a preview, and "largest wins" must pass over it to the picture.
    #[test]
    fn a_lossless_sensor_strip_is_not_a_preview() {
        let picture = jpeg(120, 80, 4000);
        let sensor = lossless(picture.len() * 20);
        assert_eq!(&sensor[..3], &[0xff, 0xd8, 0xff], "it looks like a JPEG");
        let (_dir, path) = written("shot.cr2", &tiff_raw(1, &sensor, &picture));
        assert_eq!(found(&path).jpeg, picture, "the picture, not the sensor");

        // A baseline JPEG's frame header is found past an APP segment, so a
        // real preview is never mistaken for the sensor.
        for (name, bytes) in [
            ("plain.jpg", picture.clone()),
            ("tagged.jpg", jpeg_with_orientation(40, 30, 600, 6)),
        ] {
            let (_dir, path) = written(name, &bytes);
            let mut f = File::open(&path).expect("open");
            assert_eq!(
                first_frame_marker(&mut f, 0, bytes.len() as u64).expect("walk"),
                Some(0xc0),
                "{name}"
            );
        }

        // With only the sensor in the file, there is no preview at all.
        let (_dir3, path3) = written("bare.cr2", &tiff_raw(1, &sensor, &[]));
        assert!(preview(&path3).expect("read").is_none());
    }

    /// The container's orientation is used when the preview has none of its
    /// own — and it is used exactly once, which is the whole point.
    #[test]
    fn the_container_orientation_is_the_fallback() {
        let (_dir, path) = written(
            "turned.dng",
            &tiff_raw(6, &jpeg(40, 30, 2000), &jpeg(8, 6, 200)),
        );
        let found = found(&path);
        assert_eq!(found.container_orientation, Some(Orientation::Rotate90));
        assert_eq!(found.orientation(), Orientation::Rotate90);
    }

    /// …and the preview's own EXIF wins over it, which is what stops the two
    /// tags from being applied one after the other.
    #[test]
    fn the_previews_own_exif_beats_the_containers() {
        let big = jpeg_with_orientation(40, 30, 2000, 1);
        let (_dir, path) = written("turned.arw", &tiff_raw(6, &big, &jpeg(8, 6, 200)));
        let preview = found(&path);
        assert_eq!(
            preview.container_orientation,
            Some(Orientation::Rotate90),
            "the container still says what it says"
        );
        assert_eq!(
            preview.orientation(),
            Orientation::Normal,
            "the preview is already upright and says so"
        );

        // The other way round: both agree, and one rotation is applied.
        let big = jpeg_with_orientation(40, 30, 2000, 8);
        let (_dir, path) = written("turned2.arw", &tiff_raw(8, &big, &jpeg(8, 6, 200)));
        assert_eq!(found(&path).orientation(), Orientation::Rotate270);
    }

    /// The hand-written EXIF read, on its own: either byte order, a tag that
    /// is not first in its directory, and the shapes that must answer `None`
    /// rather than panic.
    #[test]
    fn the_exif_orientation_is_read_by_hand() {
        assert_eq!(
            exif_orientation(&jpeg_with_orientation(4, 4, 200, 6)),
            Some(Orientation::Rotate90)
        );
        assert_eq!(exif_orientation(&jpeg(4, 4, 200)), None, "no EXIF at all");

        // Big-endian, with another tag ahead of the orientation.
        let mut tiff = b"MM\x00\x2a".to_vec();
        tiff.extend_from_slice(&8u32.to_be_bytes());
        tiff.extend_from_slice(&2u16.to_be_bytes());
        for (tag, value) in [(0x010fu16, 0u16), (0x0112, 3)] {
            tiff.extend_from_slice(&tag.to_be_bytes());
            tiff.extend_from_slice(&3u16.to_be_bytes());
            tiff.extend_from_slice(&1u32.to_be_bytes());
            tiff.extend_from_slice(&value.to_be_bytes());
            tiff.extend_from_slice(&[0, 0]);
        }
        tiff.extend_from_slice(&0u32.to_be_bytes());
        assert_eq!(tiff_orientation(&tiff), Some(Orientation::Rotate180));

        // A value outside 1..=8 is no answer, so the container's stands.
        assert_eq!(exif_orientation(&jpeg_with_orientation(4, 4, 200, 0)), None);
        assert_eq!(exif_orientation(&jpeg_with_orientation(4, 4, 200, 9)), None);

        // Every truncation of a tagged JPEG reads without panicking.
        let tagged = jpeg_with_orientation(4, 4, 200, 6);
        for cut in 0..tagged.len() {
            let _ = exif_orientation(&tagged[..cut]);
        }
        // A directory offset at the top of the address space.
        let mut hostile = b"II\x2a\x00".to_vec();
        hostile.extend_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(tiff_orientation(&hostile), None);
    }

    #[test]
    fn a_cr3s_prvw_box_is_found_two_levels_down() {
        let big = jpeg(100, 66, 3000);
        let small = jpeg(16, 12, 300);
        let (_dir, path) = written("shot.cr3", &cr3(&big, &small));
        let found = found(&path);
        assert_eq!(found.jpeg, big);
        assert_eq!(found.container_orientation, None);
    }

    #[test]
    fn a_rafs_header_states_where_its_jpeg_is() {
        let picture = jpeg(90, 60, 2500);
        let (_dir, path) = written("shot.raf", &raf(&picture));
        assert_eq!(found(&path).jpeg, picture);
    }

    /// A RAW with nothing in it to show answers "none", rather than failing
    /// as a decode of whatever the offsets happened to point at.
    #[test]
    fn a_raw_without_a_preview_has_none() {
        // IFD0 alone, with an orientation and no picture anywhere.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"II\x2a\x00");
        bytes.extend_from_slice(&8u32.to_le_bytes());
        bytes.extend_from_slice(&ifd(&[entry(tag::ORIENTATION, 3, 1, 1)], 0));
        let (_dir, path) = written("bare.dng", &bytes);
        assert!(preview(&path).expect("read").is_none());

        // Nor do a file that is no RAW at all, an empty one, or a directory.
        let (dir, text) = written("notes.cr2", b"just some words");
        assert!(preview(&text).expect("read").is_none());
        let empty = dir.file("empty.nef", b"");
        assert!(preview(&empty).expect("read").is_none());
        let folder = dir.dir("folder.cr2");
        assert!(preview(&folder).expect("read").is_none());
    }

    /// Every offset in a RAW is a number the file chose, and a wrong one must
    /// be "no preview" rather than a panic or a decode of the wrong bytes.
    #[test]
    fn offsets_that_point_outside_the_file_are_refused() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"II\x2a\x00");
        bytes.extend_from_slice(&8u32.to_le_bytes());
        bytes.extend_from_slice(&ifd(
            &[
                entry(tag::JPEG_OFFSET, 4, 1, 0xffff_0000),
                entry(tag::JPEG_LENGTH, 4, 1, 4096),
            ],
            0,
        ));
        let (_dir, path) = written("bad.dng", &bytes);
        assert!(preview(&path).expect("read").is_none());

        // An offset that *is* inside the file but does not point at a JPEG is
        // the same answer, for the same reason.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"II\x2a\x00");
        bytes.extend_from_slice(&8u32.to_le_bytes());
        bytes.extend_from_slice(&ifd(
            &[
                entry(tag::JPEG_OFFSET, 4, 1, 4),
                entry(tag::JPEG_LENGTH, 4, 1, 16),
            ],
            0,
        ));
        bytes.resize(64, 0x5a);
        let (_dir, path) = written("notjpeg.dng", &bytes);
        assert!(preview(&path).expect("read").is_none());
    }

    /// A directory that points at itself must end the walk rather than run it
    /// forever.
    #[test]
    fn an_ifd_chain_that_loops_terminates() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"II\x2a\x00");
        bytes.extend_from_slice(&8u32.to_le_bytes());
        // Next-IFD points back at this one; SubIFDs points at it too.
        bytes.extend_from_slice(&ifd(&[entry(tag::SUB_IFDS, 4, 1, 8)], 8));
        let (_dir, path) = written("loop.dng", &bytes);
        assert!(!matches!(preview(&path), Ok(Some(_))));
    }

    /// A `LONG8` SubIFD pointer near `u64::MAX` must be refused rather than
    /// wrap the bounds check that is supposed to catch it — `offset + 2` on a
    /// number the file chose is a panic in debug and a small number in release.
    #[test]
    fn a_subifd_offset_at_the_top_of_the_address_space_is_refused() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"II\x2a\x00");
        bytes.extend_from_slice(&8u32.to_le_bytes());
        // IFD0 is 2 + 12 + 4 bytes, so the out-of-line `LONG8` value that
        // follows it begins at 26.
        const VALUE_AT: u32 = 26;
        bytes.extend_from_slice(&ifd(&[entry(tag::SUB_IFDS, 16, 1, VALUE_AT)], 0));
        assert_eq!(bytes.len() as u32, VALUE_AT);
        bytes.extend_from_slice(&(u64::MAX - 1).to_le_bytes());
        let (_dir, path) = written("huge-subifd.dng", &bytes);
        assert!(preview(&path).expect("read").is_none());
    }

    /// The same for a BMFF box that states a 64-bit size of `u64::MAX`: the
    /// walk's `at + size` must not be what decides whether the box fits.
    #[test]
    fn a_box_size_at_the_top_of_the_address_space_is_refused() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&12u32.to_be_bytes());
        bytes.extend_from_slice(b"ftyp");
        bytes.extend_from_slice(b"crx ");
        // Size 1 means "a 64-bit size follows", and the one that follows is as
        // large as an offset can be.
        bytes.extend_from_slice(&1u32.to_be_bytes());
        bytes.extend_from_slice(b"uuid");
        bytes.extend_from_slice(&u64::MAX.to_be_bytes());
        let (_dir, path) = written("huge-box.cr3", &bytes);
        assert!(preview(&path).expect("read").is_none());
    }

    /// Big-endian TIFFs exist (`MM`), and the walk must read one the same way.
    #[test]
    fn a_big_endian_directory_reads_the_same() {
        let picture = jpeg(48, 32, 1500);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MM\x00\x2a");
        bytes.extend_from_slice(&8u32.to_be_bytes());
        // Two entries — the picture's pointer and its length — so IFD0 is
        // 2 + 24 + 4 bytes and the picture starts at 38.
        const PICTURE_AT: u32 = 38;
        let mut ifd0 = Vec::new();
        ifd0.extend_from_slice(&2u16.to_be_bytes());
        for (tag, value) in [
            (tag::JPEG_OFFSET, PICTURE_AT),
            (tag::JPEG_LENGTH, picture.len() as u32),
        ] {
            ifd0.extend_from_slice(&tag.to_be_bytes());
            ifd0.extend_from_slice(&4u16.to_be_bytes());
            ifd0.extend_from_slice(&1u32.to_be_bytes());
            ifd0.extend_from_slice(&value.to_be_bytes());
        }
        ifd0.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&ifd0);
        assert_eq!(
            bytes.len() as u32,
            PICTURE_AT,
            "the picture starts where IFD0 said it did"
        );
        bytes.extend_from_slice(&picture);

        let (_dir, path) = written("shot.pef", &bytes);
        assert_eq!(found(&path).jpeg, picture);
    }

    /// A JPEG's header, read off the disk: the stored size from its frame
    /// header and the orientation from its EXIF, all eight of them, and the
    /// upright size that makes.
    #[test]
    fn a_jpegs_head_gives_its_stored_size_and_its_orientation() {
        let tree = TempTree::new("raw-head");
        for value in 1..=8u16 {
            let path = tree.file(
                format!("{value}.jpg"),
                &jpeg_with_orientation(60, 40, 2000, value),
            );
            let head = jpeg_head(&path).expect("a JPEG");
            assert_eq!((head.width, head.height), (60, 40), "{value}");
            assert_eq!(head.orientation, Orientation::from_exif(value), "{value}");
            let upright = if value >= 5 { (40, 60) } else { (60, 40) };
            assert_eq!(head.upright(), upright, "{value}");
        }

        // No EXIF at all is upright as stored.
        let bare = tree.file("bare.jpg", &jpeg(60, 40, 500));
        assert_eq!(
            jpeg_head(&bare),
            Some(JpegHead {
                width: 60,
                height: 40,
                orientation: Orientation::Normal
            })
        );

        // An EXIF block behind a fat segment the walk steps over without
        // reading — a 60 KB APP2, as an ICC profile is.
        let mut fat = jpeg_with_orientation(60, 40, 2000, 6);
        let mut app2 = vec![0xff, 0xe2];
        app2.extend_from_slice(&60_000u16.to_be_bytes());
        app2.resize(2 + 60_000, 0x11);
        fat.splice(2..2, app2);
        let fat = tree.file("fat.jpg", &fat);
        let head = jpeg_head(&fat).expect("a JPEG");
        assert_eq!(head.orientation, Orientation::Rotate90);
        assert_eq!((head.width, head.height), (60, 40));

        // Not a JPEG, a JPEG cut off before its frame header, and nothing.
        let png = tree.file("not.jpg", b"\x89PNG\r\n\x1a\n");
        assert_eq!(jpeg_head(&png), None);
        let cut = jpeg_with_orientation(60, 40, 2000, 6);
        let cut = tree.file("cut.jpg", &cut[..40]);
        assert_eq!(jpeg_head(&cut), None);
        assert_eq!(jpeg_head(&tree.path().join("missing.jpg")), None);
    }
}
