//! delightfile — a native, GPU-rendered, keyboard-first file manager (PLAN
//! §1), for Wayland first and for macOS and Windows behind the platform seam
//! (`plans/other-platforms/`).
//!
//! Phase 1 is the browser: three miller columns, a cursor that obeys
//! `scrolloff`, the yazi keymap driving it, and a directory model that keeps up
//! with the filesystem underneath it. Everything hangs off the two decisions
//! made in Phase 0 — the `Wake` user event as the single cross-thread wakeup,
//! and workers being startable before the window exists.
//!
//! On Windows the executable is a windows-subsystem program, so no console
//! opens beside the window; `main` joins the console of a terminal that
//! started it (`platform::process::attach_parent_console`), so `--help` and
//! `--version` still print there. This attribute is the one `cfg` outside
//! `platform/` the ground rules allow; the unit-test build keeps the console
//! subsystem, being a test runner and not the program.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod app;
/// Following the desktop between light and dark (`[flavor] mode = "auto"`).
mod appearance;
mod archive;
mod bulk;
mod chrome;
mod cli;
mod clipboard;
/// What a panic leaves behind: a report beside the journal, said at the next start.
mod crash;
/// CUPS's printers and the `lp` call (`crate::printcard`, `crate::print`).
mod cups;
mod dialog;
mod divider;
mod dnd;
mod finder;
mod flip;
mod focus;
mod folders;
mod format;
mod fuzzy;
/// The chrome's symbols, drawn when no face can.
mod glyphs;
mod graphics;
mod grid;
mod help;
/// The undo history card (PLAN §5).
mod history;
mod hits;
mod hover;
mod icons;
mod input;
mod keys;
/// The row icons, drawn when no icon face is loaded.
mod marks;
mod menu;
mod motion;
mod mounts;
mod mouse;
mod op;
mod open;
mod overlay;
mod panel;
mod pathmenu;
mod permissions;
/// Photo edits over a selection, done by delightviewer's headless modes.
mod photoedit;
/// Everything that differs by operating system, behind one set of names.
mod platform;
mod playback;
mod preview;
/// Printing a file: the PDF that goes to the printer (`builtin:print`).
mod print;
/// The print card: printer, copies, pages, paper (`crate::print`'s choices).
mod printcard;
/// Remote services browsed as directories (PLAN §7.6).
mod remote;
mod ripple;
mod scrollbar;
mod search;
mod select;
mod sidebar;
mod spot;
mod style;
mod sync;
mod tab;
mod tabs;
mod tags;
mod theme;
mod toast;
/// The trash, browsed as a directory (PLAN §7.4).
mod trashview;
mod tray;
mod ui;
mod usage;
mod viewport;
/// More than one window (PLAN §2): `Ctrl+N`, and dragging a tab out.
mod watchdog;
mod whichkey;
mod window;

use winit::event_loop::EventLoop;

/// The only thing anyone sends the event loop: "a worker has something".
///
/// Zero-sized on purpose. It carries no payload because it is not a message —
/// results travel on the workers' own channels, and this is just the bell that
/// tells the loop to go and look. That keeps the loop's wakeup path one branch
/// wide no matter how many kinds of worker exist (PLAN §1).
#[derive(Debug, Clone, Copy)]
pub struct Wake;

fn main() {
    // Before anything is written: on Windows the streams point nowhere until
    // the terminal that started us, if one did, is joined.
    platform::process::attach_parent_console();
    // Milliseconds, not seconds. PLAN §6's cold-start audit is a measurement of
    // the first few hundred milliseconds of the process — "window mapped" and
    // "first listing" land in the same second as the launch, so a
    // second-resolution timestamp cannot express the answer at all.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp_millis()
        .init();
    // Before the `op` and `--portal` branches, so a panic in any mode leaves
    // a report (`crash`).
    crash::install();

    // `delightfile op …`: the file operations without a window, before
    // anything that would open a display connection (see `op`).
    let mut raw = std::env::args_os().skip(1).peekable();
    if raw.peek().is_some_and(|first| first == "op") {
        std::process::exit(op::run(raw.skip(1).collect()));
    }

    let args = match cli::parse(std::env::args_os().skip(1)) {
        cli::Outcome::Run(args) => args,
        // Before the event loop: the backend has no window, and building a
        // loop would open a Wayland connection it never uses.
        cli::Outcome::Portal => std::process::exit(platform::portal::run()),
        cli::Outcome::Print(text) => {
            print!("{text}");
            return;
        }
        cli::Outcome::Fail(message) => {
            eprintln!("error: {message}");
            std::process::exit(2);
        }
    };

    let event_loop = match EventLoop::<Wake>::with_user_event().build() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("error: could not start the event loop: {e}");
            std::process::exit(1);
        }
    };
    // Built before the window (PLAN §6's cold-start ordering): the directory
    // read is already in flight while wgpu is still negotiating an adapter, and
    // it can only be started once there is something for it to wake.
    let waker = app::Waker::new(event_loop.create_proxy());

    let mut app = app::App::new(waker, args);
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
