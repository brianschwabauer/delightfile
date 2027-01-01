//! The event loop: winit's [`ApplicationHandler`] and the one place a frame is
//! decided on.
//!
//! The rule this file exists to enforce (PLAN §1) is **repaint on event, never
//! poll**. `ControlFlow::Wait` is the resting state; a frame happens because
//! something happened — a key, a pointer move, a resize, a worker ringing the
//! [`Wake`](crate::Wake) bell — or because an animation asked for its next one
//! by a deadline (`ControlFlow::WaitUntil`). An idle delightfile costs zero
//! repaints, and every animation added later has to be able to say when it has
//! arrived, or it breaks that.
//!
//! It is also the router: keystrokes arrive as winit events, become df-core
//! [`Chord`]s, and go through the keymap registry to a [`Command`] that this
//! file executes against the model. Phase 1 implements the browsing subset;
//! everything else is logged and ignored, which is deliberate — a command that
//! silently did *nearly* the right thing would be worse than one that has not
//! landed yet.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use df_core::config::{
    Appearance, Config, LineMode, MgrConfig, SortBy, Theme, ThemeMode, ViewScale,
};
use df_core::fs::{random_seed, FindDirection, Scanner, SortOptions, WatchEvent, Watcher};
use df_core::input::{InputAction, InputBuffer};
use df_core::keymap::{
    Chord, Command, Context, ContextStack, Dispatch, Key, KeymapState, Registry, WhenFlags,
};
use df_core::ops::journal::{Fingerprint, Journal, MovedPath, OpRecord, Redo, RedoCopy};
use df_core::ops::paste::{plan_paste, Clipboard, PasteMode};
use df_core::ops::{DeleteJob, LinkKind, Outcome, PasteJob, TrashJob};
use df_core::preview::PreviewKind;
use df_core::state::{Panes, Side, StateStore, View};
use df_core::tasks::{FnJob, Lane, TaskCtx, TaskEngine, TaskEvent, TaskId, TaskState};
use df_core::text::grouped;

use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::WindowId;

use crate::archive::ExtractMode;
use crate::chrome;
use crate::cli::PickMode;
use crate::dialog::{self, Confirm, ConfirmKind, ConflictDialog};
use crate::divider::{Divider, Dividers};
use crate::dnd;
use crate::finder::{self, Finder, Source};
use crate::flip::{self, Flip, Snapshot};
use crate::focus::{escape_rung, EscapeRung, EscapeState, Hovered, Rightward};
use crate::graphics::{Gfx, GfxError};
use crate::grid::{self, GridView, Thumbs};
use crate::help::{self, Help};
use crate::history::{self, HistoryCard};
use crate::hover::Hovers;
use crate::input::{Field, Prompt, PromptKind, Splice};
use crate::menu::{self, Menu};
use crate::open::{self, Picker};
use crate::overlay::{self, FinderGeom, SearchGeom};
use crate::panel::{self, TaskPanel, TaskRow};
use crate::photoedit;
use crate::playback::{Player, Prober, TemporalInfo};
use crate::preview::Pane as PreviewPane;
use crate::ripple::Ripples;
use crate::scrollbar::Bar;
use crate::search::{self, Search};
use crate::select::{self, Visual};
use crate::spot::{self, Spot};
use crate::tab::{Tab, Virtual};
use crate::tabs::Tabs;
use crate::theme::Palette;
use crate::toast::Toasts;
use crate::ui::{self, ClipMark, Column, Control, ListView};
use crate::whichkey::WhichKey;

/// Archives as directories: entering, extracting and previewing them.
mod archive;
/// The file picker: choosing, its type filters and save-as.
mod chooser;
/// The system clipboard: copying out, pasting in, drops from other programs.
mod clipboard;
/// `A`: the selection packed into a new archive — its prompt, the prompt's
/// format hint, the Replace card's yes, and the job.
mod compress;
/// Drag and drop: files out, tabs into windows, and where a drop lands.
mod dragging;
/// Input methods: which text field has the keyboard, what is being composed
/// in it, and what is committed to it.
mod ime;
/// Playback in the preview: the player, its scrub gesture and transport.
mod media;
/// The right-click menu, the app menu and the menu bar.
mod menus;
/// `M`: the Places card — drives, phones, connections and their mounts.
mod mounts;
/// The modal surfaces' keys and text, and the fuzzy card (`Ctrl+p`, `z`, `Z`).
mod overlays;
/// `C`: the permissions card — opening it, its keys and clicks, and the change.
mod permissions;
/// Pinned places (`g b`, `g space`): a child, so its half of `App` lives there.
mod places;
/// `print`: the print card — opening it, its keys and clicks, and the run of
/// print jobs it starts.
mod printing;
/// Prompts: opening one, its keys and text, bulk rename, and `Enter`.
mod prompts;
/// Remote services: the virtual filesystems a tab can list, and their ops.
mod remote;
/// The wheel and the panes' scrollbars.
mod scrolling;
/// The left pane's places, and typing a letter to jump to a name.
mod sidebar;
/// "What's big" and the folder-size column: the du scanner's walks.
mod sizes;
/// Earlier versions, from the snapshots the machine keeps (`g S`, `g V`, `r`
/// in a snapshot): `plans/snapshots/`.
mod snapshots;
/// `alt+p`: the sync card, the comparison it waits on, and the syncs it starts.
mod syncing;
/// `T`: the `Tags:` prompt, its completion, and what `Enter` writes.
mod tags;
/// The trash's weight (its chip, the Empty trash card) and its clock
/// (`[mgr] trash_keep_days`).
mod trash;
/// `type-to-jump`: letters typed into the list go to a name.
mod typing;

/// Opening size, in logical pixels. Wide enough for the `[1, 4, 3]` miller
/// columns (PLAN §2) to each be usable at once — the middle column is the one
/// being read, and at much under this the preview stops being worth its share.
/// Tiled compositors override it immediately; it only decides the floating and
/// first-run case.
pub(crate) const WINDOW_SIZE: (f64, f64) = (1400.0, 900.0);

/// Wayland `app_id`. Matches the desktop file and whatever window rule the user
/// writes, so it must never change casually.
const APP_ID: &str = "delightfile";

/// The Wayland `app_id` (and X11 class) while the window is somebody else's
/// file dialog (`--chooser-file`).
///
/// The *handle a window rule grabs*. A picker wants to be a floating, centred,
/// pinned sheet and a file manager wants to be a tiled window, so the two get
/// different ids. The title used to be that handle; through the portal the
/// calling program names the dialog ("Open File", "Upload to Drive"), so a
/// rule can no longer rely on it.
const PICKER_APP_ID: &str = "delightfile-picker";

/// The window's title in a picker session whose caller gave none.
///
/// The string the existing title rule matches (see
/// `config/hypr/lua/apps/file-picker.lua` in the system repo), kept so that
/// rule still catches a picker the termfilechooser wrapper starts.
const PICKER_TITLE: &str = "file-picker";

/// Ignore an egui repaint deadline further out than this and just go to sleep.
/// egui signals "no repaint needed" as a duration near `Duration::MAX`; any
/// real animation is milliseconds away, so anything past an hour is that
/// sentinel wearing a number.
const REPAINT_HORIZON: Duration = Duration::from_secs(3600);

/// The first wait after a frame could not be presented; each consecutive
/// failure adds another, capped at eight (see `redraw`).
const PRESENT_RETRY: Duration = Duration::from_millis(250);

/// How long a directory read may take before the pane admits it is reading.
///
/// The first batch is 64 entries (`df_core::fs::FIRST_BATCH`) and normally
/// lands inside a millisecond, so a "loading" label would be a flash nobody can
/// read and everybody notices. 150 ms is the usual threshold for "this is
/// taking a moment" — long enough that a local directory never trips it, short
/// enough that a sleeping disk or a dead NFS mount does not leave the pane
/// looking empty and wrong.
const LOADING_DELAY: Duration = Duration::from_millis(150);

/// How often a running folder-size walk is allowed to re-order the listing.
///
/// The walk streams ten batches a second, and a size sort applied to each of
/// them is a listing that shuffles continuously for as long as a big directory
/// takes to count. Half a second is the compromise: the biggest thing still
/// visibly floats to the top while the walk runs — which is the whole point of
/// sorting by size with the walk on — and between reorders there is time to
/// read a row and put a hand on it. See [`App::apply_folder_sizes`].
const FOLDER_RESORT: Duration = Duration::from_millis(500);

/// How long a pointer can lie still and still count as somebody looking.
///
/// The 3D preview's turntable turns while the pointer is over the pane, and it
/// drives itself: each rendered angle rings the wake bell, which brings a
/// paint, which asks for the next one. The switch used to be egui's remembered
/// hover position, which a cursor parked over the pane holds true forever — so
/// a model left on screen turned for the rest of the session, off-screen and
/// behind other windows included, at a frame apiece. Thirty seconds is long
/// enough that reading a model's own metadata never stops it and short enough
/// that a walk away from the desk does, which is the trade PLAN §1 asks for.
const POINTER_PARKED: Duration = Duration::from_secs(30);

/// How long the seek handle takes to spring back after a drag that ran off the
/// end of the track. delightviewer's `SCRUB_SPRING`, so the same gesture on the
/// same file settles at the same speed in both programs.
const SCRUB_SPRING: Duration = Duration::from_millis(420);

/// How often a window that reported itself occluded is probed anyway.
///
/// Long, because it is not a retry: a covered window is expected to stay
/// covered, and the frame is meant to come back on an uncover event. This is
/// the belt to that braces — the event does not exist on Wayland (winit) and
/// the occlusion answer does not exist there either (wgpu), so on the one
/// platform this program targets the pair is dead code and on any platform
/// where only *half* of it works the app would go deaf. Two seconds costs one
/// acquire, which the compositor answers or does not, and cannot compound.
const OCCLUDED_PROBE: Duration = Duration::from_secs(2);

/// How long a clipboard round trip has before it is called a failure.
///
/// A native copy or paste is a message to the wayland thread and an answer back
/// from it, and both halves can go missing for reasons this side cannot see: an
/// application that took the selection and then stopped writing into the pipe,
/// a compositor that never answers `set_selection`, or the thread itself dying
/// between the send being accepted and its next drain. Every one of those used
/// to be silent — a toast that never appeared, a `p` that did nothing — which
/// is the worst way for a clipboard to break, because the user has no way to
/// tell it from having pressed the wrong key. Ten seconds is far longer than
/// any real handover (the wayland thread's own pipe read gives up at five) and
/// short enough that nobody is left wondering.
const CLIPBOARD_ANSWER: Duration = Duration::from_secs(10);

/// How long a `wl-copy --foreground` has to stay alive before its copy counts.
///
/// The fallback copy is a *process*, and the only evidence this program has
/// that it took the selection is that it is still running: `wl-copy` exits
/// immediately when the compositor refuses it, when there is no display to
/// connect to, and when its arguments are wrong. So the toast waits for the
/// child to survive this long and then says "Copied" on the strength of it.
///
/// 150 ms: long enough to cover a process start and a compositor round trip,
/// and short enough that the toast still reads as the answer to the keystroke
/// rather than as something that happened later.
const WL_COPY_SETTLE: Duration = Duration::from_millis(150);

/// How many probed files are remembered (see [`App::probes`]).
///
/// Four: a `↓ ↑`, and a step back up out of a directory onto the clip you were
/// just on. Past that, asking ffmpeg again is cheaper than the memory of it.
const PROBE_MEMORY: usize = 4;

/// How strongly the band-select rectangle tints what it is over.
///
/// Six per cent: enough that the rectangle reads as a *region* rather than as
/// four lines, faint enough that the file names under it are still readable —
/// which matters, because the whole point of dragging a band is watching which
/// rows it takes.
const BAND_FILL: f32 = 0.06;

/// …and its edge. Much stronger than the fill, because the edge is the part
/// that says where the rectangle *ends*, which is the thing being aimed.
const BAND_EDGE: f32 = 0.55;

/// How strong a held divider's hairline is while it is free of home, as an
/// opacity over the accent. Full strength is kept for home, so the line
/// brightening is the moment the magnet takes hold — and the band's edge's
/// weight is the line's, because it is the same kind of line: where
/// something the hand is dragging ends.
const DIVIDER_FREE: f32 = 0.55;

/// The longest the first frame waits for the desktop to say light or dark.
///
/// The question goes out before the window is asked for, and a desktop portal
/// that is running answers in a millisecond or two — well inside the couple
/// of hundred a window and a GPU device take to exist — so in practice this
/// is never waited at all. It bounds the case where the portal is being
/// started for this very call: 150 ms is a window that appears a beat late
/// on the right side rather than on time on the wrong one, and a portal
/// slower than that is one the window turns for when it does answer.
const FIRST_ANSWER: Duration = Duration::from_millis(150);

/// Wakes the event loop from a worker thread.
///
/// The **only** cross-thread wakeup mechanism in delightfile (PLAN §1). Workers
/// publish their results on their own channels and then ring this bell; the
/// loop drains the channels in `user_event`. The alternative — a short
/// `WaitUntil` poll while any work is in flight — is what delightviewer removed
/// when playback arrived, and starting without it means never having to.
///
/// Cheap to clone, and safe to hold after the loop has exited: a send to a
/// dead proxy is an error this deliberately drops, because "the window is
/// gone" is not something a worker can or should do anything about.
#[derive(Clone)]
pub struct Waker {
    ring: Arc<dyn Fn() + Send + Sync>,
    /// Which worker this handle belongs to, for `DF_FRAME_LOG` only.
    ///
    /// The bell is deliberately anonymous to the event loop — `Wake` carries no
    /// payload, and `user_event` is one branch wide no matter how many workers
    /// exist. But "which worker rang, and did it have a frame's worth of work?"
    /// is precisely the question PLAN §6's idle-cost audit has to answer, and
    /// an unlabelled bell makes a spuriously-ringing worker invisible: the log
    /// says a wake happened and nothing about who caused it. So the *handle*
    /// carries a name the *event* does not.
    source: &'static str,
}

impl Waker {
    pub fn new(proxy: EventLoopProxy<crate::Wake>) -> Waker {
        Waker {
            ring: Arc::new(move || {
                let _ = proxy.send_event(crate::Wake);
            }),
            source: "root",
        }
    }

    /// The same bell, labelled with the worker about to be handed it.
    ///
    /// Clone-and-rename rather than a parameter on [`wake`](Waker::wake): a
    /// worker is given its handle once, at startup, and then rings it from a
    /// thread that has no idea what it is called.
    pub fn named(&self, source: &'static str) -> Waker {
        Waker {
            ring: Arc::clone(&self.ring),
            source,
        }
    }

    /// Ask the event loop for a pass through `user_event`.
    pub fn wake(&self) {
        if frame_log_enabled() {
            log::info!("wake: {}", self.source);
        }
        (self.ring)()
    }
}

impl std::fmt::Debug for Waker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Waker")
    }
}

/// One keystroke, as both of the things a keystroke can be.
///
/// A key that is bound is a [`Chord`]; a key that is *typed into something* is
/// text. They are not alternatives — `f` is a command in the browser and the
/// letter `f` in a filter box, and which one it is depends on state the key
/// handler does not have. So both readings are carried through to the router,
/// which is the one place that knows whether anything is open to type into.
///
/// `text` is `None` for anything that is not printable — control characters
/// arrive on winit's `text` field too, and `Esc` inserting `\u{1b}` into a
/// filter is the kind of bug that is invisible until somebody's query stops
/// matching for no reason.
#[derive(Debug, Clone)]
struct Press {
    /// winit's own answer to "is this key repeating", which is the only
    /// honest source for it: a timer here would guess.
    repeat: bool,
    chord: Option<Chord>,
    text: Option<String>,
}

/// What [`App::route_keys`] is handed, in the order it arrived: a key, or text
/// an input method committed.
///
/// One queue for both, because the order is the meaning: an input method's
/// commit and the `Enter` after it can land between two frames, and the
/// commit has to be in the field before `Enter` submits it.
#[derive(Debug, Clone)]
enum Typed {
    Key(Press),
    /// Text an input method committed (winit's `Ime::Commit`). It goes into
    /// the field that has the keyboard, whole, and is never a key: `q`
    /// committed by an input method is a `q` in the field, not a quit.
    Commit(String),
}

/// A job that has been spawned and whose result the UI still owes somebody a
/// toast for.
///
/// The engine's event stream says a task is *over*; the outcome slot says what
/// it did. Both are needed: the record for the journal and the message for the
/// toast are in the slot, and the moment to read them is the event.
struct PendingOp {
    id: TaskId,
    slot: Outcome,
    /// Directories to re-read once it lands. inotify usually beats us to it,
    /// which is why `rescan` is idempotent — a second read of a directory that
    /// is already right costs one scan and changes nothing.
    dirs: Vec<PathBuf>,
    /// What the job will have produced, in plan order: the pasted copies, the
    /// extracted top-level entries. The cursor goes to the first of them when
    /// the job lands (see [`App::land_on`]). Empty for a job whose results
    /// are not rows anybody should land on — a trash, a delete, a shell line.
    focus: Vec<PathBuf>,
    /// Jobs spawned together for one request — "Extract to folder" on three
    /// archives is three jobs — share the id of the first. They land once,
    /// when the last of them does, rather than dragging the cursor about as
    /// each one finishes.
    group: Option<TaskId>,
    /// `U`'s copy ([`RedoCopy`]), and the sentence it lands with. What it
    /// made goes back on the undo stack through [`Journal::finish_redo`],
    /// which leaves the redo stack standing, rather than through `record`,
    /// which is for something new and clears it.
    redo: Option<String>,
}

/// An `archive::list` running on the pool, and what its result is for.
///
/// The listing is a job like any other because it is a *read of a whole file*:
/// a 400 MB `.tar.zst` is streamed through `zstd` and parsed block by block, and
/// doing that on the event loop would be `→` freezing the window for a second.
struct PendingArchive {
    id: TaskId,
    path: PathBuf,
    intent: ArchiveIntent,
    slot: Arc<std::sync::Mutex<Option<std::result::Result<df_core::archive::ArchiveTree, String>>>>,
}

/// A `gio mount` running on the pool — for the connect prompt, or for a phone
/// on the Places card — and where its answer lands.
///
/// A job rather than a request to the mounts worker because a server that is
/// not answering holds it for as long as a network timeout, and the worker is
/// also what lists the disks: a slow connect must not freeze the card. As a job
/// it is in the task panel, which is where a long wait belongs.
struct PendingConnect {
    id: TaskId,
    /// What was typed, validated: the address the terminal fallback re-runs.
    /// For a phone, its root.
    url: String,
    /// What the toasts call it — [`crate::mounts::Address::label`], or the
    /// phone's name.
    label: String,
    /// A phone's or a camera's mount, whose row is busy on the card until it
    /// lands, rather than the connect prompt's.
    phone: Option<crate::mounts::Protocol>,
    slot: Arc<std::sync::Mutex<Option<crate::mounts::Connected>>>,
}

/// Why an archive is being listed.
///
/// Extraction needs the tree as much as browsing does — [`df_core::archive::plan_extract`] is a
/// function of it — so "extract this archive without opening it" is the same
/// read with a different ending, and it is spelled as one here rather than as a
/// second pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveIntent {
    /// Walk into it.
    Browse,
    /// Unpack it into the directory it lives in.
    ExtractHere,
    /// Unpack it into a new folder named after it.
    ExtractSubfolder,
}

/// A remote operation running on the pool (PLAN §7.6), and its result slot.
///
/// The vfs's own calls are blocking and take a [`TaskCtx`], which its
/// documentation says is because they are meant to run inside a job. This is
/// that job's bookkeeping: an `ssh` round trip must never happen between two
/// frames, so *every* remote verb — including the one-packet ones like `MKDIR`
/// — goes onto the pool and comes back through here.
struct PendingRemote {
    id: TaskId,
    slot: Arc<std::sync::Mutex<Option<std::result::Result<RemoteDone, String>>>>,
}

/// A print run ([`App::print_paths`]): the files the print card was answered
/// for, sent to the printer one at a time under its choices.
///
/// Each file is a job of its own whose result comes back through a
/// [`PendingRemote`], as a font's install does, so the toast and the tasks
/// panel both say what it came to; the run goes on when that job is over,
/// and stops when it ended cancelled.
struct PrintRun {
    /// The job printing the file now.
    id: TaskId,
    /// The files after it, in the order they were asked for, each with the
    /// card's choices it was asked for under.
    rest: std::collections::VecDeque<(PathBuf, crate::cups::LpRequest)>,
}

/// One move between two folders of one server: its `RENAME`, to a name
/// claimed just before (`overwrite` false), or over the file the user chose
/// to replace. A folder in the way is not replaced — emptying one on a server
/// is a recursive delete with no undo, which no paste should start.
fn move_within(
    vfs: &df_core::vfs::Vfs,
    from: &df_core::vfs::VfsPath,
    to: &df_core::vfs::VfsPath,
    overwrite: bool,
    ctx: &TaskCtx,
) -> std::result::Result<(), df_core::vfs::VfsError> {
    if !overwrite {
        let target = vfs.unique_name(to, ctx)?;
        return vfs.rename(from, &target, ctx);
    }
    match vfs.stat(to, false, ctx) {
        Ok(attrs) if attrs.is_dir() => {
            return Err(df_core::vfs::VfsError::Status {
                path: to.to_url(),
                status: df_core::vfs::Status {
                    code: df_core::vfs::StatusCode::Failure,
                    message: "is a folder, and a move does not replace one".to_string(),
                },
            })
        }
        Ok(_) => vfs.remove(to, ctx)?,
        Err(df_core::vfs::VfsError::Status { status, .. })
            if status.code == df_core::vfs::StatusCode::NoSuchFile => {}
        Err(e) => return Err(e),
    }
    vfs.rename(from, to, ctx)
}

/// What a finished remote operation owes the UI.
///
/// One flat shape rather than a variant per verb, because every remote
/// operation answers the same four questions and a rename that forgot to
/// invalidate its directory is the bug this makes structurally hard.
#[derive(Debug, Default)]
struct RemoteDone {
    /// One line for the toast. Empty says nothing.
    message: String,
    /// The remote directory whose cached listing is now wrong.
    invalidate: Option<df_core::vfs::VfsPath>,
    /// More of them: the folders a move on the server took its rows out of.
    stale: Vec<df_core::vfs::VfsPath>,
    /// Local directories to re-read — a download's destination.
    dirs: Vec<PathBuf>,
    /// A file downloaded in order to be opened: `(remote url, local path)`.
    open: Option<(String, PathBuf)>,
    /// A file downloaded for the preview card: `(remote url, local path)`.
    preview: Option<(String, PathBuf)>,
    /// An upload that has looked at its destination and now needs the plan
    /// built — and, if anything is in the way, the conflict dialog put up.
    upload: Option<UploadProbe>,
}

/// What the server said about the names an upload is about to write.
///
/// The round trip has to happen *before* the transfer and cannot happen on the
/// UI thread, so the question and the answer are two frames apart: this is the
/// answer, carried back through the same slot every other remote verb uses.
#[derive(Debug)]
struct UploadProbe {
    /// The directory the files are going into.
    dest: df_core::vfs::VfsPath,
    /// The local files, in the order they were yanked — or, for a paste
    /// between two folders of one server, that server's rows.
    sources: Vec<PathBuf>,
    /// The rows already in `dest` whose names an upload would take — only
    /// those, because a stat per source is the whole cost of asking.
    taken: Vec<df_core::fs::Entry>,
    /// Copy, or — only between two folders of one server — cut.
    mode: PasteMode,
    /// The remote sources as the server described them, for the conflict
    /// card's left side, which cannot read them off this machine's disk.
    source_facts: Vec<df_core::fs::Entry>,
    /// How many yanked folders a server-side copy left out (only files copy).
    skipped_folders: usize,
}

/// The preview card's state for the remote row under the cursor.
struct RemotePreview {
    /// The row it is about, as its `sftp://…` URL.
    url: String,
    /// The text, once it has arrived.
    body: Option<String>,
    /// Whether a download for it is in flight, so the card can say "reading…"
    /// instead of showing the facts as though they were the answer.
    loading: bool,
}

/// The modal card that is up, if one is.
enum Dialog {
    /// `D`, and `d` on a server.
    Confirm(Confirm),
    /// A paste that hit a name that is taken. Boxed: it carries a whole
    /// [`PastePlan`](df_core::ops::paste::PastePlan) and the enum is otherwise
    /// a few words wide.
    Conflict(Box<ConflictDialog>),
    /// `r` on a multi-selection: the two-column rename diff (PLAN §5). Boxed
    /// for the same reason — it carries a line editor per row.
    Bulk(Box<crate::bulk::Bulk>),
    /// `alt+p`: what a sync would do, or what one did ([`crate::sync`]).
    Sync(Box<crate::sync::SyncCard>),
    /// `C`: the nine bits of the selection, and the octal under them
    /// ([`crate::permissions`]).
    Permissions(Box<crate::permissions::PermCard>),
    /// `print`: printer, copies, pages, paper ([`crate::printcard`]).
    Print(Box<crate::printcard::PrintCard>),
}

/// How long a top-row chip takes to leave after the thing it is about is gone
/// — the clipboard's after `X`, the committed filter's after `Esc`.
///
/// PLAN §8's state-fade duration. Instant in — a yank is *made* the moment the
/// key is pressed and the chip has to be there to say so — and eased out,
/// because a chip that vanished would leave the eye wondering whether it had
/// been there at all. One number for both, because two chips an inch apart on
/// one strip of chrome leaving by two different rules is the thing the eye
/// notices instead of the file list.
const CHIP_FADE: Duration = Duration::from_millis(120);

/// A list of paths as a set, for a painter that asks about every row.
///
/// Kept between frames and rebuilt when the list changes, so a big yank is not
/// ten thousand allocations on every frame of a scroll.
#[derive(Default)]
struct PathSet {
    list: Vec<PathBuf>,
    set: Arc<HashSet<PathBuf>>,
}

impl PathSet {
    fn of(&mut self, paths: &[PathBuf]) -> Arc<HashSet<PathBuf>> {
        // By their bytes: comparing two `Path`s walks their components.
        let same = self.list.len() == paths.len()
            && std::iter::zip(&self.list, paths).all(|(a, b)| a.as_os_str() == b.as_os_str());
        if !same {
            self.list = paths.to_vec();
            self.set = Arc::new(paths.iter().cloned().collect());
        }
        Arc::clone(&self.set)
    }
}

/// What the top row's clipboard chip is drawn from.
///
/// A copy of the names rather than a borrow of [`Clipboard`], because the chip
/// outlives the clipboard by one fade: `X` empties the real thing and the chip
/// spends the next 120 ms saying what it *was*.
struct YankChip {
    paths: Vec<PathBuf>,
    /// `x` rather than `y` — the same distinction the row marks draw.
    cut: bool,
    /// `None` while the clipboard is live; the fade once it is not.
    leaving: Option<crate::motion::Tween>,
}

impl YankChip {
    /// The chip's opacity now, and whether it has anything left to draw.
    fn alpha(&self, now: Instant) -> f32 {
        self.leaving.map(|t| t.value(now)).unwrap_or(1.0)
    }

    fn spent(&self, now: Instant) -> bool {
        self.leaving.is_some_and(|t| t.finished(now))
    }
}

/// The committed filter's chip on the top row, on the same terms.
///
/// It used to snap out the frame the filter was cleared, next to a yank chip
/// that eases: two chips an inch apart on one strip of chrome, leaving by two
/// different rules. The text is owned for the reason [`YankChip`]'s names are —
/// the chip outlives the filter by one fade and has to keep saying what it was.
struct FilterChip {
    text: String,
    /// `None` while the filter is live; the fade once it is not.
    leaving: Option<crate::motion::Tween>,
}

impl FilterChip {
    fn alpha(&self, now: Instant) -> f32 {
        self.leaving.map(|t| t.value(now)).unwrap_or(1.0)
    }

    fn spent(&self, now: Instant) -> bool {
        self.leaving.is_some_and(|t| t.finished(now))
    }
}

/// One frame's worth of "where the open surface's pieces are".
enum OverlayGeom {
    Confirm(dialog::Geometry),
    Conflict(dialog::Geometry),
    Bulk(Box<dialog::BulkGeometry>),
    Sync(Box<crate::sync::Geometry>),
    Permissions(Box<crate::permissions::Geometry>),
    Print(Box<crate::printcard::Geometry>),
    /// The card, its rows, and its bar's band while it has more choices than
    /// rows.
    Picker(egui::Rect, Vec<egui::Rect>, Option<egui::Rect>),
    /// The card, its drawn rows' rects, every task's row, and the first
    /// task drawn (the panel's scroll).
    Panel(egui::Rect, Vec<egui::Rect>, Vec<TaskRow>, usize),
    Spot(spot::Geometry),
    /// The fuzzy card (PLAN §4.4).
    Finder(FinderGeom),
    /// The disks card (PLAN §7.4).
    Mounts(crate::mounts::Geometry),
    /// The `s` / `S` panel (PLAN §7.2). Boxed for the same reason the conflict
    /// dialog is: it carries a row rectangle per visible hit and the enum is
    /// otherwise a few words wide.
    Search(Box<SearchGeom>),
    /// The undo history card, and the journal's rows it was measured for.
    History(history::Geometry),
}

impl OverlayGeom {
    /// The card's own plate, which is what its hint strip is laid along
    /// (PLAN §4: the hints belong to the surface that owns the keyboard).
    fn card(&self) -> egui::Rect {
        match self {
            OverlayGeom::Confirm(g) | OverlayGeom::Conflict(g) => g.card,
            OverlayGeom::Bulk(g) => g.card,
            OverlayGeom::Sync(g) => g.card,
            OverlayGeom::Permissions(g) => g.card,
            OverlayGeom::Print(g) => g.card,
            OverlayGeom::Picker(card, ..) | OverlayGeom::Panel(card, ..) => *card,
            OverlayGeom::Spot(g) => g.card,
            OverlayGeom::Finder(g) => g.card,
            OverlayGeom::Mounts(g) => g.card,
            OverlayGeom::Search(g) => g.card,
            OverlayGeom::History(g) => g.card,
        }
    }

    /// Whether the card dims the window behind it: the palette and the
    /// dialogs, which make the window scenery while they are up
    /// ([`crate::overlay`]'s note on the fuzzy card), and not the cards that
    /// sit beside what they are about — the task panel, the opener picker,
    /// the file-info card, and the search panel, whose live preview is half
    /// of what it is for.
    ///
    /// The one list of which cards those are: the scrim is painted from it
    /// and nowhere else, and the wheel reads it ([`wheel_owner`]) — a card
    /// that has made the window scenery owns the wheel everywhere on it, and
    /// a list scrolling behind the scrim would be scenery moving.
    fn backdrop(&self) -> bool {
        match self {
            OverlayGeom::Confirm(_)
            | OverlayGeom::Conflict(_)
            | OverlayGeom::Bulk(_)
            | OverlayGeom::Sync(_)
            | OverlayGeom::Permissions(_)
            | OverlayGeom::Print(_)
            | OverlayGeom::Finder(_)
            | OverlayGeom::Mounts(_) => true,
            OverlayGeom::Picker(..)
            | OverlayGeom::Panel(..)
            | OverlayGeom::Spot(_)
            | OverlayGeom::Search(_)
            | OverlayGeom::History(_) => false,
        }
    }

    /// Who a wheel over the card is spent on: the card's own list.
    fn wheel_owner(&self) -> WheelOwner {
        use crate::scrollbar::Surface;
        match self {
            OverlayGeom::Confirm(_) => WheelOwner::Card(Surface::Confirm),
            OverlayGeom::Conflict(_) => WheelOwner::Card(Surface::Conflict),
            OverlayGeom::Bulk(_) => WheelOwner::Bulk,
            OverlayGeom::Sync(_) => WheelOwner::Card(Surface::Sync),
            // No list on it to roll, and the scrim makes the rest scenery.
            OverlayGeom::Permissions(_) | OverlayGeom::Print(_) => WheelOwner::Spent,
            OverlayGeom::Picker(..) => WheelOwner::Card(Surface::Picker),
            OverlayGeom::Panel(..) => WheelOwner::Card(Surface::Tasks),
            OverlayGeom::Spot(_) => WheelOwner::Card(Surface::Spot),
            OverlayGeom::Finder(_) => WheelOwner::Card(Surface::Palette),
            OverlayGeom::Mounts(_) => WheelOwner::Card(Surface::Mounts),
            OverlayGeom::Search(_) => WheelOwner::Card(Surface::Search),
            OverlayGeom::History(_) => WheelOwner::Card(Surface::History),
        }
    }

    /// Whether `pos` is on the surface: its card, or the rename card's `{`
    /// list, which may hang past the card's edge. A press there is not a
    /// press on the backdrop.
    fn covers(&self, pos: egui::Pos2) -> bool {
        let popover = match self {
            OverlayGeom::Bulk(g) => g.popover.as_ref().map(|popover| popover.card),
            _ => None,
        };
        self.card().contains(pos) || popover.is_some_and(|card| card.contains(pos))
    }

    /// The card's `×`. None on the confirm, which has a `Cancel` button of its
    /// own and says nothing else, and on the opener picker, a popover with no
    /// heading to put one in. The rename card wears one beside its `Cancel`:
    /// it is a workspace, and a workspace's way out belongs in its corner.
    fn close_rect(&self) -> Option<egui::Rect> {
        match self {
            OverlayGeom::Confirm(g) | OverlayGeom::Conflict(g) => g.close,
            OverlayGeom::Bulk(g) => Some(g.close),
            OverlayGeom::Sync(g) => Some(g.close),
            // A question with a Cancel of its own, as the confirm is.
            OverlayGeom::Permissions(_) => None,
            // A card with no Cancel: the `×` is its way out, as delightviewer's
            // print card's is.
            OverlayGeom::Print(g) => Some(g.close),
            OverlayGeom::Picker(..) => None,
            OverlayGeom::Panel(card, ..) => Some(chrome::close_button_rect(*card)),
            OverlayGeom::Spot(g) => g.close,
            OverlayGeom::Finder(g) => g.close,
            OverlayGeom::Mounts(g) => g.close,
            OverlayGeom::Search(g) => g.close,
            OverlayGeom::History(g) => Some(g.close()),
        }
    }

    /// The band at the card's edge its bar is pointed at and taken by, and
    /// whose card it is, while the card's list is longer than it shows. The
    /// bulk rename card hit-tests its own.
    fn band(&self) -> Option<(egui::Rect, crate::scrollbar::Surface)> {
        use crate::scrollbar::Surface;
        match self {
            OverlayGeom::Confirm(g) => g.band.map(|band| (band, Surface::Confirm)),
            OverlayGeom::Conflict(g) => g.band.map(|band| (band, Surface::Conflict)),
            OverlayGeom::Picker(_, _, band) => band.map(|band| (band, Surface::Picker)),
            OverlayGeom::Panel(card, rects, rows, _) => {
                panel::band(*card, rects, rows.len()).map(|band| (band, Surface::Tasks))
            }
            OverlayGeom::Finder(g) => g.band.map(|band| (band, Surface::Palette)),
            OverlayGeom::Mounts(g) => g.band.map(|band| (band, Surface::Mounts)),
            OverlayGeom::Sync(g) => g.band.map(|band| (band, Surface::Sync)),
            OverlayGeom::Spot(g) => g.band.map(|band| (band, Surface::Spot)),
            OverlayGeom::Search(g) => g.band.map(|band| (band, Surface::Search)),
            OverlayGeom::History(g) => g.band.map(|band| (band, Surface::History)),
            OverlayGeom::Bulk(_) | OverlayGeom::Permissions(_) | OverlayGeom::Print(_) => None,
        }
    }

    /// What the pointer is over. `None` inside the card but not on anything is
    /// still "inside the card" as far as the caller is concerned — the modal
    /// swallows the pointer either way (see the hit test in `frame`).
    fn hit(&self, pos: egui::Pos2) -> Option<Control> {
        if self.close_rect().is_some_and(|close| close.contains(pos)) {
            return Some(Control::Close);
        }
        // The bar's band, ahead of the rows it overlaps by a hair, as a
        // pane's is ahead of its rows.
        if let Some((_, surface)) = self.band().filter(|(band, _)| band.contains(pos)) {
            return Some(Control::Bar(Bar::Card(surface)));
        }
        match self {
            // The confirm card's rows are *not* in this list. They are the
            // list of files the answer is about — nothing to click — and
            // reporting them as a control gave them a pointing hand and a
            // hover lift for an action that resolves to nothing
            // (`delightful-ui` §2: a wrong cursor reads as broken).
            OverlayGeom::Confirm(g) => g.action_at(pos).map(Control::Action),
            // The rename card has a field, rows, a scrollbar and a popover, so it
            // does its own hit test.
            OverlayGeom::Bulk(g) => g.hit(pos),
            OverlayGeom::Sync(g) => g.hit(pos),
            // Nine boxes, a field, a checkbox and two buttons.
            OverlayGeom::Permissions(g) => g.hit(pos),
            // Its arrows, segments, field and button.
            OverlayGeom::Print(g) => g.hit(pos),
            OverlayGeom::Conflict(g) => g
                .action_at(pos)
                .map(Control::Action)
                .or_else(|| {
                    g.apply_all
                        .filter(|r| r.contains(pos))
                        // The toggle sits one past the answers, so one index
                        // space covers every button on the card.
                        .map(|_| Control::Action(g.actions.len()))
                })
                .or_else(|| g.row_at(pos).map(Control::PanelRow)),
            // A task's pause and cancel before the row they sit on.
            OverlayGeom::Panel(_, rects, rows, first) => rects
                .iter()
                .zip(rows.iter().skip(*first))
                .enumerate()
                .find_map(|(i, (rect, row))| {
                    panel::row_buttons(*rect, row)
                        .iter()
                        .position(|(_, button)| button.contains(pos))
                        .map(|slot| Control::RowButton(i, slot))
                })
                .or_else(|| {
                    rects
                        .iter()
                        .position(|r| r.contains(pos))
                        .map(Control::PanelRow)
                }),
            OverlayGeom::Picker(_, rows, _) => rows
                .iter()
                .position(|r| r.contains(pos))
                .map(Control::PanelRow),
            OverlayGeom::Finder(geometry) => geometry.row_at(pos).map(Control::PanelRow),
            // The switch at the head of the field, then the hits.
            OverlayGeom::Search(geometry) => geometry
                .switch_at(pos)
                .map(overlay::switch_control)
                .or_else(|| {
                    geometry
                        .stop
                        .filter(|stop| stop.contains(pos))
                        .map(|_| Control::CardButton(0))
                })
                .or_else(|| {
                    geometry
                        .reveal_at(pos)
                        .map(|row| Control::RowButton(row, 0))
                })
                .or_else(|| geometry.row_at(pos).map(Control::PanelRow)),
            // The heading's refresh, a row's eject or unpin, then the rows.
            OverlayGeom::Mounts(geometry) => geometry
                .refresh
                .filter(|refresh| refresh.contains(pos))
                .map(|_| Control::CardButton(0))
                .or_else(|| {
                    geometry
                        .button_at(pos)
                        .map(|(row, slot)| Control::RowButton(row, slot))
                })
                .or_else(|| geometry.row_at(pos).map(Control::PanelRow)),
            OverlayGeom::History(geometry) => geometry.row_at(pos).map(Control::PanelRow),
            // The spot has two kinds of target on one card — nine permission
            // chips and the checksum's button — so it does its own hit test.
            OverlayGeom::Spot(geometry) => geometry.hit(pos),
        }
    }

    /// Where a control was drawn, for the ripple to start from.
    fn rect_of(&self, control: Control) -> Option<egui::Rect> {
        match (self, control) {
            (_, Control::Close) => self.close_rect(),
            (_, Control::Bar(Bar::Card(_))) => self.band().map(|(band, _)| band),
            (OverlayGeom::Confirm(g) | OverlayGeom::Conflict(g), Control::Action(i)) => {
                g.actions.get(i).copied().or(g.apply_all)
            }
            (OverlayGeom::Confirm(g) | OverlayGeom::Conflict(g), Control::PanelRow(i)) => {
                g.rows.get(i).copied()
            }
            (
                OverlayGeom::Picker(_, rows, _) | OverlayGeom::Panel(_, rows, ..),
                Control::PanelRow(i),
            ) => rows.get(i).copied(),
            (OverlayGeom::Finder(geometry), Control::PanelRow(i)) => geometry.rows.get(i).copied(),
            (OverlayGeom::Search(geometry), Control::PanelRow(i)) => geometry.rows.get(i).copied(),
            (OverlayGeom::Search(geometry), Control::RowButton(i, _)) => {
                geometry.rows.get(i).map(|row| overlay::reveal_rect(*row))
            }
            (OverlayGeom::Search(geometry), Control::CardButton(_)) => geometry.stop,
            (OverlayGeom::Search(geometry), Control::SearchNames) => {
                Some(geometry.switch_rect(search::Mode::Names))
            }
            (OverlayGeom::Search(geometry), Control::SearchContents) => {
                Some(geometry.switch_rect(search::Mode::Content))
            }
            (OverlayGeom::Mounts(geometry), Control::PanelRow(i)) => geometry.rows.get(i).copied(),
            (OverlayGeom::Mounts(geometry), Control::RowButton(row, slot)) => {
                geometry.button_rect(row, slot)
            }
            (OverlayGeom::Mounts(geometry), Control::CardButton(_)) => geometry.refresh,
            (OverlayGeom::Panel(_, rects, rows, first), Control::RowButton(i, slot)) => rects
                .get(i)
                .zip(rows.get(first + i))
                .and_then(|(rect, row)| panel::row_buttons(*rect, row).get(slot).map(|(_, r)| *r)),
            (OverlayGeom::History(geometry), Control::PanelRow(i)) => {
                geometry.rects.get(i).copied()
            }
            (OverlayGeom::Spot(geometry), control) => geometry.rect_of(control),
            (OverlayGeom::Bulk(geometry), control) => geometry.rect_of(control),
            (OverlayGeom::Sync(geometry), control) => geometry.rect_of(control),
            (OverlayGeom::Permissions(geometry), control) => geometry.rect_of(control),
            (OverlayGeom::Print(geometry), control) => geometry.rect_of(control),
            _ => None,
        }
    }
}

/// Who a roll of the wheel is spent on this frame ([`wheel_owner`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WheelOwner {
    /// The pane under the pointer, as [`App::wheel`] routes it.
    Pane,
    /// Nothing moves: the pointer is on something with nothing to scroll,
    /// or off a card that has made the window scenery.
    Spent,
    /// The app menu's card, and the submenu flown out of it.
    Menu,
    Submenu,
    /// A card whose list wears a bar ([`crate::scrollbar::Surface`]): the
    /// dialogs, the palette, the task panel, the mount card, the opener
    /// picker, the file-info card, the tray, the which-key card, the search
    /// panel and the help sheet.
    Card(crate::scrollbar::Surface),
    /// The bulk rename card, whose bar is its own.
    Bulk,
}

/// What floats over the panes this frame, each measured as the hit test
/// reads it, and `None` while it is not there to take the pointer: a menu
/// fading out, a which-key card on its way off.
struct Floating<'a> {
    menu: Option<&'a menu::Geometry>,
    toast: Option<egui::Rect>,
    which: Option<&'a crate::whichkey::Geometry>,
    overlay: Option<&'a OverlayGeom>,
    help: Option<egui::Rect>,
    /// The one-file rename's card, hung from the cursor's row.
    rename: Option<egui::Rect>,
    tray: &'a crate::tray::Geometry,
    /// The folders listed under `Go to:`.
    paths: Option<egui::Rect>,
}

/// Who this frame's wheel belongs to, decided once, from what the pointer is
/// over, in the order the hit test asks — the topmost thing first.
///
/// **A card that dims the window owns the wheel everywhere on it**
/// ([`OverlayGeom::backdrop`], and the help sheet, which always does): over
/// the card the wheel scrolls its list, and anywhere else it is spent, since
/// what is behind the scrim is scenery and a list sliding by there would be
/// the wheel going through the card. **A card that floats without one** — the
/// menu, the which-key card, the toast, the task panel, the opener picker, the
/// file-info card, the search panel, the one-file rename's card, the tray, the
/// folders under `Go to:` —
/// owns it only while the pointer is on it, and past its edge the pane under
/// the pointer scrolls as it always has. A card whose list fits spends the
/// roll on nothing rather than letting it through.
///
/// Tooltips are not in it: nothing aims at one. A tip hangs beside the chip
/// or the mark it is about, takes no press, and fades the moment the pointer
/// leaves that chip, so the wheel under it is the wheel over whatever it
/// hangs above.
fn wheel_owner(pointer: &Pointer, floating: &Floating<'_>) -> WheelOwner {
    let Some(at) = pointer.at else {
        return WheelOwner::Spent;
    };
    // The menu is over everything, a modal card included; the submenu is
    // drawn over its parent.
    if let Some(menu) = floating.menu {
        if menu.sub.as_ref().is_some_and(|(card, _)| card.contains(at)) {
            return WheelOwner::Submenu;
        }
        if menu.contains(at) {
            return WheelOwner::Menu;
        }
    }
    if floating.toast.is_some_and(|toast| toast.contains(at)) {
        return WheelOwner::Spent;
    }
    if floating.which.is_some_and(|which| which.card.contains(at)) {
        return WheelOwner::Card(crate::scrollbar::Surface::WhichKey);
    }
    if let Some(overlay) = floating.overlay {
        if overlay.covers(at) {
            return overlay.wheel_owner();
        }
        if overlay.backdrop() {
            return WheelOwner::Spent;
        }
    }
    if let Some(help) = floating.help {
        return if help.contains(at) {
            WheelOwner::Card(crate::scrollbar::Surface::Help)
        } else {
            WheelOwner::Spent
        };
    }
    if floating.paths.is_some_and(|card| card.contains(at)) {
        return WheelOwner::Card(crate::scrollbar::Surface::Paths);
    }
    if floating.rename.is_some_and(|card| card.contains(at)) {
        return WheelOwner::Spent;
    }
    if floating.tray.contains(at) {
        return WheelOwner::Card(crate::scrollbar::Surface::Tray);
    }
    WheelOwner::Pane
}

/// Where the primary button went down, and on what.
///
/// Held for two reasons, and they pull in opposite directions: a drag that
/// begins on **empty pane space** is a band select, and a drag that begins **on
/// a row** is a file drag (PLAN §7.1's internal DnD). Which of the two a
/// gesture is has to be decided at *press* time — by the time the pointer has
/// moved [`crate::mouse::DRAG_THRESHOLD`] it is over some other row and the
/// question can no longer be asked. The same goes for the modifiers: the hand
/// that held `Ctrl` to say "band, not drag" may have let go of it by the time
/// the drag begins, and the gesture is what it was pressed as.
#[derive(Debug, Clone, Copy)]
struct PressStart {
    at: egui::Pos2,
    /// The press landed on a row of the list — a file drag, unless
    /// [`PressStart::band_on_row`] says otherwise.
    on_row: bool,
    /// The press landed on a row of the list with `Ctrl` or `Shift` held, which
    /// makes a drag from it a band select instead of a file drag.
    ///
    /// The row click itself still happens on mouse-down, exactly as it would
    /// without the drag (`Ctrl` toggles that row, `Shift` takes the run to it),
    /// and the band starts from the press point once the pointer passes the
    /// threshold. A plain drag from a row is still a file drag: that seam is
    /// how every file manager moves files, and a band that took it over would
    /// make a full folder — where every press is on a row — impossible to drag
    /// anything out of. The modifier is the explicit "I am selecting" that
    /// the rows need, since there is no empty space between them to say it.
    band_on_row: bool,
    /// The list's scroll position at the press, in rows of the pane.
    ///
    /// The band's origin is pinned to the rows rather than to the screen (see
    /// [`select::Band`]), and it has to be pinned to where they were when the
    /// hand went down: a `Ctrl`-click near the pane's edge moves the cursor and
    /// the scrolloff rule slides the view before the drag has even begun.
    list_scroll: f32,
    /// The press landed on the yank chip, which drags the whole clipboard
    /// (PLAN §7.1) — and the chip's rectangle, because that is where the
    /// ghost flies home to if the drag is called off. Measured at press time
    /// rather than at cancel time: a paste of a cut can empty the clipboard
    /// mid-drag and take the chip with it, and a ghost has to land somewhere
    /// it can be seen landing.
    on_yank: Option<egui::Rect>,
    /// The press landed on a tab chip, which drags the tab out into a window
    /// (PLAN §2).
    on_tab: Option<usize>,
    /// The press landed on empty space a band select may start from (PLAN
    /// §7.5) — decided by [`App::band_origin`], which holds the rules.
    ///
    /// In short: anywhere in the three panes that nothing else answers. The
    /// list pane's empty space, as always. The parent column **below its
    /// rows** only, because its rows are clicked to go somewhere and do it on
    /// mouse-down. And the preview pane, except for its transport strip, and
    /// except for a picture that is zoomed past fit or pressed with `Ctrl` —
    /// that drag is the pan or the zoom (`preview::gesture`). Wherever it
    /// starts, the band selects *list* rows: the rectangle is drawn in window
    /// space and clipped to the list before it is read as rows.
    ///
    /// Never through something floating over the panes — a toast, the tray,
    /// a modal card, the help sheet, the rename card: a press that landed on
    /// one of those must not also start dragging a rectangle across the rows
    /// it was covering.
    band_origin: bool,
    /// The press landed in the text of the prompt on the top row.
    ///
    /// A drag from there is text selection — never a band, never a tab drag —
    /// and it starts with the first point of travel rather than after
    /// [`crate::mouse::DRAG_THRESHOLD`]: a hand that has not left the
    /// character it pressed on has selected nothing yet, so there is no slip to
    /// forgive. Only a single press drags a selection out. A double or triple
    /// click has already selected what it meant to, and a button held a point
    /// off where it went down must not trade that for the character under it.
    ///
    /// While it is set, nothing but the field answers the pointer
    /// ([`select::Gesture::Text`]).
    in_prompt: Option<FieldPress>,
    /// A plain press on a row that was already selected, which keeps the whole
    /// selection in case it is about to be dragged. Let go without a drag, it
    /// was a click on that one row after all, and the selection is put down.
    settles: bool,
    /// The press had no modifier and visual mode was off, so a band drawn from
    /// it starts a selection of its own rather than adding to the last one.
    fresh: bool,
    /// The press landed in the bulk rename card's template field or on one of
    /// its rows, with this many clicks of a quick run (1, 2 or 3).
    ///
    /// The card's own [`PressStart::in_prompt`]: a drag from a single press
    /// selects along the line the press put the caret in, from the first point
    /// of travel, and nothing but the card's text answers the pointer while it
    /// does ([`select::Gesture::Text`]). Which line is the card's to say: the
    /// press gave that field the keyboard.
    in_bulk: Option<u8>,
    /// The press landed on a scrollbar's thumb — a pane's, a card's, a
    /// menu's, the bulk rename card's — which bar, and how far below the
    /// thumb's top the hand took hold of it.
    ///
    /// The offset is what keeps the thumb under the hand. Without it the first
    /// frame of the drag would jump the thumb's top to the pointer. While it is
    /// set the drag is the thumb's from the first point of travel, with no
    /// threshold (the view follows the hand, and a hand that has not moved has
    /// moved nothing), wherever the hand goes, on the card or off it; and
    /// nothing else answers the pointer ([`select::Gesture::Bar`]).
    scrollbar: Option<(Bar, f32)>,
    /// Whether the drag threshold has already been crossed, so the decision is
    /// made once rather than re-made every frame.
    dragging: bool,
}

/// A press in the top-bar prompt's text, carried by [`PressStart::in_prompt`]
/// for the drag that may follow it.
#[derive(Debug, Clone, Copy)]
struct FieldPress {
    /// How many clicks of a quick run the press made: 1, 2 or 3
    /// ([`crate::mouse::Clicks::count`]).
    clicks: u8,
    /// When the drag last scrolled the field, or would have, so the next
    /// frame scrolls by how long it has been ([`crate::mouse::field_scroll`]).
    ticked: Instant,
    /// Whether the drag is hanging past the field's edge with text left to
    /// scroll to: the one thing a text selection asks animation frames for,
    /// as [`select::Band::scrolling`] is for a band. A selection held still
    /// inside the field is the same pixels next frame.
    scrolling: bool,
}

/// One frame's worth of pointer state, read out of egui in a single pass.
///
/// Bundled because it is read once and used in six places, and because reading
/// it piecemeal is how two of those places end up disagreeing about whether the
/// button is down.
struct Pointer {
    at: Option<egui::Pos2>,
    /// Whether egui has a pointer *this frame* at all — false once it has left
    /// the window. Not the same question as `at`, which is a remembered
    /// position and outlives the hand that put it there.
    present: bool,
    /// Whether the pointer did anything this frame: moved, clicked, or turned
    /// the wheel. The signal that separates somebody looking at the window from
    /// a cursor left lying on it (see [`POINTER_PARKED`]).
    moved: bool,
    down: bool,
    pressed: bool,
    released: bool,
    secondary: bool,
    middle: bool,
    /// The mouse's back and forward thumb buttons, pressed this frame — egui's
    /// `Extra1` and `Extra2`, which is where egui-winit puts winit's `Back`
    /// and `Forward`.
    back: bool,
    forward: bool,
    /// The wheel this frame, in logical points.
    wheel: f32,
    /// The same wheel events in their own units, sign-flipped into the DOM's
    /// convention (positive = scrolling down).
    ///
    /// The preview's zoom needs the raw ticks, not a distance: it turns one
    /// notch into a *ratio* through its own `normalize_wheel`, and a delta
    /// already converted into "rows of a list" has thrown that away
    /// (`preview::gesture`).
    wheel_raw: Vec<(crate::mouse::WheelUnit, egui::Vec2)>,
    /// How far the pointer moved this frame, and how fast it is going in points
    /// per *millisecond* — egui reports points per second, and the Carousel's
    /// momentum constants are in milliseconds.
    delta: egui::Vec2,
    velocity: egui::Vec2,
    /// egui's normalized pinch factor, which it synthesizes from `Ctrl`+wheel.
    zoom_delta: f32,
    shift: bool,
    /// `Ctrl` (or the platform's command key): toggle one row's selection.
    toggle: bool,
    /// `Alt`, which only a drag reads — it is the third of the three drop verbs
    /// (`crate::dnd::verb_for`).
    alt: bool,
}

/// Where this frame drew the things a click can land on.
///
/// A borrow of the frame's own locals rather than of `self`, so a `&mut self`
/// handler can still be given the geometry it needs.
struct Geom<'a> {
    layout: &'a ui::Layout,
    /// How many items fit in the list pane — what a half-page means, and what
    /// a palette row has to hand `run` when it dispatches a command.
    page: usize,
    /// The list pane's content box, and how far it has scrolled.
    list: egui::Rect,
    list_scroll: f32,
    /// `Some` when this directory is drawn as a grid: the tile geometry every
    /// hit test goes through (see [`crate::grid::pane_at`]).
    grid: Option<grid::Metrics>,
    parent: egui::Rect,
    /// The left pane's places, where it shows them.
    places: &'a crate::sidebar::Geometry,
    parent_scroll: f32,
    /// How many rows fit in the parent column: its page, as `page` is the
    /// list's.
    parent_page: usize,
    /// The two panes' scrollbars, where they are drawn this frame; `None`
    /// where the listing fits ([`crate::scrollbar`]).
    list_bar: Option<crate::scrollbar::Geometry>,
    parent_bar: Option<crate::scrollbar::Geometry>,
    crumbs: &'a [egui::Rect],
    overlay: &'a Option<OverlayGeom>,
    /// The top row's crumbs, filter chip and cluster (PLAN §2).
    top: &'a chrome::TopGeom,
    menu: &'a Option<menu::Geometry>,
    /// The yank tray (PLAN §7.1).
    tray: &'a crate::tray::Geometry,
    /// The toast, when one is up (PLAN §5): the plate, and the offer inside it.
    toast: Option<crate::toast::ToastGeom>,
    /// How wide each tab's chip is this frame ([`chrome::tab_widths`]).
    tabs: &'a [f32],
    /// The text of the prompt on the top row, when one has taken it
    /// ([`chrome::prompt_field_geometry`]).
    prompt: Option<&'a chrome::FieldGeom>,
    /// The help sheet's card, while it is up.
    help: Option<egui::Rect>,
    /// The which-key card, while it is fully up.
    which: Option<&'a crate::whichkey::Geometry>,
}

impl Geom<'_> {
    /// One pane's scrollbar, when it has one this frame.
    fn bar(&self, column: Column) -> Option<crate::scrollbar::Geometry> {
        match column {
            Column::List => self.list_bar,
            Column::Parent => self.parent_bar,
        }
    }
}

/// Which piece of a path `c c` / `c d` / `c f` / `c n` copy (PLAN §7.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Piece {
    Path,
    Dirname,
    Filename,
    Stem,
}

/// egui's wheel unit, in this program's spelling.
fn wheel_unit(unit: egui::MouseWheelUnit) -> crate::mouse::WheelUnit {
    match unit {
        egui::MouseWheelUnit::Point => crate::mouse::WheelUnit::Point,
        egui::MouseWheelUnit::Line => crate::mouse::WheelUnit::Line,
        egui::MouseWheelUnit::Page => crate::mouse::WheelUnit::Page,
    }
}

/// How long after the last change the state file is written (PLAN §2).
///
/// Two seconds. Long enough that walking through five directories toggling
/// views is one write rather than five, short enough that anything you did more
/// than a moment ago is already on disk if the machine goes down. It is a
/// deadline, not a timer: one scheduled wake-up, and the resting state has
/// none.
const STATE_FLUSH: Duration = Duration::from_secs(2);

/// How many rows either side of the visible window take part in a FLIP.
///
/// Four. Enough that a row travelling in from just off the edge is already in
/// the animation when it arrives — otherwise it would pop into place at the top
/// of the pane rather than sliding in — and small enough that a re-sort of a
/// ten-thousand-file directory animates a couple of dozen things rather than
/// ten thousand.
const FLIP_MARGIN: usize = 4;

/// The state file's write-behind timer (PLAN §2).
///
/// df-core's [`StateStore`] knows *what* changed and refuses to write when
/// nothing has; this owns *when*. The two failures it sits between are real:
/// writing on every change is an atomic replace per keystroke of a `,` chord,
/// and writing only at quit loses the session to any crash. A deadline rather
/// than a timer, so an idle window with a pending write schedules exactly one
/// wake-up and then sleeps (PLAN §1).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct WriteBehind {
    due: Option<Instant>,
}

impl WriteBehind {
    /// Something changed. Arms the write, or leaves it alone when the store
    /// says there is nothing to save.
    ///
    /// The deadline is pushed out by each change rather than fixed at the
    /// first, which is what makes it a debounce: toggling five directories in
    /// four seconds is one write, not five.
    fn touch(&mut self, dirty: bool, now: Instant) {
        if dirty {
            self.due = Some(now + STATE_FLUSH);
        }
    }

    /// Is the write owed? Disarms itself when it says yes, so one arming is
    /// one write.
    fn ready(&mut self, now: Instant) -> bool {
        match self.due {
            Some(due) if now >= due => {
                self.due = None;
                true
            }
            _ => false,
        }
    }

    /// How long until the write, for the repaint deadline. `None` is the
    /// resting state: nothing pending, no frame owed.
    fn deadline(&self, now: Instant) -> Option<Duration> {
        Some(self.due?.saturating_duration_since(now))
    }

    /// Forget the pending write — the quit path, which is doing it now.
    fn disarm(&mut self) {
        self.due = None;
    }
}

/// The home directory (`$HOME` on Linux and macOS), for shortening the paths
/// a jump overlay lists.
fn home() -> Option<PathBuf> {
    df_core::platform::dirs::home()
}

/// Seconds since the epoch, which is the clock zoxide's frecency is scored
/// against. A clock before 1970 scores everything as ancient rather than
/// panicking, which is the right way for a bad clock to fail.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A path's last component, as a `String`.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// "file is" / "files are", for the one message that needs it.
fn plural_verb(n: usize) -> &'static str {
    if n == 1 {
        "file is"
    } else {
        "files are"
    }
}

/// What the photo-edit commands say about rows that are not files on this
/// machine — an archive's, a server's, the trash's — which delightviewer,
/// reading the file itself, cannot be pointed at.
const PHOTO_EDITS_LOCAL: &str = "Photo edits work on local files";

/// What they say when a target is not a picture, or there is none.
const PHOTO_EDITS_PICTURES: &str = "Photo edits are for pictures only";

/// The photo-edit commands as the palette and the row menu name them.
const PHOTO_EDIT_ROWS: [(&str, Command); 3] = [
    ("Paste look", Command::PasteLook),
    ("Export edited photos", Command::ExportEdits),
    ("Clear stored edits", Command::ClearEdits),
];

/// What printing says where the platform does not print yet
/// ([`crate::platform::print::SUPPORTED`]).
const PRINT_UNSUPPORTED: &str = "Printing is not available on this platform";

/// What printing says inside an archive, whose rows are no file a PDF can be
/// made of until they are out of it.
const PRINT_IN_ARCHIVE: &str = "Extract it first";

/// Where a print job's file is.
enum PrintSource {
    /// On this machine.
    Local(PathBuf),
    /// On a remote service, to be downloaded first.
    Remote(df_core::vfs::VfsPath, Arc<df_core::vfs::Vfs>),
}

/// One file of a print run, on its job: to the printer under the card's
/// `request` ([`crate::print::print_file`]), downloaded first when it is
/// remote — into a folder of its own under the print scratch folder, under
/// the name it has on the server, so the job, the PDF and any error are named
/// as it is — and the download removed once it has printed. The first of a
/// session sweeps away the scratch folders crashed sessions left
/// ([`crate::print::sweep_leftovers`]).
fn print_file(
    source: PrintSource,
    request: &crate::cups::LpRequest,
    ctx: &TaskCtx,
) -> crate::print::Printed {
    use crate::print::Printed;
    crate::print::sweep_leftovers();
    let scratch = crate::print::scratch();
    let (file, fetched) = match source {
        PrintSource::Local(file) => (file, None),
        PrintSource::Remote(at, vfs) => {
            let dir = match crate::print::fresh_dir(&scratch) {
                Ok(dir) => dir,
                Err(e) => return Printed::Failed(e),
            };
            let file = dir.join(df_core::path::made_valid(at.name()).as_ref());
            // A failed or cancelled download removes what it had written.
            if let Err(e) = vfs.download(&at, &file, ctx) {
                let _ = std::fs::remove_dir(&dir);
                return if ctx.is_cancelled() {
                    Printed::Stopped
                } else {
                    Printed::Failed(e.to_string())
                };
            }
            (file, Some(dir))
        }
    };
    let printed = crate::print::print_file(&file, request, &scratch, ctx, crate::cups::send);
    if let Some(dir) = fetched {
        if let Err(e) = std::fs::remove_file(&file) {
            log::debug!("{}: {e}", file.display());
        }
        let _ = std::fs::remove_dir(&dir);
    }
    printed
}

/// How a session ended, and therefore what gets written on the way out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quit {
    /// `q`, or closing the window: the shell wrapper follows you here.
    WriteCwd,
    /// `Q`: leave the shell where it was (PLAN §4.1). Also a picker's
    /// `Cancel`, and its `Esc` with nothing left to dismiss: the dialog closes
    /// having picked nothing.
    Silent,
    /// A pick in a `--chooser-file` session: the picked paths go out, and the
    /// cwd-file deliberately does not. A pick that also wrote the cwd would
    /// answer a question nobody asked with the directory the picked file
    /// happened to be in.
    Chosen,
}

/// How a `Save as:` name was answered (see [`App::save_as`]).
#[derive(Debug, Clone, PartialEq, Eq)]
enum SaveAs {
    /// Picked, or handed to the replace confirm: the prompt closes.
    Done,
    /// Not a name at all — empty, or a path. The prompt stays open with this
    /// beside the field, where the text it is about is.
    Refused(String),
    /// A name, but a folder's. A toast has said so, and the prompt stays open
    /// as typed.
    Kept,
}

/// What `Enter` does on a filter that has hidden every row in the folder
/// (see [`App::filter_ran_out`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RanOut {
    /// Takes the query to the search panel, which walks everything below
    /// here: the filter only ever looked in this one folder.
    Search,
    /// Commits the filter as always. The listing is one the search panel
    /// cannot walk — an archive, a remote service, the trash — so there is
    /// nowhere further to look.
    Here,
}

impl RanOut {
    /// What the prompt says beside the query, in the place an error would go
    /// but not in an error's colour: nothing is wrong with what was typed, the
    /// folder simply does not have it. The half after the dot is said only
    /// where it is true.
    fn hint(self) -> &'static str {
        match self {
            RanOut::Search => "No matches here · Enter searches everywhere",
            RanOut::Here => "No matches here",
        }
    }
}

/// The whole application.
pub struct App {
    /// `None` until `resumed` — winit only hands out a window once the platform
    /// is ready, and on Wayland that is not at construction time.
    gfx: Option<Gfx>,
    /// The handle worker threads take a clone of. Built in `main` before the
    /// window exists, so the cold-start ordering PLAN §6 asks for — workers
    /// started *before* the window — is what actually happens.
    waker: Waker,
    /// When the next frame is owed, if one is. `None` means "asleep until
    /// something happens" — the resting state.
    repaint_at: Option<Instant>,
    /// The earliest *delayed* repaint egui has asked for from a thread that is
    /// not the UI thread, waiting to be folded into `repaint_at`.
    ///
    /// An immediate off-thread request is a bell-ring and nothing else (see
    /// `init_gfx`). A delayed one used to be dropped on the floor by the same
    /// gate: the loop was asleep on `Wait`, so nothing would re-derive
    /// `repaint_delay` until some *other* event caused a frame, and an
    /// animation driven from a worker simply stopped. The deadline is carried
    /// across here instead, and `about_to_wait` folds it in.
    off_thread_repaint: Arc<Mutex<Option<Instant>>>,
    /// How many of the bells outstanding on the loop's queue were rung by a
    /// *delayed* off-thread repaint request and by nothing else.
    ///
    /// `Wake` carries no payload, so `user_event` cannot ask who rang — and it
    /// used to answer every ring with an immediate frame, including the rings
    /// that meant "a frame in 300 ms please". That turned every delayed request
    /// into a frame now *and* a frame then: an off-thread animation ran at the
    /// loop's full speed instead of at the rate it asked for, which is PLAN
    /// §1's idle rule broken by the one mechanism that exists to keep it.
    ///
    /// A count rather than a flag, because several requests can be outstanding
    /// at once, and consumed one per `user_event` so the arithmetic comes out
    /// whatever order the rings arrive in: `K` delayed rings and `M` other
    /// rings still produce `M` immediate frames. The deadline itself is never
    /// lost — it is in `off_thread_repaint`, which `about_to_wait` folds in on
    /// the very pass that skipped the frame.
    delayed_repaints: Arc<AtomicUsize>,
    /// Consecutive frames the surface refused (`Gfx::present` answered
    /// `Retry`). Drives the retry back-off in `redraw`, and is reset by the
    /// first frame that lands. An *occluded* window is not counted: it is not a
    /// failure, and there is nothing to retry.
    present_failures: u32,
    /// One display refresh on the monitor the window is on, cached (see
    /// [`App::frame_interval`]). `None` means "ask the windowing system again".
    frame_interval: Option<Duration>,
    /// The off-thread stall detector (see [`crate::watchdog`]).
    watchdog: crate::watchdog::Watchdog,
    logged_first_frame: bool,
    /// One-shot marker for PLAN §6's cold-start measurement: the first frame
    /// that actually had rows in it. Separate from `logged_first_frame`,
    /// because the two numbers answer different questions — how long until
    /// there is a window, and how long until there is a *directory* — and in a
    /// cold cache they are not the same instant.
    logged_first_listing: bool,

    // ── The model ───────────────────────────────────────────────────────────
    config: Config,
    theme: Theme,
    /// The side on screen, resolved ([`crate::theme`]). Replaced whole the
    /// frame the window turns light or dark ([`App::apply_appearance`]).
    palette: Palette,
    /// The tag colours ([`crate::tags`]): the seven built in and `[tags]`,
    /// resolved against the side on screen once rather than per dot, and
    /// again when the window turns ([`App::apply_appearance`]).
    tag_colors: crate::tags::TagColors,
    /// The `Tags:` prompt's work in progress, from `T` to `Enter`
    /// ([`tags`]).
    tag_draft: Option<tags::Draft>,
    /// The palette for chrome drawn over a picture — always a dark one
    /// ([`Palette::for_media`]).
    media_palette: Palette,
    /// Which side this session asks for: `[flavor] mode` until a `theme-*`
    /// command says otherwise. Per session, and never written back.
    theme_mode: ThemeMode,
    /// The side the desktop last said it prefers, and dark until it has.
    desktop_side: Appearance,
    /// The portal watcher, once this session has followed the desktop
    /// ([`crate::appearance`]). Kept after a `theme-dark` or `theme-light`,
    /// so `theme-auto` finds the answer already there, and replaced when its
    /// line has gone ([`App::revive_desktop`]).
    desktop: Option<crate::platform::appearance::Desktop>,
    /// How this app reaches the desktop: the session bus, or `None` for a
    /// test's `App`, which reads nothing from this machine and hands in a
    /// [`crate::platform::appearance::Desktop::fake`] — or a socket pair — of its own
    /// when it wants one.
    desktop_bus: Option<crate::platform::appearance::Connect>,
    /// `theme-auto` has been asked for and not yet said what it is following:
    /// the toast waits for the watcher to be listening, or to have failed.
    announce_follow: bool,
    /// The live view settings: sort, linemode, hidden. Starts as the config's
    /// and is what the `,`, `m` and `.` bindings change.
    mgr: MgrConfig,
    /// The shuffle for `, r`. Held rather than redrawn per sort, so a random
    /// order stays put while it is scrolled.
    seed: u64,
    keymap: Registry,
    /// The name being typed, while typing jumps to one ([`typing`]).
    typeahead: typing::Typeahead,
    /// The goto table `[goto]` and the keyed pins make, and the keymap from
    /// before the pins that each change to them rebuilds from.
    places: places::Places,
    keys: KeymapState,
    context: ContextStack,
    scanner: Scanner,
    watcher: Watcher,
    /// The preview pane's whole state: its workers, what it is showing, and
    /// how far that has been scrolled (PLAN §6).
    preview: PreviewPane,
    /// The transport, built the first time a playable file is hovered and kept
    /// after that (PLAN §4.3). `None` is the resting state of a session that
    /// has only ever looked at photographs: no cpal device, no decode thread.
    player: Option<Player>,
    /// Where the position strip drew its controls last frame (PLAN §7.5).
    ///
    /// The strip lays itself out during the paint — the track's ends depend on
    /// how wide the two timecodes came out — so the hit test reads the previous
    /// frame's answer rather than guessing at the geometry a second time. One
    /// frame of lag on a target that only moves when the window is resized.
    transport_hits: Option<crate::playback::strip::Hits>,
    /// A scrub in progress: the pointer went down on the track and everything
    /// it does until it comes up is a seek, wherever it wanders.
    scrubbing: bool,
    /// The Range's rubber band while a drag is past the end of the track…
    scrub_overshoot: f32,
    /// …and the spring that puts it back on release, as `(from, when)`.
    scrub_spring: Option<(f32, Instant)>,
    /// ffmpeg's answer about the hovered file, off the paint thread.
    prober: Prober,
    /// The last few probes, so arrowing back onto a clip does not re-open it.
    ///
    /// A tiny ring rather than a cache with a policy: what it has to cover is a
    /// `↓ ↑` and a walk back up a directory, and past that the probe is cheaper
    /// than remembering.
    probes: Vec<(PathBuf, Option<TemporalInfo>)>,
    /// What a probe is in flight for, so a held `↓` asks once per file.
    probing: Option<PathBuf>,
    /// Whether the keystroke being routed came from key **repeat**.
    ///
    /// The shuttle ladder is the only thing in the program that cares — a held
    /// `l` is paced to one doubling per `SHUTTLE_HOLD_STEP` while discrete
    /// presses double instantly (PLAN §4.3) — so it is carried as one field
    /// beside the press rather than threaded through every command's signature.
    key_repeat: bool,
    tabs: Tabs,
    /// `--cwd-file`, written on a `q` quit (PLAN §3).
    cwd_file: Option<PathBuf>,
    /// `--chooser-file` and its switches. `Some` is what makes this session a
    /// *picker*: the system file dialog, standing where GTK's would (see
    /// [`crate::cli`]). Not to be confused with `picker`, which is `O`'s
    /// opener card.
    chooser: Option<crate::cli::Chooser>,
    /// Which rung of `.`'s ladder a file dialog with type filters is on (see
    /// [`Showing`]). Meaningless without filters, where `.` is the plain
    /// hidden toggle it always was.
    showing: Showing,
    /// The file a save dialog suggested, when the portal handed us one — the
    /// path termfilechooser created before launching us (see
    /// `build/delightfile-wrapper.sh`), or, through `--portal`, the file the
    /// caller says it is saving (`current_file`).
    ///
    /// Held because it is the one existing file a save may land on without
    /// being asked about: asking "Replace photo.jpg?" about the name the
    /// dialog itself offered a second ago would be a question with only one
    /// sensible answer.
    suggested: Option<PathBuf>,
    /// What a pick picked, held until `finish` writes it.
    ///
    /// Carried rather than written where it is chosen, so the one place a
    /// session can end is the one place anything is written — the same reason
    /// `Quit` exists at all.
    chosen: Vec<PathBuf>,
    quit: Option<Quit>,
    /// Whether [`App::wrap_up`] has run: the quit's files are written and
    /// the desktop device is gone. `exiting` reads it, because on macOS
    /// Cmd+Q ends the program through winit's application delegate without
    /// a `CloseRequested` first, and what `finish` would have written must
    /// still be written.
    finished: bool,

    // ── Input ───────────────────────────────────────────────────────────────
    /// Keystrokes that arrived since the last frame. Queued rather than acted
    /// on in `window_event` because a command needs the pane geometry — a page
    /// is however many rows are on screen — and that is only known mid-frame.
    /// An input method's commits queue here too, so they keep their place
    /// among the keys.
    pending_keys: Vec<Typed>,
    /// What an input method is composing, and the field it is composing in
    /// ([`App::ime`]). Drawn in that field at its caret, and dropped once the
    /// keyboard is somewhere else.
    composition: Option<(crate::input::Field, crate::input::Composition)>,
    /// Where the caret of the field with the keyboard was drawn last frame,
    /// for [`App::text_field`] to hand the input method.
    field_caret: Option<(crate::input::Field, egui::Rect)>,
    modifiers: ModifiersState,
    /// Whether this window has the keyboard focus, from
    /// `WindowEvent::Focused`. Starts true: a window that has just been mapped
    /// is the one being looked at, and winit does not always send a `Focused`
    /// for it.
    window_focused: bool,
    /// What [`crate::platform::desktop::Desktop::ready`] said last frame.
    ///
    /// Only the *transition* matters. A thread that dies takes every copy and
    /// paste in flight with it, and nothing else notices: the send was accepted
    /// into a channel whose reader has gone, so no answer is ever sent and the
    /// window waits on it forever. See [`App::clipboard_thread_gone`].
    clipboard_ready: bool,
    /// When the pointer last did anything — moved, clicked, or turned the
    /// wheel. `None` until it does. See [`POINTER_PARKED`].
    pointer_moved_at: Option<Instant>,
    /// Whether the mouse's row highlight is parked because the keyboard moved
    /// the cursor — see [`crate::hover::Parking`], which is where the rule and
    /// its reasons live.
    row_hover: crate::hover::Parking,
    /// …and the menu's, parked by the menu's own arrows: a pointer resting
    /// on one of its rows would otherwise take the cursor back to that row on
    /// the next frame, and with it whatever the arrow had scrolled into view.
    menu_hover: crate::hover::Parking,
    /// How wide each tab's chip was the last time the strip was measured
    /// ([`chrome::tab_widths`]), kept so the drag — which runs from pointer
    /// events, off the frame that measured — lays its chips out from the same
    /// numbers the paint did.
    tab_widths: Vec<f32>,
    /// The top row's prompt, when something is being typed into it.
    prompt: Option<Prompt>,
    /// Visual mode (`v` / `V`), while it is on.
    visual: Option<Visual>,
    /// The pointer's own state (PLAN §7.5): what the last click was, where the
    /// button went down, and the band it is dragging.
    clicks: crate::mouse::Clicks<Control>,
    press: Option<PressStart>,
    /// The row the mouse last named by itself, for the `Ctrl`-click that may
    /// follow ([`App::take_clicked_row`]).
    clicked: Option<PathBuf>,
    band: Option<select::Band>,
    /// The menu that is up — the right-click one or the app menu, one at a
    /// time — or fading (see [`menu::Menu`]).
    menu: Option<menu::Menu>,
    /// Where the app menu's button is on the top row ([`chrome::menu_button_rect`]):
    /// what the menu hangs from when `F10` opens it rather than a click, which
    /// has no geometry of its own to hand over. Where the row has no button
    /// (macOS, `platform::menubar::MENU_BUTTON`), the corner it would be in.
    menu_button: egui::Rect,
    /// The window the menu is laid out in, for the keys that scroll it: an
    /// arrow onto a row the card has scrolled out of view has to know how
    /// tall the card can be to bring the row back. The whole plane until the
    /// first frame has measured one, which is a window nothing is too tall
    /// for.
    menu_area: egui::Rect,
    /// The last `/` or `?`, so `n` and `N` have something to repeat.
    last_find: Option<(String, FindDirection)>,

    // ── Overlays ────────────────────────────────────────────────────────────
    /// The `~` / `F1` help browser's view state, while it is open.
    help: Option<Help>,
    /// The help browser's own `f` filter. Held here rather than in the prompt
    /// so that submitting the filter can close the bar without also throwing
    /// away what was typed into it.
    help_query: String,
    /// How many lines the sheet is showing, published by the frame that laid it
    /// out so that `PageDown` in the sheet moves by a page *of the sheet*
    /// rather than by a page of the pane behind it.
    help_rows: usize,
    /// How many lines the sheet has this frame, read out of the registry
    /// once, beside its card, for its bar and its wheel: what they clamp the
    /// sheet's scroll to, without reading the registry again for it. Written
    /// every frame before either reads it, and never read in a frame that
    /// did not write it: it is not a cache, the lines being rebuilt each frame
    /// for the reason [`App::move_help_cursor`] gives.
    help_line_count: usize,
    /// `Ctrl+p`, `z` and `Z` — the one fuzzy card, whichever of the three
    /// opened it (PLAN §4.4, §7.2). One field because they are one surface:
    /// two of them open at once is not a state that exists.
    finder: Option<Finder>,
    /// Which commands have been run from the palette this session, so an empty
    /// palette opens on what you did last. Session-local; see
    /// [`crate::finder::Mru`].
    mru: finder::Mru,
    /// zoxide's database, read once when `z` or `Z` first asks for it.
    ///
    /// Lazy because a session that never jumps should not pay to parse a
    /// database it will not look at, and cached because re-reading it on every
    /// keystroke of a `Z` query would be a file read per character.
    zoxide: Option<Vec<df_core::zoxide::ZoxideDir>>,
    /// `s` / `S`, while one is open (PLAN §7.2).
    search: Option<Search>,
    /// The preview owes the search cursor a scroll-to-line.
    ///
    /// A flag rather than a scroll every frame: `scroll_to` clamps against the
    /// height the *last* paint measured, so the first attempt after a result is
    /// highlighted usually lands short and has to be repeated once the preview
    /// has loaded — but repeating it unconditionally would be a window that
    /// never goes to sleep (PLAN §1).
    search_follow: bool,
    /// How many hits the search panel is showing, published by the frame
    /// before the keys are routed, as [`App::help_rows`] is for the sheet: its
    /// `PageDown` is a page of hits, not of the pane beside it.
    search_rows: usize,
    // ── Operations (PLAN §5) ────────────────────────────────────────────────
    /// The worker pool. Started before the window, like every other worker.
    engine: TaskEngine,
    /// The engine's transition stream, taken **once** at startup: `events()`
    /// replaces the channel every time it is called, so a second call would
    /// silently orphan the first receiver.
    task_events: crossbeam_channel::Receiver<TaskEvent>,
    /// What launched programs that ended badly have to say
    /// ([`App::launch_failure`]).
    launch_failures: (
        crossbeam_channel::Sender<String>,
        crossbeam_channel::Receiver<String>,
    ),
    /// The clipboard's and the drag's paths, as the row painter asks for them.
    clip_set: PathSet,
    drag_set: PathSet,
    ops: Vec<PendingOp>,
    /// The undo stack (PLAN §5).
    journal: Journal,
    /// What `y` / `x` filled and `p` will paste.
    clipboard: Clipboard,
    /// What the top row's clipboard chip is drawn from (PLAN §4.1).
    yank: Option<YankChip>,
    /// The committed filter's chip, which outlives the filter by one fade.
    filter_chip: Option<FilterChip>,
    /// How many lines the top row is showing, a high-water mark for the life of
    /// one prompt (see [`App::sync_path_lines`]).
    path_lines: usize,
    /// How wide the panes are, and the two dividers between them
    /// ([`crate::divider`]): the widths as the state file keeps them — from
    /// there when it has a record, from the config's `ratio` when it does
    /// not — and everything moving between those and the screen.
    dividers: Dividers,
    /// The one-at-a-time toast.
    toasts: Toasts,
    /// The modal card, when one is up. While it is, keys are matched against
    /// its context *alone* — see [`App::overlay_key`].
    dialog: Option<Dialog>,
    /// `O`'s opener chooser.
    picker: Option<Picker>,
    /// `w`'s task panel.
    panel: Option<TaskPanel>,
    /// The undo history card (`undo-history`).
    undo_history: Option<HistoryCard>,
    /// `Tab`'s spot panel (PLAN §6).
    spot: Option<Spot>,
    /// The git front end, started the first time something asks it a question.
    ///
    /// Lazy because most of what this program does needs no git at all: a
    /// session spent in `~/Pictures` should not pay for a worker thread and a
    /// `git status` process that nothing was ever going to read.
    git: Option<df_core::git::Git>,
    /// An archive being listed off the event loop (PLAN §7.3), and what the
    /// listing is for.
    ///
    /// One at a time: opening a second archive while the first is still being
    /// read replaces the request, because there is one list pane and only the
    /// last thing asked for can land in it.
    archive_job: Option<PendingArchive>,
    /// The recursive-size walker, started the first time "what's big" is asked
    /// for. `None` is the resting state of a session that never asked: two
    /// worker threads and a cache bought for a feature nobody used is exactly
    /// the cost PLAN §1's idle discipline is about.
    du: Option<df_core::du::DuScanner>,
    /// PLAN §7.3's "what's big" mode, while it is on.
    usage: Option<crate::usage::Usage>,
    /// Recursive sizes for the directories in the listing on screen
    /// (PLAN §7.3). Always present and usually empty; see
    /// [`crate::folders`].
    folders: crate::folders::Folders,
    /// When the size sort was last re-applied to the walk's numbers.
    ///
    /// The coalescing clock for [`App::apply_folder_sizes`]: the numbers land
    /// on every batch, the *order* changes at most once every
    /// [`FOLDER_RESORT`].
    folders_sorted: Option<Instant>,
    /// The udisks2 worker, started the first time `M` is pressed. `None` is the
    /// resting state of a session that never asked about disks: no thread, no
    /// system-bus connection.
    udisks: Option<crate::mounts::Mounts>,
    /// The left pane's places: what it lists and how far it is scrolled.
    sidebar: sidebar::Places,
    /// The desktop's font and motion, asked for by [`App::new`] and taken as
    /// the window is made.
    style: Option<crate::style::Asked>,
    /// The Places card, while it is open (PLAN §7.4).
    mounts: Option<crate::mounts::Card>,
    /// Connections to servers in flight, from the card's connect prompt, and
    /// phones being mounted from the card.
    connects: Vec<PendingConnect>,
    /// How `gio` is run to mount and unmount a share or a phone: `gio` itself,
    /// or in a test, a stand-in that notes what it was asked
    /// ([`crate::mounts::Gio`]).
    gio: crate::mounts::Gio,
    /// Where gvfs-fuse shows gvfs's mounts, `$XDG_RUNTIME_DIR/gvfs`: where a
    /// phone's directory is looked for, and the trees the size column and the
    /// thumbnails leave alone ([`df_core::du::on_device`]). A test's sandbox
    /// in a test.
    gvfs: PathBuf,
    /// `gio mount --monitor`, heard for the life of the window: a phone
    /// plugged in, a share or a phone going away
    /// ([`crate::platform::mounts::Monitor`]). Started by [`App::new`] — never
    /// in a file dialog, never in a test — and `None` on a machine without
    /// gio.
    gio_monitor: Option<crate::platform::mounts::Monitor>,
    /// How many times a dead watcher has been started again: once at most
    /// ([`crate::mounts::restart_due`]).
    gio_restarts: u32,
    /// Syncs on the pool, and what each owes the window when it lands
    /// (`app/syncing.rs`).
    syncs: Vec<crate::sync::Running>,
    /// Whether the yank tray is out (PLAN §7.1, [`crate::tray`]). Closed by
    /// [`App::clamp_tray`] the moment the clipboard has nothing to list.
    tray_open: bool,
    /// The first row the tray draws, moved by the wheel over the card.
    tray_first: usize,
    /// The fraction of a row the wheel has rolled over the tray and not yet
    /// spent ([`crate::tray::scroll`]).
    tray_carry: f32,
    /// When the tray's rows last scrolled, for its bar. Forgotten while the
    /// tray is shut, so opening it is never a scroll.
    tray_bar: crate::scrollbar::Linger,
    /// The folders listed under `Go to:` as a path is typed, empty while that
    /// prompt is not open ([`App::sync_path_menu`]).
    path_menu: crate::pathmenu::PathMenu,
    /// The touchpad travel `Ctrl`+wheel has gathered over the list and not yet
    /// spent on a rung of the view-scale ladder, in points, DOM-signed
    /// ([`App::wheel_scale`]). Let go of `Ctrl` and it is dropped.
    scale_wheel: f32,
    /// The archive entry the preview card is showing, and its text if it had
    /// any: `(archive, inner path, body)`. The body is `None` until the
    /// worker that reads it comes back (see [`crate::preview::body`]).
    archive_preview: Option<(PathBuf, String, Option<String>)>,
    /// The one worker behind both card bodies — the archive entry's text and
    /// the remote row's downloaded text. A tab is in an archive *or* on a
    /// remote service, never both, so one thread and one token serve them.
    bodies: crate::preview::body::Bodies,

    // ── Remote services (PLAN §7.6) ─────────────────────────────────────────
    /// The vfs, started the first time `g 1` asks for a service.
    ///
    /// `None` is the resting state of a session that never went anywhere
    /// remote: no worker thread, no `ssh`, no `vfs.toml` read — the same
    /// laziness `git`, `du` and `udisks` get, and for the same reason.
    /// [`Arc`] because a download job outlives the frame that spawned it.
    vfs: Option<Arc<df_core::vfs::Vfs>>,
    /// Every local file a remote session has produced, and the one place they
    /// are removed from. Swept on quit.
    temps: crate::remote::Temps,
    /// Remote operations running on the pool, and what each owes the UI when it
    /// lands. Plural because a download and a rename can be in flight at once.
    remote_ops: Vec<PendingRemote>,
    /// The print run going on, if one is: the file whose turn it is, and the
    /// files waiting behind it ([`App::print_paths`]).
    printing: Option<PrintRun>,
    /// The preview card's state for the remote row under the cursor.
    remote_preview: Option<RemotePreview>,
    /// The row the cursor is resting on and since when — the preview's debounce
    /// (see [`crate::remote::PREVIEW_DEBOUNCE`]). A held `↓` through a hundred
    /// remote rows has to cost nothing at all.
    remote_hover: Option<(String, Instant)>,
    /// Services that have answered at least once this session.
    ///
    /// What the "Connecting to …" sticky toast is keyed on: the *first* listing
    /// of a service is a TCP connect, a key exchange and possibly a whole
    /// `ProxyJump` chain, and it is the only wait the user needs telling about.
    /// Every listing after it is one round trip on a connection that is already
    /// up, and a toast for that would be noise.
    remote_connected: HashSet<String>,

    // ── The trash (PLAN §7.4) ───────────────────────────────────────────────
    /// What the linemode column says in the trash view: each row's original
    /// directory, by name. Rebuilt with the listing, so it cannot describe rows
    /// that are no longer there.
    trash_notes: HashMap<String, String>,
    /// The snapshot the folder on screen is inside, read from its path on
    /// every arrival ([`snapshots`]); `None` in a live folder.
    snapshot_here: Option<df_core::snapshots::Snapshot>,
    /// In a snapshot, what the linemode column says: `deleted since` or
    /// `changed since` against the live folder, by name.
    snapshot_notes: HashMap<String, String>,
    /// What the trash weighs, for its chip and the Empty trash card
    /// ([`trash`]).
    trash_weight: crate::trashview::Weight,
    /// The du scanner's messages the trash's walk drained and left for the
    /// size column and "what's big" to read — see [`trash`] on why the one
    /// channel is drained through one door ([`App::drain_du`]).
    du_backlog: Vec<df_core::du::DuMessage>,
    /// When the trash next purges what `[mgr] trash_keep_days` has aged out,
    /// and the purge in flight ([`trash`]).
    trash_clock: trash::Clock,
    /// The home trash's root, found once by [`App::new`] — the trash `g t`
    /// shows and the clock purges. `None` in a test's `App`, whose `g t` then
    /// asks the environment as it always has, and in a session with no
    /// `$HOME`, where that asking says why there is no trash.
    trash_home: Option<PathBuf>,
    /// The repository the current directory is in, recomputed only when the
    /// directory changes.
    ///
    /// This field is what keeps the laziness above honest now that the *rows*
    /// want git too. The dots are wanted on every frame, and asking
    /// [`df_core::git::Git`] for them would start the worker in every session —
    /// including the ones spent entirely outside a repository, which is most of
    /// them. A walk up for `.git` is one `stat` per level, so doing it once per
    /// navigation and caching the `None` costs nothing and means a session in
    /// `~/Pictures` still never spawns a thread.
    repo: Option<PathBuf>,
    /// Where the cursor row was last drawn: what a rename popup and the opener
    /// picker anchor themselves to (PLAN §4.2, §6).
    cursor_rect: egui::Rect,
    /// The breadcrumb (PLAN §2), cached for the directory it describes.
    ///
    /// Rebuilt on a directory change rather than per frame: the segments are a
    /// handful of `String`s and the branch is two file reads
    /// (`df_core::git::repo`, which never spawns anything), but both are pure
    /// waste on the sixty frames a scroll costs.
    path_bar: (PathBuf, Vec<chrome::Crumb>, Option<String>),
    /// What git last said about the repository the top row's chip names, for
    /// that chip's tooltip. Refreshed beside the chip itself, so the number on
    /// the chip and the breakdown under it are always the same status.
    repo_counts: Option<df_core::git::DirtyCounts>,
    /// The little marks inside a row that are worth a word — the `ignored` tag,
    /// a size still being walked. The rect comes from the row painter (see
    /// [`ui::RowTips`]); the fade is the window's own instant-in/eased-out.
    tips: crate::hover::Hovers<ui::RowTip>,
    tip: Option<(ui::RowTip, egui::Rect)>,

    /// The which-key card's timing (PLAN §4).
    which: WhichKey,
    /// What the card lists, in df-core's declaration order, and the key each
    /// row's click presses. Kept after the chord resolves so the card has
    /// something to draw while it fades.
    which_rows: Vec<crate::whichkey::Row>,

    // ── Painting ────────────────────────────────────────────────────────────
    /// Hover/press amounts for every row on screen (PLAN §8).
    hovers: Hovers<Control>,
    ripples: Ripples<Control>,
    /// Whether a patched font was found and the real icons can be drawn.
    nerd: bool,
    /// The per-directory memory (PLAN §2). Loaded at startup, written back on
    /// a debounce — the store tracks *what* changed and this file owns *when*
    /// it is written. Not where the grid is: the view scale belongs to the tab
    /// (see [`Tab::scale`]).
    state: StateStore,
    /// When the state file is due to be written. See [`WriteBehind`].
    state_due: WriteBehind,
    /// The grid's thumbnail workers, started the first time a directory is
    /// drawn as a grid and kept after that.
    ///
    /// `None` is the resting state of a session that has only ever used the
    /// list: no threads, no textures, nothing decoded.
    thumbs: Option<Thumbs>,
    /// What the snapshot driver uploads textures to, having no `gfx`.
    #[cfg(test)]
    snapshot_ctx: Option<egui::Context>,
    /// How many entries share one row of the list pane: 1 in the list, the
    /// grid's column count in the grid.
    ///
    /// Held on the app rather than passed around because the two places that
    /// need it — the cursor commands in [`App::run`] and the wheel — run
    /// *before* the frame that measures the pane, so there is nothing to pass
    /// yet. Set at the top of every frame, so it is at most one resize stale
    /// and a resize cannot happen between a key and the frame it is routed in.
    columns: usize,
    /// How tall one row of the list pane is: a scaled row in the list, a whole
    /// row of tiles in the grid. Held for the same reason `columns` is.
    pane_step: f32,
    /// The row metrics the list pane and the parent column are both drawn at —
    /// PLAN §4.1's view-scale ladder, resolved for the directory the active tab
    /// is in. Published here for the same reason `pane_step` is: the hit test,
    /// the wheel and the cursor commands all run before the pane is measured.
    ///
    /// Beside a *grid* this is the largest list step, because the parent column
    /// is still a list and still has to line up with something.
    scale: ui::Scale,
    /// A re-sort in flight (PLAN §2's FLIP).
    flip: Option<Flip>,
    /// Where the visible rows were the moment a reordering command ran, waiting
    /// for the next frame's layout to animate against.
    ///
    /// Captured in [`App::run`] rather than in the frame, because by the time
    /// the frame runs the sort has already happened and "where things were" is
    /// gone.
    flip_before: Option<Snapshot>,
    /// Where the visible rows were drawn last frame — the thing `flip_before`
    /// is a copy of.
    last_layout: Snapshot,

    // ── Drag and drop (PLAN §7.1) ───────────────────────────────────────────
    /// The compositor-side data device: drags out, drops in. `None` when the
    /// protocol is not there to be had (see [`crate::platform::desktop`]), and every use
    /// of it is written so that is simply a session without cross-application
    /// drags rather than a session with a hole in it.
    data_device: Option<crate::platform::desktop::Desktop>,
    /// What the system clipboard is offering, mirrored from the data device's
    /// `selection` events (PLAN §7.4). Kept rather than asked for, because
    /// asking means `wl-paste --list-types` and a process spawn inside a frame.
    clipboard_types: Vec<String>,
    /// Has the compositor ever told us about a selection? Until it has, the
    /// mirror being empty means "we have not been told", not "the clipboard is
    /// empty" — and a paste guesses wrong either way, so it shells out instead.
    clipboard_seen: bool,
    /// Whether the system clipboard took the files this one holds
    /// ([`App::mirror_clipboard`]). While it has, the two are one clipboard,
    /// and files copied in another program replace what is carried here.
    clipboard_mirrored: bool,
    /// Copies waiting on the compositor's answer, oldest first. A copy is not
    /// a copy until it has answered (see [`crate::platform::desktop`]).
    ///
    /// A queue and not one slot: `c c` twice in quick succession sends two
    /// `SetSelection`s and gets two `Copied`s back, and a single slot meant the
    /// second request overwrote the first's message before its answer arrived —
    /// one toast for two copies, and the wrong one. The wayland thread reads
    /// commands and answers them in order, so first-in-first-out is the pairing.
    pending_copy: std::collections::VecDeque<PendingCopy>,
    /// What a paste will do with the bytes it asked the clipboard for.
    pending_paste: Option<PendingPaste>,
    /// `Ctrl+v` in a prompt, waiting for the same pipe. See
    /// [`PendingTextPaste`].
    pending_text_paste: Option<PendingTextPaste>,
    /// The `wl-copy --foreground` currently serving the fallback selection, and
    /// the toast it has not earned yet. See [`WlCopy`].
    wl_copy: Option<WlCopy>,
    /// The number the next [`PendingPaste`] or [`PendingTextPaste`] carries —
    /// one counter for both, so no answer can ever be mistaken for the other's.
    /// See [`PendingPaste::seq`].
    paste_seq: u64,
    /// How many text fields this window has opened: the prompts, and the bulk
    /// rename card, whose template and rows take a paste the same way. Stamped
    /// into a [`PendingTextPaste`] so that bytes which arrive after the field
    /// they were asked for closed are dropped rather than typed into whatever
    /// replaced it.
    prompt_opened: u64,
    /// A bulk rename closed with names changed in it, kept so that `r` on the
    /// same selection brings the work back rather than starting it again. Any
    /// other selection discards it ([`crate::bulk::Bulk::reopen`]); a rename
    /// that goes through clears it.
    bulk_draft: Option<Box<crate::bulk::Bulk>>,
    /// What `A` was pressed on, from the moment its prompt opens until the
    /// archive is queued — including while the Replace card asks about the
    /// name. See [`compress::Draft`].
    archive_draft: Option<compress::Draft>,
    /// The files in the hand, while there are any.
    drag: Option<Drag>,
    /// A tab chip being pulled out of the strip (PLAN §2's "drag a tab out to
    /// spawn a window"). Separate from [`Drag`] because it carries a *tab*, not
    /// files: nothing about targets, verbs, spring-open or the Wayland hand-off
    /// applies to it, and the one thing they share — the ghost and its flight
    /// home — is shared by using the same painter and the same
    /// [`dnd::SpringBack`].
    tab_drag: Option<TabDrag>,
    /// A chip on its last few points into the slot it was dropped in. Outlives
    /// the drag it belongs to, exactly as [`SpringHome`] does.
    tab_land: Option<TabLanding>,
    /// Windows this one has opened, so none of them becomes a zombie. See
    /// [`crate::window`] for why a window is a process.
    windows: crate::window::Windows,
    /// The ghost's flight home after a cancelled drag. Outlives the drag it
    /// belongs to — that is the whole point of it.
    spring_back: Option<SpringHome>,
    /// The ghost's way into what it was dropped on, and that folder's icon
    /// taking it. Both outlive the drag; neither holds the files up.
    landing: Option<Landing>,
    bounce: Option<(PathBuf, dnd::Bounce)>,
    /// Highlight amounts for drop targets: one more "instant in, animated out"
    /// track (`delightful-ui` §3), so a ring snaps on as the drag arrives and
    /// fades as it leaves.
    targets: Hovers<dnd::Target>,
    /// A drag from *another* application, while it is over the window.
    incoming: Option<Incoming>,
    /// A drag from another application as winit reports it, queued until the
    /// frame takes it with the desktop device's own events
    /// ([`App::winit_drop`], [`App::poll_data_device`]). Always empty on
    /// Wayland, where winit reports none.
    native_drops: Vec<crate::platform::desktop::Event>,
    /// The last frame's drop geometry. An external drop arrives from the
    /// wayland thread between frames and has to be resolved against the frame
    /// the user was actually looking at when they let go.
    zones: Option<dnd::Zones>,
}

/// What one frame of a live drag hands the painter.
struct DragFrame {
    at: egui::Pos2,
    /// What letting go would do, in the ghost's words.
    label: &'static str,
    /// The target under the pointer, and `None` when there is none *or* when
    /// the one there is would refuse the drop — an inert target must look
    /// inert (`delightful-ui` §6).
    target: Option<dnd::Target>,
}

/// The drag in progress: what is in the hand and where it came from.
struct Drag {
    /// What will be moved, copied or linked. Fixed at press time — a drag that
    /// re-read the selection as it went would act on rows the hand had scrolled
    /// past rather than on the ones it picked up.
    paths: Vec<PathBuf>,
    /// The name on the top card. The *grabbed* row's, not the first selected
    /// one's: the card has to show what the hand actually took hold of.
    label: String,
    /// The glyph and colour beside it, from the same table the rows use —
    /// asked for each frame from what was picked up ([`Face`]).
    face: Face,
    /// Where the ghost springs back to: the middle of the *thing* it came off
    /// — the row, or the yank chip. Not a pointer position; see
    /// [`dnd::ghost_home`], which is what turns it into one.
    home: egui::Pos2,
    at: egui::Pos2,
    /// The hold-to-open timer, aimed at whatever the drag is over.
    spring: dnd::SpringOpen,
    /// The last frame's instant, so the auto-scroll is in rows per *second*
    /// rather than rows per frame — a drag must not travel further on a fast
    /// machine.
    last: Instant,
    /// The compositor has taken the pointer: this drag is now somebody else's
    /// problem until it comes back as a `DragEnded`.
    handed_off: bool,
}

/// A tab chip on its way out of the strip (PLAN §2).
///
/// The gesture is decided by [`crate::window::armed`] from `from` and `at`, so
/// what the ghost advertises and what letting go does are the same three facts
/// — a ghost that says "new window" and a release that springs back would be
/// the drag lying about itself.
/// A tab chip in the hand (PLAN §2).
///
/// **Two gestures, one state.** Inside [`chrome::tab_band`] the chip is being
/// *reordered*: it slides along the strip and the other tabs open a slot for
/// it. Outside it, it is on its way out of the window and wears the ghost
/// card, armed or not by [`crate::window::armed`]. Which one is live is asked
/// of the pointer every frame rather than latched, so a hand that wanders out
/// of the band and back finds the gesture it left — there is no mode to get
/// stuck in, and nothing to reset.
struct TabDrag {
    /// Which tab, by index. Re-read at the moment of the detach rather than
    /// held as a `Tab`, because the strip can change under a drag (a scan
    /// landing, a `}`), and an index that no longer exists is a detach that
    /// does nothing rather than one that takes the wrong tab.
    tab: usize,
    /// Where the button went down — the threshold is measured from here.
    from: egui::Pos2,
    at: egui::Pos2,
    /// The middle of the chip, which is what the ghost flies home *onto*
    /// ([`dnd::ghost_home`]).
    home: egui::Pos2,
    /// The strip the gesture is happening on, refreshed every frame it moves.
    ///
    /// Held rather than passed, because `Esc` has to decide between the two
    /// gestures and the escape ladder has no layout in its hands — and the
    /// alternative, threading the whole layout down to it, would be a great
    /// deal of plumbing for one rectangle.
    strip: egui::Rect,
    /// Where inside the chip the button went down, from the chip's left edge.
    /// The chip travels with the point the hand took hold of; without this it
    /// would jump its own centre under the cursor the moment it was picked up.
    grab_dx: f32,
    /// The slot it would drop into. Equal to `tab` whenever the pointer is out
    /// of the band, so the strip closes back up while the chip is being
    /// carried away from it.
    slot: usize,
    /// How far each tab had slid from its own slot at the instant `slot` last
    /// changed, by tab index — the "first" of a FLIP, so a chip dragged
    /// quickly past three tabs does not restart their slide from nothing.
    slide_from: Vec<f32>,
    /// That slide's clock.
    slide: crate::motion::Tween,
    /// The tab's title, on the face of the ghost.
    label: String,
    face: Face,
}

/// A tab chip settling into a slot: a reorder that has just been committed, or
/// one `Esc` has just called off.
///
/// Not a [`dnd::SpringBack`]: what is landing is a *chip*, in a strip, on a
/// slot that exists — so it lands as itself rather than as a ghost card that
/// disappears. `settle` also brings back the bottom corners and the pigtails
/// over the same tween, which is what stops the chip snapping from a floating
/// plate into a folder tab at the end of the flight.
struct TabLanding {
    /// Which tab is landing — its index **after** the reorder.
    tab: usize,
    /// Where the chip was when it was let go.
    from: egui::Rect,
    /// What is left of the other tabs' displacement at the moment of the drop,
    /// by tab index — the slide they were still in the middle of when the
    /// order changed under them. It runs out over the same tween, so a chip
    /// dropped mid-slide does not jerk the strip straight.
    offsets: Vec<f32>,
    tween: crate::motion::Tween,
}

/// A cancelled drag on its way back to the row it came off.
///
/// The card keeps its face: what flies home has to be recognisably the thing
/// that was picked up, or the animation reads as a new object appearing rather
/// than as the drag being undone.
struct SpringHome {
    spring: dnd::SpringBack,
    label: String,
    face: Face,
}

/// A drop on its way into a folder, wearing the face it was carried with.
struct Landing {
    flight: dnd::Landing,
    label: String,
    face: Face,
}

/// What a ghost card's icon is drawn from.
///
/// Held as the thing picked up rather than as the icon it had at the time, and
/// drawn from it every frame with the palette and the theme of that frame, as
/// a row's icon is — so a ghost in the hand while the window turns light or
/// dark turns with the rows it came off, a shipped folder colour swapped for
/// latte's accent included ([`crate::icons::icon_for`]).
#[derive(Debug, Clone)]
enum Face {
    /// A row of the listing: its own icon.
    Row(Box<df_core::fs::Entry>),
    /// The whole clipboard, off the yank chip: the plain file glyph
    /// ([`crate::icons::generic`]).
    Clipboard,
    /// A tab: the plain folder ([`crate::icons::folder`]).
    Folder,
}

impl Face {
    fn icon(&self, theme: &Theme, palette: &Palette) -> crate::icons::Icon {
        match self {
            Face::Row(entry) => crate::icons::icon_for(entry, theme, palette),
            Face::Clipboard => crate::icons::generic(palette),
            Face::Folder => crate::icons::folder(palette),
        }
    }
}

/// A paste that has asked the clipboard for its bytes and is waiting for them.
///
/// The wait is the point: the read happens on [`crate::platform::desktop`]'s thread, over
/// a pipe some other application is filling at its own pace, so the decision of
/// *what this paste is* is made when `p` is pressed and acted on a frame or two
/// later when the bytes arrive.
struct PendingPaste {
    /// Which request this is, echoed back on [`crate::platform::desktop::Event::Pasted`].
    ///
    /// `p` and then `P` inside one round trip send two `Receive`s; the window
    /// is waiting for the second, and the first answer to come back would
    /// otherwise be acted on with the second's `force`. A paste that asks
    /// before overwriting must not become one that does not because a key was
    /// pressed twice.
    seq: u64,
    offer: crate::clipboard::Offer,
    /// Whether the paste overwrites without asking — `P` rather than `p`.
    force: bool,
    /// The tab the paste was aimed at, and the directory that tab was in.
    ///
    /// **The destination is decided when the key is pressed, not when the bytes
    /// arrive.** The read happens on another thread over a pipe some other
    /// application fills at its own pace, and in the meantime the cursor can
    /// have entered a directory, the tab can have been switched, closed, or
    /// dragged into another window. Re-reading `self.cwd()` on arrival meant
    /// the files landed wherever you happened to be looking — which is a paste
    /// into a directory nobody asked about, and for the image and text cases a
    /// *file written* there. Both are checked on arrival and the paste is
    /// dropped if either moved.
    tab: crate::tab::TabId,
    dir: PathBuf,
    /// When `p` was pressed. See [`CLIPBOARD_ANSWER`].
    asked: Instant,
}

/// A `Ctrl+v` in a prompt that has asked the clipboard for text and is waiting
/// for it.
///
/// The same round trip [`PendingPaste`] makes and for the same reason — the
/// bytes come down a pipe another application fills — but what they are for is
/// different enough to be its own slot: nothing is written to disk, no
/// directory is involved, and the thing that has to still be there when they
/// land is the *field*, not a tab.
struct PendingTextPaste {
    /// Echoed back on [`crate::platform::desktop::Event::Pasted`], drawn from the same
    /// counter [`PendingPaste::seq`] is.
    seq: u64,
    /// Which prompt asked, or `None` for the bulk rename card. Both halves are
    /// checked on arrival: a field that has closed and re-opened is a
    /// different field, and text typed into it would be text appearing in a
    /// box nobody pasted into.
    kind: Option<PromptKind>,
    opened: u64,
    /// When `Ctrl+v` was pressed. See [`CLIPBOARD_ANSWER`].
    asked: Instant,
}

/// A copy waiting for the compositor to say whether it took the selection.
///
/// Carries the payload as well as the message, because a refusal is not the
/// end: [`App::copy_answered`] retries through `wl-copy`, and it needs the
/// bytes to retry with. They are held for one round trip and then dropped.
struct PendingCopy {
    /// What to say when it lands. `None` for the mirror of a `y`
    /// ([`App::mirror_clipboard`]), which has already said it.
    message: Option<String>,
    mime: Option<String>,
    bytes: Vec<u8>,
    /// When the command went into the wayland thread's channel. See
    /// [`CLIPBOARD_ANSWER`]: an answer that never comes must not leave a toast
    /// waiting for the rest of the session.
    asked: Instant,
}

/// The `wl-copy --foreground` this program handed the fallback clipboard to.
///
/// A `--foreground` `wl-copy` *is* the selection: it stays alive serving the
/// bytes, so the window has to own it — which is the difference between a copy
/// this program can vouch for and the old one, where the parent exited zero
/// before its forked server had taken anything and the toast said "Copied" on
/// the strength of that. Here the toast waits for [`WL_COPY_SETTLE`], and the
/// child is killed and collected when a newer copy replaces it or the window
/// quits (see [`App::retire_wl_copy`]).
struct WlCopy {
    child: std::process::Child,
    /// The toast this copy owes, until it has been said. `None` once the child
    /// has settled and the user has been told — which is also what stops a
    /// server that later exits, because another client took the clipboard, from
    /// being reported as a failure.
    message: Option<String>,
    /// When the child was spawned. See [`WL_COPY_SETTLE`].
    started: Instant,
}

/// A drag from another application, over our window.
struct Incoming {
    at: egui::Pos2,
    /// Whether it is our own drag come back through the compositor — see
    /// [`crate::dnd::SELF_MIME`].
    ours: bool,
}

impl App {
    /// Build the model and start its workers. Called before the window exists.
    pub fn new(waker: Waker, args: crate::cli::Args) -> App {
        // First, so it has the whole of the start to come back in.
        let style = crate::style::Asked::ask();
        let loaded = df_core::config::load();
        for warning in &loaded.warnings {
            log::warn!("{warning}");
        }
        let config = loaded.config;
        let theme = loaded.theme;

        let mut keymap = Registry::defaults();
        if let Some(dir) = df_core::config::config_dir() {
            // Bookmarks first, so a `keymap.toml` that rebinds a `g` chord wins
            // over the `[goto]` table it would otherwise collide with.
            for warning in keymap.apply_bookmarks(&config.goto, &dir.join("delightfile.toml")) {
                log::warn!("{warning}");
            }
            for warning in keymap.apply_overrides_from_dir(&dir) {
                log::warn!("{warning}");
            }
        }
        // Read here with the config and the keymap, so that everything
        // `assemble` takes from the user's directories arrives as an argument
        // (see below).
        let state = StateStore::load();

        let mut app = App::assemble(waker, args, config, theme, keymap, state);
        app.style = Some(style);
        // Opened straight into a snapshot (`delightfile /home/.snapshots/…`):
        // the chip and the rules from the first frame, not from the first move.
        app.notice_snapshot();
        // The undo history shared with every other delightfile window and with
        // `delightfile op` (the desktop launcher's file actions), so `u` takes
        // back the newest operation wherever it was done. Read here, not in
        // `assemble`, for the reason the state store is: the tests build
        // through `assemble` and must never touch the user's journal.
        app.journal = Journal::shared_default();
        // The home trash's clock, read from the environment here with the rest
        // of what `assemble` does not read (PLAN §7.4). A file dialog's never
        // runs: it is somebody else's window for a few seconds, and no time to
        // be deleting things.
        app.trash_home = df_core::ops::Trash::home()
            .ok()
            .map(|trash| trash.root().to_path_buf());
        app.trash_clock = trash::Clock::starting(
            app.chooser.is_some(),
            app.trash_home.clone(),
            app.config.mgr.trash_keep_days,
            Instant::now(),
        );
        // Before the window, with the other workers (PLAN §6's cold-start
        // ordering): the portal's answer is in by the time wgpu has an
        // adapter, and the first frame is on the side the desktop is on.
        app.desktop_bus = Some(crate::platform::appearance::session());
        app.follow_desktop(true, Instant::now());
        // The drives in the left pane, asked for once the first frame is up.
        app.sidebar.listen = true;
        // gvfs's events, so a phone plugged in is heard with no card open
        // (PLAN §7.4). Not in a file dialog, which is somebody else's window
        // for a few seconds; and started here, on the event loop's thread,
        // because gio's life is tied to the thread that starts it.
        if app.chooser.is_none() {
            let waker = app.waker.named("gio");
            app.gio_monitor =
                crate::platform::mounts::Monitor::start(Arc::new(move || waker.wake()));
        }
        // A panic since the last start left a report (`crate::crash`). Read
        // here, not in `assemble`, so the tests never touch the state folder;
        // and last, so it waits for the next start rather than push aside
        // anything the start itself had to say.
        if app.toasts.current().is_none() {
            if let Some(log) = crate::crash::take_unseen() {
                let shown = finder::shorten_home(&log, home().as_deref());
                app.toasts.notice(
                    format!("Something went wrong last time. The report is in {shown}"),
                    Instant::now(),
                );
            }
        }
        app
    }

    /// Everything [`App::new`] does after reading this machine's config,
    /// keymap and state file: start the workers and build the model.
    ///
    /// Apart so that the four things read from the user's directories arrive
    /// as arguments. A test builds its `App` through here with defaults and a
    /// state file of its own, and then nothing it asserts depends on what
    /// happens to be in `~/.config` or `~/.local/state` on the machine running
    /// it.
    fn assemble(
        waker: Waker,
        args: crate::cli::Args,
        config: Config,
        theme: Theme,
        keymap: Registry,
        state: StateStore,
    ) -> App {
        // One bell, four ropes: the handles differ only in the name they log
        // under `DF_FRAME_LOG` (see [`Waker::named`]), because "who woke us at
        // rest?" is the only question the idle-cost audit cannot answer from
        // the outside.
        let bell = |source: &'static str| -> df_core::fs::Notifier {
            let waker = waker.named(source);
            Arc::new(move || waker.wake())
        };
        let scanner = Scanner::start(bell("scanner"));
        let watcher = Watcher::start(bell("watcher"));
        // Before the window, with the scanner (PLAN §6's cold-start ordering:
        // "decode workers started **before** the window").
        let mut preview = PreviewPane::start(bell("preview"));
        // Before the window as well, and for the same reason: the first thing
        // a probe is asked about is whatever file the cursor opens on.
        let prober = Prober::start(bell("prober"));
        // The archive and remote cards' bodies (PLAN §7.3, §7.6), which used
        // to be read inside the frame that noticed the cursor had moved.
        let bodies = crate::preview::body::Bodies::start(bell("card-body"));

        // ── What that ordering actually buys, measured (PLAN §6) ────────────
        // Debug build (`opt-level = 1`), warm page cache, five runs each,
        // timing the two `log::info!` markers below against the process's own
        // launch instant: "window mapped" in `redraw`, and "first listing"
        // the first frame that has rows in it.
        //
        //   ~40 entries  (this repo)         window 224–241 ms, listing same frame
        //   ~800 entries (a Work subtree)    window 230–238 ms, listing same frame
        //   9975 entries (a flat thumb dir)  window 462–510 ms, listing same frame
        //
        // The number that matters is not either column — it is that they are
        // the *same* column. The directory read finishes while wgpu is still
        // negotiating an adapter, so the first frame the compositor ever shows
        // already has the listing in it. There is no empty-pane flash to
        // crossfade away from at any directory size tested, which is the whole
        // reason these four `start` calls sit above `init_gfx` rather than in
        // it. Move any of them after the window and that column splits.
        //
        // Everything else a session needs — git, du, thumbnails, udisks, the
        // vfs, search — is started lazily on first use, deliberately: none of
        // them has anything to say about frame one, and four threads that
        // cannot contribute to the first frame are four threads competing with
        // the ones that can.

        // Before the window as well (PLAN §6's cold-start ordering), and wired
        // to the same bell every other worker rings.
        let engine = TaskEngine::new(&config.tasks);
        {
            let waker = waker.named("tasks");
            engine.set_notifier(Box::new(move || waker.wake()));
        }
        let task_events = engine.events();

        // The panes' widths: the state file's, when a drag has ever left one
        // there, and the config's ratio otherwise.
        let home_panes = Panes::from_ratio(config.mgr.ratio);
        let panes = state.panes().unwrap_or(home_panes);

        let mut mgr = config.mgr.clone();
        // What the menus were last told wins over what the config opens with.
        let choices = state.choices();
        mgr.sidebar = choices.sidebar.unwrap_or(mgr.sidebar);
        mgr.type_to_jump = choices.type_to_jump.unwrap_or(mgr.type_to_jump);
        // A file dialog that offered type filters opens on its active one with
        // the dotfiles hidden, whatever `show_hidden` says ([`Showing`]'s first
        // rung). Set here, before the first listing is built from `mgr`, so
        // its first batch arrives already narrowed rather than a frame later.
        if let Some(chooser) = args.chooser.as_ref() {
            if let Some(active) = chooser
                .filters
                .get(chooser.current_filter)
                .or(chooser.filters.first())
            {
                mgr.show_hidden = false;
                mgr.types = Some(active.clone());
            }
        }
        let seed = 0;
        let sort = sort_options(&mgr, seed);
        // A directory *peek* is listed the way entering it would list it.
        preview.set_sort(sort);
        let now = Instant::now();
        let (start, focus) = match args.start.as_deref() {
            Some(path) if args.reveal => reveal_directory(path),
            requested => start_directory(requested),
        };
        // A save dialog's start path is the file the portal just created for
        // it; that is the suggestion, spelled the way the listing will spell
        // its row (the start directory joined with the name), so the two
        // compare equal when the cursor lands on it.
        let suggested = args
            .chooser
            .as_ref()
            .filter(|chooser| chooser.save)
            .and(focus.as_deref())
            .map(|name| start.join(name));
        let mut tab = Tab::open(start, &mgr, sort, &scanner, now);
        // **Opening on a file puts the cursor on it once its row arrives.**
        // `Tab::open` *queues* the scan, so at this line the listing is empty
        // and there is nothing to point at — the name is *aimed* instead, and
        // the batch that contains it moves the cursor (see
        // [`df_core::fs::DirState::aim_cursor`]). That mechanism is also the
        // one with the cancel rule this needs: a person who arrows away while
        // the scan is still arriving keeps the row they chose, where a
        // placement retried from the frame loop had nothing to stop it.
        if let Some(name) = focus {
            tab.cwd.dir.aim_cursor(name);
        }
        watcher.watch(tab.watched());
        // The pins' `g` keys, laid over the keymap as it arrived.
        let (keymap, places) =
            places::Places::start(keymap, &config.goto, state.pins(), mgr.type_to_jump);
        let sidebar = sidebar::Places::start(&config);
        // Until the desktop says otherwise, `auto` is dark (see
        // [`crate::appearance`]); [`App::new`] starts asking.
        let side = match theme.mode {
            ThemeMode::Light => Appearance::Light,
            ThemeMode::Dark | ThemeMode::Auto => Appearance::Dark,
        };

        App {
            gfx: None,
            waker,
            repaint_at: None,
            off_thread_repaint: Arc::new(Mutex::new(None)),
            delayed_repaints: Arc::new(AtomicUsize::new(0)),
            present_failures: 0,
            frame_interval: None,
            watchdog: crate::watchdog::Watchdog::start(),
            logged_first_frame: false,
            logged_first_listing: false,
            palette: Palette::from_theme(&theme, side),
            tag_colors: crate::tags::TagColors::new(&config.tags, &theme, side),
            tag_draft: None,
            media_palette: Palette::for_media(&theme),
            theme_mode: theme.mode,
            desktop_side: Appearance::Dark,
            desktop: None,
            desktop_bus: None,
            announce_follow: false,
            config,
            theme,
            mgr,
            seed,
            keymap,
            places,
            keys: KeymapState::new(),
            context: ContextStack::browser(),
            scanner,
            watcher,
            preview,
            player: None,
            transport_hits: None,
            scrubbing: false,
            scrub_overshoot: 0.0,
            scrub_spring: None,
            prober,
            probes: Vec::new(),
            probing: None,
            key_repeat: false,
            tabs: Tabs::new(tab),
            cwd_file: args.cwd_file,
            chooser: args.chooser,
            showing: Showing::Filtered,
            suggested,
            chosen: Vec::new(),
            quit: None,
            finished: false,
            engine,
            task_events,
            ops: Vec::new(),
            journal: Journal::default(),
            clipboard: Clipboard::default(),
            toasts: Toasts::new(),
            dialog: None,
            picker: None,
            panel: None,
            undo_history: None,
            spot: None,
            git: None,
            repo: None,
            archive_job: None,
            archive_preview: None,
            bodies,
            vfs: None,
            temps: crate::remote::Temps::default(),
            remote_ops: Vec::new(),
            printing: None,
            remote_preview: None,
            remote_hover: None,
            remote_connected: HashSet::new(),
            trash_notes: HashMap::new(),
            snapshot_here: None,
            snapshot_notes: HashMap::new(),
            trash_weight: crate::trashview::Weight::default(),
            du_backlog: Vec::new(),
            // Wound by `App::new`, which knows whether this window is a file
            // dialog and where the home trash is; a test's `App` never purges
            // a trash it did not make.
            trash_clock: trash::Clock::default(),
            trash_home: None,
            du: None,
            usage: None,
            folders: crate::folders::Folders::default(),
            folders_sorted: None,
            udisks: None,
            sidebar,
            mounts: None,
            connects: Vec::new(),
            gio: crate::platform::mounts::system_gio(),
            gvfs: crate::mounts::gvfs_root(),
            gio_monitor: None,
            gio_restarts: 0,
            syncs: Vec::new(),
            tray_open: false,
            tray_first: 0,
            tray_carry: 0.0,
            tray_bar: crate::scrollbar::Linger::default(),
            path_menu: crate::pathmenu::PathMenu::default(),
            scale_wheel: 0.0,
            cursor_rect: egui::Rect::ZERO,
            path_bar: (PathBuf::new(), Vec::new(), None),
            repo_counts: None,
            tips: crate::hover::Hovers::new(),
            tip: None,
            yank: None,
            filter_chip: None,
            path_lines: 1,
            dividers: Dividers::new(panes, home_panes, now),
            pending_keys: Vec::new(),
            composition: None,
            field_caret: None,
            typeahead: typing::Typeahead::default(),
            style: None,
            modifiers: ModifiersState::empty(),
            window_focused: true,
            clipboard_ready: false,
            pointer_moved_at: None,
            row_hover: crate::hover::Parking::default(),
            menu_hover: crate::hover::Parking::default(),
            tab_widths: Vec::new(),
            prompt: None,
            visual: None,
            clicks: crate::mouse::Clicks::new(),
            press: None,
            clicked: None,
            band: None,
            menu: None,
            menu_button: egui::Rect::NOTHING,
            menu_area: egui::Rect::EVERYTHING,
            last_find: None,
            help: None,
            help_query: String::new(),
            help_rows: 0,
            help_line_count: 0,
            finder: None,
            mru: finder::Mru::default(),
            zoxide: None,
            search: None,
            search_follow: false,
            search_rows: 0,
            which: WhichKey::new(),
            which_rows: Vec::new(),
            hovers: Hovers::new(),
            ripples: Ripples::new(),
            nerd: false,
            state,
            state_due: WriteBehind::default(),
            clip_set: PathSet::default(),
            drag_set: PathSet::default(),
            launch_failures: crossbeam_channel::unbounded(),
            thumbs: None,
            #[cfg(test)]
            snapshot_ctx: None,
            columns: 1,
            pane_step: ui::ROW_HEIGHT,
            scale: ui::Scale::default(),
            flip: None,
            flip_before: None,
            last_layout: Snapshot::new(),
            data_device: None,
            clipboard_types: Vec::new(),
            clipboard_seen: false,
            clipboard_mirrored: false,
            pending_copy: std::collections::VecDeque::new(),
            pending_paste: None,
            pending_text_paste: None,
            wl_copy: None,
            paste_seq: 0,
            prompt_opened: 0,
            bulk_draft: None,
            archive_draft: None,
            drag: None,
            tab_drag: None,
            tab_land: None,
            windows: crate::window::Windows::default(),
            spring_back: None,
            landing: None,
            bounce: None,
            targets: Hovers::new(),
            incoming: None,
            native_drops: Vec::new(),
            zones: None,
        }
    }

    fn sort(&self) -> SortOptions {
        sort_options(&self.mgr, self.seed)
    }

    /// The tab on screen. Every command in this file acts on this one — a tab
    /// you are not looking at is a directory nobody asked about.
    fn tab(&self) -> &Tab {
        self.tabs.active()
    }

    /// The listing the cursor is in, which is what most commands mean by "the
    /// directory".
    fn dir(&mut self) -> &mut df_core::fs::DirState {
        &mut self.tabs.active_mut().cwd.dir
    }

    fn init_gfx(&mut self, event_loop: &ActiveEventLoop) -> Result<(), GfxError> {
        let (title, app_id) = match &self.chooser {
            Some(chooser) => (
                chooser.title.as_deref().unwrap_or(PICKER_TITLE),
                PICKER_APP_ID,
            ),
            None => (APP_ID, APP_ID),
        };
        let attrs = crate::platform::window::attributes(title, app_id, event_loop);
        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|e| GfxError(format!("create window: {e}")))?,
        );
        // Before the surface, which is made at the client area's size: where
        // the top row goes up into the title bar (W4.39), that size has the
        // caption's band in it.
        crate::platform::window::adopt(&window);
        // The system's menu bar, where the app menu lives there (macOS):
        // made now, handed its rows at the end of the first frame.
        crate::platform::menubar::start(self.waker.named("menubar"));
        let gfx = Gfx::new(window, self.palette.base)?;

        // Before the first frame, so no row is ever drawn with the wrong face.
        let style = self
            .style
            .take()
            .map_or_else(Default::default, crate::style::Asked::answer);
        self.nerd = crate::icons::install(&gfx.egui_ctx, style.face.as_ref());
        crate::motion::set_reduced(style.reduced_motion);

        // egui can decide it needs a frame from a thread that is not this one —
        // a loading spinner, an animation driven by a background value. Without
        // a callback here that request lands nowhere, because nothing is
        // polling the context. Routing it through the same bell keeps one
        // wakeup path (PLAN §1).
        //
        // **Only requests from other threads.** egui also runs this callback
        // for every `request_repaint` made on this thread inside the frame, and
        // those are the same requests `repaint_delay` reports at the end of it.
        // Ringing the bell for them too would request the next frame the
        // instant this one is submitted, ahead of the paced deadline `redraw`
        // sets — under a Mailbox swapchain that measured ~1700 fps during a
        // cursor glow.
        //
        // **A delay is a deadline, not a reason to drop the request.** This
        // used to ring only for `delay.is_zero()`, on the reasoning that
        // `repaint_delay` already carries the rest — which is true only if a
        // frame happens. Off-thread, none is coming: the loop is asleep on
        // `Wait` and the request that would have woken it is the one being
        // ignored. So the deadline is written down for `about_to_wait` to fold
        // in, and the bell rings — because the loop has to wake far enough to
        // read it.
        let waker = self.waker.named("egui");
        let ui_thread = std::thread::current().id();
        let deadline = Arc::clone(&self.off_thread_repaint);
        let delayed = Arc::clone(&self.delayed_repaints);
        gfx.egui_ctx.set_request_repaint_callback(move |info| {
            if std::thread::current().id() == ui_thread {
                return;
            }
            if !info.delay.is_zero() {
                let due = Instant::now() + info.delay;
                // The earliest wins: two workers asking for different times
                // both have to be answered, and the later one will still be
                // owed a frame when the earlier one lands.
                if let Ok(mut slot) = deadline.lock() {
                    if slot.is_none_or(|at| due < at) {
                        *slot = Some(due);
                    }
                }
                // Counted *before* the bell, or `user_event` could run on
                // another thread and find nothing to consume — which would
                // spend a frame on a request that asked for one later.
                delayed.fetch_add(1, Ordering::Relaxed);
            }
            waker.wake();
        });

        // The data device needs the window's own surface, so it cannot be
        // started with the other workers before the window exists (PLAN §1's
        // ordering rule bends exactly this far and no further). A session
        // without one is a session with no cross-application drags and
        // everything else intact.
        self.data_device =
            crate::platform::desktop::start(event_loop, &gfx.window, self.waker.named("wayland"));
        if self.data_device.is_none() {
            log::info!("no native drag device — drag out and drop in are off");
        }

        self.gfx = Some(gfx);
        // The first frame on the side the desktop is on. The question went
        // out before the window was asked for, so this almost never waits —
        // only for a portal slower than creating a window and a GPU device,
        // and then no longer than [`FIRST_ANSWER`].
        if let Some(scheme) = self
            .desktop
            .as_mut()
            .and_then(|desktop| desktop.wait_first(FIRST_ANSWER))
        {
            self.desktop_said(scheme);
        }
        self.window_theme();
        Ok(())
    }

    /// Drain whatever the workers finished. Returns true when something changed
    /// and a frame is owed.
    fn poll_workers(&mut self) -> bool {
        let now = Instant::now();
        // The preview's own two workers. The context is where decoded pixels
        // become a texture, which is the one part of the preview that has to
        // happen on the thread egui lives on.
        let ctx = self.gfx.as_ref().map(|g| g.egui_ctx.clone());
        // The snapshot driver has a context and no window.
        #[cfg(test)]
        let ctx = ctx.or_else(|| self.snapshot_ctx.clone());
        let mut changed = self.preview.poll(ctx.as_ref(), now);
        // The desktop turning light or dark. Whatever else this frame paints
        // is painted from the palette this decides.
        if let Some(scheme) = self
            .desktop
            .as_mut()
            .and_then(crate::platform::appearance::Desktop::drain)
        {
            changed |= self.desktop_said(scheme);
        }
        // …and a watcher whose line has gone, started again when it is due;
        // and `theme-auto`'s word, once there is one to say.
        self.revive_desktop(now);
        changed |= self.announce_following(now);
        // ffmpeg's answers about hovered files. Kept as a small ring so a
        // `↓ ↑` does not re-open the clip, and applied by the next frame's
        // `sync_playback` — which is the one place that decides what to mount.
        let probed: Vec<crate::playback::Probed> = self.prober.drain().collect();
        for result in probed {
            changed = true;
            if self.probing.as_deref() == Some(result.path.as_path()) {
                self.probing = None;
            }
            self.probes.retain(|(path, _)| *path != result.path);
            self.probes.push((result.path, result.info));
            // Four is a `↓ ↑` and a step back up out of a directory. Past that
            // the probe is cheaper than the memory of it.
            while self.probes.len() > PROBE_MEMORY {
                self.probes.remove(0);
            }
        }
        // The card bodies (PLAN §7.3, §7.6). Checked against the subject the
        // cursor is on rather than trusted: the token retires the stale ones,
        // and this catches whatever wins the race anyway.
        for body in self.bodies.drain() {
            match body {
                crate::preview::body::Body::Entry {
                    archive,
                    inner,
                    text,
                } => {
                    if let Some((a, i, slot)) = &mut self.archive_preview {
                        if *a == archive && *i == inner {
                            *slot = text;
                            changed = true;
                        }
                    }
                }
                crate::preview::body::Body::Remote { url, text } => {
                    if let Some(preview) = &mut self.remote_preview {
                        if preview.url == url {
                            preview.body = text;
                            preview.loading = false;
                            changed = true;
                        }
                    }
                }
                // Whole-archive listings are the preview pane's, on a worker
                // of its own (`Pane::poll`); none is ever asked of this one.
                crate::preview::body::Body::Archive { .. } => {}
            }
        }
        // The search's reader thread (PLAN §7.2) and the grid's tile workers
        // (PLAN §2), both of which wake the loop the same way every other
        // worker does.
        if let Some(search) = &mut self.search {
            if search.poll() {
                changed = true;
                // A result arriving where the cursor is means the preview owes
                // it a scroll to the line it matched on.
                self.search_follow = true;
            }
        }
        // …and the searches committed to a listing (PLAN §7.2), still walking
        // behind the rows they have already put there. Every tab, as the
        // scanner's updates below are: a search committed in a tab now behind
        // the strip is still filling it.
        let active = self.tabs.active_index();
        let mut landed_here = false;
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            let polled = tab.poll_hits(now);
            changed |= polled.changed;
            landed_here |= polled.landed && index == active;
        }
        // A batch re-sorts the rows, and a visual run is anchored to a
        // *position*: left standing, it would stretch over whatever rows the
        // batch pushed under it. It ends, as it ends when the hits are
        // committed.
        if landed_here {
            self.visual = None;
        }
        changed |= self.path_menu.poll();
        while let Ok(message) = self.launch_failures.1.try_recv() {
            self.toasts.error(message, now);
            changed = true;
        }
        if let Some(thumbs) = &mut self.thumbs {
            if thumbs.poll(ctx.as_ref()) {
                changed = true;
            }
        }
        let mut relisted = false;
        for update in self.scanner.drain() {
            // Every tab, not only the active one: a tab opened a moment ago is
            // still loading behind the strip.
            if self.tabs.apply(&update, now) {
                changed = true;
                relisted |= matches!(update, df_core::fs::ScanUpdate::Done { .. });
            }
        }
        // The rows of a rescan carry what `stat` said again. Their folder sizes
        // go back on before a frame is painted, or a list sorted by size would
        // reshuffle twice for every file that lands in it.
        if relisted {
            self.relist_folder_sizes(now);
        }
        // A change the watcher reported while a scan was already running, or
        // resting (see `Listing::changed_on_disk`).
        let tab = self.tabs.active_mut();
        tab.rescan_if_due(&self.scanner, now);
        // The parent's marker follows the path, and the row it belongs on may
        // only just have arrived in a batch. Nothing steers that marker by
        // hand any more (PLAN §2.1), so a scan update always gets to place it.
        if changed {
            for tab in self.tabs.iter_mut() {
                tab.sync_parent_marker();
            }
        }

        // The task engine. Every event is a repaint — a progress tick moves the
        // `w` panel's bar, and a terminal one owes somebody a toast. Collected
        // first because handling one takes `&mut self`.
        let events: Vec<TaskEvent> = self.task_events.try_iter().collect();
        for event in events {
            changed = true;
            self.task_event(event, now);
        }

        if self.sync_spot() {
            changed = true;
        }
        // The archive listing that `→` asked for, if it has landed (PLAN §7.3).
        if self.poll_archive(now) {
            changed = true;
        }
        // The card's body, read once per entry the cursor stops on.
        if self.sync_archive_preview() {
            changed = true;
        }
        // Whatever the remote services have listed (PLAN §7.6), and whatever
        // their operations have finished.
        if self.poll_vfs(now) {
            changed = true;
        }
        if self.poll_remote_ops(now) {
            changed = true;
        }
        // …and the remote preview card's body, once the cursor has rested on a
        // row long enough to be worth a round trip for.
        if self.sync_remote_preview(now) {
            changed = true;
        }
        // What the trash weighs (PLAN §7.4) — first of the scanner's three
        // readers, because the other two drop what is not theirs, and what
        // this one leaves is put back for them (`App::drain_du`).
        if self.poll_trash_weight() {
            changed = true;
        }
        // The size column's recursive directory sizes, counting up (PLAN §7.3).
        if self.poll_folders(now) {
            changed = true;
        }
        if self.poll_usage(now) {
            changed = true;
        }
        // Whatever udisks2 has said (PLAN §7.4)…
        if self.poll_mounts(now) {
            changed = true;
        }
        // …and whatever gvfs has: a phone plugged in, a mount gone.
        if self.poll_gio(now) {
            changed = true;
        }
        // The photos the bulk rename card's reader has got through, and the
        // rows they answer. A draft's reader is not asked: the card is not on
        // screen, and its answers wait in the channel for it to come back.
        if let Some(Dialog::Bulk(bulk)) = &mut self.dialog {
            if bulk.poll() {
                changed = true;
            }
        }
        // What the print card's thread has found: the files, the printers,
        // a printer's options.
        if let Some(Dialog::Print(card)) = &mut self.dialog {
            if card.poll() {
                changed = true;
            }
        }
        // …and whatever a connection to a server came to.
        if self.poll_connects(now) {
            changed = true;
        }
        // The sync card's comparison, and the syncs it started.
        if self.poll_sync(now) {
            changed = true;
        }
        // The trash's clock: a purge owed at startup waits for the first
        // frame to be on screen — nothing about the window's first
        // appearance should queue behind it — and runs on whichever frame
        // comes next; after that, on the first frame past each day, whatever
        // brings it (see `app::trash` on why no frame is asked for).
        if self.logged_first_frame {
            self.tick_trash_clock(now);
        }

        for event in self.watcher.drain() {
            changed = true;
            match event {
                WatchEvent::Changed(dir) => self.rescan_from(&dir, RescanBy::Watcher, now),
                // The directory we are in stopped existing. Walking up to the
                // nearest ancestor that still does is what a person would do
                // by hand, and leaving the pane showing a listing of a deleted
                // directory is the alternative.
                WatchEvent::Gone(dir) if dir == self.tab().cwd.path() => {
                    let up = nearest_existing(&dir);
                    log::info!("{} is gone; moving to {}", dir.display(), up.display());
                    self.navigate(up, now);
                }
                WatchEvent::Gone(_) => self.refresh_all(now),
                // Events were lost, so nothing is known about what changed.
                WatchEvent::Overflow => self.refresh_all(now),
            }
        }
        changed
    }

    /// Re-read `dir` after this program changed something in it.
    fn rescan(&mut self, dir: &Path, now: Instant) {
        self.rescan_from(dir, RescanBy::Operation, now);
    }

    /// Re-read `dir`, saying who is asking: an operation of this program, or
    /// the watcher. The two differ only over a search's hits
    /// ([`crate::hits`]'s "No watcher"): an operation's folder has its rows
    /// read again at once, and the watcher's is marked, to be read once the
    /// tree has been quiet for [`crate::folders::RESTALE_QUIET`].
    fn rescan_from(&mut self, dir: &Path, source: RescanBy, now: Instant) {
        // **A listing is only ever re-read from a real directory.** `dir` comes
        // from watcher events, from an operation's touched paths and from a
        // finished remote job, and one of those used to be able to carry an
        // `sftp://…` URL — which `begin_scan` would hand to `read_dir`, failing,
        // and replacing the remote rows on screen with an error. Loud in the
        // log rather than a `debug_assert`: this is a wrong path, not a reason
        // to take a running session down.
        if !scannable(dir) {
            log::error!(
                "rescan asked for {}, which is not a directory on this machine",
                dir.display()
            );
            return;
        }
        self.git_touched(dir);
        // A directory whose contents changed has a size that changed, and the
        // du cache cannot see it — its freshness check is the directory's own
        // `mtime`, which says nothing about a file written three levels down
        // (`df_core::du::cache`).
        //
        // **Owed a walk rather than thrown away.** Forgetting the cache and
        // stopping the walk on every event meant a directory being written to —
        // a build, an unpack, an `rsync`, which is exactly when somebody is
        // watching the column — cancelled and restarted its walk dozens of
        // times a second and never finished one, showing an em dash throughout.
        // The numbers stay on screen, and [`App::poll_folders`] re-walks once the directory has held still for
        // [`crate::folders::RESTALE_QUIET`]. The cache is dropped there too, at
        // the same once-per-quiet-period rate.
        if self.folders.watches(dir) {
            if let (Some(du), Some(token)) = (&self.du, self.folders.token()) {
                du.cancel(token);
            }
            self.folders.mark_stale(now);
        }
        let scanner = &self.scanner;
        let tab = self.tabs.active_mut();
        // A search's hits have the root as their path and are not its
        // listing: a scan of it would replace them with the root's own rows.
        // Only the rows in `dir` are read again, and only an operation's
        // folder on the spot (PLAN §7.2, `crate::hits`'s "No watcher").
        if tab.hits.is_some() {
            match source {
                RescanBy::Operation => {
                    tab.reread_hits(Some(&HashSet::from([dir.to_path_buf()])));
                }
                RescanBy::Watcher => tab.hits_changed(dir, now),
            }
        } else if dir == tab.cwd.path() {
            source.reread(&mut tab.cwd, scanner, now);
        }
        if let Some(parent) = &mut tab.parent {
            if dir == parent.path() {
                source.reread(parent, scanner, now);
            }
        }
    }

    fn refresh_all(&mut self, now: Instant) {
        if let Some(root) = self.repo.clone() {
            self.git().refresh(&root);
        }
        // A remote pane refreshes by forgetting: the cache is the only reason
        // it did not go back to the server, so a deliberate refresh drops it
        // and re-lists where you are (PLAN §7.6).
        if self.tab().remote.is_some() {
            let (mgr, sort) = (self.mgr.clone(), self.sort());
            if let Some(session) = &mut self.tabs.active_mut().remote {
                session.forget_all();
            }
            if let Some(at) = self.tabs.active_mut().refresh_remote(&mgr, sort, now) {
                self.scan_remote(at, now);
            }
            return;
        }
        if self.tab().trash.is_some() {
            self.refresh_trash(now);
            return;
        }
        let (mgr, sort) = (self.mgr.clone(), self.sort());
        self.tabs
            .active_mut()
            .rescan_all(&mgr, sort, &self.scanner, now);
        self.rewatch();
    }

    fn navigate(&mut self, path: PathBuf, now: Instant) {
        // The two virtual locations are addressed by URL, so *every* door into
        // them — a `g` bookmark, a breadcrumb click, the palette, a `z` jump,
        // an `--cwd-file` argument — arrives here and is routed in one place.
        // A URL that reached the scanner would be a failed read of a directory
        // that does not exist.
        if let Some(at) = crate::remote::at_of(&path) {
            self.enter_remote(at, now);
            return;
        }
        if path == Path::new(crate::trashview::URL) {
            self.open_trash(now);
            return;
        }
        // A search's hits share their path with the root they ran in, so a
        // door that names the root — its crumb, a bookmark, a typed path —
        // would be a navigation to where the tab already is, and go nowhere.
        // It is leaving the hits.
        if self
            .tab()
            .hits
            .as_ref()
            .is_some_and(|view| view.root() == path)
        {
            self.leave_hits(now);
            return;
        }
        let (mgr, sort) = (self.mgr.clone(), self.sort());
        self.tabs
            .active_mut()
            .navigate(path, &mgr, sort, &self.scanner, now);
        // Moving is leaving: a visual run is anchored to a row in the directory
        // that is no longer on screen.
        self.visual = None;
        self.rewatch();
    }

    /// Point the watcher at the active tab's directories (PLAN §2: the list and
    /// its parent). Called after anything that changes which those are —
    /// including a tab switch, which is the whole reason this is a function.
    fn rewatch(&mut self) {
        self.watcher.watch(self.tabs.active().watched());
        self.notice_snapshot();
    }

    // ── Operations (PLAN §5) ────────────────────────────────────────────────

    /// What an operation acts on: the selection, or — when there is none — the
    /// row under the cursor. yazi's rule, and the one every file manager has.
    fn targets(&self) -> Vec<PathBuf> {
        let dir = &self.tab().cwd.dir;
        let selected = dir.selected_paths();
        if !selected.is_empty() {
            return selected;
        }
        dir.cursor_entry()
            .map(|entry| vec![entry.path.clone()])
            .unwrap_or_default()
    }

    fn cwd(&self) -> PathBuf {
        self.tab().cwd.path().to_path_buf()
    }

    /// The directories an operation over `paths` could change: where they are
    /// now, and where they are going.
    fn affected(paths: &[PathBuf], dest: Option<&Path>) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = paths
            .iter()
            .filter_map(|p| p.parent().map(Path::to_path_buf))
            .collect();
        if let Some(dest) = dest {
            dirs.push(dest.to_path_buf());
        }
        dirs.sort();
        dirs.dedup();
        dirs
    }

    /// One task transition. The stream is for *reacting*; the panel renders
    /// from [`TaskEngine::snapshot`], never from this.
    fn task_event(&mut self, event: TaskEvent, now: Instant) {
        // The trash's own purge says what it came to when it is over — which
        // for a failure it reads off the engine, since `Failed` is sometimes a
        // retry.
        self.trash_purge_event(&event, now);
        match event.state {
            TaskState::Done | TaskState::Cancelled => {
                self.finish_op(event.id, now);
                // A remote job's result is in its slot, not in the event, so
                // the slot is read *before* the op is forgotten — and forgotten
                // it is, because a job cancelled before a worker picked it up
                // never fills one and would otherwise sit here for ever.
                self.poll_remote_ops(now);
                self.remote_ops.retain(|op| op.id != event.id);
                // The same for a connection: read, then forgotten, so one
                // cancelled before it ran is not waited on for ever.
                self.poll_connects(now);
                self.forget_connect(event.id);
                // A print run's file is over: the next one's turn, or the
                // run's end. After the slot was read, so what this file came
                // to is said before the next dialog goes up.
                self.print_turn_over(event.id, event.state == TaskState::Cancelled, now);
            }
            // One file of a print run failed — said by its slot, read here so
            // it is said now — and the run goes on to the next, once the
            // engine says the failure is final.
            TaskState::Failed { .. }
                if self.printing.as_ref().is_some_and(|run| run.id == event.id)
                    && self.engine.task(event.id).is_some_and(|task| task.terminal) =>
            {
                self.poll_remote_ops(now);
                self.print_turn_over(event.id, false, now);
            }
            // A failure is not always the end — a transient one is republished
            // as `Failed { retries }` and then runs again — so the op stays
            // pending and only the message goes out now.
            TaskState::Failed { ref error, .. } if self.ops.iter().any(|op| op.id == event.id) => {
                self.toasts.error(format!("{}: {error}", event.name), now);
                // …except for `U`'s copy, once the engine says the failure is
                // final: the journal is holding its entry aside with `u` and
                // `U` waiting, and an op left pending would leave them waiting
                // for the rest of the session. It is over the way a cancelled
                // one is — what landed, if anything, undoable, the rest back
                // on the redo stack ([`Journal::finish_redo`]).
                let redo = self
                    .ops
                    .iter()
                    .any(|op| op.id == event.id && op.redo.is_some());
                let over = self.engine.task(event.id).is_some_and(|task| task.terminal);
                if redo && over {
                    self.finish_op(event.id, now);
                }
            }
            _ => {}
        }
    }

    /// A job is over: journal what it did, say so, and re-read what it touched.
    fn finish_op(&mut self, id: TaskId, now: Instant) {
        let Some(index) = self.ops.iter().position(|op| op.id == id) else {
            return;
        };
        let op = self.ops.remove(index);
        let outcome = match op.slot.lock() {
            Ok(mut slot) => slot.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        let mut made = Vec::new();
        if let Some(mut outcome) = outcome {
            for (path, error) in &outcome.errors {
                log::warn!("{}: {error}", path.display());
            }
            // A redo that landed whole says what was done again, as a redo
            // done here does; one that did not keeps the paste's own count,
            // which is what its failure or its cancel is about.
            if let Some(sentence) = &op.redo {
                if outcome.errors.is_empty() && !outcome.cancelled {
                    outcome.message = sentence.clone();
                }
            }
            let (message, kind) = op_toast(&outcome);
            let record = outcome.record.take();
            match (&op.redo, record) {
                (Some(_), record) => self.journal.finish_redo(record),
                (None, Some(record)) => self.journal.record(record),
                (None, None) => {}
            }
            self.toasts.show(message, kind, now);
            made = std::mem::take(&mut outcome.made);
        } else if op.redo.is_some() {
            // Cancelled before it ran: nothing landed, and the redo goes back
            // to wait for another `U`.
            self.journal.finish_redo(None);
        }
        for dir in &op.dirs {
            self.rescan(dir, now);
        }
        // A mode the permissions card changed is on the spot panel it was
        // opened from, which is back up by now and showing the old one.
        self.refresh_spot_mode();
        // After the rescans, so the aim is waiting for the scan that will
        // bring the rows rather than for one that started before they existed.
        if let Some(focus) = landing(op.focus, made, op.group, &self.ops) {
            self.land_on(&focus);
        }
    }

    /// Queue a job and remember where to look for its result.
    fn track(&mut self, id: TaskId, slot: Outcome, dirs: Vec<PathBuf>) {
        self.track_focus(id, slot, dirs, Vec::new());
    }

    /// The same, for a job whose results are rows: `focus` is what it will
    /// have produced, in plan order, and [`App::finish_op`] lands the cursor
    /// on it.
    fn track_focus(&mut self, id: TaskId, slot: Outcome, dirs: Vec<PathBuf>, focus: Vec<PathBuf>) {
        self.ops.push(PendingOp {
            id,
            slot,
            dirs,
            focus,
            group: None,
            redo: None,
        });
    }

    /// Put the cursor on what an operation produced, and — when it produced
    /// more than one thing — make exactly those the selection, so the next
    /// `y`, `d` or `r` is about what just arrived.
    ///
    /// Only when every path is in the directory on screen. A paste dropped on
    /// a folder row or into another tab produced rows nobody is looking at,
    /// and so does anything that lands after you have walked away; moving this
    /// listing's cursor for them would be moving it towards nothing.
    ///
    /// **Aimed, not placed.** The rows are almost never here yet: a directory
    /// read is asynchronous and the one that brings them was asked for a
    /// moment ago, so [`df_core::fs::DirState::cursor_to_name`] would find
    /// nothing and give up. The aim waits for the batch that has the row.
    fn land_on(&mut self, focus: &[PathBuf]) {
        // A search's hits share the root's path without being its listing:
        // what an operation made in the root is not a hit, and no rescan will
        // bring it here to be landed on.
        if self.tab().hits.is_some() {
            return;
        }
        let Some(names) = focus_names(&self.cwd(), focus) else {
            return;
        };
        land(self.dir(), names);
        self.attach_view();
    }

    // ── The trash, browsed (PLAN §7.4) ──────────────────────────────────────

    /// `g t`, and the palette's "Open trash". Where the system's trash is
    /// its own and not listed here — Windows' Recycle Bin (W4.8) — it is
    /// opened where the system shows it, and no trash tab is made.
    fn open_trash(&mut self, now: Instant) {
        if let Some(bin) = crate::platform::trash::SYSTEM_BIN {
            match open::shell_open(std::ffi::OsStr::new(bin)) {
                Ok(()) => self
                    .toasts
                    .notice("Opened the Recycle Bin in Explorer", now),
                Err(e) => self.toasts.error(format!("The Recycle Bin: {e}"), now),
            }
            return;
        }
        let origin = self.local_origin();
        self.show_trash(origin, now);
    }

    /// Read the trash and put it in the list pane.
    ///
    /// Synchronous, unlike every other listing in this program, and defensibly
    /// so: a trash listing is one `read_dir` of `info/` plus a short file read
    /// per item, over a directory whose size is bounded by what one person has
    /// deleted and not emptied. The asynchronous machinery exists for
    /// directories that can be enormous; this is not one.
    fn show_trash(&mut self, origin: PathBuf, now: Instant) {
        // A purge of the old still running when the trash comes on screen
        // stops, rather than taking rows out from under the view: it is
        // owed again, and the next check of the clock runs it
        // (`App::tick_trash_clock`).
        self.hold_trash_purge();
        let home = match &self.trash_home {
            Some(root) => Ok(df_core::ops::Trash::at(root)),
            None => df_core::ops::Trash::home(),
        };
        let trash = match home {
            Ok(trash) => trash,
            Err(e) => {
                self.toasts.error(e.to_string(), now);
                return;
            }
        };
        let items = match trash.list() {
            Ok(items) => items,
            Err(e) => {
                self.toasts.error(e.to_string(), now);
                return;
            }
        };
        self.trash_notes = crate::trashview::notes(&items);
        let view = crate::trashview::View { items, origin };
        let (mgr, sort) = (self.mgr.clone(), self.sort());
        self.tabs.active_mut().show_trash(view, &mgr, sort, now);
        self.visual = None;
        self.close_player();
        self.rewatch();
        // The rows have changed, so what they weigh has: walked again behind
        // the chip, which keeps its last number under a `~` meanwhile.
        self.weigh_trash(trash.files_dir());
    }

    /// Rebuild the trash listing from disk, keeping the cursor.
    fn refresh_trash(&mut self, now: Instant) {
        let Some(origin) = self.tab().trash.as_ref().map(|v| v.origin.clone()) else {
            return;
        };
        self.show_trash(origin, now);
    }

    /// The trashed items a set of row paths names.
    fn trash_targets(&self) -> Vec<df_core::ops::TrashedItem> {
        let paths = self.targets();
        self.tab()
            .trash
            .as_ref()
            .map(|view| view.items_for(&paths))
            .unwrap_or_default()
    }

    /// `Enter` / `r` in the trash: put things back where they came from.
    ///
    /// Every refusal is checked *before* anything moves and reported as one
    /// sentence, because a restore of forty items that stops on the third is a
    /// worse outcome than one that says which three cannot go back. The move
    /// itself is [`df_core::ops::trash::restore`] — the same function `u` runs
    /// after a `d`, so the two doors to a restore cannot drift apart.
    fn trash_restore(&mut self, now: Instant) {
        let items = self.trash_targets();
        if items.is_empty() {
            self.toasts.notice("Nothing selected", now);
            return;
        }
        let ctx = TaskCtx::detached();
        let mut restored = 0;
        let mut refusal: Option<String> = None;
        for item in &items {
            if let Some(message) = crate::trashview::restore_refusal(item) {
                refusal.get_or_insert(message);
                continue;
            }
            match df_core::ops::trash::restore(item, &ctx) {
                Ok(_) => restored += 1,
                Err(e) => {
                    refusal.get_or_insert_with(|| e.to_string());
                }
            }
        }
        self.refresh_trash(now);
        match refusal {
            Some(message) if restored > 0 => self.toasts.error(
                format!("Restored {} — {message}", plural(restored, "item", "items")),
                now,
            ),
            Some(message) => self.toasts.error(message, now),
            None => self.toasts.confirm(
                format!("Restored {}", plural(restored, "item", "items")),
                now,
            ),
        }
    }

    /// The left pane's tooltips: what the button on a drive does, and the
    /// whole of a name the column cut short.
    fn place_tips(
        &self,
        paint: &ui::Painting<'_>,
        area: egui::Rect,
        places: &crate::sidebar::Geometry,
        items: &[crate::sidebar::Item],
    ) {
        for (index, (row, item)) in places.rows.iter().zip(items).enumerate() {
            if let Some(button) = row.eject {
                let warm = self.hovers.hover(Control::PlaceEject(index));
                if warm > 0.0 {
                    chrome::tip(paint, area, button, &["Eject".to_string()], 1, warm);
                }
            }
            let warm = self.hovers.hover(Control::Place(index));
            if warm > 0.0 && crate::sidebar::cut_short(paint.painter, row, item) {
                chrome::tip(
                    paint,
                    area,
                    row.rect,
                    std::slice::from_ref(&item.label),
                    1,
                    warm,
                );
            }
        }
    }

    /// What the list pane calls itself with nothing in it.
    fn empty_title(&self) -> &'static str {
        let tab = self.tab();
        if tab.hits.is_some() {
            // A search that found nothing did not find an empty folder.
            "Nothing found"
        } else if tab.trash.is_some() {
            "The trash is empty"
        } else {
            "This folder is empty"
        }
    }

    /// Whether an empty folder offers to stop being one: where a folder can be
    /// made, files can be dropped.
    fn empty_invites(&self) -> bool {
        ui::nothing_in(&self.tab().cwd.dir) && self.refusal(Command::NewFolder).is_none()
    }

    /// The "New folder" button an empty folder shows, in the list pane whose
    /// content box this is.
    fn empty_button(&self, content: egui::Rect) -> Option<egui::Rect> {
        self.empty_invites()
            .then(|| ui::EmptyGeom::new(content, true).button)
            .flatten()
    }

    /// The line under the list pane when it is the trash and the trash is
    /// empty ([`crate::trashview::empty_note`]); `None` anywhere else.
    fn trash_empty_note(&self) -> Option<String> {
        self.tab()
            .trash
            .as_ref()
            .and_then(|_| crate::trashview::empty_note(self.config.mgr.trash_keep_days))
    }

    /// `D` in the trash, and "Empty trash" — the same job with a different
    /// subject. Never journalled: there is nothing to record. `whole` is
    /// "Empty trash", whose toast says so where the view does not list the
    /// whole of the trash ([`crate::trashview::purged_whole`]).
    fn trash_purge(&mut self, items: Vec<df_core::ops::TrashedItem>, whole: bool, now: Instant) {
        if items.is_empty() {
            self.toasts.notice("Nothing to destroy", now);
            return;
        }
        let count = items.len();
        let slot: Arc<std::sync::Mutex<Option<std::result::Result<RemoteDone, String>>>> =
            Arc::new(std::sync::Mutex::new(None));
        let job_slot = Arc::clone(&slot);
        let job = FnJob::new(
            format!("Destroy {}", plural(count, "trashed item", "trashed items")),
            Lane::Macro,
            move |ctx| {
                let mut gone = 0;
                let mut failure: Option<String> = None;
                for item in &items {
                    match df_core::ops::purge(item, ctx) {
                        Ok(()) => gone += 1,
                        Err(e) => {
                            failure.get_or_insert_with(|| e.to_string());
                        }
                    }
                }
                let result = match failure {
                    Some(message) if gone > 0 => Err(format!(
                        "Destroyed {} — {message}",
                        plural(gone, "item", "items")
                    )),
                    Some(message) => Err(message),
                    None => Ok(RemoteDone {
                        message: crate::trashview::purged_whole(
                            format!("Destroyed {}", plural(gone, "item", "items")),
                            whole,
                        ),
                        ..RemoteDone::default()
                    }),
                };
                match job_slot.lock() {
                    Ok(mut guard) => *guard = Some(result),
                    Err(poisoned) => *poisoned.into_inner() = Some(result),
                }
                Ok(())
            },
        );
        let id = self.engine.spawn(job);
        // The purge shares the remote pipeline's bookkeeping, which is not a
        // pun: both are "a job whose result is a message and a listing that has
        // to be re-read", and a second copy of that would be a second place for
        // the toast to go missing.
        self.remote_ops.push(PendingRemote { id, slot });
        // The rows are gone the moment the job is queued as far as the *view*
        // is concerned; the re-read below is what makes that true on screen.
        self.refresh_trash(now);
    }

    /// `y` / `x`: carry the targets, in place of whatever was carried before.
    ///
    /// **The selection is spent.** Its job was to say what to carry, and that
    /// is done: the rows now wear the clipboard's bar, and leaving the yellow
    /// one on them as well was two marks saying one thing — and it left those
    /// same rows as the subject of the next key, so `y` then `d` trashed what
    /// had just been yanked. See [`App::spend_selection`].
    ///
    /// **A replace that throws away a pile says so.** `y` and `x` take their
    /// rows from the one listing on screen, so a clipboard that spans
    /// directories was built on purpose with `b`, perhaps over several
    /// minutes. The toast names how many files were let go. It offers no undo —
    /// the op journal is for the filesystem, and the clipboard is not part of
    /// it — but a count is enough to turn the loss into something the user
    /// saw happen rather than something they find at the next `p`.
    fn set_clipboard(&mut self, cut: bool, now: Instant) {
        let paths = self.targets();
        if paths.is_empty() {
            return;
        }
        self.spend_selection();
        let n = paths.len();
        let dropped = self
            .clipboard
            .spans_directories()
            .then(|| self.clipboard.len());
        self.clipboard = if cut {
            Clipboard::cut(paths)
        } else {
            Clipboard::yank(paths)
        };
        self.clamp_tray();
        let verb = if cut { "Cut" } else { "Copied" };
        let message = match dropped {
            Some(dropped) => format!(
                "{verb} {} · replaced {} you were carrying",
                plural(n, "item", "items"),
                grouped(dropped as u64)
            ),
            None => format!("{verb} {}", plural(n, "item", "items")),
        };
        self.toasts.notice(message, now);
        self.mirror_clipboard(now);
    }

    /// Offer what is carried to every other program too, as the list of files
    /// a file manager offers.
    ///
    /// A copy here is a copy everywhere: the letter goes in the message being
    /// written in the browser, and the photo goes in the other window of this
    /// program. What another program does with a cut is copy it, since only a
    /// paste here knows to take the original away.
    ///
    /// Only over the desktop's own protocol, and with nothing said when it is
    /// refused. The clipboard in this window works either way, so there is
    /// nothing for the user to do about it, and a `wl-copy` started for every
    /// `b` down a listing would be a process a keystroke.
    ///
    /// Files on a server have no name another program could open, so a carry
    /// with any of those in it stays here.
    fn mirror_clipboard(&mut self, now: Instant) {
        self.clipboard_mirrored = false;
        let local: Vec<PathBuf> = self
            .clipboard
            .paths
            .iter()
            .filter(|path| path.is_absolute())
            .cloned()
            .collect();
        if local.is_empty() || local.len() < self.clipboard.len() {
            return;
        }
        let list = crate::clipboard::uri_list(&local);
        let mimes = vec![
            "text/uri-list".to_string(),
            crate::dnd::self_mime().to_string(),
        ];
        let taken = self
            .data_device
            .as_ref()
            .is_some_and(|device| device.ready() && device.set_selection(mimes, list.into_bytes()));
        if taken {
            self.pending_copy.push_back(PendingCopy {
                message: None,
                mime: None,
                bytes: Vec::new(),
                asked: now,
            });
        }
    }

    /// The system clipboard has something new on it, or the window has the
    /// focus again and is told what is there.
    ///
    /// The last copy wins, as it does everywhere else: files copied in another
    /// program since ours were offered are what the next paste means, so what
    /// is carried here is let go of. Our own offer comes back with our mark on
    /// it. Text and pictures leave it alone, because copying a sentence
    /// somewhere is not changing one's mind about which files to move.
    fn clipboard_offered(&mut self, mimes: Vec<String>) {
        let files = crate::clipboard::choose_offer(&mimes) == Some(crate::clipboard::Offer::Files);
        self.clipboard_types = mimes;
        self.clipboard_seen = true;
        if files && self.clipboard_mirrored && !self.clipboard_is_ours() {
            self.clipboard_mirrored = false;
            self.clipboard.clear();
            self.clamp_tray();
        }
    }

    /// Whether what the system clipboard holds is this window's own offer.
    fn clipboard_is_ours(&self) -> bool {
        let mine = crate::dnd::self_mime();
        self.clipboard_types.iter().any(|mime| mime == mine)
    }

    /// Whether a paste has anything to paste, for the menus to be grey or not
    /// by: something carried here, or something another program copied. Before
    /// the desktop has said what is on the clipboard it might have, and the
    /// paste finds out ([`App::paste_system`]).
    fn can_paste(&self) -> bool {
        !self.clipboard.is_empty()
            || !self.clipboard_seen
            || (!self.clipboard_is_ours()
                && crate::clipboard::choose_offer(&self.clipboard_types).is_some())
    }

    /// Put the selection down once a gesture has taken what it said to take:
    /// `y`, `x`, `b` and `Y`.
    ///
    /// Visual mode goes with it — the whole of `Esc`'s `LeaveVisual` rung —
    /// because a run still stretching after its rows had been carried off would
    /// be selecting for a gesture that has already happened.
    fn spend_selection(&mut self) {
        self.visual = None;
        self.dir().clear_selection();
    }

    /// `X`, and the tray's `Clear`: the yank is off. The marks come off the
    /// rows with it, the chip fades, and the tray — with nothing left to list —
    /// closes.
    ///
    /// One thing to put down, because there is one thing carried: the pile `b`
    /// builds *is* the clipboard ([`crate::tray`] tells the story of when it
    /// was not, and `X` had to guess which of two you meant).
    fn unyank(&mut self, now: Instant) {
        if self.clipboard.is_empty() {
            return;
        }
        self.clipboard.clear();
        self.clamp_tray();
        self.toasts.notice("Clipboard cleared", now);
    }

    /// `p` / `P`. Conflicts open the dialog; a settled plan goes straight to
    /// the pool.
    fn paste(&mut self, force: bool, now: Instant) {
        // Two rungs: what this program is carrying, and failing that whatever
        // another application put on the system clipboard (PLAN §7.4). There
        // used to be a basket between them, and a rule for which of the two
        // carried sets `p` meant; [`crate::tray`] says why that went.
        if self.clipboard.is_empty() {
            self.paste_system(force, now);
            return;
        }
        let clipboard = self.clipboard.clone();
        self.paste_from(&clipboard, force, now);
    }

    /// Plan and run a paste of `clipboard` into the current directory.
    fn paste_from(&mut self, clipboard: &Clipboard, force: bool, now: Instant) {
        self.paste_into(clipboard, self.cwd(), force, now);
    }

    /// The same, into a directory that is not necessarily the one you are in.
    ///
    /// The destination is a parameter because a *drop* names one (PLAN §7.1):
    /// a folder row, a breadcrumb, another tab. Everything downstream — the
    /// conflict dialog, the task, the journal record, the undo toast — is the
    /// same code either way, which is the point of routing a drop through here
    /// rather than giving it a pipeline of its own.
    fn paste_into(&mut self, clipboard: &Clipboard, dest: PathBuf, force: bool, now: Instant) {
        // PLAN §7.6: one clipboard, one `p`, and the meaning read off the two
        // ends rather than off a mode (see [`crate::remote::Transfer`]).
        match crate::remote::Transfer::of(&clipboard.paths, &dest) {
            crate::remote::Transfer::Local => {}
            crate::remote::Transfer::Download if clipboard.mode == PasteMode::Cut => {
                // A move off a server is a download and a remote delete with
                // no undo behind it. The copy is one `y` away.
                self.toasts.notice(
                    "Files move only between folders of one server — y to download a copy",
                    now,
                );
                return;
            }
            crate::remote::Transfer::Download => {
                self.remote_download(clipboard.paths.clone(), dest, now);
                return;
            }
            crate::remote::Transfer::Within => {
                let Some(at) = crate::remote::at_of(&dest) else {
                    return;
                };
                self.remote_within(clipboard.mode, clipboard.paths.clone(), at, now);
                return;
            }
            crate::remote::Transfer::Upload => {
                let Some(at) = crate::remote::at_of(&dest) else {
                    return;
                };
                self.remote_upload(clipboard.paths.clone(), at, now);
                return;
            }
            crate::remote::Transfer::Across => {
                // Refused *by name*: it would be a download and an upload
                // through this machine, and the user should be told that is
                // what they are asking for rather than working it out from a
                // progress bar that runs twice.
                self.toasts.notice(
                    "Between two servers it would come through this machine — download it first",
                    now,
                );
                return;
            }
            crate::remote::Transfer::Mixed => {
                self.toasts.notice(
                    "Local and remote files in one paste — copy one or the other",
                    now,
                );
                return;
            }
        }
        let plan = match plan_paste(clipboard, &dest, force) {
            Ok(plan) => plan,
            Err(e) => {
                self.toasts.error(e.to_string(), now);
                return;
            }
        };
        if !plan.is_settled() {
            self.dialog = Some(Dialog::Conflict(Box::new(ConflictDialog::new(plan))));
            self.sync_context();
            return;
        }
        self.spawn_paste(plan, now);
    }

    fn spawn_paste(&mut self, plan: df_core::ops::paste::PastePlan, now: Instant) {
        // **The one place a settled plan is carried out**, and therefore the
        // one place that has to know a plan can be pointed at a server. Both
        // doors into it — a paste with nothing in the way, and the conflict
        // dialog's `Settled` — arrive here, so an upload cannot reach the local
        // paste engine (which would `copy` an `sftp://…` string into a
        // directory named after a URL) by anybody forgetting a branch.
        if crate::remote::at_of(&plan.dest_dir).is_some() {
            self.spawn_upload(plan, now);
            return;
        }
        if plan.ready.is_empty() {
            self.toasts.notice("Nothing left to paste", now);
            return;
        }
        let dirs = Self::affected(
            &plan.ready.iter().map(|i| i.src.clone()).collect::<Vec<_>>(),
            Some(&plan.dest_dir),
        );
        // Where the pasted rows will be — the conflict dialog's renames
        // included, since a settled plan's destinations are its answers. Only
        // for a paste into the directory on screen: one dropped on a folder
        // row or into another tab lands where nobody is looking.
        let focus = if plan.dest_dir == self.cwd() {
            plan.ready.iter().map(|item| item.dst.clone()).collect()
        } else {
            Vec::new()
        };
        let cut = plan.mode == PasteMode::Cut;
        let job = PasteJob::new(plan);
        let slot = job.outcome();
        let id = self.engine.spawn(job);
        self.track_focus(id, slot, dirs, focus);
        // A cut is spent by its paste: pasting it a second time would move
        // files that are no longer where the clipboard says they are.
        if cut {
            self.clipboard.clear();
        }
    }

    /// `d`, and the context menu's "Move to trash".
    ///
    /// **Locally it asks nothing.** A trash is undoable, and the toast that
    /// lands with it says so and offers the undo; a card asking "are you sure"
    /// before anything has happened is a second question about the same
    /// keystroke, answered by reflex after the first few times. On a server
    /// there is no trash, so the `d` there is a permanent delete and it keeps
    /// its card — whose title says *permanently* for exactly that reason.
    fn trash(&mut self, now: Instant) {
        if self.tab().remote.is_some() {
            self.open_confirm(ConfirmKind::RemoteDelete, now);
            return;
        }
        let paths = self.targets();
        if paths.is_empty() {
            self.toasts.notice("Nothing selected", now);
            return;
        }
        // Straight to the confirm's own yes: one path carries a trash out,
        // whether anybody was asked or not.
        self.run_confirm(Confirm::new(ConfirmKind::Trash, paths), now);
    }

    /// `D`, remote `d` and the two trash-view purges, all of which ask first.
    fn open_confirm(&mut self, kind: ConfirmKind, now: Instant) {
        // Where the trash is the system's own bin, never on screen here
        // (Windows' Recycle Bin, W4.8), "Empty trash" is about the bin, which
        // is counted rather than listed.
        if kind == ConfirmKind::EmptyTrash && crate::platform::trash::SYSTEM_BIN.is_some() {
            self.open_empty_bin(now);
            return;
        }
        // "Empty trash" is about the whole trash, not about what is selected —
        // and it is the one confirm whose body has to be able to say how many
        // things it is destroying even when nothing is highlighted.
        let paths = if kind == ConfirmKind::EmptyTrash {
            match &self.tab().trash {
                Some(view) => view.items.iter().map(|i| i.files_path()).collect(),
                None => Vec::new(),
            }
        } else {
            self.targets()
        };
        if paths.is_empty() {
            self.toasts.notice(
                if kind == ConfirmKind::EmptyTrash {
                    "The trash is already empty"
                } else {
                    "Nothing selected"
                },
                now,
            );
            return;
        }
        let mut confirm = Confirm::new(kind, paths);
        if kind == ConfirmKind::EmptyTrash {
            // The chip's number, and kept in step with it as the walk settles
            // (`App::drain_du`).
            confirm.size = self.trash_weight.size();
        }
        self.dialog = Some(Dialog::Confirm(confirm));
        self.sync_context();
    }

    /// "Empty trash" where the trash is the system's bin (W4.8): the card
    /// says how many items the bin holds and what they weigh, as the bin
    /// counts them ([`df_core::platform::trash::bin_size`]), since it has no
    /// names to list. Asked here, on the window's thread, as the trash view
    /// reads its listing: one shell call over the drives' bins.
    fn open_empty_bin(&mut self, now: Instant) {
        match df_core::platform::trash::bin_size() {
            Ok(bin) if bin.items == 0 => {
                self.toasts.notice("The Recycle Bin is already empty", now)
            }
            Ok(bin) => {
                let mut confirm = Confirm::new(ConfirmKind::EmptyBin, Vec::new());
                confirm.counted = Some(bin.items);
                confirm.size = Some(crate::folders::Size {
                    bytes: bin.bytes,
                    settled: true,
                });
                self.dialog = Some(Dialog::Confirm(confirm));
                self.sync_context();
            }
            Err(e) => self.toasts.error(e.to_string(), now),
        }
    }

    /// The bin card's yes: empty the whole bin
    /// ([`df_core::platform::trash::empty_bin`]) on a worker, since a full
    /// one takes the shell a while, and say so when it is done. Never
    /// journalled, as a purge is not: nothing comes back from it.
    fn empty_bin(&mut self) {
        let slot: Arc<std::sync::Mutex<Option<std::result::Result<RemoteDone, String>>>> =
            Arc::new(std::sync::Mutex::new(None));
        let job_slot = Arc::clone(&slot);
        let job = FnJob::new("Empty the Recycle Bin", Lane::Macro, move |_ctx| {
            let result = match df_core::platform::trash::empty_bin() {
                Ok(()) => Ok(RemoteDone {
                    message: "Emptied the Recycle Bin".to_string(),
                    ..RemoteDone::default()
                }),
                Err(e) => Err(e.to_string()),
            };
            match job_slot.lock() {
                Ok(mut guard) => *guard = Some(result),
                Err(poisoned) => *poisoned.into_inner() = Some(result),
            }
            Ok(())
        });
        let id = self.engine.spawn(job);
        // The purge's bookkeeping (`App::trash_purge`): a job whose result is
        // a message.
        self.remote_ops.push(PendingRemote { id, slot });
    }

    /// `builtin:font-install` over `paths`: each font through the platform's
    /// install (Windows' `install` verb, W4.43) on a worker, since the
    /// shell may ask whether to replace one already there and wait on the
    /// answer, and a toast for each when it is done — "Installed Inter
    /// Regular", or that the Font Viewer was opened instead where Windows
    /// has no verb for it. The font is named as it names itself, its file
    /// name where it will not say.
    fn install_fonts(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            let name = std::fs::read(&path)
                .ok()
                .and_then(|bytes| crate::preview::doc::font::facts(&bytes).ok())
                .map(|facts| {
                    format!("{} {}", facts.family, facts.style)
                        .trim()
                        .to_string()
                })
                .unwrap_or_else(|| file_name(&path));
            let slot: Arc<std::sync::Mutex<Option<std::result::Result<RemoteDone, String>>>> =
                Arc::new(std::sync::Mutex::new(None));
            let job_slot = Arc::clone(&slot);
            let job = FnJob::new(format!("Install {name}"), Lane::Micro, move |_ctx| {
                let result = match open::install_font(&path) {
                    Ok(open::FontInstall::Installed) => Ok(format!("Installed {name}")),
                    Ok(open::FontInstall::Asked { waited }) => Err(format!(
                        "Windows was asked to install {name}, and {} s later it is not in a fonts folder",
                        waited.as_secs()
                    )),
                    Ok(open::FontInstall::Previewed) => Ok(format!(
                        "Opened {name} in the Font Viewer: this Windows has no Install for it"
                    )),
                    Err(e) => Err(format!("{name}: {e}")),
                }
                .map(|message| RemoteDone {
                    message,
                    ..RemoteDone::default()
                });
                // A font that did not go in is the task's failure too, so
                // the tasks panel says why after the toast has gone.
                let failed = result.as_ref().err().cloned();
                match job_slot.lock() {
                    Ok(mut guard) => *guard = Some(result),
                    Err(poisoned) => *poisoned.into_inner() = Some(result),
                }
                match failed {
                    Some(message) => Err(df_core::DfError::Op(message)),
                    None => Ok(()),
                }
            });
            let id = self.engine.spawn(job);
            // A job whose result is a message, as the bin's emptying is.
            self.remote_ops.push(PendingRemote { id, slot });
        }
    }

    /// Is every target a picture — its type `image/*` — and is there one?
    ///
    /// The type is the row's, found in one pass over the listing, and the
    /// name's for a target with no row on screen.
    fn targets_are_pictures(&self) -> bool {
        let targets = self.targets();
        if targets.is_empty() {
            return false;
        }
        let wanted: HashSet<&Path> = targets.iter().map(PathBuf::as_path).collect();
        let rows: HashMap<&Path, &str> = self
            .tab()
            .cwd
            .dir
            .entries()
            .iter()
            .filter(|entry| wanted.contains(entry.path.as_path()))
            .map(|entry| (entry.path.as_path(), entry.mime))
            .collect();
        targets.iter().all(|path| {
            rows.get(path.as_path())
                .copied()
                .unwrap_or_else(|| df_core::fs::mime::hint_for_name(&file_name(path)))
                .starts_with("image/")
        })
    }

    /// `paste-look`, `export-edits` and `clear-edits` over the targets: one
    /// delightviewer for the whole selection, on a job of its own
    /// ([`photoedit::run`]) whose bar steps a file at a time and whose slot
    /// toasts what it came to — "Exported 12 photos, 1 skipped" — or, with a
    /// file failed, says so as an error. An export's folders are re-read
    /// when it is over, for a pane the watcher is not watching.
    fn photo_edit(&mut self, verb: photoedit::Verb, now: Instant) {
        let search = std::env::var_os("PATH").unwrap_or_default();
        self.photo_edit_from(verb, &search, now);
    }

    /// [`App::photo_edit`], with the viewer looked for on `search` — a
    /// `PATH`, which a test hands in rather than changing the process's own.
    fn photo_edit_from(&mut self, verb: photoedit::Verb, search: &std::ffi::OsStr, now: Instant) {
        let paths = self.targets();
        if paths.is_empty() {
            self.toasts.notice(PHOTO_EDITS_PICTURES, now);
            return;
        }
        // Found here rather than on the job, so a missing viewer is said now
        // and no task is put up only to fail.
        let Some(program) = photoedit::find(search) else {
            self.toasts.error(photoedit::NOT_INSTALLED, now);
            return;
        };
        let dirs = match verb {
            photoedit::Verb::Export => Self::affected(&paths, None),
            photoedit::Verb::PasteLook | photoedit::Verb::Clear => Vec::new(),
        };
        // An export bakes photographs, a few at a time, for as long as that
        // takes; the other two write a small file per picture.
        let lane = match verb {
            photoedit::Verb::Export => Lane::Macro,
            photoedit::Verb::PasteLook | photoedit::Verb::Clear => Lane::Micro,
        };
        let name = verb.task_name(paths.len());
        let slot: Arc<std::sync::Mutex<Option<std::result::Result<RemoteDone, String>>>> =
            Arc::new(std::sync::Mutex::new(None));
        let job_slot = Arc::clone(&slot);
        let mut work = Some((paths, dirs));
        let job = FnJob::new(name, lane, move |ctx| {
            // Taken once: a retry is not a second run over the selection.
            let Some((paths, dirs)) = work.take() else {
                return Ok(());
            };
            let (result, ended) = match photoedit::run(&program, verb, &paths, ctx) {
                photoedit::Ended::Done(tally) if tally.failed == 0 => (
                    Ok(RemoteDone {
                        message: tally.summary(verb),
                        dirs,
                        ..RemoteDone::default()
                    }),
                    Ok(()),
                ),
                // The tasks panel says what failed too, after the toast has
                // gone.
                photoedit::Ended::Done(tally) => {
                    let message = tally.summary(verb);
                    (Err(message.clone()), Err(df_core::DfError::Op(message)))
                }
                // The slot says nothing for a cancel, as every job's does.
                photoedit::Ended::Cancelled => (
                    Err(df_core::DfError::Cancelled.to_string()),
                    Err(df_core::DfError::Cancelled),
                ),
                photoedit::Ended::Failed(message) => {
                    (Err(message.clone()), Err(df_core::DfError::Op(message)))
                }
            };
            match job_slot.lock() {
                Ok(mut guard) => *guard = Some(result),
                Err(poisoned) => *poisoned.into_inner() = Some(result),
            }
            ended
        });
        let id = self.engine.spawn(job);
        self.remote_ops.push(PendingRemote { id, slot });
    }

    /// `builtin:print` over `paths`, and `Command::Print` over the targets:
    /// the print card over the files ([`crate::printcard`]), whose answer
    /// sends each to the printer in turn ([`crate::print`]) — after a run
    /// that is going already.
    ///
    /// Turned away where it cannot happen: a platform that does not print, and an
    /// archive's rows, which are no file to print until they are extracted
    /// ([`App::refusal`] says the same before the command gets here). A
    /// folder has nothing to print: alone it is refused, and among files it
    /// is left out, with one notice saying how many were. A remote file is
    /// downloaded on the job first.
    fn print_paths(&mut self, paths: Vec<PathBuf>, now: Instant) {
        if !crate::platform::print::SUPPORTED {
            self.toasts.notice(PRINT_UNSUPPORTED, now);
            return;
        }
        if self.tab().archive.is_some() {
            self.toasts.notice(PRINT_IN_ARCHIVE, now);
            return;
        }
        // Which are folders: their rows say, found in one pass over the
        // listing, and the disk for a path with no row on screen.
        let wanted: HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
        let rows: HashMap<&Path, bool> = self
            .tab()
            .cwd
            .dir
            .entries()
            .iter()
            .filter(|entry| wanted.contains(entry.path.as_path()))
            .map(|entry| (entry.path.as_path(), entry.is_dir()))
            .collect();
        let (folders, files): (Vec<PathBuf>, Vec<PathBuf>) =
            paths
                .into_iter()
                .partition(|path| match rows.get(path.as_path()) {
                    Some(is_dir) => *is_dir,
                    None => crate::remote::at_of(path).is_none() && path.is_dir(),
                });
        match (folders.as_slice(), files.is_empty()) {
            ([], true) => {
                self.toasts.notice("Nothing to print", now);
                return;
            }
            ([folder], true) => {
                self.toasts.notice(
                    format!("{} is a folder — only files print", file_name(folder)),
                    now,
                );
                return;
            }
            (folders, true) => {
                self.toasts.notice(
                    format!(
                        "{} — only files print",
                        plural(folders.len(), "folder", "folders")
                    ),
                    now,
                );
                return;
            }
            ([], false) => {}
            (folders, false) => self.toasts.notice(
                format!(
                    "Skipped {} — only files print",
                    plural(folders.len(), "folder", "folders")
                ),
                now,
            ),
        }
        self.open_print_card(files);
    }

    /// One file's turn in the print run: a job that downloads it first when
    /// it is remote, then makes its PDF, draws its pages and hands them to
    /// `lp` ([`print_file`]). Its slot says "Sent … to the printer" or what
    /// went wrong; cancelled, it says nothing and the run stops
    /// ([`App::print_turn_over`]).
    fn spawn_print(&mut self, path: PathBuf, request: crate::cups::LpRequest) -> TaskId {
        let (name, source) = match crate::remote::at_of(&path) {
            None => (file_name(&path), PrintSource::Local(path)),
            Some(at) => (at.name().to_string(), PrintSource::Remote(at, self.vfs())),
        };
        let slot: Arc<std::sync::Mutex<Option<std::result::Result<RemoteDone, String>>>> =
            Arc::new(std::sync::Mutex::new(None));
        let job_slot = Arc::clone(&slot);
        let mut work = Some((source, name.clone()));
        let job = FnJob::new(format!("Print {name}"), Lane::Micro, move |ctx| {
            // Taken once: a print is not something to do twice on a retry.
            let Some((source, name)) = work.take() else {
                return Ok(());
            };
            let (result, ended) = match print_file(source, &request, ctx) {
                crate::print::Printed::Sent => (
                    Ok(RemoteDone {
                        message: format!("Sent {name} to the printer"),
                        ..RemoteDone::default()
                    }),
                    Ok(()),
                ),
                // The run's own toast says it stopped; the slot says nothing.
                crate::print::Printed::Stopped => (
                    Err(df_core::DfError::Cancelled.to_string()),
                    Err(df_core::DfError::Cancelled),
                ),
                // The tasks panel says why too, after the toast has gone.
                crate::print::Printed::Failed(message) => {
                    (Err(message.clone()), Err(df_core::DfError::Op(message)))
                }
            };
            match job_slot.lock() {
                Ok(mut guard) => *guard = Some(result),
                Err(poisoned) => *poisoned.into_inner() = Some(result),
            }
            ended
        });
        let id = self.engine.spawn(job);
        self.remote_ops.push(PendingRemote { id, slot });
        id
    }

    /// The print run's file `id` is over: the next file's turn, or the end
    /// of the run — and when it ended `cancelled`, the end whatever was left,
    /// said once: "Print cancelled" when it was the only file, "Printing
    /// stopped" when files after it are dropped with it.
    fn print_turn_over(&mut self, id: TaskId, cancelled: bool, now: Instant) {
        if self.printing.as_ref().is_none_or(|run| run.id != id) {
            return;
        }
        if cancelled {
            let alone = self.printing.take().is_some_and(|run| run.rest.is_empty());
            let said = if alone {
                "Print cancelled"
            } else {
                "Printing stopped"
            };
            self.toasts.notice(said, now);
            return;
        }
        let next = self.printing.as_mut().and_then(|run| run.rest.pop_front());
        match next {
            Some((path, request)) => {
                let id = self.spawn_print(path, request);
                if let Some(run) = &mut self.printing {
                    run.id = id;
                }
            }
            None => self.printing = None,
        }
    }

    /// The confirm was answered yes — or, for a local trash, was never put
    /// up at all (see [`App::trash`]).
    fn run_confirm(&mut self, confirm: Confirm, now: Instant) {
        let dirs = Self::affected(&confirm.paths, None);
        let (id, slot) = match confirm.kind {
            ConfirmKind::Trash => {
                let job = TrashJob::new(confirm.paths);
                let slot = job.outcome();
                (self.engine.spawn(job), slot)
            }
            ConfirmKind::Delete => {
                let job = DeleteJob::new(confirm.paths);
                let slot = job.outcome();
                (self.engine.spawn(job), slot)
            }
            // The three that do not go through the ops pipeline: two of them
            // have no local inverse to journal, and the third is not on this
            // machine at all.
            ConfirmKind::RemoteDelete => {
                self.remote_delete(confirm.paths, now);
                return;
            }
            // A save's "Replace" is not an operation here at all: the program
            // that asked for the name does the writing. The yes is the pick —
            // unless the name was an archive's, and the yes is to write it.
            ConfirmKind::Replace => {
                if !self.archive_replace(&confirm.paths) {
                    self.pick(confirm.paths);
                }
                return;
            }
            // Both resolve the items from `confirm.paths` — the list the dialog
            // rendered and the user assented to — rather than re-deriving them
            // from the selection now. A watcher event while the dialog is up
            // routes to `refresh_all`, which rebuilds the trash listing and
            // clears the selection; `trash_targets()` would then fall through
            // to the cursor row and destroy one item, possibly not one of the
            // five the dialog named. Purge has no inverse, so the subject has
            // to be the one that was on screen.
            ConfirmKind::Purge | ConfirmKind::EmptyTrash => {
                let items = self
                    .tab()
                    .trash
                    .as_ref()
                    .map(|view| view.items_for(&confirm.paths))
                    .unwrap_or_default();
                let whole = confirm.kind == ConfirmKind::EmptyTrash;
                self.trash_purge(items, whole, now);
                return;
            }
            // The whole bin, which is the system's: nothing on screen names
            // what is in it.
            ConfirmKind::EmptyBin => {
                self.empty_bin();
                return;
            }
        };
        self.track(id, slot, dirs);
    }

    /// `-`, `_`, `Ctrl+-`: link the yanked files into this directory.
    ///
    /// The clipboard is the source, as in yazi — `y` then `-` is the gesture,
    /// and linking "the selection" would mean linking files to themselves.
    fn link(&mut self, kind: Option<LinkKind>, now: Instant) {
        if self.clipboard.is_empty() {
            self.toasts.notice("Nothing copied to link", now);
            return;
        }
        let (cwd, paths) = (self.cwd(), self.clipboard.paths.clone());
        self.link_into(paths, cwd, kind, now);
    }

    /// The same, for a set of files and a directory that were both named by a
    /// drop rather than by the clipboard and the cursor (PLAN §7.1).
    fn link_into(
        &mut self,
        paths: Vec<PathBuf>,
        cwd: PathBuf,
        kind: Option<LinkKind>,
        now: Instant,
    ) {
        let mut made: Vec<PathBuf> = Vec::new();
        let mut failure = None;
        for target in &paths {
            let Some(name) = target.file_name() else {
                continue;
            };
            let link = cwd.join(name);
            // A symlink's record carries the text `symlink` wrote, which is
            // what `u` reads back to check it and `U` writes again — for a
            // relative link that is not the yanked path. A hard link's carries
            // the file it is a second name for, which `U` links again.
            let result = match kind {
                Some(kind) => df_core::ops::symlink(target, &link, kind).map(Some),
                None => df_core::ops::hardlink(target, &link).map(|()| None),
            };
            match result {
                Ok(text) => {
                    made.push(link.clone());
                    // One record per link: `OpRecord::Link` describes a single
                    // one, so `u` takes them back one at a time.
                    if let Ok(fingerprint) = Fingerprint::of(&link) {
                        self.journal.record(OpRecord::Link {
                            link,
                            original: text.is_none().then(|| target.clone()),
                            target: text,
                            fingerprint,
                        });
                    }
                }
                Err(e) => failure = Some(e.to_string()),
            }
        }
        match (made.len(), failure) {
            (0, Some(error)) => self.toasts.error(error, now),
            (n, _) => {
                self.toasts
                    .undo(format!("Linked {}", plural(n, "item", "items")), now);
                self.rescan(&cwd.clone(), now);
                // The links are what this made, so they are where the cursor
                // goes — when they were made where you are looking.
                self.land_on(&made);
            }
        }
    }

    /// `u` / `Ctrl+Shift+z`. Returns whether it took a step back, for the undo
    /// history's walk ([`App::history_submit`]).
    ///
    /// Synchronous: an undo is usually a rename back, and the one case that is
    /// not — deleting what a big copy created — is the price of the journal
    /// staying a plain `&mut` stack rather than something a worker can hold.
    /// (Noted as a deferral; moving it to the pool needs a shareable journal.)
    fn undo(&mut self, now: Instant) -> bool {
        if self.journal.is_empty() {
            self.toasts.notice("Nothing to undo", now);
            return false;
        }
        // A trash this program cannot take back — Windows' Recycle Bin keeps
        // no name to find the file by again (W4.8) — says where it can be,
        // rather than failing to find the file where it went.
        if let (Some(words), Some(OpRecord::Trash { .. } | OpRecord::Replace { .. })) = (
            crate::platform::trash::RESTORED_ELSEWHERE,
            self.journal.peek(),
        ) {
            self.toasts.notice(words, now);
            return false;
        }
        // Asked before the undo, because afterwards the record is gone and the
        // report only says which paths it touched, not what kind of touch.
        let restores = self.journal.peek().is_some_and(undo_restores);
        // What the undo does to a search's hits, read off the record before it
        // is gone. A rename taken back renames its rows back, in the order the
        // journal moves the files (its record order), the way they followed it
        // forward — a row re-read under the name it no longer has would simply
        // go. A trash taken back brings back the rows the trash took out.
        let back_again: Vec<(PathBuf, PathBuf)> = match self.journal.peek() {
            Some(OpRecord::Rename { moved }) => vec![(moved.to.clone(), moved.from.clone())],
            Some(OpRecord::Renames { moved }) => moved
                .iter()
                .map(|record| (record.to.clone(), record.from.clone()))
                .collect(),
            _ => Vec::new(),
        };
        let untrashed: Vec<PathBuf> = match self.journal.peek() {
            Some(OpRecord::Trash { items }) => {
                items.iter().map(|item| item.original.clone()).collect()
            }
            _ => Vec::new(),
        };
        match self.journal.undo(&TaskCtx::detached()) {
            Ok(report) => {
                // The refusal *and* the success are the user's words: df-core
                // writes these to be read, so they are shown verbatim.
                self.toasts.notice(report.description.clone(), now);
                // An `Ok` is the whole record undone: a move that stops part
                // way comes back as an error and a record of what is left.
                let hits = self.tab().hits.as_ref().map(|v| v.root().to_path_buf());
                if hits.is_some() {
                    let tab = self.tabs.active_mut();
                    tab.follow_hits(&back_again);
                    tab.restore_hits(&untrashed);
                }
                for dir in Self::affected(&report.touched, None) {
                    self.rescan(&dir, now);
                }
                self.refresh_all(now);
                // A mode put back may be the one the spot panel is showing —
                // the undo toast's chip can be pressed with the panel up.
                self.refresh_spot_mode();
                // In a search's hits the row that came back is named by its
                // path from the root, and it is the cursor's.
                if let (true, Some(root)) = (restores, hits) {
                    let back = report
                        .touched
                        .iter()
                        .map(|path| crate::hits::name_under(&root, path))
                        .find(|name| self.tab().cwd.dir.position_of(name).is_some());
                    if let Some(name) = back {
                        self.dir().cursor_to_name(&name);
                        self.attach_view();
                    }
                    return true;
                }
                // A rename taken back, or a trash restored, is a row coming
                // back — the old name, the file out of the trash — and the
                // cursor goes to it: the first of them that is in this
                // listing, aimed because the rescan above has not landed.
                let cwd = self.cwd();
                let back = report
                    .touched
                    .iter()
                    .filter(|path| path.parent() == Some(cwd.as_path()))
                    .find_map(|path| path.file_name())
                    .map(|name| name.to_string_lossy().into_owned());
                if let (true, Some(name)) = (restores, back) {
                    self.dir().aim_cursor(name);
                    self.attach_view();
                }
                true
            }
            Err(e) => {
                self.toasts.error(e.to_string(), now);
                false
            }
        }
    }

    /// `U`: do again what `u` last took back ([`Journal::redo`]). Returns
    /// whether it took a step forward — or, for a copy, started one — for the
    /// undo history's walk.
    ///
    /// Synchronous, as [`App::undo`] is and for its reason, except for a
    /// copy: that can take minutes, so the journal checks it and hands it
    /// back, and it runs as the job a paste is ([`App::spawn_redo_copy`]).
    fn redo(&mut self, now: Instant) -> bool {
        if !self.journal.can_redo() {
            self.toasts.notice("Nothing to redo", now);
            return false;
        }
        // Asked before the redo, for the reason `undo` asks: afterwards the
        // report says which paths it touched, not what kind of touch.
        let lands = self.journal.peek_redo().is_some_and(redo_lands);
        // What the redo does to a search's hits, read off the record as
        // `undo` reads it: a rename done again carries its rows forward, in
        // the order the journal moves the files, rather than leaving them to
        // be re-read under a name that has gone. A trash done again needs
        // nothing here: the re-read of its folder takes its rows out, as it
        // did the first time, and a `u` puts them back again.
        let forward: Vec<(PathBuf, PathBuf)> = match self.journal.peek_redo() {
            Some(OpRecord::Rename { moved }) => vec![(moved.from.clone(), moved.to.clone())],
            Some(OpRecord::Renames { moved }) => moved
                .iter()
                .map(|record| (record.from.clone(), record.to.clone()))
                .collect(),
            _ => Vec::new(),
        };
        match self.journal.redo(&TaskCtx::detached()) {
            Ok(Redo::Copy(copy)) => {
                self.spawn_redo_copy(copy);
                true
            }
            Ok(Redo::Done(report)) => {
                // An operation again, and one `u` takes back: the toast an
                // operation lands with, which says so.
                self.toasts.undo(report.description.clone(), now);
                let hits = self.tab().hits.as_ref().map(|v| v.root().to_path_buf());
                if hits.is_some() {
                    self.tabs.active_mut().follow_hits(&forward);
                }
                for dir in Self::affected(&report.touched, None) {
                    self.rescan(&dir, now);
                }
                self.refresh_all(now);
                // A mode set again may be the one the spot panel is showing,
                // as a mode put back may be (see `undo`).
                self.refresh_spot_mode();
                // In a search's hits the row a redo lands on is named by its
                // path from the root, and it is the cursor's.
                if let (true, Some(root)) = (lands, hits) {
                    let made = report
                        .touched
                        .iter()
                        .map(|path| crate::hits::name_under(&root, path))
                        .find(|name| self.tab().cwd.dir.position_of(name).is_some());
                    if let Some(name) = made {
                        self.dir().cursor_to_name(&name);
                        self.attach_view();
                    }
                    return true;
                }
                // What the redo made — the new name, the copy, the link — is
                // where the cursor goes, when it is in this listing: aimed,
                // because the rescan above has not landed.
                let cwd = self.cwd();
                let made = report
                    .touched
                    .iter()
                    .filter(|path| path.parent() == Some(cwd.as_path()))
                    .find_map(|path| path.file_name())
                    .map(|name| name.to_string_lossy().into_owned());
                if let (true, Some(name)) = (lands, made) {
                    self.dir().aim_cursor(name);
                    self.attach_view();
                }
                true
            }
            Err(e) => {
                self.toasts.error(e.to_string(), now);
                false
            }
        }
    }

    /// `U` on a copy: the plan the journal checked, run as the job a paste
    /// is — its row in the task panel, its progress and its cancel — with the
    /// cursor landing on what it made when that is in this listing. The
    /// journal holds the entry aside, with `u` and `U` waiting, until
    /// [`App::finish_op`] tells it what landed.
    fn spawn_redo_copy(&mut self, copy: RedoCopy) {
        let plan = copy.plan();
        let dirs = Self::affected(
            &plan.ready.iter().map(|i| i.src.clone()).collect::<Vec<_>>(),
            Some(&plan.dest_dir),
        );
        let focus = if plan.dest_dir == self.cwd() {
            plan.ready.iter().map(|item| item.dst.clone()).collect()
        } else {
            Vec::new()
        };
        let job = PasteJob::new(plan);
        let slot = job.outcome();
        let id = self.engine.spawn(job);
        self.ops.push(PendingOp {
            id,
            slot,
            dirs,
            focus,
            group: None,
            redo: Some(copy.description),
        });
    }

    /// The undo history card, which the same command closes again.
    fn toggle_history(&mut self) {
        // What another window or the launcher did since this one last looked.
        self.journal.refresh();
        self.undo_history = match self.undo_history.take() {
            Some(_) => None,
            None => Some(HistoryCard::new(&history::rows(&self.journal))),
        };
        self.sync_context();
    }

    /// How many rows the undo history lists: both stacks.
    fn history_len(&self) -> usize {
        self.journal.len() + self.journal.redo_len()
    }

    /// `Enter` on the undo history: `u` or `U`, one step at a time, until the
    /// row under the cursor is on the other side of the line — stopping at
    /// the first step refused, whose reason is the toast. The card stays up,
    /// drawn again from the journal as the walk left it.
    fn history_submit(&mut self, now: Instant) {
        let rows = history::rows(&self.journal);
        let Some(walk) = self
            .undo_history
            .as_ref()
            .and_then(|card| history::walk(&rows, card.cursor))
        else {
            return;
        };
        let (steps, forward) = match walk {
            history::Walk::Undo(steps) => (steps, false),
            history::Walk::Redo(steps) => (steps, true),
        };
        let mut taken = 0;
        while taken < steps {
            let stepped = if forward {
                self.redo(now)
            } else {
                self.undo(now)
            };
            if !stepped {
                break;
            }
            taken += 1;
            // A copy being redone runs as a job, and every step after it has
            // to wait for it to land: the walk stops here and says so.
            if self.journal.busy() {
                if taken < steps {
                    self.toasts.notice(
                        "A copy is being redone — the rest waits until it lands",
                        now,
                    );
                }
                return;
            }
        }
        // One step's own toast says what it did. Several say how many, since
        // the last one's sentence would read as the whole walk — and as a
        // notice, even forwards: the undo toast's `u` would take back one of
        // them, not the walk it would be sitting under.
        if taken == steps && steps > 1 {
            let verb = if forward { "Redid" } else { "Undid" };
            self.toasts.notice(
                format!("{verb} {}", plural(steps, "operation", "operations")),
                now,
            );
        }
    }

    // ── Opening (PLAN §6) ───────────────────────────────────────────────────

    /// `o` / `Enter`: the first opener rule that matches.
    fn open_hovered(&mut self, now: Instant) {
        let Some(entry) = self.tab().cwd.dir.cursor_entry().cloned() else {
            return;
        };
        // A directory is *entered*, not launched: `Enter` on a folder has meant
        // "go in" since before file managers had opener rules. The launchers a
        // directory does have (a Zed workspace, a terminal here) are on `O`.
        if entry.is_dir() {
            let path = entry.path.clone();
            self.navigate(path, now);
            return;
        }
        // **A picker never launches anything.** This is also where a
        // double-click and the menu's "Open" arrive, and in somebody else's
        // file dialog both mean "this one": the row that was opened, alone —
        // not the selection, which a double-click did not point at.
        if self.chooser.is_some() {
            self.pick_row(&entry.path, now);
            return;
        }
        // PLAN §7.6's download-on-open: a remote file has no local path for an
        // opener to take, so it is fetched first and the opener runs on the
        // temp file (which the session's ledger removes on quit).
        if let Some(at) = crate::remote::at_of(&entry.path) {
            self.open_remote(at, entry.name.clone(), now);
            return;
        }
        let choices = open::choices_for(&self.config, &entry);
        let Some(choice) = choices.first().cloned() else {
            self.toasts
                .notice(format!("No opener rule matches {}", entry.name), now);
            return;
        };
        self.launch(&choice, self.targets(), now);
    }

    /// `O` / `Shift+Enter`: the picker, anchored to the row it is about.
    fn open_picker(&mut self, now: Instant) {
        let Some(entry) = self.tab().cwd.dir.cursor_entry().cloned() else {
            return;
        };
        let choices = self.choices(&entry);
        if choices.is_empty() {
            self.toasts
                .notice(format!("No opener rule matches {}", entry.name), now);
            return;
        }
        let paths = self.targets();
        self.picker = Some(Picker::new(choices, paths, self.cursor_rect));
        self.sync_context();
    }

    /// The openers for `entry` as the picker and the menu offer them: every
    /// rule that matches, less "Extract all into one folder" unless the targets
    /// hold several archives to put into one.
    ///
    /// The one place both ask, so the menu's opener submenu and the `O` picker
    /// cannot disagree about which row is which.
    fn choices(&self, entry: &df_core::fs::Entry) -> Vec<open::Choice> {
        let choices = open::choices_for(&self.config, entry);
        if !choices
            .iter()
            .any(|choice| choice.builtin() == Some(open::MERGED_BUILTIN))
        {
            return choices;
        }
        let archives = self.archive_units(&self.targets()).units.len();
        open::for_archives(choices, archives)
    }

    /// Run one opener over `paths`, in the folder on screen.
    fn launch(&mut self, choice: &open::Choice, paths: Vec<PathBuf>, now: Instant) {
        let cwd = self.child_cwd();
        self.launch_in(choice, paths, cwd, now);
    }

    /// Run one opener over `paths`, with `cwd` as its working directory.
    fn launch_in(
        &mut self,
        choice: &open::Choice,
        paths: Vec<PathBuf>,
        cwd: PathBuf,
        now: Instant,
    ) {
        if let Some(builtin) = choice.builtin() {
            // The system's own "open" and "Open with" chooser, where the
            // platform has them to ask (Windows' opener table names them for
            // `open`, `run`, `font-viewer` and `open-with`). Where it has
            // none, the builtin is one delightfile does not know, as it
            // always was.
            if builtin == open::SHELL_OPEN_BUILTIN || builtin == open::SHELL_OPEN_WITH_BUILTIN {
                for path in &paths {
                    let opened = if builtin == open::SHELL_OPEN_BUILTIN {
                        open::shell_open(path.as_os_str())
                    } else {
                        open::shell_open_with(path.as_os_str())
                    };
                    match opened {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                            self.toasts.error(
                                format!("`builtin:{builtin}` is not something delightfile can do"),
                                now,
                            );
                            return;
                        }
                        Err(e) => {
                            self.toasts.error(format!("{}: {e}", choice.name), now);
                            return;
                        }
                    }
                }
                return;
            }
            // A font installed for this user, as Explorer's "Install" does
            // (Windows' table names it for a font's Enter, W4.43).
            if builtin == open::FONT_INSTALL_BUILTIN {
                if open::INSTALLS_FONTS {
                    self.install_fonts(paths);
                } else {
                    self.toasts.error(
                        format!("`builtin:{builtin}` is not something delightfile can do"),
                        now,
                    );
                }
                return;
            }
            // The print card over the files — the door the `print` command
            // goes through too, gates and all.
            if builtin == open::PRINT_BUILTIN {
                self.print_paths(paths, now);
                return;
            }
            // The shipped built-ins are the three extracts (PLAN §6's "fix the
            // yazi gap"), and they are the same verb `e` and `E` are — through
            // the same door and the same gates, so an opener cannot extract
            // somewhere a key would have refused to.
            match ExtractMode::of_builtin(builtin) {
                Some(mode) => {
                    if !self.refuse_where_we_are(Command::ArchiveExtractSubfolder, now) {
                        self.extract_paths(mode, paths, now);
                    }
                }
                None => self.toasts.error(
                    format!("`builtin:{builtin}` is not something delightfile can do"),
                    now,
                ),
            }
            return;
        }
        if choice.block {
            self.run_shell_in(
                open::Line::Opener,
                &choice.command.clone(),
                paths,
                true,
                cwd,
                now,
            );
            return;
        }
        let failed = self.launch_failure(&choice.description, &choice.command);
        let rows = self.rows_for(&paths);
        if let Err(e) = open::spawn_detached(&choice.command, &paths, &cwd, rows.as_deref(), failed)
        {
            self.toasts.error(format!("{}: {e}", choice.name), now);
        }
    }

    /// The file with the listing `paths` was opened from, for a viewer to walk:
    /// the files on screen as they are sorted, filtered and searched. `None`
    /// when what is opened is not one of them (a download, a folder's menu).
    fn rows_for(&self, paths: &[PathBuf]) -> Option<PathBuf> {
        let opened = paths.first()?;
        let rows: Vec<&Path> = self
            .tab()
            .cwd
            .dir
            .rows()
            .filter(|(entry, _)| !entry.is_dir())
            .map(|(entry, _)| entry.path.as_path())
            .collect();
        if !rows.contains(&opened.as_path()) {
            return None;
        }
        let file = open::rows_file();
        match open::write_rows(&rows, &file) {
            Ok(()) => Some(file),
            Err(e) => {
                log::warn!("no listing for the program opened: {e}");
                None
            }
        }
    }

    /// What a launch tells when its program ends badly: the toast's words, sent
    /// to [`App::poll_workers`] and the window woken to show them.
    fn launch_failure(&self, label: &str, command: &str) -> open::Failed {
        let failures = self.launch_failures.0.clone();
        let waker = self.waker.named("launch");
        let (label, command) = (label.to_string(), command.to_string());
        Box::new(move |code| {
            let _ = failures.send(open::failure_text(&label, &command, code));
            waker.wake();
        })
    }

    /// `Ctrl+t`, and "Open terminal here" in the folder menu, the app menu's
    /// Go list and a folder row's menu: the `terminal-here` opener, handed
    /// `dir`, and run exactly as `o` runs an opener on a file.
    ///
    /// The opener is looked up by name rather than through the rules, because
    /// the verb is about a folder you are *in*, not a row a rule matched — the
    /// lookup the folder menu was missing. The gate has already turned away
    /// the places that are not folders on this disk
    /// (`"Terminals open on local folders"`).
    ///
    /// Started *in* `dir` as well as handed it: a row's folder is not the
    /// folder on screen, and an opener that trusts `$PWD` rather than `$1` has
    /// to land in the same place. A `dir` that has gone since it was drawn
    /// falls back to where a child would otherwise start
    /// ([`spawnable_cwd`]), and the opener says what it makes of its `$1`.
    fn terminal_in(&mut self, dir: PathBuf, now: Instant) {
        let cwd = spawnable_cwd(&dir, &self.child_cwd());
        match open::named(&self.config, open::TERMINAL_OPENER) {
            Some(choice) => self.launch_in(&choice, vec![dir], cwd, now),
            None => self.toasts.notice(
                format!(
                    "No terminal found. Set $TERMINAL, or [opener.{}] in delightfile.toml",
                    open::TERMINAL_OPENER
                ),
                now,
            ),
        }
    }

    /// `;` and `:`, and the blocking openers.
    ///
    /// A blocking command runs **on the pool**, not here: `:` means "wait for
    /// it", and waiting on the UI thread would freeze the window until it
    /// exited. Streaming its output into a panel is deferred; the exit status
    /// comes back as a toast.
    fn run_shell(&mut self, snippet: &str, paths: Vec<PathBuf>, block: bool, now: Instant) {
        let cwd = self.child_cwd();
        self.run_shell_in(open::Line::Typed, snippet, paths, block, cwd, now);
    }

    /// [`App::run_shell`] with its working directory named, for a typed line
    /// or a blocking opener (`line`).
    fn run_shell_in(
        &mut self,
        line: open::Line,
        snippet: &str,
        paths: Vec<PathBuf>,
        block: bool,
        cwd: PathBuf,
        now: Instant,
    ) {
        if !block {
            let failed = self.launch_failure(&open::short(snippet), snippet);
            match open::spawn(line, snippet, &paths, &cwd, failed) {
                Ok(()) => self
                    .toasts
                    .notice(format!("{} — started", open::short(snippet)), now),
                Err(e) => self.toasts.error(format!("{e}"), now),
            }
            return;
        }
        let slot: Outcome = Arc::new(std::sync::Mutex::new(None));
        let sink = Arc::clone(&slot);
        let snippet = snippet.to_string();
        let label = open::short(&snippet);
        let dirs = vec![cwd.clone()];
        let job = FnJob::new(
            format!("Shell: {label}"),
            Lane::Micro,
            move |_ctx: &TaskCtx| {
                let result = open::run(line, &snippet, &paths, &cwd);
                let outcome = match result {
                    // A non-zero exit is *reported*, not treated as a failed
                    // task: the command ran, and "exit 1" is its answer. Only a
                    // command that could not be started at all is an error.
                    Ok(code) => df_core::ops::OpOutcome {
                        message: open::exit_text(&snippet, code),
                        ..Default::default()
                    },
                    Err(e) => df_core::ops::OpOutcome {
                        message: format!("{}: {e}", open::short(&snippet)),
                        errors: vec![(cwd.clone(), e.to_string())],
                        ..Default::default()
                    },
                };
                match sink.lock() {
                    Ok(mut guard) => *guard = Some(outcome),
                    Err(poisoned) => *poisoned.into_inner() = Some(outcome),
                }
                Ok(())
            },
        );
        let id = self.engine.spawn(job);
        self.track(id, slot, dirs);
    }

    // ── Commands ────────────────────────────────────────────────────────────

    /// A key went down: queue it for [`App::route_keys`] as both of the
    /// things it can be, read with the modifiers held now. Whether there was
    /// anything to queue — a frame is owed for it.
    ///
    /// Key repeat is kept: holding `↓` has to scroll, and the keymap treats a
    /// repeat exactly as a press.
    fn key_down(&mut self, stroke: &crate::keys::Stroke) -> bool {
        let chord = crate::keys::chord(stroke, self.modifiers);
        let text = crate::keys::text(stroke);
        if chord.is_none() && text.is_none() {
            return false;
        }
        self.pending_keys.push(Typed::Key(Press {
            repeat: stroke.repeat,
            chord,
            text,
        }));
        true
    }

    /// Turn queued keystrokes into commands and run them.
    ///
    /// `page` is how many rows are on screen, which is what `Ctrl+f` and
    /// `Ctrl+d` are measured in — hence keys being routed mid-frame, once the
    /// panes have been laid out.
    fn route_keys(&mut self, page: usize, now: Instant) {
        // Nothing queued is the ordinary case — most frames are here for an
        // animation, not for a keystroke — and everything below, the cursor
        // mark included, is work only a keystroke can make interesting.
        if self.pending_keys.is_empty() {
            return;
        }
        // Where the keyboard's cursor was before this batch, so the parking
        // rule can be asked the one question it cares about: did a *key* move
        // it? (See [`crate::hover::Parking`].) Read either side of the loop
        // rather than from each command, because the commands that move the
        // cursor are legion — the arrows, the pages, `gg`/`G`, `n`/`N`, a jump,
        // a filter that resorts under it — and a rule that has to be remembered
        // at thirty call sites is a rule that will be forgotten at one of them.
        let cursor_before = self.cursor_mark();

        for typed in std::mem::take(&mut self.pending_keys) {
            // An input method's commit (winit's `Ime::Commit`, queued by
            // [`App::ime`]) is text, never a key: it goes into the field with
            // the keyboard whole, one character or ten, and runs nothing.
            let press = match typed {
                Typed::Commit(text) => {
                    self.key_repeat = false;
                    self.field_text(&text);
                    continue;
                }
                Typed::Key(press) => press,
            };
            self.key_repeat = press.repeat;
            // A key's own text can be more than one character too: the end of
            // an xkb compose sequence, or a dead key followed by a letter it
            // does not combine with, arrives on the key event's text as a
            // whole string with no chord behind it. An input method's text
            // never comes this way: it arrives on winit's `Ime` events, above.
            // The first character of such a string is not what was typed, so
            // it goes into the field with the keyboard whole, through the
            // door [`df_core::input::InputBuffer::insert_text`] exists to be.
            if press.chord.is_none() && self.text_field().is_some() {
                if let Some(text) = press.text.as_deref().filter(|t| t.chars().count() > 1) {
                    self.field_text(text);
                    continue;
                }
            }
            // The chord is the binding; the text is the fallback for a key the
            // chord table cannot name — a composed character, a layout's own
            // letter — which still has to be typeable into a prompt.
            let chord = press.chord.or_else(|| {
                press
                    .text
                    .as_deref()
                    .and_then(|text| text.chars().next())
                    .and_then(Chord::from_char)
            });
            let Some(chord) = chord else {
                // `é` has no chord to its name, and is a letter all the same.
                if let Some(text) = press.text.as_deref() {
                    self.type_to_name(text, now);
                }
                continue;
            };
            self.route_chord(chord, page, now);
        }

        // **The keyboard moved the cursor, so the mouse's highlight stands
        // down.** No frame is asked for here and none is needed: this runs
        // inside the frame the keystroke itself brought, [`App::frame`] feeds
        // the row `None` later in that same frame, and a fade on its way down
        // is what
        // `Hovers::animating` asks for frames *for* — so the fade plays out of
        // the repaint discipline already in place rather than out of a second
        // one written beside it.
        if self.cursor_mark() != cursor_before {
            self.row_hover.park();
        }
    }

    /// One keystroke, to whichever surface has the keyboard.
    ///
    /// Where every key goes, and where a click on a row of the which-key card
    /// goes too: that click is the row's key pressed into the chord in hand,
    /// so it has to meet exactly the surface, the context and the chord state
    /// the key would have met.
    fn route_chord(&mut self, chord: Chord, page: usize, now: Instant) {
        // The context menu is the nearest surface to the user and takes the
        // keyboard whole, above even a modal card — it is the most recent
        // thing they asked for. See [`App::menu_key`] for why its keys are
        // matched literally.
        if self.menu.as_ref().is_some_and(Menu::live) {
            self.menu_key(chord, page, now);
            return;
        }
        // The help sheet is a modal surface like any other, and it is matched
        // against its own context **alone** — see [`App::help_key`] for what
        // that buys and what it costs.
        if self.help.is_some()
            && !self.overlay_open()
            && self.prompt.as_ref().is_none_or(|p| p.kind.is_help())
        {
            self.help_key(chord, now);
            return;
        }
        // A prompt swallows every key: df-core's editor decides what each one
        // means, including which ones are text (PLAN §4.2).
        if self.prompt.is_some() {
            self.prompt_key(chord, now);
            return;
        }
        // A modal surface is matched against its own context **alone**.
        // Merely pushing `Confirm` onto the browser's stack would leave `Files`
        // reachable underneath it, and a `d` typed into a delete confirmation
        // would queue a second trash. A dialog that is asking "are you sure"
        // must not also be a file manager.
        if self.overlay_open() {
            self.overlay_key(chord, page, now);
            return;
        }
        // The `when` predicate, rebuilt from the one thing left that decides
        // it: whether the cursor is on something playable (PLAN §2.1 took the
        // pane-focus half away). Recomputed per keystroke rather than per
        // frame, because a keystroke can move the cursor onto a clip and the
        // *next* keystroke in the same frame has to see that.
        if self.walking() {
            self.walk_key(chord, page, now);
            return;
        }
        if let Some(typed) = chord.typed() {
            if self.type_to_name(typed.encode_utf8(&mut [0; 4]), now) {
                return;
            }
        }
        let flags = WhenFlags {
            media_hovered: self.media_hovered(),
        };
        match self
            .keymap
            .dispatch(&mut self.keys, &self.context, flags, chord, now)
        {
            Dispatch::Match(command) => self.run(command, page, now),
            // The chord is held: remember what could finish it, in df-core's
            // declaration order (PLAN §4), for the card to draw once it is
            // due. Nothing is shown yet — that is [`WhichKey`]'s decision.
            Dispatch::Pending { continuations, .. } => {
                self.which_rows = continuations.iter().map(crate::whichkey::Row::of).collect();
                self.which.rows_changed();
            }
            Dispatch::NoMatch => log::trace!("unbound: {}", chord.label()),
        }
    }

    /// Where the keyboard's cursor is, as one comparable value: which tab,
    /// which directory, which row.
    ///
    /// The directory is part of it because entering one moves the cursor
    /// without moving its *index* — row 0 of the folder you just opened is a
    /// different row from row 0 of the folder you opened it from, and the
    /// mouse's highlight is no more about the new listing than it was about
    /// the cursor's old row.
    fn cursor_mark(&self) -> (usize, PathBuf, usize) {
        let tab = self.tab();
        (
            self.tabs.active_index(),
            tab.cwd.path().to_path_buf(),
            tab.cwd.dir.cursor(),
        )
    }

    // ── Carrying files from several directories (PLAN §7.1) ─────────────────

    /// `b`: add the selection — or the row under the cursor — to the
    /// clipboard, or take it back out. [`Clipboard::toggle`] holds the rule:
    /// the whole batch goes one way, and the verb already there is kept.
    ///
    /// The selection is spent for the reason `y` spends it
    /// ([`App::set_clipboard`]): it has said what to carry.
    fn toggle_yank(&mut self, now: Instant) {
        // Read before the selection is put down: whether the targets were the
        // cursor's row is what decides the advance below.
        let one_row = self.tab().cwd.dir.selected_count() == 0;
        let paths = self.targets();
        if paths.is_empty() {
            self.toasts.notice("Nothing to copy", now);
            return;
        }
        self.spend_selection();
        let was_empty = self.clipboard.is_empty();
        let toggled = self.clipboard.toggle(&paths);
        self.clamp_tray();
        // Each outcome in the words of the key it amounts to: a `b` into an
        // empty clipboard is a `y`, and one that takes out the last of it is
        // an `X`. Only the two in between have anything of their own to say,
        // and what they say is the running total.
        let all = self.clipboard.len();
        let message = if toggled.removed > 0 && all == 0 {
            "Clipboard cleared".to_string()
        } else if toggled.removed > 0 {
            format!(
                "Took {} out · {} in all",
                grouped(toggled.removed as u64),
                grouped(all as u64)
            )
        } else if was_empty {
            format!("Copied {}", plural(toggled.added, "item", "items"))
        } else {
            format!(
                "Added {} · {} in all",
                grouped(toggled.added as u64),
                grouped(all as u64)
            )
        };
        self.toasts.notice(message, now);
        self.mirror_clipboard(now);
        // Advance the cursor like `Space` does: `b b b` down a listing is the
        // gesture, and stopping to move the cursor between each would make it
        // six keystrokes instead of three.
        if one_row {
            self.dir().move_cursor(1);
        }
    }

    /// `B`, the palette's "Show what is yanked", and a click on the yank chip:
    /// the tray, out or away.
    fn toggle_tray(&mut self, now: Instant) {
        if self.clipboard.is_empty() {
            self.toasts.notice("Nothing copied yet", now);
            return;
        }
        self.tray_open = !self.tray_open;
        if self.tray_open {
            self.prune_tray(now);
        }
    }

    /// Drop carried paths that are gone, and say how many. Called when the
    /// tray opens: that is the moment the list is about to be read, and so the
    /// moment it has to be true ([`crate::tray::prune`]).
    fn prune_tray(&mut self, now: Instant) {
        let gone = crate::tray::prune(&mut self.clipboard);
        self.clamp_tray();
        if gone > 0 {
            self.toasts.notice(
                format!("{} no longer there", plural(gone, "file is", "files are")),
                now,
            );
        }
    }

    /// Keep the tray's scroll inside the list it is about, and close it when
    /// there is nothing left to show.
    ///
    /// Called by everything here that changes the clipboard, and by
    /// [`App::sync_yank`] every frame for the ones elsewhere — a paste that
    /// spends a cut empties the clipboard from the task code, and the tray has
    /// to close then too.
    fn clamp_tray(&mut self) {
        let len = self.clipboard.len();
        if len == 0 {
            self.tray_open = false;
            self.tray_first = 0;
            self.tray_carry = 0.0;
            return;
        }
        // A row of the list, and no more than that: how many rows the card
        // shows is the window's to say, and the frame brings the scroll back
        // to the last windowful of those before the card is measured.
        self.tray_first = self.tray_first.min(len - 1);
    }

    /// A click on a tray row: go to the file, wherever it is.
    ///
    /// What is carried is, as a rule, somewhere other than here — that is why
    /// it had to be carried — so a row is a *link*: the pane navigates to the
    /// directory and the cursor lands on the file.
    fn reveal(&mut self, path: &Path, now: Instant) {
        let Some(parent) = path.parent().map(Path::to_path_buf) else {
            return;
        };
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            return;
        };
        if parent != self.cwd() {
            self.navigate(parent.clone(), now);
        }
        // The scan may not have landed yet, so this is the same aim
        // `delightfile <file>` uses — it puts the cursor on the row now if the
        // row is here, and on the batch that brings it if it is not.
        self.tabs.active_mut().cwd.dir.aim_cursor(name);
        self.attach_view();
    }

    /// Go to a directory a jump overlay named.
    ///
    /// A directory that has gone away says so rather than leaving you looking
    /// at the old one wondering whether the key worked — zoxide's database and
    /// a tab's history both outlive the directories in them.
    fn jump_to(&mut self, path: PathBuf, now: Instant) {
        // A server or the trash is not a directory on this disk for
        // `is_dir` to find, and `navigate` is where those are routed — the
        // `sftp://` rows `g space` lists arrive here.
        if crate::remote::is_remote(&path) || path == Path::new(crate::trashview::URL) {
            self.navigate(path, now);
            return;
        }
        if !path.is_dir() {
            self.toasts
                .error(format!("{} is not there any more", path.display()), now);
            return;
        }
        self.navigate(path, now);
    }

    // ── The search panel: `s` / `S` (PLAN §7.2) ─────────────────────────────

    /// `s` and `S`. Opens empty: the first keystroke arms the debounce and the
    /// process starts 150 ms later.
    fn open_search(&mut self, mode: search::Mode) {
        let notify: df_core::fs::Notifier = {
            let waker = self.waker.named("search");
            Arc::new(move || waker.wake())
        };
        self.search = Some(Search::new(
            mode,
            self.tab().cwd.path().to_path_buf(),
            self.mgr.show_hidden,
            notify,
        ));
        self.sync_context();
    }

    /// `Alt+Enter` on a result: go to the file's directory, put the cursor on
    /// it, and close.
    ///
    /// Not "open it" — a file manager's answer to "I found it" is to *be
    /// there*, with the file under the cursor and every key that acts on a file
    /// pointed at it. `Enter` again opens it, which is one more keystroke and
    /// the one you would have pressed anyway. (`Enter` in the panel is the
    /// bigger answer now: every hit, as the listing — [`App::commit_search`].)
    fn search_submit(&mut self, now: Instant) {
        let Some(hit) = self.search.as_ref().and_then(Search::chosen) else {
            return;
        };
        let path = hit.path.clone();
        self.search = None;
        self.sync_context();
        self.go_to_file(&path, now);
    }

    /// The file at `path`, in its own folder, under the cursor: the panel's
    /// `Alt+Enter`, and the listing's.
    fn go_to_file(&mut self, path: &Path, now: Instant) {
        let name = file_name(path);
        let Some(dir) = path.parent().map(Path::to_path_buf) else {
            return;
        };
        // Out of a search's hits, whose path is the root: a hit at the top of
        // the tree is in the root folder, which is the same path as the
        // listing and still not the same place. Leaving is the way there.
        if self.tab().hits.is_some() {
            self.navigate(dir, now);
            self.tabs.active_mut().cwd.dir.aim_cursor(name);
            self.attach_view();
            return;
        }
        if dir != self.tab().cwd.path() {
            self.navigate(dir, now);
            // The scan is asynchronous, so the cursor cannot land yet — the
            // same problem `delightfile <file>` has on the command line, and
            // the same answer.
            self.tabs.active_mut().cwd.dir.aim_cursor(name);
            self.attach_view();
        } else if !self.dir().cursor_to_name(&name) {
            self.toasts
                .error(format!("{name} is not in this folder any more"), now);
        }
    }

    /// `Alt+Enter` in the list: the hovered hit's own folder. Only a search's
    /// hits are anywhere but the folder on screen.
    fn reveal_hovered(&mut self, now: Instant) {
        let path = self
            .tab()
            .hits
            .as_ref()
            .and(self.tab().cwd.dir.cursor_entry())
            .map(|entry| entry.path.clone());
        match path {
            Some(path) => self.go_to_file(&path, now),
            None => self.toasts.notice("Already in its folder", now),
        }
    }

    /// `Enter` in the panel: every hit, as this tab's listing, with the cursor
    /// on the one that was highlighted (PLAN §7.2, [`crate::hits`]).
    ///
    /// The search goes with the rows, still running if it is: the walk does
    /// not have to finish before the list is the pane. An empty field in
    /// names mode lists everything under the root; an empty one in contents
    /// mode has asked nothing, and the panel stays.
    fn commit_search(&mut self, now: Instant) {
        let Some(mut search) = self.search.take() else {
            return;
        };
        if search.mode == search::Mode::Content && search.query().is_empty() {
            self.search = Some(search);
            self.toasts.notice("Type a pattern to search for", now);
            return;
        }
        search.commit();
        if let Some(message) = search.take_notice() {
            self.toasts.error(message, now);
        }
        // Nothing to list, and nothing still coming: the panel says so
        // already, and a pane of no rows would be one more `←` to get back.
        if search.error.is_some() || (search.hits.is_empty() && !search.searching()) {
            if search.error.is_none() {
                self.toasts.notice("Nothing found to list", now);
            }
            self.search = Some(search);
            return;
        }
        let on = search.chosen().map(|hit| hit.relative.clone());
        // Where `←` goes back to: the root folder's own row — kept from the
        // hits this replaces when the search was refined from a listing.
        let origin = match &self.tab().hits {
            Some(view) => view.origin.clone(),
            None => self
                .tab()
                .cwd
                .dir
                .cursor_entry()
                .map(|entry| entry.name.clone()),
        };
        let view = crate::hits::View::new(search, origin);
        // "What's big" is about one folder's children, and the hits are not
        // them: the mode ends here as it ends on any other way out of the
        // folder it was measuring.
        if self.usage.is_some() {
            self.leave_usage(now);
        }
        let (mgr, sort) = (self.mgr.clone(), self.sort());
        self.tabs
            .active_mut()
            .show_hits(view, on, &mgr, sort, &self.scanner, now);
        self.visual = None;
        self.close_player();
        self.attach_view();
        self.sync_context();
        self.rewatch();
    }

    /// `←` and `Esc`'s last rung in a search's hits: back to the root folder,
    /// the cursor on the row it was on.
    fn leave_hits(&mut self, now: Instant) {
        let (mgr, sort) = (self.mgr.clone(), self.sort());
        if self
            .tabs
            .active_mut()
            .leave_hits(&mgr, sort, &self.scanner, now)
        {
            self.visual = None;
            self.rewatch();
        }
    }

    /// `s`/`S` in a search's hits, and a click on the breadcrumb's chip: the
    /// panel again, with the query in the field and the same root, to be
    /// refined — `Enter` lists the new answer in place of this one.
    ///
    /// The key says which tool (`None` is the chip's, which keeps the one the
    /// hits came from). The hits already found are the panel's list until the
    /// query runs again, a debounce later — the stale list is a better answer
    /// than an empty one for the moment it survives (`delightful-ui` §8).
    fn reopen_search(&mut self, mode: Option<search::Mode>, now: Instant) {
        let Some(view) = &self.tab().hits else {
            if let Some(mode) = mode {
                self.open_search(mode);
            }
            return;
        };
        let mode = mode.unwrap_or(view.mode());
        let query = view.query().to_string();
        let stale = (mode == view.mode()).then(|| view.search.hits.clone());
        let on = self
            .tab()
            .cwd
            .dir
            .cursor_entry()
            .map(|entry| entry.name.clone());
        self.open_search(mode);
        if let Some(search) = &mut self.search {
            if let Some(hits) = stale {
                search.hits = hits;
                if let Some(at) =
                    on.and_then(|on| search.hits.iter().position(|h| h.relative == on))
                {
                    search.set_cursor(at);
                }
            }
            search.seed(&query, now);
        }
    }

    // ── The grid and the rest of the view-scale ladder, per tab (PLAN §2) ───

    /// How the active tab draws its directory: the grid when its step is the
    /// top of the ladder, the list otherwise.
    fn view_of(&self) -> View {
        if self.tab().scale.is_grid() {
            View::Grid
        } else {
            View::List
        }
    }

    fn is_grid(&self) -> bool {
        self.view_of() == View::Grid
    }

    /// Where the active tab sits on PLAN §4.1's view-scale ladder.
    ///
    /// The tab's, not the directory's: the step goes where the tab goes, a
    /// new tab starts at `[mgr] view_scale`, and nothing is read from or
    /// written to the state file (see [`Tab::scale`]).
    fn scale_of(&self) -> ViewScale {
        self.tab().scale
    }

    /// Put the active tab at `next` on the ladder.
    ///
    /// The one door every change of step goes through — `-`/`=`, `Ctrl+g`,
    /// and anything else that names a step outright — so the two things that
    /// have to move with it cannot be forgotten by a new caller. A list step
    /// is also the step `Ctrl+g` comes back to out of the grid. And crossing
    /// into or out of the grid changes what the scroll position is *counted
    /// in* — list rows one side, rows of tiles the other — so the view jumps
    /// rather than slides: animating a number from one unit to the other would
    /// draw a travel that means nothing, and the scrolloff rule puts it where
    /// the cursor says, this frame. A step within the list keeps its place;
    /// the rows only got taller.
    ///
    /// Says nothing: what a change is called depends on how it was asked for,
    /// so the toast is the caller's.
    fn set_scale(&mut self, next: ViewScale, now: Instant) {
        let tab = self.tabs.active_mut();
        if tab.scale.is_grid() != next.is_grid() {
            tab.cwd.set_first_over(0, Duration::ZERO, now);
        }
        tab.scale = next;
        if !next.is_grid() {
            tab.list_scale = next;
        }
    }

    /// `-` and `=`: one step down or up the ladder (PLAN §4.1).
    ///
    /// A step that would fall off either end does nothing at all — no change,
    /// no toast. A key that reports "Compact" every time you press it at the
    /// bottom is a key claiming to have done something it did not.
    fn step_scale(&mut self, larger: bool, now: Instant) {
        let at = self.scale_of();
        let Some(next) = (if larger { at.larger() } else { at.smaller() }) else {
            return;
        };
        self.set_scale(next, now);
        self.toasts.notice(Self::scale_notice(next), now);
    }

    /// The app menu's View radios: straight to `next` on the ladder rather than
    /// a step along it (PLAN §4.1).
    ///
    /// [`App::step_scale`]'s path with the destination given instead of found:
    /// the same tab record, the same jump when the move crosses into or out of
    /// the grid, and the same silence when there is nowhere to go — picking the
    /// step you are already at changes nothing and says nothing.
    fn set_scale_step(&mut self, next: ViewScale, now: Instant) {
        if self.scale_of() == next {
            return;
        }
        self.set_scale(next, now);
        self.toasts.notice(Self::scale_notice(next), now);
    }

    /// Where this tab is on the ladder: what the View radios tick.
    fn scale_here(&self) -> ViewScale {
        self.scale_of()
    }

    /// The one line a step of the ladder says for itself.
    ///
    /// The two ends of the ladder are named for what they *are* rather than for
    /// the direction you arrived from — "Grid view" is the same sentence
    /// whether `=` or `Ctrl+g` got you there, because it is the same place.
    fn scale_notice(scale: ViewScale) -> &'static str {
        match scale {
            ViewScale::Compact => "Compact rows",
            ViewScale::Comfortable => "Comfortable rows",
            ViewScale::Roomy => "Roomy rows",
            ViewScale::Grid => "Grid view",
        }
    }

    /// `Ctrl+g`: flip the active tab between the grid and the list step it
    /// was last at — the jump a toggle is good for and a ladder is not.
    fn toggle_view(&mut self, now: Instant) {
        let next = match self.view_of() {
            View::Grid => self.tab().list_scale,
            View::List => ViewScale::Grid,
        };
        self.set_scale(next, now);
        self.toasts.notice(
            match next {
                ViewScale::Grid => "Grid view",
                _ => "List view",
            },
            now,
        );
    }

    /// The state file has something new in it. Arms the write.
    ///
    /// PLAN §2's contract: df-core's store knows *what* changed and this side
    /// owns *when* it is written. A write per keystroke would be an fsync per
    /// `,` chord; a write only at quit would lose everything to a crash. The
    /// debounce is the middle, and it is one scheduled wake-up rather than a
    /// poll.
    ///
    /// The pins are what the app writes to the store now ([`places`]); the
    /// view scale was, until it moved to the tab (2026-09-23). The store's
    /// sort, linemode and hidden-file overrides have setters and no caller
    /// yet, and whichever calls them next comes through here, so its write
    /// goes through the debounce rather than around it.
    fn state_changed(&mut self, now: Instant) {
        self.state_due.touch(self.state.is_dirty(), now);
    }

    /// Write the state file if its debounce has expired.
    fn tick_state(&mut self, now: Instant) {
        if self.state_due.ready(now) {
            self.flush_state();
        }
    }

    /// Write the state file now — the quit path, where there is no later.
    fn flush_state(&mut self) {
        self.state_due.disarm();
        if let Err(e) = self.state.flush() {
            // A state file that will not write costs some per-directory
            // preferences and nothing else, so it is a log line rather than a
            // toast in the user's face on the way out.
            log::warn!("could not write the state file: {e}");
        }
    }

    /// Where the items the list pane will draw are, keyed by path.
    ///
    /// The FLIP's participants, and therefore where the cap on them lives: the
    /// visible window plus [`FLIP_MARGIN`] rows either side, so a re-sort
    /// animates the rows a person can see and the ones just off the edge that
    /// are about to travel into view — and never the ten thousand it cannot.
    fn pane_layout(
        &self,
        content: egui::Rect,
        metrics: Option<&grid::Metrics>,
        scroll_rows: f32,
    ) -> Snapshot {
        let dir = &self.tab().cwd.dir;
        let columns = metrics.map(|m| m.columns).unwrap_or(1);
        let visible =
            crate::viewport::visible_rows(content.height(), grid::pane_step(metrics, self.scale));
        let first_row = scroll_rows.floor().max(0.0) as usize;
        let from = first_row.saturating_sub(FLIP_MARGIN) * columns;
        // `visible + 1` for the row half on screen at the bottom.
        let to = ((first_row + visible + 1 + FLIP_MARGIN) * columns).min(dir.len());
        (from..to)
            .filter_map(|index| {
                let entry = dir.row(index)?;
                Some((
                    entry.path.clone(),
                    grid::pane_rect(content, metrics, scroll_rows, index, self.scale),
                ))
            })
            .collect()
    }

    /// The tiles worth a thumbnail this frame, nearest first.
    ///
    /// None on a phone or a camera: a thumbnail there is a whole photo read
    /// over MTP or PTP, one at a time, for every tile on screen and the row
    /// past it, while the grid is being scrolled — the link would be busy for
    /// minutes with pictures nobody asked to see. The tiles keep their icons
    /// ([`df_core::du::on_device`]).
    fn tile_wants(
        &self,
        content: egui::Rect,
        metrics: &grid::Metrics,
        scroll_rows: f32,
    ) -> Vec<grid::Want> {
        if df_core::du::on_device(self.tab().cwd.path(), &self.gvfs) {
            return Vec::new();
        }
        let dir = &self.tab().cwd.dir;
        let window = grid::wanted(
            dir.len(),
            metrics.columns,
            scroll_rows.floor().max(0.0) as usize,
            metrics.visible_rows(content.height()),
        );
        window
            .filter_map(|index| {
                let entry = dir.row(index)?;
                let kind = df_core::preview::kind_for(entry, entry.mime);
                Some(grid::Want {
                    path: entry.path.clone(),
                    source: match kind {
                        PreviewKind::Image => grid::Source::Still,
                        PreviewKind::Video => grid::Source::Slow(grid::Slow::Video),
                        PreviewKind::Pdf => grid::Source::Slow(grid::Slow::Pdf),
                        _ => grid::Source::Nothing,
                    },
                })
            })
            .collect()
    }

    /// The grid's thumbnail workers, started on first use.
    fn thumbs(&mut self) -> &mut Thumbs {
        if self.thumbs.is_none() {
            let waker = self.waker.named("thumbs");
            let notify: df_core::fs::Notifier = Arc::new(move || waker.wake());
            self.thumbs = Some(Thumbs::start(notify));
        }
        // Just assigned above when it was `None`.
        self.thumbs.as_mut().expect("the pool was just started")
    }

    // ── The spot panel (PLAN §6) ────────────────────────────────────────────

    /// `Tab`: the card about the hovered file, which the same key closes again.
    fn toggle_spot(&mut self) {
        if self.spot.is_some() {
            self.spot = None;
            self.sync_context();
            return;
        }
        let Some(entry) = self.tab().cwd.dir.cursor_entry() else {
            // An empty directory has nothing to spot, and a card about nothing
            // is worse than no card.
            return;
        };
        self.spot = Some(Spot::new(self.spot_facts(entry)));
        self.sync_context();
    }

    /// `←`/`→` in the panel: move the list's cursor and let the card follow.
    ///
    /// The **list** cursor moves, not just the card's subject — closing the
    /// panel must leave you where the panel left you, or the swipe was a lie
    /// about where you are.
    fn swipe_spot(&mut self, delta: isize) {
        if self.spot.is_none() {
            return;
        }
        self.dir().move_cursor(delta);
        let facts = self
            .tab()
            .cwd
            .dir
            .cursor_entry()
            .map(|entry| self.spot_facts(entry));
        if let (Some(spot), Some(facts)) = (&mut self.spot, facts) {
            spot.swipe(facts);
        }
    }

    /// Everything the card knows, from what is already in hand.
    ///
    /// The **sniff** is the one blocking read here: 8 KiB off the front of the
    /// file, on a key press, and it is the same 8 KiB the preview worker read
    /// for this file a moment ago. It is done inline rather than on a worker
    /// because a mime that appears a frame later would make the card reflow
    /// under the pointer (`delightful-ui` §8), and because the alternative —
    /// showing the extension's guess and then correcting it — is the panel
    /// contradicting itself.
    fn spot_facts(&self, entry: &df_core::fs::Entry) -> spot::Facts {
        let mut facts = spot::Facts::from_entry(entry);
        if !entry.is_dir() {
            if let Ok(mime) = df_core::preview::sniff_file(&entry.path, entry.mime) {
                facts.mime = mime.to_string();
            }
        }
        // What ffmpeg already said about this file, if the cursor has been on
        // it. Never a fresh probe: the card is not a reason to open a codec.
        facts.media = self
            .probes
            .iter()
            .find(|(path, _)| *path == entry.path)
            .and_then(|(_, info)| info.as_ref())
            .map(|info| spot::MediaFacts {
                width: info.width,
                height: info.height,
                duration_us: info.duration_us,
                video_codec: info.video_codec.clone(),
                audio_codec: info.audio_codec.clone(),
                sample_rate: info.sample_rate,
            });
        facts
    }

    /// Keep the card's asynchronous halves up to date: git, and the hasher.
    ///
    /// Called once a frame while the panel is open. Both are cheap when there
    /// is nothing new — `Git::ensure` reads a memoised map and `Spot::poll`
    /// compares one enum — so an open panel over a settled file asks for no
    /// frames at all (PLAN §1).
    fn sync_spot(&mut self) -> bool {
        if self.spot.is_none() {
            return false;
        }
        let path = self.spot.as_ref().map(|s| s.facts.path.clone());
        // The card asks about one path, so unlike the rows it may start the
        // worker for a directory the list pane never needed one in: opening the
        // panel is an explicit question about *this* file.
        let git = path.as_deref().and_then(|path| {
            let git = self.git();
            git_line(git, path)
        });
        // The same lookup, asked as a yes/no: the card's "Visibility" row is
        // about why the *list* draws this row dim, which is a different
        // question from what the branch is called.
        let ignored = path.as_deref().is_some_and(|path| {
            self.git()
                .ensure(path)
                .and_then(|status| status.status_for(path))
                == Some(df_core::git::FileStatus::Ignored)
        });
        let Some(spot) = &mut self.spot else {
            return false;
        };
        let mut changed = spot.poll();
        if spot.facts.git != git || spot.facts.ignored != ignored {
            spot.facts.git = git;
            spot.facts.ignored = ignored;
            spot.refresh();
            changed = true;
        }
        changed
    }

    /// `Space` on the card's focused row.
    fn spot_action(&mut self, now: Instant) {
        if let Some(action) = self.spot.as_ref().map(Spot::activate) {
            self.spot_act(action, now);
        }
    }

    /// `Enter` on it, which on the permissions row opens their card.
    fn spot_enter(&mut self, now: Instant) {
        if let Some(action) = self.spot.as_ref().map(Spot::enter) {
            self.spot_act(action, now);
        }
    }

    fn spot_act(&mut self, action: spot::Action, now: Instant) {
        match action {
            spot::Action::SetMode(mode) => self.set_mode(mode, now),
            spot::Action::EditPermissions => self.spot_permissions(now),
            spot::Action::StartChecksum => {
                let waker = self.waker.named("checksum");
                if let Some(spot) = &mut self.spot {
                    spot.start_checksum(move || waker.wake());
                }
            }
            spot::Action::CancelChecksum => {
                if let Some(spot) = &mut self.spot {
                    spot.cancel_checksum();
                }
            }
            spot::Action::None => {}
        }
    }

    /// Write a new mode to the spotted file: one chip, one change.
    ///
    /// On this thread, because the chip has to show its new state on the
    /// next frame, and through [`df_core::ops::mode::chmod`] — the change the
    /// permissions card's job makes — so it is journalled like everything
    /// else, with the undo toast, and keeps the special bits as they were.
    fn set_mode(&mut self, mode: u32, now: Instant) {
        // The chips are the card's change one bit at a time, so they are
        // refused wherever the card is: the trash, an archive, cloud storage.
        if self.refuse_where_we_are(Command::Permissions, now) {
            return;
        }
        let Some(facts) = self.spot.as_ref().map(|s| s.facts.clone()) else {
            return;
        };
        let path = facts.path;
        // A remote row's `path` is an `sftp://…` URL, which is a *relative*
        // `PathBuf` — `set_permissions` would resolve it against the process's
        // own directory. The chips act on this machine only; over the link
        // it is the card, whose change is a `SETSTAT` on the server.
        if crate::remote::at_of(&path).is_some() {
            self.toasts
                .notice("Press C to set permissions on the server", now);
            return;
        }
        // `chmod` follows a symlink, and there is no `lchmod` on Linux. So
        // applying these chips to a link row would change the mode of the file
        // it points at — a file the user did not select and which may not be in
        // this directory at all. The card already shows the *target's* mode,
        // which makes the swap invisible. Refusing and naming the target is the
        // only honest answer.
        if let Some(target) = &facts.link_target {
            self.toasts.error(
                format!(
                    "{} is a link to {}: changing these would change that file's permissions",
                    facts.name,
                    target.display()
                ),
                now,
            );
            return;
        }
        // The panel's mode is the whole `st_mode`, file type and all, so the
        // change checks the path is still the kind of file the panel showed;
        // and it is found from the folder on screen, as the card's is.
        let report = df_core::ops::mode::chmod(
            &self.cwd(),
            &[df_core::ops::mode::Planned {
                path: path.clone(),
                mode,
            }],
            &TaskCtx::detached(),
        );
        if let Some((_, error)) = report.errors.first() {
            // The common one is somebody else's file, and the message says
            // which file rather than only which errno.
            self.toasts
                .error(format!("{}: {error}", path.display()), now);
            return;
        }
        if report.gone > 0 {
            self.toasts
                .notice(format!("{} is no longer there", facts.name), now);
            return;
        }
        if let Some(spot) = &mut self.spot {
            spot.facts.mode = mode;
        }
        let message = format!("Permissions are now {}", spot::octal(mode));
        match report.record {
            Some(record) => {
                self.journal.record(record);
                self.toasts.undo(message, now);
            }
            None => self.toasts.notice(message, now),
        }
        // The list's permissions linemode is showing the old string until
        // the directory is read again, if inotify has not got there first.
        if let Some(dir) = path.parent().map(Path::to_path_buf) {
            self.rescan(&dir, now);
        }
    }

    /// `w`: the task panel, which the same key closes again.
    fn toggle_panel(&mut self) {
        self.panel = match self.panel.take() {
            Some(_) => None,
            None => Some(TaskPanel::new()),
        };
        self.sync_context();
    }

    /// The `w` panel's rows, from the engine's snapshot — the render source its
    /// documentation insists on.
    fn task_rows(&self) -> Vec<TaskRow> {
        let mut snapshot = self.engine.snapshot();
        // Newest first: the thing you pressed `w` to look at is the thing that
        // just started.
        snapshot.sort_by_key(|task| std::cmp::Reverse(task.id));
        snapshot.iter().map(panel::row_for).collect()
    }

    fn cancel_selected_task(&mut self, now: Instant) {
        let rows = self.task_rows();
        let Some(id) = self.panel.as_ref().and_then(|p| p.selected(&rows)) else {
            return;
        };
        self.engine.cancel(id);
        self.toasts.notice("Cancelling…", now);
    }

    /// `p` in the panel. Pause and resume are one key, because a paused task's
    /// row already says which of the two pressing it will do.
    fn pause_selected_task(&mut self, now: Instant) {
        let rows = self.task_rows();
        let Some(row) = self
            .panel
            .as_ref()
            .and_then(|p| rows.get(p.cursor))
            .cloned()
        else {
            return;
        };
        if row.tone == panel::Tone::Paused {
            self.engine.resume(row.id);
            // The sticky toast the pause put up described a state that has now
            // ended, so it comes down with it (PLAN §5).
            self.toasts.clear_sticky(now);
        } else {
            self.engine.pause(row.id);
            self.toasts
                .sticky(format!("{} — paused, p resumes", row.name), now);
        }
    }

    // ── Prompts (PLAN §4.2) ─────────────────────────────────────────────────

    /// `n` / `N` — repeat the last find, wrapping (PLAN §4.1).
    fn repeat_find(&mut self, reverse: bool) {
        let Some((query, direction)) = self.last_find.clone() else {
            log::debug!("nothing to repeat: no find has been made yet");
            return;
        };
        let direction = if reverse { flip(direction) } else { direction };
        self.attach_view();
        if !self.dir().find(&query, direction) {
            log::debug!("`{query}` matches nothing here");
        }
        self.apply_visual();
    }

    // ── Selection (PLAN §4.1) ───────────────────────────────────────────────

    /// `Space`: toggle the row under the cursor, then advance — the advance is
    /// the binding's decision, not the model's, which is why it is here.
    fn toggle_select(&mut self) {
        // `Space` advances the cursor, and every path that sends the cursor
        // somewhere takes the view back with it.
        self.attach_view();
        let at = self.tab().cwd.dir.cursor();
        self.toggle_row(at);
        self.dir().move_cursor(1);
    }

    /// Toggle one row — `Space` and Ctrl-click both come here.
    ///
    /// In a dialog that takes one path, marking a row *moves* the mark rather
    /// than adding one: the selection is cleared first, so there is never a
    /// second row selected for the pick to refuse. Unmarking the marked row
    /// is still an unmark.
    fn toggle_row(&mut self, index: usize) {
        let single = self.single_pick();
        let dir = self.dir();
        let Some(marked) = dir.row(index).map(|entry| dir.is_selected(&entry.name)) else {
            return;
        };
        if single && !marked {
            dir.clear_selection();
        }
        dir.toggle_selected(index);
    }

    /// `v` and `V`. Pressing the same key again leaves the mode, keeping
    /// whatever the run selected — visual mode applies as it goes, so there is
    /// nothing left to commit.
    fn begin_visual(&mut self, selecting: bool) {
        if self.visual.is_some() {
            self.visual = None;
            return;
        }
        let anchor = self.tab().cwd.dir.cursor();
        let anchor_name = self.tab().cwd.dir.cursor_entry().map(|e| e.name.clone());
        self.visual = Some(Visual::new(selecting, anchor, anchor_name));
        // The anchor row is in the run from the moment the mode opens: `v` then
        // `Esc` with nothing selected would be a mode that did nothing.
        self.apply_visual();
    }

    /// Bring the selection in line with where the cursor has got to.
    ///
    /// Called after *every* command, because any of them can move the cursor
    /// and none of them should have to remember that visual mode is on. It is a
    /// no-op when it is not.
    fn apply_visual(&mut self) {
        let Some(visual) = self.visual.as_mut() else {
            return;
        };
        let dir = &mut self.tabs.active_mut().cwd.dir;
        if dir.is_empty() {
            return;
        }
        // **The listing may have been reordered under the run.** A scan batch
        // or the folder-size walk can move the anchor's file while nobody is
        // touching the keyboard, and a position-anchored run would then be
        // drawn from whatever file landed on that index instead.
        //
        // Put right by undoing the run and laying it down again from where the
        // anchor's file actually is — every row this mode touched goes back to
        // what it was before it did, which is exactly what `prior` is for.
        // Nudging the anchor alone would leave `applied` describing positions
        // in the old order, and the next delta would unselect rows at random.
        if let Some(moved) = visual.reanchored(|name| dir.position_of(name)) {
            for (name, was) in std::mem::take(&mut visual.prior) {
                if let Some(position) = dir.position_of(&name) {
                    dir.select_range(position, position, was);
                }
            }
            visual.anchor = moved;
            visual.applied = None;
        }
        let last = dir.len() - 1;
        let wanted = select::range(visual.anchor.min(last), dir.cursor().min(last));
        let (leaving, entering) = select::range_delta(visual.applied, wanted);
        for position in leaving {
            let Some(name) = dir.row(position).map(|e| e.name.clone()) else {
                continue;
            };
            // Back to what the row was before visual mode reached it — which
            // for a row selected earlier with `Space` is *selected*.
            let was = visual.was_selected(&name).unwrap_or(false);
            dir.select_range(position, position, was);
        }
        for position in entering {
            let Some(name) = dir.row(position).map(|e| e.name.clone()) else {
                continue;
            };
            visual.remember(&name, dir.is_selected(&name));
            dir.select_range(position, position, visual.selecting);
        }
        visual.applied = Some(wanted);
    }

    // ── Overlays ────────────────────────────────────────────────────────────

    fn open_help(&mut self) {
        if self.help.is_some() {
            return;
        }
        self.help = Some(Help::default());
        self.help_query.clear();
        self.sync_context();
        // On the first binding rather than on the "Help" heading above it: the
        // cursor must always be on something you could act on.
        let lines = self.help_lines();
        if let Some(help) = &mut self.help {
            help.reset(&lines);
        }
    }

    /// A printable key with the help sheet open is the **filter**, not a file
    /// command. Returns whether the key was taken.
    ///
    /// A sheet of four hundred bindings is read by narrowing it, and the only
    /// thing a person does in front of one is type what they are looking for —
    /// which, before this, ran `q` and quit, or armed the `g` chord. Nothing is
    /// lost: the overlay's own keys (`↑`/`↓`, `Esc`, `Ctrl+c`) are not
    /// printable, and the file commands underneath are one `Esc` away.
    ///
    /// The typed key opens the ordinary [`PromptKind::HelpFilter`] prompt and
    /// is fed straight into it, so the query is edited by the same line editor
    /// and cancelled by the same `Esc` as every other prompt — one filter box,
    /// entered two ways. It is *drawn* in the sheet's own heading rather than
    /// in the top row (see [`crate::chrome::help_overlay`]), because the top
    /// row is behind the sheet's scrim: the field was legible only as a smear
    /// of dark grey. `f` still opens it too, and opens it *empty-handed*: the
    /// binding says "Filter the help", so it means the box rather than the
    /// letter.
    fn help_typing(&mut self, chord: Chord, now: Instant) -> bool {
        // A modal card is nearer to the user than the sheet behind it, so its
        // keys are its own — the sheet only takes the keyboard when nothing is
        // standing in front of it.
        if self.help.is_none() || self.prompt.is_some() || self.overlay_open() {
            return false;
        }
        let mods = chord.mods;
        if mods.ctrl || mods.alt || mods.super_key {
            return false;
        }
        let typed = match chord.key {
            Key::Char('f') if !mods.shift => None,
            Key::Char(_) | Key::Space => Some(chord),
            // Backspace with a committed query re-opens the box on it and
            // takes the last character off, which is what the key looks like
            // it is doing.
            Key::Backspace if !self.help_query.is_empty() => Some(chord),
            _ => return false,
        };
        self.open_prompt(PromptKind::HelpFilter);
        if let Some(chord) = typed {
            self.prompt_key(chord, now);
        }
        true
    }

    /// Every key while the sheet is up, matched against `[help]` **alone**.
    ///
    /// Alone is the point. The sheet stacks on the browser — that is what makes
    /// it honest about what the keyboard can do, and it is still the stack the
    /// sheet *lists* — but it must not be the stack the sheet *dispatches*. It
    /// was, and a key `[help]` had no row for went to `[files]` underneath:
    /// `PageDown` scrolled the pane behind the scrim, so a sheet nobody could
    /// see through moved a cursor nobody could see, and closing it landed the
    /// reader somewhere they had never navigated to.
    ///
    /// What `[help]` does not claim is the filter, which is the only other
    /// thing anyone does in front of this sheet: a printable key opens the
    /// field and types itself into it, the field's own editing keys reach it,
    /// and anything left over stops here rather than behind the scrim.
    fn help_key(&mut self, chord: Chord, now: Instant) {
        // While the field is open every printable key is text — otherwise the
        // `f` that means "filter" would re-open the field over the word being
        // typed into it, and `q` would still quit.
        let typing = self.prompt.is_some();
        let mods = chord.mods;
        let text = !mods.ctrl
            && !mods.alt
            && !mods.super_key
            && matches!(chord.key, Key::Char(_) | Key::Space);
        if typing && text {
            self.prompt_key(chord, now);
            return;
        }
        // **And the field's own editing keys are the field's.** `Ctrl+u`,
        // `Ctrl+d`, `Home` and `End` are in both tables — the sheet pages by
        // half a screen with them, the editor kills a line and walks to an end
        // with them — and the sheet was winning, so `Ctrl+u` in a half-typed
        // query scrolled the list instead of clearing what was typed. While
        // the field is open the editor is asked first and only the keys it has
        // no verb for reach `[help]`: `PgUp`/`PgDn`, `↑`/`↓`, `Esc`, `F1`. The
        // question is asked of [`App::prompt_action`], so an `[input]` line in
        // `keymap.toml` moves this boundary with it.
        if typing && matches!(self.prompt_action(chord), Some(InputAction::Edit(_))) {
            self.prompt_key(chord, now);
            return;
        }
        let stack = ContextStack::with(&[Context::Help]);
        let command =
            match self
                .keymap
                .dispatch(&mut self.keys, &stack, WhenFlags::NONE, chord, now)
            {
                Dispatch::Match(command) => command,
                Dispatch::Pending { continuations, .. } => {
                    self.which_rows = continuations.iter().map(crate::whichkey::Row::of).collect();
                    self.which.rows_changed();
                    return;
                }
                Dispatch::NoMatch => {
                    if typing {
                        // The field's own vocabulary: `Enter`, `Backspace`, the
                        // caret keys, `Ctrl+w`.
                        self.prompt_key(chord, now);
                    } else {
                        // A printable key opens the field on itself; a key that is
                        // neither a binding nor text is swallowed, on purpose.
                        self.help_typing(chord, now);
                    }
                    return;
                }
            };
        self.help_command(command);
    }

    /// What a command does on the help sheet: a key's, once `[help]` has
    /// matched it, and the `Esc` hint's on the sheet's strip. One match for
    /// both, as [`App::overlay_command`] is for the cards.
    fn help_command(&mut self, command: Command) {
        // A page is what the *sheet* shows, measured the same way the pane
        // measures its own — see [`App::frame`], which publishes it before the
        // keys are routed for exactly this.
        let rows = self.help_rows.max(1) as isize;
        use Command as C;
        match command {
            C::Escape => self.escape(),
            C::OverlayClose => self.close_help(),
            C::OverlayPrev => self.move_help_cursor(-1),
            C::OverlayNext => self.move_help_cursor(1),
            C::HelpPageUp => self.move_help_cursor(-rows),
            C::HelpPageDown => self.move_help_cursor(rows),
            C::HelpHalfPageUp => self.move_help_cursor(-(rows / 2).max(1)),
            C::HelpHalfPageDown => self.move_help_cursor((rows / 2).max(1)),
            C::HelpTop => self.move_help_cursor(isize::MIN),
            C::HelpBottom => self.move_help_cursor(isize::MAX),
            C::HelpFilter => self.open_prompt(PromptKind::HelpFilter),
            other => log::trace!("`{}` is not a help key", other.id()),
        }
    }

    /// `Esc` with something typed into the help filter: the query goes, the
    /// sheet stays. The rung above [`App::close_help`], because the query is
    /// the more recent thing and because the binding row says so out loud
    /// ("Clear the filter, or close").
    fn clear_help_filter(&mut self) {
        self.help_query.clear();
        if self.prompt.as_ref().is_some_and(|p| p.kind.is_help()) {
            self.prompt = None;
        }
        // The narrowing that hid most of the sheet is gone, so the cursor goes
        // back to the first binding rather than to wherever the short list
        // left it.
        let lines = self.help_lines();
        if let Some(help) = &mut self.help {
            help.reset(&lines);
        }
        self.sync_context();
    }

    fn close_help(&mut self) {
        self.help = None;
        self.help_query.clear();
        if self.prompt.as_ref().is_some_and(|p| p.kind.is_help()) {
            self.prompt = None;
        }
        self.sync_context();
    }

    /// The context stack, rebuilt from what is open (PLAN §4).
    ///
    /// The overlays *stack* rather than replace, which is the model df-core's
    /// registry is built on: Help sits on Files, and where both bind a key the
    /// more specific one wins — `f` filters the help sheet, `↑` walks it — while
    /// the browser's own keys stay reachable underneath. That is also what makes
    /// the sheet honest, because it lists exactly what this stack can dispatch.
    fn sync_context(&mut self) {
        // A modal surface is not *stacked* on the browser — see
        // [`App::route_keys`] — but the stack still has to say what is up, so
        // the overlays' hints and the help sheet describe the keyboard as it
        // actually is.
        if self.overlay_open() {
            self.context = self.overlay_stack();
            if self.prompt.is_some() {
                self.context.push(Context::Input);
            }
            return;
        }
        let mut stack = self.help_stack();
        if self.prompt.is_some() {
            stack.push(Context::Input);
        }
        self.context = stack;
    }

    /// The stack the help sheet documents: the browser, plus the help overlay
    /// when it is open. Deliberately *without* the Input context that an open
    /// prompt adds — a filter box that rewrote the list it was filtering into a
    /// list of its own bindings would be no use to anybody.
    fn help_stack(&self) -> ContextStack {
        let mut stack = ContextStack::browser();
        if self.help.is_some() {
            stack.push(Context::Help);
        }
        stack
    }

    /// The `Esc` ladder (PLAN §4.1), one rung per press: cancel the chord →
    /// close the prompt → close the overlay → leave visual mode → clear the
    /// selection → clear the filter.
    ///
    /// One rung at a time is the whole point. `Esc` that cleared everything
    /// would mean a stray press throws away a selection built up over a dozen
    /// keystrokes, and there is no undo for a selection.
    fn escape(&mut self) {
        // Two rungs above the ladder proper, both owned by the pointer, and
        // both above everything else for the same reason: they are things the
        // hand is doing *now*. The menu is handled in `menu_key` before a
        // chord is ever dispatched; a band is not, because a drag does not
        // take the keyboard.
        if self.band.is_some() {
            self.cancel_band();
            return;
        }
        // The third, and above both: a drag is the most immediate thing the
        // hand is doing, and `Esc` cancelling anything else while files are
        // being carried would be `Esc` answering a question nobody asked.
        // A drag the compositor has taken is *not* cancellable from here — the
        // pointer is not ours, and only the compositor can call that off.
        if self.drag.as_ref().is_some_and(|drag| !drag.handed_off) {
            if let Some(drag) = self.drag.take() {
                self.spring_home(drag, Instant::now());
            }
            self.press = None;
            return;
        }
        // A tab in the hand is the same kind of thing and gets the same rung
        // (PLAN §2): `Esc` puts the chip back, and nothing is opened or closed.
        if let Some(drag) = self.tab_drag.take() {
            let now = Instant::now();
            // Whichever gesture was live is the one being cancelled, and each
            // has its own way of putting the chip back: a reorder lets it down
            // into the slot it started in, and a detach flies its ghost home.
            if chrome::reordering(drag.strip, drag.at) {
                self.land_tab(&drag, false, now);
            } else {
                let at = drag.at;
                self.spring_tab_home(drag, at, now);
            }
            self.press = None;
            return;
        }
        // …and so does a divider in the hand: `Esc` puts the panes back where
        // the press found them, and nothing is written.
        if self.dividers.dragging().is_some() {
            self.dividers.cancel(Instant::now());
            self.press = None;
            return;
        }
        // The tray is the smallest thing on screen that `Esc` can take back,
        // so it goes first: closing it is never what somebody meant `Esc` to
        // do *instead* of something bigger.
        if self.tray_open {
            self.tray_open = false;
            return;
        }
        // Above the ladder proper for the same reason a band is: the usage
        // mode is a state the user turned on a moment ago and expects `Esc` to
        // turn off, and it is a *bigger* change to the pane than clearing a
        // selection is (PLAN §7.3: "Esc/toggle leaves").
        if self.usage.is_some() {
            self.leave_usage(Instant::now());
            return;
        }
        // The rungs and their order are [`crate::focus::escape_rung`]'s, so the
        // ladder can be walked in a test with no window and no dialog; this is
        // only the doing of them.
        let state = EscapeState {
            // A modal card is the nearest thing to the user, and its own `Esc`
            // knows whether it is holding a prompt of its own.
            overlay_open: self.overlay_open(),
            chord_pending: self.keys.is_pending(),
            prompt_open: self.prompt.is_some(),
            help_filter: self.help.is_some() && !self.help_query.is_empty(),
            help_open: self.help.is_some(),
            visual: self.visual.is_some(),
            selection: self.dir().selected_count() > 0,
            filter: !self.dir().filter().is_empty(),
            hits: self.tab().hits.is_some(),
        };
        match escape_rung(state) {
            EscapeRung::CloseOverlay => self.close_overlay(Instant::now()),
            EscapeRung::CancelChord => self.keys.cancel(),
            EscapeRung::ClosePrompt => self.cancel_prompt(),
            EscapeRung::ClearHelpFilter => self.clear_help_filter(),
            EscapeRung::CloseHelp => self.close_help(),
            EscapeRung::LeaveVisual => {
                self.visual = None;
            }
            EscapeRung::ClearSelection => self.dir().clear_selection(),
            EscapeRung::ClearFilter => self.dir().clear_filter(),
            EscapeRung::LeaveHits => self.leave_hits(Instant::now()),
            // …and there is no rung under that one. The keyboard is already in
            // the list — it never left (PLAN §2.1) — so an `Esc` with nothing
            // open and nothing marked does nothing, visibly and on purpose.
            //
            // Except in somebody else's file dialog, where `Esc` with nothing
            // left to dismiss is what it is in every dialog: cancel. It is the
            // *bottom* rung, so a press that closed a prompt or cleared a
            // selection never also closes the window.
            EscapeRung::Nothing => {
                if self.chooser.is_some() {
                    self.quit = Some(Quit::Silent);
                }
            }
        }
    }

    // ── Tabs (PLAN §2) ──────────────────────────────────────────────────────

    /// Anything that changes which tab is on screen: the watcher follows, a
    /// visual run anchored in the other tab ends, and the newly shown
    /// directories are re-read — they were not being watched while they were
    /// out of sight.
    fn tab_changed(&mut self, now: Instant) {
        self.visual = None;
        // The other tab's cursor is on a different file, so whatever the
        // preview is decoding is work for a pane nobody is looking at. The
        // next frame's `sync` asks for the new tab's file.
        self.preview.cancel();
        // A tab switch is a deliberate move to somewhere else, not a flick past
        // a row: the source goes now rather than after the grace, because the
        // file it was holding belongs to a directory that is no longer on
        // screen.
        self.close_player();
        self.tabs.active_mut().rescan(&self.scanner, now);
        self.rewatch();
    }

    /// Close the tab at `index` — a chip's `×`, or a middle click on it.
    ///
    /// `Ctrl+w` for a tab that need not be the one on screen. Closing the one
    /// on screen is exactly `Ctrl+w`, the quit on the last tab included. Any
    /// other leaves the window showing what it was showing, so none of
    /// [`App::tab_changed`] applies: the player and the preview belong to the
    /// tab still on screen, and the watcher only ever follows that tab.
    fn close_tab(&mut self, index: usize, now: Instant) {
        if index >= self.tabs.len() {
            return;
        }
        if index == self.tabs.active_index() {
            if self.tabs.close_active() {
                self.tab_changed(now);
            } else {
                self.quit = Some(Quit::WriteCwd);
            }
            return;
        }
        self.tabs.close(index);
    }

    /// The three gates a verb passes before it acts, in one place.
    ///
    /// Returns whether the command was refused (and said so). Where the list
    /// pane is showing something that is not a directory on this machine —
    /// an archive's interior, a remote service, the trash — a whole class of
    /// verbs would act on a path that cannot be acted on: an `sftp://…` display
    /// path is a *relative* `PathBuf`, and handing one to `rename(2)`, to a
    /// child process or to the trash would write somewhere nobody was looking.
    ///
    /// **Every door to a verb goes through here**, not just the keyboard: the
    /// context menu is a second dispatch over the same verbs (see
    /// [`menu_command`]), and it used to reach them with only a hand-written
    /// branch for `d` standing between a remote row and a local trash job.
    /// Whether a folder *row*'s "Open terminal here" is turned away, and
    /// why: where `Ctrl+t` is — a folder in an archive, on a server or in the
    /// trash is not on this disk — but not over a search's hits. There the
    /// listing is not a folder, so `Ctrl+t` and the folder menu's row are
    /// refused, while each folder row is a real folder at its own path
    /// ([`Virtual::real_rows`]) and a terminal can open in it.
    fn row_terminal_refusal(&self) -> Option<&'static str> {
        match self.tab().virtual_kind() {
            Some(kind) if kind.real_rows() => None,
            _ => self.refusal(Command::TerminalHere),
        }
    }

    fn refuse_where_we_are(&mut self, command: Command, now: Instant) -> bool {
        match self.refusal(command) {
            Some(notice) => {
                self.toasts.notice(notice.to_string(), now);
                true
            }
            None => false,
        }
    }

    /// Whether [`App::refuse_where_we_are`] would turn `command` away here,
    /// and the sentence it would say — asked without saying it.
    ///
    /// The app menu asks this for every row as it opens, and greys the ones
    /// with an answer: a row that is live only to toast "not here" when it is
    /// clicked is a row that lied about being clickable.
    fn refusal(&self, command: Command) -> Option<&'static str> {
        // A folded preview is not there to scroll, zoom, page or play, and a
        // key that silently did nothing to it would be pressed again — or,
        // worse, would start a clip playing behind a pane nobody can see.
        if drives_preview(command) && !self.preview_open() {
            return Some("Preview is closed");
        }
        // `g b` is about the folder on screen, and two of the places the list
        // can be are not folders anybody can come back to.
        if let Some(notice) = places::refusal(command, self.tab().virtual_kind()) {
            return Some(notice);
        }
        if let Some(notice) = self.snapshot_refusal(command) {
            return Some(notice);
        }
        // A terminal starts in a directory on this disk. An archive's folder,
        // a server's, the trash and a search's hits are none of those, and
        // the lists below would each refuse it with a sentence about
        // something else, or not at all.
        if command == Command::TerminalHere && self.tab().virtual_kind().is_some() {
            return Some("Terminals open on local folders");
        }
        // Tags are an attribute on a file on this machine's disk, and an
        // archive's rows, a remote service's and the trash's are not that —
        // one sentence for all three, since the reason is the same. A
        // search's hits are ([`Virtual::real_rows`]): `T` tags each at its
        // own path.
        if command == Command::Tag
            && self
                .tab()
                .virtual_kind()
                .is_some_and(|kind| !kind.real_rows())
        {
            return Some("Tags live on local files");
        }
        // …and on a network or FUSE mount the rows are listed without their
        // tags, a read per file being a round trip (`df_core::fs::tags::
        // read_here`), so a prompt there would open on tags it cannot see.
        if command == Command::Tag && !df_core::fs::tags::read_here(self.tab().cwd.path()) {
            return Some("Tags are read on local drives only");
        }
        // The photo edits are delightviewer's, run over the files themselves:
        // only files on this machine (a search's hits are), and only
        // pictures — every target's type `image/*`, a RAW's included.
        if photoedit::Verb::of(command).is_some() {
            if self
                .tab()
                .virtual_kind()
                .is_some_and(|kind| !kind.real_rows())
            {
                return Some(PHOTO_EDITS_LOCAL);
            }
            if !self.targets_are_pictures() {
                return Some(PHOTO_EDITS_PICTURES);
            }
        }
        // Printing goes through CUPS, which only Linux is wired to behind
        // `platform::print` yet…
        if command == Command::Print && !crate::platform::print::SUPPORTED {
            return Some(PRINT_UNSUPPORTED);
        }
        // …and makes a PDF of a file on a disk, which an archive's rows are
        // not until they are out of it. A remote file is downloaded first,
        // as `o` downloads one.
        if command == Command::Print && self.tab().archive.is_some() {
            return Some(PRINT_IN_ARCHIVE);
        }
        // PLAN §7.3: an archive browsed as a directory is read-only in v1, and
        // the commands that would write into one are inert *out loud*. A key
        // that silently does nothing is a key the user presses twice — and the
        // notice names the way out, which is the whole point of saying it.
        if self.tab().archive.is_some() && crate::archive::inert_in_archive(command) {
            return Some("Archives are read-only — press e to extract");
        }
        // A file on this machine has no POSIX bits to set where the platform
        // gives it none (Windows, W4.29), so the card is not offered for one;
        // a server's file still has them.
        if command == Command::Permissions
            && !crate::platform::POSIX_PERMISSIONS
            && self.tab().remote.is_none()
        {
            return Some("Permissions can't be changed on this platform");
        }
        // A server has permissions and `SETSTAT` sets them; a bucket or a
        // drive has none that rclone can reach, so the card is not offered
        // there at all rather than put up to fail on Apply.
        if command == Command::Permissions
            && self
                .tab()
                .remote
                .as_ref()
                .is_some_and(|session| session.at.kind == df_core::vfs::ServiceKind::Rclone)
        {
            return Some("Permissions can't be set on cloud storage");
        }
        // PLAN §7.6: the same rule for a remote service, with a different list
        // and a different sentence. What is missing is missing for a reason the
        // notice names, so the key is not simply dead.
        if self.tab().remote.is_some() && crate::remote::inert_remotely(command) {
            return Some("Not over the link — press y then p in a local folder to bring it here");
        }
        // PLAN §7.4: the trash is a listing of things that have already been
        // deleted. Everything that would act on them *as files where they are*
        // is inert, and the three verbs that are not are Enter/r, D and the
        // palette's "Empty trash".
        if self.tab().trash.is_some() && inert_in_trash(command) {
            return Some("Not in the trash — Enter restores, D destroys");
        }
        // PLAN §7.2: a search's hits are files and every verb on a file
        // works on them; what is refused is making something *here*, since
        // here is not a folder (see [`crate::hits`]).
        if self.tab().hits.is_some() {
            if let Some(notice) = crate::hits::refusal(command) {
                return Some(notice);
            }
        }
        // A sync with nothing to sync has no card to open, so its menu rows
        // grey rather than opening one to say so.
        if command == Command::PasteSync && self.clipboard.is_empty() {
            return Some("Nothing copied yet");
        }
        // `u` and `U` while a redo's copy runs: it lands on the undo stack
        // when it is over, and a step taken meanwhile would put it there out
        // of order.
        if matches!(command, Command::Undo | Command::Redo) && self.journal.busy() {
            return Some("A copy is being redone — wait for it to land");
        }
        // `u` and `U` with nothing on their stack: the key says so, and the
        // app menu's Undo and Redo grey rather than wait to.
        if command == Command::Undo && self.journal.is_empty() {
            return Some("Nothing to undo");
        }
        if command == Command::Redo && !self.journal.can_redo() {
            return Some("Nothing to redo");
        }
        None
    }

    /// The folder above, or the way out of the place on screen that is not a
    /// folder: `←`, Backspace and the toolbar's arrow.
    fn go_up(&mut self, now: Instant) {
        // A search's hits are one level: `←` is back to the folder the
        // search ran in, the cursor where it was (PLAN §7.2).
        if self.tab().hits.is_some() {
            self.leave_hits(now);
            return;
        }
        // At a snapshot's root, `←` comes back to the live folder it
        // is a copy of, not up into the folder that keeps snapshots.
        if self.snapshot_leave(now) {
            return;
        }
        // `←` on a remote service walks up the remote tree, and at the
        // service root walks *out* — back to the local directory the
        // session started in (`crate::remote::leave`).
        if let Some(at) = self.remote_at() {
            let origin = self.local_origin();
            match crate::remote::leave(&at, &origin) {
                crate::remote::Leave::Up(up) => self.enter_remote(up, now),
                crate::remote::Leave::Out(home) => self.navigate(home, now),
            }
            return;
        }
        // The trash has no inside, so `←` is the only way out of it.
        if let Some(origin) = self.tab().trash.as_ref().map(|v| v.origin.clone()) {
            self.navigate(origin, now);
            return;
        }
        if let Some(parent) = self.tab().cwd.path().parent().map(Path::to_path_buf) {
            self.navigate(parent, now);
        }
    }

    fn run(&mut self, command: Command, page: usize, now: Instant) {
        use Command as C;
        // A command that shuffles the rows you are looking at gets a FLIP
        // (PLAN §2, §8): where everything is *now* is captured before the
        // command runs, because afterwards it is gone. The next frame's layout
        // is the other half.
        if flip::reorders(command) {
            self.flip_before = Some(self.last_layout.clone());
        }
        if self.refuse_where_we_are(command, now) {
            return;
        }
        // Half a page rounds *down* but never to nothing: on a pane too short
        // to have a half, `Ctrl+d` still has to move.
        let half = (page / 2).max(1) as isize;
        let full = page.max(1) as isize;

        match command {
            // ── The cursor ──────────────────────────────────────────────────
            C::CursorUp => {
                self.step_cursor(grid::Step::Up);
            }
            C::CursorDown => {
                self.step_cursor(grid::Step::Down);
            }
            // A page is a page of the *pane*, so in a grid it is that many
            // rows of tiles rather than that many files.
            C::HalfPageUp => self.page_cursor(-half),
            C::HalfPageDown => self.page_cursor(half),
            C::PageUp => self.page_cursor(-full),
            C::PageDown => self.page_cursor(full),
            // `g g` and `G`. The re-attach is unconditional for the reason
            // `step_cursor`'s is: `g g` pressed while already on row 0 is a
            // request to be looking at row 0, not a no-op.
            C::CursorTop => {
                self.attach_view();
                self.dir().set_cursor(0);
            }
            C::CursorBottom => {
                self.attach_view();
                self.dir().set_cursor(usize::MAX);
            }

            // ── Moving between directories ──────────────────────────────────
            C::GoUp => self.go_up(now),
            C::Leave => {
                // In a grid, `←` is "the previous tile" — the tiles are one
                // sequence read like a page (PLAN §2, `grid::step`). It only
                // means "leave" at the very first tile, where there is no
                // previous one and the key would otherwise do nothing at all,
                // so no capability is lost and no key changes meaning anywhere
                // it had one.
                if self.columns > 1 && self.step_cursor(grid::Step::Left) {
                    self.apply_visual();
                    return;
                }
                self.go_up(now);
            }
            C::EnterDirectory => {
                // The mirror of `Leave` above: in a grid `→` is the next tile,
                // and only the last tile in a row tries to enter anything.
                if self.columns > 1 && self.step_cursor(grid::Step::Right) {
                    self.apply_visual();
                    return;
                }
                // PLAN §2.1's "rightward": a directory is a place and `→` goes
                // there. A file is not, and `→` on one does nothing — the
                // preview beside it is already showing that file, so there was
                // never anywhere for the key to go.
                let hovered = match self.tab().cwd.dir.cursor_entry() {
                    // In the trash even a folder is a *thing*, not a place: its
                    // real path is inside `…/Trash/files/`, and walking in
                    // would leave the view and strand somebody two levels down
                    // a directory they never chose to open (PLAN §7.4).
                    Some(_) if self.tab().trash.is_some() => Hovered::File,
                    Some(entry) if entry.is_dir() => Hovered::Directory,
                    Some(_) => Hovered::File,
                    None => Hovered::Nothing,
                };
                match crate::focus::rightward(hovered) {
                    Rightward::Enter => {
                        if let Some(entry) = self.tab().cwd.dir.cursor_entry() {
                            let path = entry.path.clone();
                            self.navigate(path, now);
                        }
                    }
                    Rightward::MaybeArchive => {
                        // PLAN §7.3: an archive *is* a place, so `→` on one goes
                        // there. Only in a real directory — an archive inside an
                        // archive is a file that has to come out first.
                        let archive = self
                            .tab()
                            .cwd
                            .dir
                            .cursor_entry()
                            .filter(|_| self.tab().archive.is_none())
                            // …and not on a remote service: the row's path is a
                            // URL, and the archive reader takes a file on this
                            // machine. `o` downloads it.
                            .filter(|_| self.tab().remote.is_none())
                            .filter(|entry| crate::archive::extractable(entry))
                            .map(|entry| {
                                (
                                    entry.path.clone(),
                                    entry.name.clone(),
                                    crate::archive::looks_like_archive(entry),
                                )
                            });
                        match archive {
                            // A piece of a multi-part archive has no listing
                            // of its own — not even the `.zip` of a split,
                            // whose directory names members on other pieces.
                            // Only the whole set means anything, and the
                            // whole set is extracted, not walked into.
                            Some((_, name, _)) if self.in_volume_set(&name) => {
                                self.toasts.notice("A multi-part archive — extract it", now);
                            }
                            Some((path, _, true)) => self.ask_archive(path, ArchiveIntent::Browse),
                            _ => {}
                        }
                    }
                    Rightward::Nothing => {}
                }
            }
            C::HistoryBack => {
                let (mgr, sort) = (self.mgr.clone(), self.sort());
                if self.tabs.active_mut().back(&mgr, sort, &self.scanner, now) {
                    self.visual = None;
                    self.rewatch();
                }
            }
            C::HistoryForward => {
                let (mgr, sort) = (self.mgr.clone(), self.sort());
                if self
                    .tabs
                    .active_mut()
                    .forward(&mgr, sort, &self.scanner, now)
                {
                    self.visual = None;
                    self.rewatch();
                }
            }
            // `Ctrl+l`: the prompt a click on the last crumb opens, behind the
            // same gate. An archive's interior, a server and the trash have
            // paths `Enter` could not resolve on this disk — but where the
            // click has a crumb that simply does not offer it, a key has no
            // such cue, so it says why rather than doing nothing.
            C::GotoPath => {
                // A search's hits sit in the root folder, which is a path the
                // prompt can start from like any other.
                if self.tab().virtual_kind().is_none_or(Virtual::real_rows) {
                    self.open_path_prompt();
                } else {
                    self.toasts.notice("Type a path in a local folder", now);
                }
            }
            C::Goto(slot) => self.goto(slot, now),
            C::GotoInteractive => self.open_places(),
            C::PinToggle => self.pin_toggle(now),
            C::OpenTrash => self.open_trash(now),
            C::Snapshots => self.open_snapshots(now),
            C::Versions => self.open_versions(now),
            C::EmptyTrash => self.open_confirm(ConfirmKind::EmptyTrash, now),

            // ── The preview, from the list (PLAN §4.1's yazi parity) ────────
            // **One key, two units.** yazi's `K`/`J` "seek preview ±5" moves a
            // document by five *lines*; on a mounted clip the same key moves it
            // by five *seconds* (`playback::SEEK_US`), because five lines of a
            // video is not a quantity. The split is on what is actually in the
            // pane, so nothing has to be un-learned in either direction.
            C::SeekPreviewUp | C::SeekPreviewDown => {
                let down = command == C::SeekPreviewDown;
                match crate::playback::list_seek(down, self.transport().is_some()) {
                    crate::playback::ListSeek::Micros(delta) => {
                        if let Some(player) = self.transport() {
                            player.skip(delta, now);
                        }
                    }
                    crate::playback::ListSeek::Lines(_) => self.preview.seek(down, now),
                }
            }

            // ── The preview, with the keyboard in it (PLAN §4.3) ────────────
            // **One key, two units, again.** In a text body `↑`/`↓` move a
            // line; in a rendered document they move the page under the pane,
            // and in a G-code toolpath they step a layer — which is the one
            // thing anybody opens a G-code file to do. `doc_scroll` answers
            // whether it took the key, so nothing has to ask what is on screen.
            C::PreviewUp => {
                if !self.preview.doc_scroll(-1, now) {
                    self.preview.scroll_by(-1, now);
                }
            }
            C::PreviewDown => {
                if !self.preview.doc_scroll(1, now) {
                    self.preview.scroll_by(1, now);
                }
            }
            C::PreviewHalfPageUp => {
                if !self.preview.doc_scroll(-(half.max(1)), now) {
                    self.preview.scroll_by(-half, now);
                }
            }
            C::PreviewHalfPageDown => {
                if !self.preview.doc_scroll(half.max(1), now) {
                    self.preview.scroll_by(half, now);
                }
            }
            C::PreviewPageDown => {
                if !self.preview.doc_scroll(full.max(1), now) {
                    self.preview.scroll_by(full, now);
                }
            }
            // `Ctrl+→` turns the page and `Ctrl+←` turns it back. At the first
            // page — and on a body with no pages at all — there is nothing to
            // turn to and the key is simply inert: it used to fall through to
            // "back to the list", and there is no longer anywhere to fall to
            // (PLAN §2.1).
            C::PreviewRight => {
                self.preview.turn_page(true, now);
            }
            C::PreviewLeft => {
                self.preview.turn_page(false, now);
            }
            C::PreviewZoomIn => {
                self.preview.zoom(crate::preview::Zoom::In, now);
            }
            C::PreviewZoomOut => {
                self.preview.zoom(crate::preview::Zoom::Out, now);
            }
            C::PreviewZoomReset => {
                self.preview.zoom(crate::preview::Zoom::Fit, now);
            }
            C::PreviewTop => self.preview.scroll_to(0, now),
            C::PreviewBottom => self.preview.scroll_to(usize::MAX, now),

            // ── Transport, on the hovered file, from anywhere (PLAN §4.3) ───
            C::PlayPause => {
                if let Some(player) = self.transport() {
                    player.play_pause(now);
                }
            }
            C::ShuttleForward | C::ShuttleReverse => {
                let dir = if command == C::ShuttleForward {
                    1.0
                } else {
                    -1.0
                };
                let held = self.key_repeat;
                if let Some(player) = self.transport() {
                    player.shuttle(dir, held, now);
                }
            }
            C::ToggleLoop => {
                if let Some(player) = self.transport() {
                    let on = player.toggle_loop(now);
                    log::debug!("loop {}", if on { "on" } else { "off" });
                }
            }
            C::PrevEdge | C::NextEdge => {
                let end = command == C::NextEdge;
                if let Some(player) = self.transport() {
                    player.seek_edge(end, now);
                }
            }
            C::SkipBack | C::SkipForward => {
                let delta = if command == C::SkipForward {
                    crate::playback::SKIP_US
                } else {
                    -crate::playback::SKIP_US
                };
                if let Some(player) = self.transport() {
                    player.skip(delta, now);
                }
            }
            C::FrameStepBack | C::FrameStepForward => {
                let frames = if command == C::FrameStepForward {
                    1
                } else {
                    -1
                };
                if let Some(player) = self.transport() {
                    player.step(frames, now);
                }
            }
            C::Mute => {
                if let Some(player) = self.transport() {
                    player.toggle_mute(now);
                }
            }
            C::VolumeUp | C::VolumeDown => {
                let delta = if command == C::VolumeUp {
                    crate::playback::VOLUME_STEP
                } else {
                    -crate::playback::VOLUME_STEP
                };
                if let Some(player) = self.transport() {
                    player.nudge_volume(delta, now);
                }
            }

            // ── Selection ───────────────────────────────────────────────────
            C::ToggleSelect => self.toggle_select(),
            // The three that mark many rows at once. A one-file dialog holds
            // the selection to one row, so they are refused there with a word
            // (see [`Self::refuse_many`]). `V` is not among them: it only ever
            // unmarks.
            C::SelectAll => {
                if !self.refuse_many(now) {
                    self.dir().select_all();
                }
            }
            C::InvertSelection => {
                if !self.refuse_many(now) {
                    self.dir().invert_selection();
                }
            }
            // …but `v` in a run `V` started is a way *out* of visual mode,
            // and that is never refused.
            C::VisualMode => {
                if self.visual.is_some() || !self.refuse_many(now) {
                    self.begin_visual(true);
                }
            }
            C::VisualUnset => self.begin_visual(false),

            // ── Filter and find ─────────────────────────────────────────────
            C::Filter => self.open_prompt(PromptKind::Filter),
            C::FindNext => self.open_prompt(PromptKind::FindNext),
            C::FindPrev => self.open_prompt(PromptKind::FindPrev),
            C::FindArrowNext => self.repeat_find(false),
            C::FindArrowPrev => self.repeat_find(true),
            C::CancelSearch => {
                self.dir().clear_filter();
                self.last_find = None;
                // …and stops an `fd`/`rg` still walking, when one is (PLAN
                // §7.2). Reachable from the browser as well as from inside the
                // panel, because a search left running behind a closed panel is
                // exactly what this key is for.
                if let Some(search) = &mut self.search {
                    search.cancel();
                }
                // …and one still filling a listing, which keeps what it found.
                self.tabs.active_mut().stop_hits(now);
            }

            // ── Windows (PLAN §2) ───────────────────────────────────────────
            // `Ctrl+N`. The directory is the *local* one, for the same reason
            // the cwd-file's is: a window opened from inside an archive, the
            // trash or a remote listing has to start somewhere a second process
            // can actually read.
            C::NewWindow => {
                let dir = self.local_origin();
                self.open_window(&dir, now);
            }

            // ── Tabs ────────────────────────────────────────────────────────
            C::TabCreate => {
                let path = self.tab().cwd.path().to_path_buf();
                let (mgr, sort) = (self.mgr.clone(), self.sort());
                if self.tabs.create(path, &mgr, sort, &self.scanner, now) {
                    // No re-read: the tab was built a line ago and its scan is
                    // already in flight. Only the watcher has to follow.
                    self.visual = None;
                    self.rewatch();
                } else {
                    log::info!(
                        "{} tabs is the maximum — `1`–`9` is the switch row",
                        crate::tabs::MAX_TABS
                    );
                }
            }
            C::TabSwitch(n) => {
                if self.tabs.switch_to(n as usize) {
                    self.tab_changed(now);
                }
            }
            C::TabPrev => {
                if self.tabs.cycle(-1) {
                    self.tab_changed(now);
                }
            }
            C::TabNext => {
                if self.tabs.cycle(1) {
                    self.tab_changed(now);
                }
            }
            // Swapping does not change *which* tab you are looking at, so
            // nothing is re-read and nothing is re-watched: only the strip
            // moves.
            C::TabSwapPrev => {
                self.tabs.swap(-1);
            }
            C::TabSwapNext => {
                self.tabs.swap(1);
            }
            C::CloseTab => {
                if self.tabs.close_active() {
                    self.tab_changed(now);
                } else {
                    // The last tab: `Ctrl+w` is a quit, and a quit writes the
                    // cwd-file (PLAN §4.1).
                    self.quit = Some(Quit::WriteCwd);
                }
            }

            // ── Overlays ────────────────────────────────────────────────────
            // `~` and `F1` toggle: the key that opened the sheet is the one a
            // hand reaches for to get rid of it again.
            C::Help => {
                if self.help.is_some() {
                    self.close_help();
                } else {
                    self.open_help();
                }
            }
            C::HelpFilter => self.open_prompt(PromptKind::HelpFilter),
            C::OverlayClose => self.close_help(),
            C::OverlaySubmit => {}

            C::OverlayPrev | C::OverlayNext => {
                // The help browser is the only overlay with a list in it so
                // far; the others arrive with their phases.
                let delta = if command == C::OverlayPrev { -1 } else { 1 };
                self.move_help_cursor(delta);
            }

            // ── What is shown ───────────────────────────────────────────────
            // A file dialog with type filters has three rungs here rather than
            // two ([`Showing`]); every other session keeps the toggle.
            C::ToggleHidden if !self.type_filters().is_empty() => self.step_showing(now),
            C::ToggleHidden => {
                self.mgr.show_hidden = !self.mgr.show_hidden;
                let show = self.mgr.show_hidden;
                let tab = self.tabs.active_mut();
                tab.cwd.dir.set_show_hidden(show);
                if let Some(parent) = &mut tab.parent {
                    parent.dir.set_show_hidden(show);
                }
                tab.sync_parent_marker();
            }
            C::LinemodeSize => self.choose_linemode(LineMode::Size, now),
            C::LinemodePermissions => self.choose_linemode(LineMode::Permissions, now),
            C::LinemodeBtime => self.choose_linemode(LineMode::Btime, now),
            C::LinemodeMtime => self.choose_linemode(LineMode::Mtime, now),
            C::LinemodeOwner => self.choose_linemode(LineMode::Owner, now),
            C::LinemodeTags => self.choose_linemode(LineMode::Tags, now),
            C::LinemodeNone => self.choose_linemode(LineMode::None, now),

            // ── Sort ────────────────────────────────────────────────────────
            C::SortMtime => self.sort_by(SortBy::Mtime, false, Some(LineMode::Mtime)),
            C::SortMtimeReverse => self.sort_by(SortBy::Mtime, true, Some(LineMode::Mtime)),
            C::SortBtime => self.sort_by(SortBy::Btime, false, Some(LineMode::Btime)),
            C::SortBtimeReverse => self.sort_by(SortBy::Btime, true, Some(LineMode::Btime)),
            C::DiskUsage => self.toggle_usage(now),
            C::MountManager => self.open_mounts(),
            C::YankToggle => self.toggle_yank(now),
            C::YankShow => self.toggle_tray(now),
            C::SortSize => self.sort_by(SortBy::Size, false, Some(LineMode::Size)),
            C::SortSizeReverse => self.sort_by(SortBy::Size, true, Some(LineMode::Size)),
            C::SortExtension => self.sort_by(SortBy::Extension, false, None),
            C::SortExtensionReverse => self.sort_by(SortBy::Extension, true, None),
            C::SortAlphabetical => self.sort_by(SortBy::Alphabetical, false, None),
            C::SortAlphabeticalReverse => self.sort_by(SortBy::Alphabetical, true, None),
            C::SortNatural => self.sort_by(SortBy::Natural, false, None),
            C::SortNaturalReverse => self.sort_by(SortBy::Natural, true, None),
            C::SortRandom => {
                self.seed = random_seed();
                self.sort_by(SortBy::Random, false, None);
            }

            // ── The clipboard and the file operations (PLAN §5) ─────────────
            C::Yank => self.set_clipboard(false, now),
            C::YankCut => self.set_clipboard(true, now),
            C::Unyank => self.unyank(now),
            C::Paste => self.paste(false, now),
            C::PasteForce => self.paste(true, now),
            C::PasteSync => self.paste_sync(now),
            // ── The *system* clipboard (PLAN §7.4) ──────────────────────────
            C::CopyToClipboard => self.yank_to_system(now),
            C::CopyFileText => self.copy_file_text(now),
            C::CopyPath => self.copy_piece(Piece::Path, now),
            C::CopyDirname => self.copy_piece(Piece::Dirname, now),
            C::CopyFilename => self.copy_piece(Piece::Filename, now),
            C::CopyStem => self.copy_piece(Piece::Stem, now),

            // `d`: the trash locally, and a confirm that says there is no trash
            // remotely (PLAN §7.6). In the trash view it is on `inert_in_trash`,
            // because what it names has already been trashed.
            C::Trash => self.trash(now),
            C::DeletePermanently => {
                let kind = if self.tab().trash.is_some() {
                    ConfirmKind::Purge
                } else {
                    ConfirmKind::Delete
                };
                self.open_confirm(kind, now);
            }
            C::SymlinkAbsolute => self.link(Some(LinkKind::Absolute), now),
            C::SymlinkRelative => self.link(Some(LinkKind::Relative), now),
            C::Hardlink => self.link(None, now),
            C::Create => self.open_prompt(PromptKind::Create),
            C::NewFolder => self.open_prompt(PromptKind::NewFolder),
            // The watcher keeps every folder on this disk current by itself.
            // `F5` is for the ones it cannot: a network mount, a server, a
            // drive whose changes nobody announces — and for a person who
            // wants to be sure.
            C::Refresh => self.refresh_shown(now),
            C::ToggleSidebar => self.toggle_sidebar(now),
            C::SidebarFocus => self.walk_sidebar(0, now),
            C::SidebarUp => self.walk_sidebar(-1, now),
            C::SidebarDown => self.walk_sidebar(1, now),
            C::ToggleTypeToJump => self.toggle_type_to_jump(now),
            // `r` in the trash is the same verb as `Enter`: a restore *is* the
            // move back to the name it had, which is the closest thing to a
            // rename the view has.
            C::Rename if self.tab().trash.is_some() => self.trash_restore(now),
            C::Rename if self.snapshot_here.is_some() => self.snapshot_restore(now),
            C::Rename => self.open_rename(false, now),
            C::RenameEmptyStem => self.open_rename(true, now),
            C::Tag => self.open_tag_prompt(now),
            C::Shell => self.open_prompt(PromptKind::Shell),
            C::ShellBlock => self.open_prompt(PromptKind::ShellBlock),
            C::TerminalHere => {
                let here = self.cwd();
                self.terminal_in(here, now);
            }
            C::Undo => {
                self.undo(now);
            }
            C::Redo => {
                self.redo(now);
            }
            C::UndoHistory => self.toggle_history(),
            C::TasksShow => self.toggle_panel(),
            C::ToggleView => self.toggle_view(now),
            C::ViewScaleUp => self.step_scale(true, now),
            C::ViewScaleDown => self.step_scale(false, now),
            C::ViewScaleCompact => self.set_scale_step(ViewScale::Compact, now),
            C::ViewScaleComfortable => self.set_scale_step(ViewScale::Comfortable, now),
            C::ViewScaleRoomy => self.set_scale_step(ViewScale::Roomy, now),
            C::ViewScaleGrid => self.set_scale_step(ViewScale::Grid, now),
            C::ToggleParent => self.toggle_pane(Side::Parent, now),
            C::TogglePreview => self.toggle_pane(Side::Preview, now),
            C::ResetPanes => self.reset_panes(now),
            C::ThemeAuto => self.set_theme_mode(ThemeMode::Auto, now),
            C::ThemeDark => self.set_theme_mode(ThemeMode::Dark, now),
            C::ThemeLight => self.set_theme_mode(ThemeMode::Light, now),
            C::Spot => self.toggle_spot(),

            // ── Opening (PLAN §6) ───────────────────────────────────────────
            C::Open => {
                // A picker session answers `Enter` with the pick, before any
                // of the openers below get a look in — the whole point of the
                // mode is that this keystroke ends the dialog rather than
                // launching something. See [`Self::picker_enter`] for what
                // "the pick" is in each of the four dialogs.
                if self.chooser.is_some() {
                    self.picker_enter(now);
                    return;
                }
                // Inside an archive `Enter` has no opener to reach for — the
                // file is not on the disk. On a directory it walks in, which is
                // what `Enter` on a folder already means; on anything else it
                // extracts what is selected (PLAN §7.3).
                if self.tab().archive.is_some() {
                    let into = self
                        .tab()
                        .cwd
                        .dir
                        .cursor_entry()
                        .filter(|entry| entry.is_dir())
                        .filter(|_| self.tab().cwd.dir.selected_count() == 0)
                        .map(|entry| entry.path.clone());
                    match into {
                        Some(path) => self.navigate(path, now),
                        None => self.extract_selection(false, now),
                    }
                    return;
                }
                // PLAN §7.4: `Enter` in the trash is *restore*. It is the verb
                // somebody came here for, and it is one key from `u`'s meaning
                // — putting something back where it was.
                if self.tab().trash.is_some() {
                    self.trash_restore(now);
                    return;
                }
                self.open_hovered(now)
            }
            C::ArchiveExtractHere => self.extract(ExtractMode::Here, now),
            C::ArchiveExtractSubfolder => self.extract(ExtractMode::Folder, now),
            C::ArchiveCreate => self.open_archive_prompt(now),
            C::Permissions => self.open_permissions(now),
            C::OpenInteractive => self.open_picker(now),
            // What the `print` opener does from `O`, over the selection or
            // the row under the cursor; the gate above has turned away the
            // places it cannot.
            C::Print => self.print_paths(self.targets(), now),
            // delightviewer over the selection, as one task; the gate above
            // has turned away what is not a picture on this machine.
            C::PasteLook | C::ExportEdits | C::ClearEdits => {
                if let Some(verb) = photoedit::Verb::of(command) {
                    self.photo_edit(verb, now);
                }
            }
            // The primary button, from the keyboard: exactly what a click on
            // it does, dimmed-and-silent included. Outside a picker there is
            // no button, and `press_pick` does nothing without one.
            C::Choose => self.press_pick(now),
            C::Reveal => self.reveal_hovered(now),

            // ── The palette and the jumps (PLAN §4.4, §7.2) ─────────────────
            C::CommandPalette => self.open_palette(),
            // `F10`, or the palette's row for it: the menu the button drops,
            // hanging from the button, as if it had been clicked.
            C::AppMenu => self.open_app_menu(),
            C::FuzzyJump => self.open_jump(Source::Jump),
            C::ZoxideJump => self.open_jump(Source::Zoxide),
            // In a search's hits the panel comes back with the query in it, to
            // be refined ([`App::reopen_search`]); anywhere else it opens empty.
            C::SearchName => self.reopen_search(Some(search::Mode::Names), now),
            C::SearchContent => self.reopen_search(Some(search::Mode::Content), now),

            // ── Leaving ─────────────────────────────────────────────────────
            C::Quit => self.quit = Some(Quit::WriteCwd),
            C::QuitNoCwdFile => self.quit = Some(Quit::Silent),
            C::Escape => self.escape(),

            other => log::debug!("`{}` is not implemented yet", other.id()),
        }
        // Any of the above can move the cursor, and none of them should have to
        // remember that visual mode is on.
        self.apply_visual();
    }

    /// One arrow key's worth of cursor movement, in whichever geometry the
    /// pane is drawn in.
    ///
    /// Returns whether the cursor actually moved, which is what lets `←` and
    /// `→` fall through to "leave" and "enter" at the two edges where they have
    /// nowhere to go. `↑`/`↓` have no such edges — they wrap (`grid::step`) —
    /// so they never fall through to anything.
    fn step_cursor(&mut self, step: grid::Step) -> bool {
        let columns = self.columns;
        // Before the early return, not after it: an arrow key that lands where
        // the cursor already was — `↑` on row 0 of a one-row listing, `→` on
        // the last tile — is still the user asking to be taken back to the
        // cursor, and a wheel scroll must end there (see `Listing::attach`).
        self.attach_view();
        let dir = self.dir();
        let (before, count) = (dir.cursor(), dir.len());
        let after = grid::step(before, count, columns, step);
        if after == before {
            return false;
        }
        dir.set_cursor(after);
        true
    }

    /// Take the view back to the cursor, on behalf of a command that has just
    /// sent it somewhere.
    ///
    /// One line, named, because the alternative is `self.tabs.active_mut()
    /// .cwd.attach()` spelled out in a dozen command arms — which is how the
    /// thirteenth gets forgotten.
    fn attach_view(&mut self) {
        self.tabs.active_mut().cwd.attach();
    }

    /// A page of the pane, up or down — a page of *rows*, which in a grid is
    /// that many rows of tiles.
    fn page_cursor(&mut self, pages: isize) {
        let columns = self.columns.max(1) as isize;
        self.attach_view();
        self.dir().move_cursor(pages * columns);
    }

    /// Move the help browser's cursor, if it is open.
    ///
    /// The lines are rebuilt here rather than cached because they are cheap and
    /// because the alternative is a cache that has to be invalidated by the
    /// filter, the context stack and every `keymap.toml` reload — three chances
    /// for the help sheet to disagree with the keymap, which is the one thing it
    /// exists not to do.
    fn move_help_cursor(&mut self, delta: isize) {
        let Some(mut help) = self.help else { return };
        let lines = self.help_lines();
        help.move_cursor(&lines, delta);
        self.help = Some(help);
    }

    /// The help sheet as it stands: every live binding, narrowed by `f`.
    fn help_lines(&self) -> Vec<crate::help::HelpLine> {
        let rows = help::all_rows(&self.keymap, &self.help_stack(), WhenFlags::NONE);
        help::lines(&rows, &self.help_query)
    }

    /// The `,` chord. PLAN §4.1: the time and size sorts **also switch the
    /// linemode**, as the yazi config this is ported from does — the column you
    /// just sorted by is the column you want to be able to see.
    fn sort_by(&mut self, by: SortBy, reverse: bool, linemode: Option<LineMode>) {
        self.mgr.sort_by = by;
        self.mgr.sort_reverse = reverse;
        if let Some(mode) = linemode {
            self.mgr.linemode = mode;
        }
        let sort = self.sort();
        // A directory peek is listed the way entering it would list it, so the
        // preview follows `,` too.
        self.preview.set_sort(sort);
        let tab = self.tabs.active_mut();
        tab.cwd.dir.set_sort(sort);
        if let Some(parent) = &mut tab.parent {
            parent.dir.set_sort(sort);
        }
        tab.sync_parent_marker();
    }

    /// `m s`, `m p`, `m b`, `m m`, `m o`, `m n`, and the View menu's rows: the
    /// right-hand column shows `mode`.
    ///
    /// Leaves "what's big" first, when it is on. The mode *is* a right-hand
    /// column, a bar and a number that outrank the linemode for the same strip
    /// of pixels (see `ui::Painting::row`), so a linemode command is the user
    /// asking for a different column there, and the only way to give them one
    /// is to end the mode. Before this, `m s` inside the mode changed a setting
    /// nothing on screen was reading. The bars stayed where they were, and the
    /// key looked broken until `m u` had been pressed to leave first. Now
    /// `m s` from inside the mode is exactly `m u` and then `m s`: the old sort
    /// comes back, the directory is re-read, and the column is the size column.
    fn choose_linemode(&mut self, mode: LineMode, now: Instant) {
        self.leave_usage(now);
        self.mgr.linemode = mode;
    }

    /// The `g` chord's bookmarks (PLAN §3's `[goto]` table), and after them
    /// the pins that have a key ([`places`]).
    fn goto(&mut self, slot: u8, now: Instant) {
        let Some(bookmark) = self.places.table().get(slot as usize) else {
            log::debug!("goto slot {slot} is not in the [goto] table");
            return;
        };
        let path = bookmark.expanded_path();
        // `g 1` / `g 2` — the `sftp://` rows of the shipped table (PLAN §3,
        // §7.6). A bookmark is a string, so a service is reached by writing its
        // URL in `[goto]` and nothing else has to know these two rows are
        // special.
        self.navigate(PathBuf::from(path), now);
    }

    /// Where the open surface's pieces are this frame. Built before the
    /// pointer is looked at, so a click lands on the card rather than on the row
    /// behind it, and reused by the paint so the two cannot disagree.
    fn overlay_geometry(
        &self,
        // The dialogs are sized to what they say, so they measure their text;
        // this is the frame's painter, and the geometry it produces is the
        // one both the hit test and the paint read.
        painter: &egui::Painter,
        area: egui::Rect,
        layout: &ui::Layout,
        // What the floating cards hang above: the bottom of the panes, which
        // is the window's own bottom edge now that no bar sits under them.
        bar_top: f32,
    ) -> Option<OverlayGeom> {
        match &self.dialog {
            Some(Dialog::Confirm(confirm)) => {
                return Some(OverlayGeom::Confirm(dialog::confirm_geometry(
                    painter, area, confirm,
                )))
            }
            Some(Dialog::Conflict(conflict)) => {
                return Some(OverlayGeom::Conflict(dialog::conflict_geometry(
                    painter, area, conflict,
                )))
            }
            Some(Dialog::Bulk(bulk)) => {
                return Some(OverlayGeom::Bulk(Box::new(dialog::bulk_geometry(
                    painter,
                    area,
                    bulk,
                    self.composing(crate::input::Field::Bulk(bulk.focus)),
                ))))
            }
            Some(Dialog::Sync(card)) => {
                return Some(OverlayGeom::Sync(Box::new(crate::sync::geometry(
                    painter, area, card,
                ))))
            }
            Some(Dialog::Permissions(card)) => {
                return Some(OverlayGeom::Permissions(Box::new(
                    crate::permissions::geometry(painter, area, card),
                )))
            }
            Some(Dialog::Print(card)) => {
                return Some(OverlayGeom::Print(Box::new(crate::printcard::geometry(
                    area, card,
                ))))
            }
            None => {}
        }
        if let Some(picker) = &self.picker {
            let (card, rows) = open::picker_geometry(area, picker.anchor, picker.choices.len());
            let band = open::picker_band(card, &rows, picker.choices.len());
            return Some(OverlayGeom::Picker(card, rows, band));
        }
        if self.panel.is_some() {
            let rows = self.task_rows();
            let (card, rects) = panel::geometry(area, bar_top, rows.len());
            let first = self.panel.as_ref().map_or(0, |panel| panel.first);
            return Some(OverlayGeom::Panel(card, rects, rows, first));
        }
        if self.undo_history.is_some() {
            // Read from the journal every frame, as the task panel's rows are
            // read from the engine: the card keeps a cursor, not the journal.
            let rows = history::rows(&self.journal);
            return Some(OverlayGeom::History(history::geometry(area, bar_top, rows)));
        }
        if let Some(card) = &self.mounts {
            return Some(OverlayGeom::Mounts(crate::mounts::geometry(area, card)));
        }
        if let Some(spot) = &self.spot {
            return Some(OverlayGeom::Spot(spot::geometry(area, bar_top, spot)));
        }
        if let Some(finder) = &self.finder {
            // As many rows as there are, up to the card's cap — an empty
            // result list is a field and a sentence, not a field over eleven
            // rows of nothing.
            return Some(OverlayGeom::Finder(overlay::finder_geometry(
                area,
                finder.hits.len(),
            )));
        }
        if let Some(search) = &self.search {
            // The two left columns only: the live preview is half of what this
            // overlay is for, so the pane showing it stays uncovered.
            let mut geometry = overlay::search_geometry(
                painter,
                layout.parent.left(),
                layout.list.right(),
                layout.parent.top(),
                bar_top - crate::ui::GAP,
                search.mode,
                search.hits.len(),
            );
            if !search.searching() {
                geometry.stop = None;
            }
            return Some(OverlayGeom::Search(Box::new(geometry)));
        }
        None
    }

    /// Whether the card `geometry` was measured for is still the one up.
    fn overlay_up(&self, geometry: &OverlayGeom) -> bool {
        match geometry {
            OverlayGeom::Confirm(_) => matches!(self.dialog, Some(Dialog::Confirm(_))),
            OverlayGeom::Conflict(_) => matches!(self.dialog, Some(Dialog::Conflict(_))),
            OverlayGeom::Bulk(_) => matches!(self.dialog, Some(Dialog::Bulk(_))),
            OverlayGeom::Sync(_) => matches!(self.dialog, Some(Dialog::Sync(_))),
            OverlayGeom::Permissions(_) => matches!(self.dialog, Some(Dialog::Permissions(_))),
            OverlayGeom::Print(_) => matches!(self.dialog, Some(Dialog::Print(_))),
            OverlayGeom::Picker(..) => self.picker.is_some(),
            OverlayGeom::Panel(..) => self.panel.is_some(),
            OverlayGeom::Spot(_) => self.spot.is_some(),
            OverlayGeom::Finder(_) => self.finder.is_some(),
            OverlayGeom::Mounts(_) => self.mounts.is_some(),
            OverlayGeom::Search(_) => self.search.is_some(),
            OverlayGeom::History(_) => self.undo_history.is_some(),
        }
    }

    /// A card button's tooltip: what a press does, and the key that does
    /// the same ([`App::card_button`]).
    fn button_tip(&self, control: Control) -> Option<String> {
        if let (Some(panel), Control::RowButton(offset, slot)) = (&self.panel, control) {
            let rows = self.task_rows();
            let row = rows.get(panel.first + offset)?;
            return Some(match slot {
                0 if row.tone == panel::Tone::Paused => "Resume (p)".to_string(),
                0 => "Pause (p)".to_string(),
                _ => "Cancel (x)".to_string(),
            });
        }
        if let Some(card) = &self.mounts {
            return match control {
                Control::RowButton(offset, slot) => {
                    let item = card.visible_items().get(offset).copied()?;
                    let button = *crate::mounts::row_buttons(card, item).get(slot)?;
                    Some(format!("{} ({})", button.label, button.key))
                }
                Control::CardButton(_) => Some("Refresh (r)".to_string()),
                _ => None,
            };
        }
        if self.search.is_some() {
            return match control {
                Control::RowButton(..) => Some(format!(
                    "Go to its folder ({})",
                    crate::keys::written("alt+enter")
                )),
                Control::CardButton(_) => {
                    Some(format!("Stop ({})", crate::keys::written("ctrl+s")))
                }
                _ => None,
            };
        }
        if let (Some(Dialog::Sync(card)), Control::CardButton(index)) = (&self.dialog, control) {
            let words = match index {
                0 if card.mode == df_core::sync::Mode::Update => "Mirror instead (m)",
                0 => "Update only (m)",
                1 if card.verify == df_core::sync::Verify::Copied => "Verify everything (v)",
                1 => "Verify only what is copied (v)",
                2 if card.content => "Compare by size and date (c)",
                2 => "Compare by contents (c)",
                _ => return None,
            };
            return Some(words.to_string());
        }
        None
    }

    /// A press on one of a card's small buttons ([`Control::RowButton`],
    /// [`Control::CardButton`]): the pointer's copy of a key the card has no
    /// other control for — the task panel's `p` and `x`, the Places card's
    /// `e`, `u`, `d` and `r`, the search panel's `Alt+Enter` and `Ctrl+s`,
    /// the sync card's `m`, `v` and `c`. Each goes through the key's own
    /// path, so a refusal or a toast is the key's.
    fn card_button(&mut self, control: Control, page: usize, now: Instant) {
        use df_core::keymap::Key as K;
        // A click is never a key held down.
        self.key_repeat = false;
        let typed = |c: char| Chord::plain(K::Char(c));
        if self.panel.is_some() {
            if let Control::RowButton(offset, slot) = control {
                let rows = self.task_rows();
                if let Some(panel) = &mut self.panel {
                    panel.select(panel.first + offset, rows.len());
                }
                let command = if slot == 0 {
                    Command::TaskPauseResume
                } else {
                    Command::TaskCancel
                };
                self.overlay_command(command, page, now);
            }
            return;
        }
        if self.mounts.is_some() {
            match control {
                Control::RowButton(offset, slot) => {
                    let Some(card) = &mut self.mounts else { return };
                    let Some(item) = card.visible_items().get(offset).copied() else {
                        return;
                    };
                    let Some(key) = crate::mounts::row_buttons(card, item)
                        .get(slot)
                        .map(|b| b.key)
                    else {
                        return;
                    };
                    card.select(item);
                    self.overlay_key(typed(key), page, now);
                }
                Control::CardButton(_) => self.overlay_key(typed('r'), page, now),
                _ => {}
            }
            return;
        }
        if self.search.is_some() {
            match control {
                Control::RowButton(offset, _) => {
                    let Some(search) = &mut self.search else {
                        return;
                    };
                    // A row of the panel with no hit on it has no folder.
                    if search.first + offset >= search.hits.len() {
                        return;
                    }
                    search.set_cursor(search.first + offset);
                    self.overlay_command(Command::Reveal, page, now);
                }
                Control::CardButton(_) => self.overlay_command(Command::CancelSearch, page, now),
                _ => {}
            }
            return;
        }
        if let (Control::CardButton(index), Some(Dialog::Sync(_))) = (control, &self.dialog) {
            if let Some(key) = crate::sync::SWITCH_KEYS.get(index) {
                self.overlay_key(typed(*key), page, now);
            }
        }
    }

    /// A click on a surface. Pressing a button *is* choosing it — the pointer
    /// does not get a two-step "select, then confirm" the keyboard does not
    /// have.
    fn overlay_click(&mut self, control: Control, double: bool, page: usize, now: Instant) {
        // A card's small buttons do what a key does there, so each is one
        // line here: the row it sits on is chosen first, then its key's work.
        if matches!(control, Control::RowButton(..) | Control::CardButton(_)) {
            self.card_button(control, page, now);
            return;
        }
        // The two overlays with a list of results: a click is "this one", the
        // same as arrowing to it and pressing Enter.
        if self.finder.is_some() || self.search.is_some() {
            // …and the search panel's switch: a click on its unlit half is
            // `Tab` by pointer. The lit half never gets here — it is inert
            // where the press is dispatched, being the mode already on screen.
            let half = match control {
                Control::SearchNames => Some(search::Mode::Names),
                Control::SearchContents => Some(search::Mode::Content),
                _ => None,
            };
            if let (Some(mode), Some(search)) = (half, &mut self.search) {
                search.set_mode(mode, now);
                return;
            }
            let Control::PanelRow(offset) = control else {
                return;
            };
            if let Some(finder) = &mut self.finder {
                finder.cursor = (finder.first + offset).min(finder.hits.len().saturating_sub(1));
                self.finder_submit(page, now);
                return;
            }
            // The panel's `Enter` lists every hit with the cursor on the
            // highlighted one, so a click lists them with it on this one.
            if let Some(search) = &mut self.search {
                search.set_cursor(search.first + offset);
                self.commit_search(now);
            }
            return;
        }
        // The mount card: a click puts the cursor on the row and acts on it,
        // which is the same one-click-is-Enter rule the opener picker follows.
        // The offset counts drawn *rows*, headings and empty states skipped,
        // which is what the card's own `visible_items` lists.
        if self.mounts.is_some() {
            if let Control::PanelRow(offset) = control {
                let Some(card) = &mut self.mounts else { return };
                let Some(item) = card.visible_items().get(offset).copied() else {
                    return;
                };
                card.select(item);
                self.mount_action(now);
            }
            return;
        }
        // The spot's chips are pressed, not selected-then-confirmed: a click on
        // a permission bit flips it, and a click on the checksum starts it.
        if self.spot.is_some() {
            match control {
                Control::Action(index) if index < spot::BITS.len() => {
                    let mode = self
                        .spot
                        .as_ref()
                        .map(|spot| spot::toggle(spot.facts.mode, index));
                    if let (Some(mode), Some(row)) =
                        (mode, self.spot.as_ref().and_then(Spot::perm_row))
                    {
                        // The keyboard follows the pointer: the ring lands on
                        // the chip that was just clicked, so `Space` repeats it.
                        if let Some(spot) = &mut self.spot {
                            spot.select(row);
                            spot.bit = index;
                        }
                        self.set_mode(mode, now);
                    }
                }
                Control::Action(_) => {
                    if let Some(row) = self.spot.as_ref().and_then(Spot::hash_row) {
                        if let Some(spot) = &mut self.spot {
                            spot.select(row);
                        }
                    }
                    self.spot_action(now);
                }
                Control::PanelRow(index) => {
                    if let Some(spot) = &mut self.spot {
                        spot.select(index);
                    }
                }
                // Nothing in the panes and nothing on the menu is reachable
                // while a modal card is up — the hit test above never
                // produces them — and the `×` is closed by `click` itself.
                Control::Row(..)
                | Control::Place(_)
                | Control::PlaceEject(_)
                | Control::Tool(_)
                | Control::EmptyNewFolder
                | Control::Divider(_)
                | Control::Tab(_)
                | Control::TabClose(_)
                | Control::TabNew
                | Control::Crumb(_)
                | Control::SearchNames
                | Control::SearchContents
                | Control::FilterChip
                | Control::TypeChip
                | Control::YankChip
                | Control::MenuItem(_)
                | Control::SubmenuItem(_)
                | Control::MenuButton
                | Control::YankClear
                | Control::YankRow(_)
                | Control::YankRemove(_)
                | Control::CrumbEllipsis
                | Control::Counter
                | Control::GitChip
                | Control::TrashChip
                | Control::SelectedChip
                | Control::VisualChip
                | Control::PickButton
                | Control::CancelButton
                | Control::Close
                | Control::RowButton(..)
                | Control::CardButton(_)
                | Control::WhichKey(_)
                | Control::Toast
                | Control::ToastAction
                | Control::PromptField
                | Control::PathRow(_)
                | Control::BulkTemplate
                | Control::BulkRow(_)
                | Control::BulkCandidate(_)
                | Control::Bar(_) => {}
            }
            return;
        }
        // A candidate in the rename card's `{` list: the pointer's `Tab`.
        if let (Control::BulkCandidate(index), Some(Dialog::Bulk(bulk))) =
            (control, &mut self.dialog)
        {
            bulk.pick(index);
            return;
        }
        match control {
            Control::Action(index) => match &mut self.dialog {
                Some(Dialog::Confirm(_)) => {
                    if index == 0 {
                        self.close_overlay(now);
                    } else {
                        self.submit_overlay(page, now);
                    }
                }
                Some(Dialog::Conflict(conflict)) => {
                    match conflict.answers().get(index) {
                        Some(action) => {
                            conflict.set_action(*action);
                            self.submit_overlay(page, now);
                        }
                        // Past the answers is the apply-to-all toggle.
                        None => conflict.toggle_apply_all(),
                    }
                }
                Some(Dialog::Bulk(_)) | Some(Dialog::Sync(_)) => {
                    if index == 0 {
                        self.close_overlay(now);
                    } else {
                        self.submit_overlay(page, now);
                    }
                }
                Some(Dialog::Permissions(_)) => self.permissions_click(index, now),
                Some(Dialog::Print(_)) => self.print_click(index, now),
                None => {}
            },
            // The offset among the rows drawn, which is what the hit test
            // reports; the resolver, the picker and the task panel turn it
            // into a row of their list from where their view starts.
            Control::PanelRow(index) => {
                if let Some(Dialog::Conflict(conflict)) = &mut self.dialog {
                    let index = conflict.first_visible() + index;
                    let delta = index as isize - conflict.cursor as isize;
                    conflict.move_cursor(delta);
                    return;
                }
                if let Some(picker) = &mut self.picker {
                    picker.set_cursor(picker.first + index);
                    self.submit_overlay(page, now);
                    return;
                }
                // The undo history: a click is the cursor, and a second one
                // is `Enter` on the row the first put it on. Not the first
                // click alone, as the picker's is — a walk of the journal is
                // a dozen files moved, and a slipped click must not be one.
                if self.undo_history.is_some() {
                    let listed = self.history_len();
                    if let Some(card) = &mut self.undo_history {
                        card.select(card.first + index, listed);
                    }
                    if double {
                        self.history_submit(now);
                    }
                    return;
                }
                let rows = self.task_rows();
                if let Some(panel) = &mut self.panel {
                    panel.select(panel.first + index, rows.len());
                }
                // A second click is `p` on the row the first click selected:
                // pause, or resume, whichever the row already says it will do.
                // **Not `x`.** Cancelling is the panel's one destructive key
                // and it has no confirmation; a slipped double click that threw
                // away a copy half way through would be the pointer doing
                // something the keyboard makes you spell out.
                if double {
                    self.pause_selected_task(now);
                }
            }
            Control::Row(..)
            | Control::Place(_)
            | Control::PlaceEject(_)
            | Control::Tool(_)
            | Control::EmptyNewFolder
            | Control::Divider(_)
            | Control::Tab(_)
            | Control::TabClose(_)
            | Control::TabNew
            | Control::Crumb(_)
            | Control::SearchNames
            | Control::SearchContents
            | Control::FilterChip
            | Control::TypeChip
            | Control::YankChip
            | Control::MenuItem(_)
            | Control::SubmenuItem(_)
            | Control::MenuButton
            | Control::YankClear
            | Control::YankRow(_)
            | Control::YankRemove(_)
            | Control::CrumbEllipsis
            | Control::Counter
            | Control::GitChip
            | Control::TrashChip
            | Control::SelectedChip
            | Control::VisualChip
            | Control::PickButton
            | Control::CancelButton
            | Control::Close
            | Control::WhichKey(_)
            | Control::Toast
            | Control::ToastAction
            | Control::PromptField
            | Control::PathRow(_)
            | Control::BulkTemplate
            | Control::BulkRow(_)
            | Control::BulkCandidate(_)
            | Control::RowButton(..)
            | Control::CardButton(_)
            | Control::Bar(_) => {}
        }
    }

    // ── The pointer (PLAN §7.5) ─────────────────────────────────────────────

    /// Keep the top row's clipboard chip — and the tray it opens — in step
    /// with the clipboard.
    ///
    /// Noticed here rather than at each of the several places that can empty
    /// the clipboard — `X`, a paste of a cut, a tab closing under one — so the
    /// chip has exactly one rule and cannot be left behind by a path that
    /// forgot to tell it.
    fn sync_yank(&mut self, now: Instant) {
        self.clamp_tray();
        let cut = self.clipboard.mode == PasteMode::Cut;
        if !self.clipboard.is_empty() {
            let stale = match &self.yank {
                Some(chip) => {
                    chip.leaving.is_some() || chip.cut != cut || chip.paths != self.clipboard.paths
                }
                None => true,
            };
            if stale {
                self.yank = Some(YankChip {
                    paths: self.clipboard.paths.clone(),
                    cut,
                    leaving: None,
                });
            }
            return;
        }
        match &mut self.yank {
            // Emptied: the chip leaves the way every other transient thing in
            // the window does (PLAN §8).
            Some(chip) if chip.leaving.is_none() => {
                chip.leaving = Some(crate::motion::Tween::new(
                    1.0,
                    0.0,
                    CHIP_FADE,
                    crate::motion::Easing::Fade,
                    now,
                ));
            }
            Some(chip) if chip.spent(now) => self.yank = None,
            _ => {}
        }
    }

    /// The same, for the committed filter's chip — here rather than at each of
    /// the several places that can clear a filter, for the same reason.
    fn sync_filter_chip(&mut self, now: Instant) {
        let filter = self.tab().cwd.dir.filter();
        if !filter.is_empty() {
            let stale = match &self.filter_chip {
                Some(chip) => chip.leaving.is_some() || chip.text != filter,
                None => true,
            };
            if stale {
                self.filter_chip = Some(FilterChip {
                    text: filter.to_string(),
                    leaving: None,
                });
            }
            return;
        }
        match &mut self.filter_chip {
            Some(chip) if chip.leaving.is_none() => {
                chip.leaving = Some(crate::motion::Tween::new(
                    1.0,
                    0.0,
                    CHIP_FADE,
                    crate::motion::Easing::Fade,
                    now,
                ));
            }
            Some(chip) if chip.spent(now) => self.filter_chip = None,
            _ => {}
        }
    }

    /// What the filter chip says this frame — the live filter, or the one it is
    /// still fading out. Empty when there is no chip at all.
    fn filter_chip_text(&self) -> &str {
        self.filter_chip
            .as_ref()
            .map(|chip| chip.text.as_str())
            .unwrap_or("")
    }

    /// What the top row's right-hand cluster says this frame.
    fn cluster(&self, now: Instant) -> chrome::Cluster<'_> {
        let dir = &self.tab().cwd.dir;
        chrome::Cluster {
            selected: dir.selected_count(),
            visual: self.visual.as_ref().map(|v| v.selecting),
            yank: self.yank.as_ref().map(|chip| chrome::Yank {
                paths: &chip.paths,
                cut: chip.cut,
                alpha: chip.alpha(now),
                tray: self.tray_open,
            }),
            branch: self.path_bar.2.as_deref(),
            dirty: self.repo_counts,
            position: if dir.is_empty() { 0 } else { dir.cursor() + 1 },
            rows: dir.len(),
            pick: self.pick_button(),
            types: self.type_chip(),
            trash: self.trash_chip().or_else(|| self.snapshot_chip()),
            tools: Some(self.tools()),
        }
    }

    /// The toolbar's buttons as this tab has them: which would do something,
    /// and which view the View button would go to.
    fn tools(&self) -> chrome::Tools {
        let tab = self.tab();
        let can = |command| self.refusal(command).is_none();
        chrome::Tools {
            back: tab.history.can_go_back(),
            forward: tab.history.can_go_forward(),
            // Out of the trash, a search, an archive or a server is up too.
            up: tab.virtual_kind().is_some() || tab.cwd.path().parent().is_some(),
            search: can(Command::SearchName),
            make: can(Command::NewFolder),
            grid: self.view_of() == View::Grid,
        }
    }

    /// What a toolbar button runs: the command its keys run, so that a refusal
    /// and a toast are the key's.
    fn tool_command(tool: chrome::Tool) -> Command {
        match tool {
            chrome::Tool::Back => Command::HistoryBack,
            chrome::Tool::Forward => Command::HistoryForward,
            chrome::Tool::Up => Command::GoUp,
            chrome::Tool::Search => Command::SearchName,
            chrome::Tool::View => Command::ToggleView,
            chrome::Tool::NewFolder => Command::NewFolder,
        }
    }

    /// A toolbar button's tooltip: what it does, and the key that does it.
    fn tool_tip(&self, tool: chrome::Tool) -> String {
        let words = match tool {
            chrome::Tool::Back => "Back",
            chrome::Tool::Forward => "Forward",
            chrome::Tool::Up => "Up one folder",
            chrome::Tool::Search => "Search",
            chrome::Tool::View if self.view_of() == View::Grid => "List view",
            chrome::Tool::View => "Grid view",
            chrome::Tool::NewFolder => "New folder",
        };
        match self.keymap.binding_label(Self::tool_command(tool)) {
            Some(key) => format!("{words} ({key})"),
            None => words.to_string(),
        }
    }

    /// How many lines the top row needs this frame — see [`ui::layout`].
    /// …and it is a **high-water mark for the life of one prompt**, not a
    /// per-keystroke answer.
    ///
    /// Whether the error fits beside the query depends on how much the user has
    /// typed, so a row that shrank the moment it could would grow and collapse
    /// under the fingers — and every pane in the window moves a line each time
    /// it does. Once a prompt has needed two lines it keeps two until it
    /// closes, which is the frame the `_` arm resets it (`delightful-ui` §8).
    fn sync_path_lines(
        &mut self,
        painter: &egui::Painter,
        area: egui::Rect,
        band: Option<ui::TitleBand>,
    ) {
        self.path_lines = match &self.prompt {
            // The help filter is drawn in the sheet's own heading, not here, so
            // it never asks the top row for a second line.
            Some(prompt) if !prompt.kind.anchored() && !prompt.kind.is_help() => self
                .path_lines
                .max(chrome::prompt_lines(
                    painter,
                    prompt,
                    ui::top_row_width(area, band, self.tabs.len() > 1),
                    self.prompt_tail(),
                    self.composing(Field::Prompt(prompt.kind)),
                ))
                .max(1),
            _ => 1,
        };
    }

    /// The directory a non-anchored prompt is about, as the row shows it —
    /// or nothing, for the one prompt whose field already spells it out (see
    /// [`PromptKind::shows_directory`]).
    ///
    /// One function because two callers have to agree: the paint spends this
    /// much of the row on it, and [`App::path_lines`] decides how tall the row
    /// is from what is left.
    fn prompt_tail(&self) -> Option<&str> {
        if self
            .prompt
            .as_ref()
            .is_some_and(|prompt| !prompt.kind.shows_directory())
        {
            return None;
        }
        // The folder, not a search's chip after it: a prompt over the hits
        // is about the root they are named from — where `;` runs, and what a
        // typed path is relative to.
        self.path_bar
            .1
            .iter()
            .rev()
            .find(|crumb| !crate::hits::is_chip(crumb))
            .map(|crumb| crumb.label.as_str())
    }

    /// Rebuild the breadcrumb when the directory has changed under it.
    ///
    /// The crumbs are cached against the path they describe; the **chip is
    /// not**. It is re-derived from the status cache every frame, because it
    /// carries a dirty count that changes while the directory does not — a chip
    /// rebuilt only on navigation would freeze at whatever the repository looked
    /// like when you walked in, which is worse than having no count at all. The
    /// cost is a hash lookup and a short `format!`, and only inside a
    /// repository.
    fn sync_path_bar(&mut self) {
        let cwd = self.cwd();
        // The two virtual locations build their own bars — a service chip and a
        // remote path (PLAN §7.6), or the single word `Trash` (PLAN §7.4).
        // `chrome::crumbs` walks `Path::components`, which would read
        // `sftp://host/srv` as a relative directory called `sftp:` and offer a
        // segment that goes nowhere.
        if let Some(at) = self.remote_at() {
            if self.path_bar.0 != cwd {
                self.repo = None;
                self.path_bar = (cwd, crate::remote::crumbs(&at), None);
            }
            self.path_bar.2 = None;
            self.repo_counts = None;
            return;
        }
        if self.tab().trash.is_some() {
            if self.path_bar.0 != cwd {
                self.repo = None;
                self.path_bar = (cwd, crate::trashview::crumbs(), None);
            }
            self.path_bar.2 = None;
            self.repo_counts = None;
            return;
        }
        // A search's hits end the root's path in a chip that says what was
        // asked and how many came back (PLAN §7.2). The root is the listing's
        // path too, so a commit or a `←` changes the bar without changing the
        // path it is cached against — the chip coming or going is what says
        // it is stale.
        let chip = self
            .tab()
            .hits
            .as_ref()
            .map(|view| view.chip(self.tab().cwd.dir.total()));
        let had_chip = self.path_bar.1.last().is_some_and(crate::hits::is_chip);
        if self.path_bar.0 != cwd || self.path_bar.1.is_empty() || had_chip != chip.is_some() {
            // The one walk up for `.git` per navigation. See [`App::repo`].
            self.repo = df_core::git::repo_root(&cwd);
            self.path_bar = (cwd, chrome::crumbs(&self.cwd()), None);
            if let Some(chip) = &chip {
                self.path_bar.1.push(crate::hits::chip_crumb(chip.clone()));
            }
            // …and the one *request* per navigation. Deliberately here rather
            // than in `repo_status`: a status that fails for good — a corrupt
            // index, a permission problem — stores nothing, so a `repo_status`
            // that asked whenever it found nothing would spawn a `git status`
            // on every frame, which is once per keystroke and once per mouse
            // move. Asking on arrival and on a watch event is the whole
            // schedule.
            if let Some(root) = self.repo.clone() {
                self.git().refresh(&root);
            }
        }
        // The count moves while the walk runs, and the `…` goes when it ends:
        // the chip's words are kept up to date here, once a frame, for the
        // price of a string compare.
        if let (Some(chip), Some(last)) = (chip, self.path_bar.1.last_mut()) {
            if crate::hits::is_chip(last) && last.label != chip {
                last.label = chip;
            }
        }
        self.path_bar.2 = self.branch_chip();
        if self.path_bar.2.is_none() {
            self.repo_counts = None;
        }
    }

    /// The git front end, started the first time a repository is entered.
    ///
    /// Every caller of this has already established that there is a repository
    /// to ask about — see [`App::repo`] — except the spot panel, which asks
    /// about one path and can afford to.
    fn git(&mut self) -> &df_core::git::Git {
        let waker = self.waker.named("git");
        self.git
            .get_or_insert_with(|| df_core::git::Git::start(Arc::new(move || waker.wake())))
    }

    /// What git currently knows about the directory on screen, queueing a first
    /// scan if there has never been one.
    ///
    /// `None` outside a repository *and* while the first scan is still running:
    /// the rows simply have no dots for that half second, which is the correct
    /// picture of what is known.
    ///
    /// **Reads only.** The scan is asked for in [`App::sync_path_bar`] when the
    /// directory changes and in [`App::git_touched`] when something moves; see
    /// the note there for why this one must not ask.
    fn repo_status(&mut self) -> Option<Arc<df_core::git::RepoStatus>> {
        let root = self.repo.clone()?;
        self.git().status(&root)
    }

    /// The breadcrumb's branch chip, or nothing outside a repository.
    ///
    /// The **branch**, not the chip's text: the counts travel beside it in
    /// [`App::repo_counts`] and the chip's `main ·3` is formatted where it is
    /// drawn. That is what lets the tooltip under it break the one number back
    /// down into git's four without parsing the label it just built.
    fn branch_chip(&mut self) -> Option<String> {
        let root = self.repo.clone()?;
        let status = self.repo_status();
        self.repo_counts = status.as_ref().map(|s| s.counts());
        // The porcelain's spelling when there is one, and `HEAD`'s otherwise —
        // a 41-byte read that answers before the worker does, so the chip is
        // there on the first frame in a directory rather than a second later.
        match status.as_ref().and_then(|s| s.branch()) {
            Some(name) => Some(name.to_string()),
            None => self.git().branch(&root),
        }
    }

    /// Tell git something under `dir` moved.
    ///
    /// Called from the watch-driven rescans, which the watcher has already
    /// coalesced; [`df_core::git::Git::refresh`] dedupes again while a scan is
    /// queued or running, so a `cargo build` under the cursor costs one status,
    /// not one per event.
    fn git_touched(&mut self, dir: &Path) {
        let Some(root) = self.repo.clone() else {
            return;
        };
        if !dir.starts_with(&root) {
            return;
        }
        self.git().refresh(&root);
    }

    /// A primary click on something. Returns where it landed, for the ripple.
    fn click(
        &mut self,
        control: Control,
        double: bool,
        pointer: &Pointer,
        geom: &Geom<'_>,
        now: Instant,
    ) -> egui::Rect {
        match control {
            Control::Row(Column::List, index) => {
                let rect = grid::pane_rect(
                    geom.list,
                    geom.grid.as_ref(),
                    geom.list_scroll,
                    index,
                    self.scale,
                );
                // A click is a cursor command made with the hand that scrolled:
                // it ends the scroll and the view comes back to the row.
                self.attach_view();
                if pointer.shift {
                    // Shift-click: the run from the cursor to here, the way
                    // every list in every program extends a selection.
                    self.click_range(index);
                } else if pointer.toggle {
                    // Ctrl-click: this row alone, on or off, leaving the rest
                    // of the selection exactly as it is — or, in a one-file
                    // dialog, moving the one mark there (see `toggle_row`).
                    self.take_clicked_row(index);
                    self.toggle_row(index);
                    self.dir().set_cursor(index);
                } else {
                    self.point_at(index);
                    self.apply_visual();
                    if double {
                        // The second click *opens*, and opening is the openers
                        // path — the same one `Enter` takes, so a directory is
                        // entered and a file is launched by its rule. In a
                        // picker a file is *picked* instead, on its own: see
                        // [`App::open_hovered`].
                        self.open_hovered(now);
                    }
                }
                rect
            }
            Control::Row(Column::Parent, index) => {
                // A click on the parent column is "go there" (PLAN §7.5). One
                // click, not two: the column is a path, and every segment of it
                // is somewhere you have already been.
                let rect = ui::row_rect(
                    geom.parent,
                    geom.parent_scroll,
                    index,
                    self.scale.row_height,
                );
                let target = self
                    .tab()
                    .parent
                    .as_ref()
                    .and_then(|parent| parent.dir.row(index))
                    .filter(|entry| entry.is_dir())
                    .map(|entry| entry.path.clone());
                if let Some(path) = target {
                    self.navigate(path, now);
                }
                rect
            }
            Control::Place(index) => {
                let rect = geom
                    .places
                    .rows
                    .get(index)
                    .map_or(egui::Rect::ZERO, |row| row.rect);
                self.open_sidebar_row(index, now);
                rect
            }
            Control::PlaceEject(index) => {
                let rect = geom
                    .places
                    .rows
                    .get(index)
                    .and_then(|row| row.eject)
                    .unwrap_or(egui::Rect::ZERO);
                self.eject_sidebar_row(index);
                rect
            }
            // A press on the track pages towards it, as every scrollbar does,
            // whichever bar it is. A press on the thumb does nothing yet: it
            // is the start of a drag, which the press site records
            // ([`PressStart::scrollbar`]). A menu's bar is on the menu, so a
            // press there dismisses nothing either.
            Control::Bar(pressed) => {
                let Some(bar) = self.bar_geometry(pressed, geom) else {
                    return egui::Rect::ZERO;
                };
                if let Some(at) = pointer.at.filter(|at| !bar.on_thumb(*at)) {
                    let up = at.y < bar.thumb.top();
                    match pressed {
                        Bar::Pane(column) => {
                            let (visible, columns) = match column {
                                Column::List => (geom.page, geom.grid.map_or(1, |m| m.columns)),
                                Column::Parent => (geom.parent_page, 1),
                            };
                            self.page_scrollbar(column, up, visible, columns, now);
                        }
                        _ => {
                            self.scroll_bar_to(pressed, bar.page(up), geom.which, now);
                        }
                    }
                }
                bar.track
            }
            // A divider takes its press at the press site, with a click count
            // of its own, and never comes here.
            Control::Divider(_) => egui::Rect::ZERO,
            Control::Crumb(index) => {
                let rect = geom.crumbs.get(index).copied().unwrap_or(egui::Rect::ZERO);
                if let Some(crumb) = self.path_bar.1.get(index) {
                    let path = crumb.path.clone();
                    let last = index + 1 == self.path_bar.1.len();
                    // The search chip at the end of a hits listing's path puts
                    // the query back in the panel, to be refined; the root's
                    // own crumb, which is the listing's path too, leaves the
                    // hits for the folder (`navigate` knows).
                    if crate::hits::is_chip(crumb) {
                        self.reopen_search(None, now);
                    } else if path != self.cwd() || self.tab().hits.is_some() {
                        self.navigate(path, now);
                    } else if last && self.tab().virtual_kind().is_none() {
                        // The segment you are already in has nowhere to go, so
                        // it is where you *type* somewhere: the whole path,
                        // selected, ready to be typed over or added to.
                        // Not inside an archive, a server or the trash — their
                        // paths are not ones `Enter` could resolve on this disk.
                        self.open_path_prompt();
                    }
                }
                rect
            }
            // The committed filter's chip re-opens the prompt that set it,
            // seeded with the query — the only way the pointer has of editing
            // something the keyboard typed (PLAN §7.2).
            Control::FilterChip => {
                let rect = geom.top.filter.unwrap_or(egui::Rect::ZERO);
                self.open_prompt(PromptKind::Filter);
                rect
            }
            // The type chip drops the dialog's filters out beneath it. Only
            // ever reached with no menu up — while one is, the hit test
            // answers for the menu alone — so a second press on the chip is
            // spent putting its list away, as the app menu's button's is.
            Control::TypeChip => {
                let rect = geom.top.cluster.types.unwrap_or(egui::Rect::ZERO);
                self.open_types_menu(rect);
                rect
            }
            // The clipboard chip is the pointer's `B`: it opens the tray that
            // lists what the chip is counting, and closes it again. Putting
            // the lot down is the tray's `Clear` — one step further away than
            // a click on the count, which is where a click that throws away a
            // pile built over several folders belongs.
            Control::YankChip => {
                let rect = geom.top.cluster.yank.unwrap_or(egui::Rect::ZERO);
                self.toggle_tray(now);
                rect
            }
            // `4 selected` is the pointer's `Esc`: it clears the selection, and
            // like `Esc` it says so by the chip and the yellow bars going away
            // rather than by a toast about it. A message announcing that a
            // thing you can see has stopped being there is a message nobody
            // reads (PLAN §5).
            Control::SelectedChip => {
                let rect = geom.top.cluster.selected.unwrap_or(egui::Rect::ZERO);
                self.dir().clear_selection();
                rect
            }
            // …and the visual chip is the `Esc` one rung above that: it leaves
            // the run, exactly as [`App::escape`] does.
            Control::VisualChip => {
                let rect = geom.top.cluster.visual.unwrap_or(egui::Rect::ZERO);
                self.visual = None;
                rect
            }
            // The counter says where in the listing you are. `/` is how you go
            // somewhere else in it, so that is what clicking the number opens —
            // the pointer's route to the one verb the number is about.
            Control::Counter => {
                self.open_prompt(PromptKind::FindNext);
                geom.top.cluster.counter
            }
            // The branch chip has a tooltip and no verb. There is no status
            // view in delightfile to open — the breakdown *is* the answer, and
            // it is already under the pointer by the time a click could happen
            // — so the press does nothing rather than doing something arbitrary
            // with the one chip that is a statement of fact. Its rect is
            // returned so the ripple has somewhere to be, but the press router
            // never gets this far: see the guard at the call site.
            Control::GitChip => geom.top.cluster.git.unwrap_or(egui::Rect::ZERO),
            // The trash's weight is the same kind of chip: a fact, and a
            // tooltip for how long the trash keeps things. Inert, by the same
            // guard.
            Control::TrashChip => geom.top.cluster.trash.unwrap_or(egui::Rect::ZERO),
            // A picker's two answers. A disabled pick never gets this far —
            // the press site treats it as inert — but `press_pick` asks again,
            // because a button that is only guarded by where it was clicked
            // is one refactor away from picking nothing.
            Control::PickButton => {
                let rect = geom.top.cluster.pick.unwrap_or(egui::Rect::ZERO);
                self.press_pick(now);
                rect
            }
            Control::CancelButton => {
                let rect = geom.top.cluster.cancel.unwrap_or(egui::Rect::ZERO);
                self.quit = Some(Quit::Silent);
                rect
            }
            // The `…` stands for segments that are not on the row. Its tooltip
            // lists them; clicking it would have to pick one, and there is no
            // honest way to choose.
            Control::CrumbEllipsis => geom.top.ellipsis.unwrap_or(egui::Rect::ZERO),
            // A toast is dismissed by clicking it, and an undo toast's offer is
            // taken by clicking the offer (PLAN §5). The `u` key is still there;
            // this is the same two verbs for the hand that is already on the
            // mouse.
            Control::Toast => {
                self.toasts.dismiss(now);
                geom.toast.map(|g| g.rect).unwrap_or(egui::Rect::ZERO)
            }
            Control::ToastAction => {
                let rect = geom
                    .toast
                    .and_then(|g| g.action)
                    .unwrap_or(egui::Rect::ZERO);
                self.undo(now);
                rect
            }
            Control::Tab(index) => {
                if self.tabs.switch_to(index) {
                    self.tab_changed(now);
                }
                geom.layout
                    .strip
                    .map(|strip| chrome::tab_rects(strip, geom.tabs))
                    .and_then(|rects| rects.get(index).copied())
                    .unwrap_or(egui::Rect::ZERO)
            }
            // The chip's rect rather than the `×`'s: the ripple is drawn on the
            // chip (see [`chrome::tab_strip`]), which is the one the next tab
            // slides into.
            Control::TabClose(index) => {
                let rect = geom
                    .layout
                    .strip
                    .map(|strip| chrome::tab_rects(strip, geom.tabs))
                    .and_then(|rects| rects.get(index).copied())
                    .unwrap_or(egui::Rect::ZERO);
                self.close_tab(index, now);
                rect
            }
            // `t`, through the door the key goes through.
            Control::TabNew => {
                let rect = geom
                    .layout
                    .strip
                    .map(|strip| chrome::tab_new_rect(strip, geom.tabs))
                    .unwrap_or(egui::Rect::ZERO);
                self.run(Command::TabCreate, geom.page, now);
                rect
            }
            Control::MenuItem(_) | Control::SubmenuItem(_) => {
                let rect = geom
                    .menu
                    .as_ref()
                    .and_then(|g| g.rect_of(control))
                    .unwrap_or(egui::Rect::ZERO);
                self.menu_click(control, geom.page, now);
                rect
            }
            // Only ever reached with no menu up: while one is, the hit test
            // answers for the menu alone, so a second press on the button is
            // spent closing its menu rather than opening it again.
            Control::MenuButton => {
                self.open_app_menu();
                geom.top.menu.unwrap_or(self.menu_button)
            }
            Control::Tool(tool) => {
                self.run(Self::tool_command(tool), geom.page, now);
                geom.top.tool(tool).unwrap_or(egui::Rect::ZERO)
            }
            Control::EmptyNewFolder => {
                let button = self.empty_button(geom.list);
                self.run(Command::NewFolder, geom.page, now);
                button.unwrap_or(egui::Rect::ZERO)
            }
            Control::Action(_)
            | Control::PanelRow(_)
            | Control::RowButton(..)
            | Control::CardButton(_)
            | Control::SearchNames
            | Control::SearchContents
            | Control::BulkCandidate(_) => {
                let rect = geom
                    .overlay
                    .as_ref()
                    .and_then(|o| o.rect_of(control))
                    .unwrap_or(egui::Rect::ZERO);
                self.overlay_click(control, double, geom.page, now);
                rect
            }
            // The `×`: `Esc` for the card it is on. A modal card is hit-tested
            // before the help sheet, so when both are up it is the card's.
            Control::Close => match geom.overlay {
                Some(overlay) => {
                    let rect = overlay.rect_of(control).unwrap_or(egui::Rect::ZERO);
                    self.close_overlay(now);
                    rect
                }
                None => {
                    let rect = geom
                        .help
                        .map(chrome::close_button_rect)
                        .unwrap_or(egui::Rect::ZERO);
                    self.close_help();
                    rect
                }
            },
            // A row of the which-key card: its key, pressed into the chord in
            // hand through the keyboard's own router, so `g` `g` goes to the
            // top and a row whose binding goes on brings up the next rows.
            Control::WhichKey(index) => {
                let rect = geom
                    .which
                    .and_then(|which| which.rows.get(index).copied())
                    .unwrap_or(egui::Rect::ZERO);
                if let Some(next) = self.which_rows.get(index).map(|row| row.next) {
                    // A click is never a key held down.
                    self.key_repeat = false;
                    self.route_chord(next, geom.page, now);
                    // …and the card follows it within this frame, as it
                    // follows a key: the frame told it about the chord before
                    // this press was dispatched.
                    self.which.update(self.keys.which_key_due(), now);
                }
                rect
            }
            // The yank tray (PLAN §7.1): `Clear` is the pointer's `X`, a row
            // goes to the file it names, and the `×` takes that file back out.
            Control::YankClear => {
                self.unyank(now);
                geom.tray.clear
            }
            Control::YankRemove(index) => {
                let rect = geom
                    .tray
                    .removes
                    .get(index)
                    .copied()
                    .unwrap_or(egui::Rect::ZERO);
                self.clipboard.remove(self.tray_first + index);
                self.clamp_tray();
                self.mirror_clipboard(now);
                // A name gone from the list is not a scroll, however far the
                // view moves for it ([`crate::scrollbar::Linger`]).
                self.tray_bar = crate::scrollbar::Linger::default();
                rect
            }
            Control::YankRow(index) => {
                let rect = geom
                    .tray
                    .rows
                    .get(index)
                    .copied()
                    .unwrap_or(egui::Rect::ZERO);
                if let Some(path) = self.clipboard.paths.get(self.tray_first + index).cloned() {
                    self.reveal(&path, now);
                }
                rect
            }
            // A folder in the list under `Go to:`: `Enter` on that row.
            Control::PathRow(index) => {
                let rect = self
                    .path_menu
                    .geometry()
                    .and_then(|list| list.rows.get(index).copied())
                    .unwrap_or(egui::Rect::ZERO);
                self.path_menu.light(index);
                if let Some(text) = self.prompt.as_ref().map(|p| p.query().to_string()) {
                    self.submit_prompt(text, now);
                }
                rect
            }
            // The prompt's text takes its press at the press site, with a click
            // count rather than a double flag, and is never routed here.
            Control::PromptField => geom.prompt.map_or(egui::Rect::ZERO, |field| field.rect),
            // …and so does the rename card's text.
            Control::BulkTemplate | Control::BulkRow(_) => geom
                .overlay
                .as_ref()
                .and_then(|o| o.rect_of(control))
                .unwrap_or(egui::Rect::ZERO),
        }
    }

    /// The mouse has named one row, with no modifier: a plain click, or a
    /// right click. The cursor goes to it, and a selection it is **not** part
    /// of is put down — what every other list does, and what makes the verbs
    /// that follow be about the row that was clicked.
    ///
    /// A row that *is* in the selection leaves it alone, because the press may
    /// be the start of dragging all of it, or the menu about all of it. The
    /// click that turns out to be only a click puts it down on the release
    /// ([`PressStart::settles`]). While visual mode is on the selection is the
    /// run's, and moving the cursor is how it is drawn, so nothing is put
    /// down here.
    ///
    /// The keyboard's cursor never does this: `Space` down a list marks files
    /// while the cursor keeps moving, and that has to keep working.
    fn point_at(&mut self, index: usize) {
        if self.visual.is_none() && !self.row_selected(index) {
            self.dir().clear_selection();
        }
        self.dir().set_cursor(index);
        self.clicked = self
            .tab()
            .cwd
            .dir
            .row(index)
            .map(|entry| entry.path.clone());
    }

    /// Whether the list's row `index` is in the selection.
    fn row_selected(&self, index: usize) -> bool {
        let dir = &self.tab().cwd.dir;
        dir.row(index)
            .is_some_and(|entry| dir.is_selected(&entry.name))
    }

    /// `Ctrl`-click on `index`, before it is toggled: with nothing selected
    /// yet, the row clicked just before it joins the selection first.
    ///
    /// The hand that clicked one file and then `Ctrl`-clicked another means
    /// both. The first is only the cursor here, not a selected row, so without
    /// this it would be left behind. Only a row the *mouse* put the cursor on:
    /// where the keyboard left it says nothing about what is wanted.
    fn take_clicked_row(&mut self, index: usize) {
        let clicked = self.clicked.take();
        if self.single_pick() || self.visual.is_some() {
            return;
        }
        let dir = self.dir();
        let cursor = dir.cursor();
        let on_it = dir.cursor_entry().map(|entry| &entry.path) == clicked.as_ref();
        if clicked.is_some() && on_it && cursor != index && dir.selected_count() == 0 {
            dir.toggle_selected(cursor);
        }
    }

    /// Shift-click: select the run between the cursor and `index`.
    ///
    /// The cursor moves to the clicked row afterwards, so a second shift-click
    /// extends from where you just were rather than from where you started —
    /// which is what makes shift-click-shift-click walk a selection down a list.
    fn click_range(&mut self, index: usize) {
        // A dialog that takes one path has no run to extend, so a Shift-click
        // there is a plain click: the cursor moves, and nothing is marked.
        if self.single_pick() {
            self.dir().set_cursor(index);
            self.apply_visual();
            return;
        }
        let dir = self.dir();
        let (from, to) = select::range(dir.cursor(), index);
        dir.select_range(from, to, true);
        dir.set_cursor(index);
    }

    /// Middle click: the row's directory in a new tab (PLAN §7.5), and on a
    /// tab's chip, that tab closed — the browser's gesture, and the one a hand
    /// already on the strip reaches for.
    fn middle_click(&mut self, control: Control, now: Instant) {
        if let Control::Tab(index) | Control::TabClose(index) = control {
            self.close_tab(index, now);
            return;
        }
        let path = match control {
            Control::Row(Column::List, index) => self
                .tab()
                .cwd
                .dir
                .row(index)
                .map(|entry| (entry.path.clone(), entry.is_dir())),
            Control::Row(Column::Parent, index) => self
                .tab()
                .parent
                .as_ref()
                .and_then(|parent| parent.dir.row(index))
                .map(|entry| (entry.path.clone(), entry.is_dir())),
            // A place on this disk; a server or the trash is a view of its own
            // and not a folder a tab can be made on.
            Control::Place(index) => self
                .sidebar_items()
                .into_iter()
                .nth(index)
                .and_then(|item| item.target)
                .filter(|target| target.is_dir())
                .map(|target| (target, true)),
            _ => None,
        };
        // A *file* opens a tab on the directory it is in, with the cursor on
        // it: "open in a new tab" has to mean something for every row, and the
        // only honest reading for a file is "take me there in a new tab".
        let Some((path, is_dir)) = path else { return };
        let (dir, name) = if is_dir {
            (path, None)
        } else {
            match path.parent() {
                Some(parent) => (
                    parent.to_path_buf(),
                    path.file_name().map(|n| n.to_string_lossy().into_owned()),
                ),
                None => return,
            }
        };
        let (mgr, sort) = (self.mgr.clone(), self.sort());
        if !self.tabs.create(dir, &mgr, sort, &self.scanner, now) {
            self.toasts.notice(
                format!("{} tabs is the maximum", crate::tabs::MAX_TABS),
                now,
            );
            return;
        }
        if let Some(name) = name {
            // The scan is in flight, so the cursor is placed the way
            // `delightfile <file>` places it: aimed, and moved by the batch
            // that brings the row.
            self.dir().aim_cursor(name);
            self.attach_view();
        }
        self.visual = None;
        self.rewatch();
    }

    // ── The menus: right-click and the app menu (PLAN §7.5) ─────────────────

    /// Right click: the menu, about whatever row it landed on — or, on the
    /// list's empty space, about the folder.
    fn right_click(
        &mut self,
        at: egui::Pos2,
        over: Option<Control>,
        layout: &ui::Layout,
        now: Instant,
    ) {
        // A crumb's right click is the one verb a path segment has that its
        // left click is not: left goes there, right copies it. No menu for one
        // item — the card would be a card with a single row in it, and the
        // toast already says what happened.
        if let Some(Control::Crumb(index)) = over {
            // The search chip has no path to copy; what it stands for is the
            // query, which is the thing worth having on the clipboard.
            let query = self
                .tab()
                .hits
                .as_ref()
                .map(|view| view.query().to_string());
            if let Some(crumb) = self.path_bar.1.get(index) {
                if let (true, Some(query)) = (crate::hits::is_chip(crumb), query) {
                    self.offer(None, query.as_bytes(), "Copied query".to_string(), now);
                    return;
                }
                let text = crumb.path.to_string_lossy().into_owned();
                self.offer(None, text.as_bytes(), "Copied path".to_string(), now);
            }
            return;
        }
        // Only the list pane has a menu. The parent column's one verb is "go
        // there" and the preview's belong to the file it is showing, and a menu
        // that offered "Move to trash" from either would be a menu about a row
        // the pointer is not on.
        if !layout.list.contains(at) {
            return;
        }
        let Some(Control::Row(Column::List, index)) = over else {
            // Below the rows, between tiles, on the scrollbar: nothing there
            // is a row, so the menu is about the folder, and the cursor stays
            // where the keyboard left it.
            //
            // Except in the trash, which is not a folder anything is made or
            // pasted in: its empty space keeps the trash's own menu, where
            // "Empty trash" — the one verb about the whole place — lives.
            if self.tab().trash.is_some() {
                self.open_menu(at);
            } else {
                self.open_folder_menu(at);
            }
            return;
        };
        // The menu is about the row it opened on, so the row becomes the
        // cursor first — otherwise "Rename" would rename something else — and
        // a selection it is not part of is put down, or "Move to trash" would
        // be about files the hand is nowhere near.
        self.point_at(index);
        self.apply_visual();
        self.open_menu(at);
    }

    /// One frame of a text selection dragged from a press in the prompt's
    /// text: the selection runs from where the press left the anchor to the
    /// character the pointer has reached.
    ///
    /// Held past either edge of the field, the text scrolls that way at a pace
    /// set by how far out the hand is ([`crate::mouse::field_scroll`]), and the
    /// selection ends at the character that has come to the edge — so the
    /// selection grows as the line goes by, and the caret stays in view. The
    /// pointer's *x* alone is read: a drag that wanders down over the listing
    /// is still selecting along the line.
    fn drag_text(&mut self, at: egui::Pos2, geom: &Geom<'_>, now: Instant) {
        let focused = self.window_focused;
        let press = self
            .press
            .as_mut()
            .and_then(|press| press.in_prompt.as_mut());
        let (Some(field), Some(prompt), Some(press)) = (geom.prompt, self.prompt.as_mut(), press)
        else {
            return;
        };
        let travel = crate::mouse::field_scroll(
            field.rect,
            at.x,
            now.saturating_duration_since(press.ticked),
        );
        press.ticked = now;
        let scrolled = field.scrolled(field.scroll + travel);
        // Frames only while there is line left to bring in on the side the
        // hand is on, and only for a window that has the keyboard — the
        // band's rule, for the band's reason.
        let room = if at.x > field.rect.right() {
            field.scroll < field.most_scroll()
        } else if at.x < field.rect.left() {
            field.scroll > 0.0
        } else {
            false
        };
        press.scrolling = focused && room;
        prompt.scroll = scrolled.scroll;
        let x = at.x.clamp(field.rect.left(), field.rect.right());
        prompt.drag_to(scrolled.boundary_at(x));
    }

    /// The wheel over an open card, or the help sheet, spent on its list —
    /// `owner` is [`wheel_owner`]'s answer — through the scroll its keys and
    /// its bar go through, so the bar lingers after it as after them. Returns
    /// whether a card's list moved, so the card is measured again before
    /// anything reads it.
    fn card_wheel(
        &mut self,
        owner: WheelOwner,
        points: f32,
        overlay: &Option<OverlayGeom>,
        now: Instant,
    ) -> bool {
        use crate::scrollbar::Surface;
        match owner {
            WheelOwner::Card(Surface::Palette) => self
                .finder
                .as_mut()
                .is_some_and(|finder| finder.wheel(points, now)),
            WheelOwner::Card(Surface::Tasks) => {
                let rows = self.task_rows().len();
                self.panel
                    .as_mut()
                    .is_some_and(|panel| panel.wheel(points, rows, now))
            }
            WheelOwner::Card(Surface::Mounts) => self
                .mounts
                .as_mut()
                .is_some_and(|card| card.wheel(points, now)),
            WheelOwner::Card(Surface::Picker) => self
                .picker
                .as_mut()
                .is_some_and(|picker| picker.wheel(points, now)),
            WheelOwner::Card(Surface::Spot) => self
                .spot
                .as_mut()
                .is_some_and(|spot| spot.wheel(points, now)),
            WheelOwner::Card(Surface::History) => {
                let rows = self.history_len();
                self.undo_history
                    .as_mut()
                    .is_some_and(|card| card.wheel(points, rows, now))
            }
            WheelOwner::Card(Surface::Sync) => self.sync_wheel(points),
            WheelOwner::Card(Surface::Confirm | Surface::Conflict) | WheelOwner::Bulk => {
                match &mut self.dialog {
                    Some(Dialog::Confirm(confirm)) => confirm.wheel(points, now),
                    Some(Dialog::Conflict(conflict)) => conflict.wheel(points, now),
                    Some(Dialog::Bulk(bulk)) => {
                        let before = bulk.first;
                        bulk.wheel(crate::mouse::wheel_rows(points, dialog::BULK_ROW));
                        bulk.first != before
                    }
                    _ => false,
                }
            }
            WheelOwner::Card(Surface::Search) => match (&mut self.search, overlay) {
                (Some(search), Some(OverlayGeom::Search(geometry))) => {
                    let rows = crate::mouse::wheel_rows(points, geometry.row_height());
                    search.wheel(rows, geometry.page(), now)
                }
                _ => false,
            },
            // The sheet is laid out from its own state further down the
            // frame, and is not measured for the hit test by its lines.
            WheelOwner::Card(Surface::Help) => {
                let lines = self.help_line_count;
                let page = self.help_rows;
                if let Some(help) = &mut self.help {
                    help.wheel(points, lines, page, now);
                }
                false
            }
            // Spent where the frame measures them: the menu, the tray, the
            // which-key card and the folders under `Go to:`.
            WheelOwner::Card(Surface::Tray | Surface::WhichKey | Surface::Paths)
            | WheelOwner::Menu
            | WheelOwner::Submenu
            | WheelOwner::Pane
            | WheelOwner::Spent => false,
        }
    }

    /// Hand the rename card what this frame measured (how many rows fit, how
    /// far its two caret lines are scrolled), then let a thumb in the hand
    /// scroll its list. Returns whether the list moved, so the card is
    /// measured again before anything reads it. The wheel over the card is
    /// spent with every other card's ([`App::card_wheel`]).
    fn bulk_layout(&mut self, pointer: &Pointer, overlay: &Option<OverlayGeom>) -> bool {
        let (Some(OverlayGeom::Bulk(geometry)), Some(Dialog::Bulk(bulk))) =
            (overlay, &mut self.dialog)
        else {
            return false;
        };
        bulk.settle_layout(
            geometry.visible,
            geometry.template_scroll,
            geometry.row_scroll,
        );
        let before = bulk.first;
        // The thumb follows the hand with no slide, as a pane's does: the
        // offset it was taken at keeps it under the pointer.
        let grab = self
            .press
            .and_then(|press| press.scrollbar)
            .filter(|(bar, _)| *bar == Bar::Bulk)
            .map(|(_, grab)| grab);
        if let (true, Some(at), Some(grab), Some(bar)) =
            (pointer.down, pointer.at, grab, geometry.bar)
        {
            bulk.scroll_to(bar.first_at(at.y - grab).round() as usize);
        }
        bulk.first != before
    }

    /// A press in the rename card's template field or on one of its rows,
    /// turned from a point into a character by the painter that drew the line.
    ///
    /// Measured on the line as drawn, with what an input method is composing
    /// in it: the template's, or the primary caret's row's, as the painter
    /// puts it there.
    fn bulk_press(
        &mut self,
        control: Control,
        at: egui::Pos2,
        clicks: u8,
        pointer: &Pointer,
        painter: &egui::Painter,
        overlay: &Option<OverlayGeom>,
    ) {
        let template = self
            .composing(Field::Bulk(crate::bulk::Focus::Template))
            .cloned();
        let rows = self
            .composing(Field::Bulk(crate::bulk::Focus::Rows))
            .cloned();
        let (Some(OverlayGeom::Bulk(geometry)), Some(Dialog::Bulk(bulk))) =
            (overlay, &mut self.dialog)
        else {
            return;
        };
        match control {
            Control::BulkTemplate => {
                let caret = bulk.template.cursor();
                let (shown, splice) = Splice::of(bulk.template.text(), caret, template.as_ref());
                let origin = geometry.template_origin;
                let col = dialog::bulk_col_at(painter, &shown, splice, origin, at.x);
                let under = dialog::bulk_char_at(painter, &shown, splice, origin, at.x);
                bulk.click_template(col, under, clicks, pointer.shift);
            }
            Control::BulkRow(slot) => {
                let Some(row) = geometry.rows.get(slot) else {
                    return;
                };
                let line = bulk.editor.line(row.index).unwrap_or("");
                let primary = bulk.editor.primary().head;
                let composition = rows.as_ref().filter(|_| primary.row == row.index);
                let (shown, splice) = Splice::of(line, primary.col, composition);
                let col = dialog::bulk_col_at(painter, &shown, splice, row.origin, at.x);
                let under = dialog::bulk_char_at(painter, &shown, splice, row.origin, at.x);
                let pos = df_core::rename::editor::Pos {
                    row: row.index,
                    col,
                };
                bulk.click_row(pos, under, clicks, pointer.shift, pointer.alt);
            }
            _ => {}
        }
    }

    /// One frame of a selection dragged from a single press in the rename
    /// card: along the template, or along the row the press was on, whatever
    /// row the pointer has wandered over since. Measured on the line as
    /// drawn, as [`App::bulk_press`] measures.
    fn drag_bulk(
        &mut self,
        painter: &egui::Painter,
        at: Option<egui::Pos2>,
        overlay: &Option<OverlayGeom>,
    ) {
        let (Some(at), Some(1)) = (at, self.press.and_then(|press| press.in_bulk)) else {
            return;
        };
        let template = self
            .composing(Field::Bulk(crate::bulk::Focus::Template))
            .cloned();
        let rows = self
            .composing(Field::Bulk(crate::bulk::Focus::Rows))
            .cloned();
        let (Some(OverlayGeom::Bulk(geometry)), Some(Dialog::Bulk(bulk))) =
            (overlay, &mut self.dialog)
        else {
            return;
        };
        match bulk.focus {
            crate::bulk::Focus::Template => {
                let caret = bulk.template.cursor();
                let (shown, splice) = Splice::of(bulk.template.text(), caret, template.as_ref());
                let origin = geometry.template_origin;
                let col = dialog::bulk_col_at(painter, &shown, splice, origin, at.x);
                bulk.drag_template(col);
            }
            crate::bulk::Focus::Rows => {
                let index = bulk.editor.primary().anchor.row;
                let Some(row) = geometry.row(index) else {
                    return;
                };
                let line = bulk.editor.line(index).unwrap_or("");
                let primary = bulk.editor.primary().head;
                let composition = rows.as_ref().filter(|_| primary.row == index);
                let (shown, splice) = Splice::of(line, primary.col, composition);
                let col = dialog::bulk_col_at(painter, &shown, splice, row.origin, at.x);
                bulk.drag_row(col);
            }
        }
    }

    /// The drag that owns the pointer until the button comes up, if one does:
    /// a band select, a text selection from the prompt, or a scrollbar's thumb
    /// in the hand. While one does, nothing but its own target answers the
    /// pointer ([`select::gesture_filter`]).
    fn gesture(&self) -> Option<select::Gesture> {
        if self.band.is_some() {
            Some(select::Gesture::Band)
        } else if self
            .press
            .is_some_and(|press| press.in_prompt.is_some() || press.in_bulk.is_some())
        {
            Some(select::Gesture::Text)
        } else if let Some(which) = self.dividers.dragging() {
            Some(select::Gesture::Divider(which))
        } else {
            self.held_bar().map(select::Gesture::Bar)
        }
    }

    // ── Band select (PLAN §7.5) ─────────────────────────────────────────────

    /// Whether a press at `at` may start a band select: the rules
    /// [`PressStart::band_origin`] records, in one place.
    ///
    /// `over` is what the hit test found under the press, and `toggle` is
    /// whether `Ctrl` was held.
    fn band_origin(
        &self,
        at: egui::Pos2,
        over: Option<Control>,
        geom: &Geom<'_>,
        toggle: bool,
    ) -> bool {
        // Anything the hit test answers is a control, and a press on a control
        // is that control's — including the list's own rows, whose drag is a
        // file drag (or, with a modifier, a band that `band_on_row` starts).
        // A modal card and the help sheet make everything behind them inert,
        // and a band drawn under one would be selecting rows nobody can see.
        // The tray's card is the same, over the part of it that is not a
        // control — its padding, and the label in its header.
        let covered = geom.overlay.is_some() || self.help.is_some() || geom.tray.contains(at);
        if over.is_some() || covered {
            return false;
        }
        let layout = geom.layout;
        if layout.list.contains(at) {
            return true;
        }
        if layout.in_parent(at) {
            // **Below the parent's rows only.** A row there is clicked to go
            // somewhere, on mouse-down, so a drag cannot start from one — and
            // the thin margins beside a row are too close to it to be a place
            // anybody aims a band from on purpose.
            let rows = self.tab().parent.as_ref().map_or(0, |p| p.dir.len());
            let below = match rows {
                0 => geom.parent.top(),
                rows => ui::row_rect(
                    geom.parent,
                    geom.parent_scroll,
                    rows - 1,
                    self.scale.row_height,
                )
                .bottom(),
            };
            return at.y >= below;
        }
        if layout.in_preview(at) {
            // The transport strip, while it is up. The press site has already
            // given the scrubber and the button to `media_pointer`; the rest of
            // the strip (its timecodes) is still the strip, and a band that
            // started on the controls' own plate would read as a mis-aimed
            // seek.
            let content = ui::content_rect(layout.preview);
            if self.transport_hits.is_some() && crate::playback::strip::rect(content).contains(at) {
                return false;
            }
            // A picture zoomed past fit is dragged to pan it, and `Ctrl`+drag
            // on any picture is the zoom (`preview::gesture`'s pinch stand-in):
            // either way the drag is already the picture's. At fit, with no
            // modifier, the gesture has nothing to do with a drag — it commits
            // to `Inert` — so the band may have it.
            let on_picture = self
                .preview
                .picture_geometry()
                .is_some_and(|(content, _)| content.contains(at));
            return !(on_picture && (self.preview.is_zoomed() || toggle));
        }
        false
    }

    /// The pointer has moved with the button down.
    fn drag(&mut self, at: Option<egui::Pos2>, geom: &Geom<'_>, now: Instant) {
        let (Some(at), Some(press)) = (at, self.press) else {
            // No pointer to aim a band with this frame, so nothing for it to
            // scroll towards: it must not go on asking for frames it will not
            // use (see [`select::Band::scrolling`]).
            if let Some(band) = &mut self.band {
                band.scrolling = false;
            }
            // …and the same for a text selection.
            if let Some(field) = self.press.as_mut().and_then(|p| p.in_prompt.as_mut()) {
                field.scrolling = false;
            }
            return;
        };
        // A tab in the hand owns the gesture: the pointer is carrying a chip,
        // not drawing a band and not holding files.
        if self.tab_drag.is_some() {
            self.carry_tab(at, geom.layout.strip, now);
            return;
        }
        // …and so does a divider, which has already been moved this frame,
        // before the panes were measured.
        if self.dividers.dragging().is_some() {
            return;
        }
        // A press in the prompt's text owns it too (see
        // [`PressStart::in_prompt`]).
        if let Some(field) = press.in_prompt {
            if field.clicks == 1 {
                self.drag_text(at, geom, now);
            }
            return;
        }
        // …and the rename card's text, which is moved where the painter is
        // to hand ([`App::drag_bulk`]).
        if press.in_bulk.is_some() {
            return;
        }
        // …and so does a scrollbar's thumb, which has already been moved this
        // frame, before the rows were measured ([`App::hold_scrollbar`],
        // [`App::hold_bar`]). No band and no file drag from the bar, whichever
        // way the hand goes.
        if press.scrollbar.is_some() {
            return;
        }
        if !press.dragging {
            if (at - press.at).length() < crate::mouse::DRAG_THRESHOLD {
                return;
            }
            if let Some(press) = &mut self.press {
                press.dragging = true;
            }
            if let (Some(index), Some(strip)) = (press.on_tab, geom.layout.strip) {
                // PLAN §2: "drag a tab out to spawn a window". The chip is
                // picked up here and the decision is made on release, by
                // [`crate::window::release`].
                self.begin_tab_drag(index, press.at, at, strip, now);
                return;
            }
            if let Some(chip) = press.on_yank {
                // PLAN §7.1: "drag the whole yank as one payload". The same
                // drag machinery, given a different set of paths — so the
                // ghost, the target highlighting, the modifier badges, the
                // spring-back and the Wayland hand-off are all the ones that
                // already work.
                self.drag_clipboard(chip, at, now);
                return;
            }
            if press.on_row && !press.band_on_row {
                // **The seam.** A plain drag that began on a row is a *file*
                // drag, never a band select: a drag from a row is how every
                // file manager moves files. Only a modifier held at the press
                // turns it into a band (see [`PressStart::band_on_row`]).
                self.begin_drag(
                    press.at,
                    at,
                    geom.list,
                    geom.list_scroll,
                    geom.grid.as_ref(),
                    now,
                );
                return;
            }
            if !press.band_origin && !press.band_on_row {
                return;
            }
            // A dialog that takes one path has no use for a rectangle of
            // them: the drag that would have drawn one does nothing — no band,
            // no rows marked. What the press already did on mouse-down (the
            // cursor, a `Ctrl`-click's mark) stands. It still ends the click
            // run, for the reason a band does below: in a picker the second
            // half of a double click is a *pick*, and a drag is not a click.
            if self.single_pick() {
                self.clicks.reset();
                return;
            }
            // A plain band is a new selection. From the list's own empty space
            // the press has put the old one down already; from the panes beside
            // it, where a press alone says nothing about the list, this does.
            if press.fresh {
                self.dir().clear_selection();
            }
            self.band = Some(select::Band::new(press.at, press.list_scroll, now));
            // A band is not a click. The press that began it — a `Ctrl`-press
            // on a row, say — must not stand as the first half of a double
            // click with whatever the hand does after letting go.
            self.clicks.reset();
        }
        self.tick_band(at, geom, now);
    }

    /// One frame of a live band: scroll the list if the band is hanging over
    /// its edge, then select the rows the rectangle covers.
    ///
    /// The scroll goes through [`crate::tab::Listing::wheel`], like the file
    /// drag's (see [`App::autoscroll`]): it carries the sub-row remainder,
    /// eases the rows over the wheel's glide rather than jumping them, and
    /// detaches the view so the scrolloff rule does not drag it straight back
    /// to the cursor. The view is left where the band took it when the band
    /// ends, as it is after the wheel — the rows just selected are the rows
    /// being looked at.
    ///
    /// The rows are read at this frame's drawn scroll position, the one the
    /// paint uses, so what is selected is always what the rectangle is seen to
    /// cover; the travel this frame asks for shows up in the next.
    fn tick_band(&mut self, at: egui::Pos2, geom: &Geom<'_>, now: Instant) {
        let columns = geom.grid.map_or(1, |metrics| metrics.columns);
        let row_height = self.scale.row_height;
        let focused = self.window_focused;
        let Some(band) = self.band.as_mut() else {
            return;
        };

        // Hanging over the top or bottom edge of the list pane, wherever along
        // the panes the pointer is: the list scrolls towards it, faster the
        // further out it is (`mouse::band_scroll`). Frames are asked for only
        // while that has somewhere to go, and never for a window that has lost
        // the keyboard — a band whose release went to another window would
        // otherwise hold this one at the refresh rate indefinitely (PLAN §1).
        let rate = crate::mouse::band_scroll(geom.layout.list, at.y);
        let travel =
            crate::mouse::band_scroll_rows(rate, now.saturating_duration_since(band.ticked));
        band.ticked = now;
        let cwd = &mut self.tabs.active_mut().cwd;
        band.scrolling = focused && rate != 0.0 && cwd.can_scroll(rate, geom.page, columns);
        // The same rule the wheel follows: a scroll that actually moved the
        // view cancels a pending aim, and one that moved nothing does not.
        if band.scrolling && cwd.wheel(travel, geom.page, columns, now) {
            cwd.dir.cancel_aim();
        }

        // The rectangle is window space, from the origin to the pointer. Each
        // corner is clipped to the list as it was when it was placed and the
        // origin is carried along with the rows the list has scrolled since
        // the press (`mouse::band_span`): that is what lets a band start in
        // another pane, and what keeps the rows it scrolled past in it.
        let origin = crate::mouse::Corner {
            at: band.origin,
            scroll: band.scroll,
        };
        let pointer = crate::mouse::Corner {
            at,
            scroll: geom.list_scroll,
        };
        let count = cwd.dir.len();
        let run = match &geom.grid {
            Some(metrics) => {
                grid::band_items(geom.list, metrics, geom.list_scroll, count, origin, pointer)
            }
            None => crate::mouse::band_rows(
                geom.list,
                geom.list_scroll,
                count,
                row_height,
                origin,
                pointer,
            ),
        };
        self.apply_band(run);
    }

    /// Bring the selection in line with the band, live.
    ///
    /// The same arithmetic visual mode uses ([`select::range_delta`]), and for
    /// the same reason: a band that shrinks has to hand back a selection that
    /// was there before the drag started, not clear it.
    fn apply_band(&mut self, run: Option<(usize, usize)>) {
        let Some(band) = self.band.as_mut() else {
            return;
        };
        let dir = &mut self.tabs.active_mut().cwd.dir;
        match run {
            Some(wanted) => {
                let (leaving, entering) = select::range_delta(band.applied, wanted);
                for position in leaving {
                    let Some(name) = dir.row(position).map(|entry| entry.name.clone()) else {
                        continue;
                    };
                    let was = band.was_selected(&name).unwrap_or(false);
                    dir.select_range(position, position, was);
                }
                for position in entering {
                    let Some(name) = dir.row(position).map(|entry| entry.name.clone()) else {
                        continue;
                    };
                    band.remember(&name, dir.is_selected(&name));
                    dir.select_range(position, position, true);
                }
                band.applied = Some(wanted);
            }
            // The band has left the listing entirely — dragged above the first
            // row, or into a directory that has none.
            None => {
                if let Some((from, to)) = band.applied.take() {
                    for position in from..=to {
                        let Some(name) = dir.row(position).map(|entry| entry.name.clone()) else {
                            continue;
                        };
                        let was = band.was_selected(&name).unwrap_or(false);
                        dir.select_range(position, position, was);
                    }
                }
            }
        }
    }

    /// `Esc` mid-drag: every row the band touched goes back to what it was.
    fn cancel_band(&mut self) {
        let Some(band) = self.band.take() else { return };
        let dir = &mut self.tabs.active_mut().cwd.dir;
        for (name, was) in &band.prior {
            if let Some(position) = dir.position_of(name) {
                dir.select_range(position, position, *was);
            }
        }
        // The press is spent as well, or letting go would start it again.
        self.press = None;
    }

    // ── The frame ───────────────────────────────────────────────────────────

    /// How the panes share the window this frame ([`ui::Split`]).
    fn split(&self, now: Instant) -> ui::Split {
        self.dividers.split(now)
    }

    /// Fold `side` away, or open it again: a double click on its divider,
    /// or `toggle-parent` / `toggle-preview`. Written through the state
    /// file's debounce, like everything else it keeps.
    fn toggle_pane(&mut self, side: Side, now: Instant) {
        if let Some(panes) = self.dividers.toggle(side, now) {
            self.state.set_panes(panes);
            self.state_changed(now);
        }
    }

    /// `reset-panes`: both dividers back where the config's `ratio` puts
    /// them and both side panes open, sliding there — and written, so the
    /// next window opens there too.
    fn reset_panes(&mut self, now: Instant) {
        let panes = self.dividers.reset(now);
        self.state.set_panes(panes);
        self.state_changed(now);
    }

    // ── Light and dark ──────────────────────────────────────────────────────

    /// The side the window should be on: the one the session asked for, or,
    /// following the desktop, the one it last said.
    fn appearance(&self) -> Appearance {
        match self.theme_mode {
            ThemeMode::Dark => Appearance::Dark,
            ThemeMode::Light => Appearance::Light,
            ThemeMode::Auto => self.desktop_side,
        }
    }

    /// Start asking the desktop, if this session follows it and can ask,
    /// and nobody is asking — no watcher yet, or one whose line has gone.
    ///
    /// `eager` is somebody asking (startup, `theme-auto`), which starts one
    /// whenever there is none listening. Otherwise a dead watcher is replaced
    /// only once [`crate::appearance::RETRY`] has passed since it was started,
    /// so a bus that refuses at once costs a thread per ten seconds of
    /// activity rather than one per frame. A live watcher stays: a
    /// `theme-dark` and then a `theme-auto` should land on the desktop's side
    /// at once, not after a second round trip.
    fn follow_desktop(&mut self, eager: bool, now: Instant) {
        let Some(connect) = self.desktop_bus.clone() else {
            return;
        };
        if self.theme_mode != ThemeMode::Auto {
            return;
        }
        let due = match &self.desktop {
            None => true,
            Some(desktop) => {
                desktop.link() == crate::appearance::Link::Gone
                    && (eager
                        || now.saturating_duration_since(desktop.started())
                            >= crate::appearance::RETRY)
            }
        };
        if due {
            let waker = self.waker.named("desktop");
            self.desktop = Some(crate::platform::appearance::Desktop::watch_over(
                connect,
                Arc::new(move || waker.wake()),
            ));
        }
    }

    /// A watcher whose line has gone is started again — the frame after a
    /// bell, or any other frame, once it is due. Nothing schedules a frame
    /// for this: a window at rest with a dead bus stays at rest, and the next
    /// thing that wakes it asks again (PLAN §1).
    fn revive_desktop(&mut self, now: Instant) {
        self.follow_desktop(false, now);
    }

    /// `theme-auto`'s toast, once the watcher can say what it is following:
    /// the side, while it is listening and has heard; that the desktop could
    /// not be reached, when its line has gone. Nothing while it is still
    /// connecting. Returns whether a toast went up.
    fn announce_following(&mut self, now: Instant) -> bool {
        if !self.announce_follow {
            return false;
        }
        let side = self.appearance().name();
        let message = match self.desktop.as_ref().map(|d| (d.link(), d.heard())) {
            Some((crate::appearance::Link::Listening, true)) => {
                format!("Following the desktop ({side})")
            }
            Some((crate::appearance::Link::Starting | crate::appearance::Link::Listening, _)) => {
                return false;
            }
            Some((crate::appearance::Link::Gone, _)) | None => {
                format!("Could not reach the desktop's light or dark setting — staying {side}")
            }
        };
        self.announce_follow = false;
        self.toasts.notice(message, now);
        true
    }

    /// The desktop said which side it prefers. Heard whatever the session's
    /// mode — so `theme-auto` later starts from the latest word — and acted on
    /// only while following it. Returns whether the window turned.
    fn desktop_said(&mut self, scheme: crate::appearance::Scheme) -> bool {
        self.desktop_side = scheme.appearance();
        self.apply_appearance()
    }

    /// `theme-auto`, `theme-dark` and `theme-light`: this session's side,
    /// over `[flavor] mode`, until it quits.
    fn set_theme_mode(&mut self, mode: ThemeMode, now: Instant) {
        self.theme_mode = mode;
        self.follow_desktop(true, now);
        self.apply_appearance();
        // Following is announced when it is known what is being followed: at
        // once for a watcher already listening, and otherwise when the one
        // this has just started is listening or has failed — "following the
        // desktop (dark)" said of a line that is not there would be a claim
        // the window cannot keep.
        self.announce_follow = mode == ThemeMode::Auto;
        match mode {
            ThemeMode::Auto => {
                self.announce_following(now);
            }
            ThemeMode::Dark => self.toasts.notice("Dark theme", now),
            ThemeMode::Light => self.toasts.notice("Light theme", now),
        }
    }

    /// Put the window on the side it should be on. Returns whether it moved.
    ///
    /// **One frame, no crossfade.** The palette is replaced whole, and since
    /// every painter asks it for its colours every frame, the next frame is
    /// entirely the other side — the panes, the chrome, the cards, the
    /// scrims, the git dots and the highlighted text. What remains is the
    /// handful of things that *hold* a colour across frames rather than asking
    /// for one, and each is turned here:
    ///
    /// - the surface's clear colour, and the window's own light/dark hint to
    ///   the compositor for any decorations it draws;
    /// - a document page, which is a picture with the palette baked into it —
    ///   the preview pane sees the new ink on this frame and redraws the page
    ///   (`preview::Pane::sync_doc`).
    ///
    /// Everything prepared off-thread for text and markdown is colourless
    /// (token kinds and blocks, coloured at paint), so none of it is redone.
    fn apply_appearance(&mut self) -> bool {
        let next = Palette::from_theme(&self.theme, self.appearance());
        if next == self.palette {
            return false;
        }
        self.palette = next;
        // The seven colour tags are the palette's and turn with it; a
        // `[tags]` line naming a palette colour is resolved again on the new
        // side, and a hex stays what it was.
        self.tag_colors =
            crate::tags::TagColors::new(&self.config.tags, &self.theme, self.appearance());
        // A ghost in the hand needs nothing: its icon is drawn each frame
        // from what was picked up ([`Face`]).
        if let Some(gfx) = &mut self.gfx {
            gfx.set_clear(next.base);
        }
        self.window_theme();
        true
    }

    /// Tell the window which side it is on, for whatever the compositor or a
    /// client-side frame draws around it.
    fn window_theme(&self) {
        if let Some(gfx) = &self.gfx {
            crate::platform::window::set_theme(
                &gfx.window,
                if self.palette.light {
                    winit::window::Theme::Light
                } else {
                    winit::window::Theme::Dark
                },
            );
        }
    }

    /// Whether the preview pane is open. A folded one does no work at all —
    /// nothing is read, decoded, probed or played for it — and the keys that
    /// drive it say so rather than acting on a pane nobody can see.
    fn preview_open(&self) -> bool {
        !self.dividers.collapsed(Side::Preview)
    }

    /// Everything this frame draws. One `&mut Ui` covering the window; painting
    /// is done through the painter rather than egui widgets, because the whole
    /// visual language (PLAN §8) is hand-drawn — rows, ripples, scrims — and
    /// mixing in a widget theme would only be a second set of rules to fight.
    fn frame(&mut self, ui: &mut egui::Ui) {
        self.frame_at(ui, Instant::now());
    }

    /// [`App::frame`] at `now`, which is the clock every animation in it is
    /// sampled at. Apart so a test can step an animation a frame at a time
    /// without sleeping through it.
    fn frame_at(&mut self, ui: &mut egui::Ui, now: Instant) {
        let area = ui.max_rect();
        let painter = ui.painter().clone();
        painter.rect_filled(area, 0, self.palette.crust);
        // The band the title bar shares with the chrome, where the platform
        // has one (W4.39): asked each frame, since maximizing the window or
        // moving it to another screen changes it.
        let band = self
            .gfx
            .as_ref()
            .and_then(|gfx| crate::platform::window::title_band(&gfx.window));

        // Layout first: a page is however many rows fit, so the keys cannot be
        // routed until the panes have been measured. It is measured *again*
        // afterwards, because `t` and `Ctrl+w` change whether there is a tab
        // strip and therefore how tall the panes are — painting this frame with
        // the pre-keystroke geometry would leave the strip a frame behind the
        // key that asked for it, on a frame nothing would follow.
        self.sync_path_lines(&painter, area, band);
        // The window's own width decides which side panes there is room for,
        // before anything is measured by them.
        self.dividers.fit(ui::usable_width(area), now);
        let layout = ui::layout(
            area,
            &self.split(now),
            self.tabs.len() > 1,
            self.path_lines,
            band,
        );
        // How the list pane is drawn, published to the two things that run
        // *before* the pane is measured: the cursor commands and the wheel.
        let first_metrics = self
            .is_grid()
            .then(|| grid::metrics(ui::content_rect(layout.list).width()));
        self.columns = first_metrics.as_ref().map(|m| m.columns).unwrap_or(1);
        // The step this tab is at, published before anything measures a row:
        // the parent column and the list pane both draw at it, and beside a
        // grid it is the largest list step (see [`ui::Scale`]).
        self.scale = ui::Scale::new(self.scale_of());
        self.pane_step = grid::pane_step(first_metrics.as_ref(), self.scale);
        let page =
            crate::viewport::visible_rows(ui::content_rect(layout.list).height(), self.pane_step);
        // …and where the app menu's button is, for an `F10` among them, and
        // the window its card is capped to, for an arrow that scrolls it.
        self.menu_button = chrome::menu_button_rect(layout.path);
        self.menu_area = area;
        // How many lines the help sheet is showing, measured before the keys
        // are routed and off the same rect the paint uses: its `PageDown` is a
        // page of the sheet, not of the pane behind it.
        self.help_rows = chrome::help_page(chrome::help_rect(
            area,
            layout.path.bottom() + ui::GAP,
            area.bottom() - ui::GAP,
        ));
        // …and how many hits the search panel shows, off the geometry its
        // paint reads, for the same reason.
        self.search_rows = 0;
        if self.search.is_some() {
            let bar_top = area.bottom() - ui::GAP;
            if let Some(OverlayGeom::Search(geometry)) =
                self.overlay_geometry(&painter, area, &layout, bar_top)
            {
                self.search_rows = geometry.page();
            }
        }
        self.route_keys(page, now);
        // …and what was chosen in the menu bar, where the app menu is there
        // (macOS), at the same point and for the same reason: a row runs
        // what its key would.
        self.route_menu_bar(page, now);
        self.settle_walk(ui.input(|i| i.pointer.any_pressed()));
        self.which.update(self.keys.which_key_due(), now);
        // The two write-behind timers, both of which are deadlines rather than
        // polls: the search's debounce and the state file's.
        if let Some(search) = &mut self.search {
            search.tick(now);
            // PLAN §7.2's "missing fd/rg → notice". The panel's own status line
            // already says it, but the panel is where you are *not* looking
            // when nothing appears in it, so the failure is also raised where
            // every other failure in this program is.
            if let Some(message) = search.take_notice() {
                self.toasts.error(message, now);
            }
        }
        self.tick_state(now);
        self.sync_yank(now);
        self.sync_filter_chip(now);
        // Before the row is measured: a hint too long to sit beside the query
        // is what asks the row for a second line.
        self.sync_prompt_hint();
        self.sync_path_menu();
        self.sync_path_lines(&painter, area, band);

        // ── A divider in the hand ([`crate::divider`]) ──────────────────────
        // Moved before the panes are measured, for the scrollbar thumb's
        // reason: the panes follow the hand with no slide of their own, so
        // the frame that reads the pointer has to be the frame that draws
        // them where it put them. Measured after, every pane would trail the
        // divider by a frame.
        self.dividers.settle(now);
        if self.dividers.dragging().is_some() {
            if let Some(at) = ui.input(|i| i.pointer.interact_pos()) {
                self.dividers.drag_to(at.x, layout.usable, now);
            }
        }

        let layout = ui::layout(
            area,
            &self.split(now),
            self.tabs.len() > 1,
            self.path_lines,
            band,
        );
        let list_content = ui::content_rect(layout.list);
        // Which geometry this tab draws its directory in, decided once and
        // threaded everywhere through `grid::pane_*` (PLAN §2). `None` is the
        // list.
        let metrics = self.is_grid().then(|| grid::metrics(list_content.width()));
        // Re-read for the same reason the layout is: `-`/`=` and `Ctrl+g` have
        // just run, and painting this frame at the pre-keystroke row height
        // would leave the rows a frame behind the key that resized them.
        self.scale = ui::Scale::new(self.scale_of());
        // A "page" is a *row* of the pane either way — for a grid that is a
        // whole row of tiles, so `Ctrl+d` moves the same distance down the
        // window in both views.
        let page = crate::viewport::visible_rows(
            list_content.height(),
            grid::pane_step(metrics.as_ref(), self.scale),
        );

        // ── Pointer (PLAN §7.5) ─────────────────────────────────────────────
        let pointer = ui.input(|i| Pointer {
            at: i.pointer.interact_pos(),
            present: i.pointer.has_pointer(),
            moved: i.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { .. }
                        | egui::Event::MouseWheel { .. }
                )
            }),
            down: i.pointer.primary_down(),
            pressed: i.pointer.primary_pressed(),
            released: i.pointer.primary_released(),
            secondary: i.pointer.secondary_pressed(),
            middle: i.pointer.button_pressed(egui::PointerButton::Middle),
            back: i.pointer.button_pressed(egui::PointerButton::Extra1),
            forward: i.pointer.button_pressed(egui::PointerButton::Extra2),
            // The events themselves, not egui's smoothed delta: that one is
            // meant for widgets egui is animating, and these panes run their
            // own momentum (see [`crate::mouse::Fling`]).
            wheel: i
                .events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::MouseWheel { unit, delta, .. } => {
                        Some(crate::mouse::wheel_points(wheel_unit(*unit), delta.y))
                    }
                    _ => None,
                })
                .sum::<f32>(),
            wheel_raw: i
                .events
                .iter()
                .filter_map(|event| match event {
                    // egui's wheel sign is winit's (positive = scroll up); the
                    // gesture physics keeps the Carousel's DOM convention
                    // (positive deltaY = scroll down), so the delta flips here
                    // and nowhere else.
                    egui::Event::MouseWheel { unit, delta, .. } => {
                        Some((wheel_unit(*unit), -*delta))
                    }
                    _ => None,
                })
                .collect(),
            delta: i.pointer.delta(),
            velocity: i.pointer.velocity() / 1000.0,
            zoom_delta: i.zoom_delta(),
            shift: i.modifiers.shift,
            toggle: i.modifiers.command || i.modifiers.ctrl,
            alt: i.modifiers.alt,
        });
        if pointer.moved {
            self.pointer_moved_at = Some(now);
        }
        // …and the narrower question the row hover asks: did the *hand* move?
        // `pointer.moved` counts a wheel and a button too, which is right for
        // the turntable's "is anybody there" but wrong here — see
        // [`crate::hover::Parking`]. The last motion event of the frame is
        // where the pointer has got to; several coalesce into one on a fast
        // sweep, and only the destination matters. Read after `route_keys`, so
        // a frame carrying both a keystroke and a real movement ends with the
        // hover awake: the hand on the mouse is the more recent answer.
        let travelled = ui.input(|i| {
            i.events.iter().rev().find_map(|event| match event {
                egui::Event::PointerMoved(at) => Some(*at),
                _ => None,
            })
        });
        if let Some(at) = travelled {
            self.row_hover.moved(at);
            self.menu_hover.moved(at);
        }
        let parent_content = ui::content_rect(layout.parent);
        // The parent column is a list at the *list's* step, whatever the list
        // pane itself is drawn as — the two columns are one listing.
        let parent_page =
            crate::viewport::visible_rows(parent_content.height(), self.scale.row_height);
        // ── A scrollbar's thumb in the hand ([`crate::scrollbar`]) ──────────
        // Moved *before* the rows are measured, unlike every other drag: the
        // view follows the hand with no slide, so the frame that reads the
        // pointer has to be the frame that draws the rows where it put them.
        // Measured after, the rows would trail the thumb by a frame — and a
        // hand that stopped would leave them a step short of it, since a view
        // that did not slide asks for no frame to catch up in.
        if let (true, Some(at), Some((Bar::Pane(column), grab))) = (
            pointer.down,
            pointer.at,
            self.press.and_then(|press| press.scrollbar),
        ) {
            let (pane, visible, columns) = match column {
                Column::List => (layout.list, page, metrics.as_ref().map_or(1, |m| m.columns)),
                Column::Parent => (layout.parent, parent_page, 1),
            };
            self.hold_scrollbar(column, pane, visible, columns, at.y - grab, now);
        }
        let scroll_rows = self.tab().cwd.scroll_rows(now);
        let parent_scroll = self
            .tab()
            .parent
            .as_ref()
            .map(|parent| parent.scroll_rows(now))
            .unwrap_or(0.0);
        // The left pane shows the places or the parent folder. Where it is the
        // places, the parent has no rows this frame: nothing to point at, to
        // drop on, to scroll or to draw.
        let showing_places = self.shows_places();
        let parent_len = self
            .tab()
            .parent
            .as_ref()
            .filter(|_| !showing_places)
            .map_or(0, |parent| parent.dir.len());
        self.tick_sidebar();
        let place_items = if showing_places {
            self.sidebar_items()
        } else {
            Vec::new()
        };
        let lay_places = |scroll: f32| {
            if showing_places && !layout.collapsed[0] {
                crate::sidebar::geometry(layout.parent, &place_items, scroll)
            } else {
                crate::sidebar::Geometry::nowhere()
            }
        };
        let mut places = lay_places(self.sidebar.scroll);
        self.sidebar.scroll = self.sidebar.scroll.clamp(0.0, places.travel);
        if self.reveal_walk(&place_items, &places) {
            places = lay_places(self.sidebar.scroll);
        }
        self.sidebar.page = places.page();
        // The two scrollbars, measured once for the hit test, the press and
        // the paint, in rows of each pane — a row of tiles in the grid, as the
        // wheel counts them.
        let list_rows = match &metrics {
            Some(metrics) => metrics.rows(self.tab().cwd.dir.len()),
            None => self.tab().cwd.dir.len(),
        };
        let list_bar =
            crate::scrollbar::geometry(layout.list, scroll_rows, page as f32, list_rows as f32);
        // None for a folded parent: its band would hang in the window's
        // margin, where the divider is, over rows nobody can see.
        let parent_bar = crate::scrollbar::geometry(
            layout.parent,
            parent_scroll,
            parent_page as f32,
            parent_len as f32,
        )
        .filter(|_| !layout.collapsed[0]);
        // The chips are measured once, here, and every reading of the strip
        // this frame — the hit test, the drag, the paint — is laid out from
        // the same numbers, for the reason `tab_rects` gives.
        let tab_titles: Vec<String> = self.tabs.iter().map(Tab::title).collect();
        let tab_widths = chrome::tab_widths(ui.painter(), &tab_titles);
        self.tab_widths = tab_widths.clone();
        // The mount card's body is as tall as the window leaves it, and its
        // lines are laid out from wherever that puts the cursor, so it is told
        // the room before it is measured.
        if let Some(card) = &mut self.mounts {
            card.fit(crate::mounts::window(area), now);
        }
        // …and so is the spot's, whose rows are not one height either.
        if let Some(spot) = &mut self.spot {
            spot.fit(spot::window(area, area.bottom() - ui::GAP), now);
        }
        // The floating cards that used to sit above the bottom bar now sit
        // above the window's own bottom edge, which is where the panes end.
        let mut overlay = self.overlay_geometry(&painter, area, &layout, area.bottom() - ui::GAP);
        // The rename card's thumb in the hand, taken before anything reads
        // the card, so the rows drawn are the rows the hand just asked for.
        if self.bulk_layout(&pointer, &overlay) {
            overlay = self.overlay_geometry(&painter, area, &layout, area.bottom() - ui::GAP);
        }

        // The breadcrumb is measured once and used by both the hit test and the
        // paint, for the reason `tab_rects` is: two functions computing this
        // separately is how a bar grows a one-pixel lie at its edges.
        self.sync_path_bar();
        // The cluster is measured first and the crumbs against what is left of
        // the row: the counter and the chips are fixed facts, and the path is
        // the part that can be elided (PLAN §2).
        let top_geom = {
            let cluster = self.cluster(now);
            chrome::top_geometry(
                &painter,
                layout.path,
                &self.path_bar.1,
                self.filter_chip_text(),
                &cluster,
                self.nerd,
                crate::platform::menubar::MENU_BUTTON,
            )
        };
        // **Nothing on the top row is hit-testable while a prompt has taken
        // it.** The crumbs are not drawn then — the prompt is where they were —
        // and a click or a drop landing on a segment nobody can see is the
        // pointer acting on a memory. Emptied here rather than guarded at each
        // of the three readers (the hit test, the hover geometry and the drop
        // zones), which is how the third one gets forgotten; the chips have
        // their own guard in the hit test below for the same reason.
        let prompting = self
            .prompt
            .as_ref()
            .is_some_and(|prompt| !prompt.kind.anchored());
        let crumb_rects = if prompting {
            Vec::new()
        } else {
            top_geom.crumbs.clone()
        };
        // …and what *is* there instead: the prompt's text, laid out by the
        // function the row's paint goes through, from the same arguments, so a
        // click puts the caret between the two characters it is seen to fall
        // between ([`chrome::FieldGeom`]). Not for the help filter, which the
        // sheet draws in its own heading rather than on this row.
        let prompt_field = self
            .prompt
            .as_ref()
            .filter(|prompt| !prompt.kind.anchored() && !prompt.kind.is_help())
            .map(|prompt| {
                chrome::prompt_field_geometry(
                    &painter,
                    layout.path,
                    prompt,
                    self.prompt_tail(),
                    self.composing(crate::input::Field::Prompt(prompt.kind)),
                )
            });
        // The scroll that measure settled on is the prompt's from here: the
        // text holds still until the caret next needs it to move, and a drag
        // past the field's edge scrolls on from it.
        if let (Some(field), Some(prompt)) = (&prompt_field, self.prompt.as_mut()) {
            prompt.scroll = field.scroll;
        }
        // …and the folders listed under it, hung from the part of the path
        // they would finish, which a path too long for the field may have
        // scrolled off its left edge.
        let path_part = prompt_field
            .as_ref()
            .zip(self.path_menu.anchor())
            .map(|(field, at)| field.x_of(at).max(field.rect.left()));
        self.path_menu.measure(area, layout.path, path_part);
        let path_card = self.path_menu.geometry().map(|list| list.card);
        // The chrome's controls in the title band, for the platform's hit
        // test: the rest of the band is the title bar (W4.39).
        if let (Some(gfx), Some(band)) = (&self.gfx, layout.band) {
            let controls = chrome::band_controls(
                band,
                layout.strip,
                &tab_widths,
                &top_geom,
                prompting,
                prompt_field.as_ref().map(|field| field.rect),
            );
            crate::platform::window::title_regions(&gfx.window, band, layout.caption, &controls);
            // …and the row in it, for buttons the system draws there to line
            // up with (macOS's traffic lights, M2.37).
            if let Some(row) = layout.band_row() {
                crate::platform::window::band_row(&gfx.window, row);
            }
        }
        // The rename card, where the last frame drew it: anchored to the
        // cursor's row, as [`chrome::prompt_popup`] anchors it when no dialog
        // is up. `cursor_rect` is measured again further down this frame, so
        // here it is still the row the card on screen sits on. The conflict
        // dialog's rename is drawn on that dialog's card instead, and the
        // card's own hit test answers for it.
        let rename_card = self
            .prompt
            .as_ref()
            .filter(|prompt| prompt.kind.anchored() && overlay.is_none())
            .map(|_| chrome::prompt_rect(area, self.cursor_rect));
        // Everywhere the open prompt is drawn, which is everywhere a press
        // leaves it open. For a prompt that has taken the top row that is the
        // whole row: [`chrome::prompt_row`] draws the directory, the title,
        // the field and the error or case indicator there, all of them the
        // prompt's, and nothing else is on the row while it is up. For a
        // rename it is the card.
        let prompt_area = match &self.prompt {
            Some(prompt) if prompt.kind.anchored() => rename_card,
            Some(_) => Some(layout.path),
            None => None,
        };
        let mut menu_geometry = self
            .menu
            .as_ref()
            .map(|menu| menu::geometry(area, menu, &painter));
        // A menu that is fading is pixels, not a surface: it takes no pointer.
        let menu_live = self.menu.as_ref().is_some_and(Menu::live);

        // The yank tray (PLAN §7.1), hung from the yank chip and measured
        // before the hit test for the reason the breadcrumb is: two functions
        // working it out separately is how a floating surface grows a one-pixel
        // lie at its edges. The chip is always laid out while there is a
        // clipboard; the row's own right end is only a fallback.
        let tray_chip = top_geom.cluster.yank.unwrap_or(layout.path);
        // As many rows as fit under the top row, and the scroll kept to the
        // last windowful of those, so a window or a clipboard made shorter
        // leaves no gap under the last name.
        let tray_fit = crate::tray::fit(area, layout.path);
        self.tray_first = self
            .tray_first
            .min(self.clipboard.len().saturating_sub(tray_fit));
        let tray_at = |first: usize| {
            crate::tray::geometry(
                area,
                tray_chip,
                layout.path,
                &self.clipboard,
                self.tray_open,
                first,
            )
        };
        let mut tray_geometry = tray_at(self.tray_first);

        // The toast, measured where it will be painted (PLAN §5). It floats over
        // the panes and over a modal card — everything except the menu, which
        // is drawn after it — so it is hit-tested in that same order.
        let toast_geom = self.toasts.geometry(&painter, area, area.bottom(), now);
        // The help card, measured once for the hit test and the backdrop press
        // below, from the numbers its paint uses.
        let mut help_card = self.help.is_some().then(|| {
            chrome::help_rect(
                area,
                layout.path.bottom() + ui::GAP,
                area.bottom() - ui::GAP,
            )
        });
        // …and its lines, read out of the registry once a frame, after the
        // keys so a filter keystroke is in them. Its band, its bar in the
        // hand, its wheel and its layout further down all go by these: the
        // read is a few hundred allocations, and a drag frame used to make
        // it four times. The bar and the wheel have no frame to hand them
        // down through, so they read the count off `help_line_count`.
        let help_read = self.help.is_some().then(|| {
            let rows = help::all_rows(&self.keymap, &self.help_stack(), WhenFlags::NONE);
            let lines = help::lines(&rows, &self.help_query);
            (self.help_query.clone(), rows.len(), lines)
        });
        self.help_line_count = help_read.as_ref().map_or(0, |(_, _, lines)| lines.len());
        // …and the band its bar is pointed at and taken by, while its lines
        // run past a page. It does not move as the sheet scrolls.
        let help_band = help_card.and_then(|card| chrome::help_band(card, self.help_line_count));
        // The which-key card, from the function its paint lays it out with.
        // Only while it is fully up: a card on its way out is pixels about a
        // chord that has already resolved, and takes no pointer.
        let which_at = |first: usize| {
            crate::whichkey::geometry(&painter, area, area.bottom(), &self.which_rows, first)
        };
        let mut which_geometry = self.which.shown().then(|| which_at(self.which.first()));

        // ── Whose wheel it is ([`wheel_owner`]) ─────────────────────────────
        // Decided once, from everything floating as it stood — that is what
        // the pointer was over — and spent on a card here, before the hit
        // test, so the rows under the pointer are the rows the wheel just
        // brought there. The panes take theirs further down, where they
        // always have.
        let wheel = wheel_owner(
            &pointer,
            &Floating {
                menu: menu_geometry.as_ref().filter(|_| menu_live),
                toast: toast_geom.as_ref().map(|toast| toast.rect),
                which: which_geometry.as_ref(),
                overlay: overlay.as_ref(),
                help: help_card,
                rename: rename_card,
                tray: &tray_geometry,
                paths: path_card,
            },
        );
        if pointer.wheel != 0.0 {
            match wheel {
                WheelOwner::Menu | WheelOwner::Submenu => {
                    if let Some(menu) = &mut self.menu {
                        let sub = wheel == WheelOwner::Submenu;
                        if menu.wheel(sub, pointer.wheel, area, now) {
                            menu_geometry = Some(menu::geometry(area, menu, &painter));
                        }
                    }
                }
                WheelOwner::Card(crate::scrollbar::Surface::Tray) => {
                    self.tray_first = crate::tray::scroll(
                        self.tray_first,
                        self.clipboard.len(),
                        tray_fit,
                        &mut self.tray_carry,
                        pointer.wheel,
                    );
                    tray_geometry = tray_at(self.tray_first);
                }
                // Its rows stay where they are: only the names in them move.
                WheelOwner::Card(crate::scrollbar::Surface::Paths) => {
                    self.path_menu.wheel(pointer.wheel);
                }
                WheelOwner::Card(crate::scrollbar::Surface::WhichKey) => {
                    if let Some(which) = &which_geometry {
                        self.which.wheel(pointer.wheel, which);
                        which_geometry = Some(which_at(self.which.first()));
                    }
                }
                WheelOwner::Pane | WheelOwner::Spent => {}
                card => {
                    if self.card_wheel(card, pointer.wheel, &overlay, now) {
                        overlay =
                            self.overlay_geometry(&painter, area, &layout, area.bottom() - ui::GAP);
                    }
                }
            }
        }

        // ── A card's or a menu's thumb in the hand ([`App::hold_bar`]) ──────
        // Moved here, before the hit test, and the card it moved measured
        // again, so the rows pressed are the rows the hand put there.
        // Everything floating as the wheel left it: the same list the wheel
        // was decided from, measured again where the wheel moved a card.
        let floating = Floating {
            menu: menu_geometry.as_ref().filter(|_| menu_live),
            toast: toast_geom.as_ref().map(|toast| toast.rect),
            which: which_geometry.as_ref(),
            overlay: overlay.as_ref(),
            help: help_card,
            rename: rename_card,
            tray: &tray_geometry,
            paths: path_card,
        };
        let held = self.hold_bar(&pointer, &floating, now);
        if let Some(bar) = held {
            match bar {
                Bar::Menu | Bar::Submenu => {
                    menu_geometry = self
                        .menu
                        .as_ref()
                        .map(|menu| menu::geometry(area, menu, &painter));
                }
                Bar::Card(crate::scrollbar::Surface::Tray) => {
                    tray_geometry = crate::tray::geometry(
                        area,
                        tray_chip,
                        layout.path,
                        &self.clipboard,
                        self.tray_open,
                        self.tray_first,
                    );
                }
                Bar::Card(crate::scrollbar::Surface::WhichKey) => {
                    which_geometry = Some(crate::whichkey::geometry(
                        &painter,
                        area,
                        area.bottom(),
                        &self.which_rows,
                        self.which.first(),
                    ));
                }
                // The sheet is laid out from its own state further down the
                // frame, and is not measured for the hit test by its lines.
                // …and the list under `Go to:` draws its rows in fixed places.
                Bar::Card(crate::scrollbar::Surface::Help | crate::scrollbar::Surface::Paths) => {}
                _ => {
                    overlay =
                        self.overlay_geometry(&painter, area, &layout, area.bottom() - ui::GAP);
                }
            }
        }

        // A press anywhere on the which-key card is the card's, its padding
        // included: it starts no drag and no band, and reaches no transport
        // under it.
        let on_which = pointer
            .at
            .zip(which_geometry.as_ref())
            .is_some_and(|(p, which)| which.card.contains(p));

        let over = pointer.at.and_then(|p| {
            // The menu is over everything, a modal card included: it is the
            // most recent thing the user asked for.
            if menu_live {
                return menu_geometry
                    .as_ref()
                    .and_then(|g| g.hit(p))
                    .map(|control| (control, p));
            }
            // The toast is next, because it is drawn over everything below it.
            // A click on it dismisses it, which is a click the surface behind
            // must not also get: the toast was covering that surface, and
            // acting on something you could not see is the mistake the whole
            // hit-test order exists to prevent.
            if let Some(geom) = &toast_geom {
                if geom.rect.contains(p) {
                    let control = match geom.action {
                        Some(action) if action.contains(p) => Control::ToastAction,
                        _ => Control::Toast,
                    };
                    return Some((control, p));
                }
            }
            // The which-key card next: a chord is the most recent thing the
            // hand did, and the card is drawn over everything. It cannot in
            // practice share the screen with a modal card, but if it does it
            // is the one on top.
            if let Some(which) = &which_geometry {
                if which.band.is_some_and(|band| band.contains(p)) {
                    let bar = Control::Bar(Bar::Card(crate::scrollbar::Surface::WhichKey));
                    return Some((bar, p));
                }
                if which.card.contains(p) {
                    return which.row_at(p).map(|row| (Control::WhichKey(row), p));
                }
            }
            // A modal surface takes the pointer with the keyboard: nothing
            // behind the scrim is hoverable, so a stray click cannot move the
            // cursor under a question about the row it was on.
            if let Some(overlay) = &overlay {
                return overlay.hit(p).map(|control| (control, p));
            }
            // The help sheet is a surface like any other: its `×` and its bar
            // are the things in it to take hold of,
            // and everything else under its scrim — the top row included, now
            // that its filter is typed in the card's own heading — is inert
            // while it is up. Without this the pointer reached straight
            // through the card and moved the cursor in the listing behind it.
            // The bar's band is under the heading, and where it touches the
            // `×` by a hair the button is the button's.
            if let Some(card) = help_card {
                if chrome::close_button_rect(card).contains(p) {
                    return Some((Control::Close, p));
                }
                let bar = Control::Bar(Bar::Card(crate::scrollbar::Surface::Help));
                return help_band.filter(|band| band.contains(p)).map(|_| (bar, p));
            }
            // The folders under `Go to:`, over the panes and over the tray.
            if let Some(list) = self.path_menu.geometry() {
                if list.card.contains(p) {
                    return list.hit(p).map(|control| (control, p));
                }
            }
            // The rename card floats over the row it renames and over part of
            // its neighbours, and what it covers is not clickable through it.
            // A press that reached the row underneath would move the cursor
            // off the file whose name is being typed, and `Enter` renames
            // whatever the cursor is on.
            if rename_card.is_some_and(|card| card.contains(p)) {
                return None;
            }
            // The tray floats over the panes, so it is hit-tested before them:
            // a click on the card must not also land on the row underneath it.
            // Its header's label and its padding are the card and nothing
            // else, so a press there is taken and answered with nothing.
            if tray_geometry.contains(p) {
                let control = tray_geometry
                    .remove_at(p)
                    .map(Control::YankRemove)
                    // The bar's band, after the `×` it touches by a hair: the
                    // `×` is a button, and a press meant for it is not the
                    // start of a drag.
                    .or_else(|| {
                        tray_geometry
                            .band
                            .filter(|band| band.contains(p))
                            .map(|_| Control::Bar(Bar::Card(crate::scrollbar::Surface::Tray)))
                    })
                    .or_else(|| tray_geometry.row_at(p).map(Control::YankRow))
                    .or_else(|| {
                        tray_geometry
                            .clear
                            .contains(p)
                            .then_some(Control::YankClear)
                    })?;
                return Some((control, p));
            }
            let control = layout
                .strip
                .and_then(|strip| chrome::tab_at(strip, &tab_widths, p))
                .or_else(|| {
                    crumb_rects
                        .iter()
                        .position(|rect| rect.contains(p))
                        .map(Control::Crumb)
                })
                // The prompt's text, where the crumbs were. Only its own strip:
                // the title before it and the error or case indicator after it
                // are words about the field, not the field.
                .or_else(|| {
                    prompt_field
                        .as_ref()
                        .filter(|field| field.rect.contains(p))
                        .map(|_| Control::PromptField)
                })
                // The two chips on the top row that do something when clicked.
                // Not hit-tested while a prompt has taken the row, for the
                // reason the crumbs above it are emptied: they are not drawn.
                .or_else(|| {
                    if prompting {
                        return None;
                    }
                    // **The right cluster is asked first.** It is drawn last
                    // and therefore on top, and the filter chip is placed from
                    // the crumb band on the left — so where the two rects meet,
                    // the one the eye sees is the cluster's. Asking the filter
                    // first meant a click on the yank chip re-opened the filter
                    // prompt on a narrow row.
                    //
                    // …but not while the chip is fading out: it is pixels then,
                    // not a control, and there is no tray left for a click on
                    // it to open.
                    let yank_live = self
                        .yank
                        .as_ref()
                        .is_some_and(|chip| chip.leaving.is_none());
                    let cluster = &top_geom.cluster;
                    let hit = |rect: Option<egui::Rect>, control: Control| {
                        rect.filter(|rect| rect.contains(p)).map(|_| control)
                    };
                    // The picker's buttons first: they are the row's far end,
                    // and nothing else is ever laid out over them.
                    hit(cluster.pick, Control::PickButton)
                        .or_else(|| hit(cluster.cancel, Control::CancelButton))
                        .or_else(|| hit(cluster.yank.filter(|_| yank_live), Control::YankChip))
                        // The app menu's button, at the other end of the row
                        // from the cluster: nothing is laid over it.
                        .or_else(|| hit(top_geom.menu, Control::MenuButton))
                        // The toolbar's, but only those that would do
                        // something: a grey arrow takes no hover and no press.
                        .or_else(|| {
                            let live = self.tools();
                            top_geom
                                .tools
                                .iter()
                                .find(|(tool, rect)| rect.contains(p) && live.enabled(*tool))
                                .map(|(tool, _)| Control::Tool(*tool))
                        })
                        // The three chips that were only ever labels until now.
                        // Order does not matter between them — the cluster is
                        // laid out left to right with no overlap — so they are
                        // listed in the order they are drawn in.
                        .or_else(|| hit(cluster.selected, Control::SelectedChip))
                        .or_else(|| hit(cluster.visual, Control::VisualChip))
                        .or_else(|| hit(cluster.types, Control::TypeChip))
                        .or_else(|| hit(cluster.git, Control::GitChip))
                        .or_else(|| hit(cluster.trash, Control::TrashChip))
                        .or_else(|| hit(Some(cluster.counter), Control::Counter))
                        .or_else(|| hit(top_geom.ellipsis, Control::CrumbEllipsis))
                        .or_else(|| {
                            // …and not while *this* chip is fading out either:
                            // there is no filter left to re-open a prompt on.
                            let filter_live = self
                                .filter_chip
                                .as_ref()
                                .is_some_and(|chip| chip.leaving.is_none());
                            hit(top_geom.filter.filter(|_| filter_live), Control::FilterChip)
                        })
                })
                // The dividers, before the scrollbars and the rows: their zones
                // reach two points onto each plate, and those two points are
                // the divider's — a scrollbar's band starts at the plate's
                // edge, and it can spare them.
                .or_else(|| {
                    [Divider::Left, Divider::Right]
                        .into_iter()
                        .find(|which| layout.dividers[which.index()].contains(p))
                        .map(Control::Divider)
                })
                // The scrollbars, before the rows they sit beside: the band is
                // wider than the thumb so the hand need not aim, and the few
                // points of it that overlap a row's end are the bar's.
                .or_else(|| {
                    [(Column::List, list_bar), (Column::Parent, parent_bar)]
                        .into_iter()
                        .find(|(_, bar)| bar.is_some_and(|bar| bar.contains(p)))
                        .map(|(column, _)| Control::Bar(Bar::Pane(column)))
                })
                // An empty folder's one button, which has no row to be behind.
                .or_else(|| {
                    self.empty_button(list_content)
                        .filter(|rect| rect.contains(p))
                        .map(|_| Control::EmptyNewFolder)
                })
                .or_else(|| {
                    grid::pane_at(
                        list_content,
                        metrics.as_ref(),
                        scroll_rows,
                        self.tab().cwd.dir.len(),
                        p,
                        self.scale,
                    )
                    .map(|index| Control::Row(Column::List, index))
                })
                .or_else(|| {
                    // The parent column is clickable too (PLAN §7.5): a click
                    // on it is "go there", which is what the column is showing.
                    // Not while it folds away: a row on its way out of the
                    // window is not a place anybody is pointing.
                    if layout.collapsed[0] {
                        return None;
                    }
                    ui::row_at(
                        parent_content,
                        parent_scroll,
                        parent_len,
                        p,
                        self.scale.row_height,
                    )
                    .map(|index| Control::Row(Column::Parent, index))
                })
                .or_else(|| {
                    places.at(p).map(|(index, eject)| {
                        if eject {
                            Control::PlaceEject(index)
                        } else {
                            Control::Place(index)
                        }
                    })
                })?;
            Some((control, p))
        });
        // While a band is live only the list's rows answer the pointer, and
        // while a text selection is being dragged only the prompt's text — see
        // [`select::gesture_filter`] for why, and for why it is applied to the
        // hit test's answer rather than by each thing that reads `over`.
        let over = select::gesture_filter(self.gesture(), over);

        // ── A press outside the open prompt (PLAN §4.2) ─────────────────────
        // Any button. The prompt is settled first, by
        // [`App::resolve_prompt_for_click`], and the press goes on to do what
        // it would have done with no prompt open: the row is clicked, the tab
        // switches, the transport plays, a right click opens its menu, and
        // every one of them lands in the list's keyboard context, not the
        // prompt's. Settled here, before anything below reads the press,
        // rather than at the `click` call: the transport and the right click
        // read it first.
        //
        // `over` was measured with the prompt still open, and that is the
        // geometry the hand was aiming at. Settling it changes no row the
        // press could land on: a cancel restores nothing a click can reach,
        // and a commit keeps the rows the live prompt was already showing.
        //
        // Only a press. A wheel is looking, not leaving, and scrolls under the
        // prompt as it always has. And not while the menu is up: every press
        // is the menu's then, and one outside it is spent closing it.
        let any_press = pointer.pressed || pointer.secondary || pointer.middle;
        let on_paths = pointer
            .at
            .zip(path_card)
            .is_some_and(|(at, card)| card.contains(at));
        let on_prompt = on_paths
            || pointer
                .at
                .zip(prompt_area)
                .is_some_and(|(at, area)| area.contains(at));
        if any_press && pointer.at.is_some() && !on_prompt && !menu_live {
            self.resolve_prompt_for_click(now);
        }

        // The menu follows the pointer: hovering a row makes it the keyboard's
        // row too (one cursor, not two), and hovering the chevron flies the
        // submenu out — which is what a menu does everywhere and the reason
        // nobody has to be told a submenu is there. Not while the menu's
        // arrows have parked it: the keyboard's row is the one the keys chose
        // until the hand moves, whatever row the pointer was left lying on.
        if menu_live && !self.menu_hover.parked() {
            if let Some((Control::MenuItem(index), _)) = over {
                let submenu = self
                    .menu
                    .as_ref()
                    .and_then(|menu| menu.items.get(index))
                    .filter(|item| item.enabled)
                    .map(|item| item.has_submenu());
                if let (Some(submenu), Some(menu)) = (submenu, &mut self.menu) {
                    menu.cursor = Some(index);
                    if submenu {
                        menu.open_submenu();
                    } else {
                        // Moving off the parent row puts the submenu away. The
                        // cards overlap by `SUBMENU_OVERLAP` so the diagonal
                        // travel from the parent row into the submenu never
                        // passes over another row on the way.
                        menu.close_submenu();
                    }
                }
            }
        }

        // ── The wheel, with momentum (PLAN §7.5, §8) ────────────────────────
        // Routed by what the pointer is *over*, not by what has focus: a wheel
        // is aimed with the hand, and scrolling the pane the keyboard happens
        // to be in would be the one control in the program that ignores where
        // it was pointed. A roll anything floating owns has already been
        // spent on it, or on nothing ([`wheel_owner`]).
        //
        // With `Ctrl` held over the list the wheel is `=` and `-` instead
        // ([`App::wheel_scale`]) — the zoom it is everywhere else — but only
        // where those keys would reach: not under a menu, a card or a prompt.
        // And not with a button down: mid-band or mid-drag `Ctrl` is the
        // band's modifier or the drop's *copy*, and the wheel is how the hand
        // reaches rows that are not on screen yet. Anywhere else it scrolls as
        // it did. Off the gesture, the travel it was gathering is dropped.
        let stepping = pointer.toggle
            && !pointer.down
            && !menu_live
            && !self.overlay_open()
            && self.prompt.is_none()
            && pointer.at.is_some_and(|at| layout.list.contains(at));
        if !stepping {
            self.scale_wheel = 0.0;
        }
        if pointer.wheel != 0.0 && wheel == WheelOwner::Pane {
            if let Some(at) = pointer.at {
                if stepping {
                    self.wheel_scale(&pointer.wheel_raw, page, now);
                } else {
                    self.wheel(pointer.wheel, at, &layout, page, parent_page, now);
                }
            }
        }

        // ── Press ───────────────────────────────────────────────────────────
        // **A press moves no focus** (PLAN §2.1): there is none to move. A
        // click in the preview still works the transport and the scrubber, and
        // a click on a parent row still goes there — they simply do it without
        // also changing what the keyboard means. (`any_press` is measured
        // above, where a press outside an open prompt settles it.)

        // ── The transport, before anything else reads the press ─────────────
        // The position strip is the topmost thing over the preview pane, so it
        // gets the first look at the pointer — and once a scrub has started it
        // keeps the pointer until the release, wherever the drag wanders. Not
        // while a modal or a menu owns the window: chrome that is *over* the
        // strip owns what lands on it. Nor for a press on the which-key card,
        // which is drawn over the strip where the two meet, or on the folders
        // under `Go to:`, which reach it in a short window.
        let covered = on_which || on_paths;
        let scrubbing = if overlay.is_none() && !menu_live && !(pointer.pressed && covered) {
            self.media_pointer(layout.preview, &pointer, now)
        } else {
            // **Chrome over the strip ends the drag it is covering.** A card or
            // a menu opening mid-scrub takes the pointer away from
            // `media_pointer` entirely, so the flag it latched would still be
            // set when the card closed — and the next click anywhere over the
            // pane would land as the continuation of a drag the hand let go of
            // minutes ago.
            self.scrubbing = false;
            self.scrub_overshoot = 0.0;
            false
        };

        // A press anywhere but on the menu dismisses it, and the press is spent
        // doing so: a click that closed a menu *and* moved the cursor under it
        // would act on something the menu was covering.
        let mut dismissing = menu_live
            && any_press
            && !pointer
                .at
                .zip(menu_geometry.as_ref())
                .is_some_and(|(p, g)| g.contains(p));
        if dismissing {
            self.close_menu(now);
        }

        // ── A press on the backdrop: the pointer's `Esc` ────────────────────
        // Any button, anywhere outside the open card, closes it, and the press
        // is spent the way the menu's is: it was aimed at the card's edge, not
        // at the row the card was covering. A toast over the scrim keeps its
        // own click, and a press inside the card on nothing stays inert.
        //
        // The bulk rename with names typed into it closes the same way. It
        // used to be kept up, so that a stray click could not throw thirty
        // names away, but closing it throws nothing away: a card with work in
        // it is kept as a draft ([`App::close_overlay`]), and `r` over the same
        // selection brings it back as it was left. A backdrop that closed
        // every card but one was a rule to learn for no loss avoided.
        if any_press && !menu_live && over.is_none() {
            if let Some(p) = pointer.at {
                if let Some(open) = &overlay {
                    if !open.covers(p) {
                        self.close_overlay(now);
                        // Measured again, closed: the anchored prompt below
                        // reads this geometry, and a card that
                        // outlived the press by a frame would flinch. Not
                        // always `None` — a prompt the dialog opened closes
                        // first and leaves the card up.
                        overlay =
                            self.overlay_geometry(&painter, area, &layout, area.bottom() - ui::GAP);
                        dismissing = true;
                    }
                } else if help_card.is_some_and(|card| !card.contains(p)) {
                    self.close_help();
                    help_card = None;
                    dismissing = true;
                }
            }
        }

        // ── A press outside the tray (PLAN §7.1) ────────────────────────────
        // The tray is a popover, not a menu: a press anywhere but on it puts
        // it away and then **goes on to land** where it was aimed, the way a
        // press outside the prompt does. Spending the press, as the menu does,
        // would make the first click on a row after opening the tray do
        // nothing, and nothing is what a popover must never make a click do.
        // The chip is part of "on it": the chip's own click toggles the tray,
        // and a press that first closed it and then toggled it would open it
        // again. Not while the menu is up, because every press is the menu's
        // then, nor when the press was spent closing a card.
        if self.tray_open && any_press && !menu_live && !dismissing {
            let on_tray = pointer
                .at
                .is_some_and(|p| tray_geometry.contains(p) || tray_chip.contains(p));
            if !on_tray {
                self.tray_open = false;
                // Measured again, closed: the paint below reads this geometry,
                // and a card drawn for one more frame after the press that put
                // it away would be a card that flinched.
                tray_geometry = crate::tray::geometry(
                    area,
                    tray_chip,
                    layout.path,
                    &self.clipboard,
                    false,
                    self.tray_first,
                );
            }
        }

        let geom = Geom {
            layout: &layout,
            page,
            list: list_content,
            list_scroll: scroll_rows,
            grid: metrics,
            parent: parent_content,
            places: &places,
            parent_scroll,
            parent_page,
            list_bar,
            parent_bar,
            crumbs: &crumb_rects,
            overlay: &overlay,
            top: &top_geom,
            menu: &menu_geometry,
            tray: &tray_geometry,
            toast: toast_geom,
            tabs: &tab_widths,
            prompt: prompt_field.as_ref(),
            help: help_card,
            which: which_geometry.as_ref(),
        };

        // A right click on the prompt itself opens nothing: the rename card
        // sits over the list, and a menu about the row under it would be a
        // menu about a row the card is covering.
        if pointer.secondary && !dismissing && overlay.is_none() && !menu_live && !on_prompt {
            if let Some(position) = pointer.at {
                self.right_click(position, over.map(|(control, _)| control), &layout, now);
            }
        }

        // The two controls that only ever *say* something take no press at all:
        // no ripple, no double-click history, nothing. A splash under a pointer
        // that changed nothing is the interface claiming to have acted.
        //
        // A disabled pick button is the third: it is drawn, but there is
        // nothing it could pick, and a splash on it would say otherwise.
        //
        // The lit half of the search panel's switch is the fourth. It names
        // the mode the panel is already in, so a press on it switches to
        // where you are.
        let pick_live = self.pick_button().is_some_and(|pick| pick.enabled);
        let lit_half = self
            .search
            .as_ref()
            .map(|search| overlay::switch_control(search.mode));
        let inert = match over {
            Some((Control::GitChip | Control::TrashChip | Control::CrumbEllipsis, _)) => true,
            Some((Control::PickButton, _)) => !pick_live,
            Some((control, _)) => Some(control) == lit_half,
            None => false,
        };
        // Asked before the click is answered, because a double click may answer
        // it by going somewhere else ([`PressStart::settles`]).
        let settles = matches!(over, Some((Control::Row(Column::List, index), _))
            if self.row_selected(index));
        // The prompt's text is not a button, so it takes its press apart from
        // them: no ripple (a field acknowledges a click with the caret, which
        // is already under the pointer), and a click *count* rather than a
        // double-or-not, because two and three clicks are two different verbs
        // in a text field. Recorded for the drag, below.
        let mut field_clicks = None;
        // The rename card's template and rows are text too, and take their
        // press the same way: a caret, a word or a line by the click count,
        // and no ripple.
        let mut bulk_clicks = None;
        if let Some((Control::Divider(which), position)) =
            over.filter(|_| pointer.pressed && !dismissing)
        {
            // A divider is not a button: no ripple and no press to draw. Two
            // clicks fold its side pane away or open it again; anything else
            // takes hold of it, from the width the pane is drawn at now.
            if self.clicks.count(Control::Divider(which), position, now) == 2 {
                self.toggle_pane(which.side(), now);
            } else {
                let width = match which {
                    Divider::Left => layout.parent.width(),
                    Divider::Right => layout.preview.width(),
                };
                self.dividers
                    .press(which, position.x, width, layout.usable, now);
            }
        } else if let Some((control @ (Control::BulkTemplate | Control::BulkRow(_)), position)) =
            over.filter(|_| pointer.pressed && !dismissing)
        {
            let clicks = self.clicks.count(control, position, now);
            self.bulk_press(control, position, clicks, &pointer, &painter, &overlay);
            bulk_clicks = Some(clicks);
        } else if let Some((Control::PromptField, position)) =
            over.filter(|_| pointer.pressed && !dismissing)
        {
            let clicks = self.clicks.count(Control::PromptField, position, now);
            if let (Some(field), Some(prompt)) = (&prompt_field, self.prompt.as_mut()) {
                prompt.click(
                    field.boundary_at(position.x),
                    field.char_under(position.x),
                    clicks,
                    pointer.shift,
                );
            }
            field_clicks = Some(clicks);
        } else if let Some((control, position)) =
            over.filter(|_| pointer.pressed && !dismissing && !inert)
        {
            // Everything happens on mouse-*down*, with the ripple: waiting for
            // the release would put the acknowledgement after the thing it is
            // acknowledging.
            let double = self.clicks.press(control, position, now);
            let rect = self.click(control, double, &pointer, &geom, now);
            // Not on a scrollbar: the bar answers by moving the rows, and it
            // draws no splash — one spawned there would only be frames asked
            // for a ripple nothing paints.
            if !matches!(control, Control::Bar(_)) {
                self.ripples.spawn(control, position, rect, now);
            }
        }

        // Middle click: a new tab on the row it landed on (PLAN §7.5).
        if pointer.middle && !dismissing && !menu_live && overlay.is_none() {
            if let Some((control, _)) = over {
                self.middle_click(control, now);
            }
        }

        // ── The mouse's back and forward buttons ────────────────────────────
        // `Alt+←` and `Alt+→`, through the door the keys go through. They are
        // not aimed — a browser goes back wherever the pointer is — so they
        // take no hit test and leave nothing behind them: no click, no press a
        // drag could start from. They are not in `any_press` either, so they
        // settle no prompt and close no card. Only with nothing open over the
        // listing, where the keys would not reach it: a menu, a card, the help
        // sheet and a prompt each take the keyboard whole.
        if (pointer.back || pointer.forward)
            && !menu_live
            && !self.overlay_open()
            && self.help.is_none()
            && self.prompt.is_none()
        {
            if pointer.back {
                self.run(Command::HistoryBack, page, now);
            }
            if pointer.forward {
                self.run(Command::HistoryForward, page, now);
            }
        }

        // ── Drag: the band, and the seam the DnD phase takes ────────────────
        // Not while the menu owns the pointer: a drag that began *on* a menu
        // row is a slip of the hand, not a band select of the rows underneath.
        // …and not while the press belongs to the transport: a drag that began
        // on the scrubber or the play button is a seek or a click, not a band
        // select of the rows beside the preview pane. …and not from the
        // which-key card, which is a keystroke by hand and nothing more: a
        // drag that began on it is not a band of the rows it was covering.
        // A press on a bar is the one press either of them keeps: the start
        // of the bar's own drag, a menu's and the which-key card's as much
        // as a pane's.
        let on_bar = matches!(over, Some((Control::Bar(_), _)));
        let fresh = !pointer.shift && !pointer.toggle && self.visual.is_none();
        if pointer.pressed && !dismissing && !scrubbing && (on_bar || (!menu_live && !on_which)) {
            let on_row = matches!(over, Some((Control::Row(Column::List, _), _)));
            let settles = settles && fresh;
            self.press = pointer.at.map(|at| PressStart {
                at,
                on_row,
                settles,
                fresh,
                // Read *now*, with the press, and never again: see the field.
                band_on_row: on_row && (pointer.shift || pointer.toggle),
                list_scroll: scroll_rows,
                on_yank: match over {
                    Some((Control::YankChip, _)) => top_geom.cluster.yank,
                    _ => None,
                },
                on_tab: match over {
                    Some((Control::Tab(index), _)) => Some(index),
                    _ => None,
                },
                // Never from the prompt: the rename card is over the list,
                // and a drag that begins in it is the hand in the field.
                band_origin: !on_prompt
                    && self.band_origin(
                        at,
                        over.map(|(control, _)| control),
                        &geom,
                        pointer.toggle,
                    ),
                in_prompt: field_clicks.map(|clicks| FieldPress {
                    clicks,
                    ticked: now,
                    scrolling: false,
                }),
                in_bulk: bulk_clicks,
                // The thumb, taken where the hand took it. A press on the
                // track below or above it has already paged, in `click`.
                scrollbar: match over {
                    Some((Control::Bar(bar), _)) => self
                        .bar_geometry(bar, &geom)
                        .filter(|geometry| geometry.on_thumb(at))
                        .map(|geometry| (bar, at.y - geometry.thumb.top())),
                    _ => None,
                },
                dragging: false,
            });
            // A plain press on the list's empty space puts the selection down,
            // as it does on every desktop. On the press rather than the release,
            // like every other click here.
            let on_empty = self
                .press
                .is_some_and(|press| press.band_origin && layout.list.contains(press.at));
            if fresh && on_empty {
                self.dir().clear_selection();
            }
        }
        // A divider let go keeps where it was left, and the state file hears
        // about it. Also when the button is simply no longer down — a release
        // that happened somewhere this window was not told about must not
        // leave a divider stuck to the pointer.
        if self.dividers.dragging().is_some() && (pointer.released || !pointer.down) {
            if let Some(panes) = self.dividers.release(now) {
                self.state.set_panes(panes);
                self.state_changed(now);
            }
        }
        // …and a bar's thumb, for the same reason: a hand whose release went
        // somewhere else is not holding the bar, and the bar lingers from the
        // frame that noticed, as it would from a release it heard.
        if pointer.released || !pointer.down {
            if let Some(bar) = self.held_bar() {
                self.let_go_bar(bar, now);
                if let Some(press) = &mut self.press {
                    press.scrollbar = None;
                }
            }
        }
        if pointer.released {
            // A tab in the hand is decided *here*, unlike a file drag: there is
            // no drop target to resolve, only the question of whether the chip
            // was really pulled out of the strip.
            if self.tab_drag.is_some() {
                if let (Some(at), Some(strip)) = (pointer.at, layout.strip) {
                    self.release_tab_drag(at, strip, now);
                } else if let Some(drag) = self.tab_drag.take() {
                    // No strip to measure against — the last tab closed under
                    // the gesture. Nothing happens, visibly.
                    let at = drag.at;
                    self.spring_tab_home(drag, at, now);
                }
            }
            // …but *not* the file drag: `tick_drag` reads the release as the
            // drop, and clearing the press here only stops the gesture
            // re-arming.
            let settled = self.press.is_some_and(|p| p.settles && !p.dragging);
            if settled && self.visual.is_none() {
                self.dir().clear_selection();
            }
            self.press = None;
            // The band commits as it goes, so releasing is only letting go.
            self.band = None;
        }
        if pointer.down {
            self.drag(pointer.at, &geom, now);
            self.drag_bulk(&painter, pointer.at, &overlay);
        }
        // A press on a card's track or a menu's has paged the list since it
        // was measured for the hit test, and the cards whose rows sit where
        // their scroll puts them — a menu, the tray, the mount card, the
        // file-info card — are measured again, so the page is drawn on the
        // frame the press made it. A pane's view slides there on its own, the
        // bulk rename card and the which-key card are laid out again for
        // their paint, and the other cards draw their rows in fixed places.
        if let (true, Some((Control::Bar(bar), _))) = (pointer.pressed, over) {
            match bar {
                Bar::Menu | Bar::Submenu => {
                    menu_geometry = self
                        .menu
                        .as_ref()
                        .map(|menu| menu::geometry(area, menu, &painter));
                }
                Bar::Card(crate::scrollbar::Surface::Tray) => {
                    tray_geometry = crate::tray::geometry(
                        area,
                        tray_chip,
                        layout.path,
                        &self.clipboard,
                        self.tray_open,
                        self.tray_first,
                    );
                }
                Bar::Card(crate::scrollbar::Surface::Mounts | crate::scrollbar::Surface::Spot) => {
                    overlay =
                        self.overlay_geometry(&painter, area, &layout, area.bottom() - ui::GAP);
                }
                Bar::Pane(_) | Bar::Bulk | Bar::Card(_) => {}
            }
        }
        // …and once more now that the drag has run, because a band *begins*
        // inside it, on the frame the pointer crosses the threshold — after the
        // hit test above was filtered. Without this that first frame lit
        // whatever the corner happened to be over, and its fade trailed the
        // band for a quarter of a second. (A text selection is live from its
        // press, which is recorded above.)
        let over = select::gesture_filter(self.gesture(), over);

        // ── Drag and drop (PLAN §7.1) ───────────────────────────────────────
        // The geometry is built whether or not anything is being dragged: a
        // drop from another application arrives between frames, and it is
        // resolved against the frame the hand was aiming at.
        let parent_zone = if showing_places {
            (egui::Rect::NOTHING, egui::Rect::NOTHING)
        } else {
            dnd::parent_zone(&layout)
        };
        let zones = dnd::Zones {
            strip: layout.strip,
            tabs: tab_widths.clone(),
            crumbs: crumb_rects.clone(),
            list_pane: layout.list,
            list_content,
            list_scroll: scroll_rows,
            list_grid: metrics,
            scale: self.scale,
            list_rows: self.tab().cwd.dir.len(),
            // Not while it folds or is folded ([`dnd::parent_zone`]).
            // …nor while it shows the places, which are zones of their own.
            parent_pane: parent_zone.0,
            parent_content: parent_zone.1,
            parent_scroll,
            parent_rows: parent_len,
            places: places
                .rows
                .iter()
                .map(|row| row.rect.intersect(places.content))
                .collect(),
        };
        self.poll_data_device(now);
        // Outside `poll_data_device`, which returns early on a session that has
        // no data device — which is the session the `wl-copy` fallback exists
        // for, so its answer has to be checked where that early return cannot
        // swallow it.
        self.settle_wl_copy(now);
        let dragging = self.tick_drag(&zones, &pointer, area, (page, parent_page), now);
        // The external drag's own highlight follows the pointer exactly as the
        // internal one's does — `wl_data_device` reports surface-local motion,
        // so a drop from another application is aimed, not guessed.
        let incoming_target = self
            .incoming
            .as_ref()
            .map(|incoming| incoming.at)
            .and_then(|at| {
                let tab = self.tab();
                dnd::target_at(&zones, at, |column, index| match column {
                    Column::List => tab.cwd.dir.row(index).is_some_and(|e| e.is_dir()),
                    Column::Parent => tab
                        .parent
                        .as_ref()
                        .and_then(|p| p.dir.row(index))
                        .is_some_and(|e| e.is_dir()),
                })
            });
        self.targets.tick(
            dragging
                .as_ref()
                .and_then(|frame| frame.target)
                .or(incoming_target),
            None,
            now,
        );
        self.zones = Some(zones);
        // A spring-back that has landed is over: an `Option` that is never
        // `None` is a window that never stops asking for frames (PLAN §1).
        if self
            .spring_back
            .as_ref()
            .is_some_and(|home| home.spring.finished(now))
        {
            self.spring_back = None;
        }
        // …and so is a drop that has landed, and the folder it landed in.
        if self
            .landing
            .as_ref()
            .is_some_and(|landing| landing.flight.finished(now))
        {
            self.landing = None;
        }
        if self
            .bounce
            .as_ref()
            .is_some_and(|(_, bounce)| bounce.finished(now))
        {
            self.bounce = None;
        }
        // …and a chip that has settled into its slot is simply a tab again.
        if self
            .tab_land
            .as_ref()
            .is_some_and(|land| land.tween.finished(now))
        {
            self.tab_land = None;
        }
        // The rows in the hand are dimmed while they are in it — the same
        // treatment a cut row gets, and for the same reason: it is on its way
        // out of this listing.
        let drag_paths = self
            .drag_set
            .of(self.drag.as_ref().map_or(&[], |drag| &drag.paths));

        // What the pointer is over, minus the row it has been parked off (see
        // [`crate::hover::Parking`]). **Rows only.** A chip, a menu item or a
        // panel row has no second highlight of its own to be confused with, so
        // putting one of those out under a resting pointer would be a control
        // going dark for no reason the hand can see. The press is left whole
        // for the same reason in reverse: a button going down is a deliberate
        // act aimed at the row under the pointer, and it moves the cursor there
        // anyway — a depress with nothing behind it is the honest picture.
        //
        // The press is the button held over the control — but not mid-band,
        // nor mid text selection. The button is down then because it is
        // drawing the rectangle or dragging the selection, and the rows a band
        // crosses are being *selected*, not pushed: they keep their hover,
        // which is the band saying it has reached them, and nothing sinks.
        //
        // The prompt's text is left out altogether. It draws no hover and no
        // press, so warming it would only be a fade nobody can see asking for
        // frames on its way back down (PLAN §1).
        //
        // With the app menu up and nothing else held, the press is the menu's
        // button: it stays down for as long as the menu is out, and springs
        // back over the press's own release when the menu goes (see
        // [`chrome::path_bar`], which also holds it down outright). The type
        // chip's list holds the type chip down the same way.
        // …and nor is a divider, which says it can be taken hold of with the
        // cursor and nothing else.
        let hot = over.map(|(control, _)| control).filter(|control| {
            !matches!(
                control,
                Control::PromptField
                    | Control::BulkTemplate
                    | Control::BulkRow(_)
                    | Control::Divider(_)
            )
        });
        let held = self
            .menu
            .as_ref()
            .filter(|menu| menu.live())
            .and_then(|menu| match menu.kind {
                menu::Kind::App => Some(Control::MenuButton),
                menu::Kind::Types => Some(Control::TypeChip),
                menu::Kind::Context => None,
            });
        // A parked hover leaves its rows unlit: the list's while the file
        // cursor's keys have it, the menu's while the menu's have it — two
        // rows lit at once being what parking is for.
        let parked = |control: &Control| match control {
            Control::Row(..) | Control::PathRow(_) => self.row_hover.parked(),
            Control::MenuItem(_) | Control::SubmenuItem(_) => self.menu_hover.parked(),
            _ => false,
        };
        self.hovers.tick(
            hot.filter(|control| !parked(control)),
            hot.filter(|_| pointer.down && self.gesture().is_none())
                .or(held),
            now,
        );
        self.ripples.tick(now);

        // `delightful-ui` §2: the pointer says what is clickable, and a file
        // row *is* — one click moves the cursor, two open the file — so it
        // wears the hand like every other control that answers a click.
        // A live drag says so with the cursor before it says so with anything
        // else (`delightful-ui` §2), and it overrides whatever is under it —
        // the hand is holding files, not pointing at a link.
        if dragging.is_some() || self.tab_drag.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if self.dividers.dragging().is_some() {
            // A divider in the hand keeps saying so wherever the hand wanders
            // — off its zone, over a row, out past a stretched minimum — for
            // as long as the button is down.
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        } else if pointer.down
            && self
                .press
                .is_some_and(|press| press.in_prompt.is_some() || press.in_bulk.is_some())
        {
            // A selection being dragged out of the prompt keeps the text
            // cursor wherever the hand takes it, as it does in every field:
            // the gesture is still about the text.
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        } else if self.preview.is_zoomed()
            && overlay.is_none()
            && !menu_live
            && pointer.at.is_some_and(|at| layout.in_preview(at))
        {
            // A zoomed picture can be dragged, so it says so — and says it
            // harder while it is being dragged (`delightful-ui` §2). Only while
            // it is *zoomed*: at fit there is nothing to move, and a grab
            // cursor over a fitted photograph would promise a pan that never
            // happens.
            ui.ctx().set_cursor_icon(if pointer.down {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        } else if let Some((control, _)) = over {
            ui.ctx().set_cursor_icon(match control {
                // A tab chip is draggable as well as clickable — it is how a
                // tab becomes a window (PLAN §2) — so it wears the hand that
                // says so (`delightful-ui` §2), and so does the yank chip,
                // which drags out everything it counts. Not when what it
                // counts is on a server: that drag is refused (see
                // [`App::drag_clipboard`]), and the hand would promise it.
                Control::Tab(_) => egui::CursorIcon::Grab,
                Control::YankChip
                    if !self
                        .clipboard
                        .paths
                        .iter()
                        .any(|path| crate::remote::is_remote(path)) =>
                {
                    egui::CursorIcon::Grab
                }
                // Two things take the pointer without answering it: the
                // branch chip and the `…`. Both exist to *say* something on
                // hover, and a hand over either would promise a click that
                // never happens (`delightful-ui` §2).
                Control::GitChip | Control::TrashChip | Control::CrumbEllipsis => {
                    egui::CursorIcon::Default
                }
                // …and every scrollbar, a pane's and the bulk rename card's as
                // much as a card's or a menu's. A bar is not a button: the
                // hand says one click does one thing (`delightful-ui` §2),
                // and a bar is dragged, or pressed to page. Its thumb says it
                // can be taken by its shape and by brightening under the
                // pointer, and the arrow keeps saying the same thing while
                // the hand drags it off the band.
                Control::Bar(_) => egui::CursorIcon::Default,
                // A divider moves sideways, and says so.
                Control::Divider(_) => egui::CursorIcon::ResizeHorizontal,
                // …and a pick button with nothing to pick is a third, for the
                // same reason.
                Control::PickButton if !pick_live => egui::CursorIcon::Default,
                // …and so is the lit half of the search panel's switch: a
                // click there would switch to the mode already on screen.
                control if Some(control) == lit_half => egui::CursorIcon::Default,
                // Text is pointed at with the text cursor: it says "the caret
                // goes here", which is exactly what a click will do.
                Control::PromptField | Control::BulkTemplate | Control::BulkRow(_) => {
                    egui::CursorIcon::Text
                }
                Control::Row(..)
                | Control::Place(_)
                | Control::PlaceEject(_)
                | Control::Tool(_)
                | Control::EmptyNewFolder
                | Control::TabClose(_)
                | Control::TabNew
                | Control::Crumb(_)
                | Control::SearchNames
                | Control::SearchContents
                | Control::FilterChip
                | Control::TypeChip
                | Control::YankChip
                | Control::Counter
                | Control::SelectedChip
                | Control::VisualChip
                | Control::PickButton
                | Control::CancelButton
                | Control::Close
                | Control::RowButton(..)
                | Control::CardButton(_)
                | Control::WhichKey(_)
                | Control::Toast
                | Control::ToastAction
                | Control::Action(_)
                | Control::PanelRow(_)
                | Control::MenuItem(_)
                | Control::SubmenuItem(_)
                | Control::MenuButton
                | Control::YankRow(_)
                | Control::YankRemove(_)
                | Control::YankClear
                | Control::PathRow(_)
                | Control::BulkCandidate(_) => egui::CursorIcon::PointingHand,
            });
        }

        // ── Scroll ──────────────────────────────────────────────────────────
        // The scrolloff rule is applied to the *target* row, not to where the
        // rows have animated to, so the maths never chases its own animation.
        let scrolloff = self.mgr.scrolloff;
        let tab = self.tabs.active_mut();
        // Counted in *rows of the pane*: one entry per row in the list, a
        // whole row of tiles in the grid. With one column this is the
        // arithmetic the list always had, to the digit.
        let columns = metrics.as_ref().map(|m| m.columns).unwrap_or(1);
        let pane_rows = match &metrics {
            Some(metrics) => metrics.rows(tab.cwd.dir.len()),
            None => tab.cwd.dir.len(),
        };
        // A window resize reflows the grid, and `first` is a row of the pane —
        // so before the rule below reads it, it is re-derived against the
        // column count it is about to be read in.
        tab.cwd.reflow(columns, now);
        // …and the view follows the cursor unless the mouse has scrolled away
        // from it, which `follow_cursor` is the one place that decides.
        tab.cwd.follow_cursor(
            tab.cwd.dir.cursor() / columns,
            pane_rows,
            page,
            scrolloff,
            now,
        );
        let cursor = tab.cwd.dir.cursor();
        // Where a rename popup and the opener picker anchor themselves — the
        // row the cursor is on, as it was actually drawn this frame.
        self.cursor_rect = grid::pane_rect(
            list_content,
            metrics.as_ref(),
            scroll_rows,
            cursor,
            self.scale,
        );

        if let Some(parent) = &mut self.tabs.active_mut().parent {
            parent.follow_cursor(
                parent.dir.cursor(),
                parent.dir.len(),
                parent_page,
                scrolloff,
                now,
            );
        }

        // ── The preview (PLAN §6) ───────────────────────────────────────────
        // Asked for here, *after* the keys have been routed: the request is for
        // where the cursor ended up, not for each row it passed through. The
        // debounce in df-core does the rest.
        let ppp = ui.ctx().pixels_per_point();
        let preview_content = ui::content_rect(layout.preview);
        let target = (
            (preview_content.width() * ppp).max(0.0) as u32,
            (preview_content.height() * ppp).max(0.0) as u32,
        );
        // PLAN §7.2's live preview: while the search panel is open, the pane
        // shows the *highlighted result*, not the row the cursor happens to be
        // parked on behind it. That is what makes the panel a search and not a
        // list of paths.
        let searched = self
            .search
            .as_ref()
            .and_then(Search::chosen)
            .map(|hit| (hit.path.clone(), hit.line));
        let hovered = match &searched {
            Some((path, _)) => Some(path.clone()),
            None => self
                .tab()
                .cwd
                .dir
                .cursor_entry()
                .map(|entry| entry.path.clone()),
        };
        // Inside an archive the hovered path is a fiction, so the preview
        // workers are given nothing at all and the pane draws the entry's card
        // instead (see `paint_archive_card`). Handing them a path that is not
        // on the disk would be a failed read per cursor move.
        // The trash is deliberately *not* on this list: its rows are real
        // files inside `…/Trash/files/`, so the ordinary preview pipeline
        // opens them and a trashed photo looks like a photo (PLAN §7.4).
        let in_archive = self.tab().archive.is_some() || self.tab().remote.is_some();
        // A folded preview is asked for nothing, which cancels whatever it
        // was reading, decoding or rendering; opened again, it is asked for
        // the cursor's row like any other change of row.
        let preview_open = self.preview_open();
        // A content search's hits open at the line they matched on, the first
        // time each is shown (PLAN §7.2) — the listing's answer to the scroll
        // the panel gives its highlighted hit below.
        let matched = match (&searched, &self.tab().hits) {
            (None, Some(view)) => self
                .tab()
                .cwd
                .dir
                .cursor_entry()
                .and_then(|entry| Some((entry.path.clone(), view.line_of(&entry.name)?))),
            _ => None,
        };
        if let Some((path, line)) = matched {
            self.preview.open_at(&path, line);
        }
        if in_archive || !preview_open {
            self.preview.sync(None, target, now);
        } else {
            self.preview.sync(hovered.as_deref(), target, now);
        }
        // …and a content hit scrolls the pane to the line it matched on. Only
        // when something changed — the cursor moved, or the preview finished
        // loading — so a settled panel is not re-scrolling the pane sixty times
        // a second and holding the window awake.
        if let (true, true, Some((_, Some(line)))) = (self.search_follow, preview_open, &searched) {
            self.preview.scroll_to(line.saturating_sub(1), now);
            self.search_follow = false;
        }
        // The document worker's two inputs, both of which live on this side of
        // the seam: the four colours a rasteriser may draw with, and whether
        // the pointer is over the pane — which is the turntable's whole switch
        // now that no pane has the keyboard (PLAN §1: idle discipline beats
        // spin, and PLAN §2.1 took the focus flag that used to gate it away).
        // The pointer is the honest signal: a model turns while somebody is
        // looking at it and stops the moment they look away.
        self.preview
            .set_ink(crate::preview::doc::Ink::from_palette(&self.palette));
        // **A parked pointer is not somebody looking.** `pointer.at` is egui's
        // *remembered* position, so a cursor left over the preview pane — and
        // the window switched away from, or the screen locked, or the mouse
        // simply not touched since lunch — kept the model turning forever, one
        // render and one frame at a time, which is the exact opposite of PLAN
        // §1. Three things now have to be true at once: the window has the
        // focus, egui has a pointer this frame rather than a memory of one, and
        // that pointer has done something within [`POINTER_PARKED`]. Any of
        // them going false retires the turntable, and with nothing asking for
        // the next angle the frame loop reaches zero.
        let looking = self.window_focused
            && pointer.present
            && self
                .pointer_moved_at
                .is_some_and(|at| now.saturating_duration_since(at) < POINTER_PARKED);
        self.preview.set_pointer_over(
            overlay.is_none() && looking && pointer.at.is_some_and(|at| layout.in_preview(at)),
        );
        // …and whether anybody can see the pane at all, which is the animated
        // image's switch (see [`crate::preview::Pane::visible`]). A modal
        // surface and the help sheet both cover the preview whole, and an
        // unfocused window is one nobody is watching — the same three facts the
        // turntable is retired by, minus the pointer, because a GIF plays
        // whether or not the mouse is over it.
        self.preview.set_visible(
            preview_open && self.window_focused && overlay.is_none() && self.help.is_none(),
        );
        // The wheel's coast over the document, sampled once a frame (PLAN §7.5).
        self.preview.tick_fling(now);
        // …and the animated image's playhead, by the same rule and in the same
        // place: this frame is here because the pane asked for a wake-up at the
        // moment the frame on screen ran out (`Pane::next_deadline`), not
        // because anything is polling.
        self.preview.tick_anim(now);
        // The transport follows the same cursor, one line later and by the same
        // rule: after the keys, so a held `↓` mounts what it stopped on.
        self.sync_playback(now);
        // What the player has open, and the frame it is showing. Both are read
        // here — before the painter's borrow of the palette — because the frame
        // conversion needs `&mut self.gfx` and the paint needs `&self`.
        let mounted = self.transport().is_some();
        self.preview.set_media_mounted(mounted);
        // What the strip draws, with the playhead interpolated between decoded
        // frames so the bar glides rather than hopping one frame at a time.
        let transport = self
            .player
            .as_mut()
            .filter(|_| mounted)
            .map(|player| player.state_at(now));
        // The loop's wrap is asked once per frame while `L` is on — it is an
        // anticipation of the end, not a reaction to it (see `wrap_if_ending`).
        if let Some(player) = self.player.as_mut() {
            player.wrap_if_ending(now);
        }
        // The decoded frame, converted into an egui texture. One pass per
        // *decoded* frame, not per painted one: a paused video re-uses the
        // texture it already has.
        let frame_tex = match (self.gfx.as_mut(), self.player.as_mut()) {
            (Some(gfx), Some(player)) if mounted => {
                let (device, queue) = (gfx.device.clone(), gfx.queue.clone());
                player.frame(&device, &queue, &mut gfx.renderer)
            }
            _ => None,
        };
        // …and the poster underneath it stands down the moment it lands: the
        // two are the same picture, and a rotated clip makes that visible by
        // drawing them at different sizes (`Pane::set_media_frame`).
        self.preview.set_media_frame(frame_tex.is_some());

        let strip_alpha = self
            .player
            .as_ref()
            .filter(|_| mounted)
            .map(|player| player.strip_alpha(now))
            .unwrap_or(0.0);
        let media_info = self
            .player
            .as_ref()
            .filter(|_| mounted)
            .and_then(|player| player.info().cloned());
        // ── The preview's zoom and pan (PLAN §7.5) ──────────────────────────
        // Where the picture is drawn at fit, which is the one fact the gesture
        // layer cannot work out for itself: the *video* frame belongs to the
        // player and is only sized a few lines above, and the pane's own
        // pictures are fitted by two different rules (a photograph is never
        // enlarged past 8×, a page is enlarged to fill).
        let picture = match (&frame_tex, &media_info) {
            (Some(tex), info) => {
                let rotation = info.as_ref().map(|i| i.rotation).unwrap_or(0);
                let size = crate::preview::oriented_size((tex.width, tex.height), rotation);
                Some(crate::preview::fit_rect(preview_content, size, ppp))
            }
            (None, _) => self.preview.fitted_rect(preview_content, ppp),
        };
        self.preview
            .set_picture(picture.map(|rect| (preview_content, rect.size())));
        // Not while a modal, a menu or the seek bar owns the pointer — the same
        // three things that take the press away from everything else over this
        // pane.
        let gesture_allowed =
            preview_open && overlay.is_none() && !menu_live && !scrubbing && !dismissing;
        self.preview_gesture(&pointer, gesture_allowed, now);
        // …and *then* the document worker is asked for a page, because the
        // gesture is what decides how many pixels that page wants: a settled
        // zoom writes the rasterisation rung, and asking before it settled
        // would render the page at the resolution it had a frame ago and never
        // ask again (`Pane::sync_doc_zoom`).
        self.preview.sync_doc(now);

        // ── The help sheet, and where it has scrolled to ─────────────────────
        // Built before the painter exists, because building it needs `&mut
        // self` and the painter holds the palette.
        let help_view = match self.help {
            Some(mut help) => {
                // From the bottom of the top row, not from the window's
                // edge: the sheet is drawn under that row, so a card that
                // started above it would paint its own heading behind the
                // crumbs — and behind two lines of them when the prompt has an
                // error to show.
                let rect = chrome::help_rect(
                    area,
                    layout.path.bottom() + ui::GAP,
                    area.bottom() - ui::GAP,
                );
                // The lines read beside the card, unless a press since has
                // changed what they are — the strip's `Esc` clearing the
                // filter, or a click opening the sheet — and then read again.
                let (lines, total) = match help_read {
                    Some((query, total, lines)) if query == self.help_query => (lines, total),
                    _ => {
                        let rows =
                            help::all_rows(&self.keymap, &self.help_stack(), WhenFlags::NONE);
                        (help::lines(&rows, &self.help_query), rows.len())
                    }
                };
                self.help_line_count = lines.len();
                // The same scrolloff rule the panes use, on the same numbers:
                // one list-scrolling behaviour in the program, not two. Where
                // its bar's linger is stamped from, too.
                help.settle(lines.len(), chrome::help_page(rect), scrolloff, now);
                self.help = Some(help);
                Some((rect, lines, total, help))
            }
            None => None,
        };

        // The two new overlays' scroll, by the same scrolloff rule the panes
        // use — one list-scrolling behaviour in the program, not three. The
        // palette's page is the rows the window left it room for.
        if let (Some(finder), Some(OverlayGeom::Finder(geometry))) = (&mut self.finder, &overlay) {
            finder.scroll_into_view(geometry.rows.len(), scrolloff, now);
        }
        if let (Some(search), Some(OverlayGeom::Search(geometry))) = (&mut self.search, &overlay) {
            search.scroll_into_view(geometry.page(), scrolloff, now);
        }
        // …and the other cards whose lists a short window cuts down, told
        // how many rows they were laid out with: what their keys scroll by
        // from now on, and where their bars' linger is stamped from.
        match (&mut self.dialog, &overlay) {
            (Some(Dialog::Confirm(confirm)), Some(OverlayGeom::Confirm(geometry))) => {
                confirm.fit(geometry.rows.len(), now);
            }
            (Some(Dialog::Conflict(conflict)), Some(OverlayGeom::Conflict(geometry))) => {
                conflict.fit(geometry.rows.len(), now);
            }
            (Some(Dialog::Sync(card)), Some(OverlayGeom::Sync(geometry))) => {
                card.fit(geometry.visible, now);
            }
            _ => {}
        }
        if let (Some(picker), Some(OverlayGeom::Picker(_, rects, _))) = (&mut self.picker, &overlay)
        {
            picker.fit(rects.len(), now);
        }
        // The undo history, told its rows before how many it showed, so a
        // step walked — or a job journalled under it — is the list rebuilt
        // rather than a scroll ([`HistoryCard::tick`]).
        if let (Some(card), Some(OverlayGeom::History(geometry))) =
            (&mut self.undo_history, &overlay)
        {
            card.tick(&geometry.rows);
            card.fit(geometry.rects.len(), geometry.rows.len(), now);
        }

        // ── The clock-driven bits, ticked once, before anything is drawn ────
        self.toasts.tick(now);
        // The rows the `w` panel is about, and the bars' targets. Built here
        // because the panel is painted from the same list the pointer was hit
        // tested against.
        let task_rows = match &overlay {
            Some(OverlayGeom::Panel(_, _, rows, _)) => rows.clone(),
            _ => Vec::new(),
        };
        if let Some(panel) = &mut self.panel {
            panel.tick(&task_rows, now);
            // …and then told how many rows it was laid out with: after the
            // tasks, so a view a task leaving the list moves is the list
            // rebuilt rather than a scroll ([`TaskPanel::tick`]).
            if let Some(OverlayGeom::Panel(_, rects, ..)) = &overlay {
                panel.fit(rects.len(), task_rows.len(), now);
            }
        }
        // What the clipboard is holding, as a set the row painter can ask in
        // constant time.
        let clip_paths = self.clip_set.of(&self.clipboard.paths);

        // ── The FLIP's "Last" (PLAN §2, §8) ─────────────────────────────────
        // Where every item the pane is about to draw *is*. Captured before the
        // painter exists because building it needs `&self` and the painter
        // holds the palette, and captured every frame because it is also the
        // "First" of whatever re-sort happens next.
        let layout_now = self.pane_layout(list_content, metrics.as_ref(), scroll_rows);
        if let Some(before) = self.flip_before.take() {
            self.flip = Flip::begin(&before, &layout_now, now);
        }
        self.last_layout = layout_now;
        // A finished animation is dropped rather than left holding a `Some`:
        // an option that is never `None` is a window that never stops asking
        // for frames (PLAN §1).
        if self.flip.as_ref().is_some_and(|flip| flip.finished(now)) {
            self.flip = None;
        }

        // ── The grid's thumbnails (PLAN §2) ─────────────────────────────────
        // Asked for before the painter, for the same borrow reason, and only
        // for the tiles that are on screen or one row past it — the cancel on
        // scroll past is `Thumbs::want` replacing the queue outright.
        if let Some(metrics) = &metrics {
            let wants = self.tile_wants(list_content, metrics, scroll_rows);
            self.thumbs().want(&wants);
        }

        // What git thinks of this directory (PLAN §7.3), asked once for the
        // whole frame. An `Arc` clone out of the cache: the rows then read it
        // without touching the lock the worker swaps statuses in under, so a
        // status landing mid-frame cannot change the picture half way down a
        // pane.
        let repo_status = self.repo_status();
        let repo_status = repo_status.as_deref();
        // The du mode is only ever about the directory that is on screen, and
        // it is ended by navigating away — this check is the belt to that
        // brace, for the frame between a navigation and the next update.
        let cwd_now = self.cwd();

        // ── Paint ───────────────────────────────────────────────────────────
        // The row painter is offered the pointer so it can say which of a row's
        // small right-hand marks it is inside (see [`ui::RowTips`]). Only over
        // the list: the parent column wears neither mark, and the preview's
        // directory body is a picture of a listing rather than one you point at.
        // …and not while the row hover is parked: the card belongs to the
        // highlight, and a tip hanging off a row that is not lit would be the
        // second answer to "which row is this?" all over again, in words.
        let row_tips = pointer
            .at
            .filter(|at| {
                list_content.contains(*at)
                    && overlay.is_none()
                    && !menu_live
                    && !self.row_hover.parked()
                    // The scrollbar's band overlaps the rows' far end, where
                    // their marks are, and a pointer on the bar is not
                    // pointing at a mark.
                    && !list_bar.is_some_and(|bar| bar.contains(*at))
            })
            .map(ui::RowTips::new);
        // The text field with the keyboard, for its painter to draw an input
        // method's composition in and to say where its caret went. The
        // composition is borrowed from its own field rather than through
        // `App::composing`, which would hold the whole of `self` through the
        // paint.
        let text_field = self.text_field().map(|field| field.field);
        let composition = self
            .composition
            .as_ref()
            .filter(|(owner, _)| Some(*owner) == text_field)
            .map(|(_, composition)| composition);
        let focus = crate::input::FieldFocus {
            field: text_field,
            composition,
            drawn: std::cell::Cell::new(None),
        };
        let paint = ui::Painting {
            painter: &painter,
            palette: &self.palette,
            theme: &self.theme,
            tags: &self.tag_colors,
            nerd: self.nerd,
            show_symlink: self.mgr.show_symlink,
            now,
            tips: row_tips.as_ref(),
            held: self.held_bar(),
            focus: Some(&focus),
        };

        // The three panes, all painted alike. There used to be a 2 pt accent
        // rule and a 4% tint on whichever one had the keyboard; the keyboard is
        // in the list now (PLAN §2.1) but for a walk down the sidebar, and there
        // the bright row says so.
        let list_ground = self.palette.base;
        // A folded pane is not painted at all, rather than painted at no
        // width: a plate's feathered edge is a hairline even when the plate is
        // nothing, and a hairline in the margin is a pane that is not quite
        // gone.
        let parent_shown = layout.parent.width() > 0.0;
        let preview_shown = layout.preview.width() > 0.0;
        if parent_shown {
            paint.pane(layout.parent, self.palette.mantle);
        }
        paint.pane(layout.list, self.palette.base);
        if preview_shown {
            paint.pane(layout.preview, self.palette.mantle);
        }

        let bump = self
            .bounce
            .as_ref()
            .map(|(dest, bounce)| (dest.as_path(), bounce.scale(now)));
        if parent_shown && showing_places {
            // Laid out again for a pane that is folding, which has no rows to
            // point at and still has them to show on its way out.
            let (place_keys, keys_alpha) = self.sidebar_keys(&place_items, now);
            let sliding =
                crate::sidebar::geometry(layout.parent, &place_items, self.sidebar.scroll);
            crate::sidebar::paint(
                &paint,
                &sliding,
                &place_items,
                &crate::sidebar::State {
                    here: self.sidebar_here(&place_items),
                    walk: self.walk_row(&place_items),
                    keys: &place_keys,
                    keys_alpha,
                    bump,
                },
                &self.hovers,
                &self.ripples,
            );
        }
        if let Some(parent) = self
            .tab()
            .parent
            .as_ref()
            .filter(|_| parent_shown && !showing_places)
        {
            paint.listing(ListView {
                pane: layout.parent,
                ground: self.palette.mantle,
                dir: &parent.dir,
                scroll_rows: parent.scroll_rows(now),
                // The list's step, not one of its own: the two columns are one
                // listing, and a parent whose rows were a different height
                // would put the folder you are in out of line with the folder
                // you came from.
                scale: self.scale,
                column: Column::Parent,
                hovers: &self.hovers,
                ripples: &self.ripples,
                cursor_fill: crate::theme::hover_fill(&self.palette),
                // The parent's marker is a fact about the path rather than a
                // cursor — nothing steers it — so it stays quiet.
                cursor_alpha: crate::ui::PARENT_MARKER,
                linemode: LineMode::None,
                dim: true,
                slow_load: now.duration_since(parent.scan_started) >= LOADING_DELAY,
                show_selection: false,
                // The clipboard's marks belong to the directory the yank was
                // made in, which is the list — the parent shows where you are,
                // not what you are carrying.
                clip: None,
                dragged: &drag_paths,
                // The parent column never re-sorts on its own — it follows the
                // list's sort, and by then it is a *different* listing.
                flip: None,
                // The same repository the list is in: the parent is an ancestor
                // of the current directory, so either it is inside the same
                // work tree — where the repository root's own row wants its
                // rollup dot — or it is above it, where every lookup misses and
                // the column is drawn empty. Both are right.
                git: repo_status,
                // Never in the parent column: the mode is about the directory
                // you are in, and a bar there would be measuring a different
                // parent's children.
                usage: None,
                // …and neither is the trash's column: the parent beside the
                // trash is a real directory, whose rows want their linemode.
                notes: None,
                // Beside a search's hits it is the root folder, whose rows are
                // names.
                paths: false,
                // The walk measures the directory you are in, not the one
                // above it — and the parent column's linemode is off anyway.
                folders: None,
                // The parent has the folder on screen in it, and is never
                // empty for long enough to say so.
                empty: ui::Empty::default(),
                bump,
            });
        }
        self.paint_scrollbar(&paint, Column::Parent, parent_bar, now);
        let keep_note = self.trash_empty_note();
        let list_view = ListView {
            pane: layout.list,
            ground: list_ground,
            dir: &self.tab().cwd.dir,
            scroll_rows,
            scale: self.scale,
            column: Column::List,
            hovers: &self.hovers,
            ripples: &self.ripples,
            cursor_fill: crate::theme::cursor_fill(&self.palette),
            // Full strength: the list's cursor is the one the keys go to (PLAN
            // §2.1) — except while they are walking the sidebar, when it only
            // says where they will be back to.
            cursor_alpha: if self.walking() {
                crate::ui::PARENT_MARKER
            } else {
                1.0
            },
            linemode: self.mgr.linemode,
            dim: false,
            slow_load: now.duration_since(self.tab().cwd.scan_started) >= LOADING_DELAY,
            show_selection: true,
            clip: (!clip_paths.is_empty()).then(|| ClipMark {
                paths: &clip_paths,
                cut: self.clipboard.mode == PasteMode::Cut,
            }),
            dragged: &drag_paths,
            flip: self.flip.as_ref(),
            git: repo_status,
            usage: self.usage.as_ref().filter(|u| u.is_about(&cwd_now)),
            // PLAN §7.4: in the trash the column is where each row came from,
            // which is the fact the view is read for.
            // …and in a content search's hits it is each file's first
            // matching line (PLAN §7.2, `crate::hits`).
            notes: match (&self.tab().trash, &self.tab().hits) {
                (Some(_), _) => Some(&self.trash_notes),
                (None, Some(view)) if view.mode() == search::Mode::Content => Some(&view.notes),
                _ if self.snapshot_here.is_some() => Some(&self.snapshot_notes),
                _ => None,
            },
            paths: self.tab().hits.is_some(),
            // Not over a search's hits: the walk is about the root's own
            // children, and a hit's name is a path, not one of them.
            folders: self
                .folders
                .is_about(&cwd_now, self.tabs.active_index())
                .then_some(&self.folders)
                .filter(|f| !f.is_empty() && self.tab().hits.is_none()),
            // An empty trash says how long it keeps things, since there is no
            // chip to hover while there is nothing in it.
            empty: ui::Empty {
                title: self.empty_title(),
                note: keep_note.as_deref(),
                invite: self.empty_invites(),
            },
            bump,
        };
        match (&metrics, &self.thumbs) {
            // PLAN §2's grid. Same directory, same cursor, same selection and
            // the same drag — a different function from an index to a
            // rectangle, and nothing else.
            (Some(metrics), Some(thumbs)) => grid::paint(
                &paint,
                GridView {
                    pane: list_view.pane,
                    ground: list_view.ground,
                    dir: list_view.dir,
                    scroll_rows: list_view.scroll_rows,
                    metrics: *metrics,
                    hovers: list_view.hovers,
                    ripples: list_view.ripples,
                    cursor_alpha: list_view.cursor_alpha,
                    thumbs,
                    clip: list_view.clip,
                    dragged: list_view.dragged,
                    flip: list_view.flip,
                    slow_load: list_view.slow_load,
                    git: list_view.git,
                    empty: list_view.empty,
                    bump: list_view.bump,
                },
            ),
            // The list, and the impossible case where a grid is wanted but its
            // workers would not start — which is a directory drawn as a list
            // rather than a directory drawn as nothing.
            _ => paint.listing(list_view),
        }
        self.paint_scrollbar(&paint, Column::List, list_bar, now);
        // What the pointer turned out to be on, now that the rows have been
        // drawn. The fade is the window's own instant-in/eased-out, so the card
        // arrives with the pointer and lingers a moment behind it; the rect is
        // remembered with it, because a mark on its way out has to be drawn
        // somewhere and the row it belonged to may already have scrolled.
        let found = row_tips.as_ref().and_then(ui::RowTips::found);
        self.tips.tick(found.map(|(tip, _)| tip), None, now);
        if found.is_some() {
            self.tip = found;
        }
        if let Some((tip, rect)) = self.tip {
            chrome::tip(
                &paint,
                area,
                rect,
                &[tip.text().to_string()],
                1,
                self.tips.hover(tip),
            );
        }
        // Inside an archive the preview pane is the entry's facts card
        // (PLAN §7.3), because there is no file on the disk for the preview
        // pipeline to open.
        match self.tab().archive.as_ref() {
            // …and a folded pane is nothing, whatever it would have shown —
            // from the moment it starts folding, so what slides away is an
            // empty plate rather than a card squeezed to nothing.
            _ if !preview_shown || !preview_open => {}
            Some(browse) => {
                let entry = self
                    .tab()
                    .cwd
                    .dir
                    .cursor_entry()
                    .and_then(|row| browse.inner(&row.path))
                    .and_then(|inner| browse.tree.get(&inner));
                match entry {
                    Some(entry) => {
                        let body = self
                            .archive_preview
                            .as_ref()
                            .filter(|(a, i, _)| *a == browse.path && *i == entry.path)
                            .and_then(|(_, _, body)| body.as_deref());
                        crate::archive::card(
                            &paint,
                            layout.preview,
                            entry,
                            browse.tree.format(),
                            body,
                        );
                    }
                    // An empty archive, or a filter that matched nothing: the
                    // same quiet label an empty directory's preview gets.
                    None => paint.quiet_label(ui::content_rect(layout.preview), "nothing to show"),
                }
            }
            // On a remote service the hovered path is a URL, so the pane is the
            // row's facts card and — for small text that has come down — its
            // body (PLAN §7.6).
            None if self.tab().remote.is_some() => {
                let service = self
                    .tab()
                    .remote
                    .as_ref()
                    .map(|s| s.at.service.clone())
                    .unwrap_or_default();
                match self.tab().cwd.dir.cursor_entry() {
                    Some(entry) => {
                        let state = self
                            .remote_preview
                            .as_ref()
                            .filter(|p| Path::new(&p.url) == entry.path);
                        crate::remote::card(
                            &paint,
                            layout.preview,
                            entry,
                            &service,
                            state.and_then(|p| p.body.as_deref()),
                            state.is_some_and(|p| p.loading),
                        );
                    }
                    None => paint.quiet_label(ui::content_rect(layout.preview), "nothing to show"),
                }
            }
            None => crate::preview::preview(&paint, layout.preview, &mut self.preview, ppp, now),
        }
        // Over the pane's own body — the cached thumbnail is the poster the
        // first decoded frame lands on top of — and under everything else.
        if let Some(state) = &transport {
            let content = ui::content_rect(layout.preview);
            let clipped = painter.with_clip_rect(content);
            match frame_tex {
                Some(tex) => {
                    // The decoder hands out coded pixels; the container's
                    // display matrix is the pane's to apply (PLAN §6). Turning
                    // the *footprint* as well as the picture is what makes a
                    // portrait clip's frame cover exactly the rectangle its
                    // poster covered.
                    let (rotation, mirrored) = media_info
                        .as_ref()
                        .map(|info| (info.rotation, info.mirrored))
                        .unwrap_or((0, false));
                    let size = crate::preview::oriented_size((tex.width, tex.height), rotation);
                    // …and then the pane's zoom and pan, which a clip keeps
                    // while it plays: the frames land inside a transform, not
                    // beside one (`preview::gesture`).
                    let rect = self
                        .preview
                        .view()
                        .apply(crate::preview::fit_rect(content, size, ppp));
                    clipped.add(egui::Shape::mesh(crate::preview::oriented_mesh(
                        tex.id,
                        rect,
                        rotation,
                        mirrored,
                        // The frame's tint: white is the video as it is,
                        // whichever side the window is on.
                        egui::Color32::WHITE,
                    )));
                }
                // Audio, or a video whose first frame has not landed: the card
                // says what the list cannot — how long, what codec, what rate.
                // Not over a song's sleeve, which the pane draws itself.
                None => {
                    if let Some(info) = &media_info {
                        if crate::playback::strip::card_shows(info, self.preview.poster()) {
                            crate::playback::strip::audio_card(&paint, content, info, 1.0);
                        }
                    }
                }
            }
            // …and the strip over it, which reports back where its controls
            // landed so the *next* frame's pointer pass can claim exactly the
            // track and exactly the button. Over a video it sits on a black
            // scrim on the picture rather than on the pane, so it is drawn in
            // the dark palette whichever side the window is on
            // ([`Palette::for_media`]); an audio clip's strip is on the pane's
            // own ground, and in its colours.
            let over = ui::Painting {
                palette: if state.has_video {
                    &self.media_palette
                } else {
                    &self.palette
                },
                ..paint
            };
            self.transport_hits = crate::playback::strip::paint(
                &over,
                content,
                state,
                strip_alpha,
                // Not mid-band or mid text selection: a drag crossing the
                // strip is not a hand reaching for its button (see
                // [`select::gesture_filter`], which does the same for
                // everything the hit test answers — the strip keeps its own
                // pointer).
                pointer
                    .at
                    .filter(|at| self.gesture().is_none() && layout.in_preview(*at)),
                crate::playback::strip::Grab {
                    scrubbing: self.scrubbing,
                    down: pointer.down,
                    overshoot: self.scrub_overshoot_at(now),
                },
            );
        } else {
            // Nothing mounted: the controls are not on screen, so there is
            // nothing for a press to land on. Left standing, last file's
            // geometry would take a click over a photograph.
            self.transport_hits = None;
        }

        // The band, over the rows it is selecting (PLAN §7.5). A wash and a
        // hairline: it has to be unmistakable without hiding the names it is
        // being drawn across, so the fill is barely there and the *edge* is
        // what makes it a rectangle.
        //
        // Painted here, after all three panes, and clipped to the panes as a
        // whole rather than to the list: a band can start in the parent column
        // or the preview pane, and the rectangle has to be where the pointer
        // is — a band visible only once it reached the list would be a drag
        // with nothing under the hand. Under the chrome, the tray and every
        // card, which are all drawn after it.
        if let (Some(band), Some(at)) = (&self.band, pointer.at) {
            let panes = layout.parent.union(layout.list).union(layout.preview);
            let step = grid::pane_step(metrics.as_ref(), self.scale);
            let rect = crate::mouse::band(band.origin_at(scroll_rows, step), at).intersect(panes);
            // Both corners can be off the panes at once — the origin carried
            // away by the scroll and the pointer past the window's edge — and
            // then there is nothing on screen to draw.
            if !rect.is_negative() {
                let clipped = painter.with_clip_rect(panes);
                clipped.rect_filled(
                    rect,
                    ui::ROW_RADIUS,
                    chrome::fade(self.palette.blue, BAND_FILL),
                );
                clipped.rect_stroke(
                    rect,
                    ui::ROW_RADIUS,
                    egui::Stroke::new(1.0, chrome::fade(self.palette.blue, BAND_EDGE)),
                    egui::StrokeKind::Inside,
                );
            }
        }

        // The divider in the hand: a hairline down the middle of its gap, in
        // the accent every live thing in the window wears. Only while it is
        // held — at rest a divider is the gap, and the gap needs no line —
        // and at full strength only while home has hold of it, which is how
        // the magnet is seen as well as felt.
        if let Some(which) = self.dividers.dragging() {
            let accent = if self.dividers.held_at_home() {
                self.palette.blue
            } else {
                chrome::fade(self.palette.blue, DIVIDER_FREE)
            };
            let zone = layout.dividers[which.index()];
            // One point wide, its left edge on a pixel, so it is one crisp
            // line rather than two half-lit ones.
            let left = ((layout.hairlines[which.index()] - 0.5) * ppp).round() / ppp;
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(left, zone.top()),
                    egui::pos2(left + 1.0, zone.bottom()),
                ),
                0,
                accent,
            );
        }

        // ── The chrome ──────────────────────────────────────────────────────
        // How far the top row's ground is tinted towards the filter's blue,
        // which is the *only* mark a committed filter leaves on the chrome
        // besides its chip. Measured once because the active tab is drawn in
        // that same ground: the two are one shape and must be one colour.
        // Zero while a prompt is open — the prompt row is its own indication,
        // and the filter it is editing is not committed yet.
        let bar_filter = match &self.prompt {
            Some(prompt) if !prompt.kind.anchored() => 0.0,
            _ => self
                .filter_chip
                .as_ref()
                .map(|chip| chip.alpha(now))
                .unwrap_or(0.0),
        };
        if let Some(strip) = layout.strip {
            let carry = self.tab_carry(strip, now);
            chrome::tab_strip(
                &paint,
                strip,
                &tab_titles,
                self.tabs.active_index(),
                bar_filter,
                &tab_widths,
                carry.as_ref(),
                &self.hovers,
                &self.ripples,
            );
        }
        // The yank tray, over the panes and under every modal (PLAN §7.1).
        crate::tray::paint(
            &paint,
            &self.clipboard,
            &tray_geometry,
            self.tray_first,
            &self.hovers,
            &self.ripples,
        );
        // …and its bar, from the rows it drew, by the panes' rule.
        if tray_geometry.card.is_some() {
            self.tray_bar.saw(self.tray_first as f32, now);
        } else {
            self.tray_bar = crate::scrollbar::Linger::default();
        }
        if let Some(bar) = crate::tray::bar(&tray_geometry, self.tray_first, self.clipboard.len()) {
            crate::scrollbar::paint_card(
                &paint,
                &bar,
                crate::scrollbar::Surface::Tray,
                &self.hovers,
                self.tray_bar.scrolled_at(),
                1.0,
            );
        }
        // ── The top row (PLAN §2) ───────────────────────────────────────────
        // A non-anchored prompt takes the crumbs' place, in the same row: the
        // keyboard is in one place at a time, and a prompt that opened a line
        // of its own would move every row in the window to say so
        // (`delightful-ui` §8).
        // Whether the strip is above the top row, and therefore whether the
        // row squares its north-west corner so its left edge and the first
        // tab's are one straight line ([`chrome::bar_corners`]).
        //
        // Deliberately about the *strip*, not about which tab is active: with
        // no plate on the inactive tabs the corner is only ever beside a
        // straight edge or beside nothing, and rounding it back whenever the
        // first tab was not the live one would be the window's frame moving in
        // answer to a keystroke about its contents. One flag, one place, if
        // that ever wants revisiting.
        // Square only while the *first* tab is the active one: that is the
        // tab whose fill runs straight down into this corner. See
        // [`chrome::bar_corners`].
        let joined = layout.strip.is_some() && self.tabs.active_index() == 0;
        match &self.prompt {
            // …except the help filter, which belongs to the sheet drawn over
            // this row: a field painted here would be behind the sheet's own
            // scrim, which is where it used to be — the caret was legible only
            // as a smear.
            Some(prompt) if !prompt.kind.anchored() && !prompt.kind.is_help() => {
                // The directory the prompt is about, kept as context on the
                // left when the field can spare the room.
                chrome::prompt_row(&paint, layout.path, prompt, self.prompt_tail(), joined);
            }
            _ => {
                let cluster = self.cluster(now);
                chrome::path_bar(
                    &paint,
                    area,
                    layout.path,
                    &self.path_bar.1,
                    self.filter_chip_text(),
                    bar_filter,
                    joined,
                    &cluster,
                    &top_geom,
                    self.menu
                        .as_ref()
                        .is_some_and(|menu| menu.live() && menu.kind == menu::Kind::App),
                    &self.hovers,
                    &self.ripples,
                );
                for (tool, rect) in &top_geom.tools {
                    let warm = self.hovers.hover(Control::Tool(*tool));
                    if warm > 0.0 && !self.overlay_open() {
                        chrome::tip(&paint, area, *rect, &[self.tool_tip(*tool)], 1, warm);
                    }
                }
                if parent_shown && showing_places && !self.overlay_open() {
                    self.place_tips(&paint, area, &places, &place_items);
                }
            }
        }

        // The folders under `Go to:`, hung from it. Asked of the prompt again,
        // which a press this frame may have closed.
        if self.path_prompt_open() {
            self.path_menu.saw(now);
            crate::pathmenu::paint(&paint, &self.path_menu, &self.hovers, &self.ripples);
        }

        // The help sheet, over the panes and the top row: its scrim dims the
        // whole window, and its filter is typed in the card's own heading.
        if let Some((rect, lines, total, help)) = &help_view {
            // The live field, drawn in the sheet's heading. **Query and caret
            // come from one source**: the caret is a byte offset into the
            // *buffer*, and measuring it against `help_query` — the copy the
            // buffer last published — is measuring one string with a ruler cut
            // for another. They agree while nothing is in flight and disagree
            // exactly when the field has been typed into, which is the whole
            // time anybody is looking at it. With the field closed there is no
            // caret and the published query is all there is.
            let filter = match self.prompt.as_ref().filter(|p| p.kind.is_help()) {
                Some(prompt) => help::Filter {
                    query: prompt.query(),
                    caret: Some(prompt.caret()),
                },
                None => help::Filter {
                    query: &self.help_query,
                    caret: None,
                },
            };
            chrome::help_overlay(
                &paint,
                area,
                *rect,
                lines,
                help,
                *total,
                filter,
                pointer.at,
                &self.hovers,
                &self.ripples,
            );
        }

        // An anchored prompt (`r`, `R`, the conflict rename) floats over the
        // row it is about, so the top row keeps saying where you are
        // underneath it.
        let anchored = self.prompt.as_ref().filter(|prompt| prompt.kind.anchored());

        // ── The modal surfaces, over the panes and the top row ─────────────
        // The rename card is measured again for its paint: a press this frame
        // may have moved a caret, opened or closed the `{` list or scrolled a
        // line, and the hit test has had its use of the measurement from
        // before it.
        if matches!(self.dialog, Some(Dialog::Bulk(_))) {
            overlay = self.overlay_geometry(&painter, area, &layout, area.bottom() - ui::GAP);
        }
        // The scrim under a card that dims the window, from the one list of
        // those cards ([`OverlayGeom::backdrop`]). Only under a card that is
        // still up: a press this frame can have closed the one measured, or
        // put another in its place, and a scrim with no card on it would be a
        // flash of dark over nothing.
        if overlay
            .as_ref()
            .is_some_and(|geometry| geometry.backdrop() && self.overlay_up(geometry))
        {
            painter.rect_filled(area, 0, crate::theme::scrim(&self.palette));
        }
        match (&overlay, &self.dialog) {
            (Some(OverlayGeom::Mounts(geometry)), _) => {
                if let Some(card) = &self.mounts {
                    crate::mounts::paint(&paint, card, geometry, &self.hovers, &self.ripples);
                }
            }
            (Some(OverlayGeom::Bulk(geometry)), Some(Dialog::Bulk(bulk))) => {
                dialog::paint_bulk(&paint, bulk, geometry, &self.hovers, &self.ripples);
            }
            (Some(OverlayGeom::Confirm(geometry)), Some(Dialog::Confirm(confirm))) => {
                dialog::paint_confirm(&paint, confirm, geometry, &self.hovers, &self.ripples);
            }
            (Some(OverlayGeom::Sync(geometry)), Some(Dialog::Sync(card))) => {
                crate::sync::paint(&paint, card, geometry, &self.hovers, &self.ripples);
            }
            (Some(OverlayGeom::Permissions(geometry)), Some(Dialog::Permissions(card))) => {
                crate::permissions::paint(&paint, card, geometry, &self.hovers, &self.ripples);
            }
            (Some(OverlayGeom::Print(geometry)), Some(Dialog::Print(card))) => {
                crate::printcard::paint(&paint, card, geometry, &self.hovers, &self.ripples);
            }
            (Some(OverlayGeom::Conflict(geometry)), Some(Dialog::Conflict(conflict))) => {
                dialog::paint_conflict(&paint, conflict, geometry, &self.hovers, &self.ripples);
            }
            _ => {}
        }
        if let (Some(OverlayGeom::Picker(card, rows, _)), Some(picker)) = (&overlay, &self.picker) {
            open::paint_picker(&paint, *card, rows, picker, &self.hovers, &self.ripples);
        }
        if let (Some(OverlayGeom::Spot(geometry)), Some(spot)) = (&overlay, &self.spot) {
            spot::paint(&paint, spot, geometry, &self.hovers, &self.ripples, now);
        }
        if let (Some(OverlayGeom::Finder(geometry)), Some(finder)) = (&overlay, &self.finder) {
            overlay::paint_finder(&paint, geometry, finder, &self.hovers, &self.ripples);
        }
        if let (Some(OverlayGeom::Search(geometry)), Some(search)) = (&overlay, &self.search) {
            overlay::paint_search(&paint, geometry, search, &self.hovers, &self.ripples);
        }
        if let (Some(OverlayGeom::History(geometry)), Some(card)) = (&overlay, &self.undo_history) {
            history::paint(&paint, geometry, card, &self.hovers, &self.ripples);
        }
        if let (Some(OverlayGeom::Panel(card, rects, ..)), Some(panel)) = (&overlay, &self.panel) {
            panel::paint(
                &paint,
                *card,
                rects,
                &task_rows,
                panel,
                &self.hovers,
                &self.ripples,
                now,
            );
        }
        // A card button's tooltip — what it does and its key, the way
        // delightvideo says it — over every card, so no later row covers it.
        if let Some(overlay) = overlay.as_ref().filter(|_| self.overlay_open()) {
            for (control, warm) in self.hovers.warm() {
                if !matches!(control, Control::RowButton(..) | Control::CardButton(_)) {
                    continue;
                }
                if let (Some(rect), Some(line)) =
                    (overlay.rect_of(control), self.button_tip(control))
                {
                    chrome::tip(&paint, area, rect, &[line], 1, warm);
                }
            }
        }

        // The floating prompt goes over the card that opened it — the conflict
        // resolver's rename is a field *in* that dialog.
        if let Some(prompt) = anchored {
            let anchor = match &overlay {
                Some(OverlayGeom::Conflict(geometry)) => geometry.card,
                _ => self.cursor_rect,
            };
            chrome::prompt_popup(&paint, area, anchor, prompt);
        }

        // ── The drag, over everything it is being carried across ────────────
        // After the chrome, because two of the four kinds of target *are* the
        // chrome: a ring drawn before the tab strip would be painted over by
        // the chip it is ringing.
        // A drag from another application, announced at the window's own edge.
        // Not for our *own* drag come back through the compositor: the window
        // does not need telling that it is about to be handed something it is
        // holding.
        if self
            .incoming
            .as_ref()
            .is_some_and(|incoming| !incoming.ours)
        {
            paint.drop_window(area);
        }
        if let Some(zones) = &self.zones {
            let progress = self
                .drag
                .as_ref()
                .map(|drag| drag.spring.progress(now))
                .unwrap_or(0.0);
            let live = dragging.as_ref().and_then(|frame| frame.target);
            for (target, amount) in self.targets.warm() {
                let Some(rect) = zones.rect_of(target) else {
                    continue;
                };
                let radius = match target {
                    dnd::Target::Pane(_) => ui::PANE_RADIUS,
                    _ => ui::ROW_RADIUS,
                };
                // The badge only fills on the target the hold is actually
                // against — a ring left fading behind the drag is a memory,
                // and a memory does not have a countdown running.
                let filling = if Some(target) == live { progress } else { 0.0 };
                paint.drop_target(rect, radius, amount, filling);
            }
        }
        // One row of the listing the drag came off — `self.scale` is what
        // `dnd::Zones` is handed and what the rows themselves were drawn at, so
        // the card is the size of the thing in the hand at every step of the
        // view-scale ladder (PLAN §4.1).
        let ghost_row = self.scale.row_height;
        if let (Some(frame), Some(drag)) = (&dragging, &self.drag) {
            let cards = dnd::ghost_cards(frame.at, drag.paths.len(), ghost_row);
            paint.ghost(
                &cards,
                &ui::GhostFace {
                    icon: drag.face.icon(&self.theme, &self.palette),
                    name: &drag.label,
                    count: dnd::ghost_badge(drag.paths.len()),
                    verb: frame.label,
                },
                1.0,
            );
        }
        // A tab being pulled out of the strip (PLAN §2). One card, because a
        // tab is one thing; the verb chip says what letting go would do, and
        // it is empty until the gesture has actually armed — a ghost that
        // promised a window before the threshold was crossed would be the
        // gesture lying about itself.
        // …and only while it is *leaving*: inside the band the chip itself is
        // in the strip under the pointer, and a second copy of it on a card
        // would be the drag showing the same tab twice.
        if let (Some(drag), Some(strip)) = (&self.tab_drag, layout.strip) {
            if !chrome::reordering(strip, drag.at) {
                let armed = crate::window::armed(drag.from, drag.at, strip);
                let cards = dnd::ghost_cards(drag.at, 1, ghost_row);
                paint.ghost(
                    &cards,
                    &ui::GhostFace {
                        icon: drag.face.icon(&self.theme, &self.palette),
                        name: &drag.label,
                        count: None,
                        verb: if armed { "New window" } else { "" },
                    },
                    1.0,
                );
            }
        }
        // The one that was let go over a folder, on its way into it. Drawn
        // where it was let go and then moved as one picture, so the name and
        // the count shrink with the card they are on.
        if let Some(landing) = &self.landing {
            let layer = painter.layer_id();
            let start = painter.ctx().graphics_mut(|g| g.entry(layer).next_idx());
            let cards = dnd::ghost_cards(landing.flight.at(), landing.flight.count(), ghost_row);
            paint.ghost(
                &cards,
                &ui::GhostFace {
                    icon: landing.face.icon(&self.theme, &self.palette),
                    name: &landing.label,
                    count: dnd::ghost_badge(landing.flight.count()),
                    // What it was going to do is being done.
                    verb: "",
                },
                landing.flight.alpha(now),
            );
            let into = landing.flight.transform(now);
            painter.ctx().graphics_mut(|g| {
                let list = g.entry(layer);
                let end = list.next_idx();
                list.transform_range(start, end, into);
            });
        }
        // …and the cancelled one on its way home, which outlives the drag.
        if let Some(home) = &self.spring_back {
            let cards = dnd::ghost_cards(home.spring.at(now), home.spring.count(), ghost_row);
            paint.ghost(
                &cards,
                &ui::GhostFace {
                    icon: home.face.icon(&self.theme, &self.palette),
                    name: &home.label,
                    count: dnd::ghost_badge(home.spring.count()),
                    // A drag that is being cancelled is not carrying a verb any
                    // more; the chip goes with the decision it described.
                    verb: "",
                },
                home.spring.alpha(now),
            );
        }

        // The toast sits at the window's own bottom edge now that there is no
        // bar to sit above, and under the which-key card: a message about what
        // just happened must not cover the answer to the key being held down
        // now. Centred, and well clear of the yank tray, which hangs from the
        // top row's right end (PLAN §7.1): two transient surfaces stacking in
        // one place is how a notice ends up under a tray.
        self.toasts
            .paint(&paint, area, area.bottom(), &self.hovers, now);

        // The menu is over everything below it — it is the most recent thing
        // the user asked for — and under the which-key card, which is an answer
        // to a key being held down right now.
        if let (Some(menu), Some(geometry)) = (&self.menu, &menu_geometry) {
            menu::paint(&paint, menu, geometry, &self.hovers, &self.ripples, now);
        }

        // Last, and over everything: the card is an answer to a key that is
        // being held down right now, so nothing may cover it.
        if self.which.visible(now) {
            // Laid out again rather than taken from the hit test's: a click on
            // a row whose binding goes on has just replaced the rows, and a
            // card on its way out was not measured for the pointer at all.
            let geometry = crate::whichkey::geometry(
                &painter,
                area,
                area.bottom(),
                &self.which_rows,
                self.which.first(),
            );
            self.which.fit(&geometry, now);
            chrome::which_key(
                &paint,
                &geometry,
                &self.which_rows,
                self.which.alpha(now),
                &self.hovers,
                &self.ripples,
            );
            // …and its bar, by the panes' rule, fading with the card.
            if let Some(bar) = crate::whichkey::bar(&geometry) {
                crate::scrollbar::paint_card(
                    &paint,
                    &bar,
                    crate::scrollbar::Surface::WhichKey,
                    &self.hovers,
                    self.which.scrolled_at(),
                    self.which.alpha(now),
                );
            }
        }

        // The caption buttons the window draws for the title bar (W4.39),
        // over everything: nothing the window shows covers the title bar's.
        if let (Some(buttons), Some(gfx)) = (layout.caption, &self.gfx) {
            chrome::caption_buttons(
                &paint,
                buttons,
                crate::platform::window::caption_pointer(&gfx.window),
                gfx.window.is_maximized(),
            );
        }

        // The input method, told where the caret of the field with the
        // keyboard is, or that there is none (`App::ime_request`). After the
        // paint, which is what knows where it is, and after a composition
        // whose field lost the keyboard this frame has gone.
        self.field_caret = text_field.zip(focus.drawn.get());
        let interrupt = self.settle_composition();
        let ime = self.ime_request(interrupt);
        ui.ctx().output_mut(|output| output.ime = ime);

        // A menu whose fade is over is gone: see the `menu` row below.
        if self.menu.as_ref().is_some_and(|menu| menu.spent(now)) {
            self.menu = None;
        }

        // The app menu as this frame leaves it, for the system's menu bar
        // where that is where it lives (macOS, M2.37).
        self.publish_menu_bar();

        // ── The repaint discipline, in one place (PLAN §1) ──────────────────
        // A frame is asked for only while something is actually moving. A
        // pointer parked on a row holds a 1.0 that will be 1.0 again next
        // frame, and `animating()` says so — idle costs zero frames.
        let animating = [
            ("hovers", self.hovers.animating()),
            ("row tips", self.tips.animating()),
            ("ripples", self.ripples.animating(now)),
            // The clipboard chip's way off the top row. Instant in, so only
            // the leaving half ever asks for a frame (PLAN §1, §8).
            (
                "yank",
                self.yank
                    .as_ref()
                    .is_some_and(|chip| chip.leaving.is_some() && !chip.spent(now)),
            ),
            // …and the committed filter's, which leaves by the same rule.
            (
                "filter-chip",
                self.filter_chip
                    .as_ref()
                    .is_some_and(|chip| chip.leaving.is_some() && !chip.spent(now)),
            ),
            ("tab", self.tab().animating(now)),
            // The panes' scrollbars on their way out. The fade only: the
            // linger before it is one wake-up (`next_deadline`), and a bar
            // held up by the pointer is the hover's to fade.
            (
                "scrollbar",
                self.scrolled_at()
                    .any(|at| crate::scrollbar::fading(Some(at), now)),
            ),
            ("preview", self.preview.animating(now)),
            // A pane folding or opening, a reset's slide, a stretched divider
            // springing back. All three end, and `Dividers::settle` drops them
            // when they do.
            ("dividers", self.dividers.animating(now)),
            // The picture's zoom and pan: a wheel blend, a double-click, a
            // fling, the spring back to fit. Named apart from "preview" so
            // `DF_FRAME_LOG` says *which* half of the pane is holding the frame
            // rate up (PLAN §1's audit).
            ("preview-zoom", self.preview.gesture_animating()),
            // The usage bars' grow-in, which stops asking the moment the sweep
            // has landed — and a walk that is still streaming does not ask
            // either, because a new number wakes the loop through the notifier
            // rather than by polling (PLAN §1).
            (
                "usage",
                self.usage.as_ref().is_some_and(|u| u.animating(now)),
            ),
            // A *playing* file streams frames and says so; a paused one says
            // so only while a frame it asked for — a seek, a step, a new
            // source — has not landed, and then stops (PLAN §1's idle rule).
            (
                "playback",
                self.player
                    .as_ref()
                    .is_some_and(|p| p.is_playing() || p.awaiting_frame()),
            ),
            ("which", self.which.fading()),
            // The menu's dismissal fade. It ends, and `Menu::spent` is what
            // drops it — an option that is never `None` is a window that never
            // stops asking for frames (PLAN §1).
            ("menu", self.menu.as_ref().is_some_and(|menu| !menu.live())),
            // A scrolled menu's bar on its way out, by the panes' rule: the
            // fade only, the linger before it being one wake-up
            // (`next_deadline`), and a card that fits having no bar to fade.
            (
                "menu-bar",
                self.menu.as_ref().is_some_and(|menu| menu.bar_fading(now)),
            ),
            ("toast", self.toasts.animating(now)),
            // The FLIP's travel and the fades either side of it. It is dropped
            // the moment it arrives (see the frame), so this can never be
            // stuck on.
            ("flip", self.flip.is_some()),
            // The drop rings' fade-out, and the ghost's flight home. The drag
            // itself is not here: a ghost parked under a stationary pointer is
            // the same pixels next frame, and it moves only when the pointer
            // does — which brings its own frame with it.
            ("targets", self.targets.animating()),
            ("spring", self.spring_back.is_some()),
            ("landing", self.landing.is_some()),
            ("bounce", self.bounce.is_some()),
            // The strip opening a slot for a chip being carried along it, and
            // the chip's own last few points into that slot. Both are dropped
            // the moment they finish, so neither can stick on.
            (
                "tabslide",
                self.tab_land.is_some()
                    || self
                        .tab_drag
                        .as_ref()
                        .is_some_and(|drag| !drag.slide.finished(now)),
            ),
            // The seek handle's rubber band settling back onto the end of the
            // track. It is dropped the moment it lands (`media_pointer`), so
            // this cannot be stuck on.
            ("scrub", self.scrub_spring.is_some()),
            // A band hanging over the list pane's edge, scrolling it towards
            // the pointer. Only while there is somewhere left to scroll and the
            // window has the keyboard (`App::tick_band`): a band held still
            // inside the pane asks for nothing, because the pointer brings its
            // own frame when it moves, and neither does one pressed against the
            // end of the listing. The glide the scroll starts is the "tab"
            // row's, and it settles on its own.
            (
                "band-scroll",
                self.band.as_ref().is_some_and(|band| band.scrolling),
            ),
            // A text selection held past the prompt field's edge, scrolling the
            // line towards the pointer — by the band's rules, for the band's
            // reasons (`App::drag_text`).
            (
                "field-scroll",
                self.press
                    .and_then(|press| press.in_prompt)
                    .is_some_and(|field| field.scrolling),
            ),
            (
                "tasks",
                self.panel.as_ref().is_some_and(|p| p.animating(now)),
            ),
        ];
        // …and the floating cards' bars on their way out, one row a card so
        // `DF_FRAME_LOG` says which, by the panes' rule: the fade only, the
        // linger before it being one wake-up (`next_deadline`) and a bar the
        // pointer holds up being the same pixels next frame.
        let bars = crate::scrollbar::Surface::ALL.map(|surface| {
            let at = self.card_scrolled_at(surface);
            (surface.name(), crate::scrollbar::fading(at, now))
        });
        let animating: Vec<(&str, bool)> = animating.into_iter().chain(bars).collect();
        // DF_FRAME_LOG=1 names whoever is holding the frame rate up — the
        // instrument for the Phase 6 "zero repaints at rest" audit, because a
        // stuck `animating()` source is invisible from outside.
        if frame_log_enabled() {
            let hot: Vec<&str> = animating
                .iter()
                .filter(|(_, on)| *on)
                .map(|(n, _)| *n)
                .collect();
            log::info!("frame: animating={hot:?}");
        }
        if animating.iter().any(|(_, on)| *on) {
            ui.ctx().request_repaint();
        } else if let Some(due) = self.next_deadline(now) {
            // The *scheduled* wake-ups, and there are exactly two kinds: the
            // moment a slow read earns its label, and the moment a held chord
            // earns its which-key card. Both are a single instant known in
            // advance, so both are a `WaitUntil` and neither is a poll.
            ui.ctx().request_repaint_after(due);
        }
    }

    /// When the next frame is owed by something that is *waiting* rather than
    /// moving. `None` is the resting state: no deadline, no frame.
    fn next_deadline(&self, now: Instant) -> Option<Duration> {
        let card = self
            .which
            .deadline(self.keys.which_key_due())
            .map(|at| at.saturating_duration_since(now));
        // Four waiters now: a slow directory read, a held chord, the preview
        // (its own "reading…" label and its scrollbar's linger), and the toast
        // — which asks for exactly one wake-up, the instant its fade begins.
        // …and two of the transport's: the moment the position strip finishes
        // its linger and starts to fade, and the moment a source the cursor has
        // left runs out of its grace and is torn down. Both are single instants
        // known in advance, so both are a `WaitUntil` and neither is a poll.
        let strip = self
            .player
            .as_ref()
            .filter(|player| player.is_playing())
            .map(|player| player.strip_deadline().saturating_duration_since(now))
            .filter(|d| !d.is_zero());
        let grace = self
            .player
            .as_ref()
            .and_then(Player::grace_deadline)
            .map(|at| at.saturating_duration_since(now));
        // …and the drag's: a hold over a folder has to spring it open even if
        // the hand never moves again, which is a single instant known in
        // advance and therefore a deadline rather than a poll.
        let spring = self
            .drag
            .as_ref()
            .and_then(|drag| drag.spring.deadline())
            .map(|at| at.saturating_duration_since(now));
        // …the search's debounce, which is the instant a query stops changing
        // and a process is owed (PLAN §7.2)…
        let search = self.search.as_ref().and_then(|s| s.deadline(now));
        // …and the state file's write-behind (PLAN §2). Both are a single
        // instant known in advance, so both are a `WaitUntil` and neither is a
        // poll.
        let state = self.state_due.deadline(now);
        // …and the folder-size re-walk's. A directory that churned and then
        // went quiet is owed a fresh walk at a known instant, and without it
        // here its numbers stay behind until something unrelated wakes the
        // window — which on an idle desktop is nothing at all.
        let folders = self
            .folders
            .due_at()
            .map(|at| at.saturating_duration_since(now));
        // …and a search's hits, whose folders the watcher marked: their rows
        // are read again at one instant known in advance, on the same quiet
        // period (`crate::hits`'s "No watcher").
        let hits = self
            .tabs
            .iter()
            .filter_map(Tab::hits_due_at)
            .min()
            .map(|at| at.saturating_duration_since(now));
        // …and the clipboard's patience. A native copy or paste that is never
        // answered has to fail *out loud*, and it cannot do that on a frame
        // nothing asked for (see [`CLIPBOARD_ANSWER`]).
        let clipboard = self
            .pending_copy
            .front()
            .map(|copy| copy.asked)
            .into_iter()
            .chain(self.pending_paste.as_ref().map(|paste| paste.asked))
            .min()
            .map(|at| (at + CLIPBOARD_ANSWER).saturating_duration_since(now));
        // …and the fallback copy's settle window, which is the same rule at a
        // shorter distance: `c c` in a window nothing else is happening in owes
        // a toast 150 ms later and needs a frame to say it in.
        let wl_copy = self
            .wl_copy
            .as_ref()
            .filter(|copy| copy.message.is_some())
            .map(|copy| (copy.started + WL_COPY_SETTLE).saturating_duration_since(now));
        [
            self.loading_deadline(now),
            self.remote_preview_deadline(now),
            card,
            self.preview.next_deadline(now),
            self.toasts.deadline(now),
            strip,
            grace,
            spring,
            search,
            state,
            folders,
            hits,
            // …and a rescan the watcher is owed.
            self.tab()
                .rescan_due_at()
                .map(|at| at.saturating_duration_since(now)),
            clipboard,
            wl_copy,
            // …and the trash's clock. Nothing before the first frame; after
            // it, an instant usually a day away — past `REPAINT_HORIZON`,
            // where the wake-up drops it, so an idle window is never woken to
            // check a clock and the purge runs on the first frame after it is
            // due. Only a due inside the hour, another window's stamp about
            // to turn a day old, wakes the window (`app::trash`).
            self.trash_clock_deadline(now),
            // …and the panes' scrollbars, the instant their linger ends and
            // the fade is owed its first frame.
            self.scrolled_at()
                .filter_map(|at| crate::scrollbar::deadline(Some(at), now))
                .min(),
            // …and a scrolled menu's, by the same rule.
            self.menu.as_ref().and_then(|menu| menu.bar_deadline(now)),
            // …and the undo history's, the instant the next of its "3 min
            // ago"s would read differently: one wake-up a minute at most, and
            // none at all while it is shut.
            self.undo_history.as_ref().and_then(|_| {
                self.journal
                    .undoable()
                    .chain(self.journal.redoable())
                    .map(|(_, at)| history::next_change(at, now))
                    .min()
            }),
            // …and the cards', by the same rule.
            crate::scrollbar::Surface::ALL
                .into_iter()
                .filter_map(|surface| {
                    crate::scrollbar::deadline(self.card_scrolled_at(surface), now)
                })
                .min(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// When the list and the parent column last scrolled, for their
    /// scrollbars' linger and fade.
    fn scrolled_at(&self) -> impl Iterator<Item = Instant> + '_ {
        let tab = self.tab();
        std::iter::once(&tab.cwd)
            .chain(tab.parent.iter())
            .filter_map(|listing| listing.scrolled_at())
    }

    /// When a floating card's list last scrolled, for its bar's linger and
    /// fade. A card that is not open has no list to have scrolled, so a closed
    /// card can never hold a frame up.
    fn card_scrolled_at(&self, surface: crate::scrollbar::Surface) -> Option<Instant> {
        use crate::scrollbar::Surface;
        match (surface, &self.dialog) {
            (Surface::Palette, _) => self.finder.as_ref().and_then(Finder::scrolled_at),
            (Surface::Tasks, _) => self.panel.as_ref().and_then(TaskPanel::scrolled_at),
            (Surface::Mounts, _) => self
                .mounts
                .as_ref()
                .and_then(crate::mounts::Card::scrolled_at),
            (Surface::Confirm, Some(Dialog::Confirm(confirm))) => confirm.scrolled_at(),
            (Surface::Conflict, Some(Dialog::Conflict(conflict))) => conflict.scrolled_at(),
            (Surface::Sync, Some(Dialog::Sync(card))) => card.scrolled_at(),
            (Surface::Confirm | Surface::Conflict | Surface::Sync, _) => None,
            (Surface::Picker, _) => self.picker.as_ref().and_then(Picker::scrolled_at),
            (Surface::Spot, _) => self.spot.as_ref().and_then(Spot::scrolled_at),
            (Surface::Search, _) => self.search.as_ref().and_then(Search::scrolled_at),
            (Surface::Help, _) => self.help.as_ref().and_then(Help::scrolled_at),
            (Surface::History, _) => self
                .undo_history
                .as_ref()
                .and_then(HistoryCard::scrolled_at),
            // The tray forgets its linger while it is shut.
            (Surface::Tray, _) => self.tray_bar.scrolled_at(),
            // …and so does the list under `Go to:`.
            (Surface::Paths, _) => self.path_menu.scrolled_at(),
            // Only while the card is up: one on its way out fades its bar
            // with it, on the card's own frames.
            (Surface::WhichKey, _) => self
                .which
                .shown()
                .then(|| self.which.scrolled_at())
                .flatten(),
        }
    }

    /// How long until a pane has to admit it is loading, if one is about to.
    fn loading_deadline(&self, now: Instant) -> Option<Duration> {
        let tab = self.tab();
        let panes = std::iter::once(&tab.cwd).chain(tab.parent.iter());
        panes
            .filter(|p| p.dir.is_empty() && p.dir.state() == df_core::fs::LoadState::Loading)
            .map(|p| (p.scan_started + LOADING_DELAY).saturating_duration_since(now))
            .filter(|d| !d.is_zero())
            .min()
    }

    /// Ask winit for a frame, and start the watchdog's clock on it.
    ///
    /// **Every** `request_redraw` in this file goes through here. The watchdog's
    /// second clock — "a redraw was asked for and no frame started" — is the
    /// only thing that can notice a loop which has stopped delivering
    /// `RedrawRequested` at all, and it can only notice the requests it was
    /// told about. Two of the five call sites used to arm it, so a resize or a
    /// keystroke that vanished into a wedged loop looked, from the terminal,
    /// exactly like an idle window.
    fn ask_redraw(&self) {
        let Some(gfx) = &self.gfx else { return };
        self.watchdog.redraw_requested();
        gfx.window.request_redraw();
    }

    /// Fold a delayed repaint asked for from a worker thread into the loop's
    /// own deadline, earliest wins. See the callback in `init_gfx`.
    fn take_off_thread_repaint(&mut self) {
        let Some(due) = self
            .off_thread_repaint
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        else {
            return;
        };
        self.repaint_at = Some(match self.repaint_at {
            Some(at) => at.min(due),
            None => due,
        });
    }

    fn redraw(&mut self) {
        self.watchdog.frame_started();
        self.redraw_inner();
        self.watchdog.frame_finished();
    }

    fn redraw_inner(&mut self) {
        let frame_began = Instant::now();
        self.repaint_at = None;
        // Drain first, so this frame already carries whatever the workers
        // finished while it was being asked for.
        self.poll_workers();
        let (raw_input, ctx) = {
            let Some(gfx) = &mut self.gfx else { return };
            (
                gfx.egui_state.take_egui_input(&gfx.window),
                gfx.egui_ctx.clone(),
            )
        };

        let mut full_output = ctx.run_ui(raw_input, |ui| self.frame(ui));

        let platform_output = std::mem::take(&mut full_output.platform_output);
        let Some(gfx) = &mut self.gfx else { return };
        gfx.egui_state
            .handle_platform_output(&gfx.window, platform_output);

        let repaint_delay = full_output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|vp| vp.repaint_delay);

        match gfx.present(full_output) {
            crate::graphics::Presented::Shown => {}
            // A window nobody can see is not a failure, and it is not worth
            // the retry backoff below — that would cost an acquire every
            // hundred milliseconds for as long as it stayed covered. The frame
            // normally comes back on an event: `WindowEvent::Occluded(false)`,
            // a key, or any other redraw request.
            //
            // **But not on Wayland, where neither this nor that event exists**
            // (see `graphics::Presented::Occluded`). So there is one slow probe
            // instead of no deadline at all: if some platform ever answers
            // `Occluded` and then never says the window came back, the app
            // would be deaf until it was quit. `OCCLUDED_PROBE` makes that
            // impossible for the price of one acquire every couple of seconds,
            // and there is no warning with it — a covered window is a normal
            // thing, not a fault to report per probe.
            crate::graphics::Presented::Occluded => {
                if frame_log_enabled() {
                    log::info!("present-occluded");
                }
                self.repaint_at = Some(Instant::now() + OCCLUDED_PROBE);
                return;
            }
            // Not an immediate re-request: a failed acquire has just cost up
            // to a second of wall-clock on this thread (see `Gfx::present`),
            // and asking again at once is a loop that blocks the UI for as
            // long as the compositor stays quiet. A short deadline lets input
            // and worker results through between attempts, and grows with each
            // consecutive failure so a surface that stays unavailable costs one
            // probe every couple of seconds instead of one every frame.
            crate::graphics::Presented::Retry => {
                if frame_log_enabled() {
                    log::info!("present-fail");
                }
                self.present_failures = self.present_failures.saturating_add(1);
                let backoff = PRESENT_RETRY * self.present_failures.min(8);
                self.repaint_at = Some(Instant::now() + backoff);
                return;
            }
        }
        if self.present_failures > 0 {
            log::info!(
                "surface recovered after {} failed frame(s)",
                self.present_failures
            );
            self.present_failures = 0;
        }
        if !self.logged_first_frame {
            self.logged_first_frame = true;
            log::info!(
                "window mapped {}x{}",
                gfx.surface_config.width,
                gfx.surface_config.height
            );
            // A picker session says so on the frame it appears — see
            // [`picker_greeting`].
            self.greet_picker(Instant::now());
        }
        if !self.logged_first_listing {
            let rows = self.tabs.active().cwd.dir.len();
            if rows > 0 {
                self.logged_first_listing = true;
                log::info!("first listing {rows} rows");
            }
        }

        // Repaint policy: egui says when it next needs a frame. Zero means
        // "immediately" (something is mid-animation); anything past the horizon
        // is the "never" sentinel and is dropped so the loop can actually
        // sleep.
        //
        // "Immediately" is paced to the display, not to the loop. The swapchain
        // is Mailbox (`Gfx::new`), so presenting no longer blocks until the
        // next vblank the way Fifo did — and an animation that asks for a
        // frame the moment the last one is submitted would run at whatever
        // rate the GPU can manage (measured: ~1700 fps during a cursor glow).
        // Nothing on screen can change faster than the monitor shows it, so
        // the next frame is due one refresh interval after this one *began*,
        // which keeps the cadence steady rather than drifting by the frame's
        // own cost.
        let interval = self.frame_interval();
        match repaint_delay {
            Some(delay) if delay < interval => {
                if frame_log_enabled() {
                    log::info!("egui-zero-delay");
                }
                let due = frame_began + interval;
                self.repaint_at = Some(due.max(Instant::now()));
            }
            Some(delay) if delay < REPAINT_HORIZON => {
                self.repaint_at = Some(Instant::now() + delay);
            }
            _ => {}
        }
    }

    /// One display refresh, from the monitor the window is on; 60 Hz when the
    /// compositor will not say.
    ///
    /// Cached, because `current_monitor()` is a round trip to the windowing
    /// system for an answer that changes only when the window changes monitors
    /// — and every frame is one frame. The three events that can change it
    /// clear the cache: `Moved`, `Resized` and `ScaleFactorChanged`. A window
    /// dragged to a 144 Hz monitor still animates at 144 Hz there, because it
    /// cannot get there without moving.
    fn frame_interval(&mut self) -> Duration {
        if let Some(interval) = self.frame_interval {
            return interval;
        }
        let millihertz = self
            .gfx
            .as_ref()
            .and_then(|gfx| gfx.window.current_monitor())
            .and_then(|monitor| monitor.refresh_rate_millihertz())
            .filter(|&rate| rate >= 10_000);
        let interval = match millihertz {
            Some(rate) => Duration::from_secs_f64(1000.0 / f64::from(rate)),
            None => Duration::from_micros(16_667),
        };
        self.frame_interval = Some(interval);
        interval
    }

    /// Write whatever this quit calls for, and say goodbye.
    fn finish(&mut self, event_loop: &ActiveEventLoop) {
        self.wrap_up();
        event_loop.exit();
    }

    /// [`App::finish`] without the event loop: the quit's files, and the
    /// desktop device dropped. Once only, and [`App::tear_down`] runs it for
    /// a quit that never came through `finish`.
    fn wrap_up(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if let (Some(Quit::Chosen), Some(chooser)) = (self.quit, self.chooser.as_ref()) {
            crate::cli::write_chooser_file(&chooser.out, &self.chosen);
        }
        if let (Some(Quit::WriteCwd), Some(path)) = (self.quit, self.cwd_file.as_deref()) {
            // Never a URL: the file is `cd`'d into by a shell function, and
            // quitting out of a remote service or the trash has to leave the
            // shell in the local directory that session came from.
            let cwd = self.tab().cwd.path().to_path_buf();
            let cwd = match self.tab().virtual_kind() {
                Some(_) => self.local_origin(),
                None => cwd,
            };
            crate::cli::write_cwd_file(path, &cwd);
        }
        // Before the window, and therefore before the `wl_surface` the data
        // device holds a proxy to: dropping it joins its thread, which is the
        // one place that promise is kept (see `DataDevice::start`'s safety
        // note).
        self.data_device = None;
    }
}

/// Is this a kind the transport can act on (PLAN §4.3)?
///
/// Video and audio, and nothing else: a PDF has pages, a font has glyphs and a
/// 3D model has a turntable, and none of those is a thing `k` plays. Kept as a
/// free function so the answer is one line to read and one line to test.
fn is_temporal(kind: &PreviewKind) -> bool {
    matches!(kind, PreviewKind::Video | PreviewKind::Audio)
}

/// How a finished operation reads, and for how long.
///
/// One function so the wording is decided in one place and can be read without
/// a running worker pool: an operation with an inverse gets the 8 s undo toast
/// (PLAN §5) — the "u — undo" hint is the toast's own, so the message says only
/// what happened — and everything else says what it did or what went wrong.
fn op_toast(outcome: &df_core::ops::OpOutcome) -> (String, crate::toast::ToastKind) {
    use crate::toast::ToastKind;
    let failed = outcome.errors.len();
    let message = if failed > 0 {
        format!("{} · {} failed", outcome.message, grouped(failed as u64))
    } else {
        outcome.message.clone()
    };
    if outcome.record.is_some() {
        // Undoable even when part of it failed: what *did* land is real, and
        // the journal is holding its inverse.
        return (message, ToastKind::Undo);
    }
    if outcome.cancelled {
        return (format!("{message} — cancelled"), ToastKind::Notice);
    }
    if failed > 0 {
        let (path, error) = &outcome.errors[0];
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        return (
            if failed == 1 {
                format!("{name}: {error}")
            } else {
                format!(
                    "{name}: {error} · {} more failed",
                    grouped((failed - 1) as u64)
                )
            },
            ToastKind::Error,
        );
    }
    (message, ToastKind::Notice)
}

/// "1 item" / "3 items" / "1,234 items". The same wording df-core's jobs use,
/// so a toast about a paste and a toast about a link count the same way —
/// down to the commas, which is why the count goes through the core's
/// [`df_core::text::grouped`] rather than a second copy of it here.
fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{} {many}", grouped(n as u64))
    }
}

/// Whether a path may be handed to the local directory scanner.
///
/// The panes address two places by URL — `sftp://…` and `trash://` — and both
/// are *display* paths: relative `PathBuf`s that `read_dir` would resolve
/// against the process's own directory and fail on. A rescan of one wipes the
/// listing it was supposed to refresh, which is how a remote pane could be
/// emptied by an unrelated local operation finishing.
fn scannable(dir: &Path) -> bool {
    crate::remote::at_of(dir).is_none() && dir != Path::new(crate::trashview::URL)
}

/// The directory to start a child process in, given where the pane is and the
/// real directory that pane's session came from.
///
/// Pure, so the rule is a test: anything that is not a directory on this
/// machine — a URL, or an archive's interior, which *looks* like a path and is
/// not one — falls back to the origin. The existence check is deliberate rather
/// than a list of schemes: it is the actual question `Command::current_dir` is
/// about to ask the kernel, and it catches the fourth case nobody has thought
/// of yet.
fn spawnable_cwd(pane: &Path, origin: &Path) -> PathBuf {
    if scannable(pane) && pane.is_dir() {
        return pane.to_path_buf();
    }
    origin.to_path_buf()
}

/// The command a context-menu row *is*, when it is one.
///
/// Pure, and the reason the menu cannot drift from the keyboard: every gate a
/// key passes ([`App::refuse_where_we_are`]) is expressed over
/// [`Command`], so a menu row that names the same verb is checked by the same
/// list rather than by a branch somebody remembered to write. The three rows
/// that are not commands — the opener submenu's own parent, and the two trash
/// verbs the keymap spells with `Enter`/`D` in a view that already gates them —
/// answer `None`.
/// Every row of `items` grey, the lists they fly out included.
fn grey_out(items: &mut [menu::Item]) {
    for item in items {
        item.enabled = false;
        if let Some(list) = &mut item.submenu {
            grey_out(list);
        }
    }
}

fn menu_command(action: menu::Action) -> Option<Command> {
    use menu::Action as A;
    use Command as C;
    Some(match action {
        A::Open => C::Open,
        // Both the submenu and its rows launch a child process with the row's
        // path as an argument, which is exactly what `O` does.
        A::OpenWith(_) | A::OpenWithMenu => C::OpenInteractive,
        A::Yank => C::Yank,
        A::Cut => C::YankCut,
        A::Paste => C::Paste,
        A::Rename => C::Rename,
        A::Permissions => C::Permissions,
        A::Trash => C::Trash,
        A::ExtractHere => C::ArchiveExtractHere,
        // "All into one folder" is the same verb as "to folder", behind the
        // same gates.
        A::ExtractSubfolder | A::ExtractMerged => C::ArchiveExtractSubfolder,
        A::CopyPath => C::CopyPath,
        A::CopyName => C::CopyFilename,
        A::Properties => C::Spot,
        A::Purge => C::DeletePermanently,
        // A folder is made by the same `Create` a file is, behind its gates.
        // Pinning a row's folder is refused where pinning this one is: an
        // archive's folder is not somewhere to come back to.
        A::PinRow => C::PinToggle,
        A::Run(command) => command,
        // Choosing what a file dialog shows acts on no file, so no gate has
        // anything to refuse it: it works in an archive as it does anywhere.
        // Going to a place is going, which every door allows.
        //
        // A terminal in a row's folder has a gate of its own
        // ([`App::row_terminal_refusal`]): not `Ctrl+t`'s, which is about the
        // folder on screen, and a search's hits are not one while each
        // folder among them is.
        A::Restore
        | A::EmptyTrash
        | A::Nothing
        | A::FileType(_)
        | A::AllFiles
        | A::Place(_)
        | A::TerminalRow => return None,
    })
}

/// Which commands are inert while the list pane is showing the trash.
///
/// The rule is "everything whose subject would have to be the file where it
/// currently is". A trashed file *is* somewhere — inside `…/Trash/files/` —
/// and every one of these would act on it there: renaming it would break the
/// info record that says how to put it back, trashing it again is a
/// contradiction, and pasting into `trash://` is a directory that does not
/// exist. `Enter`/`r` restore, `D` destroys, and everything about *looking* —
/// the sorts, the filter, the selection, `Tab`, `Ctrl+p` — is untouched.
/// The commands that act on the preview pane: its scroll, its pages, its
/// zoom, and the transport of whatever it is playing. With the pane folded
/// away each is refused out loud ([`App::refusal`]).
fn drives_preview(command: Command) -> bool {
    use Command as C;
    matches!(
        command,
        C::SeekPreviewUp
            | C::SeekPreviewDown
            | C::PreviewUp
            | C::PreviewDown
            | C::PreviewLeft
            | C::PreviewRight
            | C::PreviewHalfPageUp
            | C::PreviewHalfPageDown
            | C::PreviewPageDown
            | C::PreviewTop
            | C::PreviewBottom
            | C::PreviewZoomIn
            | C::PreviewZoomOut
            | C::PreviewZoomReset
            | C::PlayPause
            | C::ShuttleReverse
            | C::ShuttleForward
            | C::ToggleLoop
            | C::PrevEdge
            | C::NextEdge
            | C::SkipBack
            | C::SkipForward
            | C::VolumeUp
            | C::VolumeDown
            | C::FrameStepBack
            | C::FrameStepForward
            | C::Mute
    )
}

fn inert_in_trash(command: Command) -> bool {
    use Command as C;
    matches!(
        command,
        C::Yank
            | C::YankCut
            | C::Paste
            | C::PasteForce
            | C::PasteSync
            | C::SymlinkAbsolute
            | C::SymlinkRelative
            | C::Hardlink
            // Already trashed. A `d` here would be the user asking for
            // something that has happened.
            | C::Trash
            | C::Create
            | C::NewFolder
            | C::RenameEmptyStem
            | C::Shell
            | C::ShellBlock
            | C::SearchName
            | C::SearchContent
            | C::DiskUsage
            | C::YankToggle
            | C::ArchiveExtractHere
            | C::ArchiveExtractSubfolder
            | C::ArchiveCreate
            // A trashed file's mode is the trash's business until it is put
            // back, and a restore brings it back with the mode it had.
            | C::Permissions
            // Nested trash is not a place.
            | C::OpenTrash
    )
}

/// Route one remote listing update to the tab that asked for it (PLAN §7.6).
///
/// Returns whether anybody wanted it. The token is the whole staleness
/// contract, exactly as it is for a local scan: arrowing quickly through remote
/// directories leaves several listings in the air, and every one that is not
/// this tab's current token is dropped on arrival rather than landing in the
/// wrong pane.
fn apply_vfs(tab: &mut Tab, update: &df_core::vfs::VfsUpdate) -> bool {
    use df_core::vfs::VfsUpdate as U;
    let Some(session) = &mut tab.remote else {
        return false;
    };
    if session.pending.as_ref().map(|(token, _)| *token) != Some(update.token()) {
        return false;
    }
    match update {
        U::Started { .. } => tab.cwd.dir.begin_external(),
        U::Batch { entries, .. } => tab.cwd.dir.extend_external(entries.clone()),
        U::Done { dir, .. } => {
            tab.cwd.dir.finish_external();
            // Cached now that it is complete, never mid-stream: half a
            // directory in the cache would make `←` back into it show half a
            // directory and never find out.
            let rows = tab.cwd.dir.entries().to_vec();
            if let Some(session) = &mut tab.remote {
                session.store(dir, rows);
                session.pending = None;
            }
        }
        U::Failed { error, .. } => {
            tab.cwd.dir.fail_external(error.to_string());
            if let Some(session) = &mut tab.remote {
                session.pending = None;
            }
        }
    }
    true
}

/// Gate for the per-frame `DF_FRAME_LOG` diagnostic, read once.
fn frame_log_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DF_FRAME_LOG").is_some_and(|v| v == "1"))
}

/// Which way a prompt searches.
fn find_direction(kind: PromptKind) -> FindDirection {
    match kind {
        PromptKind::FindPrev => FindDirection::Backward,
        _ => FindDirection::Forward,
    }
}

/// `N` is `n` the other way round.
fn flip(direction: FindDirection) -> FindDirection {
    match direction {
        FindDirection::Forward => FindDirection::Backward,
        FindDirection::Backward => FindDirection::Forward,
    }
}

fn sort_options(mgr: &MgrConfig, seed: u64) -> SortOptions {
    SortOptions {
        seed,
        ..SortOptions::from_config(mgr)
    }
}

/// Where to start, and what to put the cursor on.
///
/// Being handed a *file* opens its directory with the cursor on it — the shape
/// "open this in the file manager" always means, and the one yazi has.
fn start_directory(requested: Option<&Path>) -> (PathBuf, Option<String>) {
    let fallback =
        || std::env::current_dir().unwrap_or_else(|_| PathBuf::from(std::path::MAIN_SEPARATOR_STR));
    let Some(path) = requested else {
        return (fallback(), None);
    };
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => (path.to_path_buf(), None),
        Ok(_) => {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            (
                path.parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(fallback),
                name,
            )
        }
        Err(e) => {
            log::warn!("{}: {e}; opening the current directory", path.display());
            (fallback(), None)
        }
    }
}

/// Where `--reveal` starts: the folder `path` is in, with the cursor on it —
/// a folder as much as a file, since showing a folder means showing it among
/// its siblings ("Show in folder", through `--portal`).
///
/// A path that is not there (yet, or any more) opens the folder it would be
/// in, with nothing to put the cursor on; when that is gone too, the current
/// directory, as [`start_directory`] falls back. `/` has no folder to be
/// shown in, so it is opened itself.
fn reveal_directory(path: &Path) -> (PathBuf, Option<String>) {
    let fallback =
        || std::env::current_dir().unwrap_or_else(|_| PathBuf::from(std::path::MAIN_SEPARATOR_STR));
    let parent = match path.parent() {
        // A bare relative name is in the current directory.
        Some(parent) if parent.as_os_str().is_empty() => fallback(),
        Some(parent) => parent.to_path_buf(),
        None => return (path.to_path_buf(), None),
    };
    // The entry itself, not what it points at: a dangling link is still a
    // row the cursor can stand on.
    if path.symlink_metadata().is_ok() {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        return (parent, name);
    }
    if parent.is_dir() {
        log::warn!(
            "{}: not there; opening the folder it would be in",
            path.display()
        );
        return (parent, None);
    }
    log::warn!(
        "{}: neither it nor its folder is there; opening the current directory",
        path.display()
    );
    (fallback(), None)
}

/// The file a `Save as:` name stands for in `dir`, or why it stands for none.
///
/// Trimmed, as `a` and `r` trim: a leading or trailing space on a file name
/// is almost always a slip of the thumb, and a file saved under one is a file
/// nobody can find by typing its name. A `/` is refused rather than followed —
/// the dialog saves *here*, in the directory on screen, and a name that
/// wandered off into another one would be a save to somewhere nobody was
/// looking. Past that, a name this platform will not make is refused in its
/// own words ([`df_core::path::name_is_valid`]): on Windows a `\`, a `:`, a
/// trailing dot, `con` (W4.12).
fn save_target(dir: &Path, text: &str) -> Result<PathBuf, String> {
    let name = text.trim();
    if name.is_empty() {
        return Err("no name given".to_string());
    }
    if name.contains('/') {
        return Err("a file name, not a path — no /".to_string());
    }
    df_core::path::name_is_valid(std::ffi::OsStr::new(name))?;
    Ok(dir.join(name))
}

/// The line a picker session opens with, one per dialog: what is being
/// picked, and the keys that pick and cancel it. This window was opened by
/// some other program's dialog, and the difference between picking and
/// cancelling is the difference between an upload happening and not — so it
/// is said once, on the way in, where a person is already looking.
fn picker_greeting(mode: PickMode) -> &'static str {
    // The click that adds to a selection is the platform's `ctrl` role:
    // "Ctrl-click", or "⌘-click" on a Mac (M2.21).
    static FILES: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    match mode {
        PickMode::File => "Pick a file — Enter or Select chooses, Esc cancels",
        PickMode::Files => FILES.get_or_init(|| {
            format!(
                "Pick files — Space or {}-click selects, Enter or Select chooses",
                df_core::platform::keys::ctrl_name()
            )
        }),
        PickMode::Folder => "Choose a folder — Enter walks in, Choose folder picks it",
        PickMode::Save => "Enter on a file replaces it, Save names a new one",
    }
}

/// The greeting of a save that opened with `Save as:` already up on the
/// caller's name (see [`App::greet_picker`]).
const SAVE_NAMED_GREETING: &str = "Enter saves it here — Esc browses, Save names it again";

/// The longest greeting, in characters, that still gets the filter's clause.
///
/// The greeting is a notice, up for [`crate::toast::NOTICE_LIFETIME`]; a line
/// much past seventy characters is not read in that time, and the half that
/// goes unread is the half about how to answer the dialog.
const GREETING_MAX: usize = 70;

/// The greeting a picker session opens with: [`picker_greeting`], plus — in a
/// dialog that opened narrowed by a type filter — `· Images only, . shows
/// more`, when the whole line still fits under [`GREETING_MAX`]. When it would
/// not, the greeting is left as it is: how to pick and cancel matters more
/// than the filter, which the chip on the top row is saying anyway.
fn picker_line(mode: PickMode, filter: Option<&str>) -> String {
    let greeting = picker_greeting(mode);
    match filter {
        Some(name) => with_filter_clause(greeting, name),
        None => greeting.to_string(),
    }
}

/// `greeting · <name> only, . shows more`, or `greeting` alone when that
/// would not fit under [`GREETING_MAX`]. Apart from [`picker_line`] so the
/// rule can be tested on a greeting short enough to take the clause.
fn with_filter_clause(greeting: &str, name: &str) -> String {
    let line = format!("{greeting} · {name} only, . shows more");
    if line.chars().count() < GREETING_MAX {
        line
    } else {
        greeting.to_string()
    }
}

/// How much of a directory a file dialog with type filters shows: the rungs
/// `.` steps through in such a session, in place of the two-way hidden
/// toggle it is everywhere else.
///
/// One value for the whole session rather than one per tab or per directory:
/// the dialog asked for one kind of file, and a tab that quietly showed
/// another would be a second answer to the same question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Showing {
    /// Only the files the active filter admits, dotfiles hidden. Where every
    /// such dialog opens.
    Filtered,
    /// Every file but the dotfiles.
    AllFiles,
    /// Every file.
    Everything,
}

impl Showing {
    /// The rung `.` goes to next, wrapping back round to the filter.
    fn next(self) -> Showing {
        match self {
            Showing::Filtered => Showing::AllFiles,
            Showing::AllFiles => Showing::Everything,
            Showing::Everything => Showing::Filtered,
        }
    }
}

/// Collapse a chain of renames into where each file started and ended.
///
/// A swap runs as three moves — `a`→`tmp`, `b`→`a`, `tmp`→`b` — and the
/// temporary is an implementation detail of doing it one syscall at a time. The
/// journal must not see it: a record saying `tmp`→`b` would, on `u`, put a file
/// back to a name that never existed as far as the user is concerned, and the
/// verify would fail besides.
///
/// So consecutive legs are stitched: whenever one rename's destination is a
/// later rename's source, the two become one, keeping the *first* origin and the
/// *last* destination — and the fingerprint of the last, which is the file as it
/// finally sits on disk.
fn collapse_renames(moved: Vec<MovedPath>) -> Vec<MovedPath> {
    let mut out: Vec<MovedPath> = Vec::new();
    for leg in moved {
        match out.iter_mut().find(|prior| prior.to == leg.from) {
            Some(prior) => {
                prior.to = leg.to;
                prior.fingerprint = leg.fingerprint;
            }
            None => out.push(leg),
        }
    }
    // A file that ended up back where it started is not a rename at all.
    out.retain(|leg| leg.from != leg.to);
    out
}

/// The spot panel's git row: the branch, and what git says about this path.
///
/// `None` when the file is not in a repository, or when the first status scan
/// has been queued and has not landed — an absent row rather than a row saying
/// "loading", because a fact that is not known yet is not a fact.
fn git_line(git: &df_core::git::Git, path: &Path) -> Option<String> {
    use df_core::git::FileStatus;
    let status = git.ensure(path)?;
    let branch = status.branch().unwrap_or("HEAD").to_string();
    let word = match status.status_for(path) {
        Some(FileStatus::Ignored) => "ignored",
        Some(FileStatus::Untracked) => "untracked",
        Some(FileStatus::Added) => "added",
        Some(FileStatus::Deleted) => "deleted",
        Some(FileStatus::Renamed) => "renamed",
        Some(FileStatus::Typechange) => "type changed",
        Some(FileStatus::Modified) => "modified",
        Some(FileStatus::Conflict) => "conflicted",
        // Tracked and clean: git has an opinion about the repository and none
        // about this file, which is the good news.
        None => "unchanged",
    };
    Some(format!("{branch} · {word}"))
}

/// The nearest ancestor of `path` that still exists — where to go when the
/// directory you were in was deleted underneath you. Its root always
/// qualifies: `/`, or on Windows its drive.
fn nearest_existing(path: &Path) -> PathBuf {
    let mut candidate = path;
    while let Some(parent) = candidate.parent() {
        if parent.is_dir() {
            return parent.to_path_buf();
        }
        candidate = parent;
    }
    df_core::path::root_of(path)
}

/// What a path typed into `Go to:` names.
///
/// Trimmed, because a path pasted out of a terminal or a chat brings a newline
/// or a space with it. `~` and `~/…` are `$HOME` — only those two, since
/// `~bob` is somebody else's home and `$HOME` cannot say where that is. Anything
/// relative is relative to the directory on screen. `.` and `..` are resolved
/// on the *text*, the logical walk a shell's `cd` does: `../photos` from inside
/// a symlinked folder goes to the sibling the breadcrumb shows, not to one
/// beside wherever the link happens to point, and the history gets a clean path
/// rather than one with `..` in the middle of it.
///
/// A separator is the platform's: on Windows `~\x` is `~/x`, `C:/x` is
/// `C:\x`, `\\server\share` and `//server/share` are a share, every `/` is
/// written `\` in what is gone to ([`df_core::path::native`], W4.46), and a
/// drive typed alone, `D:`, is that drive's root rather than the folder
/// Windows last had open on it — which a window that has never been there
/// cannot know.
fn typed_path(text: &str, cwd: &Path, home: Option<&Path>) -> PathBuf {
    use std::path::Component;
    let text = df_core::path::native(text.trim());
    let text = text.as_ref();
    let expanded = match (text.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home.to_path_buf(),
        (Some(rest), Some(home)) if rest.starts_with(std::path::is_separator) => {
            home.join(rest.trim_start_matches(std::path::is_separator))
        }
        _ => PathBuf::from(text),
    };
    // `join` with an absolute path *replaces*, which is exactly what `/etc`
    // typed from anywhere should do.
    let joined = cwd.join(expanded);
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            // `pop` at the root is a no-op, which is where `/..` is.
            Component::ParentDir => {
                out.pop();
            }
            // A drive with no root after it (`D:`) is given one.
            Component::Prefix(_) if !joined.has_root() => {
                out.push(component.as_os_str());
                out.push(std::path::MAIN_SEPARATOR_STR);
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The names `focus` has in `cwd` — when **every** one of them is directly in
/// it, and there is at least one.
///
/// All or nothing: an operation whose results are partly here and partly
/// somewhere else has no one place for the cursor to go, and landing on the
/// half that is here would read as the other half having gone missing.
fn focus_names(cwd: &Path, focus: &[PathBuf]) -> Option<Vec<String>> {
    if focus.is_empty() {
        return None;
    }
    focus
        .iter()
        .map(|path| {
            if path.parent() != Some(cwd) {
                return None;
            }
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .collect()
}

/// Land a listing on `names`: the cursor aimed at the first, and the
/// selection replaced by all of them when there is more than one. One name is
/// just a cursor — a selection of the single row the cursor is on says
/// nothing the cursor does not, and would outlive it.
fn land(dir: &mut df_core::fs::DirState, names: Vec<String>) {
    let Some(first) = names.first().cloned() else {
        return;
    };
    if names.len() > 1 {
        dir.select_names(names);
    }
    dir.aim_cursor(first);
}

/// The entry of `dir` that `path` is in or is: `dir/a` for `dir/a/b/c`.
///
/// What appears in a listing when something is made several levels below it
/// — `a` then `notes/2026/plan.md` shows a new `notes` row and nothing else —
/// so it is the row an operation's cursor belongs on. `None` for a path that
/// is not under `dir` at all, including one that climbs out of it with `..`.
fn first_under(dir: &Path, path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let rest = path.strip_prefix(dir).ok()?;
    match rest
        .components()
        .find(|component| !matches!(component, Component::CurDir))?
    {
        Component::Normal(name) => Some(dir.join(name)),
        _ => None,
    }
}

/// Where a finished job's cursor goes — or `None`, while other jobs started
/// with it are still running.
///
/// `focus` is what the job was spawned to make; `made` is what its outcome
/// says it made, which is the answer only when nobody could say up front (an
/// extractor spilling into a directory). One of several jobs started together
/// lands when the last of them does, on everything they were all making, so
/// three extractions do not drag the cursor about three times. And only what
/// is actually there: a folder made for an extraction that then failed has been
/// taken away again, and an aim at it would wait for a row that never comes.
fn landing(
    focus: Vec<PathBuf>,
    made: Vec<PathBuf>,
    group: Option<TaskId>,
    pending: &[PendingOp],
) -> Option<Vec<PathBuf>> {
    if group.is_some_and(|group| pending.iter().any(|other| other.group == Some(group))) {
        return None;
    }
    let mut focus = if focus.is_empty() { made } else { focus };
    focus.retain(|path| path.symlink_metadata().is_ok());
    Some(focus)
}

/// What an extraction adds to `into`, the directory it was started from: one
/// path per entry it creates there, in plan order and without repeats. For an
/// extraction into a fresh subfolder that is the subfolder alone; for one
/// straight into `into`, it is the archive's top level.
fn extract_focus<'a>(dests: impl IntoIterator<Item = &'a Path>, into: &Path) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    dests
        .into_iter()
        .filter_map(|dest| first_under(into, dest))
        .filter(|top| seen.insert(top.clone()))
        .collect()
}

/// Who asked for a directory to be re-read ([`App::rescan_from`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RescanBy {
    /// An operation of this program finished, and changed what it names.
    Operation,
    /// The watcher saw the directory change — something else, or this
    /// program's own write arriving a second time as an event.
    Watcher,
}

impl RescanBy {
    /// Read `listing` again: at once for an operation, whose result somebody
    /// is waiting to see, and at the pace the folder allows for the watcher.
    fn reread(self, listing: &mut crate::tab::Listing, scanner: &Scanner, now: Instant) {
        match self {
            RescanBy::Operation => listing.begin_scan(scanner, now),
            RescanBy::Watcher => listing.changed_on_disk(scanner, now),
        }
    }
}

/// Whether undoing `record` puts a name back that the cursor should go to.
///
/// A rename's undo brings the old name back, and a trash's undo brings the
/// file back: both are a row reappearing, and the cursor belongs on it. The
/// rest take something *away* — the copies a paste made, a created file, a
/// link — or move it somewhere else entirely, and there is no row left to land
/// on.
fn undo_restores(record: &OpRecord) -> bool {
    matches!(
        record,
        OpRecord::Rename { .. }
            | OpRecord::Renames { .. }
            | OpRecord::Trash { .. }
            | OpRecord::Replace { .. }
    )
}

/// Whether a redo of `record` brings a row the cursor should go to — the
/// new name, the moved file, the copy, the thing made, the link — rather than
/// taking one away. The mirror of [`undo_restores`]: everything but a trash,
/// which a redo empties out of the listing again.
fn redo_lands(record: &OpRecord) -> bool {
    !matches!(record, OpRecord::Trash { .. })
}

impl ApplicationHandler<crate::Wake> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_none() {
            if let Err(e) = self.init_gfx(event_loop) {
                log::error!("{e}");
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(gfx) = &mut self.gfx else { return };
        // One process, one window (PLAN §2 — see [`crate::window`] for why a
        // second window is a second process). The id is still checked rather
        // than ignored: it is the invariant written down where it holds, and if
        // an in-process second window is ever added this is the line that turns
        // into the routing table instead of a silent misdelivery.
        if gfx.window.id() != id {
            return;
        }
        // A press on the title bar's part of the band, where the platform
        // hands those to the window (macOS, M2.37): the platform has moved
        // or zoomed the window for it, inside the press as it had to, and
        // neither egui nor the window sees it. A release after it, if one
        // comes, is a release of nothing to either.
        if let WindowEvent::MouseInput {
            state: winit::event::ElementState::Pressed,
            button: winit::event::MouseButton::Left,
            ..
        } = event
        {
            if crate::platform::window::title_press(&gfx.window) {
                return;
            }
        }
        let response = gfx.egui_state.on_window_event(&gfx.window, &event);
        // egui-winit answers `repaint: true` to `RedrawRequested` itself, so
        // honouring it unconditionally is a vsync-paced self-loop — the app
        // repaints forever at 60 fps while idle (measured with DF_FRAME_LOG).
        // After a redraw, the *next* frame is decided by `redraw()`'s own
        // policy (animating / deadline / egui's repaint_delay), never by the
        // event that delivered this one.
        // Asked for here and made at the bottom, so every path leaves through
        // the one `ask_redraw` that arms the watchdog — see its own comment for
        // why this must not be a bare `request_redraw`.
        let mut wants_frame = response.repaint && !matches!(event, WindowEvent::RedrawRequested);
        if wants_frame && frame_log_enabled() {
            log::info!("event-repaint: {event:?}");
        }
        match event {
            // Closing the window is a `q`, not a `Q`: the wrapper script should
            // follow you to wherever you finished.
            WindowEvent::CloseRequested => {
                self.quit = Some(Quit::WriteCwd);
                self.finish(event_loop);
            }
            WindowEvent::Resized(size) => {
                gfx.resize(size.width, size.height);
                self.frame_interval = None;
                wants_frame = true;
            }
            // The window has moved or the scale changed: which monitor it is on
            // may have changed with it, and the refresh interval is that
            // monitor's (see [`App::frame_interval`]).
            WindowEvent::Moved(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.frame_interval = None;
            }
            // Uncovered. `Gfx::present` backs right off while the window is
            // hidden (see `graphics::Presented::Occluded`), and this is what
            // brings it back at once rather than at the next slow probe.
            //
            // **Never delivered on Wayland**: winit does not emit `Occluded`
            // there. Kept for the platforms that do, and paired with
            // [`OCCLUDED_PROBE`] so that nothing depends on it arriving.
            WindowEvent::Occluded(false) => {
                wants_frame = true;
            }
            // Whether this window has the keyboard. Read by the turntable: a
            // model must not go on turning under a pointer that was parked over
            // it before the user alt-tabbed away, and there is no pointer event
            // coming to say so. A frame is asked for either way, so the change
            // is acted on rather than waited on.
            WindowEvent::Focused(focused) => {
                self.window_focused = focused;
                // Coming back from another window is when the shared journal
                // has most likely moved (the launcher trashed something): the
                // copy the history and the `u` hint read is brought up to date.
                // `u` itself always reads the file afresh.
                if focused {
                    self.journal.refresh();
                }
                wants_frame = true;
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            // A key the input method has already used is not also a key here
            // (`keys::used_by_input_method`): a letter that went into a
            // composition must not run the command it is bound to as well.
            // Windows is the one platform where winit delivers such keys at
            // all, as `NamedKey::Process`; Wayland's compositor, X11's
            // `XFilterEvent` and macOS's `interpretKeyEvents` keep them from
            // the window.
            WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                if log::log_enabled!(log::Level::Trace) {
                    log::trace!("key down: {event:?} with {:?}", self.modifiers);
                }
                let stroke = crate::keys::Stroke::of(&event);
                if !crate::keys::used_by_input_method(&stroke) && self.key_down(&stroke) {
                    wants_frame = true;
                }
            }
            // The input method's side of the keyboard: what it is composing,
            // and what it commits. Taken from winit rather than from egui's
            // copy of it, which keeps the cursor in chars and drops `Enabled`
            // and `Disabled`.
            WindowEvent::Ime(ime) => {
                self.ime(&ime);
                wants_frame = true;
            }
            // Our drag leaving the window, where the platform begins a drag
            // only inside the mouse event that is dragging (macOS): this is
            // that event, and the frame after it would be too late. Elsewhere
            // `tick_drag` hands it off, and this arm is never taken.
            WindowEvent::CursorMoved { position, .. }
                if crate::platform::desktop::HANDS_OFF_ON_CURSOR_MOVED =>
            {
                let scale = gfx.window.scale_factor();
                let at = position.to_logical::<f32>(scale);
                let size = gfx.window.inner_size().to_logical::<f32>(scale);
                let outside = at.x < 0.0 || at.y < 0.0 || at.x >= size.width || at.y >= size.height;
                if outside && self.drag.as_ref().is_some_and(|drag| !drag.handed_off) {
                    self.hand_off_drag(Instant::now());
                    wants_frame = true;
                }
            }
            // A drag from another application, as winit hands it over. **On
            // Wayland winit never sends these** — the data device carries every
            // drop there (`platform::desktop`) — so a Wayland session is
            // unchanged by them; X11 does send them, and on macOS and Windows
            // this is the only way a drop arrives. Where the pointer is comes
            // from the platform when it can say, and otherwise from the last
            // position egui saw.
            WindowEvent::HoveredFile(_)
            | WindowEvent::HoveredFileCancelled
            | WindowEvent::DroppedFile(_) => {
                let at = crate::platform::desktop::pointer_position(&gfx.window).or_else(|| {
                    gfx.egui_ctx
                        .input(|i| i.pointer.latest_pos())
                        .map(|pos| (pos.x, pos.y))
                });
                self.winit_drop(event, at);
                wants_frame = true;
            }
            WindowEvent::RedrawRequested => {
                self.redraw();
                if self.quit.is_some() {
                    self.finish(event_loop);
                }
            }
            _ => {}
        }
        if wants_frame {
            self.ask_redraw();
        }
    }

    /// A worker has something, or egui asked for a frame off-thread. The only
    /// cross-thread path into the loop.
    ///
    /// The redraw is unconditional rather than gated on `poll_workers`: a
    /// `Wake` is only ever sent by something that has already decided a frame
    /// is warranted, so second-guessing it here would drop egui's own requests
    /// on the floor. It stays event-driven — no `Wake`, no frame.
    ///
    /// **It does not poll.** It used to, and `redraw_inner` polls again at the
    /// top of the frame the wake asks for, so every result was looked for
    /// twice and the expensive half of "a result arrived" ran on whichever of
    /// the two got there first — often mid-animation, which is the jank. The
    /// early poll bought nothing the redraw's own does not: the redraw drains
    /// before it builds the frame, so the frame still carries everything that
    /// finished while it was being asked for. Several wakes that coalesce into
    /// one frame now cost one drain instead of one each.
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, _event: crate::Wake) {
        // …with one exception, and it is the only thing that rings this bell
        // *without* wanting a frame now: egui asking, off-thread, for a frame
        // at a stated time. See [`App::delayed_repaints`]. The bell still has
        // to ring — the loop is asleep on `Wait` and has to wake far enough to
        // read the deadline — but answering it with a frame is answering a
        // question nobody asked. `about_to_wait` runs on this same pass and
        // folds the deadline into `repaint_at`, so the frame that *was* asked
        // for still happens, at the time it was asked for.
        // Taken one off unless it is nought, as `fetch_update` did: written
        // out because current stable deprecates that name for `try_update`,
        // which the Rust Linux builds with does not have yet.
        let mut pending = self.delayed_repaints.load(Ordering::Relaxed);
        let delayed_only = loop {
            if pending == 0 {
                break false;
            }
            match self.delayed_repaints.compare_exchange_weak(
                pending,
                pending - 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break true,
                Err(now) => pending = now,
            }
        };
        if frame_log_enabled() {
            log::info!("wake{}", if delayed_only { " (delayed)" } else { "" });
        }
        if delayed_only {
            return;
        }
        self.ask_redraw();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.take_off_thread_repaint();
        let now = Instant::now();
        match self.repaint_at {
            Some(at) if at <= now => {
                self.repaint_at = None;
                if frame_log_enabled() {
                    log::info!("deadline-fire");
                }
                self.ask_redraw();
            }
            Some(at) => event_loop.set_control_flow(ControlFlow::WaitUntil(at)),
            // The resting state, and the one that has to stay reachable: no
            // deadline, no poll, no frame until something happens.
            None => event_loop.set_control_flow(ControlFlow::Wait),
        }
    }

    /// winit's last callback, and the only point at which the Wayland
    /// connection is still alive. egui-winit's clipboard worker had to be
    /// joined here rather than when `run_app` drops us — the same
    /// SIGSEGV-at-quit delightviewer hit — and although that worker is gone
    /// (egui-winit is built without its `clipboard` feature), the rule it
    /// taught stands: anything holding a platform resource is dropped in this
    /// window and not later.
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.tear_down();
    }
}

impl App {
    /// Everything [`ApplicationHandler::exiting`] does, which is the whole of
    /// it: apart so that a test can end an `App` with no event loop.
    ///
    /// A quit that did not come through [`App::finish`] is wrapped up here
    /// first, as the closing of the window would have been. On macOS that is
    /// Cmd+Q: winit's default menu sends `terminate:`, whose delegate calls
    /// `exiting` and nothing before it, so without this the cwd file a shell
    /// wrapper waits for would never be written.
    fn tear_down(&mut self) {
        if !self.finished {
            self.quit.get_or_insert(Quit::WriteCwd);
            self.wrap_up();
        }
        // PLAN §2's other half of the debounce: whatever the timer has not
        // written yet is written now, because there is no later. Written first,
        // before anything that can take time, so a slow worker shutdown cannot
        // eat the state file.
        self.flush_state();
        // PLAN §7.6: every file a remote session downloaded goes with it. The
        // ledger names them all — the previews, the download-on-opens, the
        // stale copies of renamed rows — and this is the one sweep.
        if !self.temps.is_empty() {
            let held = self.temps.len();
            let swept = self.temps.clear();
            log::info!("removed {swept} of {held} temporary remote file(s)");
        }
        let _none_opened = std::fs::remove_file(open::rows_file());
        // The folder printing made its PDFs in, each of which went once it
        // was printed: `remove_dir`, so one a print still running holds stays.
        let _ = std::fs::remove_dir(crate::print::scratch());
        // Stop the workers before the window goes: a scan that finished into a
        // dropped channel is harmless, but joining them here keeps the shutdown
        // order the same every time.
        self.scanner.cancel_all();
        // The fallback clipboard's server goes with the window, exactly as the
        // native selection does (`crate::clipboard`'s header argues that
        // trade). Leaving it running would be a `wl-copy` this program started,
        // still holding the selection, with nothing left to ever collect it.
        self.retire_wl_copy();
        // The task engine joins its workers when it is dropped, so anything
        // still running has to be told to stop *first* — otherwise closing the
        // window during a 40 GB copy leaves a dead window on screen until the
        // copy finishes. Cancelling is safe: a cancelled copy removes its own
        // partial destination (`ops::copy`), and what already landed is real
        // and journalled.
        let running = self.engine.active_count();
        if running > 0 {
            log::warn!("quitting with {running} task(s) still running; cancelling them");
        }
        self.engine.cancel_all();
        // The audio device and the decode thread go before the window does: a
        // controller still holding a cpal stream while the Wayland connection
        // is torn down is the shape of crash-at-quit this program's ordering
        // exists to avoid.
        if let Some(player) = &mut self.player {
            player.shutdown();
        }
        self.player = None;
        self.gfx = None;
    }
}

/// What an open prompt does with `chord`, the keymap's `[input]` table first.
///
/// The table used to be decorative: every key went straight to
/// [`df_core::input::InputBuffer::feed`], so an `[input]` line in `keymap.toml`
/// moved a row in the help sheet and nothing else. It is consulted here
/// instead, and only a chord it has no row for falls back to the editor's own
/// readline map — which is where a printable key becomes text, because no table
/// names a bare letter.
///
/// `None` is "the editor has no opinion". That is also the question the help
/// sheet asks before it pages a list behind an open filter field: a chord this
/// answers `Edit` for belongs to the field, and everything else is the sheet's.
///
/// Free rather than a method so it can be tested against a registry alone —
/// there is no `App` to build without a window.
fn prompt_action(keymap: &Registry, chord: Chord) -> Option<InputAction> {
    match keymap.lookup(Context::Input, chord) {
        // A row naming something that is not an editing verb — a browser
        // command somebody put in an `[input]` table — is not a thing a line of
        // text can do. It falls through rather than being obeyed somewhere it
        // would mean nothing.
        Some(command) => df_core::input::action_of(command),
        None => InputBuffer::binding(chord),
    }
}

#[cfg(test)]
mod tests;
