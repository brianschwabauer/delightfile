//! Printing through the app: the gates the `print` command and opener share,
//! the folders a selection leaves out, the palette's and the app menu's rows,
//! and how a run goes on or stops.
//!
//! **Nothing here prints.** Every test stops at a gate, or stands a run in
//! place first ([`stand_in_run`]) so the files go into its queue rather than
//! into a job — and a job's `lp` is a dry run in a test build anyway
//! ([`crate::cups::send`]). The card the tests answer is
//! [`crate::printcard::PrintCard::answered`], never this machine's printers.

use std::collections::VecDeque;

use super::*;

/// A run that is already going, with no job behind it: whatever is printed
/// next queues behind it instead of starting.
fn stand_in_run(app: &mut App) -> TaskId {
    let id = TaskId::MAX;
    app.printing = Some(PrintRun {
        id,
        rest: VecDeque::new(),
    });
    id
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

/// The app menu's Edit ▸ Print… as it would open now.
fn print_row(app: &App) -> menu::Item {
    app.app_menu_items()
        .iter()
        .find(|item| item.label == "Edit")
        .and_then(|edit| edit.submenu.as_ref())
        .and_then(|rows| rows.iter().find(|row| row.label == "Print…").cloned())
        .expect("the app menu's Edit list has Print…")
}

/// Inside an archive the command, the opener and the menu row all say the
/// rows are to be extracted first — or, where the platform has no print
/// dialog, that printing is not available, everywhere.
#[test]
fn print_is_refused_inside_an_archive_and_where_there_is_no_dialog() {
    let mut app = Fixture::new("print-archive", &["a.txt"]);
    let now = Instant::now();
    let expected = if crate::platform::print::SUPPORTED {
        assert_eq!(app.refusal(Command::Print), None, "a local folder");
        assert!(print_row(&app).enabled, "live on a local file");
        PRINT_IN_ARCHIVE
    } else {
        assert_eq!(app.refusal(Command::Print), Some(PRINT_UNSUPPORTED));
        assert!(!print_row(&app).enabled, "grey with no dialog to put up");
        PRINT_UNSUPPORTED
    };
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
    assert_eq!(app.refusal(Command::Print), Some(expected));
    assert!(!print_row(&app).enabled, "Print… is live in an archive");
    app.toasts.clear();
    app.run(Command::Print, 10, now);
    assert_eq!(toast_text(&app), Some(expected));
    // …and the opener, the way `o` or the picker would reach it.
    let choice = open::Choice {
        name: "print".to_string(),
        command: format!("builtin:{}", open::PRINT_BUILTIN),
        description: "Print…".to_string(),
        block: false,
    };
    let inside = app.files.join("x.zip/inside.txt");
    app.toasts.clear();
    app.launch(&choice, vec![inside], now);
    assert_eq!(toast_text(&app), Some(expected));
    app.tabs.active_mut().archive = None;
    assert!(app.printing.is_none(), "nothing was started");
    assert!(app.remote_ops.is_empty(), "no job was spawned");
}

/// A folder has nothing to print: alone, or with only other folders, the
/// command says so; with nothing under the cursor at all, it says that.
#[test]
fn folders_alone_are_not_printed() {
    if !crate::platform::print::SUPPORTED {
        return;
    }
    let mut app = Fixture::with_folders("print-folders", &["a.txt"], &["sub", "other"]);
    let now = Instant::now();
    at(&mut app, "sub", false);
    app.toasts.clear();
    app.run(Command::Print, 10, now);
    assert_eq!(toast_text(&app), Some("sub is a folder — only files print"));
    at(&mut app, "sub", true);
    at(&mut app, "other", true);
    app.toasts.clear();
    app.run(Command::Print, 10, now);
    assert_eq!(toast_text(&app), Some("2 folders — only files print"));
    assert!(app.printing.is_none(), "nothing was started");
    assert!(app.remote_ops.is_empty(), "no job was spawned");

    let mut empty = Fixture::new("print-nothing", &[]);
    empty.toasts.clear();
    empty.run(Command::Print, 10, now);
    assert_eq!(toast_text(&empty), Some("Nothing to print"));
    assert!(empty.printing.is_none());
}

/// Folders in a selection with files are left out, with one notice saying
/// how many, and the card goes up over the files; answered, its files join a
/// run that is going, each with the card's choices.
#[test]
fn folders_among_files_are_skipped_and_the_card_asks_about_the_files() {
    if !crate::platform::print::SUPPORTED {
        return;
    }
    let mut app = Fixture::with_folders("print-mixed", &["a.txt", "b.txt"], &["sub"]);
    let now = Instant::now();
    at(&mut app, "sub", true);
    at(&mut app, "a.txt", true);
    at(&mut app, "b.txt", true);
    app.toasts.clear();
    app.run(Command::Print, 10, now);
    assert_eq!(
        toast_text(&app),
        Some("Skipped 1 folder — only files print")
    );
    let files = vec![app.files.join("a.txt"), app.files.join("b.txt")];
    let Some(Dialog::Print(card)) = &app.dialog else {
        panic!("the print card is up");
    };
    assert_eq!(card.files, files);
    assert!(
        app.printing.is_none(),
        "nothing prints before it is answered"
    );

    // Answered, behind a run that is going: the files wait their turn.
    let id = stand_in_run(&mut app);
    app.dialog = Some(Dialog::Print(Box::new(
        crate::printcard::PrintCard::answered(files.clone()),
    )));
    app.submit_overlay(10, now);
    assert!(app.dialog.is_none(), "the card goes");
    let run = app.printing.as_ref().expect("the run is still going");
    assert_eq!(run.id, id, "the file printing now is still the one");
    let waiting: Vec<&PathBuf> = run.rest.iter().map(|(path, _)| path).collect();
    assert_eq!(waiting, files.iter().collect::<Vec<_>>());
    let (_, request) = &run.rest[0];
    assert_eq!(request.printer, "brother");
    assert!(!request.fit_to_page, "actual size");
    assert!(request.grey);
    assert!(app.remote_ops.is_empty(), "no second job beside the first");
    app.printing = None;
}

/// The card goes with `Esc` and with its `×` (which is `close_overlay`, as
/// every card's is), and prints nothing; its arrows are its own, and `Enter`
/// prints, from the keyboard as from the button.
#[test]
fn the_cards_keys_walk_it_close_it_and_print() {
    if !crate::platform::print::SUPPORTED {
        return;
    }
    let mut app = Fixture::new("print-keys", &["a.txt"]);
    let now = Instant::now();
    let files = vec![app.files.join("a.txt")];
    let up = |app: &mut App| {
        app.dialog = Some(Dialog::Print(Box::new(
            crate::printcard::PrintCard::answered(files.clone()),
        )));
        app.sync_context();
        app.toasts.clear();
    };
    let press = |app: &mut App, key: Key| app.route_chord(Chord::plain(key), 10, now);

    up(&mut app);
    press(&mut app, Key::Escape);
    assert!(app.dialog.is_none(), "Esc closes it");
    up(&mut app);
    app.close_overlay(now);
    assert!(app.dialog.is_none(), "and so does its ×");
    assert!(app.printing.is_none());
    assert_eq!(toast_text(&app), None, "nothing to say");

    // `↓` walks the card rather than the listing, `→` turns Scale to fit.
    up(&mut app);
    let cursor = app.tab().cwd.dir.cursor();
    for _ in 0..4 {
        press(&mut app, Key::ArrowDown);
    }
    let Some(Dialog::Print(card)) = &app.dialog else {
        panic!("still up");
    };
    assert_eq!(card.focus, crate::printcard::Stop::Scale);
    assert_eq!(app.tab().cwd.dir.cursor(), cursor, "the listing stayed put");
    press(&mut app, Key::ArrowLeft);
    let id = stand_in_run(&mut app);
    press(&mut app, Key::Enter);
    assert!(app.dialog.is_none());
    let run = app.printing.as_ref().expect("queued behind the stand-in");
    assert_eq!(run.id, id);
    assert!(run.rest[0].1.fit_to_page, "fit, as chosen");
    app.printing = None;
}

/// A file's job ending cancelled — its task was — ends the
/// run with what was waiting, said once ("Printing stopped", or "Print
/// cancelled" for a file alone); one ending for another task is none of the
/// run's business; and the last file's end is the run's.
#[test]
fn a_cancelled_turn_stops_the_run() {
    let mut app = Fixture::new("print-stopped", &["a.txt"]);
    let now = Instant::now();
    let id = stand_in_run(&mut app);
    let waiting = app.files.join("a.txt");
    let request = crate::printcard::PrintCard::answered(vec![waiting.clone()])
        .request()
        .expect("ready");
    if let Some(run) = &mut app.printing {
        run.rest.push_back((waiting, request));
    }
    app.toasts.clear();
    app.print_turn_over(id - 1, true, now);
    assert!(
        app.printing.is_some(),
        "another task's end is not this run's"
    );
    assert_eq!(toast_text(&app), None);
    app.print_turn_over(id, true, now);
    assert!(app.printing.is_none(), "the files after it are not printed");
    assert_eq!(toast_text(&app), Some("Printing stopped"));
    assert!(
        app.remote_ops.is_empty(),
        "and nothing was started for them"
    );

    // A file alone, cancelled: that print, and nothing more.
    let id = stand_in_run(&mut app);
    app.toasts.clear();
    app.print_turn_over(id, true, now);
    assert!(app.printing.is_none());
    assert_eq!(toast_text(&app), Some("Print cancelled"));

    // The last file done: the run is over, quietly.
    let id = stand_in_run(&mut app);
    app.toasts.clear();
    app.print_turn_over(id, false, now);
    assert!(app.printing.is_none());
    assert_eq!(toast_text(&app), None);
}

/// The palette offers printing, which has no key to be found under, where
/// the platform can print — and the app menu's row teaches no key.
#[test]
fn the_palette_offers_print_where_printing_is() {
    let app = Fixture::new("print-palette", &["a.txt"]);
    let rows = app.palette_rows();
    let print = rows
        .iter()
        .find(|row| matches!(row.choice, Choice::Run(Command::Print)));
    if crate::platform::print::SUPPORTED {
        let print = print.expect("Print… is in the palette");
        assert_eq!(print.label, "Print…");
        assert_eq!(print.detail, "", "unbound");
    } else {
        assert!(print.is_none(), "no row for a dialog that is not there");
    }
    assert_eq!(print_row(&app).keys, "", "unbound");
}
