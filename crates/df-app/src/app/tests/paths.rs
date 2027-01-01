//! `Go to:`: the path it opens with, and the folders listed under it as one
//! is typed.

use super::*;

const FOLDERS: [&str; 5] = [
    ".hidden",
    "child folder 1",
    "child folder 2",
    "child folder 10",
    "Other",
];

struct Typing {
    app: Fixture,
    ctx: egui::Context,
}

impl Typing {
    /// `Ctrl+l` on a folder with [`FOLDERS`] and a file in it.
    fn open(name: &str) -> Typing {
        let mut app = Fixture::with_folders(name, &["child.txt"], &FOLDERS);
        let ctx = egui::Context::default();
        run_frame(&mut app, &ctx, Vec::new());
        let mut typing = Typing { app, ctx };
        typing.press(Chord::ctrl(Key::Char('l')));
        typing
    }

    fn press(&mut self, chord: Chord) {
        self.app.pending_keys.push(Typed::Key(Press {
            repeat: false,
            chord: Some(chord),
            text: None,
        }));
        self.frame();
    }

    /// A frame, and then as many as the folder's read takes to land.
    fn frame(&mut self) {
        run_frame(&mut self.app, &self.ctx, Vec::new());
        let until = Instant::now() + Duration::from_secs(10);
        while self.app.path_menu.reading() {
            assert!(Instant::now() < until, "the folder was never read");
            std::thread::sleep(Duration::from_millis(1));
            self.app.path_menu.poll();
        }
        run_frame(&mut self.app, &self.ctx, Vec::new());
    }

    /// `text` typed over the whole path.
    fn type_over(&mut self, text: &str) {
        let end = self.query().chars().count();
        if let Some(prompt) = &mut self.app.prompt {
            prompt.buffer.set_selection(0, end);
        }
        self.app.prompt_text(text);
        self.frame();
    }

    /// The fixture's folder with a separator after it, and `rest`.
    fn under(&self, rest: &str) -> String {
        format!(
            "{}{}{rest}",
            self.app.files.display(),
            std::path::MAIN_SEPARATOR
        )
    }

    fn query(&self) -> String {
        let prompt = self.app.prompt.as_ref().expect("the prompt is open");
        prompt.query().to_string()
    }

    fn lit(&self) -> Option<&str> {
        self.app.path_menu.listed().1
    }

    fn names(&self) -> Vec<&str> {
        self.app.path_menu.listed().0
    }
}

/// `Ctrl+l` opens on the whole path selected, so the first letter replaces it;
/// `End` keeps it and goes on from its end.
#[test]
fn the_path_opens_selected_and_typing_replaces_it() {
    let mut t = Typing::open("path-selected");
    let here = t.app.files.to_string_lossy().into_owned();
    assert_eq!(t.query(), here);
    let prompt = t.app.prompt.as_ref().expect("open");
    assert_eq!(prompt.buffer.selection(), Some(0..here.chars().count()));
    assert!(t.names().is_empty(), "nothing is typed yet");

    t.press(Chord::plain(Key::Char('x')));
    assert_eq!(t.query(), "x");

    t.press(Chord::plain(Key::Escape));
    t.press(Chord::ctrl(Key::Char('l')));
    t.press(Chord::plain(Key::End));
    t.press(Chord::plain(Key::Char('x')));
    assert_eq!(t.query(), format!("{here}x"));
}

/// A path ending in a separator lists every folder in it, in the panes' order,
/// without the files and the hidden ones; letters narrow it in any case, a dot
/// brings the hidden ones, and a caret back in the line takes the list away.
#[test]
fn a_typed_path_lists_the_folders_it_could_go_on_to() {
    let mut t = Typing::open("path-list");
    t.type_over(&t.under(""));
    let all = [
        "child folder 1",
        "child folder 2",
        "child folder 10",
        "Other",
    ];
    assert_eq!(t.names(), all);
    assert_eq!(t.lit(), None, "`Enter` goes to the folder as typed");

    t.type_over(&t.under("OTH"));
    assert_eq!(t.names(), ["Other"]);
    t.type_over(&t.under("."));
    assert_eq!(t.names(), [".hidden"]);
    assert_eq!(t.lit(), None, "`.` is this folder");
    t.type_over("chi");
    assert_eq!(t.names().len(), 3, "relative to the folder on screen");
    t.type_over(&t.under("nothing"));
    assert!(t.names().is_empty());
    assert!(t.app.path_menu.geometry().is_none(), "no empty card");
    t.type_over("sftp://host/chi");
    assert!(t.names().is_empty(), "a server is not read for this");

    t.type_over(&t.under("chi"));
    t.press(Chord::plain(Key::ArrowLeft));
    assert!(t.names().is_empty(), "the caret is not at the end");
    t.press(Chord::plain(Key::End));
    assert_eq!(t.names().len(), 3);

    t.press(Chord::plain(Key::Escape));
    assert!(t.app.prompt.is_none(), "one `Esc` closes both");
    assert!(t.app.path_menu.geometry().is_none());
}

/// `Enter` takes the lit row: the first one for half a name, whichever the
/// arrows lit for anything, and none for a name that is whole.
#[test]
fn enter_goes_to_the_lit_folder() {
    let mut t = Typing::open("path-enter");
    t.type_over(&t.under("chi"));
    assert_eq!(t.lit(), Some("child folder 1"));
    t.press(Chord::plain(Key::ArrowDown));
    assert_eq!(t.lit(), Some("child folder 2"));
    t.press(Chord::plain(Key::Enter));
    assert!(t.app.prompt.is_none());
    assert_eq!(t.app.cwd(), t.app.files.join("child folder 2"));

    // A whole name, though others start with it, and round the ends.
    t.press(Chord::ctrl(Key::Char('l')));
    t.type_over(&t.under("child folder 1"));
    assert_eq!(t.names(), ["child folder 1", "child folder 10"]);
    assert_eq!(t.lit(), None);
    t.press(Chord::plain(Key::ArrowUp));
    assert_eq!(t.lit(), Some("child folder 10"));
    t.press(Chord::plain(Key::ArrowDown));
    assert_eq!(t.lit(), Some("child folder 1"));
    t.type_over(&t.under("child folder 1"));
    t.press(Chord::plain(Key::Enter));
    assert_eq!(t.app.cwd(), t.app.files.join("child folder 1"));

    // A file's whole name is the file, as it was before there was a list.
    t.press(Chord::ctrl(Key::Char('l')));
    t.type_over(&t.under("child.txt"));
    t.press(Chord::plain(Key::Enter));
    assert!(t.app.prompt.is_none());
    assert_eq!(t.app.cwd(), t.app.files);
}

/// `Tab` writes the lit folder, or the first, with a separator after it, and
/// the folders inside it are listed next.
#[test]
fn tab_writes_the_folder_and_goes_on_inside_it() {
    let mut t = Typing::open("path-tab");
    let inner = t.app.files.join("child folder 2").join("inner");
    std::fs::create_dir(&inner).expect("make a folder");
    t.type_over(&t.under("CHI"));
    t.press(Chord::plain(Key::ArrowDown));
    t.press(Chord::plain(Key::Tab));
    let sep = std::path::MAIN_SEPARATOR;
    assert_eq!(t.query(), t.under(&format!("child folder 2{sep}")));
    assert_eq!((t.names(), t.lit()), (vec!["inner"], None));
    t.press(Chord::plain(Key::Tab));
    assert!(t.query().ends_with(&format!("inner{sep}")), "{}", t.query());
    t.press(Chord::plain(Key::Tab));
    assert!(t.query().ends_with(&format!("inner{sep}")), "nothing in it");
    t.press(Chord::plain(Key::Enter));
    assert_eq!(t.app.cwd(), inner);
}

/// A click on a row goes there; one on the card's padding does nothing, and
/// neither reaches the listing under the card. A click past it closes both.
#[test]
fn a_click_on_a_listed_folder_goes_there() {
    let mut t = Typing::open("path-click");
    t.type_over(&t.under(""));
    let list = t.app.path_menu.geometry().expect("the list is up").clone();
    let pad = list.card.min + egui::vec2(3.0, 3.0);
    click_at(&mut t.app, &t.ctx, pad);
    assert!(t.app.prompt.is_some(), "the padding closed it");
    assert_eq!(t.app.cwd(), t.app.files);

    click_at(&mut t.app, &t.ctx, list.rows[1].center());
    assert!(t.app.prompt.is_none());
    assert_eq!(t.app.cwd(), t.app.files.join("child folder 2"));

    t.press(Chord::ctrl(Key::Char('l')));
    t.type_over(&t.under(""));
    let outside = layout_of(&t.app).list.center_bottom() - egui::vec2(0.0, 20.0);
    click_at(&mut t.app, &t.ctx, outside);
    assert!(t.app.prompt.is_none());
    assert!(t.app.path_menu.geometry().is_none());
}

/// More folders than fit: the arrows bring the lit one into view, and the
/// wheel over the card scrolls it and not the listing under it.
#[test]
fn a_long_list_scrolls() {
    let mut t = Typing::open("path-long");
    let long = t.app.files.join("child folder 1");
    for n in 0..30 {
        std::fs::create_dir(long.join(format!("f{n}"))).expect("make a folder");
    }
    t.type_over(&t.under("child folder 1"));
    t.press(Chord::plain(Key::Tab));
    assert_eq!(t.names().len(), 30);
    let list = t.app.path_menu.geometry().expect("up").clone();
    assert_eq!(list.rows.len(), crate::pathmenu::ROWS);
    assert!(t.app.path_menu.bar().is_some());

    let at = list.rows[2].center();
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -24.0 * 5.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    };
    run_frame(
        &mut t.app,
        &t.ctx,
        vec![egui::Event::PointerMoved(at), wheel],
    );
    let scrolled = t.app.path_menu.bar().expect("a bar").thumb.top();
    assert!(
        scrolled > list.rows[0].top() + 10.0,
        "the wheel did nothing"
    );

    t.press(Chord::plain(Key::ArrowUp));
    assert_eq!(t.lit(), Some("f29"));
    click_at(
        &mut t.app,
        &t.ctx,
        list.rows[crate::pathmenu::ROWS - 1].center(),
    );
    assert_eq!(
        t.app.cwd(),
        long.join("f29"),
        "the last row drawn is the lit one"
    );
}
