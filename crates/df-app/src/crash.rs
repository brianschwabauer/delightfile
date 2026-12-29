//! What a panic leaves behind: a report in the state folder, beside the undo
//! journal, and a marker that tells the next window to say there is one.
//!
//! Without this a panic in a program started from the desktop is gone the
//! moment it happens: stderr goes nowhere and there is no log file. The report
//! holds the version, the time, the platform, the panic and its backtrace, and
//! nothing about the machine or the person (no command line, environment or
//! working directory), because it is meant to be pasted into a public bug
//! report as it is.

use std::backtrace::Backtrace;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The report, one entry per panic.
const LOG: &str = "crash.log";

/// Made on every panic and removed by the window that announces it, so a
/// report is announced once however many windows start afterwards.
const MARKER: &str = "crash.unseen";

/// Past this the next entry starts the file over. A program that panics in a
/// loop would otherwise grow the file for ever, and the newest entry is the
/// one anyone wants.
const CAP: u64 = 256 * 1024;

/// `delightfile` in the platform's state folder, where the journal lives.
/// `None` without a state folder, and then nothing is written.
fn dir() -> Option<PathBuf> {
    df_core::platform::dirs::state_dir().map(|dir| dir.join("delightfile"))
}

/// Install the panic hook, writing into the state folder. Called once, from
/// `main`, before anything that could panic.
pub fn install() {
    if let Some(dir) = dir() {
        install_in(dir);
    }
}

/// Install the panic hook, writing into `dir`. Apart from [`install`] so a
/// test can point it at a folder of its own.
pub fn install_in(dir: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // The report first and then the hook that was there before, so stderr
        // says exactly what it said before this existed.
        record(&dir, info);
        previous(info);
    }));
}

/// The report's path if a panic has happened since the last call, removing
/// the marker so it is said once. For the window that is about to say so.
pub fn take_unseen() -> Option<PathBuf> {
    dir().and_then(|dir| take_unseen_in(&dir))
}

/// [`take_unseen`] in `dir`.
pub fn take_unseen_in(dir: &Path) -> Option<PathBuf> {
    fs::remove_file(dir.join(MARKER))
        .ok()
        .map(|()| dir.join(LOG))
}

/// Write one panic's entry and the marker. Every failure is dropped: this runs
/// inside the panic hook, where a second panic aborts the process and takes
/// the first one's message with it.
fn record(dir: &Path, info: &PanicHookInfo<'_>) {
    let thread = std::thread::current();
    let location = info
        .location()
        .map(|at| format!("{}:{}:{}", at.file(), at.line(), at.column()));
    let message = payload_text(info.payload());
    let backtrace = Backtrace::force_capture();
    let text = entry(
        SystemTime::now(),
        thread.name().unwrap_or("<unnamed>"),
        location.as_deref(),
        message,
        &backtrace,
    );
    append(dir, &text);
}

/// The panic's message, when it is text: `panic!("…")` with arguments makes a
/// `String`, without them a `&str`. Anything else was `panic_any` with a value
/// this cannot show.
fn payload_text(payload: &(dyn std::any::Any + Send)) -> &str {
    if let Some(text) = payload.downcast_ref::<&str>() {
        text
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text
    } else {
        "(the panic carried no text)"
    }
}

/// One entry, ending without a newline.
fn entry(
    at: SystemTime,
    thread: &str,
    location: Option<&str>,
    message: &str,
    backtrace: &dyn std::fmt::Display,
) -> String {
    let mut text = String::new();
    // Into a `String` with `write!` rather than `format!`: a `Display` that
    // fails makes `format!` panic, and this must not.
    let _ = write!(
        text,
        "delightfile {} at {} on {} {}\nthread '{thread}' panicked at {}:\n{message}\n{backtrace}",
        env!("CARGO_PKG_VERSION"),
        utc(at),
        std::env::consts::OS,
        std::env::consts::ARCH,
        location.unwrap_or("an unknown place"),
    );
    text.truncate(text.trim_end().len());
    text
}

/// RFC 3339 in UTC, `2026-12-24T15:04:05Z`: the trash's `DeletionDate` text,
/// which is UTC already, with the `Z` that says so.
fn utc(at: SystemTime) -> String {
    format!("{}Z", df_core::platform::trash::iso8601_utc(at))
}

/// Add `text` to the report in `dir`, or start the report over with it when
/// the report is past [`CAP`], and make the marker.
fn append(dir: &Path, text: &str) {
    let _ = fs::create_dir_all(dir);
    let log = dir.join(LOG);
    let size = fs::metadata(&log).map(|meta| meta.len()).unwrap_or(0);
    let (file, separator) = if size > CAP {
        (File::create(&log), "")
    } else {
        let file = OpenOptions::new().create(true).append(true).open(&log);
        (file, if size > 0 { "\n" } else { "" })
    };
    if let Ok(mut file) = file {
        // One write for the whole entry, so two threads panicking at once
        // land as two entries and not as interleaved lines.
        let _ = file.write_all(format!("{separator}{text}\n").as_bytes());
    }
    let _ = File::create(dir.join(MARKER));
}

#[cfg(test)]
mod tests {
    use super::*;
    use df_core::test_support::TempTree;
    use std::sync::Arc;
    use std::time::Duration;

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn an_entry_has_the_version_time_thread_place_and_message() {
        let text = entry(
            at(1_798_124_645),
            "worker",
            Some("crates/df-app/src/x.rs:12:5"),
            "it broke",
            &"stack backtrace:\n   0: here\n",
        );
        let mut lines = text.lines();
        assert_eq!(
            lines.next(),
            Some(
                format!(
                    "delightfile {} at 2026-12-24T15:04:05Z on {} {}",
                    env!("CARGO_PKG_VERSION"),
                    std::env::consts::OS,
                    std::env::consts::ARCH
                )
                .as_str()
            )
        );
        assert_eq!(
            lines.next(),
            Some("thread 'worker' panicked at crates/df-app/src/x.rs:12:5:")
        );
        assert_eq!(lines.next(), Some("it broke"));
        assert_eq!(lines.next(), Some("stack backtrace:"));
        assert!(!text.ends_with('\n'));
    }

    #[test]
    fn utc_times_are_rfc_3339() {
        assert_eq!(utc(at(0)), "1970-01-01T00:00:00Z");
        // A leap day, and the second before and after it.
        assert_eq!(utc(at(1_709_164_800)), "2024-02-29T00:00:00Z");
        assert_eq!(utc(at(1_709_164_799)), "2024-02-28T23:59:59Z");
        assert_eq!(utc(at(1_709_251_200)), "2024-03-01T00:00:00Z");
        assert_eq!(utc(at(951_782_400)), "2000-02-29T00:00:00Z");
        assert_eq!(utc(at(1_798_124_645)), "2026-12-24T15:04:05Z");
    }

    #[test]
    fn a_small_report_is_added_to_and_a_big_one_started_over() {
        let tree = TempTree::new("crash-append");
        let log = tree.join(LOG);

        append(tree.path(), "first");
        append(tree.path(), "second");
        assert_eq!(
            fs::read_to_string(&log).ok().as_deref(),
            Some("first\n\nsecond\n")
        );

        fs::write(&log, vec![b'x'; CAP as usize + 1]).expect("write");
        append(tree.path(), "third");
        assert_eq!(fs::read_to_string(&log).ok().as_deref(), Some("third\n"));
    }

    #[test]
    fn the_marker_is_taken_once() {
        let tree = TempTree::new("crash-marker");
        assert_eq!(take_unseen_in(tree.path()), None);
        append(tree.path(), "entry");
        assert_eq!(take_unseen_in(tree.path()), Some(tree.join(LOG)));
        assert_eq!(take_unseen_in(tree.path()), None);
    }

    #[test]
    fn a_panic_on_another_thread_is_reported() {
        let tree = TempTree::new("crash-hook");
        // The harness's own hook, kept where both the hook installed here and
        // the one put back afterwards can call it.
        let original: Arc<dyn Fn(&PanicHookInfo<'_>) + Send + Sync> =
            Arc::from(std::panic::take_hook());
        let inner = Arc::clone(&original);
        std::panic::set_hook(Box::new(move |info| inner(info)));
        install_in(tree.path().to_path_buf());

        let message = format!("crash test {}", std::process::id());
        let thrown = message.clone();
        let joined = std::thread::Builder::new()
            .name("crash-test-thread".to_string())
            .spawn(move || panic!("{thrown}"))
            .expect("spawn")
            .join();

        drop(std::panic::take_hook());
        std::panic::set_hook(Box::new(move |info| original(info)));

        assert!(joined.is_err());
        let report = fs::read_to_string(tree.join(LOG)).expect("report");
        assert!(report.contains("thread 'crash-test-thread' panicked at"));
        assert!(report.contains(&message));
        assert!(tree.join(MARKER).exists());
    }
}
