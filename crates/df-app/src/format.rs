//! The right-hand column of a row: whatever the current linemode says
//! (PLAN §4.1's `m` chord).
//!
//! All of it is a pure function of an [`Entry`] and a [`LineMode`], because the
//! column is drawn for every visible row on every frame and none of it may go
//! back to the filesystem — [`Entry`] was stat'd once at scan time and carries
//! everything these need.
//!
//! The one impure corner is the clock: turning a `SystemTime` into the year and
//! month a person lives in needs the machine's timezone, and the timezone lives
//! behind the C library. That call is isolated to [`civil_local`]; the
//! formatting itself is [`stamp`], which is pure and tested.

use std::time::{SystemTime, UNIX_EPOCH};

use df_core::config::LineMode;
use df_core::fs::Entry;

/// What a row's second column says.
///
/// A file with no owner and no POSIX bits — one on a Windows drive (W4.29) —
/// says `ro` or `rw` for its read-only attribute, and `h` after it when it
/// is hidden, under Permissions, and nothing under Owner; a server's file
/// says what the server does anywhere.
pub fn linemode_text(entry: &Entry, mode: LineMode) -> String {
    let posix = crate::platform::POSIX_PERMISSIONS || crate::remote::is_remote(&entry.path);
    match mode {
        LineMode::Size => size_text(entry),
        LineMode::Permissions if !posix => attributes_text(entry),
        LineMode::Owner if !posix => UNKNOWN_SIZE.to_string(),
        LineMode::Permissions => entry.permissions_string(),
        // A hole is normal here, not an error: `btime` is absent on ext4
        // without a big enough inode and on most network mounts (see
        // [`Entry::btime`]), so the column says "nothing to show" rather than
        // going blank and looking like a rendering bug.
        LineMode::Mtime => time_text(entry.mtime),
        LineMode::Btime => time_text(entry.btime),
        LineMode::Owner => entry.owner_label(),
        // Every tag by name, the colourless ones too: the dots after the
        // name say which colours a file wears, and this says the rest.
        LineMode::Tags => entry.tags.join(", "),
        LineMode::None => String::new(),
    }
}

/// `ro`/`rw`, from the write bits a platform with only a read-only
/// attribute sets from it, and ` h` for a hidden file.
fn attributes_text(entry: &Entry) -> String {
    let access = if entry.mode & 0o222 == 0 { "ro" } else { "rw" };
    if entry.is_hidden {
        format!("{access} h")
    } else {
        access.to_string()
    }
}

fn time_text(time: Option<SystemTime>) -> String {
    time.and_then(local_stamp)
        .unwrap_or_else(|| UNKNOWN_SIZE.to_string())
}

/// Nothing to say here. An em dash rather than `0 B` or a blank: a zero is a
/// lie a person can act on, and a blank column looks like a rendering fault.
///
/// A directory wears it only until [`crate::folders`] has something — a child
/// count within a frame or two, a recursive size a moment later. It is still
/// the honest answer for the seconds before that, for a directory that could
/// not be read, and for a timestamp the C library would not convert.
const UNKNOWN_SIZE: &str = "—";

/// What a folder with nothing in it says instead of a size.
const EMPTY_FOLDER: &str = "empty";

fn size_text(entry: &Entry) -> String {
    if entry.is_dir() {
        return UNKNOWN_SIZE.to_string();
    }
    human_size(entry.len)
}

/// The size column's text for a **directory**, from whatever the walk has said
/// so far (PLAN §7.3). `None` means "nothing yet", and the caller draws its em
/// dash.
///
/// Four answers, best first:
///
/// - `empty`, for a folder with nothing in it: not `0 B`, which is what a size
///   says about a file, and not the block some filesystems charge for it;
/// - a settled size — `4.2 MB`, the real recursive total;
/// - a running size — `~4.2 MB`, where the tilde means *still counting, and it
///   will only go up*. The mark is on the **left** because that is where the
///   eye starts a right-aligned number, so a column of them reads as one state
///   rather than as a footnote per row;
/// - a child count — `12 items`, which is not a size and does not look like
///   one. The unit word is the whole point: a bare `12` in a column of `4.2 MB`
///   would read as twelve bytes. A count that hit the counting cap says
///   `10,000+ items`: the pass stopped there, and rounding "a lot" up to a
///   precise-looking number would be a figure nobody could reproduce. The
///   count is grouped like every other count a person reads, and the same way
///   [`df_core::du::MAX_COUNTED_ENTRIES`]'s own doc spells it.
pub fn folder_size_text(
    size: Option<crate::folders::Size>,
    count: Option<df_core::du::ChildCount>,
) -> Option<String> {
    if count.is_some_and(|count| count.entries == 0 && !count.capped) {
        return Some(EMPTY_FOLDER.to_string());
    }
    if let Some(size) = size {
        let bytes = human_size(size.bytes);
        return Some(if size.settled {
            bytes
        } else {
            format!("~{bytes}")
        });
    }
    let count = count?;
    let plus = if count.capped { "+" } else { "" };
    Some(format!(
        "{}{plus} {}",
        df_core::text::grouped(count.entries),
        if count.entries == 1 && !count.capped {
            "item"
        } else {
            "items"
        }
    ))
}

/// Bytes, the way a file manager says them.
///
/// Binary multiples (1024), because this measures what a directory *costs* on
/// disk and that is the unit every other tool on the machine — `ls -lh`, `du
/// -h`, yazi itself — reports. One decimal place past the byte range: two is
/// noise at a glance and none loses the difference between a 1.2 MB and a
/// 1.9 MB photo, which is exactly the comparison the column is scanned for.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    const STEP: f64 = 1024.0;
    if bytes < STEP as u64 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= STEP && unit + 1 < UNITS.len() {
        value /= STEP;
        unit += 1;
    }
    // Rounding can push 1023.97 KB to "1024.0 KB", which is a number nobody
    // writes; carry it into the next unit instead.
    if value >= STEP - 0.05 && unit + 1 < UNITS.len() {
        value /= STEP;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// `25-08-31 14:22` — the format yazi's linemode uses, kept for the reason
/// every default here is kept: the column has to look like the one it replaces.
///
/// Two-digit year because the column is scanned, not read: the day and the time
/// are what distinguish this morning's downloads from last week's, and a
/// four-digit year buys two characters of width to say "still the 2000s".
pub fn stamp(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> String {
    format!(
        "{:02}-{:02}-{:02} {:02}:{:02}",
        year.rem_euclid(100),
        month,
        day,
        hour,
        minute
    )
}

/// A timestamp for the spot panel (PLAN §6): the **full** year, and a dash when
/// there is nothing to say.
///
/// The list's column is two characters of year because it is scanned in a
/// column six times a second; the spot panel is read once, deliberately, and is
/// where "was this 2015 or 2025" gets answered.
pub fn long_stamp(time: Option<SystemTime>) -> String {
    let Some((year, month, day, hour, minute)) = time.and_then(civil_local) else {
        return UNKNOWN_SIZE.to_string();
    };
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// `20260831_142233` — a stamp that is safe in a **file name**.
///
/// The clipboard's own paste target (PLAN §7.4: an image on the clipboard is
/// saved as `clipboard_<stamp>.png`). No colons, no spaces and no dashes to be
/// mistaken for an option: this string ends up on a command line sooner or
/// later. Local time, so the file sorts next to whatever else was made this
/// afternoon, and seconds, because two pastes a minute apart is not a rare
/// thing to do.
pub fn file_stamp(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() % 60)
        .unwrap_or(0);
    match civil_local(time) {
        Some((year, month, day, hour, minute)) => {
            format!("{year:04}{month:02}{day:02}_{hour:02}{minute:02}{seconds:02}")
        }
        // A clock the C library cannot make sense of still has to produce a
        // unique name; the epoch second is one.
        None => format!(
            "{}",
            time.duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        ),
    }
}

fn local_stamp(time: SystemTime) -> Option<String> {
    let (year, month, day, hour, minute) = civil_local(time)?;
    Some(stamp(year, month, day, hour, minute))
}

/// A `SystemTime` in the machine's local timezone, as `(year, month, day, hour,
/// minute)`.
///
/// The C library's local time ([`df_core::platform::time::local_civil`]:
/// `localtime_r` on Linux and macOS, `localtime_s` on Windows) rather than a
/// hand-rolled calendar: the calendar is the easy half, and the hard half —
/// which offset applied on this date, in this zone, under this year's DST
/// rules — is a copy of `/usr/share/zoneinfo` that this program has no
/// business carrying.
fn civil_local(time: SystemTime) -> Option<(i32, u32, u32, u32, u32)> {
    // Times before 1970 are legal on a filesystem (an archive with a bogus
    // stamp, a clock that was wrong) and `duration_since` refuses them, so the
    // sign is recovered rather than dropped.
    let secs = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).ok()?,
        Err(e) => -i64::try_from(e.duration().as_secs()).ok()?,
    };
    let civil = df_core::platform::time::local_civil(secs)?;
    Some((civil.year, civil.month, civil.day, civil.hour, civil.minute))
}

/// When a snapshot was taken, the way a person says it: `Today 13:00`,
/// `Yesterday 13:00`, `Tue 13:00` within the week, `Tue 4 Nov 13:00` before
/// that, and the year only when it is not this one (`plans/snapshots/`).
///
/// A snapshot card is a list of moments to choose between, and the
/// question is always "before or after I broke it" — which "this morning"
/// answers at a glance and `26-11-05 09:00` makes you work out.
pub fn when(time: SystemTime, now: SystemTime) -> String {
    let (Some(at), Some(today)) = (civil_local(time), civil_local(now)) else {
        return UNKNOWN_SIZE.to_string();
    };
    let (year, month, day, hour, minute) = at;
    let clock = format!("{hour:02}:{minute:02}");
    let days = day_number(year, month, day);
    let ago = day_number(today.0, today.1, today.2) - days;
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    // Day 0 (1 Jan 1970) was a Thursday.
    let weekday = WEEKDAYS[days.rem_euclid(7) as usize];
    match ago {
        0 => format!("Today {clock}"),
        1 => format!("Yesterday {clock}"),
        2..=6 => format!("{weekday} {clock}"),
        _ => {
            let month = MONTHS[(month.clamp(1, 12) - 1) as usize];
            if year == today.0 {
                format!("{weekday} {day} {month} {clock}")
            } else {
                format!("{weekday} {day} {month} {year} {clock}")
            }
        }
    }
}

/// Days since 1 January 1970 (Howard Hinnant's `days_from_civil`).
fn day_number(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_time_says_how_long_ago_in_words() {
        use std::time::Duration;
        let now = SystemTime::now();
        assert!(when(now, now).starts_with("Today "), "{}", when(now, now));
        let day = Duration::from_secs(86_400);
        assert!(when(now - day, now).starts_with("Yesterday "));
        let three = when(now - day * 3, now);
        assert!(
            ["Mon ", "Tue ", "Wed ", "Thu ", "Fri ", "Sat ", "Sun "]
                .iter()
                .any(|d| three.starts_with(d)),
            "{three}"
        );
        assert_eq!(three.split(' ').count(), 2, "{three}");
        // Weeks back: the date is spelled out.
        let old = when(now - day * 30, now);
        assert!(old.split(' ').count() >= 4, "{old}");
        assert_eq!(day_number(1970, 1, 1), 0);
        // 5 Nov 2026 was a Thursday, the weekday table's day 0.
        assert_eq!(day_number(2026, 11, 5), 20_762);
        assert_eq!(day_number(2026, 11, 5).rem_euclid(7), 0);
    }

    #[test]
    fn small_sizes_are_exact_bytes() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1), "1 B");
        assert_eq!(human_size(1023), "1023 B");
    }

    #[test]
    fn larger_sizes_carry_one_decimal_and_binary_units() {
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(1024 * 1024), "1.0 MB");
        assert_eq!(human_size(1024 * 1024 * 1024 * 3 / 2), "1.5 GB");
        assert_eq!(human_size(1024u64.pow(5)), "1.0 PB");
        // The top unit does not run out: an absurd number stays in PB rather
        // than indexing past the table.
        assert!(human_size(u64::MAX).ends_with(" PB"));
    }

    /// A file on a Windows drive has no owner and no POSIX bits (W4.29): its
    /// permissions column says `rw` or `ro`, and `h` when it is hidden, and
    /// its owner column nothing; elsewhere they are the mode string and the
    /// owner as ever.
    #[test]
    fn a_file_with_no_posix_bits_says_its_attributes() {
        let tree = df_core::test_support::TempTree::new("linemode-attrs");
        let mut entry = Entry::read(tree.file("a.txt", b"x")).expect("read");
        let permissions = linemode_text(&entry, LineMode::Permissions);
        let owner = linemode_text(&entry, LineMode::Owner);
        if cfg!(windows) {
            assert_eq!(permissions, "rw");
            assert_eq!(owner, UNKNOWN_SIZE);
            entry.mode &= !0o222;
            entry.is_hidden = true;
            assert_eq!(linemode_text(&entry, LineMode::Permissions), "ro h");
        } else {
            assert_eq!(permissions, entry.permissions_string());
            assert_eq!(owner, entry.owner_label());
        }
    }

    /// The three things a directory row can say, and the order they are said
    /// in. This is the whole of PLAN §7.3's size column as a pure function.
    #[test]
    fn a_folder_says_the_best_thing_it_knows() {
        use crate::folders::Size;
        let settled = |bytes| {
            Some(Size {
                bytes,
                settled: true,
            })
        };
        let counting = |bytes| {
            Some(Size {
                bytes,
                settled: false,
            })
        };
        let count = |entries| {
            Some(df_core::du::ChildCount {
                entries,
                capped: false,
            })
        };
        let capped = |entries| {
            Some(df_core::du::ChildCount {
                entries,
                capped: true,
            })
        };

        assert_eq!(folder_size_text(None, None), None, "the em dash stands");
        assert_eq!(
            folder_size_text(None, count(12)).as_deref(),
            Some("12 items")
        );
        // A count is a count, not a size: singular reads as English, and an
        // empty folder says so rather than showing a dash.
        assert_eq!(folder_size_text(None, count(1)).as_deref(), Some("1 item"));
        assert_eq!(folder_size_text(None, count(0)).as_deref(), Some("empty"));
        // A count that stopped at the cap says so rather than claiming to be
        // the answer.
        assert_eq!(
            folder_size_text(None, capped(10_000)).as_deref(),
            Some("10,000+ items")
        );

        // A size outranks a count the moment there is one, tilde and all.
        assert_eq!(
            folder_size_text(counting(1536), count(12)).as_deref(),
            Some("~1.5 KB")
        );
        assert_eq!(
            folder_size_text(settled(1536), count(12)).as_deref(),
            Some("1.5 KB")
        );
        // No bytes and no count is still `0 B`, which is all that is known.
        // With the count, the folder is empty whatever its own block costs.
        assert_eq!(folder_size_text(settled(0), None).as_deref(), Some("0 B"));
        assert_eq!(
            folder_size_text(settled(4096), count(0)).as_deref(),
            Some("empty")
        );
    }

    /// The rounding corner: a shade under the next unit must not print a
    /// four-digit mantissa.
    #[test]
    fn a_size_that_rounds_up_carries_into_the_next_unit() {
        assert_eq!(human_size(1024 * 1024 - 1), "1.0 MB");
        assert_eq!(human_size(1024 * 1024 * 1024 - 1), "1.0 GB");
    }

    #[test]
    fn timestamps_are_two_digit_year_and_zero_padded() {
        assert_eq!(stamp(2025, 8, 31, 14, 22), "25-08-31 14:22");
        assert_eq!(stamp(2001, 1, 2, 3, 4), "01-01-02 03:04");
        // A year before 2000 still gives two digits rather than a negative.
        assert_eq!(stamp(1999, 12, 31, 23, 59), "99-12-31 23:59");
    }

    /// The one thing that can be asserted about the timezone call without
    /// pinning the machine's zone: the epoch is somewhere in 1969–1970.
    #[test]
    fn the_epoch_lands_in_the_right_year() {
        let (year, ..) = civil_local(UNIX_EPOCH).expect("localtime_r");
        assert!((1969..=1970).contains(&year), "got {year}");
    }
}
