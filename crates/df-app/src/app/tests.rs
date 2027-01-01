use super::*;

use df_core::input::InputOp;
use df_core::keymap::{Key, Mods};

use crate::finder::Choice;

/// `A`, driven through the prompt, the card and the job.
mod compress;

/// A search's hits as the tab's listing (PLAN §7.2).
mod hits;

/// `rclone://` from every door, and the mount card's cloud rows.
mod cloud;

/// The `[pick]` cards' page keys and the mount card's wrapping arrows.
mod paging;

/// Whose wheel it is: the cards', the scrim's, or the panes'.
mod wheel;

/// Every bar's thumb and track in the hand.
mod bars;

/// "Open terminal here", from the key and every menu, and where it is
/// refused.
mod terminal;

/// The trash's weight and its clock.
mod trash;

/// Printing: the gates, the folders left out, the rows, and the run.
mod printing;

/// Photo edits: the gate, the palette's and the row menu's rows, and a
/// run over a stand-in delightviewer.
mod photoedits;

/// `T`: the prompt, the difference a selection gets, `Tab`, `u`, the
/// dots and the `m t` column.
mod tagging;

/// `U`, and the undo history card.
mod undo;

/// `C`: the permissions card, its job, `u`, and the doors to it.
mod permissions;

/// Phones and cameras on the Places card, gvfs's events, and the trees
/// the size column and the thumbnails leave alone.
mod phones;

/// Light and dark: the commands, the desktop, and the radios.
mod appearance;

/// What somebody who has never pressed a key here does: clicks, drags, the
/// places, the toolbar, and the keys every other program has.
mod mouse;

/// Input methods: commits, compositions and where they are drawn, in
/// every text field.
mod ime;

/// `Go to:`, and the folders listed under it.
mod paths;

/// Offscreen screenshots of the real frame: a dev tool, `--ignored`.
mod snapshot;

/// **The bug this fixes**: `Ctrl+u` is in two tables — the help sheet pages
/// half a screen with it, the line editor kills back to the start of the
/// line with it — and the sheet was matched first, so `Ctrl+u` in a
/// half-typed help query scrolled a list instead of clearing what was
/// typed. `Ctrl+d`, `Home` and `End` were the same three ways of being
/// wrong.
#[test]
fn ctrl_u_in_the_help_filter_clears_the_query_rather_than_paging_the_sheet() {
    let keymap = Registry::defaults();
    let ctrl_u = Chord::new(Mods::CTRL, Key::Char('u'));
    // Both tables really do claim it — that is the whole conflict.
    assert_eq!(
        keymap.lookup(Context::Help, ctrl_u),
        Some(Command::HelpHalfPageUp)
    );
    let action = prompt_action(&keymap, ctrl_u).expect("the editor claims Ctrl+u");
    assert_eq!(action, InputAction::Edit(InputOp::KillBol));

    // …and with the field open, that is what the key does to it.
    let mut prompt = Prompt::with(PromptKind::HelpFilter, 0, InputBuffer::new("copy", 4));
    prompt.act(action);
    assert_eq!(
        prompt.query(),
        "",
        "the query goes, not the scroll position"
    );

    // The other three the sheet was stealing.
    for chord in [
        Chord::new(Mods::CTRL, Key::Char('d')),
        Chord::plain(Key::Home),
        Chord::plain(Key::End),
    ] {
        assert!(
            matches!(prompt_action(&keymap, chord), Some(InputAction::Edit(_))),
            "{} belongs to the field while it is open",
            chord.label()
        );
    }

    // …and the keys the sheet keeps: no editing verb, so the paging rows
    // still reach it.
    for (chord, command) in [
        (Chord::plain(Key::PageUp), Command::HelpPageUp),
        (Chord::plain(Key::PageDown), Command::HelpPageDown),
        (Chord::plain(Key::ArrowUp), Command::OverlayPrev),
        (Chord::plain(Key::ArrowDown), Command::OverlayNext),
    ] {
        assert_eq!(prompt_action(&keymap, chord), None, "{}", chord.label());
        assert_eq!(keymap.lookup(Context::Help, chord), Some(command));
    }
}

/// The same two tables, in the search panel: `[pick]` pages with `Home`,
/// `End`, `Ctrl+b`, `Ctrl+f`, `Ctrl+u` and `Ctrl+d`, and the panel's field
/// is always being typed into, so each of those walks the caret or edits
/// the query and leaves the hit under the cursor alone. The keys the
/// editor has no verb for still page the hits.
#[test]
fn the_search_fields_editing_keys_edit_the_query_rather_than_paging_the_hits() {
    let keymap = Registry::defaults();
    // Both tables really do claim them — that is the whole conflict.
    for (chord, command) in [
        (Chord::plain(Key::Home), Command::OverlayTop),
        (Chord::plain(Key::End), Command::OverlayBottom),
        (Chord::ctrl(Key::Char('b')), Command::OverlayPageUp),
        (Chord::ctrl(Key::Char('f')), Command::OverlayPageDown),
        (Chord::ctrl(Key::Char('u')), Command::OverlayHalfPageUp),
        (Chord::ctrl(Key::Char('d')), Command::OverlayHalfPageDown),
    ] {
        assert_eq!(keymap.lookup(Context::Pick, chord), Some(command));
        assert!(
            matches!(InputBuffer::binding(chord), Some(InputAction::Edit(_))),
            "{} is an editing key",
            chord.label()
        );
    }

    let mut app = Fixture::new("search-field-keys", &["a.txt"]);
    let now = Instant::now();
    app.run(Command::SearchName, 10, now);
    for c in "needle".chars() {
        app.overlay_key(Chord::from_char(c).expect("a letter"), 10, now);
    }
    {
        let search = app.search.as_mut().expect("the panel is open");
        for i in 0..50 {
            search.hits.push(search::Hit {
                path: PathBuf::from(format!("/tmp/needle{i}.txt")),
                relative: format!("needle{i}.txt"),
                entry: None,
                line: None,
                text: String::new(),
                span: None,
            });
        }
        search.cursor = 20;
    }
    let field = |app: &App| {
        let search = app.search.as_ref().expect("the panel stays up");
        (search.query().to_string(), search.buffer.cursor_byte())
    };
    let hit = |app: &App| app.search.as_ref().expect("the panel stays up").cursor;

    for (chord, query, caret) in [
        (Chord::plain(Key::Home), "needle", 0),
        (Chord::ctrl(Key::Char('f')), "needle", 1),
        (Chord::ctrl(Key::Char('b')), "needle", 0),
        (Chord::ctrl(Key::Char('d')), "eedle", 0),
        (Chord::plain(Key::End), "eedle", 5),
    ] {
        app.overlay_key(chord, 10, now);
        assert_eq!(
            field(&app),
            (query.to_string(), caret),
            "{} went to the list",
            chord.label()
        );
        assert_eq!(hit(&app), 20, "{} paged the hits", chord.label());
    }

    // The keys the editor has nothing for are the panel's.
    app.overlay_key(Chord::plain(Key::PageDown), 10, now);
    let paged = hit(&app);
    assert!(paged > 20, "PgDn did not page the hits");
    app.overlay_key(Chord::ctrl(Key::ArrowUp), 10, now);
    assert!(hit(&app) < paged, "Ctrl+↑ did not page the hits");
    app.overlay_key(Chord::plain(Key::PageUp), 10, now);
    assert_eq!(
        field(&app),
        ("eedle".to_string(), 5),
        "the query is as typed"
    );

    // …and `Ctrl+u` clears what was typed, which is the list going too.
    app.overlay_key(Chord::ctrl(Key::Char('u')), 10, now);
    assert_eq!(field(&app), (String::new(), 0));
}

/// The `[input]` table is not decoration: a line in `keymap.toml` moves an
/// editing key, and the prompt obeys it.
#[test]
fn an_input_override_rebinds_the_line_editor() {
    let mut keymap = Registry::defaults();
    let warnings = keymap.apply_overrides(
        r#"
            [input]
            "ctrl+g" = "input-kill-eol"
            "ctrl+k" = ""
            "#,
        Path::new("keymap.toml"),
    );
    assert!(warnings.is_empty(), "{warnings:?}");

    let mut prompt = Prompt::with(PromptKind::Rename, 0, InputBuffer::new("photo.jpg", 5));
    let ctrl_g = Chord::new(Mods::CTRL, Key::Char('g'));
    let action = prompt_action(&keymap, ctrl_g).expect("the override is live");
    assert_eq!(action, InputAction::Edit(InputOp::KillEol));
    prompt.act(action);
    assert_eq!(prompt.query(), "photo");

    // The unbound default falls back to the editor's own readline map,
    // which is the fallback the table sits in front of rather than
    // replaces — `Ctrl+k` is still `Ctrl+k` in every other text field on
    // the desktop, and a prompt that answered nothing at all would be a
    // key that silently does nothing.
    let ctrl_k = Chord::new(Mods::CTRL, Key::Char('k'));
    assert_eq!(
        prompt_action(&keymap, ctrl_k),
        Some(InputAction::Edit(InputOp::KillEol))
    );

    // A bare letter is named by no table and is therefore text.
    assert_eq!(
        prompt_action(&keymap, Chord::from_char('a').expect("a")),
        None
    );
}

/// `Alt+←/→` are the browser's history keys and, while a field is open,
/// the field's smaller word, which reads `_` as a space. A prompt takes the
/// keyboard before the browser does, and so does the bulk card, so the
/// chords reach the editor in the rename prompt, the card's template
/// field and its rows alike, and the folder stays where it is.
#[test]
fn alt_arrows_step_by_the_smaller_word_in_every_field() {
    let ctx = egui::Context::default();
    let mut app = Fixture::new("subword", &["big_red_car.txt", "old_blue_van.txt"]);
    let now = Instant::now();
    run_frame(&mut app, &ctx, Vec::new());
    let here = app.cwd();
    let press = |app: &mut App, mods: Mods, key: Key| {
        app.pending_keys.push(Typed::Key(Press {
            repeat: false,
            chord: Some(Chord::new(mods, key)),
            text: None,
        }));
        run_frame(app, &ctx, Vec::new());
    };

    // The rename prompt on `big_red_car.txt` opens before `.txt`, at 11.
    app.run(Command::Rename, 10, now);
    let caret = |app: &App| app.prompt.as_ref().expect("the prompt").buffer.cursor();
    assert_eq!(caret(&app), 11);
    press(&mut app, Mods::ALT, Key::ArrowLeft);
    assert_eq!(caret(&app), 8, "back to `car`");
    press(&mut app, Mods::ALT, Key::ArrowLeft);
    assert_eq!(caret(&app), 4, "then over the `_` to `red`");
    press(&mut app, Mods::ALT, Key::ArrowRight);
    assert_eq!(caret(&app), 7, "the end of `red`");
    press(&mut app, Mods::CTRL, Key::ArrowLeft);
    assert_eq!(caret(&app), 0, "`Ctrl+←` takes the whole stem");
    assert_eq!(app.cwd(), here, "the key went to the history");
    press(&mut app, Mods::NONE, Key::Escape);
    assert!(app.prompt.is_none());

    // The bulk card: the template field first, then the rows.
    app.run(Command::SelectAll, 10, now);
    app.run(Command::Rename, 10, now);
    run_frame(&mut app, &ctx, Vec::new());
    let card = |app: &App| -> (usize, df_core::rename::editor::Pos) {
        let Some(Dialog::Bulk(bulk)) = &app.dialog else {
            panic!("the card went");
        };
        (bulk.template.cursor(), bulk.editor.primary().head)
    };
    assert_eq!(card(&app).0, "{name}{ext}".chars().count());
    press(&mut app, Mods::ALT, Key::ArrowLeft);
    assert_eq!(card(&app).0, 10, "the field took the key");
    press(&mut app, Mods::NONE, Key::Tab);
    assert_eq!(card(&app).1.col, 11, "row 0 opens before `.txt`");
    press(&mut app, Mods::ALT, Key::ArrowLeft);
    press(&mut app, Mods::ALT, Key::ArrowLeft);
    assert_eq!(card(&app).1.col, 4, "two stops back is `red`");
    assert_eq!(app.cwd(), here, "the key went to the history");
}

/// Keystrokes shaped as winit delivers them on Windows, followed from the
/// window's event to the cursor (the live check in 04-windows.md, where
/// `↓` was reported doing nothing): an arrow is a named key with no text,
/// on the numeric keypad with Num Lock on it types its digit as well, and a
/// letter carries its own text. `↓` and `↑` move the cursor, held or not;
/// `/` opens the find prompt and the letters after it are typed into it;
/// `j`, `k` and `h` move nothing, because the list's cursor keys are the
/// arrows and `j` `k` `l` are the transport's (`RESERVED_TRANSPORT_KEYS`).
#[test]
fn keystrokes_shaped_as_windows_sends_them_reach_the_cursor() {
    use crate::keys::Stroke;
    use winit::keyboard::{Key as WinitKey, NamedKey};
    let ctx = egui::Context::default();
    let mut app = Fixture::new("windows-keys", &["a.txt", "b.txt", "c.txt", "d.txt"]);
    run_frame(&mut app, &ctx, Vec::new());
    let named = |key: NamedKey, repeat: bool| Stroke {
        unmodified: WinitKey::Named(key),
        logical: WinitKey::Named(key),
        text: None,
        repeat,
    };
    let letter = |c: &str| Stroke {
        unmodified: WinitKey::Character(c.into()),
        logical: WinitKey::Character(c.into()),
        text: Some(c.to_string()),
        repeat: false,
    };
    let press = |app: &mut App, stroke: Stroke| {
        assert!(app.key_down(&stroke), "{stroke:?} queued nothing");
        run_frame(app, &ctx, Vec::new());
    };
    let cursor = |app: &App| app.tab().cwd.dir.cursor();
    assert_eq!(cursor(&app), 0);

    press(&mut app, named(NamedKey::ArrowDown, false));
    assert_eq!(cursor(&app), 1, "↓ moves the cursor");
    press(&mut app, named(NamedKey::ArrowDown, true));
    assert_eq!(cursor(&app), 2, "and so does its repeat");
    press(&mut app, named(NamedKey::ArrowUp, false));
    assert_eq!(cursor(&app), 1, "↑ moves it back");
    // The keypad's 2 with Num Lock on: unmodified it is ↓, and it types 2.
    press(
        &mut app,
        Stroke {
            unmodified: WinitKey::Named(NamedKey::ArrowDown),
            logical: WinitKey::Character("2".into()),
            text: Some("2".to_string()),
            repeat: false,
        },
    );
    assert_eq!(cursor(&app), 2, "the keypad's ↓ is ↓ in the list");

    for key in ["j", "k", "h"] {
        press(&mut app, letter(key));
        assert_eq!(cursor(&app), 2, "`{key}` is not a cursor key");
    }

    press(&mut app, letter("/"));
    assert!(app.prompt.is_some(), "`/` opens the find prompt");
    press(&mut app, letter("d"));
    assert_eq!(cursor(&app), 3, "typing `d` finds d.txt");
    press(&mut app, named(NamedKey::Escape, false));
    assert!(app.prompt.is_none(), "Esc closes it");
    assert_eq!(cursor(&app), 2, "and cancels the find");
    press(&mut app, named(NamedKey::ArrowUp, false));
    assert_eq!(cursor(&app), 1, "and the arrows are the list's again");
}

/// The temporary leg of a swap is an implementation detail of running the
/// renames one at a time, and the journal must not see it: `u` has to put
/// the file back where it *started*, not to a name that was only ever a
/// detour.
#[test]
fn a_swaps_temporary_leg_never_reaches_the_journal() {
    use df_core::ops::journal::{FileKind, Fingerprint};
    let print = Fingerprint {
        kind: FileKind::File,
        len: 0,
        mtime: None,
        entries: None,
    };
    let leg = |from: &str, to: &str| MovedPath {
        from: PathBuf::from(from),
        to: PathBuf::from(to),
        fingerprint: print.clone(),
    };
    // `a`→`tmp`, `b`→`a`, `tmp`→`b`: the three moves a swap actually runs.
    let collapsed = collapse_renames(vec![
        leg("/d/a", "/d/b.df-rename-1"),
        leg("/d/b", "/d/a"),
        leg("/d/b.df-rename-1", "/d/b"),
    ]);
    assert_eq!(collapsed.len(), 2, "{collapsed:?}");
    let pairs: Vec<(PathBuf, PathBuf)> = collapsed
        .iter()
        .map(|m| (m.from.clone(), m.to.clone()))
        .collect();
    assert!(pairs.contains(&(PathBuf::from("/d/a"), PathBuf::from("/d/b"))));
    assert!(pairs.contains(&(PathBuf::from("/d/b"), PathBuf::from("/d/a"))));
    // Nothing in the record mentions the detour.
    assert!(collapsed
        .iter()
        .all(|m| !m.to.to_string_lossy().contains("df-rename")));

    // A plain batch passes through untouched…
    let plain = collapse_renames(vec![leg("/d/x", "/d/y"), leg("/d/p", "/d/q")]);
    assert_eq!(plain.len(), 2);
    // …and a file that ends up back where it started is not a rename.
    let round_trip = collapse_renames(vec![leg("/d/x", "/d/t"), leg("/d/t", "/d/x")]);
    assert!(round_trip.is_empty());
}

/// PLAN §2's flush contract, both halves of it: df-core's store decides
/// there is something to save, this side decides when — and a change while
/// one is already pending pushes the deadline out rather than queueing a
/// second write.
#[test]
fn the_state_file_is_written_behind_a_debounce_and_not_before() {
    let t0 = Instant::now();
    let mut timer = WriteBehind::default();
    // Nothing to save is nothing to schedule: the resting state costs no
    // wake-up at all.
    timer.touch(false, t0);
    assert_eq!(timer.deadline(t0), None);
    assert!(!timer.ready(t0));

    timer.touch(true, t0);
    assert_eq!(timer.deadline(t0), Some(STATE_FLUSH));
    assert!(!timer.ready(t0), "not yet");
    assert!(!timer.ready(t0 + STATE_FLUSH / 2));
    // A second change while one is pending is a *debounce*, not a second
    // write: the deadline moves.
    timer.touch(true, t0 + STATE_FLUSH / 2);
    assert!(!timer.ready(t0 + STATE_FLUSH));
    assert!(timer.ready(t0 + STATE_FLUSH + STATE_FLUSH));
    // One arming is one write, and afterwards nothing is owed a frame.
    assert!(!timer.ready(t0 + STATE_FLUSH * 4));
    assert_eq!(timer.deadline(t0 + STATE_FLUSH * 4), None);

    // …and the quit path, which has no later.
    timer.touch(true, t0);
    timer.disarm();
    assert_eq!(timer.deadline(t0), None);
    assert!(!timer.ready(t0 + STATE_FLUSH * 4));
}

/// And the store it drives really does round-trip a directory's setting,
/// so the debounce is protecting something that works (PLAN §2's
/// per-directory memory).
#[test]
fn a_directory_setting_survives_a_write_and_a_reload() {
    // A throwaway path under `$TMPDIR`. df-core's own `TempTree` is
    // `#[cfg(test)]` and does not cross the crate boundary; one file needs
    // one path, so this is it.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!("df-app-state-{nanos}"));
    let _cleanup = scopeguard(&path);
    let mut store = StateStore::load_from(&path);
    // Absolute on this platform: `/dotfiles` has no drive on Windows,
    // where the store would not keep it.
    let dotfiles = &df_core::test_support::abs("/dotfiles");
    assert_eq!(store.show_hidden(dotfiles), None, "the config's by default");
    store.set_hidden(dotfiles, Some(true));
    assert!(store.is_dirty());
    store.flush().expect("the state file writes");
    assert!(!store.is_dirty(), "flushing clears the dirt");

    let reloaded = StateStore::load_from(&path);
    assert_eq!(reloaded.show_hidden(dotfiles), Some(true));
    assert_eq!(
        reloaded.show_hidden(&df_core::test_support::abs("/elsewhere")),
        None
    );

    // Back to the default is stored as *no preference* rather than as a
    // record, so a folder somebody changed and changed back does not live
    // in the file for ever.
    let mut store = StateStore::load_from(&path);
    store.set_hidden(dotfiles, None);
    store.flush().expect("the state file writes");
    assert!(StateStore::load_from(&path).is_empty());
}

/// Removes a test's file when it goes out of scope, so a failing assertion
/// does not leave one behind for the next run to read.
fn scopeguard(path: &Path) -> impl Drop {
    struct Remove(PathBuf);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    Remove(path.to_path_buf())
}

#[test]
fn a_file_argument_opens_its_directory_with_it_under_the_cursor() {
    let file = std::env::current_exe().expect("test binary path");
    let (dir, focus) = start_directory(Some(&file));
    assert_eq!(Some(dir.as_path()), file.parent());
    assert_eq!(
        focus,
        file.file_name().map(|n| n.to_string_lossy().into_owned())
    );
}

/// **The bug this fixes**: `Tab::open` queues the directory read, so at the
/// moment `App::new` runs there is nothing in the listing to point at and a
/// single `cursor_to_name` finds nothing. The name has to be *aimed*, and
/// the batch that brings the row is what moves the cursor.
///
/// Driven against a real scanner and a real directory, because the failure
/// is entirely about *ordering* — a mocked listing that already had the rows
/// in it would pass with the bug still in place.
#[test]
fn the_start_up_cursor_waits_for_the_scan_that_will_contain_it() {
    use df_core::fs::{no_notifier, LoadState};

    // A real directory, made by hand rather than through df-core's
    // `test-support` fixture: this is the binary crate, and pulling a
    // feature of another crate in for one `mkdir` is not worth it.
    let tree = std::env::temp_dir().join(format!("df-start-cursor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tree);
    std::fs::create_dir_all(&tree).expect("make the fixture directory");
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(tree.join(name), b"x").expect("write the fixture");
    }
    let scanner = Scanner::start(no_notifier());
    let now = Instant::now();
    let mgr = MgrConfig::default();
    let sort = sort_options(&mgr, 0);
    let mut tab = Tab::open(tree.clone(), &mgr, sort, &scanner, now);

    // Before anything has arrived, which is exactly the state `App::new` is
    // in: the aim is taken and the cursor has nowhere to go yet.
    tab.cwd.dir.aim_cursor("c.txt");
    assert_eq!(tab.cwd.dir.cursor(), 0);

    let deadline = Instant::now() + Duration::from_secs(5);
    while tab.cwd.dir.state() != LoadState::Loaded && Instant::now() < deadline {
        for update in scanner.drain() {
            tab.apply(&update, Instant::now());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        tab.cwd.dir.state(),
        LoadState::Loaded,
        "the scan never landed"
    );
    let name = tab.cwd.dir.cursor_entry().map(|e| e.name.clone());
    assert_eq!(name.as_deref(), Some("c.txt"), "the cursor did not follow");

    // …and the cancel rule that routing through the aim buys: a person who
    // moves the cursor themselves keeps the row they chose, however late
    // the aimed one arrives.
    tab.cwd.dir.aim_cursor("nope.txt");
    tab.cwd.dir.set_cursor(0);
    std::fs::write(tree.join("nope.txt"), b"x").expect("write the fixture");
    tab.cwd.begin_scan(&scanner, now);
    let deadline = Instant::now() + Duration::from_secs(5);
    while tab.cwd.dir.state() != LoadState::Loaded && Instant::now() < deadline {
        for update in scanner.drain() {
            tab.apply(&update, Instant::now());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let name = tab.cwd.dir.cursor_entry().map(|e| e.name.clone());
    assert_eq!(name.as_deref(), Some("a.txt"), "a cancelled aim came back");

    let _ = std::fs::remove_dir_all(&tree);
}

/// Drain `scanner` into `tab` until its listing has finished loading.
fn settle(tab: &mut Tab, scanner: &Scanner) {
    use df_core::fs::LoadState;
    let deadline = Instant::now() + Duration::from_secs(5);
    while tab.cwd.dir.state() != LoadState::Loaded && Instant::now() < deadline {
        for update in scanner.drain() {
            tab.apply(&update, Instant::now());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        tab.cwd.dir.state(),
        LoadState::Loaded,
        "the scan never landed"
    );
}

/// A finished operation puts the cursor on what it made, and a paste of
/// several selects them — **through the scan that brings the rows**.
///
/// That is the whole difficulty. When a job lands, [`App::finish_op`] has
/// only just asked for the rescan, and the listing still holds the
/// directory as it was before the paste: a `cursor_to_name` there finds
/// nothing and gives up, which is the bug this replaces. Driven the way
/// `finish_op` drives it — rescan, then land — against a real scanner and a
/// real directory, for the reason the start-up test above gives.
#[test]
fn a_finished_operation_lands_the_cursor_on_what_it_made() {
    use df_core::fs::no_notifier;

    let tree = std::env::temp_dir().join(format!("df-op-focus-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tree);
    std::fs::create_dir_all(&tree).expect("make the fixture directory");
    for name in ["a.txt", "b.txt", "m.txt"] {
        std::fs::write(tree.join(name), b"x").expect("write the fixture");
    }
    let scanner = Scanner::start(no_notifier());
    let now = Instant::now();
    let mgr = MgrConfig::default();
    let sort = sort_options(&mgr, 0);
    let mut tab = Tab::open(tree.clone(), &mgr, sort, &scanner, now);
    settle(&mut tab, &scanner);
    // Something marked before the paste, which the paste replaces.
    tab.cwd.dir.toggle_selected(0);

    // The job has written its copies…
    let made = [tree.join("b_1.txt"), tree.join("m_1.txt")];
    for path in &made {
        std::fs::write(path, b"x").expect("the paste's copy");
    }
    // …and `finish_op` rescans and then lands, before a single batch of
    // the new scan has arrived.
    tab.cwd.begin_scan(&scanner, now);
    let names = focus_names(&tree, &made).expect("both landed in this listing");
    land(&mut tab.cwd.dir, names);
    let name = tab.cwd.dir.cursor_entry().map(|e| e.name.clone());
    assert_ne!(name.as_deref(), Some("b_1.txt"), "the row was already here");

    settle(&mut tab, &scanner);
    let name = tab.cwd.dir.cursor_entry().map(|e| e.name.clone());
    assert_eq!(
        name.as_deref(),
        Some("b_1.txt"),
        "the cursor did not follow"
    );
    assert_eq!(
        tab.cwd.dir.selected_paths(),
        made.to_vec(),
        "the selection is exactly what the paste made"
    );

    // A rename is one row: the cursor follows the new name, and the
    // selection is left as it was.
    std::fs::rename(tree.join("a.txt"), tree.join("z.txt")).expect("rename");
    tab.cwd.begin_scan(&scanner, now);
    tab.cwd.dir.aim_cursor("z.txt");
    settle(&mut tab, &scanner);
    let name = tab.cwd.dir.cursor_entry().map(|e| e.name.clone());
    assert_eq!(name.as_deref(), Some("z.txt"), "the cursor lost the rename");
    assert_eq!(tab.cwd.dir.selected_count(), 2);

    let _ = std::fs::remove_dir_all(&tree);
}

/// Several jobs spawned for one request land once, when the last does; a
/// job spawned knowing nothing takes its outcome's word; and nothing that
/// has gone again is aimed at.
#[test]
fn several_jobs_started_together_land_once_on_everything() {
    let dir = std::env::temp_dir().join(format!("df-landing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (a, b) = (dir.join("a"), dir.join("b"));
    std::fs::create_dir_all(&a).expect("a");
    std::fs::create_dir_all(&b).expect("b");
    let op = |id: TaskId, group: Option<TaskId>| PendingOp {
        id,
        slot: Arc::new(Mutex::new(None)),
        dirs: Vec::new(),
        focus: Vec::new(),
        group,
        redo: None,
    };
    let folders = vec![a.clone(), b.clone()];

    // The first of two finishes while the second is still running.
    assert_eq!(
        landing(folders.clone(), Vec::new(), Some(1), &[op(2, Some(1))]),
        None
    );
    // The last of them lands, on every folder.
    assert_eq!(
        landing(folders.clone(), Vec::new(), Some(1), &[op(9, None)]),
        Some(folders.clone())
    );
    // Spawned with nothing to aim at: what the outcome says it made.
    assert_eq!(
        landing(Vec::new(), vec![b.clone()], None, &[]),
        Some(vec![b.clone()])
    );
    // What was aimed at up front wins over what the outcome says.
    assert_eq!(
        landing(vec![a.clone()], vec![b.clone()], None, &[]),
        Some(vec![a.clone()])
    );
    // A folder taken away again after a failed extraction is left out.
    std::fs::remove_dir(&b).expect("remove b");
    assert_eq!(landing(folders, Vec::new(), None, &[]), Some(vec![a]));

    let _ = std::fs::remove_dir_all(&dir);
}

/// `e` on a 7z, the whole of it after the key: 7-Zip spills the archive
/// into this directory, the outcome says what appeared, and the cursor
/// lands on the first of it with all of it selected — through the scan
/// that brings the rows, as `finish_op` drives it.
#[test]
#[cfg(unix)]
fn an_extraction_here_lands_on_what_the_extractor_made() {
    use df_core::archive::{ExtractorKind, Unpack};
    use df_core::fs::no_notifier;

    let Some(seven) =
        df_core::archive::external_extractor().filter(|e| e.kind == ExtractorKind::SevenZip)
    else {
        eprintln!("skipping: needs 7z");
        return;
    };
    let root = std::env::temp_dir().join(format!("df-extract-here-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (src, tree) = (root.join("src"), root.join("here"));
    std::fs::create_dir_all(src.join("docs")).expect("src");
    std::fs::create_dir_all(&tree).expect("tree");
    std::fs::write(src.join("docs/guide.md"), b"guide").expect("guide");
    std::fs::write(src.join("readme.txt"), b"readme").expect("readme");
    std::fs::write(tree.join("keep.txt"), b"keep").expect("keep");
    let archive = tree.join("pack.7z");
    let packed = std::process::Command::new(&seven.program)
        .arg("a")
        .arg(&archive)
        .args(["docs", "readme.txt"])
        .current_dir(&src)
        .stdout(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    assert!(packed, "7z could not make the fixture");

    let scanner = Scanner::start(no_notifier());
    let now = Instant::now();
    let mgr = MgrConfig::default();
    let mut tab = Tab::open(tree.clone(), &mgr, sort_options(&mgr, 0), &scanner, now);
    settle(&mut tab, &scanner);

    // The rows the extraction is asked about, folded as `e` folds them.
    let entry = tab
        .cwd
        .dir
        .entries()
        .iter()
        .find(|e| e.name == "pack.7z")
        .cloned()
        .expect("the archive is listed");
    let candidate = crate::archive::Candidate {
        path: entry.path.clone(),
        is_dir: false,
        listable: crate::archive::looks_like_archive(&entry),
        archive: crate::archive::extractable(&entry),
    };
    let listing: Vec<String> = tab
        .cwd
        .dir
        .entries()
        .iter()
        .map(|e| e.name.clone())
        .collect();
    let units = crate::archive::units(&[candidate], &listing).units;
    assert_eq!(units.len(), 1);
    assert!(!units[0].listable, "a 7z is the extractor's");

    let outcome = Unpack {
        items: vec![units[0].whole()],
        dest: tree.clone(),
        overwrite: false,
        fresh: false,
    }
    .run(Some(&seven), &TaskCtx::detached());
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.message, "Extracted pack.7z");

    let focus = landing(Vec::new(), outcome.made, None, &[]).expect("not grouped");
    assert_eq!(focus, vec![tree.join("docs"), tree.join("readme.txt")]);
    tab.cwd.begin_scan(&scanner, now);
    land(
        &mut tab.cwd.dir,
        focus_names(&tree, &focus).expect("in this listing"),
    );
    settle(&mut tab, &scanner);
    let name = tab.cwd.dir.cursor_entry().map(|e| e.name.clone());
    assert_eq!(name.as_deref(), Some("docs"), "the cursor did not follow");
    assert_eq!(tab.cwd.dir.selected_paths(), focus);

    let _ = std::fs::remove_dir_all(&root);
}

/// Which row an operation lands on, as pure functions of its paths.
#[test]
fn an_operation_lands_on_the_row_it_made_in_this_listing() {
    let cwd = Path::new("/w");

    // `a` then `a/b/c/` makes three levels; the listing shows the first.
    assert_eq!(
        first_under(cwd, Path::new("/w/a/b/c")),
        Some(PathBuf::from("/w/a"))
    );
    assert_eq!(
        first_under(cwd, Path::new("/w/./notes")),
        Some(PathBuf::from("/w/notes"))
    );
    // Out of the listing, whichever way it leaves.
    assert_eq!(first_under(cwd, Path::new("/w/../x")), None);
    assert_eq!(first_under(cwd, Path::new("/elsewhere/x")), None);
    assert_eq!(first_under(cwd, cwd), None);

    // An extraction straight here lands on its top level, once each and in
    // plan order; one into a fresh subfolder lands on the subfolder.
    let here = [
        Path::new("/w/src"),
        Path::new("/w/docs"),
        Path::new("/w/src/main.rs"),
        Path::new("/w/README.md"),
    ];
    assert_eq!(
        extract_focus(here, cwd),
        vec![
            PathBuf::from("/w/src"),
            PathBuf::from("/w/docs"),
            PathBuf::from("/w/README.md")
        ]
    );
    let sub = [Path::new("/w/pkg/src"), Path::new("/w/pkg/src/lib.rs")];
    assert_eq!(extract_focus(sub, cwd), vec![PathBuf::from("/w/pkg")]);

    // All in this listing or nothing at all.
    let two = [PathBuf::from("/w/b_1.txt"), PathBuf::from("/w/m_1.txt")];
    assert_eq!(
        focus_names(cwd, &two),
        Some(vec!["b_1.txt".to_string(), "m_1.txt".to_string()])
    );
    let split = [PathBuf::from("/w/b_1.txt"), PathBuf::from("/other/m.txt")];
    assert_eq!(focus_names(cwd, &split), None);
    assert_eq!(focus_names(cwd, &[]), None, "nothing made, nowhere to go");
    let deeper = [PathBuf::from("/w/sub/x.txt")];
    assert_eq!(focus_names(cwd, &deeper), None, "a drop onto a folder row");
}

/// `u` lands on a row only when the undo brings one back.
#[test]
fn an_undo_lands_on_what_it_brought_back() {
    use df_core::ops::journal::FileKind;
    let fingerprint = Fingerprint {
        kind: FileKind::File,
        len: 0,
        mtime: None,
        entries: None,
    };
    let moved = MovedPath {
        from: PathBuf::from("/w/old.txt"),
        to: PathBuf::from("/w/new.txt"),
        fingerprint: fingerprint.clone(),
    };
    // The old name comes back; the trashed file comes back.
    assert!(undo_restores(&OpRecord::Rename {
        moved: moved.clone()
    }));
    assert!(undo_restores(&OpRecord::Renames {
        moved: vec![moved.clone()]
    }));
    assert!(undo_restores(&OpRecord::Trash { items: Vec::new() }));
    // A paste's copies go away, and a cut goes back where it came from.
    assert!(!undo_restores(&OpRecord::Copy {
        created: Vec::new()
    }));
    assert!(!undo_restores(&OpRecord::Move { moves: vec![moved] }));
    assert!(!undo_restores(&OpRecord::Create {
        path: PathBuf::from("/w/new"),
        is_dir: false,
        fingerprint,
        created_parents: Vec::new(),
    }));
    assert!(!undo_restores(&OpRecord::Links { links: Vec::new() }));
}

/// `Go to:` resolves what was typed the way a shell would, without asking
/// the disk: `~`, relative paths, `.` and `..`, and whatever a paste
/// brought with it at either end.
#[test]
fn a_typed_path_resolves_like_a_shell_would() {
    let cwd = Path::new("/home/me/src");
    let home = Some(Path::new("/home/me"));
    let go = |text: &str| typed_path(text, cwd, home);

    assert_eq!(go("  /etc/\n"), PathBuf::from("/etc"));
    assert_eq!(go("~"), PathBuf::from("/home/me"));
    assert_eq!(go("~/"), PathBuf::from("/home/me"));
    assert_eq!(go("~/Downloads"), PathBuf::from("/home/me/Downloads"));
    assert_eq!(go("app/lib"), PathBuf::from("/home/me/src/app/lib"));
    assert_eq!(go("../photos"), PathBuf::from("/home/me/photos"));
    assert_eq!(go("./a/./b/"), PathBuf::from("/home/me/src/a/b"));
    assert_eq!(go("/../.."), PathBuf::from("/"), "the root has no parent");
    assert_eq!(go(""), cwd.to_path_buf(), "nothing typed is here");
    // `~bob` is somebody else's home, which `$HOME` cannot name, so it is
    // an ordinary relative name — and so is `~` with no `$HOME` at all.
    assert_eq!(go("~bob"), PathBuf::from("/home/me/src/~bob"));
    assert_eq!(
        typed_path("~/x", cwd, None),
        PathBuf::from("/home/me/src/~/x")
    );
}

/// The same on Windows, where a path is typed with either separator and
/// starts at a drive or a share (W4.11): `~\x` is `~/x`, `C:/x` is
/// `C:\x`, a drive alone is its root, and `..` stops at the drive.
#[test]
fn a_typed_path_resolves_like_a_shell_would_on_windows() {
    if !cfg!(windows) {
        return;
    }
    let cwd = Path::new(r"C:\Users\me\src");
    let home = Some(Path::new(r"C:\Users\me"));
    let go = |text: &str| typed_path(text, cwd, home);

    assert_eq!(go("~"), PathBuf::from(r"C:\Users\me"));
    assert_eq!(go(r"~\Downloads"), PathBuf::from(r"C:\Users\me\Downloads"));
    assert_eq!(go("~/Downloads"), PathBuf::from(r"C:\Users\me\Downloads"));
    assert_eq!(go(r"C:\Windows\"), PathBuf::from(r"C:\Windows"));
    assert_eq!(
        go("C:/Windows/System32"),
        PathBuf::from(r"C:\Windows\System32")
    );
    assert_eq!(go("D:"), PathBuf::from(r"D:\"), "a drive alone is its root");
    assert_eq!(
        go(r"D:\..\.."),
        PathBuf::from(r"D:\"),
        "the drive has no parent"
    );
    assert_eq!(go(r"\Temp"), PathBuf::from(r"C:\Temp"), "this drive's root");
    assert_eq!(
        go(r"\\server\share\docs"),
        PathBuf::from(r"\\server\share\docs")
    );
    assert_eq!(go(r"..\photos"), PathBuf::from(r"C:\Users\me\photos"));
    assert_eq!(go("app/lib"), PathBuf::from(r"C:\Users\me\src\app\lib"));

    // …and what is gone to is written with `\` alone, which a path's
    // equality does not see (it compares components) and its text does
    // (W4.46): the breadcrumb, the history and a pin are made from it.
    let text = |typed: &str| go(typed).to_string_lossy().into_owned();
    assert_eq!(text("~/Desktop"), r"C:\Users\me\Desktop");
    assert_eq!(text("C:/Users/x"), r"C:\Users\x");
    assert_eq!(text("//server/share"), r"\\server\share\");
    assert_eq!(text("//server/share/docs"), r"\\server\share\docs");
    assert_eq!(text(r"C:\Users/x\y/z"), r"C:\Users\x\y\z", "a mixed path");
}

#[test]
fn a_directory_argument_opens_it() {
    let (dir, focus) = start_directory(Some(Path::new("/")));
    assert_eq!(dir, PathBuf::from("/"));
    assert_eq!(focus, None);
}

#[test]
fn a_path_that_is_not_there_falls_back_to_the_current_directory() {
    let (dir, focus) = start_directory(Some(Path::new("/nonexistent/delightfile-test")));
    assert_eq!(Some(dir), std::env::current_dir().ok());
    assert_eq!(focus, None);
}

/// `--reveal` opens the folder a path is in with the cursor on it, for a
/// file and a folder alike; a path that is gone opens where it would be,
/// cursor-less, and one whose folder is gone too falls back as a plain
/// path does. `/` is in no folder, and is opened itself.
#[test]
fn reveal_opens_the_folder_a_path_is_in() {
    let root = std::env::temp_dir().join(format!("df-reveal-{}", std::process::id()));
    let folder = root.join("a folder");
    std::fs::create_dir_all(&folder).expect("a temp dir");
    let file = root.join("notes.txt");
    std::fs::write(&file, b"").expect("a temp file");

    assert_eq!(
        reveal_directory(&file),
        (root.clone(), Some("notes.txt".to_string()))
    );
    assert_eq!(
        reveal_directory(&folder),
        (root.clone(), Some("a folder".to_string())),
        "a folder is shown, not opened"
    );
    // Without the switch, the same folder opens.
    assert_eq!(start_directory(Some(&folder)), (folder.clone(), None));

    assert_eq!(
        reveal_directory(&root.join("gone.txt")),
        (root.clone(), None)
    );
    assert_eq!(
        reveal_directory(&root.join("gone").join("x")),
        (std::env::current_dir().expect("a cwd"), None)
    );
    assert_eq!(reveal_directory(Path::new("/")), (PathBuf::from("/"), None));
    let _ = std::fs::remove_dir_all(&root);
}

/// PLAN §5: an operation with an inverse lands with the undo toast; the
/// "u — undo" hint is the toast's, so the message is only what happened.
#[test]
fn an_undoable_operation_gets_the_undo_toast() {
    use crate::toast::ToastKind;
    use df_core::ops::OpOutcome;

    let copied = OpOutcome {
        record: Some(OpRecord::Copy {
            created: Vec::new(),
        }),
        message: "Copied 3 items".to_string(),
        ..Default::default()
    };
    assert_eq!(
        op_toast(&copied),
        ("Copied 3 items".to_string(), ToastKind::Undo)
    );
    assert_eq!(ToastKind::Undo.lifetime(), crate::toast::UNDO_LIFETIME);

    // A partial success is still undoable, and still says how much failed.
    let partial = OpOutcome {
        record: Some(OpRecord::Trash { items: Vec::new() }),
        message: "Trashed 2 items".to_string(),
        errors: vec![(PathBuf::from("/srv/x"), "permission denied".to_string())],
        ..Default::default()
    };
    assert_eq!(
        op_toast(&partial),
        ("Trashed 2 items · 1 failed".to_string(), ToastKind::Undo)
    );

    // A permanent delete has no inverse, so it gets a plain notice.
    let deleted = OpOutcome {
        message: "Deleted 1 item".to_string(),
        ..Default::default()
    };
    assert_eq!(
        op_toast(&deleted),
        ("Deleted 1 item".to_string(), ToastKind::Notice)
    );

    // A total failure names the file and says what went wrong, in df-core's
    // own words.
    let failed = OpOutcome {
        message: "Deleted 0 items".to_string(),
        errors: vec![
            (PathBuf::from("/"), "refusing to delete /".to_string()),
            (PathBuf::from("/etc"), "permission denied".to_string()),
        ],
        ..Default::default()
    };
    let (message, kind) = op_toast(&failed);
    assert_eq!(kind, ToastKind::Error);
    assert!(message.starts_with("/: refusing to delete /"), "{message}");
    assert!(message.ends_with("· 1 more failed"), "{message}");

    let cancelled = OpOutcome {
        message: "Copied 1 item".to_string(),
        cancelled: true,
        ..Default::default()
    };
    assert_eq!(
        op_toast(&cancelled),
        ("Copied 1 item — cancelled".to_string(), ToastKind::Notice)
    );
}

/// The spot panel's keyboard, through the **real** registry: `Tab` opens
/// it from the browser and closes it from inside, `←`/`→` swipe, `↑`/`↓`
/// walk the rows, and `Esc` and `Ctrl+c` both put it away.
///
/// PLAN §4.1's note on the overlays is the thing this pins: yazi swipes the
/// spot with `h`/`l`, and §4.3 hard-reserves those, so the arrows carry it
/// here and nothing else may claim them while the card is up.
#[test]
fn the_spot_panel_answers_the_keys_the_card_advertises() {
    let registry = Registry::defaults();
    let dispatch = |context: Context, key: &str| {
        let mut state = KeymapState::new();
        let chord = df_core::keymap::parse_chord(key).expect("chord");
        let stack = ContextStack::with(&[context]);
        match registry.dispatch(&mut state, &stack, WhenFlags::NONE, chord, Instant::now()) {
            Dispatch::Match(command) => Some(command),
            _ => None,
        }
    };
    assert_eq!(dispatch(Context::Files, "tab"), Some(Command::Spot));
    for key in ["tab", "esc", "ctrl+c"] {
        assert_eq!(
            dispatch(Context::Spot, key),
            Some(Command::OverlayClose),
            "`{key}` did not close the card"
        );
    }
    assert_eq!(
        dispatch(Context::Spot, "left"),
        Some(Command::SpotSwipePrev)
    );
    assert_eq!(
        dispatch(Context::Spot, "right"),
        Some(Command::SpotSwipeNext)
    );
    assert_eq!(dispatch(Context::Spot, "up"), Some(Command::OverlayPrev));
    assert_eq!(dispatch(Context::Spot, "down"), Some(Command::OverlayNext));
    // …and the two the table has no row for are handled literally, so they
    // must *not* resolve to something else by accident.
    assert_eq!(dispatch(Context::Spot, "space"), None);
    assert_eq!(dispatch(Context::Spot, "shift+left"), None);
}

/// **Only video and audio grow a transport** (PLAN §4.3). A PDF has pages
/// and a font has glyphs; `k` on either must do nothing at all, which is
/// what keeps the reserved keys from being a surprise on the wrong file.
#[test]
fn the_transport_keys_are_live_on_clips_and_nothing_else() {
    assert!(is_temporal(&PreviewKind::Video));
    assert!(is_temporal(&PreviewKind::Audio));
    for kind in [
        PreviewKind::Image,
        PreviewKind::Pdf,
        PreviewKind::Font,
        PreviewKind::Model3d,
        PreviewKind::Gcode,
        PreviewKind::Archive,
        PreviewKind::Directory,
        PreviewKind::Binary,
        PreviewKind::Markdown,
        PreviewKind::Text { syntax: None },
    ] {
        assert!(!is_temporal(&kind), "{kind:?}");
    }
    // …and the classification a hovered row gets is the name-based one, so
    // `l` is live the instant the cursor lands rather than a preview round
    // trip later.
    let mime = df_core::fs::mime::hint_for_name("clip.mkv");
    assert_eq!(
        df_core::preview::kind_for_mime(mime, "clip.mkv"),
        PreviewKind::Video
    );
    let mime = df_core::fs::mime::hint_for_name("voice.opus");
    assert_eq!(
        df_core::preview::kind_for_mime(mime, "voice.opus"),
        PreviewKind::Audio
    );
}

/// **The bug this fixes**: `launch` and `run_shell` handed the *pane's*
/// path to `Command::current_dir`. On a remote service that is
/// `sftp://host/srv` and on the trash it is `trash://` — neither is a
/// directory, so `o` on a remote file downloaded it perfectly and then
/// failed to open it, and an opener with a relative argument would have
/// resolved it somewhere else entirely. It worked by luck everywhere else:
/// the pane usually *is* a real directory.
#[test]
fn a_child_process_is_never_started_in_a_place_that_is_not_a_directory() {
    let origin = std::env::temp_dir();
    let real = std::env::current_dir().expect("a working directory");

    // A local pane is its own working directory — nothing changes for the
    // overwhelmingly common case.
    assert_eq!(spawnable_cwd(&real, &origin), real);

    // The three that are not directories on this machine.
    assert_eq!(
        spawnable_cwd(Path::new("sftp://showandtour1/srv/www"), &origin),
        origin
    );
    assert_eq!(
        spawnable_cwd(Path::new(crate::trashview::URL), &origin),
        origin
    );
    // An archive's interior *looks* like a path, which is exactly why the
    // question asked is "is this a directory" and not "does it start with a
    // scheme".
    let inside = real.join("archive.zip/inner");
    assert_eq!(spawnable_cwd(&inside, &origin), origin);

    // …and the same rule keeps the scanner off them.
    assert!(scannable(&real));
    assert!(!scannable(Path::new("sftp://showandtour1/srv")));
    assert!(!scannable(Path::new(crate::trashview::URL)));
}

/// The context menu is a second dispatch over the same verbs, and it must
/// be gated by the same list.
///
/// **The bug this fixes**: `menu_action` walked past `inert_remotely`
/// entirely — "Open with…" on a remote row launched a viewer on the string
/// `sftp://host/photo.png`, and `d` was safe only because somebody had
/// hand-written a remote branch for that one row.
#[test]
fn every_menu_row_that_is_a_verb_is_gated_by_that_verbs_own_rules() {
    use df_core::keymap::Command as C;
    use menu::Action as A;
    assert_eq!(menu_command(A::OpenWith(2)), Some(C::OpenInteractive));
    assert_eq!(menu_command(A::OpenWithMenu), Some(C::OpenInteractive));
    assert_eq!(menu_command(A::Cut), Some(C::YankCut));
    assert_eq!(menu_command(A::Rename), Some(C::Rename));
    assert_eq!(menu_command(A::Trash), Some(C::Trash));
    // The folder menu's New folder… is `a`, and is refused where `a` is.
    // The two rows that are not verbs the keymap has: the trash view gates
    // them itself, and mapping them to something they are not would be the
    // very drift this function exists to stop.
    assert_eq!(menu_command(A::Restore), None);
    assert_eq!(menu_command(A::EmptyTrash), None);

    // The rows that would act locally on a remote row are refused by the
    // one list, without a branch of their own.
    for action in [A::OpenWith(0), A::OpenWithMenu] {
        let command = menu_command(action).expect("a verb");
        assert!(
            crate::remote::inert_remotely(command),
            "{action:?} must not run over the link"
        );
    }
    // …and the ones that genuinely work remotely still do.
    // Cut among them: a cut pasted into another folder of the same server is
    // the server's rename.
    for action in [A::Open, A::Yank, A::Cut, A::Paste, A::Rename, A::Trash] {
        let command = menu_command(action).expect("a verb");
        assert!(
            !crate::remote::inert_remotely(command),
            "{action:?} still works over the link"
        );
    }
    // Extraction from the menu is still live inside an archive, which is
    // the one place it is most wanted — and, like `e`, refused over the
    // link and in the trash, "all into one folder" included.
    for action in [A::ExtractHere, A::ExtractSubfolder, A::ExtractMerged] {
        let command = menu_command(action).expect("a verb");
        assert!(!crate::archive::inert_in_archive(command));
        assert!(crate::remote::inert_remotely(command), "{action:?}");
        assert!(inert_in_trash(command), "{action:?}");
    }
}

#[test]
fn counting_reads_like_a_person_wrote_it() {
    assert_eq!(plural(1, "item", "items"), "1 item");
    assert_eq!(plural(0, "item", "items"), "0 items");
    assert_eq!(plural(3, "item", "items"), "3 items");
    // A count a person has to read is grouped; the singular never needs it.
    assert_eq!(plural(1234, "file", "files"), "1,234 files");
    assert_eq!(plural(1_000_000, "file", "files"), "1,000,000 files");
}

/// Deleting the directory you are standing in must land somewhere real.
#[test]
fn the_nearest_existing_ancestor_is_found() {
    assert_eq!(
        nearest_existing(Path::new("/nonexistent/a/b/c")),
        PathBuf::from("/")
    );
    let exe = std::env::current_exe().expect("test binary path");
    let parent = exe.parent().expect("a parent").to_path_buf();
    assert_eq!(nearest_existing(&exe.join("gone")), parent);
}

// ── The pointer and an open prompt, through real frames ─────────────────
//
// Driven through `App::frame` with a headless egui context rather than by
// calling the pieces, because what is under test is an *ordering* inside
// the frame: the hit test, then the prompt settled, then the press
// dispatched. A test that called `resolve_prompt_for_click` and then set
// the cursor itself would pass with the resolution in the wrong place.

/// The window the frames below are drawn into.
/// The window every fixture is laid out in: the size a first run opens
/// at, so what fits on screen in a test is what fits on a fresh one — the
/// app menu, at its full length, hangs from its button here and is only
/// pushed up to fit on a shorter window.
fn screen() -> egui::Rect {
    let (w, h) = WINDOW_SIZE;
    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32))
}

impl App {
    /// An `App` that reads nothing from this machine: `config` in place
    /// of the user's files, the default keymap and theme, and a state
    /// store at `state` in place of `~/.local/state`. Opened on `dir`,
    /// with no window, and a bell that rings nothing because there is no
    /// event loop to wake.
    fn for_test(config: Config, dir: PathBuf, state: PathBuf) -> App {
        let waker = Waker {
            ring: Arc::new(|| {}),
            source: "test",
        };
        let args = crate::cli::Args {
            start: Some(dir),
            ..Default::default()
        };
        App::assemble(
            waker,
            args,
            config,
            Theme::default(),
            Registry::defaults(),
            StateStore::load_from(state),
        )
    }
}

/// A directory of the fixture's own under `$TMPDIR`, removed with it.
///
/// Everything the `App` is handed lives in here: the directory it opens on
/// (`files/`) and its state file (`state/state`). The watcher follows the
/// listing and its parent, which are `files/` and this directory, so it is
/// aimed at nothing outside it either.
struct Sandbox(PathBuf);

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An `App` for one test, built by [`App::for_test`] on a sandbox of its
/// own with the default config, its listing landed.
///
/// The files are text and the list is at the default config's compact
/// step, so nothing reaches the thumbnail cache: the preview only looks
/// there for pictures and clips, and the grid's workers only start in a
/// grid. That cache belongs to df-core's preview module, is shared with
/// yazi under `$TMPDIR`, and has no path to hand in, so a fixture stays
/// out of it instead, and checks that it did when it is dropped.
struct Fixture {
    /// First, so it is dropped first: the workers let go of the sandbox
    /// before it is removed.
    app: App,
    /// The directory the app opened on.
    files: PathBuf,
    _sandbox: Sandbox,
}

impl Fixture {
    fn new(name: &str, names: &[&str]) -> Fixture {
        Fixture::with_folders(name, names, &[])
    }

    /// The same, with empty folders beside the files. A folder's preview
    /// is a listing, so it keeps out of the thumbnail cache as well.
    fn with_folders(name: &str, names: &[&str], folders: &[&str]) -> Fixture {
        let root = std::env::temp_dir().join(format!("df-fixture-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sandbox = Sandbox(root.clone());
        let files = root.join("files");
        std::fs::create_dir_all(&files).expect("make the fixture directory");
        for name in names {
            assert!(name.ends_with(".txt"), "{name}: text only (see Fixture)");
            std::fs::write(files.join(name), b"x").expect("write the fixture");
        }
        for folder in folders {
            std::fs::create_dir_all(files.join(folder)).expect("make a fixture folder");
        }
        let state = root.join("state").join("state");
        // The parent pane and the tight rows, which most of these tests
        // measure against; `tests/mouse.rs` turns on what ships.
        let mut config = Config::default();
        config.mgr.sidebar = df_core::config::Sidebar::Parent;
        config.mgr.view_scale = ViewScale::Compact;
        let mut app = App::for_test(config, files.clone(), state);
        settle(app.tabs.active_mut(), &app.scanner);
        Fixture {
            app,
            files,
            _sandbox: sandbox,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Not while a test is already failing: a panic inside a drop that
        // runs during unwinding aborts the run and loses the first message.
        if !std::thread::panicking() {
            assert!(
                self.app.thumbs.is_none(),
                "the grid's thumbnail workers started, and they write outside the sandbox"
            );
        }
    }
}

impl std::ops::Deref for Fixture {
    type Target = App;
    fn deref(&self) -> &App {
        &self.app
    }
}

impl std::ops::DerefMut for Fixture {
    fn deref_mut(&mut self) -> &mut App {
        &mut self.app
    }
}

/// One frame, with `events` as everything the window reported since the
/// last one.
fn run_frame(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) {
    let input = egui::RawInput {
        screen_rect: Some(screen()),
        events,
        focused: true,
        ..Default::default()
    };
    let _ = ctx.run_ui(input, |ui| app.frame(ui));
}

/// A primary click at `at`: the button goes down on one frame and comes
/// up on the next, which is how the window reports one.
fn click_at(app: &mut App, ctx: &egui::Context, at: egui::Pos2) {
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(app, ctx, vec![egui::Event::PointerMoved(at), button(true)]);
    run_frame(app, ctx, vec![button(false)]);
}

/// The layout the frame draws in, from the frame's own inputs.
fn layout_of(app: &App) -> ui::Layout {
    ui::layout(
        screen(),
        &app.split(Instant::now()),
        app.tabs.len() > 1,
        app.path_lines,
        None,
    )
}

/// Where list row `index` is drawn, by the geometry the frame uses.
fn row_rect(app: &App, index: usize) -> egui::Rect {
    let content = ui::content_rect(layout_of(app).list);
    let metrics = app.is_grid().then(|| grid::metrics(content.width()));
    let scroll = app.tab().cwd.scroll_rows(Instant::now());
    grid::pane_rect(content, metrics.as_ref(), scroll, index, app.scale)
}

fn row_centre(app: &App, index: usize) -> egui::Pos2 {
    row_rect(app, index).center()
}

/// What the toast is saying, for the tests that check a key said the
/// right thing.
fn toast_text(app: &App) -> Option<&str> {
    app.toasts.current().map(|toast| toast.message.as_str())
}

/// Every platform has a trash now — Linux the freedesktop one, macOS
/// Finder's (M2.8), Windows the Recycle Bin (W4.7) — so the gate that
/// turned `d` on a local file, the trash's door and "Empty trash" away
/// when Windows had none (S1.6, S1.34) is gone, and nothing refuses them
/// in a folder on this disk.
#[test]
fn the_trash_is_there_on_every_platform() {
    let app = Fixture::new("a-trash", &["a.txt"]);
    for command in [Command::Trash, Command::OpenTrash, Command::EmptyTrash] {
        assert_eq!(app.refusal(command), None, "{command:?}");
    }
}

/// "Empty trash" where the trash is the system's bin (Windows, W4.8):
/// the card counts the bin — something recycled first, so there is
/// something to count — names nothing, and asks in the Empty trash
/// card's words. Elsewhere the command, away from the trash view, has
/// nothing listed to empty, as before.
#[test]
fn empty_trash_counts_the_bin_where_the_system_keeps_it() {
    let mut app = Fixture::new("empty-bin", &["a.txt", "doomed.txt"]);
    let now = Instant::now();
    if cfg!(windows) {
        let doomed = app.files.join("doomed.txt");
        let bin = df_core::ops::trash::for_path(&doomed).expect("the temp drive has a bin");
        bin.trash(&doomed, &TaskCtx::detached()).expect("recycled");
    }
    app.run(Command::EmptyTrash, 10, now);
    if cfg!(windows) {
        let Some(Dialog::Confirm(confirm)) = &app.dialog else {
            panic!("no card: {:?}", toast_text(&app));
        };
        assert_eq!(confirm.kind, ConfirmKind::EmptyBin);
        assert!(
            confirm.paths.is_empty(),
            "the bin's items have no names here"
        );
        assert!(
            confirm.counted.is_some_and(|n| n >= 1),
            "{:?}",
            confirm.counted
        );
        let title = confirm.title();
        assert!(
            title.starts_with("Empty the Recycle Bin? ")
                && title.ends_with(" will be deleted for good."),
            "{title}"
        );
    } else {
        assert!(app.dialog.is_none());
        assert_eq!(toast_text(&app), Some("The trash is already empty"));
    }
}

/// `C` over a file on this machine is refused where the platform gives a
/// file no POSIX bits (Windows, W4.29), in one sentence, and the card
/// does not open; everywhere else the gate lets it through.
#[test]
fn permissions_are_refused_where_a_file_has_none() {
    let mut app = Fixture::new("no-posix", &["a.txt"]);
    let now = Instant::now();
    let refusal = app.refusal(Command::Permissions);
    if cfg!(windows) {
        assert_eq!(
            refusal,
            Some("Permissions can't be changed on this platform")
        );
        app.run(Command::Permissions, 10, now);
        assert_eq!(toast_text(&app), refusal);
        assert!(app.dialog.is_none(), "no card opened");
    } else {
        assert_eq!(refusal, None);
    }
}

/// `u` after a trash that went to Windows' Recycle Bin says to restore it
/// from there — the bin keeps no name this program can find the file by
/// again (W4.7) — and takes nothing back; everywhere else the journal
/// restores it, and a file that is not where the record says fails in
/// the journal's words (W4.8).
#[test]
fn undo_after_a_trash_says_where_to_restore_it_on_windows() {
    let mut app = Fixture::new("undo-recycled", &["a.txt"]);
    let now = Instant::now();
    let item = df_core::ops::TrashedItem {
        trash_root: app.files.join("nowhere"),
        name: std::ffi::OsString::from("b.txt"),
        original: app.files.join("b.txt"),
        deleted_at: "2026-09-29T20:00:00".to_string(),
    };
    app.journal.record(OpRecord::Trash { items: vec![item] });
    assert!(!app.undo(now), "nothing was taken back");
    if cfg!(windows) {
        assert_eq!(toast_text(&app), Some("Restore it from the Recycle Bin"));
        assert_eq!(app.journal.len(), 1, "the record stays for the bin");
    } else {
        assert_ne!(toast_text(&app), Some("Restore it from the Recycle Bin"));
    }
    assert!(!app.files.join("b.txt").exists());
}

/// An empty trash view says, under its "empty", what the platform's
/// trash cannot show: on macOS that only what delightfile trashed is
/// listed, since Finder's own items have no record here (M2.9); on Linux,
/// which lists the whole freedesktop trash, its clock.
#[test]
fn an_empty_trash_says_what_it_lists() {
    let mut app = Fixture::new("trash-note", &["a.txt"]);
    let now = Instant::now();
    let root = app.files.parent().expect("sandbox").join("Trash");
    std::fs::create_dir_all(root.join("files")).expect("files");
    std::fs::create_dir_all(root.join("info")).expect("info");
    app.trash_home = Some(root);
    let origin = app.files.clone();
    app.show_trash(origin, now);
    assert!(app.tab().trash.is_some(), "the view opened");
    assert_eq!(app.tab().cwd.dir.total(), 0);
    let expected = if cfg!(target_os = "macos") {
        Some(
            "Only files trashed from delightfile are listed — Finder's Trash may hold more"
                .to_string(),
        )
    } else {
        crate::trashview::keep_text(app.config.mgr.trash_keep_days)
    };
    assert_eq!(app.trash_empty_note(), expected);
}

/// A connect that comes back with a share to go to says it connected
/// everywhere; one that comes back with none says so on Linux, where
/// `gio mount` has finished, and on macOS and Windows only that Finder
/// or Explorer was asked, since its dialog may still be up (M2.15,
/// W4.19).
#[test]
fn a_connect_with_no_share_to_go_to_says_what_is_known() {
    let mut app = Fixture::new("connect-words", &["a.txt"]);
    let now = Instant::now();
    let url = "smb://nas/media".to_string();
    app.connected(
        url.clone(),
        url.clone(),
        crate::mounts::Connected::Mounted(None),
        now,
    );
    let unseen = if cfg!(target_os = "macos") {
        "Finder was asked to connect to smb://nas/media"
    } else if cfg!(windows) {
        "Explorer was asked to connect to smb://nas/media"
    } else {
        "Connected to smb://nas/media"
    };
    assert_eq!(toast_text(&app), Some(unseen));

    let share = app.files.clone();
    app.connected(
        url.clone(),
        url,
        crate::mounts::Connected::Mounted(Some(share)),
        now,
    );
    assert_eq!(toast_text(&app), Some("Connected to smb://nas/media"));
}

/// A quit that never came through `finish` — Cmd+Q on macOS, which winit
/// turns into `exiting` alone — still writes the cwd file, as closing the
/// window would have; one that did come through it is not written twice,
/// and a `Q` that asked for no cwd file gets none (M2.26).
#[test]
fn an_exit_without_a_close_still_writes_the_cwd_file() {
    let mut app = Fixture::new("exit-cwd", &["a.txt"]);
    let out = app.files.parent().expect("sandbox").join("cwd");
    app.cwd_file = Some(out.clone());
    let cwd = app.tab().cwd.path().to_path_buf();
    assert!(cwd.ends_with("files"), "{}", cwd.display());
    app.tear_down();
    let written = std::fs::read_to_string(&out).expect("the cwd file");
    assert_eq!(PathBuf::from(written), cwd);

    let mut quiet = Fixture::new("exit-silent", &["a.txt"]);
    let out = quiet.files.parent().expect("sandbox").join("cwd");
    quiet.cwd_file = Some(out.clone());
    quiet.quit = Some(Quit::Silent);
    quiet.wrap_up();
    quiet.quit = None;
    quiet.tear_down();
    assert!(
        !out.exists(),
        "Q wrote nothing, and the exit did not either"
    );
}

/// **The view scale is the tab's.** `=` in one tab moves that tab and
/// leaves the other where it was, and a tab keeps its step when it
/// changes directory. No frame is drawn while a tab is a grid, so the
/// fixture's thumbnail workers are never started.
#[test]
fn a_step_of_the_ladder_moves_only_the_tab_it_was_pressed_in() {
    let mut app = Fixture::new("scale-tabs", &["a.txt", "b.txt"]);
    let now = Instant::now();
    assert_eq!(app.scale_of(), ViewScale::Compact, "the config's step");

    app.run(Command::TabCreate, 10, now);
    assert_eq!(app.tabs.len(), 2);
    assert_eq!(app.tabs.active_index(), 1, "the new tab is on screen");
    app.run(Command::ViewScaleUp, 10, now);
    assert_eq!(app.scale_of(), ViewScale::Comfortable);
    assert_eq!(toast_text(&app), Some("Comfortable rows"));
    app.run(Command::ViewScaleUp, 10, now);
    assert_eq!(app.scale_of(), ViewScale::Roomy);

    app.run(Command::TabSwitch(0), 10, now);
    assert_eq!(app.scale_of(), ViewScale::Compact, "the first tab moved");
    assert!(!app.is_grid());
    app.run(Command::ViewScaleDown, 10, now);
    assert_eq!(app.scale_of(), ViewScale::Compact, "the bottom holds");

    app.run(Command::TabSwitch(1), 10, now);
    assert_eq!(app.scale_of(), ViewScale::Roomy, "the second tab kept it");

    // Into a folder and back out: the step goes with the tab, whichever
    // directory it is showing. The folder is inside the sandbox, so the
    // watcher and the scans stay in it too.
    let sub = app.files.join("sub");
    std::fs::create_dir(&sub).expect("make the subfolder");
    app.navigate(sub.clone(), now);
    assert_eq!(app.cwd(), sub);
    assert_eq!(app.scale_of(), ViewScale::Roomy, "navigating reset it");
    let files = app.files.clone();
    app.navigate(files, now);
    assert_eq!(app.scale_of(), ViewScale::Roomy);

    // And into the grid, at the top, which is this tab's alone too.
    app.run(Command::ViewScaleUp, 10, now);
    assert!(app.is_grid());
    assert_eq!(toast_text(&app), Some("Grid view"));
    app.run(Command::TabSwitch(0), 10, now);
    assert!(!app.is_grid(), "the grid leaked into the other tab");
}

/// Every new tab starts at `[mgr] view_scale`, not at the step of the tab
/// it was opened from.
#[test]
fn a_new_tab_starts_at_the_config_step() {
    let root = std::env::temp_dir().join(format!("df-scale-config-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let _sandbox = Sandbox(root.clone());
    let files = root.join("files");
    std::fs::create_dir_all(&files).expect("make the fixture directory");
    let mut config = Config::default();
    config.mgr.view_scale = ViewScale::Comfortable;
    let mut app = App::for_test(config, files, root.join("state").join("state"));
    let now = Instant::now();

    assert_eq!(app.scale_of(), ViewScale::Comfortable, "the first tab");
    app.run(Command::ViewScaleUp, 10, now);
    assert_eq!(app.scale_of(), ViewScale::Roomy);

    app.run(Command::TabCreate, 10, now);
    assert_eq!(app.tabs.active_index(), 1);
    assert_eq!(app.scale_of(), ViewScale::Comfortable, "the config's step");
    assert_eq!(app.tab().list_scale, ViewScale::Comfortable);
    assert!(app.thumbs.is_none());
}

/// `Ctrl+g` goes between the grid and the list step this tab was last at,
/// whether the grid was reached by `Ctrl+g` or by `=`, and `-` out of the
/// grid lands on the largest list step, which is then the one remembered.
#[test]
fn the_grid_toggle_returns_to_the_tab_s_last_list_step() {
    let mut app = Fixture::new("scale-toggle", &["a.txt"]);
    let now = Instant::now();

    app.run(Command::ViewScaleUp, 10, now);
    assert_eq!(app.scale_of(), ViewScale::Comfortable);
    app.run(Command::ToggleView, 10, now);
    assert!(app.is_grid());
    assert_eq!(toast_text(&app), Some("Grid view"));
    app.run(Command::ToggleView, 10, now);
    assert_eq!(app.scale_of(), ViewScale::Comfortable, "not a default");
    assert_eq!(toast_text(&app), Some("List view"));

    app.run(Command::ViewScaleUp, 10, now);
    app.run(Command::ViewScaleUp, 10, now);
    assert!(app.is_grid(), "`=` climbs into the grid");
    app.run(Command::ToggleView, 10, now);
    assert_eq!(app.scale_of(), ViewScale::Roomy, "the step `=` left from");

    app.run(Command::ToggleView, 10, now);
    app.run(Command::ViewScaleDown, 10, now);
    assert_eq!(app.scale_of(), ViewScale::Roomy);
    app.run(Command::ViewScaleDown, 10, now);
    assert_eq!(app.scale_of(), ViewScale::Comfortable);
    app.run(Command::ToggleView, 10, now);
    app.run(Command::ToggleView, 10, now);
    assert_eq!(app.scale_of(), ViewScale::Comfortable);

    // A step names itself outright through the same door, and remembers
    // its list step the same way.
    app.set_scale(ViewScale::Compact, now);
    app.run(Command::ToggleView, 10, now);
    app.run(Command::ToggleView, 10, now);
    assert_eq!(app.scale_of(), ViewScale::Compact);
}

/// Nothing about the view scale reaches the state file: stepping and
/// toggling leave the store clean, so no write is armed for it.
#[test]
fn the_view_scale_is_not_written_to_the_state_file() {
    let mut app = Fixture::new("scale-state", &["a.txt"]);
    let now = Instant::now();
    app.run(Command::ViewScaleUp, 10, now);
    app.run(Command::ToggleView, 10, now);
    app.run(Command::ToggleView, 10, now);
    assert!(!app.state.is_dirty());
    assert!(app.state.is_empty());
    assert_eq!(app.state_due.deadline(now), None, "a write was armed");
}

/// **The rule**: a click outside an open prompt closes it *and* lands.
/// `Go to:` is cancelled, so the path typed into it goes nowhere, and the
/// row the click was aimed at gets the cursor in the same frame, with the
/// keyboard back in the list. A press on the prompt's own row does
/// neither.
#[test]
fn a_click_on_a_row_closes_the_path_prompt_and_moves_the_cursor_there() {
    let mut app = Fixture::new("path", &["a.txt", "b.txt", "c.txt", "d.txt"]);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());

    // `Ctrl+l`'s command, the way the key reaches it.
    app.run(Command::GotoPath, 10, Instant::now());
    let opened = app.prompt.as_ref().map(|p| (p.kind, p.query().to_string()));
    let here = app.files.to_string_lossy().into_owned();
    assert_eq!(opened, Some((PromptKind::Path, here)), "seeded with here");
    assert!(app.context.contains(Context::Input));
    // Somewhere `Enter` would go: the root, typed over the whole path.
    app.prompt_text("/");
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(app.tab().cwd.dir.cursor(), 0);

    // The prompt's own row, both the field and the title before it: the
    // prompt stays, and nothing behind it moves.
    let row = layout_of(&app).path;
    for at in [row.center(), row.left_center() + egui::vec2(12.0, 0.0)] {
        click_at(&mut app, &ctx, at);
        assert!(app.prompt.is_some(), "a press on the prompt closed it");
    }
    // Nor does the wheel over the list: scrolling is not leaving.
    let over_list = row_centre(&app, 1);
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -1.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(over_list), wheel],
    );
    assert!(app.prompt.is_some(), "the wheel closed the prompt");

    let at = row_centre(&app, 2);
    click_at(&mut app, &ctx, at);
    assert!(app.prompt.is_none(), "the prompt is still open");
    let hovered = app.tab().cwd.dir.cursor_entry().map(|e| e.name.clone());
    assert_eq!(hovered.as_deref(), Some("c.txt"), "the click did not land");
    assert_eq!(app.cwd(), app.files, "a cancelled Go to: went somewhere");
    assert!(
        !app.context.contains(Context::Input),
        "the keyboard is still in the prompt"
    );
}

/// A live prompt is *committed* by a click away: the filter the listing is
/// already showing stays applied, exactly as `Enter` leaves it, and the
/// click lands on the narrowed rows it was aimed at.
#[test]
fn a_click_away_from_the_filter_keeps_the_filter() {
    let names = ["apple.txt", "apricot.txt", "banana.txt", "cherry.txt"];
    let mut app = Fixture::new("filter", &names);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());

    app.run(Command::Filter, 10, Instant::now());
    app.prompt_text("ap");
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(app.tab().cwd.dir.len(), 2, "the filter is live");

    let at = row_centre(&app, 1);
    click_at(&mut app, &ctx, at);
    assert!(app.prompt.is_none(), "the prompt is still open");
    assert_eq!(app.tab().cwd.dir.filter(), "ap", "the filter was undone");
    assert_eq!(app.tab().cwd.dir.len(), 2);
    let hovered = app.tab().cwd.dir.cursor_entry().map(|e| e.name.clone());
    assert_eq!(
        hovered.as_deref(),
        Some("apricot.txt"),
        "the click did not land"
    );
}

/// What the open prompt says beside its query this frame.
fn prompt_hint(app: &mut App) -> Option<&'static str> {
    app.sync_prompt_hint();
    app.prompt.as_ref().and_then(|prompt| prompt.hint)
}

/// `Enter` on a filter that has hidden every row: the filter goes, the
/// prompt goes, and the search panel opens in names mode on the same
/// letters — caret at the end, debounce armed, so fd starts on its own.
#[test]
fn enter_on_a_filter_that_matches_nothing_searches_everywhere() {
    let names = ["apple.txt", "banana.txt"];
    let mut app = Fixture::new("filter-hands-off", &names);
    let now = Instant::now();

    app.run(Command::Filter, 10, now);
    app.prompt_text("zebra");
    assert_eq!(app.tab().cwd.dir.len(), 0, "the filter is live");
    assert_eq!(
        prompt_hint(&mut app),
        Some("No matches here · Enter searches everywhere")
    );

    app.prompt_key(Chord::plain(Key::Enter), now);
    assert!(app.prompt.is_none(), "the prompt is still open");
    assert_eq!(app.tab().cwd.dir.filter(), "", "the filter stayed on");
    assert_eq!(app.tab().cwd.dir.len(), 2, "the folder is not back");
    let search = app.search.as_ref().expect("the search panel opened");
    assert_eq!(search.mode, search::Mode::Names);
    assert_eq!(search.query(), "zebra");
    assert_eq!(
        search.buffer.cursor_byte(),
        "zebra".len(),
        "caret at the end"
    );
    assert_eq!(search.root, app.files, "it searches from here");
    assert_eq!(
        search.deadline(now),
        Some(search::DEBOUNCE),
        "armed, so fd starts without another key"
    );
    assert!(
        !app.context.contains(Context::Input),
        "the keyboard is still in the prompt"
    );
    assert!(
        app.context.contains(Context::Pick),
        "the panel has the keys"
    );
}

/// While anything still matches, `Enter` commits the filter exactly as it
/// always has, and the prompt has no hint to show.
#[test]
fn enter_on_a_filter_with_matches_commits_it() {
    let names = ["apple.txt", "apricot.txt", "banana.txt"];
    let mut app = Fixture::new("filter-commits", &names);
    let now = Instant::now();

    app.run(Command::Filter, 10, now);
    app.prompt_text("zeb");
    assert_eq!(prompt_hint(&mut app), Some(RanOut::Search.hint()));
    // Backspacing into a match takes the hint straight down.
    app.prompt_key(Chord::plain(Key::Backspace), now);
    app.prompt_key(Chord::plain(Key::Backspace), now);
    app.prompt_key(Chord::plain(Key::Backspace), now);
    app.prompt_text("ap");
    assert_eq!(app.tab().cwd.dir.len(), 2);
    assert_eq!(prompt_hint(&mut app), None);

    app.prompt_key(Chord::plain(Key::Enter), now);
    assert!(app.prompt.is_none());
    assert!(
        app.search.is_none(),
        "a filter that matched opened a search"
    );
    assert_eq!(app.tab().cwd.dir.filter(), "ap", "the filter was undone");
    assert_eq!(app.tab().cwd.dir.len(), 2);
}

/// An empty filter is not one that ran out, even in a folder with nothing
/// in it: `Enter` closes the prompt as it always has.
#[test]
fn enter_on_an_empty_filter_commits_even_in_an_empty_folder() {
    let mut app = Fixture::new("filter-empty", &[]);
    let now = Instant::now();
    app.run(Command::Filter, 10, now);
    assert_eq!(app.tab().cwd.dir.len(), 0);
    assert_eq!(prompt_hint(&mut app), None);
    app.prompt_key(Chord::plain(Key::Enter), now);
    assert!(app.prompt.is_none());
    assert!(app.search.is_none());
}

/// Where the search panel cannot go — the trash here, and an archive or a
/// remote service by the same gate — a filter that runs out says so, and
/// `Enter` commits it as always, because there is nowhere else to look.
#[test]
fn where_search_is_refused_a_spent_filter_commits() {
    let names = ["apple.txt", "banana.txt"];
    let mut app = Fixture::new("filter-refused", &names);
    let now = Instant::now();
    let origin = app.files.clone();
    app.tabs.active_mut().trash = Some(crate::trashview::View {
        items: Vec::new(),
        origin,
    });
    assert!(app.refusal(Command::SearchName).is_some());

    app.run(Command::Filter, 10, now);
    app.prompt_text("zebra");
    assert_eq!(app.tab().cwd.dir.len(), 0);
    assert_eq!(prompt_hint(&mut app), Some("No matches here"));

    app.prompt_key(Chord::plain(Key::Enter), now);
    assert!(app.prompt.is_none());
    assert!(app.search.is_none(), "the search opened in the trash");
    assert_eq!(app.tab().cwd.dir.filter(), "zebra", "the filter was undone");
}

/// Only `Enter` hands a spent filter on. A click elsewhere commits the
/// prompt too, but that is the hand going somewhere else, and a panel
/// opening under it would be an answer to nothing it asked.
#[test]
fn a_click_away_from_a_spent_filter_does_not_search() {
    let names = ["apple.txt", "banana.txt"];
    let mut app = Fixture::new("filter-click-spent", &names);
    let now = Instant::now();
    app.run(Command::Filter, 10, now);
    app.prompt_text("zebra");
    app.resolve_prompt_for_click(now);
    assert!(app.prompt.is_none());
    assert!(app.search.is_none(), "a click opened the search");
    assert_eq!(app.tab().cwd.dir.filter(), "zebra");
}

/// `Tab` in the search panel, through the real registry: the query stays,
/// the mode flips, and the list the other mode found goes.
#[test]
fn tab_in_the_search_panel_asks_the_other_tool() {
    let mut app = Fixture::new("search-tab", &["a.txt"]);
    let now = Instant::now();
    app.run(Command::SearchName, 10, now);
    for c in "needle".chars() {
        app.overlay_key(Chord::from_char(c).expect("a letter"), 10, now);
    }
    {
        let search = app.search.as_mut().expect("the panel is open");
        assert_eq!(search.query(), "needle", "the letters went elsewhere");
        search.hits.push(search::Hit {
            path: PathBuf::from("/tmp/needle.txt"),
            relative: "needle.txt".to_string(),
            entry: None,
            line: None,
            text: String::new(),
            span: None,
        });
    }

    app.overlay_key(Chord::plain(Key::Tab), 10, now);
    let search = app.search.as_ref().expect("Tab closed the panel");
    assert_eq!(search.mode, search::Mode::Content);
    assert_eq!(search.query(), "needle");
    assert!(search.hits.is_empty(), "file names under Contents");
    assert!(search.searching(), "the new mode is armed");

    app.overlay_key(Chord::plain(Key::Tab), 10, now);
    assert_eq!(
        app.search.as_ref().map(|s| s.mode),
        Some(search::Mode::Names)
    );

    // `S` opens on contents, as it always has.
    app.close_overlay(now);
    app.run(Command::SearchContent, 10, now);
    assert_eq!(
        app.search.as_ref().map(|s| s.mode),
        Some(search::Mode::Content)
    );
}

/// The pointer's `Tab`: a click on the unlit half of the switch flips the
/// mode, and a click on the lit half does nothing at all.
#[test]
fn a_click_on_the_switch_flips_the_mode() {
    let mut app = Fixture::new("search-switch", &["a.txt"]);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    app.run(Command::SearchName, 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());

    // The switch, where the frame lays it out: at the head of the field,
    // which is at the top left of the panel over the parent column.
    let layout = layout_of(&app);
    let mut halves = None;
    let _ = ctx.run_ui(Default::default(), |ui| {
        let geometry = overlay::search_geometry(
            ui.painter(),
            layout.parent.left(),
            layout.list.right(),
            layout.parent.top(),
            screen().bottom() - ui::GAP * 2.0,
            search::Mode::Names,
            0,
        );
        halves = Some(geometry.switch);
    });
    let [names, contents] = halves.expect("laid out");

    click_at(&mut app, &ctx, contents.center());
    assert_eq!(
        app.search.as_ref().map(|s| s.mode),
        Some(search::Mode::Content),
        "the click did not switch"
    );
    // Now lit, and therefore inert: no switch, and no splash either — a
    // ripple on a press that changed nothing would claim it had acted.
    let splashes = |app: &App| {
        app.ripples
            .splashes(Control::SearchContents, Instant::now())
            .count()
    };
    let before = splashes(&app);
    assert!(before > 0, "the switching press left no ripple");
    click_at(&mut app, &ctx, contents.center());
    assert_eq!(
        app.search.as_ref().map(|s| s.mode),
        Some(search::Mode::Content),
        "the lit half switched to something"
    );
    assert!(splashes(&app) <= before, "the lit half rippled");
    click_at(&mut app, &ctx, names.center());
    assert_eq!(
        app.search.as_ref().map(|s| s.mode),
        Some(search::Mode::Names)
    );
}

/// The rename card floats over the cursor's row and over the edges of the
/// rows either side. A press on it is a press on the prompt, so it neither
/// closes the rename nor reaches the row underneath, even where that row
/// is not the one being renamed; a press on a row clear of the card
/// cancels the rename (nothing is renamed) and moves the cursor there.
#[test]
fn the_rename_card_keeps_its_press_and_a_row_beyond_it_cancels() {
    let names = [
        "a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt", "g.txt",
    ];
    let mut app = Fixture::new("rename", &names);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());

    app.dir().set_cursor(3);
    app.run(Command::Rename, 10, Instant::now());
    assert_eq!(
        app.prompt.as_ref().map(|p| p.kind),
        Some(PromptKind::Rename)
    );
    app.prompt_text("renamed");
    // One frame so the card is drawn where the next press can find it.
    run_frame(&mut app, &ctx, Vec::new());

    // Where the card hangs over the next row down: the row is under the
    // pointer, but the card is in front of it.
    let card = chrome::prompt_rect(screen(), app.cursor_rect);
    let overlap = card.intersect(row_rect(&app, 4));
    assert!(overlap.height() > 0.0, "the card covers none of row 4");
    click_at(&mut app, &ctx, overlap.center());
    assert!(app.prompt.is_some(), "a press on the card closed it");
    assert_eq!(app.tab().cwd.dir.cursor(), 3, "the press reached row 4");

    let at = row_centre(&app, 6);
    assert!(!card.contains(at), "row 6 is under the card");
    click_at(&mut app, &ctx, at);
    assert!(app.prompt.is_none(), "the prompt is still open");
    assert_eq!(app.tab().cwd.dir.cursor(), 6, "the click did not land");
    for name in names {
        assert!(app.files.join(name).exists(), "{name} was renamed");
    }
}

// ── The app menu, through real frames ───────────────────────────────────

/// A key, the way the window reports one: queued, and routed by the next
/// frame.
fn press_key(app: &mut App, ctx: &egui::Context, key: Key) {
    app.pending_keys.push(Typed::Key(Press {
        repeat: false,
        chord: Some(Chord::plain(key)),
        text: None,
    }));
    run_frame(app, ctx, Vec::new());
}

/// Which menu is up and taking input — a fading one is only pixels.
fn live_menu(app: &App) -> Option<menu::Kind> {
    app.menu.as_ref().filter(|m| m.live()).map(|m| m.kind)
}

/// Where the open menu is, by the layout the frame uses.
fn menu_geometry(app: &App, ctx: &egui::Context) -> menu::Geometry {
    let mut out = None;
    let _ = ctx.run_ui(Default::default(), |ui| {
        let menu = app.menu.as_ref().expect("a menu is up");
        out = Some(menu::geometry(screen(), menu, ui.painter()));
    });
    out.expect("measured")
}

fn row_labelled(app: &App, label: &str) -> usize {
    let menu = app.menu.as_ref().expect("a menu is up");
    menu.items
        .iter()
        .position(|item| item.label == label)
        .unwrap_or_else(|| panic!("no {label:?} row"))
}

/// The button drops the app menu out of its own corner, stays down while
/// the menu is out, and a second press on it is spent putting the menu
/// away — not opening it again.
#[test]
fn the_menu_button_opens_the_app_menu_under_itself_and_puts_it_away() {
    let mut app = Fixture::new("menu-button", &["a.txt", "b.txt"]);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());

    let button = chrome::menu_button_rect(layout_of(&app).path);
    assert!(layout_of(&app).path.contains(button.center()));
    if !crate::platform::menubar::MENU_BUTTON {
        // The app menu is the menu bar's (macOS, M2.37): there is no
        // button, and the row's corner is the path's.
        click_at(&mut app, &ctx, button.center());
        assert_ne!(live_menu(&app), Some(menu::Kind::App));
        return;
    }
    click_at(&mut app, &ctx, button.center());
    assert_eq!(live_menu(&app), Some(menu::Kind::App));
    assert_eq!(
        app.menu.as_ref().map(|m| m.anchor),
        Some(menu::Anchor::Below(button))
    );
    let g = menu_geometry(&app, &ctx);
    assert_eq!(g.card.left(), button.left(), "hung from the button's edge");
    assert!(
        (g.card.top() - (button.bottom() + 4.0)).abs() < 1e-3,
        "{:?} under {button:?}",
        g.card
    );
    // Held down while it is out, with the pointer gone from it.
    let away = g.rows[0].center();
    run_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(away)]);
    assert_eq!(app.hovers.press(Control::MenuButton), 1.0);

    click_at(&mut app, &ctx, button.center());
    assert_eq!(live_menu(&app), None, "the second press opened it again");
    // …and it springs back rather than staying down.
    run_frame(&mut app, &ctx, Vec::new());
    assert!(app.hovers.press(Control::MenuButton) < 1.0);
}

/// `F10` opens it and puts it away; over the right-click menu it swaps
/// one for the other, so there is only ever one menu; `Esc` closes it.
#[test]
fn f10_toggles_the_app_menu_and_there_is_one_menu_at_a_time() {
    let mut app = Fixture::new("menu-f10", &["a.txt", "b.txt"]);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());

    press_key(&mut app, &ctx, Key::F(10));
    assert_eq!(live_menu(&app), Some(menu::Kind::App));
    let button = chrome::menu_button_rect(layout_of(&app).path);
    assert_eq!(
        app.menu.as_ref().map(|m| m.anchor),
        Some(menu::Anchor::Below(button)),
        "the key hangs it where the click would"
    );
    press_key(&mut app, &ctx, Key::F(10));
    assert_eq!(live_menu(&app), None);

    // A right click on a row: the context menu.
    let at = row_centre(&app, 1);
    let secondary = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(at), secondary(true)],
    );
    run_frame(&mut app, &ctx, vec![secondary(false)]);
    assert_eq!(live_menu(&app), Some(menu::Kind::Context));

    press_key(&mut app, &ctx, Key::F(10));
    assert_eq!(live_menu(&app), Some(menu::Kind::App), "swapped");
    press_key(&mut app, &ctx, Key::Escape);
    assert_eq!(live_menu(&app), None);
}

/// The menu bar's rows (macOS, M2.37) are the app menu's, greys and all;
/// while a prompt has the keyboard, where the ☰ menu cannot be opened,
/// every one of them is grey, and they come back when it goes.
#[test]
fn the_menu_bars_rows_are_the_app_menus_and_grey_under_a_prompt() {
    fn shape(items: &[menu::Item]) -> Vec<(String, bool)> {
        items
            .iter()
            .map(|item| (item.label.clone(), item.enabled))
            .collect()
    }
    fn any_live(items: &[menu::Item]) -> bool {
        items
            .iter()
            .any(|item| item.enabled || item.submenu.as_deref().is_some_and(any_live))
    }
    let mut app = Fixture::new("menu-bar", &["a.txt", "b.txt"]);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(shape(&app.menu_bar_items()), shape(&app.app_menu_items()));
    assert!(any_live(&app.menu_bar_items()));

    press_key(&mut app, &ctx, Key::Char('/'));
    assert!(app.prompt.is_some(), "`/` opens the find prompt");
    assert!(!any_live(&app.menu_bar_items()));

    press_key(&mut app, &ctx, Key::Escape);
    assert!(app.prompt.is_none());
    assert_eq!(shape(&app.menu_bar_items()), shape(&app.app_menu_items()));
}

/// A secondary click at `at`, down on one frame and up on the next.
fn right_click_at(app: &mut App, ctx: &egui::Context, at: egui::Pos2) {
    let secondary = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(
        app,
        ctx,
        vec![egui::Event::PointerMoved(at), secondary(true)],
    );
    run_frame(app, ctx, vec![secondary(false)]);
}

/// A right click on the list's empty space is about the folder: its menu
/// starts with New folder…, greys Paste with nothing to paste, and leaves
/// the cursor where the keyboard put it. A right click on a row is still
/// about the row: Open first, and the row under the cursor.
#[test]
fn a_right_click_below_the_rows_opens_the_folder_menu() {
    let mut app = Fixture::new("menu-folder", &["a.txt", "b.txt", "c.txt"]);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    app.dir().set_cursor(2);
    assert!(app.clipboard.is_empty());
    // Nothing on the desktop's clipboard either.
    app.clipboard_offered(Vec::new());

    let below = row_rect(&app, 2).center_bottom() + egui::vec2(0.0, 40.0);
    assert!(layout_of(&app).list.contains(below), "no empty space below");
    right_click_at(&mut app, &ctx, below);
    assert_eq!(live_menu(&app), Some(menu::Kind::Context));
    let items = &app.menu.as_ref().expect("up").items;
    assert_eq!(items[0].label, "New folder…");
    assert_eq!(items[0].action, menu::Action::Run(Command::NewFolder));
    let paste = items.iter().find(|i| i.label == "Paste").expect("Paste");
    assert!(!paste.enabled, "Paste is live with nothing to paste");
    assert_eq!(app.tab().cwd.dir.cursor(), 2, "the cursor moved");

    press_key(&mut app, &ctx, Key::Escape);
    assert_eq!(live_menu(&app), None);
    let row = row_centre(&app, 0);
    right_click_at(&mut app, &ctx, row);
    assert_eq!(live_menu(&app), Some(menu::Kind::Context));
    let items = &app.menu.as_ref().expect("up").items;
    assert_eq!(items[0].label, "Open");
    assert_eq!(items[0].action, menu::Action::Open);
    assert_eq!(app.tab().cwd.dir.cursor(), 0, "the row is the cursor");
}

/// New folder… asks for a name and nothing else: no `/` to know about,
/// and one typed anyway is no trouble.
#[test]
fn new_folder_makes_a_folder_of_any_name() {
    let mut app = Fixture::new("menu-new-folder", &["a.txt"]);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    app.run(Command::NewFolder, 10, Instant::now());
    let prompt = app.prompt.as_ref().expect("a prompt");
    assert_eq!(prompt.kind, PromptKind::NewFolder);
    assert_eq!(prompt.buffer.text(), "");

    app.prompt_text("docs");
    press_key(&mut app, &ctx, Key::Enter);
    assert!(app.prompt.is_none(), "the prompt is still open");
    assert!(app.files.join("docs").is_dir(), "no folder was made");
}

/// The trash is not a folder anything is made in: a right click on its
/// empty space opens the trash's own menu, Empty trash and all, and
/// leaves the cursor where it was.
#[test]
fn a_right_click_below_the_trash_rows_opens_the_trash_menu() {
    let mut app = Fixture::new("menu-trash-space", &["a.txt"]);
    let ctx = egui::Context::default();
    let now = Instant::now();
    let item = |name: &str| df_core::ops::TrashedItem {
        trash_root: app.files.join("Trash"),
        name: std::ffi::OsString::from(name),
        original: app.files.join(name),
        deleted_at: "2026-08-30T09:15:00".to_string(),
    };
    let view = crate::trashview::View {
        items: vec![item("old.txt"), item("older.txt")],
        origin: app.files.clone(),
    };
    let (mgr, sort) = (app.mgr.clone(), app.sort());
    app.tabs.active_mut().show_trash(view, &mgr, sort, now);
    run_frame(&mut app, &ctx, Vec::new());
    app.dir().set_cursor(1);

    let below = row_rect(&app, 1).center_bottom() + egui::vec2(0.0, 40.0);
    assert!(layout_of(&app).list.contains(below), "no empty space below");
    right_click_at(&mut app, &ctx, below);
    assert_eq!(live_menu(&app), Some(menu::Kind::Context));
    let items = &app.menu.as_ref().expect("up").items;
    assert_eq!(items[0].action, menu::Action::Restore);
    let empty = items.last().expect("rows");
    assert_eq!(empty.action, menu::Action::EmptyTrash);
    assert!(empty.enabled, "there are two items to empty");
    assert!(
        items
            .iter()
            .all(|i| i.action != menu::Action::Run(Command::NewFolder)),
        "the folder menu opened in the trash"
    );
    assert_eq!(app.tab().cwd.dir.cursor(), 1, "the cursor moved");
}

/// A linemode key inside "what's big" leaves the mode and then shows its
/// column. The mode owns the right-hand column, so an `m s` that only
/// changed the setting behind it changed nothing on screen, and the key
/// looked broken until `m u` had been pressed to get out first.
#[test]
fn a_linemode_command_leaves_the_usage_mode() {
    let mut app = Fixture::with_folders("usage-linemode", &["a.txt"], &["sub"]);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    // Away from size, so the assertion below is about the command and not
    // about a default that already said so.
    app.run(Command::LinemodeMtime, 10, Instant::now());
    let before = (app.mgr.sort_by, app.mgr.sort_reverse);

    app.run(Command::DiskUsage, 10, Instant::now());
    assert!(app.usage.is_some(), "the mode is on");
    assert_eq!(
        (app.mgr.sort_by, app.mgr.sort_reverse),
        (SortBy::Size, false),
        "biggest first: the size sort's own order, not its reverse"
    );

    app.run(Command::LinemodeSize, 10, Instant::now());
    assert!(app.usage.is_none(), "the linemode command left the mode");
    assert_eq!(app.mgr.linemode, LineMode::Size);
    assert_eq!(
        (app.mgr.sort_by, app.mgr.sort_reverse),
        before,
        "leaving put the old sort back, as `m u` would have"
    );
}

/// The rows are the app's state as it opens: the ticks are the view and
/// the sort on screen, the greys are what cannot act, the keys are the
/// registry's, and a picker session's last row cancels the dialog.
#[test]
fn the_app_menu_reads_the_state_it_opens_on() {
    let mut app = Fixture::new("menu-state", &["a.txt", "b.txt"]);
    let ctx = egui::Context::default();
    app.clipboard_offered(Vec::new());
    run_frame(&mut app, &ctx, Vec::new());
    // `, S` switches the linemode to size, so the linemode comes after.
    app.run(Command::SortSizeReverse, 10, Instant::now());
    app.run(Command::LinemodeMtime, 10, Instant::now());
    app.run(Command::AppMenu, 10, Instant::now());
    assert_eq!(live_menu(&app), Some(menu::Kind::App));

    let menu = app.menu.as_ref().expect("up");
    let ticked = |label: &str| -> Vec<String> {
        let parent = menu
            .items
            .iter()
            .find(|i| i.label == label)
            .expect("a parent");
        parent
            .submenu
            .as_ref()
            .expect("a list")
            .iter()
            .filter(|i| i.checked == Some(true))
            .map(|i| i.label.clone())
            .collect()
    };
    assert_eq!(
        ticked("View"),
        vec![
            "Compact",
            "Modified",
            "Sidebar",
            // The fixture's window is the one with the parent beside it.
            "Parent folder in sidebar",
            "Preview pane"
        ]
    );
    assert_eq!(ticked("Sort"), vec!["Size", "Reverse"]);
    // On the top level or in a list a parent flies out: Edit's Paste,
    // Go's "Go to path…".
    let row = |label: &str| {
        menu.items
            .iter()
            .flat_map(|i| std::iter::once(i).chain(i.submenu.iter().flatten()))
            .find(|i| i.label == label)
            .unwrap_or_else(|| panic!("no {label:?} row"))
    };
    assert!(!row("Paste").enabled, "nothing is yanked");
    assert!(row("Copy").enabled && row("Rename").enabled);
    assert!(row("Go to path…").enabled, "a local folder");
    assert_eq!(
        row("New tab").keys,
        app.keymap.binding_label(Command::TabCreate).expect("bound")
    );
    assert_eq!(menu.items.last().map(|i| i.label.as_str()), Some("Quit"));

    app.close_menu(Instant::now());
    app.chooser = Some(crate::cli::Chooser {
        multiple: false,
        directory: false,
        save: false,
        ..crate::cli::Chooser::new(app.files.join("chosen"))
    });
    app.run(Command::AppMenu, 10, Instant::now());
    let menu = app.menu.as_ref().expect("up");
    assert_eq!(menu.items.last().map(|i| i.label.as_str()), Some("Cancel"));
}

/// A row does what its key does: hovering "Edit" flies its list out and a
/// click on "Select all" in it selects all; hovering "View" flies its
/// list out, and a radio in it goes straight to that step of the ladder.
/// The menu is gone before the command runs.
#[test]
fn an_app_menu_row_runs_its_command() {
    let names = ["a.txt", "b.txt", "c.txt"];
    let mut app = Fixture::new("menu-run", &names);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());

    app.run(Command::AppMenu, 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    let edit = row_labelled(&app, "Edit");
    let at = menu_geometry(&app, &ctx).rows[edit].center();
    run_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
    assert_eq!(app.menu.as_ref().and_then(|m| m.submenu), Some(edit));
    let select_all = app
        .menu
        .as_ref()
        .and_then(|m| m.sub_items())
        .and_then(|rows| rows.iter().position(|i| i.label == "Select all"))
        .expect("a Select all row");
    let g = menu_geometry(&app, &ctx);
    let at = g.sub.as_ref().expect("the Edit list is out").1[select_all].center();
    click_at(&mut app, &ctx, at);
    assert_eq!(live_menu(&app), None);
    assert_eq!(app.tab().cwd.dir.selected_count(), names.len());

    app.run(Command::AppMenu, 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    let view = row_labelled(&app, "View");
    let at = menu_geometry(&app, &ctx).rows[view].center();
    run_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
    assert_eq!(app.menu.as_ref().and_then(|m| m.submenu), Some(view));
    let roomy = app
        .menu
        .as_ref()
        .and_then(|m| m.sub_items())
        .and_then(|rows| rows.iter().position(|i| i.label == "Roomy"))
        .expect("a Roomy row");
    let g = menu_geometry(&app, &ctx);
    let at = g.sub.as_ref().expect("the View list is out").1[roomy].center();
    click_at(&mut app, &ctx, at);
    assert_eq!(live_menu(&app), None);
    assert_eq!(app.scale_here(), ViewScale::Roomy);
}

/// The menu's arrows park the pointer's hover: with the pointer resting
/// on row 4, two `↓` put the keyboard on row 6, and it stays there on the
/// frame after — the row under the pointer neither takes the cursor back
/// nor stays lit, and the compositor sending the same position again is
/// not the hand moving. The park is that menu's: one opened after it
/// under the same resting pointer answers the pointer at once. The first
/// real movement gives the cursor back to the pointer.
#[test]
fn the_menus_arrows_park_the_row_under_a_resting_pointer() {
    let mut app = Fixture::new("menu-park", &["a.txt", "b.txt", "c.txt"]);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    app.run(Command::Yank, 10, Instant::now());
    assert!(!app.clipboard.is_empty(), "nothing was yanked");
    let below = row_rect(&app, 2).center_bottom() + egui::vec2(0.0, 40.0);
    right_click_at(&mut app, &ctx, below);
    assert_eq!(live_menu(&app), Some(menu::Kind::Context));
    let menu = app.menu.as_ref().expect("up");
    let rows: Vec<(&str, bool)> = menu.items[..7]
        .iter()
        .map(|i| (i.label.as_str(), i.enabled))
        .collect();
    assert_eq!(
        rows,
        [
            ("New folder…", true),
            ("New file…", true),
            ("Open terminal here", true),
            ("Paste", true),
            ("Sync here…", true),
            ("Select all", true),
            ("View", true),
        ]
    );
    let cursor = |app: &App| app.menu.as_ref().and_then(|m| m.cursor);

    let rest = menu_geometry(&app, &ctx).rows[4].center();
    run_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(rest)]);
    assert_eq!(cursor(&app), Some(4), "the pointer's row");
    assert_eq!(app.hovers.hover(Control::MenuItem(4)), 1.0);

    press_key(&mut app, &ctx, Key::ArrowDown);
    press_key(&mut app, &ctx, Key::ArrowDown);
    assert_eq!(cursor(&app), Some(6), "the keys' row, on their frame");
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(cursor(&app), Some(6), "the resting pointer took it back");
    assert_eq!(
        app.menu.as_ref().and_then(|m| m.submenu),
        None,
        "View flew out without being asked"
    );
    assert!(app.hovers.hover(Control::MenuItem(4)) < 1.0, "row 4 is lit");
    run_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(rest)]);
    assert_eq!(cursor(&app), Some(6), "a re-sent position woke the hover");

    // Put away and opened again where it was, the pointer not moved: the
    // park was the last menu's, and the new one's row under the pointer
    // takes the cursor and lights like any row the pointer rests on.
    press_key(&mut app, &ctx, Key::Escape);
    assert_eq!(live_menu(&app), None);
    app.open_folder_menu(below);
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(live_menu(&app), Some(menu::Kind::Context));
    assert_eq!(cursor(&app), Some(4), "the last menu's park carried over");
    assert_eq!(app.hovers.hover(Control::MenuItem(4)), 1.0);
    press_key(&mut app, &ctx, Key::ArrowDown);
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(cursor(&app), Some(5), "the new menu's arrows park too");

    let moved = menu_geometry(&app, &ctx).rows[1].center();
    run_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(moved)]);
    assert_eq!(cursor(&app), Some(1), "the hand moved and was ignored");
    assert_eq!(app.hovers.hover(Control::MenuItem(1)), 1.0);
}

/// In a window too short for the app menu the card stops a margin short
/// of its edges and scrolls: the wheel over the card scrolls the card's
/// rows and not the list behind it, the bar comes up by a pane's rule —
/// after a scroll or with the pointer on its band, never for the pointer
/// merely being on the card — a press on the band does nothing, and an
/// arrow onto a row out of view brings it in.
#[test]
fn a_menu_too_tall_for_the_window_scrolls_under_the_wheel_and_the_arrows() {
    let names: Vec<String> = (0..80).map(|i| format!("{i:02}.txt")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut app = Fixture::new("menu-scroll", &names);
    let ctx = egui::Context::default();
    let short = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 360.0));
    let frame = |app: &mut App, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(short),
            events,
            focused: true,
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| app.frame(ui));
    };
    let key = |app: &mut App, key: Key| {
        app.pending_keys.push(Typed::Key(Press {
            repeat: false,
            chord: Some(Chord::plain(key)),
            text: None,
        }));
        frame(app, Vec::new());
    };
    let click_on = |app: &mut App, at: egui::Pos2| {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(app, vec![egui::Event::PointerMoved(at), button(true)]);
        frame(app, vec![button(false)]);
    };
    let laid_out = |app: &App| {
        let mut out = None;
        let _ = ctx.run_ui(Default::default(), |ui| {
            let menu = app.menu.as_ref().expect("a menu is up");
            out = Some(menu::geometry(short, menu, ui.painter()));
        });
        out.expect("measured")
    };
    frame(&mut app, Vec::new());
    key(&mut app, Key::F(10));
    assert_eq!(live_menu(&app), Some(menu::Kind::App));
    let g = laid_out(&app);
    assert!(
        g.card.height() <= menu::max_card_height(short) + 1e-3,
        "{:?}",
        g.card
    );
    assert!(g.bar.is_some(), "the menu fits a 360-point window");

    let roll = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -2.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    };
    // The pointer on a row of the card, clear of the bar's band: the
    // card has not scrolled, so there is no bar, however long the
    // pointer stays on the card.
    let on_card = egui::pos2(g.card.right() - 30.0, g.card.center().y);
    // …and a place on the card that is over the list, for the end. How
    // far the card reaches over the list is how wide its keys are
    // written, and a Mac's `⌘n` is narrower than `Ctrl+n` (M2.21).
    let list = layout_of(&app).list;
    let over_list = egui::pos2(
        (list.left().max(g.card.left()) + g.card.right()) / 2.0,
        g.card.center().y,
    );
    assert!(g.card.contains(over_list) && list.contains(over_list));
    assert!(matches!(g.hit(on_card), Some(Control::MenuItem(_))));
    frame(&mut app, vec![egui::Event::PointerMoved(on_card)]);
    frame(&mut app, Vec::new());
    let menu = app.menu.as_ref().expect("still up");
    assert_eq!(app.hovers.hover(Control::Bar(Bar::Menu)), 0.0);
    assert_eq!(menu.bar_alpha(false, &app.hovers, Instant::now()), 0.0);

    // A roll there scrolls the card, and the bar is up for the linger.
    frame(&mut app, vec![roll.clone()]);
    let menu = app.menu.as_ref().expect("still up");
    assert!(menu.live());
    assert!(menu.scroll > 0.0, "the wheel did not scroll the card");
    assert!(menu.scrolled_at.is_some());
    assert_eq!(menu.bar_alpha(false, &app.hovers, Instant::now()), 1.0);
    assert_eq!(app.tab().cwd.first(), 0, "the wheel went through the card");

    // The pointer on the band lights the bar through the hover, as a
    // pane's does; a press on the thumb that does not move scrolls
    // nothing, and closes nothing.
    let g = laid_out(&app);
    let bar = g.bar.expect("still scrolls");
    let cursor = app.menu.as_ref().and_then(|m| m.cursor);
    frame(
        &mut app,
        vec![egui::Event::PointerMoved(bar.thumb.center())],
    );
    assert_eq!(app.hovers.hover(Control::Bar(Bar::Menu)), 1.0);
    let lit = app.menu.as_ref().expect("up");
    assert_eq!(lit.bar_alpha(false, &app.hovers, Instant::now()), 1.0);
    click_on(&mut app, bar.thumb.center());
    let menu = app.menu.as_ref().expect("still up");
    assert!(menu.live(), "a press on the band closed the menu");
    assert_eq!(menu.cursor, cursor, "the band moved the cursor");
    assert!(app
        .ripples
        .splashes(Control::Bar(Bar::Menu), Instant::now())
        .next()
        .is_none());

    // The keyboard, in the menu opened again with the pointer off it: `↑`
    // from nothing lands on the last row, which the card scrolls to show
    // whole; `↓` wraps back to the first, and the card to its top.
    let away = egui::pos2(short.right() - 20.0, short.center().y);
    assert!(!g.card.contains(away));
    frame(&mut app, vec![egui::Event::PointerMoved(away)]);
    key(&mut app, Key::F(10));
    key(&mut app, Key::F(10));
    let menu = app.menu.as_ref().expect("up again");
    assert_eq!((menu.cursor, menu.scroll), (None, 0.0));
    key(&mut app, Key::ArrowUp);
    let menu = app.menu.as_ref().expect("still up");
    let last = menu.items.len() - 1;
    assert_eq!(menu.cursor, Some(last));
    let g = laid_out(&app);
    let shown = menu::view(g.card);
    assert!(
        g.rows[last].top() >= shown.top() - 1e-3 && g.rows[last].bottom() <= shown.bottom() + 1e-3,
        "{:?} is not whole on the card",
        g.rows[last]
    );
    key(&mut app, Key::ArrowDown);
    let menu = app.menu.as_ref().expect("still up");
    assert_eq!((menu.cursor, menu.scroll), (Some(0), 0.0));

    // With the menu gone, the same roll at the same place is the list's:
    // the card was covering the list, not some pane that could not move.
    key(&mut app, Key::Escape);
    assert_eq!(live_menu(&app), None);
    frame(&mut app, vec![egui::Event::PointerMoved(over_list), roll]);
    assert!(app.tab().cwd.first() > 0, "the list did not scroll");
}

/// The View radios go straight to their step, with `-`/`=`'s bookkeeping:
/// the tab records the step, the grid remembers the list step to come
/// back to, and the step you are already at is no change.
#[test]
fn a_view_radio_goes_straight_to_its_step() {
    let mut app = Fixture::new("menu-scale", &["a.txt"]);
    let now = Instant::now();
    assert_eq!(app.scale_here(), ViewScale::Compact);

    app.run(Command::ViewScaleRoomy, 10, now);
    assert_eq!(app.scale_here(), ViewScale::Roomy);
    assert_eq!(app.tab().list_scale, ViewScale::Roomy);

    app.run(Command::ViewScaleGrid, 10, now);
    assert_eq!(app.scale_here(), ViewScale::Grid);
    assert!(app.is_grid());
    assert_eq!(
        app.tab().list_scale,
        ViewScale::Roomy,
        "the step to come back to"
    );

    app.run(Command::ViewScaleComfortable, 10, now);
    assert_eq!(app.scale_here(), ViewScale::Comfortable);
    assert!(!app.is_grid(), "out of the grid");

    app.run(Command::ViewScaleCompact, 10, now);
    assert_eq!(app.scale_here(), ViewScale::Compact);

    // Nowhere to go: nothing said.
    app.toasts.clear();
    app.run(Command::ViewScaleCompact, 10, now);
    assert!(app.toasts.current().is_none());
}

// ── The picker (`--chooser-file` and its switches) ──────────────────────

/// A fixture that is somebody's file dialog: `files` (text) and empty
/// `folders`, opened the way the portal's wrapper opens one. Folders sort
/// first, as the default config has it.
fn picker(
    name: &str,
    files: &[&str],
    folders: &[&str],
    (multiple, directory, save): (bool, bool, bool),
) -> Fixture {
    let mut app = Fixture::with_folders(name, files, folders);
    let out = app.files.join("..").join("out");
    app.chooser = Some(crate::cli::Chooser {
        multiple,
        directory,
        save,
        ..crate::cli::Chooser::new(out)
    });
    app
}

const FILE: (bool, bool, bool) = (false, false, false);
const FILES: (bool, bool, bool) = (true, false, false);
const FOLDER: (bool, bool, bool) = (false, true, false);
const SAVE: (bool, bool, bool) = (false, false, true);

/// Put the cursor on the row called `name`.
fn cursor_to(app: &mut App, name: &str) {
    let at = app
        .tab()
        .cwd
        .dir
        .position_of(name)
        .expect("a row by that name");
    app.dir().set_cursor(at);
}

fn selected(app: &App) -> Vec<String> {
    let dir = &app.tab().cwd.dir;
    let mut names: Vec<String> = dir
        .entries()
        .iter()
        .filter(|entry| dir.is_selected(&entry.name))
        .map(|entry| entry.name.clone())
        .collect();
    names.sort();
    names
}

fn toast(app: &App) -> Option<String> {
    app.toasts.current().map(|toast| toast.message.clone())
}

/// A one-file dialog holds the selection to one row: marking another row
/// moves the mark, Shift-click is a plain click, the three many-row
/// selectors say why they do nothing, and a pick of two — which no gesture
/// in this mode can make — is refused rather than half-delivered.
#[test]
fn a_one_file_dialog_holds_one_mark() {
    let mut app = picker("pick-one", &["a.txt", "b.txt", "c.txt"], &[], FILE);
    let now = Instant::now();
    app.run(Command::ToggleSelect, 10, now);
    assert_eq!(selected(&app), ["a.txt"]);
    // `Space` moved the cursor on to b.txt; marking it moves the mark.
    app.run(Command::ToggleSelect, 10, now);
    assert_eq!(selected(&app), ["b.txt"]);
    // Ctrl-click, on another row and then on the marked one.
    app.toggle_row(2);
    assert_eq!(selected(&app), ["c.txt"]);
    app.toggle_row(2);
    assert!(selected(&app).is_empty(), "a marked row unmarks");
    // Shift-click: the cursor goes there, nothing is marked.
    app.dir().set_cursor(0);
    app.click_range(2);
    assert!(selected(&app).is_empty());
    assert_eq!(app.tab().cwd.dir.cursor(), 2);

    for command in [
        Command::SelectAll,
        Command::InvertSelection,
        Command::VisualMode,
    ] {
        app.toasts.clear();
        app.run(command, 10, now);
        assert!(selected(&app).is_empty(), "{command:?} marked rows");
        assert!(app.visual.is_none(), "{command:?} started a run");
        assert_eq!(
            toast(&app).as_deref(),
            Some("This dialog takes one file"),
            "{command:?}"
        );
    }

    // Two marked behind the dialog's back, and `Enter` refuses them.
    app.toasts.clear();
    app.dir().select_range(0, 1, true);
    app.run(Command::Open, 10, now);
    assert_eq!(app.quit, None, "a one-file dialog was handed two");
    assert_eq!(toast(&app).as_deref(), Some("This dialog takes one file"));
}

/// A dialog that takes several keeps every way of marking them.
#[test]
fn a_many_file_dialog_selects_as_the_browser_does() {
    let mut app = picker("pick-many", &["a.txt", "b.txt", "c.txt"], &[], FILES);
    let now = Instant::now();
    app.run(Command::ToggleSelect, 10, now);
    app.run(Command::ToggleSelect, 10, now);
    assert_eq!(selected(&app), ["a.txt", "b.txt"]);
    app.click_range(2);
    assert_eq!(selected(&app), ["a.txt", "b.txt", "c.txt"]);
    app.dir().clear_selection();
    app.run(Command::SelectAll, 10, now);
    assert_eq!(selected(&app).len(), 3);
    assert!(toast(&app).is_none());

    app.run(Command::Open, 10, now);
    assert_eq!(app.quit, Some(Quit::Chosen));
    let mut chosen = app.chosen.clone();
    chosen.sort();
    let files = app.files.clone();
    assert_eq!(
        chosen,
        ["a.txt", "b.txt", "c.txt"].map(|name| files.join(name))
    );
}

/// A double-click picks the row it landed on — alone, whatever else is
/// selected — and never reaches an opener. On a folder it walks in.
#[test]
fn a_double_click_picks_that_row_alone() {
    let mut app = picker(
        "pick-double",
        &["a.txt", "b.txt", "c.txt"],
        &["docs"],
        FILES,
    );
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    let (a, b) = (
        app.tab().cwd.dir.position_of("a.txt").expect("a.txt"),
        app.tab().cwd.dir.position_of("b.txt").expect("b.txt"),
    );
    app.toggle_row(a);
    app.toggle_row(b);

    let at = row_centre(&app, app.tab().cwd.dir.position_of("c.txt").expect("c.txt"));
    click_at(&mut app, &ctx, at);
    assert_eq!(app.quit, None, "one click picked");
    click_at(&mut app, &ctx, at);
    assert_eq!(app.quit, Some(Quit::Chosen));
    assert_eq!(app.chosen, [app.files.join("c.txt")]);

    let mut app = picker("pick-double-dir", &["a.txt"], &["docs"], FILE);
    run_frame(&mut app, &ctx, Vec::new());
    let at = row_centre(&app, app.tab().cwd.dir.position_of("docs").expect("docs"));
    click_at(&mut app, &ctx, at);
    click_at(&mut app, &ctx, at);
    assert_eq!(app.quit, None, "a folder was picked");
    assert_eq!(
        app.cwd(),
        app.files.join("docs"),
        "the folder was not entered"
    );
}

/// The primary button's word is the dialog's verb, and it is lit only when
/// pressing it would pick something.
#[test]
fn the_pick_button_says_what_it_would_do() {
    let pick = |app: &App| app.pick_button().map(|pick| (pick.label, pick.enabled));

    let mut app = picker("button-file", &["a.txt", "b.txt"], &["docs"], FILE);
    // The cursor opens on the folder, and a file dialog cannot pick that.
    assert_eq!(pick(&app), Some(("Select".to_string(), false)));
    cursor_to(&mut app, "a.txt");
    assert_eq!(pick(&app), Some(("Select".to_string(), true)));
    // A selection lights it wherever the cursor is.
    let a = app.tab().cwd.dir.cursor();
    app.toggle_row(a);
    cursor_to(&mut app, "docs");
    assert_eq!(pick(&app), Some(("Select".to_string(), true)));

    let mut app = picker("button-files", &["a.txt", "b.txt", "c.txt"], &[], FILES);
    app.dir().select_all();
    assert_eq!(pick(&app), Some(("Select 3".to_string(), true)));

    let app = picker("button-folder", &["a.txt"], &["docs"], FOLDER);
    assert_eq!(pick(&app), Some(("Choose folder".to_string(), true)));
    let app = picker("button-save", &["a.txt"], &[], SAVE);
    assert_eq!(pick(&app), Some(("Save".to_string(), true)));

    // …and a file manager has no such button at all.
    let app = Fixture::new("button-none", &["a.txt"]);
    assert_eq!(pick(&app), None);
}

/// A caller's own verb (the portal's `accept_label`) replaces the mode's
/// word, and a multi-file pick still counts its selection.
#[test]
fn the_pick_button_speaks_the_callers_verb() {
    let pick = |app: &App| app.pick_button().map(|pick| pick.label);

    let mut app = picker("verb-files", &["a.txt", "b.txt", "c.txt"], &[], FILES);
    if let Some(chooser) = app.chooser.as_mut() {
        chooser.accept = Some("Upload".to_string());
    }
    cursor_to(&mut app, "a.txt");
    assert_eq!(pick(&app).as_deref(), Some("Upload"));
    app.dir().select_all();
    assert_eq!(pick(&app).as_deref(), Some("Upload 3"));

    let mut app = picker("verb-folder", &[], &["docs"], FOLDER);
    if let Some(chooser) = app.chooser.as_mut() {
        chooser.accept = Some("Save here".to_string());
    }
    assert_eq!(pick(&app).as_deref(), Some("Save here"));
}

/// `Save as:` starts from the name the caller suggested (`current_name`),
/// even when the dialog opened on an existing file, stem selected as ever.
#[test]
fn save_as_starts_from_the_callers_name() {
    let mut app = picker("save-as-name", &["current.txt"], &[], SAVE);
    app.suggested = Some(app.files.join("current.txt"));
    if let Some(chooser) = app.chooser.as_mut() {
        chooser.name = Some("untitled.txt".to_string());
    }
    app.press_pick(Instant::now());
    let prompt = app.prompt.as_ref().expect("Save opened a prompt");
    assert_eq!(prompt.kind, PromptKind::SaveAs);
    assert_eq!(prompt.query(), "untitled.txt");
    assert_eq!(
        prompt.buffer.selection(),
        Some(0..8),
        "the stem is selected"
    );
}

/// A save whose caller suggested a name opens with `Save as:` already up
/// on it, and `Enter` saves under it in the folder on screen; a save with
/// no name to suggest opens on the listing as before.
#[test]
fn a_named_save_opens_on_its_name() {
    let now = Instant::now();
    let mut app = picker("save-greets", &["other.txt"], &[], SAVE);
    if let Some(chooser) = app.chooser.as_mut() {
        chooser.name = Some("report.pdf".to_string());
    }
    app.greet_picker(now);
    let prompt = app.prompt.as_ref().expect("the name is on screen");
    assert_eq!(prompt.kind, PromptKind::SaveAs);
    assert_eq!(prompt.query(), "report.pdf");
    assert_eq!(
        prompt.buffer.selection(),
        Some(0..6),
        "the stem is selected"
    );
    assert_eq!(toast(&app).as_deref(), Some(SAVE_NAMED_GREETING));
    app.submit_prompt("report.pdf".to_string(), now);
    assert_eq!(app.quit, Some(Quit::Chosen));
    assert_eq!(app.chosen, [app.files.join("report.pdf")]);

    let mut app = picker("save-greets-unnamed", &["other.txt"], &[], SAVE);
    app.greet_picker(now);
    assert!(app.prompt.is_none(), "nothing to suggest, nothing opened");
    assert_eq!(
        toast(&app).as_deref(),
        Some(picker_greeting(PickMode::Save))
    );
}

/// Where the frame draws the picker's two buttons, measured the way the
/// frame measures them.
fn picker_buttons(app: &App) -> (egui::Rect, egui::Rect) {
    let measure = egui::Context::default();
    let mut rects = None;
    let _ = measure.run_ui(Default::default(), |ui| {
        let cluster = app.cluster(Instant::now());
        let geom = chrome::cluster_geometry(ui.painter(), layout_of(app).path, &cluster, app.nerd);
        rects = geom.pick.zip(geom.cancel);
    });
    rects.expect("a picker draws its buttons")
}

/// The buttons, clicked: `Select` picks, a dimmed `Select` does nothing,
/// and `Cancel` closes the dialog having written nothing.
#[test]
fn the_picker_buttons_pick_and_cancel() {
    let ctx = egui::Context::default();
    let mut app = picker("click-pick", &["a.txt", "b.txt"], &["docs"], FILE);
    run_frame(&mut app, &ctx, Vec::new());
    // On the folder: dimmed, and a click on it is nothing.
    let (pick, _) = picker_buttons(&app);
    click_at(&mut app, &ctx, pick.center());
    assert_eq!(app.quit, None, "a disabled Select picked");

    cursor_to(&mut app, "b.txt");
    run_frame(&mut app, &ctx, Vec::new());
    let (pick, _) = picker_buttons(&app);
    click_at(&mut app, &ctx, pick.center());
    assert_eq!(app.quit, Some(Quit::Chosen));
    assert_eq!(app.chosen, [app.files.join("b.txt")]);

    let mut app = picker("click-cancel", &["a.txt"], &[], FILE);
    run_frame(&mut app, &ctx, Vec::new());
    let (_, cancel) = picker_buttons(&app);
    click_at(&mut app, &ctx, cancel.center());
    assert_eq!(app.quit, Some(Quit::Silent));
    assert!(app.chosen.is_empty());
}

/// A folder dialog: `Enter` walks into a folder, `Enter` on a file picks
/// the folder it is in, and Choose folder picks the selected folder — or,
/// with none selected, the one on screen.
#[test]
fn a_folder_dialog_picks_folders() {
    let now = Instant::now();
    let mut app = picker("folder-enter", &["a.txt"], &["docs", "music"], FOLDER);
    app.run(Command::Open, 10, now);
    assert_eq!(app.quit, None);
    assert_eq!(
        app.cwd(),
        app.files.join("docs"),
        "Enter on a folder enters it"
    );

    let mut app = picker("folder-file", &["a.txt"], &["docs", "music"], FOLDER);
    cursor_to(&mut app, "a.txt");
    app.run(Command::Open, 10, now);
    assert_eq!(app.quit, Some(Quit::Chosen));
    assert_eq!(
        app.chosen,
        [app.files.clone()],
        "the file's folder, not the file"
    );

    let mut app = picker("folder-selected", &["a.txt"], &["docs", "music"], FOLDER);
    let music = app.tab().cwd.dir.position_of("music").expect("music");
    app.toggle_row(music);
    app.press_pick(now);
    assert_eq!(app.chosen, [app.files.join("music")]);

    let mut app = picker("folder-here", &["a.txt"], &["docs"], FOLDER);
    app.press_pick(now);
    assert_eq!(app.chosen, [app.files.clone()], "nothing selected is here");
}

/// `Esc` climbs its ladder as ever, and only a press with nothing left to
/// dismiss cancels the dialog. A file manager's bottom rung stays a no-op.
#[test]
fn escape_cancels_a_dialog_only_from_the_bottom_rung() {
    let now = Instant::now();
    let mut app = picker("escape", &["a.txt", "b.txt"], &[], FILE);
    app.run(Command::ToggleSelect, 10, now);
    app.run(Command::Escape, 10, now);
    assert!(selected(&app).is_empty(), "the first Esc clears the mark");
    assert_eq!(app.quit, None, "…and only that");
    app.run(Command::Escape, 10, now);
    assert_eq!(app.quit, Some(Quit::Silent));
    assert!(app.chosen.is_empty());

    let mut app = Fixture::new("escape-browser", &["a.txt"]);
    app.run(Command::Escape, 10, now);
    assert_eq!(app.quit, None);
}

/// What `Save as:` accepts: a bare name, trimmed, in the directory given.
#[test]
fn a_save_name_is_a_name() {
    let dir = Path::new("/home/brian/Downloads");
    assert_eq!(save_target(dir, " report.pdf "), Ok(dir.join("report.pdf")));
    assert_eq!(save_target(dir, ".bashrc"), Ok(dir.join(".bashrc")));
    for bad in ["", "   ", "a/b.txt", "/etc/passwd", "../x"] {
        assert!(save_target(dir, bad).is_err(), "{bad:?} was taken");
    }
}

/// On Windows `Save as:` also turns away what Windows will not make, in
/// its own words, and what Linux takes is taken there (W4.12).
#[test]
fn a_save_name_is_a_name_windows_can_make() {
    let dir = std::env::temp_dir();
    for name in [r"a\b.txt", "con", "con.txt", "a:b.txt", "report.", "what?"] {
        let target = save_target(&dir, name);
        if cfg!(windows) {
            assert!(target.is_err(), "{name:?} was taken");
        } else {
            assert_eq!(target, Ok(dir.join(name)), "{name:?}");
        }
    }
    if cfg!(windows) {
        assert_eq!(
            save_target(&dir, "con.txt"),
            Err("CON, PRN, AUX, NUL, COM1–9 and LPT1–9 are the names of devices".to_string())
        );
    }
}

/// A save aimed at the name the dialog suggested is picked outright; aimed
/// at anybody else's file it asks first, and the yes is the pick.
#[test]
fn a_save_asks_before_replacing_a_file_it_did_not_suggest() {
    let now = Instant::now();
    let names = ["suggested.txt", "other.txt"];
    let mut app = picker("save-suggested", &names, &[], SAVE);
    app.suggested = Some(app.files.join("suggested.txt"));
    cursor_to(&mut app, "suggested.txt");
    app.run(Command::Open, 10, now);
    assert!(app.dialog.is_none(), "asked about the suggested name");
    assert_eq!(app.quit, Some(Quit::Chosen));
    assert_eq!(app.chosen, [app.files.join("suggested.txt")]);

    let mut app = picker("save-other", &names, &[], SAVE);
    app.suggested = Some(app.files.join("suggested.txt"));
    cursor_to(&mut app, "other.txt");
    app.run(Command::Open, 10, now);
    assert_eq!(app.quit, None, "replaced without asking");
    let title = match &app.dialog {
        Some(Dialog::Confirm(confirm)) => confirm.title(),
        _ => panic!("no confirm"),
    };
    assert_eq!(title, "Replace other.txt?");
    app.submit_overlay(10, now);
    assert_eq!(app.quit, Some(Quit::Chosen));
    assert_eq!(app.chosen, [app.files.join("other.txt")]);
}

/// Save opens `Save as:` on the suggested name with its stem selected;
/// what it accepts is a new name here, and what it refuses stays in the
/// field.
#[test]
fn save_as_names_a_new_file() {
    let now = Instant::now();
    let mut app = picker("save-as", &["suggested.txt", "other.txt"], &["docs"], SAVE);
    app.suggested = Some(app.files.join("suggested.txt"));
    app.press_pick(now);
    let prompt = app.prompt.as_ref().expect("Save opened a prompt");
    assert_eq!(prompt.kind, PromptKind::SaveAs);
    assert_eq!(prompt.query(), "suggested.txt");
    assert_eq!(
        prompt.buffer.selection(),
        Some(0..9),
        "the stem is selected"
    );

    // Not a name: the reason sits beside the field.
    for bad in ["", "sub/name.txt"] {
        app.submit_prompt(bad.to_string(), now);
        let error = app.prompt.as_ref().and_then(|p| p.error.clone());
        assert!(error.is_some(), "{bad:?} was not refused inline");
    }
    // A folder's name: a toast, and the field stays as typed.
    app.submit_prompt("docs".to_string(), now);
    assert!(app.prompt.is_some(), "the prompt closed on a folder");
    assert!(
        toast(&app).is_some_and(|t| t.contains("folder")),
        "{:?}",
        toast(&app)
    );
    assert_eq!(app.quit, None);

    app.submit_prompt("fresh.txt".to_string(), now);
    assert!(app.prompt.is_none());
    assert!(app.dialog.is_none(), "a new name asked about replacing");
    assert_eq!(app.quit, Some(Quit::Chosen));
    assert_eq!(app.chosen, [app.files.join("fresh.txt")]);

    // With no suggestion the cursor's file is the starting name, and
    // saving over it is asked about.
    let mut app = picker("save-as-cursor", &["other.txt"], &[], SAVE);
    app.press_pick(now);
    assert_eq!(app.prompt.as_ref().map(|p| p.query()), Some("other.txt"));
    app.submit_prompt("other.txt".to_string(), now);
    assert!(
        matches!(&app.dialog, Some(Dialog::Confirm(c)) if c.kind == ConfirmKind::Replace),
        "an existing file was replaced without asking"
    );
    assert_eq!(app.quit, None);
}

/// The line each dialog opens with.
#[test]
fn each_dialog_says_how_it_is_answered() {
    assert_eq!(
        picker_greeting(PickMode::File),
        "Pick a file — Enter or Select chooses, Esc cancels"
    );
    // The click that adds is the platform's `ctrl` role (M2.21).
    let files = if cfg!(target_os = "macos") {
        "Pick files — Space or ⌘-click selects, Enter or Select chooses"
    } else {
        "Pick files — Space or Ctrl-click selects, Enter or Select chooses"
    };
    assert_eq!(picker_greeting(PickMode::Files), files);
    assert_eq!(
        picker_greeting(PickMode::Folder),
        "Choose a folder — Enter walks in, Choose folder picks it"
    );
    assert_eq!(
        picker_greeting(PickMode::Save),
        "Enter on a file replaces it, Save names a new one"
    );
}

// ── A dialog's type filters ─────────────────────────────────────────────

fn type_filter(name: &str, globs: &[&str], mimes: &[&str]) -> crate::cli::TypeFilter {
    crate::cli::TypeFilter {
        name: name.to_string(),
        globs: globs.iter().map(|glob| glob.to_string()).collect(),
        mimes: mimes.iter().map(|mime| mime.to_string()).collect(),
    }
}

/// The two filters the dialogs below offer, in the order they offer them:
/// Markdown by type, Notes by a shouting glob.
fn two_filters() -> Vec<crate::cli::TypeFilter> {
    vec![
        type_filter("Markdown", &[], &["text/markdown"]),
        type_filter("Notes", &["*.TXT"], &[]),
    ]
}

/// A dialog that offered [`two_filters`], on notes, Markdown, a JSON file
/// neither admits, a dotfile of each kind and a folder — narrowed the way
/// [`App::assemble`] narrows one the portal opens (see
/// `a_dialog_with_filters_opens_narrowed` for that path itself).
///
/// Markdown and JSON rather than pictures: they are text, so the preview
/// keeps out of the thumbnail cache, which is [`Fixture`]'s rule.
fn typed_picker(name: &str, mode: (bool, bool, bool)) -> Fixture {
    let mut app = picker(name, &["a.txt", "b.txt", ".c.txt"], &["docs"], mode);
    for extra in ["notes.md", ".draft.md", "data.json"] {
        std::fs::write(app.files.join(extra), b"x").expect("write the fixture");
    }
    if let Some(chooser) = app.chooser.as_mut() {
        chooser.filters = two_filters();
    }
    app.dir().load_blocking().expect("the listing reloads");
    app.apply_showing();
    app
}

/// The names on screen, in order.
fn shown(app: &App) -> Vec<String> {
    app.tab()
        .cwd
        .dir
        .rows()
        .map(|(entry, _)| entry.name.clone())
        .collect()
}

fn chip(app: &App) -> Option<(String, bool)> {
    app.type_chip()
        .map(|chip| (chip.label.to_string(), chip.narrowing))
}

/// A dialog the portal opened with filters is narrowed from its first
/// listing, to the filter it named, with the dotfiles hidden even though
/// this config shows them — before any frame has been drawn.
#[test]
fn a_dialog_with_filters_opens_narrowed() {
    let root = std::env::temp_dir().join(format!("df-fixture-typed-open-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let _sandbox = Sandbox(root.clone());
    let files = root.join("files");
    std::fs::create_dir_all(files.join("docs")).expect("make the fixture");
    for name in ["a.txt", ".b.txt", "c.md"] {
        std::fs::write(files.join(name), b"x").expect("write the fixture");
    }
    let mut config = Config::default();
    config.mgr.show_hidden = true;
    let mut chooser = crate::cli::Chooser::new(root.join("out"));
    chooser.filters = two_filters();
    chooser.current_filter = 1;
    let args = crate::cli::Args {
        start: Some(files.clone()),
        chooser: Some(chooser),
        ..Default::default()
    };
    let waker = Waker {
        ring: Arc::new(|| {}),
        source: "test",
    };
    let mut app = App::assemble(
        waker,
        args,
        config,
        Theme::default(),
        Registry::defaults(),
        StateStore::load_from(root.join("state").join("state")),
    );
    settle(app.tabs.active_mut(), &app.scanner);
    assert_eq!(shown(&app), ["docs", "a.txt"], "Notes, dotfiles hidden");
    assert!(!app.mgr.show_hidden);
    assert_eq!(chip(&app), Some(("Notes".to_string(), true)));
    // The ladder's last rung shows the dotfile the config would have.
    app.run(Command::ToggleHidden, 10, Instant::now());
    app.run(Command::ToggleHidden, 10, Instant::now());
    assert_eq!(shown(&app), ["docs", ".b.txt", "a.txt", "c.md"]);
}

/// `.` is a ladder in a dialog with filters — the filter, all files, all
/// files and the dotfiles, and round again — and says each rung. The chip
/// reads the filter's name on the first rung and "All files", dim, on the
/// other two.
#[test]
fn the_dot_key_climbs_the_type_ladder() {
    let mut app = typed_picker("ladder", FILES);
    let now = Instant::now();
    assert_eq!(shown(&app), ["docs", "notes.md"]);
    assert_eq!(chip(&app), Some(("Markdown".to_string(), true)));

    app.run(Command::ToggleHidden, 10, now);
    assert_eq!(toast(&app).as_deref(), Some("All files"));
    assert_eq!(
        shown(&app),
        ["docs", "a.txt", "b.txt", "data.json", "notes.md"]
    );
    assert_eq!(chip(&app), Some(("All files".to_string(), false)));

    app.run(Command::ToggleHidden, 10, now);
    assert_eq!(toast(&app).as_deref(), Some("All files, hidden too"));
    assert_eq!(
        shown(&app),
        [
            "docs",
            ".c.txt",
            ".draft.md",
            "a.txt",
            "b.txt",
            "data.json",
            "notes.md"
        ]
    );
    assert_eq!(chip(&app), Some(("All files".to_string(), false)));

    app.run(Command::ToggleHidden, 10, now);
    assert_eq!(toast(&app).as_deref(), Some("Markdown only"));
    assert_eq!(shown(&app), ["docs", "notes.md"]);
    assert_eq!(chip(&app), Some(("Markdown".to_string(), true)));
    // The counter counts what is shown.
    assert_eq!(app.cluster(now).rows, 2);
}

/// Without filters `.` is the toggle it always was — two states, no toast,
/// no type filter anywhere, and no chip — in a picker and out of one.
#[test]
fn the_dot_key_is_a_plain_toggle_without_filters() {
    for mut app in [
        picker("dot-plain-picker", &["a.txt", ".b.txt"], &[], FILE),
        Fixture::new("dot-plain", &["a.txt", ".b.txt"]),
    ] {
        let now = Instant::now();
        assert_eq!(shown(&app), ["a.txt"]);
        app.run(Command::ToggleHidden, 10, now);
        assert!(app.mgr.show_hidden);
        assert_eq!(shown(&app), [".b.txt", "a.txt"]);
        app.run(Command::ToggleHidden, 10, now);
        assert!(!app.mgr.show_hidden);
        assert_eq!(shown(&app), ["a.txt"]);
        assert!(toast(&app).is_none());
        assert!(app.tab().cwd.dir.types().is_none());
        assert!(chip(&app).is_none());
    }
}

/// Select-all takes the rows the filter shows and none it hides — nor the
/// dotfiles, which are hidden on the filter's rung too.
#[test]
fn select_all_takes_only_what_the_type_filter_shows() {
    let mut app = typed_picker("typed-select-all", FILES);
    let now = Instant::now();
    app.run(Command::SelectAll, 10, now);
    assert_eq!(selected(&app), ["docs", "notes.md"]);
    app.dir().clear_selection();
    app.run(Command::ToggleHidden, 10, now);
    app.run(Command::SelectAll, 10, now);
    assert_eq!(
        selected(&app),
        ["a.txt", "b.txt", "data.json", "docs", "notes.md"]
    );
}

/// Stepping the ladder back to the filter, or choosing another filter,
/// deselects every file that goes off screen, so a pick never delivers
/// one the person cannot see — the Select button's count included.
#[test]
fn narrowing_the_type_ladder_deselects_what_it_hides() {
    let mut app = typed_picker("typed-deselect", FILES);
    let now = Instant::now();
    // All files, hidden too: everything selected.
    app.run(Command::ToggleHidden, 10, now);
    app.run(Command::ToggleHidden, 10, now);
    app.run(Command::SelectAll, 10, now);
    assert_eq!(selected(&app).len(), 7);

    // Back round to Markdown: only what it shows stays selected.
    app.run(Command::ToggleHidden, 10, now);
    assert_eq!(selected(&app), ["docs", "notes.md"]);
    assert_eq!(
        app.pick_button().map(|pick| pick.label),
        Some("Select 2".to_string())
    );

    // Another filter: notes.md is off screen now, and off the selection.
    app.menu_action(menu::Action::FileType(1), 10, now);
    assert_eq!(selected(&app), ["docs"]);
    // …and widening again brings nothing back.
    app.menu_action(menu::Action::AllFiles, 10, now);
    assert_eq!(selected(&app), ["docs"]);
}

/// The plain hidden toggle, in a dialog without filters and in a file
/// manager alike: hiding the dotfiles deselects the selected ones.
#[test]
fn hiding_dotfiles_deselects_them() {
    for mut app in [
        picker("dot-deselect-picker", &["a.txt", ".b.txt"], &[], FILES),
        Fixture::new("dot-deselect", &["a.txt", ".b.txt"]),
    ] {
        let now = Instant::now();
        app.run(Command::ToggleHidden, 10, now);
        app.run(Command::SelectAll, 10, now);
        assert_eq!(selected(&app), [".b.txt", "a.txt"]);
        app.run(Command::ToggleHidden, 10, now);
        assert_eq!(selected(&app), ["a.txt"]);
        assert_eq!(app.targets(), [app.cwd().join("a.txt")]);
    }
}

/// A rescan and a walk into another directory keep the rung: the filter
/// is the session's, and a listing built mid-session is built with it.
#[test]
fn the_type_ladder_survives_a_rescan_and_a_new_directory() {
    let mut fixture = typed_picker("typed-keep", FILE);
    let now = Instant::now();
    for name in ["inner.md", "inner.txt"] {
        std::fs::write(fixture.files.join("docs").join(name), b"x").expect("write");
    }
    let app: &mut App = &mut fixture;
    app.tabs.active_mut().cwd.dir.begin_scan(&app.scanner);
    settle(app.tabs.active_mut(), &app.scanner);
    assert_eq!(
        shown(app),
        ["docs", "notes.md"],
        "a rescan keeps the filter"
    );

    let docs = app.cwd().join("docs");
    app.navigate(docs, now);
    settle(app.tabs.active_mut(), &app.scanner);
    assert_eq!(shown(app), ["inner.md"], "a new directory is narrowed too");

    // …and a rung further up the ladder follows it as well.
    app.run(Command::ToggleHidden, 10, now);
    app.run(Command::Leave, 10, now);
    settle(app.tabs.active_mut(), &app.scanner);
    assert_eq!(
        shown(app),
        ["docs", "a.txt", "b.txt", "data.json", "notes.md"]
    );
}

/// Choosing a filter — from the chip's list or the app menu's — makes it
/// the active one and puts the ladder back on its first rung, from
/// whichever rung it was on; "All files" is the second rung.
#[test]
fn choosing_a_filter_resets_the_ladder() {
    let mut app = typed_picker("typed-choose", FILE);
    let now = Instant::now();
    app.run(Command::ToggleHidden, 10, now);
    app.run(Command::ToggleHidden, 10, now);
    assert_eq!(app.showing, Showing::Everything);

    app.menu_action(menu::Action::FileType(1), 10, now);
    assert_eq!(app.showing, Showing::Filtered);
    assert_eq!(app.chooser.as_ref().map(|c| c.current_filter), Some(1));
    assert_eq!(
        shown(&app),
        ["docs", "a.txt", "b.txt"],
        "Notes, no dotfiles"
    );
    assert_eq!(chip(&app), Some(("Notes".to_string(), true)));

    app.menu_action(menu::Action::AllFiles, 10, now);
    assert_eq!(app.showing, Showing::AllFiles);
    assert_eq!(chip(&app), Some(("All files".to_string(), false)));
    // `.` climbs on from there, and comes back round to the filter that
    // was chosen, not the one the dialog opened on.
    app.run(Command::ToggleHidden, 10, now);
    app.run(Command::ToggleHidden, 10, now);
    assert_eq!(toast(&app).as_deref(), Some("Notes only"));
    assert_eq!(chip(&app), Some(("Notes".to_string(), true)));
}

/// Where the frame draws the type chip, measured the way the frame
/// measures it.
fn type_chip_rect(app: &App) -> egui::Rect {
    let measure = egui::Context::default();
    let mut rect = None;
    let _ = measure.run_ui(Default::default(), |ui| {
        let cluster = app.cluster(Instant::now());
        let geom = chrome::cluster_geometry(ui.painter(), layout_of(app).path, &cluster, app.nerd);
        rect = geom.types;
    });
    rect.expect("a dialog with filters draws its type chip")
}

/// The chip, clicked: its list drops out beneath it — every filter as a
/// radio with the active one ticked, then "All files" after a gap — the
/// chip stays down while it is out, and a row chosen from it is the
/// filter shown.
#[test]
fn the_type_chip_drops_its_list() {
    let ctx = egui::Context::default();
    let mut app = typed_picker("typed-chip", FILE);
    run_frame(&mut app, &ctx, Vec::new());
    let chip_rect = type_chip_rect(&app);
    click_at(&mut app, &ctx, chip_rect.center());
    assert_eq!(live_menu(&app), Some(menu::Kind::Types));
    let menu = app.menu.as_ref().expect("up");
    assert_eq!(menu.anchor, menu::Anchor::Below(chip_rect));
    let rows: Vec<(&str, Option<bool>, bool)> = menu
        .items
        .iter()
        .map(|item| (item.label.as_str(), item.checked, item.gap_before))
        .collect();
    assert_eq!(
        rows,
        [
            ("Markdown", Some(true), false),
            ("Notes", Some(false), false),
            ("All files", Some(false), true),
        ]
    );
    assert!(app.type_chip().is_some_and(|chip| chip.open), "held down");

    let notes = row_labelled(&app, "Notes");
    let at = menu_geometry(&app, &ctx).rows[notes].center();
    click_at(&mut app, &ctx, at);
    assert_eq!(live_menu(&app), None);
    assert_eq!(chip(&app), Some(("Notes".to_string(), true)));
    assert_eq!(shown(&app), ["docs", "a.txt", "b.txt"]);

    // At "All files" the list ticks that row and no filter.
    app.run(Command::ToggleHidden, 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    let at = type_chip_rect(&app).center();
    click_at(&mut app, &ctx, at);
    let menu = app.menu.as_ref().expect("up again");
    let ticked: Vec<&str> = menu
        .items
        .iter()
        .filter(|item| item.checked == Some(true))
        .map(|item| item.label.as_str())
        .collect();
    assert_eq!(ticked, ["All files"]);
}

/// The app menu lists the file types after Sort in a dialog with filters,
/// and nowhere else: not in a dialog without them, not in a file manager.
#[test]
fn the_app_menu_lists_file_types_only_with_filters() {
    let file_type = |app: &mut App| -> Option<Vec<String>> {
        app.run(Command::AppMenu, 10, Instant::now());
        let menu = app.menu.as_ref().expect("up");
        let at = menu
            .items
            .iter()
            .position(|item| item.label == "File type")?;
        assert_eq!(menu.items[at - 1].label, "Sort");
        let rows = menu.items[at].submenu.as_ref().expect("a list");
        let listed = rows
            .iter()
            .map(|item| match item.checked {
                Some(true) => format!("[x] {}", item.label),
                _ => item.label.clone(),
            })
            .collect();
        app.close_menu(Instant::now());
        Some(listed)
    };
    let mut app = typed_picker("typed-app-menu", FILE);
    assert_eq!(
        file_type(&mut app),
        Some(vec![
            "[x] Markdown".to_string(),
            "Notes".to_string(),
            "All files".to_string()
        ])
    );
    let mut plain = picker("typed-app-menu-none", &["a.txt"], &[], FILE);
    assert_eq!(file_type(&mut plain), None);
    let mut manager = Fixture::new("typed-app-menu-manager", &["a.txt"]);
    assert_eq!(file_type(&mut manager), None);
}

/// The greeting takes the filter's clause only when the whole line stays
/// under [`GREETING_MAX`] — and every dialog's greeting today is already
/// long enough that it never does, so each is left as it is.
#[test]
fn the_greeting_names_the_filter_only_when_it_fits() {
    assert_eq!(
        with_filter_clause("Pick one", "Images"),
        "Pick one · Images only, . shows more"
    );
    assert_eq!(
        with_filter_clause(&"x".repeat(60), "Images"),
        "x".repeat(60),
        "too long: the greeting alone"
    );
    for mode in [
        PickMode::File,
        PickMode::Files,
        PickMode::Folder,
        PickMode::Save,
    ] {
        assert_eq!(picker_line(mode, None), picker_greeting(mode));
        assert_eq!(picker_line(mode, Some("Images")), picker_greeting(mode));
    }
}

/// A primary-button press at `from` and three frames of travel to `to`,
/// with the button still down: far enough past the drag threshold that a
/// band, if one is going to start, has started and been read.
fn drag_to(app: &mut App, ctx: &egui::Context, from: egui::Pos2, to: egui::Pos2) {
    let down = egui::Event::PointerButton {
        pos: from,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(app, ctx, vec![egui::Event::PointerMoved(from), down]);
    for step in 1..=3 {
        let at = from + (to - from) * (step as f32 / 3.0);
        run_frame(app, ctx, vec![egui::Event::PointerMoved(at)]);
    }
}

fn release_at(app: &mut App, ctx: &egui::Context, at: egui::Pos2) {
    let up = egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(app, ctx, vec![up]);
}

/// A listing long enough to scroll: two hundred files.
fn long_listing(name: &str) -> Fixture {
    let names: Vec<String> = (0..200).map(|i| format!("f{i:03}.txt")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    Fixture::new(name, &names)
}

/// The list pane's scrollbar, from the numbers the frame draws it from.
fn list_bar(app: &App) -> (crate::scrollbar::Geometry, usize) {
    let list = layout_of(app).list;
    let page = crate::viewport::visible_rows(ui::content_rect(list).height(), app.scale.row_height);
    let scroll = app.tab().cwd.scroll_rows(Instant::now());
    let rows = app.tab().cwd.dir.len();
    let bar = crate::scrollbar::geometry(list, scroll, page as f32, rows as f32)
        .expect("the listing overflows");
    (bar, page)
}

/// The thumb pressed and pulled: the view follows the hand at once, to
/// the row the thumb's place on the track stands for. It leaves the
/// cursor where it was, as the wheel does, and starts no band and no file
/// drag however far the hand goes, even out over the rows. Letting go
/// leaves the view there.
#[test]
fn dragging_the_thumb_moves_the_view_and_nothing_else() {
    let mut app = long_listing("bar-drag");
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    let (bar, page) = list_bar(&app);
    assert_eq!(app.tab().cwd.first(), 0);
    assert_eq!(bar.thumb.top(), bar.track.top());

    // Half the travel down, then left out over the rows.
    let travel = bar.track.height() - bar.thumb.height();
    let grab = bar.thumb.center();
    let to = grab + egui::vec2(-200.0, travel / 2.0);
    assert!(layout_of(&app).list.contains(to), "{to:?} is off the list");
    drag_to(&mut app, &ctx, grab, to);

    let rows = app.tab().cwd.dir.len();
    let want = ((rows - page) as f32 / 2.0).round() as usize;
    let first = app.tab().cwd.first();
    assert!(
        first.abs_diff(want) <= 1,
        "half the travel is row {want}, not {first}"
    );
    assert_eq!(
        app.tab().cwd.scroll_rows(Instant::now()),
        first as f32,
        "a thumb in the hand does not slide"
    );
    assert!(app.tab().cwd.is_detached());
    assert_eq!(app.tab().cwd.dir.cursor(), 0, "the cursor moved");
    assert!(app.band.is_none(), "the bar started a band");
    assert!(app.drag.is_none(), "the bar started a file drag");
    assert!(selected(&app).is_empty());

    // All the way down, and past the end: the last page, and no further.
    let bottom = grab + egui::vec2(0.0, travel + 300.0);
    run_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(bottom)]);
    assert_eq!(app.tab().cwd.first(), rows - page);

    release_at(&mut app, &ctx, bottom);
    assert!(app.press.is_none());
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(app.tab().cwd.first(), rows - page, "the view went back");
}

/// A press on the track pages towards it, over the wheel's glide, and
/// leaves the cursor where it was.
#[test]
fn a_press_on_the_track_pages_towards_it() {
    let mut app = long_listing("bar-page");
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    let (bar, page) = list_bar(&app);

    let below = egui::pos2(bar.thumb.center().x, bar.track.bottom() - 4.0);
    assert!(!bar.on_thumb(below));
    click_at(&mut app, &ctx, below);
    assert_eq!(app.tab().cwd.first(), page);
    assert!(app.tab().cwd.animating(Instant::now()), "a page glides");
    assert!(app.tab().cwd.is_detached());
    assert_eq!(app.tab().cwd.dir.cursor(), 0);
    assert!(app.press.is_none_or(|press| press.scrollbar.is_none()));

    // Above the thumb: a page back up. The view is put three pages down
    // first, with no glide, so the thumb is drawn where it is going.
    let now = Instant::now();
    let cwd = &mut app.tabs.active_mut().cwd;
    assert!(cwd.scroll_to(3 * page, page, 1, Duration::ZERO, now));
    run_frame(&mut app, &ctx, Vec::new());
    let (bar, _) = list_bar(&app);
    let above = egui::pos2(bar.thumb.center().x, bar.track.top() + 2.0);
    assert!(!bar.on_thumb(above), "the thumb is at the top");
    click_at(&mut app, &ctx, above);
    assert_eq!(app.tab().cwd.first(), 2 * page);
}

// ── The dividers ([`crate::divider`]) ──────────────────────────────────

/// The cursor the window asks for after one frame with `events`.
fn cursor_after(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::CursorIcon {
    let input = egui::RawInput {
        screen_rect: Some(screen()),
        events,
        focused: true,
        ..Default::default()
    };
    ctx.run_ui(input, |ui| app.frame(ui))
        .platform_output
        .cursor_icon
}

/// Pressed and pulled, the parent|list divider trades width between
/// those two panes and nothing else, the panes following the hand on the
/// frame it moved; let go, the widths are the state file's. No band, no
/// file drag, no cursor move, and the resize cursor throughout — even
/// with the hand well off the divider.
#[test]
fn a_divider_is_dragged_and_kept() {
    let mut app = long_listing("divider-drag");
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    let before = layout_of(&app);
    let grab = before.dividers[0].center();
    assert_eq!(
        cursor_after(&mut app, &ctx, vec![egui::Event::PointerMoved(grab)]),
        egui::CursorIcon::ResizeHorizontal
    );

    drag_to(&mut app, &ctx, grab, grab + egui::vec2(120.0, 200.0));
    assert_eq!(app.dividers.dragging(), Some(Divider::Left));
    let during = layout_of(&app);
    assert!(
        (during.parent.width() - (before.parent.width() + 120.0)).abs() < 0.5,
        "{} → {}",
        before.parent.width(),
        during.parent.width()
    );
    assert_eq!(during.preview, before.preview, "the far pane never moves");
    assert!(app.band.is_none() && app.drag.is_none());
    assert_eq!(app.tab().cwd.dir.cursor(), 0);
    assert!(app.state.panes().is_none(), "nothing written mid-drag");
    let away = grab + egui::vec2(400.0, 100.0);
    assert!(!during.dividers[0].contains(away));
    assert_eq!(
        cursor_after(&mut app, &ctx, vec![egui::Event::PointerMoved(away)]),
        egui::CursorIcon::ResizeHorizontal
    );

    let left_at = layout_of(&app);
    assert!((left_at.parent.width() - (before.parent.width() + 400.0)).abs() < 0.5);

    release_at(&mut app, &ctx, away);
    assert_eq!(app.dividers.dragging(), None);
    let kept = app.state.panes().expect("the widths were kept");
    let usable = before.usable;
    assert!((kept.ratio[0] * usable - left_at.parent.width()).abs() < 0.5);
    assert_eq!(kept.ratio[2], 0.375, "the preview's share is untouched");
    assert!(
        app.state_due.deadline(Instant::now()).is_some(),
        "the write is armed"
    );
}

/// The divider's two points onto the list plate are the divider's, not
/// the scrollbar's whose band starts at the same edge.
#[test]
fn the_divider_wins_its_overlap_with_the_scrollbar() {
    let mut app = long_listing("divider-overlap");
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    let layout = layout_of(&app);
    let (bar, _) = list_bar(&app);
    let at = egui::pos2(layout.list.right() - 1.0, bar.thumb.center().y);
    assert!(bar.contains(at) && layout.dividers[1].contains(at));
    drag_to(&mut app, &ctx, at, at + egui::vec2(-60.0, 0.0));
    assert_eq!(app.dividers.dragging(), Some(Divider::Right));
    assert!(app.press.is_some_and(|press| press.scrollbar.is_none()));
    release_at(&mut app, &ctx, at + egui::vec2(-60.0, 0.0));
}

/// `Esc` with a divider in the hand puts the panes back and writes
/// nothing, and the release that follows does nothing either.
#[test]
fn escape_puts_a_dragged_divider_back() {
    let mut app = long_listing("divider-escape");
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    let before = layout_of(&app);
    let grab = before.dividers[1].center();
    drag_to(&mut app, &ctx, grab, grab + egui::vec2(-200.0, 0.0));
    assert!(layout_of(&app).preview.width() > before.preview.width() + 150.0);
    press_key(&mut app, &ctx, Key::Escape);
    assert_eq!(app.dividers.dragging(), None);
    release_at(&mut app, &ctx, grab + egui::vec2(-200.0, 0.0));
    assert!(app.state.panes().is_none());
    let settled = ui::layout(
        screen(),
        &app.split(Instant::now() + crate::divider::FOLD),
        false,
        1,
        None,
    );
    assert!((settled.preview.width() - before.preview.width()).abs() < 1e-3);
}

/// A double click on a divider folds its side pane away, and a double
/// click on the margin it left opens it again; both are written.
#[test]
fn a_double_click_folds_a_side_pane_and_opens_it() {
    let mut app = long_listing("divider-fold");
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    let open = layout_of(&app);
    let zone = open.dividers[1].center();
    click_at(&mut app, &ctx, zone);
    assert!(
        !app.dividers.collapsed(Side::Preview),
        "one click is not two"
    );
    click_at(&mut app, &ctx, zone);
    assert!(app.dividers.collapsed(Side::Preview));
    assert!(app.state.panes().is_some_and(|p| p.preview_collapsed));

    let later = Instant::now() + crate::divider::FOLD;
    let folded = ui::layout(screen(), &app.split(later), false, 1, None);
    assert_eq!(folded.preview.width(), 0.0);
    assert!((screen().right() - folded.list.right() - ui::GAP).abs() < 1e-3);
    assert_eq!(folded.parent, open.parent);

    // The margin is where it is taken hold of now.
    let margin = folded.dividers[1].center();
    assert!(margin.x > folded.list.right());
    click_at(&mut app, &ctx, margin);
    click_at(&mut app, &ctx, margin);
    assert!(!app.dividers.collapsed(Side::Preview));
    let reopened = ui::layout(
        screen(),
        &app.split(Instant::now() + crate::divider::FOLD),
        false,
        1,
        None,
    );
    assert!((reopened.preview.width() - open.preview.width()).abs() < 1e-3);
}

/// The three pane commands: each side folds and opens by its own, and a
/// reset sends both dividers home with both panes open — each written to
/// the state file as it happens.
#[test]
fn the_pane_commands_fold_open_and_reset() {
    let mut app = Fixture::new("panes-commands", &["a.txt"]);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    let home = layout_of(&app);
    let now = Instant::now();
    let settled = |app: &App| {
        ui::layout(
            screen(),
            &app.split(Instant::now() + crate::divider::FOLD),
            false,
            1,
            None,
        )
    };

    app.run(Command::ToggleParent, 10, now);
    assert!(app.state.panes().is_some_and(|p| p.parent_collapsed));
    assert_eq!(settled(&app).parent.width(), 0.0);
    assert!((settled(&app).list.left() - ui::GAP).abs() < 1e-3);
    app.run(Command::TogglePreview, 10, now);
    assert!(app
        .state
        .panes()
        .is_some_and(|p| p.parent_collapsed && p.preview_collapsed));
    assert!(app.state_due.deadline(now).is_some(), "the write is armed");

    app.run(Command::ResetPanes, 10, now);
    assert_eq!(
        app.state.panes(),
        Some(Panes::from_ratio(app.config.mgr.ratio))
    );
    let back = settled(&app);
    for (got, want) in [
        (back.parent, home.parent),
        (back.list, home.list),
        (back.preview, home.preview),
    ] {
        assert!((got.left() - want.left()).abs() < 1e-3, "{got:?} {want:?}");
        assert!(
            (got.width() - want.width()).abs() < 1e-3,
            "{got:?} {want:?}"
        );
    }
}

// ── A folded preview does no work ───────────────────────────────────────

/// Folded, the preview is asked for nothing: what it was reading is
/// cancelled, and a new row under the cursor asks for nothing either.
/// Its keys say it is closed instead of acting. Opened again, it asks for
/// the row the cursor is on now.
#[test]
fn a_folded_preview_asks_for_nothing() {
    let mut app = Fixture::new("preview-folded", &["a.txt", "b.txt"]);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    let a = app.files.join("a.txt");
    let b = app.files.join("b.txt");
    assert_eq!(app.preview.wanted(), Some(a.as_path()));

    let now = Instant::now();
    app.run(Command::TogglePreview, 10, now);
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(app.preview.wanted(), None, "the read was not cancelled");
    app.run(Command::CursorDown, 10, now);
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(app.tab().cwd.dir.cursor(), 1);
    assert_eq!(app.preview.wanted(), None, "the new row was asked for");

    for command in [
        Command::PreviewDown,
        Command::PreviewLeft,
        Command::PreviewZoomIn,
        Command::SeekPreviewDown,
        Command::PlayPause,
        Command::FrameStepForward,
    ] {
        assert_eq!(
            app.refusal(command),
            Some("Preview is closed"),
            "{command:?}"
        );
    }
    app.run(Command::PreviewDown, 10, now);
    assert_eq!(toast_text(&app), Some("Preview is closed"));
    // The list's own keys are not the preview's.
    assert_eq!(app.refusal(Command::CursorDown), None);

    app.run(Command::TogglePreview, 10, now);
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(app.preview.wanted(), Some(b.as_path()));
    assert_eq!(app.refusal(Command::PreviewDown), None);
}

/// Every frame of a fold paints, both ways, at every width the panes
/// pass through — a pane squeezed to a few points is still a pane to
/// draw a listing in until it is gone.
#[test]
fn a_folding_pane_paints_all_the_way_down_and_back() {
    let mut app = long_listing("panes-fold-frames");
    let ctx = egui::Context::default();
    let frame_at = |app: &mut App, now: Instant| {
        let input = egui::RawInput {
            screen_rect: Some(screen()),
            focused: true,
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| app.frame_at(ui, now));
    };
    // A clock of the test's own, a 60 Hz frame at a time.
    let mut now = Instant::now();
    let tick = Duration::from_micros(16_667);
    frame_at(&mut app, now);
    for command in [Command::ToggleParent, Command::TogglePreview] {
        for _ in 0..2 {
            app.run(command, 10, now);
            let until = now + crate::divider::FOLD;
            while now < until {
                frame_at(&mut app, now);
                now += tick;
            }
            frame_at(&mut app, now);
            assert!(!app.dividers.animating(now));
        }
    }
}

/// A zip holding `entries`, each stored as it is: the smallest archive
/// the reader lists, written by hand so the test needs no writer job.
fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let le16 = |out: &mut Vec<u8>, v: u16| out.extend_from_slice(&v.to_le_bytes());
    let le32 = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let crc = df_core::archive::write::crc32::crc32(data);
        let offset = out.len() as u32;
        // The local header: signature, version 2.0, no flags, stored,
        // 1980-01-01 00:00, the sizes, and the name.
        le32(&mut out, 0x0403_4b50);
        for v in [20, 0, 0, 0, 0x21] {
            le16(&mut out, v);
        }
        le32(&mut out, crc);
        le32(&mut out, data.len() as u32);
        le32(&mut out, data.len() as u32);
        le16(&mut out, name.len() as u16);
        le16(&mut out, 0);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        le32(&mut central, 0x0201_4b50);
        for v in [20, 20, 0, 0, 0, 0x21] {
            le16(&mut central, v);
        }
        le32(&mut central, crc);
        le32(&mut central, data.len() as u32);
        le32(&mut central, data.len() as u32);
        le16(&mut central, name.len() as u16);
        for v in [0, 0, 0, 0] {
            le16(&mut central, v);
        }
        le32(&mut central, 0);
        le32(&mut central, offset);
        central.extend_from_slice(name.as_bytes());
    }
    let at = out.len() as u32;
    out.extend_from_slice(&central);
    le32(&mut out, 0x0605_4b50);
    le16(&mut out, 0);
    le16(&mut out, 0);
    le16(&mut out, entries.len() as u16);
    le16(&mut out, entries.len() as u16);
    le32(&mut out, central.len() as u32);
    le32(&mut out, at);
    le16(&mut out, 0);
    out
}

/// Inside an archive the preview is the entry's card, and its body is a
/// job on the card worker: asked for while the preview is open, retired
/// the moment it folds, never asked for a row the cursor reaches while it
/// is folded, and asked for again when it opens.
#[test]
fn a_folded_preview_reads_no_archive_entry() {
    let mut app = Fixture::new("preview-folded-zip", &["a.txt"]);
    let zip = app.files.join("notes.zip");
    std::fs::write(
        &zip,
        stored_zip(&[("one.txt", b"first"), ("two.txt", b"second")]),
    )
    .expect("write the zip");
    let tree = df_core::archive::list(&zip).expect("the zip lists");
    let now = Instant::now();
    app.enter_archive(zip.clone(), Arc::new(tree), now);
    app.poll_workers();
    let asked = |app: &App| {
        app.archive_preview
            .as_ref()
            .map(|(archive, inner, _)| (archive.clone(), inner.clone()))
    };
    assert_eq!(asked(&app), Some((zip.clone(), "one.txt".to_string())));

    app.run(Command::TogglePreview, 10, now);
    app.poll_workers();
    assert_eq!(asked(&app), None, "the read was not retired");
    app.run(Command::CursorDown, 10, now);
    app.poll_workers();
    assert_eq!(asked(&app), None, "the next row's body was asked for");

    app.run(Command::TogglePreview, 10, now);
    app.poll_workers();
    assert_eq!(asked(&app), Some((zip, "two.txt".to_string())));
}

/// The bar is up for the linger after the view moves — by the keyboard as
/// much as by the pointer — and gone after the fade, with the pointer
/// nowhere near it; the fade is what asks for frames.
#[test]
fn the_list_bar_lingers_after_a_scroll_and_then_goes() {
    let mut app = long_listing("bar-linger");
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(app.tab().cwd.scrolled_at(), None, "opening is not a scroll");

    app.run(Command::CursorBottom, 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    assert!(app.tab().cwd.first() > 0, "the cursor did not scroll");
    let at = app.tab().cwd.scrolled_at().expect("the keyboard scrolled");
    let lit = app.hovers.hover(Control::Bar(Bar::Pane(Column::List)));
    assert_eq!(lit, 0.0, "nothing is hovering the bar");
    let alpha = |now| crate::scrollbar::visibility(Some(at), lit, false, now);
    assert_eq!(alpha(at), 1.0);
    let fading = at + crate::scrollbar::LINGER + crate::scrollbar::FADE / 2;
    assert!(alpha(fading) > 0.0 && alpha(fading) < 1.0);
    assert!(crate::scrollbar::fading(Some(at), fading));
    let gone = at + crate::scrollbar::LINGER + crate::scrollbar::FADE;
    assert_eq!(alpha(gone), 0.0);
    assert!(!crate::scrollbar::fading(Some(at), gone), "still asking");
}

/// The palette in a window too short for its twelve rows: the cursor
/// scrolls in the rows the card has and is never below the last one
/// drawn, and the card's bar lingers from the frame the rows moved, is
/// owed one wake-up for its fade, fades, and then asks for nothing.
#[test]
fn a_short_window_fits_the_palette_and_its_bar_goes_quiet() {
    let mut app = long_listing("palette-short");
    let ctx = egui::Context::default();
    let short = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 300.0));
    let frame_at = |app: &mut App, now: Instant| {
        let input = egui::RawInput {
            screen_rect: Some(short),
            focused: true,
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| app.frame_at(ui, now));
    };
    let bar = |app: &App| {
        let palette = crate::scrollbar::Surface::Palette;
        (palette.name(), app.card_scrolled_at(palette))
    };
    let now = Instant::now();
    app.open_palette();
    frame_at(&mut app, now);
    assert_eq!(bar(&app), ("palette-bar", None), "opening is not a scroll");

    let hits = app.finder.as_ref().map_or(0, |finder| finder.hits.len());
    let rows = overlay::finder_geometry(short, hits).rows.len();
    assert!(
        rows < finder::ROWS,
        "the window is short enough to fit fewer"
    );
    app.overlay_move(rows as isize + 3);
    let moved = now + Duration::from_millis(16);
    frame_at(&mut app, moved);
    let finder = app.finder.as_ref().expect("the palette is open");
    assert!(finder.first > 0, "the rows did not scroll");
    assert!(
        finder.cursor < finder.first + rows,
        "the cursor is off the card"
    );
    assert_eq!(bar(&app), ("palette-bar", Some(moved)));

    assert!(app
        .next_deadline(moved)
        .is_some_and(|due| due <= crate::scrollbar::LINGER));
    let fading = moved + crate::scrollbar::LINGER + crate::scrollbar::FADE / 2;
    assert!(crate::scrollbar::fading(bar(&app).1, fading));
    let gone = moved + crate::scrollbar::LINGER + crate::scrollbar::FADE;
    assert!(!crate::scrollbar::fading(bar(&app).1, gone), "still asking");

    // Long after, the bar is up again only while the pointer is on its
    // band: a pointer elsewhere on the card lights nothing.
    let lit = |app: &App| {
        app.hovers
            .hover(Control::Bar(Bar::Card(crate::scrollbar::Surface::Palette)))
    };
    let geometry = overlay::finder_geometry(short, hits);
    let band = geometry.band.expect("the rows overflow the card");
    let point = |app: &mut App, at: egui::Pos2, now: Instant| {
        let input = egui::RawInput {
            screen_rect: Some(short),
            focused: true,
            events: vec![egui::Event::PointerMoved(at)],
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| app.frame_at(ui, now));
    };
    point(&mut app, geometry.rows[1].center(), gone);
    assert_eq!(lit(&app), 0.0, "on a row, not the band");
    assert_eq!(
        crate::scrollbar::visibility(bar(&app).1, lit(&app), false, gone),
        0.0
    );
    point(&mut app, band.center(), gone + Duration::from_millis(16));
    assert_eq!(lit(&app), 1.0, "the band lights the bar");
}

/// A drag from the list's empty space up over its rows draws a band in a
/// dialog that takes several files, and nothing at all in one that takes
/// one: no band, no marks.
#[test]
fn a_one_file_dialog_draws_no_band() {
    let names = ["a.txt", "b.txt", "c.txt"];
    let ctx = egui::Context::default();
    for (mode, label) in [(FILES, "pick-band-many"), (FILE, "pick-band-one")] {
        let mut app = picker(label, &names, &[], mode);
        run_frame(&mut app, &ctx, Vec::new());
        let below = row_rect(&app, 2).center_bottom() + egui::vec2(0.0, 40.0);
        assert!(layout_of(&app).list.contains(below), "no empty space below");
        let over = row_centre(&app, 0);
        drag_to(&mut app, &ctx, below, over);
        if mode == FILES {
            // The control: the harness really does draw bands.
            assert!(app.band.is_some(), "no band in a many-file dialog");
            release_at(&mut app, &ctx, over);
            assert_eq!(selected(&app), names, "the band marked nothing");
        } else {
            assert!(app.band.is_none(), "a one-file dialog drew a band");
            release_at(&mut app, &ctx, over);
            assert!(selected(&app).is_empty(), "a one-file dialog marked rows");
            assert_eq!(app.quit, None);
        }
    }
}

/// `Ctrl+Enter` is the primary button: the same pick in every dialog —
/// including the folder dialog's "this one, here", which `Enter` on a
/// folder cannot say — and the same silence where the button is dimmed.
/// Outside a picker it does nothing and says nothing. It is on the help
/// sheet like every other binding.
#[test]
fn ctrl_enter_is_the_primary_button() {
    let now = Instant::now();
    let mut app = picker("choose-file", &["a.txt", "b.txt"], &["docs"], FILE);
    // The cursor opens on the folder: the button is dimmed, and so is this.
    app.run(Command::Choose, 10, now);
    assert_eq!(app.quit, None);
    assert_eq!(app.cwd(), app.files, "Choose walked into the folder");
    cursor_to(&mut app, "b.txt");
    app.run(Command::Choose, 10, now);
    assert_eq!(app.quit, Some(Quit::Chosen));
    assert_eq!(app.chosen, [app.files.join("b.txt")]);

    let mut app = picker("choose-folder", &["a.txt"], &["docs"], FOLDER);
    app.run(Command::Choose, 10, now);
    assert_eq!(
        app.chosen,
        [app.files.clone()],
        "a folder row is not a choice"
    );

    let mut app = picker("choose-save", &["a.txt"], &[], SAVE);
    app.run(Command::Choose, 10, now);
    assert_eq!(
        app.prompt.as_ref().map(|p| p.kind),
        Some(PromptKind::SaveAs)
    );

    let mut app = Fixture::new("choose-browser", &["a.txt"]);
    app.run(Command::Choose, 10, now);
    assert_eq!(app.quit, None);
    assert!(app.prompt.is_none() && app.dialog.is_none());
    assert!(toast(&app).is_none(), "{:?}", toast(&app));

    let rows = help::all_rows(&app.keymap, &app.help_stack(), WhenFlags::NONE);
    let row = rows
        .iter()
        .find(|row| row.id == "choose")
        .expect("Choose is on the help sheet");
    assert_eq!(
        row.description,
        "Choose — what the dialog's Select / Choose folder / Save button does"
    );
    // The `ctrl` role as the platform writes it: `⌘` on a Mac (M2.21).
    let ctrl = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "ctrl"
    };
    let keys = row.keys.join(" ").to_lowercase();
    assert!(keys.contains(ctrl) && keys.contains("enter"), "{keys}");
}

// ── The one carried set: `y`, `x`, `b`, `B`, `X` and the tray ──────────

/// Land the listing of wherever the fixture has just navigated to.
fn settle_here(app: &mut App) {
    settle(app.tabs.active_mut(), &app.scanner);
}

/// Whether the row named `name` would wear the clipboard's bar, asked the
/// way the row painter asks it: by the row's own path.
fn marked(app: &App, name: &str) -> bool {
    let dir = &app.tab().cwd.dir;
    let at = dir.position_of(name).expect("a row by that name");
    let entry = dir.row(at).expect("the row");
    app.clipboard.paths.contains(&entry.path)
}

/// `y` takes what the selection said and puts the selection down: the
/// rows wear the clipboard's bar and not the yellow one as well, and the
/// next key is about the cursor again — a `d` straight after a `y` used to
/// trash what had just been yanked. `x` spends a visual run the same way.
#[test]
fn a_yank_puts_the_selection_down() {
    let mut app = Fixture::new("yank-spends", &["a.txt", "b.txt", "c.txt"]);
    let now = Instant::now();
    app.dir().select_range(0, 1, true);
    assert_eq!(selected(&app).len(), 2);

    app.run(Command::Yank, 10, now);
    assert_eq!(app.clipboard.len(), 2, "both selected rows are carried");
    assert_eq!(app.clipboard.mode, PasteMode::Copy);
    assert!(selected(&app).is_empty(), "the selection outlived the yank");
    assert_eq!(toast(&app).as_deref(), Some("Copied 2 items"));

    cursor_to(&mut app, "a.txt");
    app.run(Command::VisualMode, 10, now);
    app.run(Command::CursorDown, 10, now);
    assert_eq!(selected(&app), ["a.txt", "b.txt"]);
    app.run(Command::YankCut, 10, now);
    assert_eq!(app.clipboard.mode, PasteMode::Cut);
    assert_eq!(app.clipboard.len(), 2);
    assert!(app.visual.is_none(), "the run outlived the cut");
    assert!(selected(&app).is_empty());
    // Moving on does not start selecting again.
    app.run(Command::CursorDown, 10, now);
    assert!(selected(&app).is_empty());
}

/// `b` builds the clipboard from wherever you are: it adds, it takes back
/// out, it keeps the verb, and the rows it picked up in another folder
/// wear their bar again when you walk back to them. `y` over such a pile
/// says what it let go of.
#[test]
fn b_adds_to_the_yank_across_directories() {
    let mut app = Fixture::with_folders("yank-toggle", &["a.txt", "b.txt"], &["sub"]);
    let now = Instant::now();
    let files = app.files.clone();
    let sub = files.join("sub");
    for name in ["c.txt", "d.txt"] {
        std::fs::write(sub.join(name), b"x").expect("write the fixture");
    }

    // One row: in it goes, and the cursor steps on like `Space`'s does.
    cursor_to(&mut app, "a.txt");
    let at = app.tab().cwd.dir.cursor();
    app.run(Command::YankToggle, 10, now);
    assert_eq!(app.clipboard.paths, [files.join("a.txt")]);
    assert_eq!(app.clipboard.mode, PasteMode::Copy);
    assert_eq!(toast(&app).as_deref(), Some("Copied 1 item"));
    assert_eq!(app.tab().cwd.dir.cursor(), at + 1, "`b b b` walks the list");

    // Another folder, a selection: added after, in the order picked, and
    // the selection is spent without the cursor moving.
    app.navigate(sub.clone(), now);
    settle_here(&mut app);
    app.dir().select_range(0, 1, true);
    let at = app.tab().cwd.dir.cursor();
    app.run(Command::YankToggle, 10, now);
    assert_eq!(
        app.clipboard.paths,
        [files.join("a.txt"), sub.join("c.txt"), sub.join("d.txt")]
    );
    assert_eq!(toast(&app).as_deref(), Some("Added 2 · 3 in all"));
    assert!(selected(&app).is_empty(), "the selection outlived the `b`");
    assert_eq!(app.tab().cwd.dir.cursor(), at);
    assert!(marked(&app, "c.txt") && marked(&app, "d.txt"));

    // Back where the first one came from: its mark is by path, so it is
    // there, and its neighbour's is not.
    app.navigate(files.clone(), now);
    settle_here(&mut app);
    assert!(
        marked(&app, "a.txt"),
        "a row picked up earlier lost its bar"
    );
    assert!(!marked(&app, "b.txt"));

    // The same row again takes it back out.
    cursor_to(&mut app, "a.txt");
    app.run(Command::YankToggle, 10, now);
    assert_eq!(app.clipboard.paths, [sub.join("c.txt"), sub.join("d.txt")]);
    assert_eq!(toast(&app).as_deref(), Some("Took 1 out · 2 in all"));

    // A `y` over a pile that spans folders replaces it — and says so.
    cursor_to(&mut app, "a.txt");
    app.run(Command::YankToggle, 10, now);
    assert!(app.clipboard.spans_directories());
    cursor_to(&mut app, "b.txt");
    app.run(Command::Yank, 10, now);
    assert_eq!(app.clipboard.paths, [files.join("b.txt")]);
    assert_eq!(
        toast(&app).as_deref(),
        Some("Copied 1 item · replaced 3 you were carrying")
    );
    // …and one that does not, replaces it quietly, as it always has.
    cursor_to(&mut app, "a.txt");
    app.run(Command::YankCut, 10, now);
    assert_eq!(toast(&app).as_deref(), Some("Cut 1 item"));

    // Adding to a cut is adding to the cut.
    cursor_to(&mut app, "b.txt");
    app.run(Command::YankToggle, 10, now);
    assert_eq!(app.clipboard.mode, PasteMode::Cut);
    assert_eq!(
        app.clipboard.paths,
        [files.join("a.txt"), files.join("b.txt")]
    );
    assert_eq!(toast(&app).as_deref(), Some("Added 1 · 2 in all"));

    // Taking out the last of it is an `X`, and says what `X` says.
    for name in ["a.txt", "b.txt"] {
        let at = app.tab().cwd.dir.position_of(name).expect("a row");
        app.toggle_row(at);
    }
    app.run(Command::YankToggle, 10, now);
    assert!(app.clipboard.is_empty());
    assert_eq!(toast(&app).as_deref(), Some("Clipboard cleared"));
}

/// `b` is refused in the trash, in an archive and on a server — the three
/// places its old basket key was — with each place's own words; `B` is
/// about the carried set, not about the place, so it is never refused.
#[test]
fn b_is_refused_where_it_always_was() {
    use df_core::keymap::Command as C;
    assert!(inert_in_trash(C::YankToggle));
    assert!(crate::archive::inert_in_archive(C::YankToggle));
    assert!(crate::remote::inert_remotely(C::YankToggle));
    assert!(!inert_in_trash(C::YankShow));
    assert!(!crate::archive::inert_in_archive(C::YankShow));
    assert!(!crate::remote::inert_remotely(C::YankShow));
}

/// `B` opens the tray on the clipboard, pruning what has gone; `X` puts
/// the lot down and the tray goes with it.
#[test]
fn the_tray_is_the_clipboard_listed() {
    let mut app = Fixture::new("yank-tray", &["a.txt", "b.txt", "c.txt"]);
    let now = Instant::now();
    app.run(Command::YankShow, 10, now);
    assert!(!app.tray_open, "an empty clipboard has no tray");
    assert_eq!(toast(&app).as_deref(), Some("Nothing copied yet"));

    app.run(Command::SelectAll, 10, now);
    app.run(Command::Yank, 10, now);
    std::fs::remove_file(app.files.join("b.txt")).expect("remove a yanked file");
    app.run(Command::YankShow, 10, now);
    assert!(app.tray_open);
    assert_eq!(
        app.clipboard.len(),
        2,
        "the tray opened on a file that is gone"
    );
    assert_eq!(toast(&app).as_deref(), Some("1 file is no longer there"));

    app.run(Command::YankShow, 10, now);
    assert!(!app.tray_open, "`B` puts it away again");
    app.run(Command::YankShow, 10, now);
    app.run(Command::Unyank, 10, now);
    assert!(app.clipboard.is_empty());
    assert!(!app.tray_open, "the tray outlived the clipboard");
    assert_eq!(toast(&app).as_deref(), Some("Clipboard cleared"));
}

/// Where the frame draws the yank chip, measured the way the frame
/// measures it.
fn yank_chip(app: &App) -> egui::Rect {
    let measure = egui::Context::default();
    let mut rect = None;
    let _ = measure.run_ui(Default::default(), |ui| {
        let cluster = app.cluster(Instant::now());
        rect = chrome::cluster_geometry(ui.painter(), layout_of(app).path, &cluster, app.nerd).yank;
    });
    rect.expect("a clipboard draws its chip")
}

/// Where the frame hangs the tray, from the chip the frame measures.
fn tray_of(app: &App) -> crate::tray::Geometry {
    crate::tray::geometry(
        screen(),
        yank_chip(app),
        layout_of(app).path,
        &app.clipboard,
        app.tray_open,
        app.tray_first,
    )
}

/// The pointer's way through it: the chip opens the tray under itself
/// rather than throwing the clipboard away, a row's `×` takes one file
/// out, and `Clear` is `X`.
#[test]
fn the_chip_opens_the_tray_and_clear_empties_it() {
    let ctx = egui::Context::default();
    let mut app = Fixture::new("yank-chip", &["a.txt", "b.txt", "c.txt"]);
    let now = Instant::now();
    app.run(Command::SelectAll, 10, now);
    app.run(Command::Yank, 10, now);
    run_frame(&mut app, &ctx, Vec::new());

    let chip = yank_chip(&app);
    click_at(&mut app, &ctx, chip.center());
    assert!(app.tray_open, "the chip did not open the tray");
    assert_eq!(app.clipboard.len(), 3, "the chip threw the clipboard away");

    let tray = tray_of(&app);
    let card = tray.card.expect("the tray is out");
    assert_eq!(card.right(), chip.right(), "the card hangs from the chip");
    assert!(
        card.top() > layout_of(&app).path.bottom(),
        "under the top row"
    );
    let first = app.clipboard.paths[0].clone();
    click_at(&mut app, &ctx, tray.removes[0].center());
    assert_eq!(app.clipboard.len(), 2);
    assert!(!app.clipboard.contains(&first), "the × took the wrong row");
    assert!(app.tray_open);

    let tray = tray_of(&app);
    click_at(&mut app, &ctx, tray.clear.center());
    assert!(app.clipboard.is_empty(), "Clear left the clipboard");
    assert!(!app.tray_open);
    assert_eq!(toast(&app).as_deref(), Some("Clipboard cleared"));
}

/// A press anywhere but on the tray puts it away **and still lands**: the
/// tray is a popover, and a click on a row while it is out is a click on
/// that row. The chip is part of the tray for this purpose — its own click
/// toggles, and a close-then-toggle would have reopened it.
#[test]
fn a_click_outside_the_tray_closes_it_and_lands_where_it_was_aimed() {
    let ctx = egui::Context::default();
    let mut app = Fixture::new("yank-tray-away", &["a.txt", "b.txt", "c.txt"]);
    let now = Instant::now();
    app.run(Command::SelectAll, 10, now);
    app.run(Command::Yank, 10, now);
    run_frame(&mut app, &ctx, Vec::new());

    let chip = yank_chip(&app).center();
    click_at(&mut app, &ctx, chip);
    assert!(app.tray_open);

    // A row well away from the card: the tray hangs at the right end of
    // the top row, and the list's third row is under the pane on the left.
    let target = row_centre(&app, 2);
    assert!(!tray_of(&app).contains(target), "the row is under the card");
    click_at(&mut app, &ctx, target);
    assert!(!app.tray_open, "the press did not put the tray away");
    assert_eq!(
        app.tab()
            .cwd
            .dir
            .cursor_entry()
            .map(|e| e.name.clone())
            .as_deref(),
        Some("c.txt"),
        "the press that closed the tray did not land on the row"
    );
    assert_eq!(
        app.clipboard.len(),
        3,
        "closing the tray touched the clipboard"
    );

    // The chip toggles, and only toggles.
    click_at(&mut app, &ctx, chip);
    assert!(app.tray_open, "the chip did not reopen the tray");
    click_at(&mut app, &ctx, chip);
    assert!(!app.tray_open, "the chip's second click did not close it");
}

/// The wheel over the tray scrolls the tray — whole rows, as far as the
/// last windowful and no further — and leaves the list under it where it
/// was. Off the card, the wheel is the list's again.
#[test]
fn the_wheel_scrolls_the_tray_and_not_the_list_under_it() {
    let ctx = egui::Context::default();
    let names: Vec<String> = (0..40).map(|i| format!("f{i:02}.txt")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut app = Fixture::new("yank-wheel", &names);
    let now = Instant::now();
    app.run(Command::SelectAll, 10, now);
    app.run(Command::Yank, 10, now);
    app.run(Command::YankShow, 10, now);
    run_frame(&mut app, &ctx, Vec::new());
    let card = tray_of(&app).card.expect("the tray is out");

    // Where the list's scroll is headed, rather than where its glide has
    // got to this instant.
    let settled = |app: &App| {
        app.tab()
            .cwd
            .scroll_rows(Instant::now() + Duration::from_secs(5))
    };
    let notch = |lines: f32| egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -lines),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    };
    let list = settled(&app);
    run_frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(card.center()), notch(1.0)],
    );
    // One notch is fifty points, and a tray row is twenty-two.
    assert_eq!(app.tray_first, 2);
    assert_eq!(settled(&app), list, "the list scrolled under the tray");

    for _ in 0..20 {
        run_frame(&mut app, &ctx, vec![notch(1.0)]);
    }
    assert_eq!(app.tray_first, 40 - crate::tray::ROWS, "past the last row");
    for _ in 0..30 {
        run_frame(&mut app, &ctx, vec![notch(-1.0)]);
    }
    assert_eq!(app.tray_first, 0, "past the first row");
    assert_eq!(settled(&app), list);

    let over_list = row_centre(&app, 5);
    assert!(!card.contains(over_list));
    run_frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(over_list), notch(1.0)],
    );
    assert_eq!(app.tray_first, 0, "a roll over the list reached the tray");
    assert!(settled(&app) > list, "the list did not scroll");
}

// ── Closing a card with the pointer ─────────────────────────────────────

/// The open surface's pieces, measured the way the frame measures them.
fn overlay_of(app: &App) -> Option<OverlayGeom> {
    let measure = egui::Context::default();
    let mut out = None;
    let bar_top = screen().bottom() - ui::GAP;
    let _ = measure.run_ui(Default::default(), |ui| {
        out = app.overlay_geometry(ui.painter(), screen(), &layout_of(app), bar_top);
    });
    out
}

/// Where the frame draws the breadcrumb's segments.
fn crumb_rects(app: &App) -> Vec<egui::Rect> {
    let measure = egui::Context::default();
    let mut rects = Vec::new();
    let _ = measure.run_ui(Default::default(), |ui| {
        let cluster = app.cluster(Instant::now());
        rects = chrome::top_geometry(
            ui.painter(),
            layout_of(app).path,
            &app.path_bar.1,
            app.filter_chip_text(),
            &cluster,
            app.nerd,
            crate::platform::menubar::MENU_BUTTON,
        )
        .crumbs;
    });
    rects
}

/// A point on the scrim well clear of `card`: halfway between its bottom
/// edge and the window's.
fn below(card: egui::Rect) -> egui::Pos2 {
    egui::pos2(card.center().x, (card.bottom() + screen().bottom()) / 2.0)
}

/// Every card without a `Cancel` of its own wears an `×` in its top-right
/// corner, [`chrome::CARD_PAD`] in from the right edge, and the card's hit
/// test answers it before anything else. The finder and the search panel
/// sit theirs beside the query field, centred on the field's taller row.
/// The confirm has a `Cancel`, and no `×`; the bulk rename, a workspace
/// rather than a question, has both.
#[test]
fn every_card_without_a_cancel_has_a_close_in_its_corner() {
    let now = Instant::now();
    let mut app = Fixture::with_folders("close-corner", &["a.txt", "b.txt"], &["sub"]);
    let check = |geometry: &OverlayGeom, what: &str| {
        let card = geometry.card();
        let close = geometry
            .close_rect()
            .unwrap_or_else(|| panic!("{what} has no ×"));
        assert!(card.contains_rect(close), "{what}: the × is off the card");
        assert!(
            (card.right() - close.right() - chrome::CARD_PAD).abs() < 1e-3,
            "{what}: not the card's padding in from the right"
        );
        assert!(
            (close.size() - egui::vec2(chrome::CARD_ROW, chrome::CARD_ROW)).length() < 1e-3,
            "{what}: the × is not a card row square"
        );
        assert_eq!(
            geometry.hit(close.center()),
            Some(Control::Close),
            "{what}: the × does not answer the pointer"
        );
        assert_eq!(geometry.rect_of(Control::Close), Some(close));
    };
    let corner = |geometry: &OverlayGeom, what: &str| {
        check(geometry, what);
        let (card, close) = (geometry.card(), geometry.close_rect().expect("checked"));
        assert!(
            (close.top() - card.top() - chrome::CARD_PAD).abs() < 1e-3,
            "{what}: not the card's padding down from the top"
        );
    };
    let beside = |geometry: &OverlayGeom, field: egui::Rect, what: &str| {
        check(geometry, what);
        let close = geometry.close_rect().expect("checked");
        assert!(
            (close.center().y - field.center().y).abs() < 1e-3,
            "{what}: off the field's row"
        );
        assert!(
            (close.left() - field.right() - ui::GAP).abs() < 1e-3,
            "{what}: the field does not stop a gap short of the ×"
        );
    };

    // The conflict resolver: its three answers all answer, so it closes by
    // the corner.
    std::fs::write(app.files.join("sub").join("a.txt"), b"y").expect("write the source");
    let plan = plan_paste(
        &Clipboard::yank([app.files.join("sub").join("a.txt")]),
        &app.files,
        false,
    )
    .expect("a plan");
    assert_eq!(plan.conflicts.len(), 1, "a.txt is taken");
    app.dialog = Some(Dialog::Conflict(Box::new(ConflictDialog::new(plan))));
    app.sync_context();
    corner(&overlay_of(&app).expect("the conflict card"), "conflict");
    app.close_overlay(now);

    app.run(Command::CommandPalette, 10, now);
    let geometry = overlay_of(&app).expect("the palette");
    let OverlayGeom::Finder(finder) = &geometry else {
        panic!("no finder");
    };
    beside(&geometry, finder.field, "finder");
    app.close_overlay(now);

    app.run(Command::SearchName, 10, now);
    let geometry = overlay_of(&app).expect("the search panel");
    let OverlayGeom::Search(search) = &geometry else {
        panic!("no search panel");
    };
    beside(&geometry, search.field, "search");
    app.close_overlay(now);

    app.run(Command::Spot, 10, now);
    corner(&overlay_of(&app).expect("the spot"), "spot");
    app.close_overlay(now);

    app.run(Command::TasksShow, 10, now);
    corner(&overlay_of(&app).expect("the task panel"), "panel");
    app.close_overlay(now);

    // Built rather than opened: `M` would start the worker that talks to
    // the system bus.
    corner(
        &OverlayGeom::Mounts(crate::mounts::geometry(
            screen(),
            &crate::mounts::Card::new(),
        )),
        "mounts",
    );

    app.run(Command::DeletePermanently, 10, now);
    match overlay_of(&app) {
        Some(OverlayGeom::Confirm(geometry)) => assert_eq!(geometry.close, None),
        _ => panic!("no confirm"),
    }
    app.close_overlay(now);

    app.run(Command::SelectAll, 10, now);
    app.run(Command::Rename, 10, now);
    let geometry = overlay_of(&app).expect("the bulk rename");
    assert!(matches!(geometry, OverlayGeom::Bulk(_)));
    corner(&geometry, "bulk");
}

/// A press on the scrim is the pointer's `Esc`: the confirm goes, and the
/// press goes no further — the cursor stays off the row it landed over,
/// and nothing is deleted. A press on the card's own words is inert, as it
/// always was. Any button: a right press on the scrim closes the card too,
/// and opens no menu.
#[test]
fn a_press_on_the_scrim_closes_the_confirm_and_goes_no_further() {
    let ctx = egui::Context::default();
    let names = ["a.txt", "b.txt", "c.txt"];
    let mut app = Fixture::new("close-scrim", &names);
    run_frame(&mut app, &ctx, Vec::new());
    app.run(Command::DeletePermanently, 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    let Some(OverlayGeom::Confirm(geometry)) = overlay_of(&app) else {
        panic!("no confirm");
    };

    click_at(&mut app, &ctx, geometry.rows[0].center());
    assert!(
        matches!(app.dialog, Some(Dialog::Confirm(_))),
        "a press on the card's own words closed it"
    );

    let before = app.tab().cwd.dir.cursor();
    let target = row_centre(&app, 2);
    assert_ne!(before, 2);
    assert!(!geometry.card.contains(target), "row 2 is under the card");
    click_at(&mut app, &ctx, target);
    assert!(
        app.dialog.is_none(),
        "the press on the scrim left the card up"
    );
    assert_eq!(
        app.tab().cwd.dir.cursor(),
        before,
        "the press reached the row under the scrim"
    );
    for name in names {
        assert!(app.files.join(name).exists(), "{name} was deleted");
    }

    app.run(Command::DeletePermanently, 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    let right = egui::Event::PointerButton {
        pos: target,
        button: egui::PointerButton::Secondary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(target), right],
    );
    assert!(
        app.dialog.is_none(),
        "a right press on the scrim left the card up"
    );
    assert_eq!(live_menu(&app), None, "the press also opened a menu");
}

/// With the help sheet up, the whole window outside its card is backdrop —
/// the top row too, now that the filter is typed in the card's heading. A
/// press on a crumb there puts the sheet away and goes nowhere; the same
/// press with the sheet gone navigates, which is what it was kept from.
#[test]
fn a_press_on_the_top_row_closes_the_help_sheet_and_goes_nowhere() {
    let ctx = egui::Context::default();
    let mut app = Fixture::with_folders("close-help-row", &["a.txt"], &["sub"]);
    let sub = app.files.join("sub");
    app.navigate(sub.clone(), Instant::now());
    let inner = &mut app.app;
    settle(inner.tabs.active_mut(), &inner.scanner);
    run_frame(&mut app, &ctx, Vec::new());

    app.run(Command::Help, 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    let crumbs = crumb_rects(&app);
    let parent = crumbs[crumbs.len() - 2];
    click_at(&mut app, &ctx, parent.center());
    assert!(
        app.help.is_none(),
        "the press on the top row left the sheet up"
    );
    assert_eq!(app.cwd(), sub, "the press went through to the crumb");

    // A right press on the sliver of the list pane beside the card, where
    // a right press opens the list's menu: the sheet goes, and no menu
    // comes up about a row nobody could see.
    app.run(Command::Help, 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    let sheet = chrome::help_rect(
        screen(),
        layout_of(&app).path.bottom() + ui::GAP,
        screen().bottom() - ui::GAP,
    );
    let list = layout_of(&app).list;
    let row = egui::pos2(list.left() + 2.0, row_centre(&app, 0).y);
    assert!(
        !sheet.contains(row) && list.contains(row),
        "no list beside the sheet"
    );
    let right = egui::Event::PointerButton {
        pos: row,
        button: egui::PointerButton::Secondary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(row), right]);
    assert!(
        app.help.is_none(),
        "a right press on the scrim left the sheet up"
    );
    assert_eq!(live_menu(&app), None, "the press also opened a menu");

    click_at(&mut app, &ctx, parent.center());
    assert_eq!(app.cwd(), app.files, "the crumb is not the parent's");
}

/// A press on the scrim closes the bulk rename like any other card, names
/// typed into it or not, and renames nothing. The typed names are not
/// lost: they are kept as a draft, and the same `r` over the same
/// selection brings the card back as it was left. Untouched, it closes,
/// says so, and keeps nothing.
#[test]
fn a_press_on_the_scrim_closes_the_bulk_rename_and_keeps_its_draft() {
    let ctx = egui::Context::default();
    let names = ["a.txt", "b.txt", "c.txt"];
    let mut app = Fixture::new("close-bulk", &names);
    let now = Instant::now();
    run_frame(&mut app, &ctx, Vec::new());
    app.run(Command::SelectAll, 10, now);
    app.run(Command::Rename, 10, now);
    assert!(app.bulk_key(Chord::from_char('z').expect("z"), now));
    run_frame(&mut app, &ctx, Vec::new());
    let typed: Vec<String> = match &app.dialog {
        Some(Dialog::Bulk(bulk)) => bulk.editor.lines().to_vec(),
        _ => panic!("no card"),
    };
    assert!(typed.iter().any(|line| line.contains('z')), "{typed:?}");
    let card = overlay_of(&app).expect("the bulk card").card();

    click_at(&mut app, &ctx, below(card));
    assert!(
        app.dialog.is_none(),
        "the press on the scrim left the card up"
    );
    assert_eq!(toast_text(&app), Some("Rename cancelled"));
    for name in names {
        assert!(app.files.join(name).exists(), "{name} was renamed");
    }
    assert!(app.bulk_draft.is_some(), "the typed names were thrown away");

    app.run(Command::Rename, 10, now);
    run_frame(&mut app, &ctx, Vec::new());
    let Some(Dialog::Bulk(bulk)) = &app.dialog else {
        panic!("no card");
    };
    assert_eq!(
        bulk.editor.lines(),
        typed.as_slice(),
        "the same selection brings the draft back"
    );

    // Taking the typing back leaves an untouched card.
    assert!(app.bulk_key(Chord::plain(Key::Backspace), now));
    run_frame(&mut app, &ctx, Vec::new());
    click_at(&mut app, &ctx, below(card));
    assert!(app.dialog.is_none(), "an untouched card stayed up");
    assert!(app.bulk_draft.is_none(), "an untouched card left a draft");
    assert_eq!(toast_text(&app), Some("Rename cancelled"));
}

/// The card lists the selection in the order the pane draws it, not in
/// the directory's scan order — and only the selected rows the `f` query
/// shows: a hidden row keeps its mark, and no verb acts on it while it is
/// hidden (`DirState::acts_on`). That used to be the other way round, and
/// a card of four renamed three files nobody could see.
#[test]
fn the_bulk_card_lists_the_selection_in_the_panes_order() {
    // Created out of order, so that neither the order they were made in
    // nor its reverse (tmpfs's `read_dir` order) is the sorted one.
    let mut app = Fixture::new("bulk-order", &["b.txt", "d.txt", "a.txt", "c.txt"]);
    let now = Instant::now();
    app.run(Command::SelectAll, 10, now);
    let drawn: Vec<String> = app
        .tab()
        .cwd
        .dir
        .rows()
        .map(|(entry, _)| entry.name.clone())
        .collect();
    assert_eq!(drawn, ["a.txt", "b.txt", "c.txt", "d.txt"]);
    app.run(Command::Rename, 10, now);
    let Some(Dialog::Bulk(bulk)) = &app.dialog else {
        panic!("no card");
    };
    assert_eq!(bulk.olds, drawn, "the pane's order");

    // All but `a` hidden by the `f` query and still selected. One row is
    // shown, so `r` is the one-name prompt over it, not a card that
    // renames the three the eye cannot see.
    app.close_overlay(now);
    app.dir().set_filter("a");
    let listing = &app.tab().cwd.dir;
    let shown: Vec<String> = listing.rows().map(|(e, _)| e.name.clone()).collect();
    let hidden: Vec<String> = listing
        .entries()
        .iter()
        .filter(|entry| !shown.contains(&entry.name))
        .map(|entry| entry.name.clone())
        .collect();
    assert!(
        !hidden.is_empty() && hidden.iter().all(|name| listing.is_selected(name)),
        "the fixture needs a hidden row that is still selected: {shown:?}"
    );
    app.run(Command::Rename, 10, now);
    assert!(app.dialog.is_none(), "a card for rows the filter hides");
    assert_eq!(
        app.prompt.as_ref().map(|prompt| prompt.kind),
        Some(PromptKind::Rename)
    );
}

/// The filter audit's bulk rename: two shown rows of three selected make
/// a card of two, in the pane's order, and the hidden one keeps its mark
/// for when the query is cleared.
#[test]
fn the_bulk_card_takes_only_the_rows_the_filter_shows() {
    let mut app = Fixture::new("bulk-filtered", &["a2.txt", "b.txt", "a1.txt"]);
    let now = Instant::now();
    app.run(Command::SelectAll, 10, now);
    app.dir().set_filter("a");
    app.run(Command::Rename, 10, now);
    let Some(Dialog::Bulk(bulk)) = &app.dialog else {
        panic!("no card");
    };
    assert_eq!(bulk.olds, ["a1.txt", "a2.txt"]);
    assert!(app.tab().cwd.dir.is_selected("b.txt"), "the mark stayed");
}

/// The filter audit's `y`, `d`, `D` and `A`: each takes the selected rows
/// on screen, through the one `targets` door they share with `Y`, `b`
/// and a drag. `D`'s card is read rather than answered, and `d` — which
/// goes straight to the job with the same list — is not run at all, so no
/// test puts anything in the real trash.
#[test]
fn the_verbs_take_only_the_rows_the_filter_shows() {
    let mut app = Fixture::new("audit-verbs", &["a.txt", "ab.txt", "b.txt"]);
    let now = Instant::now();
    app.run(Command::SelectAll, 10, now);
    app.dir().set_filter("a");
    let files = app.files.clone();
    let shown = vec![files.join("a.txt"), files.join("ab.txt")];
    assert_eq!(app.targets(), shown, "what `d`, `Y`, `A` and `b` act on");
    assert_eq!(app.cluster(now).selected, 2, "the counter agrees");

    app.run(Command::DeletePermanently, 10, now);
    let Some(Dialog::Confirm(confirm)) = &app.dialog else {
        panic!("no confirm");
    };
    assert_eq!(
        confirm.paths, shown,
        "`D` would delete a row nobody can see"
    );
    app.close_overlay(now);

    app.run(Command::Yank, 10, now);
    assert_eq!(app.clipboard.paths, shown);
}

/// The filter audit's drag: a drag off a selected row carries the
/// selected rows on screen, and not the one the query hides.
#[test]
fn a_drag_out_of_a_filtered_listing_carries_only_what_it_shows() {
    let mut app = Fixture::new("audit-drag", &["a.txt", "ab.txt", "b.txt"]);
    let now = Instant::now();
    app.run(Command::SelectAll, 10, now);
    app.dir().set_filter("a");
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    let from = row_centre(&app, 0);
    drag_to(&mut app, &ctx, from, from + egui::vec2(0.0, 160.0));
    let files = app.files.clone();
    let drag = app.drag.as_ref().expect("the press became a file drag");
    assert_eq!(drag.paths, vec![files.join("a.txt"), files.join("ab.txt")]);
}

/// The rename card answers the pointer through the frame: a press on a
/// row's new name is a caret there, a press on the template is a caret in
/// it, the wheel over the card scrolls the card's rows and not the pane,
/// the thumb follows a drag, and a click on a candidate in the `{` list
/// takes it.
#[test]
fn the_bulk_card_answers_the_pointer() {
    use crate::bulk::Focus;
    use df_core::rename::editor::Pos;
    let ctx = egui::Context::default();
    let names: Vec<String> = (0..60).map(|i| format!("file-{i:02}.txt")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut app = Fixture::new("bulk-pointer", &refs);
    let now = Instant::now();
    run_frame(&mut app, &ctx, Vec::new());
    app.run(Command::SelectAll, 10, now);
    app.run(Command::Rename, 10, now);
    run_frame(&mut app, &ctx, Vec::new());
    let bulk = |app: &App| -> (Focus, Pos, usize, String) {
        let Some(Dialog::Bulk(bulk)) = &app.dialog else {
            panic!("the card went");
        };
        (
            bulk.focus,
            bulk.editor.primary().head,
            bulk.first,
            bulk.template.text().to_string(),
        )
    };
    let Some(OverlayGeom::Bulk(geometry)) = overlay_of(&app) else {
        panic!("no bulk card");
    };
    assert!(geometry.bar.is_some(), "sixty rows do not fit");

    let row = &geometry.rows[3];
    click_at(
        &mut app,
        &ctx,
        egui::pos2(row.text.left() + 1.0, row.new.center().y),
    );
    let (focus, head, _, _) = bulk(&app);
    assert_eq!(focus, Focus::Rows);
    assert_eq!(head, Pos { row: 3, col: 0 });

    let end = geometry.template_text.right_center() - egui::vec2(1.0, 0.0);
    click_at(&mut app, &ctx, end);
    let (focus, _, _, _) = bulk(&app);
    assert_eq!(focus, Focus::Template);
    let Some(Dialog::Bulk(card)) = &app.dialog else {
        panic!("the card went");
    };
    assert_eq!(card.template.cursor(), "{name}{ext}".chars().count());

    let list_scroll = app.tab().cwd.scroll_rows(Instant::now());
    run_frame(
        &mut app,
        &ctx,
        vec![
            egui::Event::PointerMoved(geometry.body.center()),
            roll(egui::MouseWheelUnit::Line, -2.0, egui::Modifiers::NONE),
        ],
    );
    let (_, _, first, _) = bulk(&app);
    assert!(first > 0, "the wheel did not scroll the card's rows");
    assert_eq!(
        app.tab().cwd.scroll_rows(Instant::now()),
        list_scroll,
        "the wheel went through the card to the pane"
    );

    // The thumb, taken and pulled down.
    let Some(OverlayGeom::Bulk(geometry)) = overlay_of(&app) else {
        panic!("no bulk card");
    };
    let thumb = geometry.bar.expect("a bar").thumb.center();
    let button = |pressed, at| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(thumb), button(true, thumb)],
    );
    let lower = thumb + egui::vec2(0.0, 120.0);
    run_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(lower)]);
    run_frame(&mut app, &ctx, vec![button(false, lower)]);
    let (_, _, dragged, _) = bulk(&app);
    assert!(dragged > first, "the thumb did not carry the rows");

    // `{` at the end of the template opens the list, and a click takes
    // the candidate it lands on.
    assert!(app.bulk_key(Chord::from_char('{').expect("{"), now));
    run_frame(&mut app, &ctx, Vec::new());
    let Some(OverlayGeom::Bulk(geometry)) = overlay_of(&app) else {
        panic!("no bulk card");
    };
    let popover = geometry.popover.clone().expect("the list is up");
    let Some(Dialog::Bulk(card)) = &app.dialog else {
        panic!("the card went");
    };
    let second = card.live_popover().expect("up").candidates[1]
        .insert
        .clone();
    click_at(&mut app, &ctx, popover.rows[1].center());
    let (_, _, _, template) = bulk(&app);
    assert_eq!(template, format!("{{name}}{{ext}}{second}"));
    let Some(Dialog::Bulk(card)) = &app.dialog else {
        panic!("the card went");
    };
    assert!(card.popover.is_none(), "taking a candidate closes the list");

    // The `×` is the pointer's `Esc`, and a card with work in it is kept.
    let Some(OverlayGeom::Bulk(geometry)) = overlay_of(&app) else {
        panic!("no bulk card");
    };
    click_at(&mut app, &ctx, geometry.close.center());
    assert!(app.dialog.is_none(), "the × left the card up");
    assert!(app.bulk_draft.is_some(), "the × threw the work away");
}

/// The `×` closes what it is on — the help sheet, and a card — and
/// ripples like every other control.
#[test]
fn the_close_button_closes_the_help_sheet_and_the_card() {
    let ctx = egui::Context::default();
    let mut app = Fixture::new("close-button", &["a.txt"]);
    run_frame(&mut app, &ctx, Vec::new());

    app.run(Command::Help, 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    let sheet = chrome::help_rect(
        screen(),
        layout_of(&app).path.bottom() + ui::GAP,
        screen().bottom() - ui::GAP,
    );
    click_at(&mut app, &ctx, chrome::close_button_rect(sheet).center());
    assert!(app.help.is_none(), "the × left the sheet up");
    assert!(
        app.ripples.splashes(Control::Close, Instant::now()).count() > 0,
        "the × took the press without a ripple"
    );

    app.run(Command::CommandPalette, 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    let close = overlay_of(&app)
        .and_then(|geometry| geometry.close_rect())
        .expect("the palette's ×");
    click_at(&mut app, &ctx, close.center());
    assert!(app.finder.is_none(), "the × left the palette up");
}

// ── The tab strip by pointer ────────────────────────────────────────────

/// Three tabs — on the fixture's folder, on `one` and on `two` — with the
/// last on screen, and a frame drawn so the strip has been measured.
fn three_tabs(name: &str, ctx: &egui::Context) -> Fixture {
    let mut app = Fixture::with_folders(name, &["a.txt"], &["one", "two"]);
    let now = Instant::now();
    for folder in ["one", "two"] {
        app.run(Command::TabCreate, 10, now);
        let path = app.files.join(folder);
        app.navigate(path, now);
        let inner = &mut app.app;
        settle(inner.tabs.active_mut(), &inner.scanner);
    }
    run_frame(&mut app, ctx, Vec::new());
    app
}

/// Every tab's directory, in strip order.
fn tab_paths(app: &App) -> Vec<PathBuf> {
    app.tabs
        .iter()
        .map(|tab| tab.cwd.path().to_path_buf())
        .collect()
}

/// Where the frame drew each tab's chip.
fn chip_rects(app: &App) -> Vec<egui::Rect> {
    let strip = layout_of(app).strip.expect("a strip");
    chrome::tab_rects(strip, &app.tab_widths)
}

/// A press on a chip's `×` closes that tab — not the one on screen, which
/// stays on screen — and picks nothing up: pulled away with the button
/// still down, it neither carries a chip nor detaches one. The `×` on the
/// tab on screen is `Ctrl+w`, and the tab beside it takes over.
#[test]
fn a_press_on_a_chip_s_close_closes_that_tab_and_picks_nothing_up() {
    let ctx = egui::Context::default();
    let mut app = three_tabs("tab-close", &ctx);
    let (files, one, two) = (
        app.files.clone(),
        app.files.join("one"),
        app.files.join("two"),
    );
    assert_eq!(tab_paths(&app), [files, one.clone(), two.clone()]);
    assert_eq!(app.cwd(), two);

    // The hand arrives first, as a hand does: the `×` is drawn from the
    // hover, in the numeral's slot.
    let close = chrome::tab_close_rect(chip_rects(&app)[0]).center();
    run_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(close)]);
    assert_eq!(app.hovers.hover(Control::TabClose(0)), 1.0);
    let button = |at: egui::Pos2, pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(&mut app, &ctx, vec![button(close, true)]);
    assert_eq!(tab_paths(&app), [one.clone(), two.clone()]);
    assert_eq!(app.cwd(), two, "the tab on screen changed");
    assert!(
        app.press.is_some_and(|press| press.on_tab.is_none()),
        "the press on the × took hold of a chip"
    );
    assert!(
        app.ripples
            .splashes(Control::TabClose(0), Instant::now())
            .count()
            > 0,
        "the × took the press without a ripple"
    );

    // Well past the drag threshold and out of the reorder band, towards a
    // detach, with the button still down.
    let away = close + egui::vec2(40.0, 80.0);
    run_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(away)]);
    assert!(app.tab_drag.is_none(), "a chip came up off the strip");
    assert!(app.drag.is_none(), "the press started a file drag");
    run_frame(&mut app, &ctx, vec![button(away, false)]);
    assert_eq!(tab_paths(&app), [one.clone(), two.clone()]);

    // The `×` on the tab on screen closes it, and the tab beside it — the
    // only one left — takes over.
    let close = chrome::tab_close_rect(chip_rects(&app)[1]).center();
    run_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(close)]);
    click_at(&mut app, &ctx, close);
    assert_eq!(tab_paths(&app), vec![one.clone()]);
    assert_eq!(app.cwd(), one);
    assert!(app.quit.is_none(), "closing a tab quit");
}

/// A middle press on a chip closes that tab, wherever on the chip it
/// lands, and leaves the tab on screen where it was.
#[test]
fn a_middle_press_on_a_chip_closes_it() {
    let ctx = egui::Context::default();
    let mut app = three_tabs("tab-middle", &ctx);
    let (files, two) = (app.files.clone(), app.files.join("two"));
    let at = chip_rects(&app)[1].center();
    assert_eq!(
        chrome::tab_at(layout_of(&app).strip.expect("a strip"), &app.tab_widths, at),
        Some(Control::Tab(1)),
        "the middle of the chip is not its ×"
    );
    let middle = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Middle,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(at), middle(true)],
    );
    run_frame(&mut app, &ctx, vec![middle(false)]);
    assert_eq!(tab_paths(&app), [files, two.clone()]);
    assert_eq!(app.cwd(), two, "the tab on screen changed");
    assert_eq!(app.tabs.active_index(), 1);
}

/// A press on the `+` after the last chip is `t`: a tab on the directory
/// on screen, beside the tab it was opened from, and on screen itself.
#[test]
fn a_press_on_the_plus_opens_a_tab() {
    let ctx = egui::Context::default();
    let mut app = three_tabs("tab-new", &ctx);
    let (files, one, two) = (
        app.files.clone(),
        app.files.join("one"),
        app.files.join("two"),
    );
    app.run(Command::TabSwitch(1), 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());

    let strip = layout_of(&app).strip.expect("a strip");
    let plus = chrome::tab_new_rect(strip, &app.tab_widths);
    let last = chip_rects(&app)[2];
    assert!(
        plus.left() > last.right(),
        "the + is not after the last chip"
    );
    click_at(&mut app, &ctx, plus.center());
    assert_eq!(
        tab_paths(&app),
        [files, one.clone(), one.clone(), two],
        "the tab did not open beside the one it came from"
    );
    assert_eq!(app.tabs.active_index(), 2);
    assert_eq!(app.cwd(), one);
}

// ── The mouse's back and forward buttons ────────────────────────────────

/// A press of one of the mouse's thumb buttons at `at`, and its release on
/// the next frame.
fn thumb_at(app: &mut App, ctx: &egui::Context, button: egui::PointerButton, at: egui::Pos2) {
    let event = |pressed| egui::Event::PointerButton {
        pos: at,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(app, ctx, vec![egui::Event::PointerMoved(at), event(true)]);
    run_frame(app, ctx, vec![event(false)]);
}

/// The back button is `Alt+←` and the forward button `Alt+→`, wherever
/// the pointer is — here over the preview pane, which neither of them is
/// about — and neither leaves a press behind. With a card up they do
/// nothing, as the keys would not, and the card stays up.
#[test]
fn the_mouse_s_back_and_forward_buttons_walk_the_history() {
    let ctx = egui::Context::default();
    let mut app = Fixture::with_folders("mouse-history", &["a.txt"], &["sub"]);
    let (files, sub) = (app.files.clone(), app.files.join("sub"));
    std::fs::write(sub.join("b.txt"), b"x").expect("write into the folder");
    app.navigate(sub.clone(), Instant::now());
    let inner = &mut app.app;
    settle(inner.tabs.active_mut(), &inner.scanner);
    run_frame(&mut app, &ctx, Vec::new());

    let at = layout_of(&app).preview.center();
    thumb_at(&mut app, &ctx, egui::PointerButton::Extra1, at);
    assert_eq!(app.cwd(), files, "back did not leave the folder");
    assert!(app.press.is_none(), "the back button left a press behind");
    let inner = &mut app.app;
    settle(inner.tabs.active_mut(), &inner.scanner);
    thumb_at(&mut app, &ctx, egui::PointerButton::Extra2, at);
    assert_eq!(app.cwd(), sub, "forward did not go back in");
    let inner = &mut app.app;
    settle(inner.tabs.active_mut(), &inner.scanner);

    // A card up: the confirm a `D` opens, with the pointer on its scrim.
    app.run(Command::DeletePermanently, 10, Instant::now());
    run_frame(&mut app, &ctx, Vec::new());
    let Some(OverlayGeom::Confirm(geometry)) = overlay_of(&app) else {
        panic!("no confirm");
    };
    let scrim = below(geometry.card);
    thumb_at(&mut app, &ctx, egui::PointerButton::Extra1, scrim);
    assert_eq!(app.cwd(), sub, "back went through the card");
    assert!(
        matches!(app.dialog, Some(Dialog::Confirm(_))),
        "the back button closed the card"
    );
}

// ── Ctrl and the wheel ──────────────────────────────────────────────────

/// One frame with `modifiers` held throughout it, which is where egui
/// reads `Ctrl` from.
fn run_frame_held(
    app: &mut App,
    ctx: &egui::Context,
    modifiers: egui::Modifiers,
    events: Vec<egui::Event>,
) {
    let input = egui::RawInput {
        screen_rect: Some(screen()),
        events,
        modifiers,
        focused: true,
        ..Default::default()
    };
    let _ = ctx.run_ui(input, |ui| app.frame(ui));
}

/// A wheel event in egui's own sign: positive `y` is a roll away from the
/// hand.
fn roll(unit: egui::MouseWheelUnit, y: f32, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::MouseWheel {
        unit,
        delta: egui::vec2(0.0, y),
        phase: egui::TouchPhase::Move,
        modifiers,
    }
}

/// `Ctrl`+wheel over the list is `=` and `-`: a notch away from the hand
/// goes a rung up the ladder and a notch back comes down one, and neither
/// scrolls. The same notch without `Ctrl` scrolls and leaves the rung
/// alone, and over the parent column `Ctrl` changes nothing.
#[test]
fn ctrl_and_a_wheel_notch_over_the_list_step_the_view_scale() {
    use egui::{Modifiers, MouseWheelUnit as Unit};
    let ctx = egui::Context::default();
    let names: Vec<String> = (0..80).map(|i| format!("f{i:02}.txt")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut app = Fixture::new("scale-wheel", &names);
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(app.scale_of(), ViewScale::Compact);
    // Where the list's scroll is headed, rather than where its glide has
    // got to this instant.
    let settled = |app: &App| {
        app.tab()
            .cwd
            .scroll_rows(Instant::now() + Duration::from_secs(5))
    };
    let list = layout_of(&app).list.center();
    let moved = egui::Event::PointerMoved(list);

    // No `Ctrl`: a notch towards the hand scrolls, and the rung stays.
    let top = settled(&app);
    run_frame(
        &mut app,
        &ctx,
        vec![moved.clone(), roll(Unit::Line, -1.0, Modifiers::NONE)],
    );
    let scrolled = settled(&app);
    assert!(scrolled > top, "the plain wheel did not scroll");
    assert_eq!(app.scale_of(), ViewScale::Compact);

    // `Ctrl`: up a rung, and the list stays where the wheel left it.
    let ctrl = Modifiers::CTRL;
    run_frame_held(
        &mut app,
        &ctx,
        ctrl,
        vec![moved.clone(), roll(Unit::Line, 1.0, ctrl)],
    );
    assert_eq!(app.scale_of(), ViewScale::Comfortable);
    assert_eq!(toast_text(&app), Some("Comfortable rows"));
    assert_eq!(settled(&app), scrolled, "Ctrl+wheel scrolled");
    run_frame_held(
        &mut app,
        &ctx,
        ctrl,
        vec![moved.clone(), roll(Unit::Line, -1.0, ctrl)],
    );
    assert_eq!(app.scale_of(), ViewScale::Compact);
    assert_eq!(settled(&app), scrolled, "Ctrl+wheel scrolled");

    // Over the parent column `Ctrl` is nothing to the wheel.
    let parent = layout_of(&app).parent.center();
    run_frame_held(
        &mut app,
        &ctx,
        ctrl,
        vec![
            egui::Event::PointerMoved(parent),
            roll(Unit::Line, 1.0, ctrl),
        ],
    );
    assert_eq!(
        app.scale_of(),
        ViewScale::Compact,
        "the parent column stepped"
    );
}

/// A touchpad reports travel, not notches: a stroke's events are gathered
/// and spent a notch's worth at a time — one rung for fifty points however
/// many events carried them — and letting go of `Ctrl` drops what was
/// gathered.
#[test]
fn a_touchpad_stroke_with_ctrl_steps_once_per_notch_of_travel() {
    use egui::{Modifiers, MouseWheelUnit as Unit};
    let ctx = egui::Context::default();
    let mut app = Fixture::new("scale-touchpad", &["a.txt", "b.txt"]);
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(app.scale_of(), ViewScale::Compact);
    let ctrl = Modifiers::CTRL;
    let list = egui::Event::PointerMoved(layout_of(&app).list.center());
    let stroke = |app: &mut App, events: usize| {
        let mut frame = vec![list.clone()];
        frame.extend((0..events).map(|_| roll(Unit::Point, 12.0, ctrl)));
        run_frame_held(app, &ctx, ctrl, frame);
    };

    // Forty-eight points over four events, in two frames: no rung yet.
    stroke(&mut app, 2);
    stroke(&mut app, 2);
    assert_eq!(app.scale_of(), ViewScale::Compact, "a rung before a notch");
    // The fifth crosses fifty: one rung, not five.
    stroke(&mut app, 1);
    assert_eq!(app.scale_of(), ViewScale::Comfortable);
    // Twenty-four more on the ten left over is still short of the next.
    stroke(&mut app, 2);
    assert_eq!(app.scale_of(), ViewScale::Comfortable);

    // `Ctrl` let go: the thirty-four gathered are dropped, so another
    // twenty-four is still no rung.
    run_frame(&mut app, &ctx, vec![list.clone()]);
    stroke(&mut app, 2);
    assert_eq!(
        app.scale_of(),
        ViewScale::Comfortable,
        "the gathered travel survived"
    );
    // …and a stroke back the other way starts from nothing, so the first
    // notch's worth of it comes down a rung.
    let back = |app: &mut App| {
        let frame = vec![
            list.clone(),
            roll(Unit::Point, -25.0, ctrl),
            roll(Unit::Point, -25.0, ctrl),
        ];
        run_frame_held(app, &ctx, ctrl, frame);
    };
    back(&mut app);
    assert_eq!(app.scale_of(), ViewScale::Compact);
}

/// The help sheet's card, where the frame puts it.
fn help_card(app: &App) -> egui::Rect {
    chrome::help_rect(
        screen(),
        layout_of(app).path.bottom() + ui::GAP,
        screen().bottom() - ui::GAP,
    )
}

/// The bulk rename's `Enter` renames, and so does its `Rename` button: the
/// pointer's way of saying what the keyboard's `Enter` says.
#[test]
fn the_bulk_cards_enter_and_rename_button_both_rename() {
    let ctx = egui::Context::default();
    let names = ["a.txt", "b.txt"];
    let mut app = Fixture::new("hint-bulk", &names);
    let now = Instant::now();
    run_frame(&mut app, &ctx, Vec::new());
    app.run(Command::SelectAll, 10, now);
    app.run(Command::Rename, 10, now);
    assert!(app.bulk_key(Chord::from_char('z').expect("z"), now));
    run_frame(&mut app, &ctx, Vec::new());
    assert!(app.bulk_key(Chord::plain(Key::Enter), now));
    assert!(app.dialog.is_none(), "Enter left the card up");
    assert!(
        names.iter().any(|name| !app.files.join(name).exists()),
        "Enter renamed nothing"
    );

    // The listing the second card is built from is the one the rename
    // left, not the one it started from.
    let inner = &mut app.app;
    settle(inner.tabs.active_mut(), &inner.scanner);
    app.run(Command::SelectAll, 10, now);
    app.run(Command::Rename, 10, now);
    assert!(app.bulk_key(Chord::from_char('y').expect("y"), now));
    run_frame(&mut app, &ctx, Vec::new());
    let Some(OverlayGeom::Bulk(geometry)) = overlay_of(&app) else {
        panic!("no bulk card");
    };
    click_at(&mut app, &ctx, geometry.actions[1].center());
    assert!(app.dialog.is_none(), "the Rename button left the card up");
    let listed: Vec<String> = std::fs::read_dir(&app.files)
        .expect("read the fixture")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert!(
        listed.iter().any(|name| name.contains('y')),
        "the Rename button renamed nothing: {listed:?}"
    );
}

// ── The which-key card, pressed ─────────────────────────────────────────

/// `keys` typed the way the window reports them, routed as though they
/// had been typed long enough ago for the which-key card to be due, and
/// then a frame to put it up.
fn hesitate_on(app: &mut App, ctx: &egui::Context, keys: &str) {
    for key in keys.chars() {
        app.pending_keys.push(Typed::Key(Press {
            repeat: false,
            chord: Chord::from_char(key),
            text: None,
        }));
    }
    let past = Instant::now() - df_core::keymap::WHICH_KEY_DELAY * 2;
    app.route_keys(10, past);
    run_frame(app, ctx, Vec::new());
    assert!(app.which.shown(), "the card is not up after `{keys}`");
}

/// The which-key card as the frame lays it out.
fn which_geometry(app: &App) -> crate::whichkey::Geometry {
    let measure = egui::Context::default();
    let mut out = None;
    let _ = measure.run_ui(Default::default(), |ui| {
        out = Some(crate::whichkey::geometry(
            ui.painter(),
            screen(),
            screen().bottom(),
            &app.which_rows,
            app.which.first(),
        ));
    });
    out.expect("measured")
}

/// Where the card's row for the key `next` is, and its index.
fn which_row(app: &App, next: char) -> (usize, egui::Rect) {
    let chord = Chord::from_char(next).expect("a key");
    let index = app
        .which_rows
        .iter()
        .position(|row| row.next == chord)
        .unwrap_or_else(|| panic!("no `{next}` row"));
    (index, which_geometry(app).rows[index])
}

/// Every text a frame drew, and where.
fn painted_text(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Rect)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(text) => out.push((
                text.galley.text().to_string(),
                egui::Rect::from_min_size(text.pos, text.galley.size()),
            )),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        walk(&clipped.shape, &mut out);
    }
    out
}

/// The rows the pointer is tested against are the rows on screen: each
/// row's key and label are painted inside the rect the hit test uses for
/// it, the rects stack a card row apart inside the card, and the card's
/// padding stays between them and its edge.
#[test]
fn the_which_key_rows_are_where_they_are_painted() {
    let ctx = egui::Context::default();
    let mut app = Fixture::new("which-rows", &["a.txt", "b.txt"]);
    // Places of its own: the shipped ones are only the folders this
    // machine's home has, and a bare home's fit in one column.
    let places: Vec<_> = ["h", "c", "d", "w"]
        .iter()
        .map(|key| df_core::config::Bookmark::row(key, "~", "Go home"))
        .collect();
    let warnings = app
        .keymap
        .apply_bookmarks(&places, Path::new("delightfile.toml"));
    assert!(warnings.is_empty(), "{warnings:?}");
    run_frame(&mut app, &ctx, Vec::new());
    hesitate_on(&mut app, &ctx, "g");
    let rows = app.which_rows.clone();
    assert!(rows.len() > 9, "one column is not the case this is about");
    let geometry = which_geometry(&app);
    assert_eq!(geometry.rows.len(), rows.len());

    let input = egui::RawInput {
        screen_rect: Some(screen()),
        focused: true,
        ..Default::default()
    };
    let output = ctx.run_ui(input, |ui| app.frame(ui));
    let painted = painted_text(&output.shapes);
    for (row, rect) in rows.iter().zip(&geometry.rows) {
        for text in [&row.keys, &row.label] {
            assert!(
                painted
                    .iter()
                    .any(|(drawn, at)| drawn == text && rect.contains_rect(*at)),
                "`{text}` is not painted inside its row {rect:?}"
            );
        }
        let inner = geometry.card.shrink(chrome::CARD_PAD);
        assert!(
            inner.contains_rect(*rect),
            "{rect:?} is in the card's padding"
        );
        assert!((rect.height() - chrome::CARD_ROW).abs() < 1e-3);
    }
    for pair in geometry.rows.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        assert!(
            !a.shrink(0.5).intersects(b.shrink(0.5)),
            "{a:?} overlaps {b:?}"
        );
    }
}

/// A click on the `g` card's `g` row is `g` pressed: the chord completes
/// to `cursor-top`, the card goes, and the row ripples. A press on the
/// card's padding is the card's, and lands on nothing under it.
#[test]
fn a_click_on_the_g_cards_g_row_goes_to_the_top() {
    let ctx = egui::Context::default();
    let mut app = Fixture::new("which-top", &["a.txt", "b.txt", "c.txt", "d.txt"]);
    run_frame(&mut app, &ctx, Vec::new());
    app.dir().set_cursor(3);
    hesitate_on(&mut app, &ctx, "g");

    let card = which_geometry(&app).card;
    click_at(&mut app, &ctx, card.min + egui::vec2(2.0, 2.0));
    assert_eq!(
        app.tab().cwd.dir.cursor(),
        3,
        "the padding moved the cursor"
    );
    assert!(app.keys.is_pending(), "the padding spent the chord");

    let (index, row) = which_row(&app, 'g');
    click_at(&mut app, &ctx, row.center());
    assert_eq!(app.tab().cwd.dir.cursor(), 0, "`g g` did not go to the top");
    assert!(!app.keys.is_pending(), "the chord is still held");
    assert!(!app.which.shown(), "the card stayed up");
    assert!(
        app.ripples
            .splashes(Control::WhichKey(index), Instant::now())
            .count()
            > 0,
        "the row took the press without a ripple"
    );
}

/// A row whose binding goes on is its next key alone: the chord stays
/// held, the card lists what finishes it from there, and a click on that
/// row finishes it.
#[test]
fn a_click_on_a_row_that_goes_on_brings_up_the_next_rows() {
    let ctx = egui::Context::default();
    let mut app = Fixture::new("which-deeper", &["a.txt", "b.txt", "c.txt"]);
    let seq = df_core::keymap::parse_sequence("g x y").expect("a sequence");
    app.keymap
        .register(
            Context::Files,
            seq,
            Command::CursorBottom,
            "To the bottom, the long way",
            df_core::keymap::When::Always,
        )
        .expect("g x y is free");
    run_frame(&mut app, &ctx, Vec::new());
    hesitate_on(&mut app, &ctx, "g");

    let (_, row) = which_row(&app, 'x');
    click_at(&mut app, &ctx, row.center());
    let x = Chord::from_char('x').expect("x");
    let g = Chord::from_char('g').expect("g");
    assert_eq!(app.keys.pending(), &[g, x], "the chord did not take `x`");
    let y = Chord::from_char('y').expect("y");
    assert_eq!(
        app.which_rows,
        vec![crate::whichkey::Row {
            keys: "y".to_string(),
            label: "To the bottom, the long way".to_string(),
            next: y,
            command: df_core::keymap::Command::CursorBottom,
        }]
    );
    assert!(app.which.shown(), "the card went with the chord still held");

    let (_, row) = which_row(&app, 'y');
    click_at(&mut app, &ctx, row.center());
    assert_eq!(app.tab().cwd.dir.cursor(), 2, "`g x y` did not run");
    assert!(!app.keys.is_pending());
}

/// A chord in a card's own table lists its own continuations: the spot's
/// `c` shows `c`, not whatever the last chord in the browser listed.
#[test]
fn the_spots_chord_lists_its_own_rows() {
    let ctx = egui::Context::default();
    let mut app = Fixture::new("which-spot", &["a.txt"]);
    run_frame(&mut app, &ctx, Vec::new());
    hesitate_on(&mut app, &ctx, "g");
    app.run(Command::Escape, 10, Instant::now());
    app.run(Command::Spot, 10, Instant::now());
    hesitate_on(&mut app, &ctx, "c");
    let keys: Vec<&str> = app.which_rows.iter().map(|row| row.keys.as_str()).collect();
    assert_eq!(keys, ["c"], "the card listed another chord's rows");
}

/// A file dropped on the window through winit — macOS's and Windows's
/// only drop-in — lands in the folder on screen when there is no row to
/// aim at: a copy, with the original left where it was.
#[test]
fn a_file_dropped_through_winit_is_copied_into_the_folder_on_screen() {
    let mut app = Fixture::new("winit-drop", &["a.txt"]);
    let elsewhere = app.files.with_file_name("elsewhere");
    std::fs::create_dir_all(&elsewhere).expect("a folder to drag from");
    let dropped = elsewhere.join("dropped.txt");
    std::fs::write(&dropped, b"from another program").expect("the file to drop");

    app.winit_drop(WindowEvent::DroppedFile(dropped.clone()), None);
    app.poll_data_device(Instant::now());
    let deadline = Instant::now() + Duration::from_secs(30);
    while !app.ops.is_empty() && Instant::now() < deadline {
        let events: Vec<TaskEvent> = app.task_events.try_iter().collect();
        for event in events {
            app.task_event(event, Instant::now());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(app.ops.is_empty(), "the copy never finished");
    assert_eq!(
        std::fs::read(app.files.join("dropped.txt")).ok(),
        Some(b"from another program".to_vec()),
        "the drop did not land in the folder on screen"
    );
    assert!(dropped.exists(), "a drop is a copy: the original stays");
}

/// What winit says of a drag, turned into what the device would have
/// said: the first file hovered enters, the rest move, a cancel leaves,
/// and a drop's files are one drop.
#[test]
fn winits_hovers_and_drops_read_as_the_devices_do() {
    use crate::platform::desktop::Event;
    let mut app = Fixture::new("winit-hover", &["a.txt"]);
    let (one, two) = (PathBuf::from("/tmp/one"), PathBuf::from("/tmp/two"));
    app.winit_drop(WindowEvent::HoveredFile(one.clone()), Some((10.0, 20.0)));
    app.winit_drop(WindowEvent::HoveredFile(two.clone()), Some((10.0, 20.0)));
    assert!(matches!(
        app.native_drops[..],
        [
            Event::Enter { ours: false, .. },
            Event::Motion { at: (10.0, 20.0) }
        ]
    ));
    app.poll_data_device(Instant::now());
    assert_eq!(
        app.incoming.as_ref().map(|incoming| incoming.at),
        Some(egui::pos2(10.0, 20.0))
    );
    // Hovered again with the drag already over the window: a motion.
    app.winit_drop(WindowEvent::HoveredFile(one.clone()), Some((30.0, 40.0)));
    assert!(matches!(app.native_drops[..], [Event::Motion { .. }]));
    app.winit_drop(WindowEvent::HoveredFileCancelled, None);
    app.poll_data_device(Instant::now());
    assert!(app.incoming.is_none(), "the cancel did not leave");

    app.winit_drop(WindowEvent::DroppedFile(one.clone()), None);
    app.winit_drop(WindowEvent::DroppedFile(two.clone()), None);
    match &app.native_drops[..] {
        [Event::Drop { paths, ours: false }] => assert_eq!(paths, &[one, two]),
        other => panic!("a drop of two files queued {other:?}"),
    }
    // Nothing to highlight without a position.
    app.native_drops.clear();
    app.winit_drop(WindowEvent::HoveredFile(PathBuf::from("/tmp/x")), None);
    assert!(app.native_drops.is_empty());
}

/// What a platform with no mounts of its own answers `M` with — an empty
/// listing (`platform::mounts::run` off Linux) — leaves the card up on its
/// Places and its connect row, where a failed listing would close it.
#[test]
fn an_empty_listing_leaves_the_places_and_the_connect_row() {
    use crate::mounts::{Answer, Item, Line, Reply, Request};
    let mut app = Fixture::new("empty-listing", &["a.txt"]);
    // No services, so the card's cloud rows read nothing of this machine.
    app.vfs = Some(Arc::new(df_core::vfs::Vfs::with_config(
        df_core::vfs::VfsConfig::default(),
        Vec::new(),
        Arc::new(|| {}),
    )));
    let (worker, asked, answers) = crate::mounts::Mounts::detached();
    app.udisks = Some(worker);
    app.open_mounts();
    assert_eq!(asked.try_recv().ok(), Some(Request::List));
    answers
        .send(Answer {
            to: Request::List,
            reply: Reply::Listing {
                devices: Vec::new(),
                phones: Vec::new(),
                shares: Vec::new(),
            },
        })
        .expect("the app is listening");
    app.poll_mounts(Instant::now());
    let card = app.mounts.as_ref().expect("the card stayed up");
    assert!(!card.loading);
    let lines = card.lines();
    assert!(lines.contains(&Line::Empty("No drives connected")));
    assert!(lines.contains(&Line::Item(Item::Connect)));
    assert!(lines.contains(&Line::Section("Places")));
}
