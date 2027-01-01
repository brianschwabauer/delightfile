//! What somebody who has never pressed a key here does: clicks, right-clicks,
//! drags, the places in the left pane, the toolbar, and the handful of keys
//! every other program has. On the window as it ships, places and all.

use super::*;
use df_core::config::{Bookmark, Sidebar as Shows};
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
    app.pending_keys.push(Typed::Key(Press {
        repeat: false,
        chord: Some(chord),
        text: None,
    }));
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
        app.pending_keys.push(Typed::Key(Press {
            repeat: false,
            chord: Some(Chord::plain(Key::Char(c))),
            text: Some(c.to_string()),
        }));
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

/// The place the arrows are on.
fn walked(app: &App) -> Option<String> {
    let items = app.sidebar_items();
    app.walk_row(&items).map(|at| items[at].label.clone())
}

fn key(name: &str) -> Chord {
    df_core::keymap::parse_chord(name).unwrap_or_else(|e| panic!("{name}: {e:?}"))
}

/// `F6` and `g ↓` take the arrows into the sidebar; there they move the
/// highlight and never the list, and `Enter` or `→` brings them back.
#[test]
fn the_arrows_walk_the_places() {
    let (mut app, ctx) = shipped("walk", &["a.txt", "b.txt"], &["shots"]);
    let (files, row) = (app.cwd(), app.tab().cwd.dir.cursor());
    let press = |app: &mut Fixture, name| press_chord(app, &ctx, key(name));

    // Not a place, this folder: the top. The column is a ring, as the list is.
    press(&mut app, "f6");
    assert_eq!(walked(&app).as_deref(), Some("Home"));
    press(&mut app, "up");
    assert_eq!(walked(&app).as_deref(), Some("Trash"));
    press(&mut app, "down");
    assert_eq!(walked(&app).as_deref(), Some("Home"));
    press(&mut app, "down");
    assert_eq!(walked(&app).as_deref(), Some("Pictures"));
    assert_eq!(app.tab().cwd.dir.cursor(), row, "the list moved too");
    assert_eq!(app.cwd(), files, "a place was opened by passing it");
    for back in ["right", "esc", "f6", "tab"] {
        press(&mut app, "f6");
        if !app.walking() {
            press(&mut app, "f6");
        }
        press(&mut app, back);
        assert!(!app.walking(), "{back} is the way back");
        assert_eq!(app.cwd(), files, "{back} did more than go back");
        assert!(app.spot.is_none(), "{back} went on to the list");
    }
    press(&mut app, "down");
    assert_ne!(app.tab().cwd.dir.cursor(), row, "the list has them again");

    press(&mut app, "f6");
    press(&mut app, "down");
    press(&mut app, "enter");
    assert_eq!(app.cwd(), app.files.join("shots"));
    assert!(!app.walking());

    // …and from a place, `g` and an arrow start beside it.
    press(&mut app, "g");
    press(&mut app, "down");
    assert_eq!(walked(&app).as_deref(), Some("Trash"));
    press(&mut app, "esc");
    press(&mut app, "g");
    press(&mut app, "up");
    assert_eq!(walked(&app).as_deref(), Some("Home"));
}

/// No key of the files' reaches them from the sidebar: the row their cursor
/// was left on is not the one that is lit.
#[test]
fn a_files_key_does_nothing_in_the_sidebar() {
    let (mut app, ctx) = shipped("walk-safe", &["a.txt", "b.txt"], &["shots"]);
    cursor_to(&mut app, "a.txt");
    press_chord(&mut app, &ctx, key("f6"));
    for name in ["delete", "d", "x", "y", "ctrl+x", "f2", "r", "space", "a"] {
        // `[goto]` has some of the letters, and those are the sidebar's.
        if app
            .sidebar_keys(&app.sidebar_items(), Instant::now())
            .0
            .iter()
            .flatten()
            .any(|cap| cap == name)
        {
            continue;
        }
        press_chord(&mut app, &ctx, key(name));
        assert!(app.walking(), "{name} left the sidebar");
        assert!(app.prompt.is_none() && app.dialog.is_none(), "{name}");
    }
    assert!(app.clipboard.is_empty());
    assert_eq!(app.dir().selected_count(), 0);
    assert!(app.files.join("a.txt").exists());

    // What works anywhere still does, and takes the keyboard with it.
    press_chord(&mut app, &ctx, key("f1"));
    assert!(app.help.is_some() && !app.walking());
}

/// A place with a key under `g` wears it while `g` is waiting, and goes there
/// on that key alone while the arrows are in the column.
#[test]
fn the_places_wear_their_keys() {
    let (mut app, ctx) = shipped("caps", &["a.txt"], &["shots"]);
    // One key of its own, on the fixture's Pictures. (The trash's key is the
    // other, and what it opens on Windows is Explorer.)
    let shots = app.files.join("shots");
    let goto = [Bookmark::row("w", &shots.to_string_lossy(), "Go to shots")];
    let mut base = Registry::defaults();
    let warnings = base.apply_bookmarks(&goto, Path::new("delightfile.toml"));
    assert!(warnings.is_empty(), "{warnings:?}");
    let (keymap, table) = places::Places::start(base, &goto, &[], false);
    app.keymap = keymap;
    app.places = table;
    let cap = |app: &App, label: &str, now| {
        let items = app.sidebar_items();
        let at = items.iter().position(|i| i.label == label).expect(label);
        app.sidebar_keys(&items, now).0.get(at).cloned().flatten()
    };
    let now = Instant::now();
    assert_eq!(cap(&app, "Trash", now), None, "nothing asked yet");
    press_chord(&mut app, &ctx, key("g"));
    // Typed at speed there is nothing to read, as with the which-key card.
    assert_eq!(cap(&app, "Trash", Instant::now()), None);
    let due = Instant::now() + df_core::keymap::WHICH_KEY_DELAY * 2;
    let asked = app.keys.which_key_due();
    app.which.update(asked, due);
    assert_eq!(cap(&app, "Trash", due).as_deref(), Some("t"));
    assert_eq!(cap(&app, "Pictures", due).as_deref(), Some("w"));
    assert_eq!(cap(&app, "Home", due), None, "it has no key");
    press_chord(&mut app, &ctx, key("esc"));

    press_chord(&mut app, &ctx, key("f6"));
    assert_eq!(cap(&app, "Trash", now).as_deref(), Some("t"));
    press_chord(&mut app, &ctx, key("w"));
    assert_eq!(app.cwd(), shots);
    assert!(!app.walking());
}

/// `F6` opens a folded sidebar, and shows the places to somebody who keeps the
/// parent folder there — until the keyboard is back in the list.
#[test]
fn walking_shows_the_places_wherever_they_were() {
    let (mut app, ctx) = shipped("walk-hidden", &["a.txt"], &["shots"]);
    app.mgr.sidebar = Shows::Parent;
    app.toggle_pane(Side::Parent, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    assert!(app.dividers.collapsed(Side::Parent) && !app.shows_places());
    press_chord(&mut app, &ctx, key("f6"));
    assert!(app.walking() && app.shows_places());
    assert!(!app.dividers.collapsed(Side::Parent));
    press_chord(&mut app, &ctx, key("esc"));
    assert!(!app.shows_places(), "the parent folder is back");
    assert_eq!(app.mgr.sidebar, Shows::Parent, "nobody chose the places");
}

/// A click anywhere is the hand taking over: the arrows are the list's again.
#[test]
fn a_click_ends_the_walk() {
    let (mut app, ctx) = shipped("walk-click", &["a.txt", "b.txt"], &["shots"]);
    press_chord(&mut app, &ctx, key("f6"));
    let at = row_rect(&app, 1).center();
    click_at(&mut app, &ctx, at);
    assert!(!app.walking());
    assert_eq!(app.tab().cwd.dir.cursor(), 1);
}

/// While typing is names there is no `g`, and `F6` still goes in. A letter
/// typed there does not move the list behind it.
#[test]
fn the_sidebar_is_reached_while_typing_is_names() {
    let (mut app, ctx) = shipped("walk-typing", &["apple.txt", "bread.txt"], &["shots"]);
    app.toggle_type_to_jump(Instant::now());
    press_chord(&mut app, &ctx, key("f6"));
    assert!(app.walking());
    let row = app.tab().cwd.dir.cursor();
    press_chord(&mut app, &ctx, key("b"));
    assert_eq!(app.tab().cwd.dir.cursor(), row);
    press_chord(&mut app, &ctx, key("down"));
    press_chord(&mut app, &ctx, key("enter"));
    assert_eq!(app.cwd(), app.files.join("shots"));
}

/// The list's other keys work on the places: a page is what the column shows
/// and stops at the ends, `Home` and `End` go to them, and the row they land
/// on is scrolled to.
#[test]
fn the_walk_pages_and_goes_to_either_end() {
    let (mut app, ctx) = shipped("walk-page", &["a.txt"], &["shots"]);
    // More places than the window has room for.
    let folder = |i| (UserFolder::Pictures, app.files.join(format!("p{i}")));
    let folders = (0..60).map(folder).collect();
    app.sidebar.set_folders(folders);
    let last = app.sidebar_items().len() - 1;
    let pane = layout_of(&app).parent;
    let at = |app: &mut Fixture, name| {
        press_chord(app, &ctx, key(name));
        // The row is brought into view by the frame that moved to it.
        let items = app.sidebar_items();
        let row = app.walk_row(&items).expect("walking");
        let geometry = crate::sidebar::geometry(pane, &items, app.sidebar.scroll);
        let rect = geometry.rows[row].rect.shrink(0.1);
        assert!(
            geometry.content.contains_rect(rect),
            "{name}: {row} is out of sight"
        );
        row
    };
    assert_eq!(at(&mut app, "f6"), 0);
    let page = app.sidebar.page;
    assert!(page > 2 && page < last, "{page} of {last}");
    assert_eq!(at(&mut app, "pagedown"), page);
    assert_eq!(at(&mut app, "pageup"), 0);
    assert_eq!(at(&mut app, "pageup"), 0, "a page does not wrap");
    assert_eq!(at(&mut app, "ctrl+d"), page / 2);
    assert_eq!(at(&mut app, "ctrl+u"), 0);
    assert_eq!(at(&mut app, "end"), last);
    assert_eq!(at(&mut app, "pagedown"), last, "a page does not wrap");
    assert_eq!(at(&mut app, "down"), 0);
    assert_eq!(at(&mut app, "up"), last);
    assert_eq!(at(&mut app, "home"), 0);
}

/// `g ↓` from the last place is the first, as `↓` is from there.
#[test]
fn the_way_into_the_sidebar_wraps_too() {
    let (mut app, ctx) = shipped("walk-wrap", &["a.txt"], &["shots"]);
    let share = crate::mounts::Share {
        label: "files".into(),
        path: app.cwd(),
        url: "smb://nas/files".into(),
        scheme: "smb".into(),
    };
    app.sidebar.listed(&[], &[], &[share]);
    let items = app.sidebar_items();
    assert_eq!(app.sidebar_here(&items), Some(items.len() - 1));
    press_chord(&mut app, &ctx, key("g"));
    press_chord(&mut app, &ctx, key("down"));
    assert_eq!(walked(&app).as_deref(), Some("Home"));
}

/// A window too short for the column scrolls it along with the arrows.
#[test]
fn the_walk_stays_in_sight() {
    let (mut app, _ctx) = shipped("walk-scroll", &["a.txt"], &["shots"]);
    let items = app.sidebar_items();
    let pane = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(180.0, 60.0));
    app.walk_sidebar(-1, Instant::now());
    let geometry = crate::sidebar::geometry(pane, &items, 0.0);
    assert!(app.reveal_walk(&items, &geometry));
    let geometry = crate::sidebar::geometry(pane, &items, app.sidebar.scroll);
    let last = geometry.rows.last().expect("rows").rect;
    assert!(geometry.content.contains_rect(last.shrink(0.1)));
    assert!(
        !app.reveal_walk(&items, &geometry),
        "the wheel is free again"
    );
}
