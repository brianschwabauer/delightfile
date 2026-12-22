//! Snapshot layouts laid out for real under `$TMPDIR` — snapper's numbered
//! folders, ZFS's `.zfs/snapshot`, Timeshift's two trees — and the questions
//! asked of them. The filesystem is the thing under test, so nothing is mocked.

#![allow(clippy::unwrap_used)] // tests: panicking on setup failure is the point

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::*;
use crate::test_support::TempTree;

fn at(secs: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
}

/// A snapper layout: `<root>/.snapshots/<n>/{info.xml, snapshot/}`.
fn snapper(tree: &TempTree, n: u32, date: &str, description: &str) -> PathBuf {
    tree.file(
        format!(".snapshots/{n}/info.xml"),
        format!(
            "<?xml version=\"1.0\"?>\n<snapshot>\n  <type>single</type>\n  <num>{n}</num>\n  <date>{date}</date>\n  <description>{description}</description>\n</snapshot>\n"
        )
        .as_bytes(),
    );
    tree.dir(format!(".snapshots/{n}/snapshot"))
}

fn here(coverage: Coverage) -> Vec<Snapshot> {
    match coverage {
        Coverage::Here(snapshots) => snapshots,
        other => panic!("expected snapshots, got {other:?}"),
    }
}

fn names(gone: &[Gone]) -> Vec<String> {
    gone.iter()
        .map(|g| g.name.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn a_path_swaps_into_a_snapshot_and_back() {
    let snapshot = Snapshot {
        source: Source::Snapper,
        taken: at(0),
        label: String::new(),
        id: "7".into(),
        root: PathBuf::from("/home/.snapshots/7/snapshot"),
        live_root: PathBuf::from("/home"),
    };
    let live = Path::new("/home/brian/notes.txt");
    let inside = snapshot.path_of(live).unwrap();
    assert_eq!(
        inside,
        Path::new("/home/.snapshots/7/snapshot/brian/notes.txt")
    );
    assert_eq!(snapshot.live_of(&inside).unwrap(), live);
    assert!(snapshot.holds(&inside));
    assert_eq!(snapshot.path_of(Path::new("/home")).unwrap(), snapshot.root);
    // Outside its live root, and a `..` that would climb out of it.
    assert_eq!(snapshot.path_of(Path::new("/etc/fstab")), None);
    assert_eq!(snapshot.path_of(Path::new("/home/../etc")), None);
    assert_eq!(snapshot.live_of(Path::new("/elsewhere/x")), None);
}

#[test]
fn snapper_dates_are_utc() {
    assert_eq!(utc_date("2026-11-05 19:00:00"), Some(at(1_793_905_200)));
    assert_eq!(utc_date("1970-01-01 00:00:00"), Some(at(0)));
    assert_eq!(utc_date("not a date"), None);
    assert_eq!(utc_date("2026-13-05 19:00:00"), None);
}

#[test]
fn names_carry_dates_in_every_spelling() {
    // Local time: compare against the same instant read the same way.
    let expected = date_in_name("2026-11-05_13-00-01").unwrap();
    for name in [
        "2026-11-05_13-00-01",
        "autosnap_2026-11-05_13:00:01_hourly",
        "x2026.11.05 13:00:01",
    ] {
        assert_eq!(date_in_name(name), Some(expected), "{name}");
    }
    let minute = date_in_name("zfs-auto-snap_hourly-2026-11-05-1300").unwrap();
    assert_eq!(date_in_name("home.20261105T1300"), Some(minute));
    assert_eq!(
        expected.duration_since(minute).unwrap(),
        Duration::from_secs(1)
    );
    // A date with no time is midnight; no date is nothing.
    assert!(date_in_name("daily-2026-11-05").is_some());
    assert_eq!(date_in_name("8575"), None);
    assert_eq!(date_in_name("weekly"), None);
    // Digits glued to the front are not a year.
    assert_eq!(date_in_name("12026-11-05"), None);
}

#[test]
fn snapper_snapshots_are_found_newest_first() {
    let tree = TempTree::new("snapshots-snapper");
    tree.file("docs/kept.txt", b"now");
    for (n, date, what) in [
        (1, "2026-11-05 17:00:00", "timeline"),
        (3, "2026-11-05 19:00:00", "pre-update"),
        (2, "2026-11-05 18:00:00", "timeline"),
    ] {
        let root = snapper(&tree, n, date, what);
        std::fs::create_dir_all(root.join("docs")).unwrap();
    }
    // Not a snapshot: a name that is no number, a number with no `snapshot/`.
    tree.dir(".snapshots/notes");
    tree.dir(".snapshots/9");

    let found = walk(&tree.join("docs"), Some(tree.path()), &[]);
    let snapshots = here(coverage_of(found));
    let ids: Vec<&str> = snapshots.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["3", "2", "1"]);
    assert_eq!(snapshots[0].label, "pre-update");
    assert_eq!(snapshots[0].source, Source::Snapper);
    assert_eq!(snapshots[0].taken, at(1_793_905_200));
    assert_eq!(snapshots[0].live_root, tree.path());
}

/// Not on Windows: these names are dated with colons, which a file name there
/// cannot hold (and ZFS is not there to make them).
#[cfg(not(windows))]
#[test]
fn zfs_snapshots_are_dated_by_name() {
    let tree = TempTree::new("snapshots-zfs");
    tree.dir("data/photos");
    tree.dir("data/.zfs/snapshot/autosnap_2026-11-04_00:00:00_daily/photos");
    tree.dir("data/.zfs/snapshot/autosnap_2026-11-05_00:00:00_daily/photos");

    let found = walk(&tree.join("data/photos"), Some(tree.path()), &[]);
    let snapshots = here(coverage_of(found));
    assert_eq!(snapshots.len(), 2);
    assert_eq!(snapshots[0].label, "autosnap_2026-11-05_00:00:00_daily");
    assert_eq!(snapshots[0].source, Source::Zfs);
    assert_eq!(snapshots[0].live_root, tree.join("data"));
    assert_eq!(
        snapshots[0].path_of(&tree.join("data/photos")).unwrap(),
        tree.join("data/.zfs/snapshot/autosnap_2026-11-05_00:00:00_daily/photos")
    );
}

#[test]
fn timeshift_maps_its_two_layouts() {
    let tree = TempTree::new("snapshots-timeshift");
    let device = tree.dir("device");
    // rsync mode: the whole system under `localhost`.
    tree.dir("device/timeshift/snapshots/2026-11-05_13-00-01/localhost");
    tree.file(
        "device/timeshift/snapshots/2026-11-05_13-00-01/info.json",
        b"{\n  \"created\" : \"1793905201\",\n  \"tags\" : \"D\",\n  \"comments\" : \"\"\n}",
    );
    // btrfs mode: `@` and `@home`.
    tree.dir("device/timeshift-btrfs/snapshots/2026-11-04_13-00-01/@");
    tree.dir("device/timeshift-btrfs/snapshots/2026-11-04_13-00-01/@home");
    tree.file(
        "device/timeshift-btrfs/snapshots/2026-11-04_13-00-01/info.json",
        b"{ \"comments\" : \"before the \\\"big\\\" update\" }",
    );

    let mut found = Found::default();
    probe_timeshift(&device, Path::new("/home/brian/Work"), &mut found);
    let snapshots = here(coverage_of(found));
    assert_eq!(snapshots.len(), 2);
    let rsync = &snapshots[0];
    assert_eq!(rsync.label, "daily");
    assert_eq!(rsync.live_root, Path::new("/"));
    assert_eq!(
        rsync.path_of(Path::new("/home/brian/Work")).unwrap(),
        tree.join("device/timeshift/snapshots/2026-11-05_13-00-01/localhost/home/brian/Work")
    );
    // A folder under /home is held by `@home`, never by `@` as well.
    let btrfs = &snapshots[1];
    assert_eq!(btrfs.label, "before the \"big\" update");
    assert_eq!(btrfs.live_root, Path::new("/home"));
    assert_eq!(
        btrfs.path_of(Path::new("/home/brian/Work")).unwrap(),
        tree.join("device/timeshift-btrfs/snapshots/2026-11-04_13-00-01/@home/brian/Work")
    );

    // A folder outside /home is `@`'s.
    let mut found = Found::default();
    probe_timeshift(&device, Path::new("/etc"), &mut found);
    let roots: Vec<PathBuf> = here(coverage_of(found))
        .into_iter()
        .map(|s| s.live_root)
        .collect();
    assert_eq!(roots, [PathBuf::from("/"), PathBuf::from("/")]);
}

#[test]
fn nothing_found_is_nothing() {
    let tree = TempTree::new("snapshots-none");
    tree.dir("plain");
    assert_eq!(
        coverage_of(walk(&tree.join("plain"), Some(tree.path()), &[])),
        Coverage::Nothing
    );
}

#[cfg(unix)]
#[test]
fn snapshots_kept_from_this_user_say_how_to_read_them() {
    use std::os::unix::fs::PermissionsExt;
    if crate::platform::user::uid() == 0 {
        return; // root reads anything
    }
    let tree = TempTree::new("snapshots-locked");
    tree.dir("docs");
    let locked = tree.dir(".snapshots");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

    let coverage = coverage_of(walk(&tree.join("docs"), Some(tree.path()), &[]));
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    match coverage {
        Coverage::Unreadable(u) => {
            assert_eq!(u.source, Source::Snapper);
            assert_eq!(u.at, tree.path());
            assert!(u.hint.contains("set-config ALLOW_USERS="), "{}", u.hint);
            assert!(u.hint.contains("SYNC_ACL=yes"), "{}", u.hint);
        }
        other => panic!("expected unreadable, got {other:?}"),
    }
}

#[test]
fn readable_snapshots_beat_unreadable_ones() {
    let tree = TempTree::new("snapshots-mixed");
    let found = Found {
        snapshots: vec![Snapshot {
            source: Source::Zfs,
            taken: at(5),
            label: "a".into(),
            id: "a".into(),
            root: tree.join("a"),
            live_root: tree.path().to_path_buf(),
        }],
        unreadable: vec![Unreadable {
            source: Source::Snapper,
            at: tree.path().to_path_buf(),
            hint: String::new(),
        }],
    };
    assert!(matches!(coverage_of(found), Coverage::Here(s) if s.len() == 1));
}

/// Three snapper snapshots of `docs/`, oldest to newest, then the folder now.
fn history(tree: &TempTree) -> Vec<Snapshot> {
    let old = snapper(tree, 1, "2026-11-05 17:00:00", "timeline");
    std::fs::create_dir_all(old.join("docs/folder")).unwrap();
    std::fs::write(old.join("docs/a.txt"), "first").unwrap();
    std::fs::write(old.join("docs/old.txt"), "gone long ago").unwrap();
    std::fs::write(old.join("docs/kept.txt"), "same").unwrap();

    let mid = snapper(tree, 2, "2026-11-05 18:00:00", "timeline");
    std::fs::create_dir_all(mid.join("docs")).unwrap();
    std::fs::write(mid.join("docs/a.txt"), "first").unwrap(); // the same version
                                                              // The same version keeps its time across snapshots, as real ones do:
                                                              // two writes a clock tick apart would otherwise read as two versions.
    let first = std::fs::metadata(old.join("docs/a.txt"))
        .unwrap()
        .modified()
        .unwrap();
    std::fs::File::options()
        .write(true)
        .open(mid.join("docs/a.txt"))
        .unwrap()
        .set_modified(first)
        .unwrap();
    std::fs::write(mid.join("docs/kept.txt"), "same").unwrap();
    std::fs::write(mid.join("docs/folder"), "a file now").unwrap(); // kind changed

    let new = snapper(tree, 3, "2026-11-05 19:00:00", "timeline");
    std::fs::create_dir_all(new.join("docs")).unwrap();
    std::fs::write(new.join("docs/a.txt"), "second!").unwrap();
    std::fs::write(new.join("docs/kept.txt"), "same").unwrap();
    std::fs::write(new.join("docs/recent.txt"), "deleted an hour ago").unwrap();

    // Now: a.txt edited again, recent.txt and old.txt and folder gone.
    tree.file("docs/a.txt", b"third, longest");
    tree.file("docs/kept.txt", b"same");
    tree.file("docs/new.txt", b"added since");

    // Give the copies of kept.txt the live one's mtime, so they read the same.
    let live = std::fs::metadata(tree.join("docs/kept.txt"))
        .unwrap()
        .modified()
        .unwrap();
    for n in 1..=3 {
        let f = std::fs::File::options()
            .write(true)
            .open(tree.join(format!(".snapshots/{n}/snapshot/docs/kept.txt")))
            .unwrap();
        f.set_modified(live).unwrap();
    }
    here(coverage_of(walk(
        &tree.join("docs"),
        Some(tree.path()),
        &[],
    )))
}

#[test]
fn deleted_names_come_with_the_last_snapshot_that_had_them() {
    let tree = TempTree::new("snapshots-deleted");
    let snapshots = history(&tree);
    let gone = deleted_in(&tree.join("docs"), &snapshots);
    // Newest snapshot first: recent.txt (in 3), then folder (in 2), then old.txt (1).
    assert_eq!(names(&gone), ["recent.txt", "folder", "old.txt"]);
    assert_eq!(gone[0].last_seen.id, "3");
    assert_eq!(gone[1].last_seen.id, "2");
    assert!(!gone[1].dir, "in snapshot 2 it was a file");
    assert_eq!(
        gone[2].path,
        tree.join(".snapshots/1/snapshot/docs/old.txt")
    );
}

#[test]
fn a_folder_no_snapshot_held_has_no_deleted_names() {
    let tree = TempTree::new("snapshots-young");
    let snapshots = history(&tree);
    tree.dir("docs/brand-new");
    assert!(deleted_in(&tree.join("docs/brand-new"), &snapshots).is_empty());
}

#[test]
fn versions_skip_the_current_one_and_runs_of_the_same() {
    let tree = TempTree::new("snapshots-versions");
    let snapshots = history(&tree);
    let versions = versions_of(&tree.join("docs/a.txt"), &snapshots);
    // 3 has "second!"; 2 and 1 both have "first" — one version, snapshot 2's.
    let ids: Vec<&str> = versions.iter().map(|v| v.snapshot.id.as_str()).collect();
    assert_eq!(ids, ["3", "2"]);
    assert_eq!(versions[0].size, 7);
    assert_eq!(
        versions[1].path,
        tree.join(".snapshots/2/snapshot/docs/a.txt")
    );

    // Unchanged in every snapshot: no earlier versions.
    assert!(versions_of(&tree.join("docs/kept.txt"), &snapshots).is_empty());
    // A file and then a folder by the same name are two versions.
    let folder = versions_of(&tree.join("docs/folder"), &snapshots);
    assert_eq!(
        folder.iter().map(|v| v.dir).collect::<Vec<_>>(),
        [false, true]
    );
}

#[test]
fn a_comparison_says_what_differs_by_name() {
    let tree = TempTree::new("snapshots-compare");
    let snapshots = history(&tree);
    let newest = compare(&tree.join("docs"), &snapshots[0]).unwrap();
    assert_eq!(newest.deleted, [OsString::from("recent.txt")]);
    assert_eq!(newest.changed, [OsString::from("a.txt")]);
    assert_eq!(newest.added, [OsString::from("new.txt")]);
    assert!(!newest.same());

    // A snapshot that does not hold the folder at all.
    tree.dir("docs/brand-new");
    assert_eq!(compare(&tree.join("docs/brand-new"), &snapshots[0]), None);
}

#[test]
fn a_path_inside_a_snapshot_names_it() {
    let tree = TempTree::new("snapshots-containing");
    let root = snapper(&tree, 12, "2026-11-05 19:00:00", "pre-update");
    std::fs::create_dir_all(root.join("docs/deep")).unwrap();
    tree.dir("data/.zfs/snapshot/autosnap_2026-11-05_daily/photos");
    tree.dir("dev/timeshift/snapshots/2026-11-05_13-00-01/localhost/home");
    tree.dir("dev/timeshift-btrfs/snapshots/2026-11-04_13-00-01/@home/brian");

    let inside = root.join("docs/deep");
    let snapshot = containing(&inside).unwrap();
    assert_eq!(
        (snapshot.source, snapshot.id.as_str()),
        (Source::Snapper, "12")
    );
    assert_eq!(snapshot.label, "pre-update");
    assert_eq!(snapshot.live_root, tree.path());
    assert_eq!(snapshot.live_of(&inside).unwrap(), tree.join("docs/deep"));
    // The snapshot's own root is inside it too.
    assert_eq!(containing(&root).unwrap().id, "12");

    let zfs =
        containing(&tree.join("data/.zfs/snapshot/autosnap_2026-11-05_daily/photos")).unwrap();
    assert_eq!(
        (zfs.source, zfs.live_root.clone()),
        (Source::Zfs, tree.join("data"))
    );

    let rsync =
        containing(&tree.join("dev/timeshift/snapshots/2026-11-05_13-00-01/localhost/home"))
            .unwrap();
    assert_eq!(rsync.live_root, Path::new("/"));
    assert_eq!(
        rsync
            .live_of(&tree.join("dev/timeshift/snapshots/2026-11-05_13-00-01/localhost/home"))
            .unwrap(),
        Path::new("/home")
    );
    let btrfs =
        containing(&tree.join("dev/timeshift-btrfs/snapshots/2026-11-04_13-00-01/@home/brian"))
            .unwrap();
    assert_eq!(
        btrfs.live_of(&btrfs.root.join("brian")).unwrap(),
        Path::new("/home/brian")
    );

    // Not a snapshot: the folder that holds them, and a live one.
    assert_eq!(containing(&tree.join(".snapshots/12")), None);
    assert_eq!(containing(&tree.join("docs")), None);
}
