//! Input methods in every text field: a commit lands at the caret whole and
//! runs nothing, a composition is drawn at the caret and typed into nothing,
//! and the window asks for the input method only while a field has the
//! keyboard, beside its caret. A click in a field lands on the character under
//! it while something is being composed there too.

use super::*;
use crate::bulk::Focus;
use crate::input::{Composition, Field, Splice};
use df_core::rename::editor::Pos;
use winit::event::Ime;

/// Every text field, by the way it is opened.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Case {
    /// `r`: the prompt in the popup over the row.
    Rename,
    /// `f`: the prompt on the top row.
    Filter,
    /// `f` in the help sheet: the prompt in the sheet's heading.
    HelpFilter,
    /// The command palette's query, which the finder and the jump card share.
    Palette,
    /// The search panel's query.
    Search,
    /// The bulk rename card's template.
    Template,
    /// The bulk rename card's rows.
    Rows,
}

const CASES: [Case; 7] = [
    Case::Rename,
    Case::Filter,
    Case::HelpFilter,
    Case::Palette,
    Case::Search,
    Case::Template,
    Case::Rows,
];

impl Case {
    /// The field [`App::text_field`] should name while this one is open.
    fn field(self) -> Field {
        match self {
            Case::Rename => Field::Prompt(PromptKind::Rename),
            Case::Filter => Field::Prompt(PromptKind::Filter),
            Case::HelpFilter => Field::Prompt(PromptKind::HelpFilter),
            Case::Palette => Field::Finder,
            Case::Search => Field::Search,
            Case::Template => Field::Bulk(Focus::Template),
            Case::Rows => Field::Bulk(Focus::Rows),
        }
    }
}

fn bulk(app: &App) -> &crate::bulk::Bulk {
    match &app.dialog {
        Some(Dialog::Bulk(bulk)) => bulk,
        _ => panic!("the bulk rename card is open"),
    }
}

fn bulk_mut(app: &mut App) -> &mut crate::bulk::Bulk {
    match &mut app.dialog {
        Some(Dialog::Bulk(bulk)) => bulk,
        _ => panic!("the bulk rename card is open"),
    }
}

/// The window on two files, with `case`'s field open on `alpha.txt` and its
/// caret after `alpha`, and a frame drawn.
fn open(name: &str, case: Case) -> (Fixture, egui::Context) {
    let mut app = Fixture::new(&format!("ime-{name}-{case:?}"), &["alpha.txt", "beta.txt"]);
    let ctx = egui::Context::default();
    run_frame(&mut app, &ctx, Vec::new());
    let now = Instant::now();
    let text = || InputBuffer::new("alpha.txt", 5);
    match case {
        Case::Rename | Case::Filter | Case::HelpFilter => {
            match case {
                Case::Rename => {
                    cursor_to(&mut app, "alpha.txt");
                    app.run(Command::Rename, 10, now);
                }
                Case::Filter => app.run(Command::Filter, 10, now),
                _ => {
                    app.run(Command::Help, 10, now);
                    app.open_prompt(PromptKind::HelpFilter);
                }
            }
            app.prompt.as_mut().expect("the prompt is open").buffer = text();
        }
        Case::Palette => {
            app.run(Command::CommandPalette, 10, now);
            app.finder.as_mut().expect("the palette is open").buffer = text();
        }
        Case::Search => {
            app.run(Command::SearchName, 10, now);
            app.search
                .as_mut()
                .expect("the search panel is open")
                .buffer = text();
        }
        Case::Template | Case::Rows => {
            for file in ["alpha.txt", "beta.txt"] {
                cursor_to(&mut app, file);
                app.run(Command::ToggleSelect, 10, now);
            }
            app.run(Command::Rename, 10, now);
            let bulk = bulk_mut(&mut app);
            if case == Case::Template {
                bulk.template = text();
                bulk.focus = Focus::Template;
            } else {
                // Row 0 is `alpha.txt`: the card opens on `{name}{ext}`.
                bulk.click_row(Pos { row: 0, col: 5 }, 5, 1, false, false);
            }
        }
    }
    run_frame(&mut app, &ctx, Vec::new());
    assert_eq!(
        app.text_field().map(|field| field.field),
        Some(case.field()),
        "{case:?} has the keyboard"
    );
    assert_eq!(read(&app, case), ("alpha.txt".to_string(), 5), "{case:?}");
    (app, ctx)
}

/// The field's text, and its caret in chars.
fn read(app: &App, case: Case) -> (String, usize) {
    match case {
        Case::Rename | Case::Filter | Case::HelpFilter => {
            let prompt = app.prompt.as_ref().expect("the prompt is open");
            (prompt.query().to_string(), prompt.buffer.cursor())
        }
        Case::Palette => {
            let finder = app.finder.as_ref().expect("the palette is open");
            (finder.buffer.text().to_string(), finder.buffer.cursor())
        }
        Case::Search => {
            let search = app.search.as_ref().expect("the search panel is open");
            (search.buffer.text().to_string(), search.buffer.cursor())
        }
        Case::Template => {
            let bulk = bulk(app);
            (bulk.template.text().to_string(), bulk.template.cursor())
        }
        Case::Rows => {
            let bulk = bulk(app);
            let line = bulk.editor.line(0).unwrap_or_default().to_string();
            (line, bulk.editor.primary().head.col)
        }
    }
}

/// One frame, and what it asked of the input method.
fn frame(app: &mut App, ctx: &egui::Context) -> Option<egui::output::IMEOutput> {
    let input = egui::RawInput {
        screen_rect: Some(screen()),
        focused: true,
        ..Default::default()
    };
    ctx.run_ui(input, |ui| app.frame(ui)).platform_output.ime
}

fn commit(app: &mut App, text: &str) {
    app.ime(&Ime::Commit(text.to_string()));
}

fn preedit(app: &mut App, text: &str) {
    app.ime(&Ime::Preedit(
        text.to_string(),
        Some((text.len(), text.len())),
    ));
}

fn key(app: &mut App, key: Key) {
    app.pending_keys.push(Typed::Key(Press {
        repeat: false,
        chord: Some(Chord::plain(key)),
        text: None,
    }));
}

/// `私は` committed with the caret in the middle of `alpha.txt` lands there,
/// whole, with the caret after it — in every field.
#[test]
fn a_commit_lands_at_the_caret_in_every_field() {
    for case in CASES {
        let (mut app, ctx) = open("commit", case);
        commit(&mut app, "私は");
        run_frame(&mut app, &ctx, Vec::new());
        assert_eq!(
            read(&app, case),
            ("alpha私は.txt".to_string(), 7),
            "{case:?}"
        );
        assert_eq!(app.composition, None, "{case:?}");
    }
}

/// A composition goes into no field's text, is what the field with the
/// keyboard is told to draw, and is drawn: the caret the window gives the
/// input method has moved right by its width.
#[test]
fn a_composition_is_drawn_in_every_field_and_typed_into_none() {
    for case in CASES {
        let (mut app, ctx) = open("preedit", case);
        let before = frame(&mut app, &ctx).expect("the field asks for the input method");
        preedit(&mut app, "私は");
        let during = frame(&mut app, &ctx).expect("…and still does");
        assert_eq!(read(&app, case), ("alpha.txt".to_string(), 5), "{case:?}");
        assert_eq!(
            app.composing(case.field()),
            Some(&Composition {
                text: "私は".to_string(),
                cursor: Some((6, 6)),
            }),
            "{case:?}"
        );
        assert!(
            during.cursor_rect.left() > before.cursor_rect.left() + 4.0,
            "{case:?}: the caret stands after the composition, {before:?} then {during:?}"
        );
    }
}

/// A commit after a composition ends it, and so does the input method
/// switching off.
#[test]
fn a_commit_or_the_input_method_going_off_ends_the_composition() {
    for case in CASES {
        let (mut app, ctx) = open("ends", case);
        preedit(&mut app, "わたし");
        assert!(app.composing(case.field()).is_some(), "{case:?}");
        commit(&mut app, "私");
        assert_eq!(app.composition, None, "{case:?}: the commit ends it");
        run_frame(&mut app, &ctx, Vec::new());
        assert_eq!(read(&app, case).0, "alpha私.txt", "{case:?}");

        preedit(&mut app, "は");
        assert!(app.composing(case.field()).is_some(), "{case:?}");
        app.ime(&Ime::Disabled);
        assert_eq!(app.composition, None, "{case:?}: `Disabled` ends it");

        // An empty composition is the input method saying there is none.
        preedit(&mut app, "は");
        preedit(&mut app, "");
        assert_eq!(app.composition, None, "{case:?}: an empty one ends it");
        assert_eq!(read(&app, case).0, "alpha私.txt", "{case:?}");
    }
}

/// `Esc` closes the field, the composition goes with it, and the window stops
/// asking for the input method.
#[test]
fn closing_the_field_ends_the_composition() {
    for case in CASES {
        let (mut app, ctx) = open("close", case);
        preedit(&mut app, "わたし");
        key(&mut app, Key::Escape);
        let asked = frame(&mut app, &ctx);
        assert_eq!(app.text_field(), None, "{case:?}: `Esc` closed it");
        assert_eq!(app.composition, None, "{case:?}");
        assert!(asked.is_none(), "{case:?}: no field, no input method");
    }
}

/// The keyboard going from one field to another leaves the composition
/// behind: the palette opened over the search panel does not show what was
/// being composed in the search. The input method, still on and still holding
/// it, is told to drop it, on that one frame.
#[test]
fn the_keyboard_moving_to_another_field_ends_the_composition() {
    let (mut app, ctx) = open("moves", Case::Search);
    preedit(&mut app, "わたし");
    app.run(Command::CommandPalette, 10, Instant::now());
    assert_eq!(
        app.composing(Field::Finder),
        None,
        "not drawn in the palette"
    );
    let asked = frame(&mut app, &ctx).expect("the palette asks for the input method");
    assert_eq!(app.composition, None);
    assert!(asked.should_interrupt_composition, "{asked:?}");
    let after = frame(&mut app, &ctx).expect("…and still does");
    assert!(!after.should_interrupt_composition, "once: {after:?}");

    // A composition still in its own field is left alone.
    preedit(&mut app, "わたし");
    let kept = frame(&mut app, &ctx).expect("asked for");
    assert!(app.composition.is_some());
    assert!(!kept.should_interrupt_composition, "{kept:?}");
}

/// A one-character commit is a character in the field, not a key: `é` has no
/// key here, and `q` committed by an input method is not a quit.
#[test]
fn a_one_character_commit_is_typed_and_runs_nothing() {
    for case in CASES {
        let (mut app, ctx) = open("one", case);
        commit(&mut app, "é");
        commit(&mut app, "q");
        run_frame(&mut app, &ctx, Vec::new());
        assert_eq!(read(&app, case), ("alphaéq.txt".to_string(), 7), "{case:?}");
        assert!(app.quit.is_none(), "{case:?}: `q` did not quit");
        assert_eq!(
            app.text_field().map(|field| field.field),
            Some(case.field()),
            "{case:?}: the field is still open"
        );
    }
}

/// A commit and the `Enter` after it, before the same frame: the commit is in
/// the field when `Enter` submits it. Once for the prompt's door and once for
/// the bulk rename card's.
#[test]
fn a_commit_before_enter_is_in_what_enter_submits() {
    let (mut app, _ctx) = open("enter", Case::Rename);
    commit(&mut app, "私は");
    key(&mut app, Key::Enter);
    app.route_keys(10, Instant::now());
    assert!(app.prompt.is_none(), "`Enter` renamed");
    assert!(
        app.files.join("alpha私は.txt").exists(),
        "under the new name"
    );

    let (mut app, _ctx) = open("enter", Case::Rows);
    commit(&mut app, "私");
    key(&mut app, Key::Enter);
    app.route_keys(10, Instant::now());
    assert!(app.dialog.is_none(), "`Enter` renamed");
    assert!(app.files.join("alpha私.txt").exists(), "under the new name");
    assert!(
        app.files.join("beta.txt").exists(),
        "and the other is as it was"
    );
}

/// With the list holding the keyboard the window does not ask for the input
/// method, and a commit or a composition that comes anyway does nothing: no
/// letter typed, no command run, no field opened.
#[test]
fn with_no_field_the_input_method_is_off_and_a_stray_commit_does_nothing() {
    let mut app = Fixture::new("ime-stray", &["alpha.txt", "beta.txt"]);
    let ctx = egui::Context::default();
    assert!(
        frame(&mut app, &ctx).is_none(),
        "not asked for over the list"
    );
    assert_eq!(app.text_field(), None);
    let before = app.cursor_mark();

    preedit(&mut app, "わたし");
    commit(&mut app, "q");
    commit(&mut app, "私は");
    assert_eq!(app.composition, None);
    assert!(app.pending_keys.is_empty(), "nothing queued");
    let asked = frame(&mut app, &ctx);
    assert!(asked.is_none());
    assert!(app.quit.is_none(), "`q` did not quit");
    assert!(app.prompt.is_none() && app.dialog.is_none() && app.finder.is_none());
    assert_eq!(app.cursor_mark(), before, "the cursor did not move");
    assert!(app.tab().cwd.dir.filter().is_empty(), "nothing filtered");

    // …and the help sheet, which takes the keyboard without a field in it,
    // is the list's case too.
    app.run(Command::Help, 10, Instant::now());
    assert!(
        frame(&mut app, &ctx).is_none(),
        "not asked for over the sheet"
    );
}

/// With a field open the window asks for the input method, at its caret: in
/// `rect` too, since that is what egui-winit puts the candidate window by. The
/// caret is drawn, and inside the window.
#[test]
fn every_field_asks_for_the_input_method_at_its_caret() {
    for case in CASES {
        let (mut app, ctx) = open("asks", case);
        let asked = frame(&mut app, &ctx).expect("the field asks for the input method");
        assert!(asked.cursor_rect.is_positive(), "{case:?}: {asked:?}");
        assert!(
            screen().contains_rect(asked.cursor_rect),
            "{case:?}: the caret is in the window, {asked:?}"
        );
        assert_eq!(asked.rect, asked.cursor_rect, "{case:?}");
        assert!(!asked.should_interrupt_composition, "{case:?}");
        // The same answer a composition is drawn from.
        let field = app.text_field().expect("a field has the keyboard");
        assert_eq!(field.field, case.field(), "{case:?}");
        assert_eq!(field.caret, Some(asked.cursor_rect), "{case:?}");
    }
}

/// Put `case`'s caret, a bulk rename field's, at char `col` of `alpha.txt`.
fn caret_to(app: &mut App, case: Case, col: usize) {
    let bulk = bulk_mut(app);
    match case {
        Case::Template => bulk.template = InputBuffer::new("alpha.txt", col),
        _ => bulk.click_row(Pos { row: 0, col }, col, 1, false, false),
    }
}

/// A click in the bulk rename card's template, and on its primary row, while
/// something is being composed there, lands on the letter drawn under the
/// pointer: right of the composition, the click is measured on the line with
/// it in, not on the field's own text, where the same x is further along.
/// A click on the composition itself is the caret it is going in at.
#[test]
fn a_click_past_a_composition_lands_on_the_letter_under_it() {
    for case in [Case::Template, Case::Rows] {
        let (mut app, ctx) = open("click", case);
        // One monospace letter's width, from the caret before and after `.`.
        let before = frame(&mut app, &ctx).expect("asked for").cursor_rect;
        caret_to(&mut app, case, 6);
        let after = frame(&mut app, &ctx).expect("asked for").cursor_rect;
        let letter = after.left() - before.left();
        assert!(letter > 2.0, "{case:?}: {before:?} then {after:?}");
        caret_to(&mut app, case, 5);
        frame(&mut app, &ctx);

        // `alpha` `わたし` `.txt`, the caret at the composition's end, which
        // is where `.` starts. A little past the `.` is the boundary after it.
        preedit(&mut app, "わたし");
        let caret = frame(&mut app, &ctx).expect("asked for").cursor_rect;
        let at = egui::pos2(caret.left() + letter * 1.2, caret.center().y);
        click_at(&mut app, &ctx, at);
        assert_eq!(read(&app, case), ("alpha.txt".to_string(), 6), "{case:?}");
        assert!(app.composing(case.field()).is_some(), "{case:?}");

        // On the composition: the caret it goes in at. A fresh click, not
        // the second of a double.
        caret_to(&mut app, case, 5);
        let caret = frame(&mut app, &ctx).expect("asked for").cursor_rect;
        let at = egui::pos2(caret.left() - letter * 1.2, caret.center().y);
        app.clicks = crate::mouse::Clicks::new();
        click_at(&mut app, &ctx, at);
        assert_eq!(read(&app, case), ("alpha.txt".to_string(), 5), "{case:?}");
    }
}

/// The splice between a field's text and the line it draws: indices before
/// the caret stay, indices after it move past the composition, and anywhere
/// inside the composition is the caret.
#[test]
fn the_splice_moves_indices_past_the_composition_and_back() {
    let composition = Composition {
        text: "わたし".to_string(),
        cursor: Some((3, 3)),
    };
    let (shown, splice) = Splice::of("alpha.txt", 5, Some(&composition));
    assert_eq!(shown, "alphaわたし.txt");
    assert_eq!(splice.composed(), 5..8);
    assert_eq!(splice.caret(), 6, "the input method's cursor, after `わ`");
    assert_eq!(splice.shown(5), 5, "the caret's boundary is before it");
    assert_eq!(splice.shown(6), 9);
    assert_eq!(splice.typed(9), 6);
    assert_eq!(splice.typed(7), 5, "inside it is the caret");
    assert_eq!(splice.typed(2), 2);

    // No cursor is the end of the composition, and a cursor inside a
    // character is taken as none rather than sliced.
    let end = Composition {
        text: "わたし".to_string(),
        cursor: None,
    };
    assert_eq!(end.caret(), 3);
    let torn = Composition {
        text: "わたし".to_string(),
        cursor: Some((0, 1)),
    };
    assert_eq!(torn.caret(), 3);

    let (plain, none) = Splice::of("alpha.txt", 5, None);
    assert_eq!(plain, "alpha.txt");
    assert_eq!((none.caret(), none.shown(7), none.typed(7)), (5, 7, 7));
}
