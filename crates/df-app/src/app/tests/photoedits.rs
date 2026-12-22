//! Photo edits through the app: the gate the three commands share, their
//! palette rows and the row menu's Photo edits list, and a run over a
//! stand-in delightviewer — its argv, its lines, and the toast they add up to.
//!
//! **No frame is run** over a listing of pictures: the preview would look
//! for their thumbnails in the shared cache the fixture keeps out of (see
//! [`Fixture`]), and the gates, the rows and the job need no frame.

use super::*;

const COMMANDS: [Command; 3] = [
    Command::PasteLook,
    Command::ExportEdits,
    Command::ClearEdits,
];

/// A fixture whose listing is `photos/`, holding `names` — written as a few
/// bytes each, which is all a type by name needs.
fn photos(name: &str, names: &[&str]) -> Fixture {
    let mut app = Fixture::with_folders(name, &["a.txt"], &["photos"]);
    let dir = app.files.join("photos");
    for name in names {
        std::fs::write(dir.join(name), b"x").expect("write");
    }
    app.navigate(dir, Instant::now());
    settle_here(&mut app);
    app
}

/// Put the cursor on `name`, and with `select` mark it.
fn at(app: &mut App, name: &str, select: bool) {
    let position = app
        .tab()
        .cwd
        .dir
        .position_of(name)
        .unwrap_or_else(|| panic!("{name} is not in the listing"));
    let dir = &mut app.tabs.active_mut().cwd.dir;
    dir.set_cursor(position);
    if select {
        dir.toggle_selected(position);
    }
}

/// The row menu as it would open on the cursor's row now.
fn row_menu(app: &mut App) -> Vec<menu::Item> {
    app.open_menu(egui::pos2(300.0, 300.0));
    app.menu.as_ref().expect("the row menu is up").items.clone()
}

/// A picture, a RAW among them, on this disk: every command goes. Anything
/// that is not a picture in the targets, or no target at all, is turned
/// away with one sentence, and so is an archive's row — before any task.
#[test]
fn the_gate_wants_pictures_on_this_machine() {
    let mut app = photos("photo-gate", &["a.jpg", "b.CR2", "c.txt"]);
    let now = Instant::now();
    at(&mut app, "a.jpg", true);
    at(&mut app, "b.CR2", true);
    for command in COMMANDS {
        assert_eq!(app.refusal(command), None, "{command:?} on two pictures");
    }

    at(&mut app, "c.txt", true);
    for command in COMMANDS {
        assert_eq!(
            app.refusal(command),
            Some(PHOTO_EDITS_PICTURES),
            "{command:?}"
        );
        app.toasts.clear();
        app.run(command, 10, now);
        assert_eq!(toast_text(&app), Some(PHOTO_EDITS_PICTURES));
    }
    assert!(app.remote_ops.is_empty(), "no job was spawned");

    // No target at all: nothing to edit.
    let mut empty = Fixture::with_folders("photo-gate-empty", &[], &["photos"]);
    let dir = empty.files.join("photos");
    empty.navigate(dir, now);
    settle_here(&mut empty);
    assert_eq!(
        empty.refusal(Command::ExportEdits),
        Some(PHOTO_EDITS_PICTURES)
    );

    // An archive's rows are no file the viewer can be pointed at.
    let mut app = photos("photo-gate-archive", &["a.jpg"]);
    at(&mut app, "a.jpg", false);
    let tree = df_core::archive::build(
        app.files.join("x.zip"),
        df_core::archive::ArchiveFormat::Zip,
        Vec::new(),
        false,
    );
    app.tabs.active_mut().archive = Some(crate::archive::Browse {
        path: app.files.join("x.zip"),
        tree: Arc::new(tree),
    });
    for command in COMMANDS {
        assert_eq!(app.refusal(command), Some(PHOTO_EDITS_LOCAL), "{command:?}");
    }
    app.toasts.clear();
    app.run(Command::PasteLook, 10, now);
    assert_eq!(toast_text(&app), Some(PHOTO_EDITS_LOCAL));
    app.tabs.active_mut().archive = None;
    assert!(app.remote_ops.is_empty(), "no job was spawned");
}

/// The palette offers the three, unbound, over a picture — and not over a
/// text file, where their gate would turn them away.
#[test]
fn the_palette_offers_photo_edits_over_pictures() {
    let mut app = photos("photo-palette", &["a.jpg", "c.txt"]);
    at(&mut app, "a.jpg", false);
    let rows = app.palette_rows();
    for (label, command) in PHOTO_EDIT_ROWS {
        let row = rows
            .iter()
            .find(|row| row.choice == Choice::Run(command))
            .unwrap_or_else(|| panic!("{label} is in the palette"));
        assert_eq!(row.label, label);
        assert_eq!(row.detail, "", "unbound");
    }
    at(&mut app, "c.txt", false);
    let rows = app.palette_rows();
    assert!(rows
        .iter()
        .all(|row| COMMANDS.iter().all(|c| row.choice != Choice::Run(*c))));
}

/// A picture's row menu has "Photo edits" under "Compress…", flying out the
/// three commands, live and keyless; a text file's has no such row.
#[test]
fn a_picture_rows_menu_has_photo_edits() {
    let mut app = photos("photo-menu", &["a.jpg", "c.txt"]);
    at(&mut app, "a.jpg", false);
    let items = row_menu(&mut app);
    let compress = items
        .iter()
        .position(|item| item.action == menu::Action::Run(Command::ArchiveCreate))
        .expect("Compress…");
    let photo = &items[compress + 1];
    assert_eq!(photo.label, "Photo edits");
    assert_eq!((photo.keys.as_str(), photo.enabled), ("", true));
    let list = photo.submenu.as_ref().expect("a list");
    let rows: Vec<(&str, menu::Action, &str, bool)> = list
        .iter()
        .map(|item| {
            (
                item.label.as_str(),
                item.action,
                item.keys.as_str(),
                item.enabled,
            )
        })
        .collect();
    assert_eq!(
        rows,
        PHOTO_EDIT_ROWS
            .iter()
            .map(|(label, command)| (*label, menu::Action::Run(*command), "", true))
            .collect::<Vec<_>>()
    );

    at(&mut app, "c.txt", false);
    assert!(row_menu(&mut app)
        .iter()
        .all(|item| item.label != "Photo edits"));
}

/// Let the photo-edit job finish and its slot be read, as the frame loop
/// would.
fn land_job(app: &mut App) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !app.remote_ops.is_empty() && Instant::now() < deadline {
        let events: Vec<TaskEvent> = app.task_events.try_iter().collect();
        for event in events {
            app.task_event(event, Instant::now());
        }
        app.poll_remote_ops(Instant::now());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.remote_ops.is_empty(), "the job never landed");
}

/// No viewer on the `PATH`: one error, and no task. A stand-in one that
/// answers by the protocol: one task for the selection, its argv the mode,
/// `--` and the paths, and the toast its lines add up to — an error when a
/// file failed.
#[test]
#[cfg(unix)]
fn a_run_goes_through_one_viewer_and_says_what_it_did() {
    use std::os::unix::fs::PermissionsExt;
    let mut app = photos("photo-run", &["a.jpg", "b.CR2", "c.png"]);
    let now = Instant::now();
    at(&mut app, "a.jpg", true);
    at(&mut app, "b.CR2", true);
    at(&mut app, "c.png", true);

    let bin = app.files.parent().expect("the sandbox").join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    app.toasts.clear();
    app.photo_edit_from(photoedit::Verb::Export, bin.as_os_str(), now);
    assert_eq!(toast_text(&app), Some(photoedit::NOT_INSTALLED));
    assert!(
        app.remote_ops.is_empty(),
        "no task for a viewer that is not there"
    );

    // The stand-in writes its argv down, then answers: a `.png` has
    // nothing to export, a `.CR2` named `fail` fails, the rest are written.
    let argv = bin.join("argv");
    let script = format!(
        "#!/bin/sh\n\
         printf '%s\\n' \"$@\" > '{}'\n\
         shift 2\n\
         for f in \"$@\"; do\n\
           case \"$f\" in\n\
             *.png) printf 'skip\\t%s\\tnothing to export\\n' \"$f\" ;;\n\
             *fail*) printf 'fail\\t%s\\tdecode failed\\n' \"$f\" ;;\n\
             *) printf 'ok\\t%s\\t%s-v1.jpg\\n' \"$f\" \"$f\" ;;\n\
           esac\n\
         done\n",
        argv.display()
    );
    let program = bin.join(photoedit::PROGRAM);
    std::fs::write(&program, script).expect("write");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    app.toasts.clear();
    app.photo_edit_from(photoedit::Verb::Export, bin.as_os_str(), now);
    assert_eq!(app.remote_ops.len(), 1, "one task for the whole selection");
    let names: Vec<String> = app.task_rows().iter().map(|row| row.name.clone()).collect();
    assert!(names.iter().any(|n| n == "Export 3 photos"), "{names:?}");
    land_job(&mut app);
    assert_eq!(toast_text(&app), Some("Exported 2 photos, 1 skipped"));
    let photos_dir = app.files.join("photos");
    let mut expected = vec!["--export".to_string(), "--".to_string()];
    expected.extend(
        ["a.jpg", "b.CR2", "c.png"]
            .iter()
            .map(|name| photos_dir.join(name).to_string_lossy().into_owned()),
    );
    let said = std::fs::read_to_string(&argv).expect("argv written");
    assert_eq!(said.lines().collect::<Vec<_>>(), expected);

    // A file that fails makes the toast an error that names it.
    std::fs::write(photos_dir.join("fail.CR2"), b"x").expect("write");
    app.rescan(&photos_dir, now);
    settle_here(&mut app);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.tab().cwd.dir.position_of("fail.CR2").is_none() && Instant::now() < deadline {
        for update in app.scanner.drain() {
            app.tabs.active_mut().apply(&update, Instant::now());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    app.tabs.active_mut().cwd.dir.clear_selection();
    at(&mut app, "fail.CR2", false);
    app.toasts.clear();
    app.photo_edit_from(photoedit::Verb::PasteLook, bin.as_os_str(), now);
    land_job(&mut app);
    assert_eq!(
        toast_text(&app),
        Some("Pasted the look onto no photos, 1 failed — fail.CR2: decode failed")
    );
}
