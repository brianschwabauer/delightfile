//! What somebody who has never pressed a key here does: clicks, right-clicks,
//! drags, the places in the left pane, the toolbar, and the handful of keys
//! every other program has. On the window as it ships, places and all.

use super::*;
use df_core::config::Sidebar as Shows;
use df_core::path::UserFolder;

/// The fixture's window with what ships turned on, and the places it would
/// have in a home whose Pictures is `pictures`.
fn shipped(name: &str, names: &[&str], folders: &[&str]) -> (Fixture, egui::Context) {
    let mut app = Fixture::with_folders(name, names, folders);
    app.mgr.sidebar = Shows::Places;
    let user = folders
        .iter()
        .map(|folder| (UserFolder::Pictures, app.files.join(folder)))
        .take(1)
        .collect();
    app.sidebar.set_folders(user);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    (app, ctx)
}

fn press_chord(app: &mut App, ctx: &egui::Context, chord: Chord) {
    app.pending_keys.push(Press {
        repeat: false,
        chord: Some(chord),
        text: None,
    });
    run_frame(app, ctx, Vec::new());
}

fn select(app: &mut App, names: &[&str]) {
    for name in names {
        cursor_to(app, name);
        app.run(Command::ToggleSelect, 10, Instant::now());
    }
}

/// Somewhere in the list pane under its last row.
fn below_the_rows(app: &App) -> egui::Pos2 {
    let last = app.tab().cwd.dir.len() - 1;
    row_rect(app, last).center_bottom() + egui::vec2(0.0, 60.0)
}

/// The middle of the place called `label`.
fn place(app: &App, label: &str) -> egui::Pos2 {
    let items = app.sidebar_items();
    let index = items
        .iter()
        .position(|item| item.label == label)
        .unwrap_or_else(|| panic!("no place {label:?}"));
    let layout = layout_of(app);
    crate::sidebar::geometry(layout.parent, &items, 0.0).rows[index]
        .rect
        .center()
}

/// The middle of a toolbar button, from the frame's own geometry.
fn tool(app: &App, ctx: &egui::Context, tool: chrome::Tool) -> egui::Pos2 {
    let mut found = None;
    let input = egui::RawInput {
        screen_rect: Some(screen()),
        ..Default::default()
    };
    let _ = ctx.run_ui(input, |ui| {
        found = chrome::top_geometry(
            ui.painter(),
            layout_of(app).path,
            &app.path_bar.1,
            app.filter_chip_text(),
            &app.cluster(Instant::now()),
            app.nerd,
            crate::platform::menubar::MENU_BUTTON,
        )
        .tool(tool);
    });
    found.expect("a wide window has them all").center()
}

// ── The selection (1) ───────────────────────────────────────────────────────

/// A click names one file, wherever it lands: on a row outside the selection,
/// on a row in it, or on nothing.
#[test]
fn a_plain_click_puts_the_last_selection_down() {
    let (mut app, ctx) = shipped("click-one", &["a.txt", "b.txt", "c.txt"], &[]);
    for target in [2, 0] {
        select(&mut app, &["a.txt", "b.txt"]);
        assert_eq!(selected(&app), ["a.txt", "b.txt"]);
        let at = row_centre(&app, target);
        click_at(&mut app, &ctx, at);
        assert!(selected(&app).is_empty(), "row {target}");
        assert_eq!(app.tab().cwd.dir.cursor(), target);
    }
    select(&mut app, &["a.txt", "b.txt"]);
    let empty = below_the_rows(&app);
    click_at(&mut app, &ctx, empty);
    assert!(selected(&app).is_empty(), "a click on nothing");
}

/// A right click is about the row under it: "Move to trash" with two other
/// files still selected would take those. On a row of the selection it is
/// about all of them.
#[test]
fn a_right_click_takes_the_row_it_is_on() {
    let (mut app, ctx) = shipped("right-one", &["a.txt", "b.txt", "c.txt"], &[]);
    select(&mut app, &["a.txt", "b.txt"]);
    let inside = row_centre(&app, 0);
    right_click_at(&mut app, &ctx, inside);
    assert_eq!(selected(&app), ["a.txt", "b.txt"]);
    press_key(&mut app, &ctx, Key::Escape);
    let outside = row_centre(&app, 2);
    right_click_at(&mut app, &ctx, outside);
    assert!(selected(&app).is_empty());
    assert_eq!(app.tab().cwd.dir.cursor(), 2);
}

/// A band drawn with nothing held is a new selection.
#[test]
fn a_new_band_starts_over() {
    let (mut app, ctx) = shipped("band-new", &["a.txt", "b.txt", "c.txt"], &[]);
    select(&mut app, &["a.txt"]);
    let from = below_the_rows(&app);
    let to = row_centre(&app, 2);
    drag_to(&mut app, &ctx, from, to);
    release_at(&mut app, &ctx, to);
    assert_eq!(selected(&app), ["c.txt"]);
}

// ── The keys everybody knows (2, 3, 5) ──────────────────────────────────────

/// `Ctrl+c` copies and leaves the tab open, and `Ctrl+w` is what closes one.
#[test]
fn ctrl_c_copies_and_closes_nothing() {
    let (mut app, ctx) = shipped("ctrl-c", &["a.txt", "b.txt"], &[]);
    press_chord(&mut app, &ctx, Chord::ctrl(Key::Char('c')));
    assert_eq!(toast(&app).as_deref(), Some("Copied 1 item"));
    assert!(app.quit.is_none());
    assert_eq!(app.clipboard.mode, PasteMode::Copy);
    press_chord(&mut app, &ctx, Chord::ctrl(Key::Char('x')));
    assert_eq!(app.clipboard.mode, PasteMode::Cut);
    app.run(Command::TabCreate, 10, Instant::now());
    assert_eq!(app.tabs.len(), 2);
    press_chord(&mut app, &ctx, Chord::ctrl(Key::Char('w')));
    assert_eq!(app.tabs.len(), 1);
}

/// `Backspace` goes up a folder in the grid too, where `←` is the tile beside.
#[test]
fn backspace_goes_up_from_the_grid() {
    let (mut app, ctx) = shipped("grid-up", &["a.txt"], &["inner"]);
    let (files, inner) = (app.files.clone(), app.files.join("inner"));
    app.navigate(inner.clone(), Instant::now());
    app.run(Command::GoUp, 10, Instant::now());
    assert_eq!(app.cwd(), files);
    app.navigate(inner, Instant::now());
    press_key(&mut app, &ctx, Key::Backspace);
    assert_eq!(app.cwd(), files);
}

/// With typing set to jump, a letter is a name and never a command; the `Ctrl`
/// keys go on working, and the letters come back with the setting off.
#[test]
fn typing_jumps_only_when_it_is_asked_to() {
    let (mut app, ctx) = shipped("type-jump", &["apple.txt", "date.txt", "dill.txt"], &[]);
    let typed = |app: &mut App, c: char| {
        app.pending_keys.push(Press {
            repeat: false,
            chord: Some(Chord::plain(Key::Char(c))),
            text: Some(c.to_string()),
        });
        run_frame(app, &ctx, Vec::new());
    };
    app.run(Command::ToggleTypeToJump, 10, Instant::now());
    // `d` would have been the trash.
    typed(&mut app, 'd');
    assert_eq!(app.tab().cwd.dir.cursor(), 1);
    typed(&mut app, 'i');
    assert_eq!(app.tab().cwd.dir.cursor(), 2, "di is dill");
    assert_eq!(app.tab().cwd.dir.len(), 3);
    press_chord(&mut app, &ctx, Chord::ctrl(Key::Char('c')));
    assert_eq!(toast(&app).as_deref(), Some("Copied 1 item"));
    app.run(Command::ToggleTypeToJump, 10, Instant::now());
    typed(&mut app, 'a');
    assert!(app.prompt.is_some(), "`a` makes a file again");
}

// ── One clipboard (4) ───────────────────────────────────────────────────────

/// The last copy wins: files copied in another program replace what this
/// window had offered the desktop, while its own offer coming back, and a
/// sentence copied somewhere, leave it alone.
#[test]
fn files_copied_elsewhere_are_what_paste_means() {
    let (mut app, _ctx) = shipped("one-clipboard", &["a.txt"], &[]);
    let files = || vec!["text/uri-list".to_string()];
    app.clipboard_offered(Vec::new());
    assert!(!app.can_paste());
    app.clipboard_offered(files());
    assert!(app.can_paste(), "somebody else's files");

    app.run(Command::Yank, 10, Instant::now());
    app.clipboard_mirrored = true;
    let mut ours = files();
    ours.push(dnd::self_mime().to_string());
    app.clipboard_offered(ours.clone());
    assert_eq!(app.clipboard.len(), 1, "our own offer");
    app.clipboard_offered(vec!["text/plain;charset=utf-8".to_string()]);
    assert_eq!(app.clipboard.len(), 1, "a sentence");
    app.clipboard_offered(files());
    assert!(app.clipboard.is_empty(), "newer files");
    assert!(app.can_paste());
    app.clipboard_offered(ours);
    assert!(!app.can_paste(), "an offer of ours with nothing behind it");
}

// ── Dragging (6, 17) ────────────────────────────────────────────────────────

/// Files held over another tab's chip bring that tab to the front, with the
/// files still in the hand.
#[test]
fn a_drag_held_over_a_tab_goes_to_it() {
    let ctx = egui::Context::default();
    let mut app = three_tabs("drag-tab", &ctx);
    app.run(Command::TabSwitch(0), 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    let from = row_centre(&app, app.tab().cwd.dir.position_of("a.txt").expect("a.txt"));
    let chip = chip_rects(&app)[2].center();
    drag_to(&mut app, &ctx, from, chip);
    assert!(app.drag.is_some(), "nothing was picked up");
    assert_eq!(app.tabs.active_index(), 0);
    std::thread::sleep(dnd::SPRING_OPEN + Duration::from_millis(50));
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(app.tabs.active_index(), 2);
    assert!(app.drag.is_some(), "the files are still in the hand");
}

/// A drop on a place puts the files there, and the card is seen going in. Both
/// halves of that end by themselves.
#[test]
fn a_drop_on_a_place_lands_in_it() {
    let (mut app, ctx) = shipped("drop-place", &["a.txt"], &["shots"]);
    let from = row_centre(&app, app.tab().cwd.dir.position_of("a.txt").expect("a.txt"));
    let to = place(&app, "Pictures");
    drag_to(&mut app, &ctx, from, to);
    release_at(&mut app, &ctx, to);
    assert!(app.landing.is_some(), "the card vanished");
    let bounced = app.bounce.as_ref().map(|(dest, _)| dest.clone());
    assert_eq!(bounced, Some(app.files.join("shots")));
    assert!(app.spring_back.is_none());
    std::thread::sleep(dnd::LANDING + dnd::BOUNCE + Duration::from_millis(30));
    run_frame(&mut app, &ctx, Vec::new());
    assert!(app.landing.is_none() && app.bounce.is_none());
    let there = app.files.join("shots").join("a.txt");
    for _ in 0..200 {
        if there.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(there.exists(), "the file is not where it was dropped");
}

// ── The places and the toolbar (10, 11, 19) ─────────────────────────────────

/// A click on a place goes to it and lights it, and the pane that is behind it
/// takes no click of its own.
#[test]
fn a_click_on_a_place_goes_there() {
    let (mut app, ctx) = shipped("places", &["a.txt"], &["shots"]);
    let labels: Vec<String> = app.sidebar_items().into_iter().map(|i| i.label).collect();
    assert!(labels.contains(&"Home".to_string()) && labels.contains(&"Trash".to_string()));
    let at = place(&app, "Pictures");
    click_at(&mut app, &ctx, at);
    assert_eq!(app.cwd(), app.files.join("shots"));
    let items = app.sidebar_items();
    let here = app.sidebar_here(&items).map(|i| items[i].label.clone());
    assert_eq!(here.as_deref(), Some("Pictures"));

    // …and the folder above is a command away, for whoever wants it.
    app.run(Command::ToggleSidebar, 10, Instant::now());
    assert!(!app.shows_places());
    run_frame(&mut app, &ctx, Vec::new());
}

/// Up, back and forward by hand; an arrow with nowhere to go takes no click.
#[test]
fn the_toolbar_goes_up_and_back() {
    let (mut app, ctx) = shipped("toolbar", &["a.txt"], &["inner"]);
    let (files, inner) = (app.files.clone(), app.files.join("inner"));
    let press = |app: &mut Fixture, which| {
        let at = tool(app, &ctx, which);
        click_at(app, &ctx, at);
    };
    press(&mut app, chrome::Tool::Back);
    assert_eq!(app.cwd(), files, "a grey arrow went somewhere");
    app.navigate(inner.clone(), Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    press(&mut app, chrome::Tool::Up);
    assert_eq!(app.cwd(), files);
    press(&mut app, chrome::Tool::Back);
    assert_eq!(app.cwd(), inner);
    press(&mut app, chrome::Tool::Forward);
    assert_eq!(app.cwd(), files);
    press(&mut app, chrome::Tool::NewFolder);
    let kind = app.prompt.as_ref().map(|prompt| prompt.kind);
    assert_eq!(kind, Some(PromptKind::NewFolder));
}

/// An empty folder has a button to stop it being one, and it is only there
/// while the folder is empty.
#[test]
fn an_empty_folder_offers_a_new_one() {
    let (mut app, ctx) = shipped("empty-offer", &["a.txt"], &["inner"]);
    let content = ui::content_rect(layout_of(&app).list);
    assert_eq!(app.empty_button(content), None);
    let inner = app.files.join("inner");
    app.navigate(inner, Instant::now());
    let window = &mut app.app;
    settle(window.tabs.active_mut(), &window.scanner);
    run_frame(&mut app, &ctx, Vec::new());
    let button = app.empty_button(content).expect("the offer");
    assert!(content.contains_rect(button) && button.height() >= 24.0);
    click_at(&mut app, &ctx, button.center());
    let kind = app.prompt.as_ref().map(|prompt| prompt.kind);
    assert_eq!(kind, Some(PromptKind::NewFolder));
}
