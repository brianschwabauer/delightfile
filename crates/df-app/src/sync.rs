//! The sync card (`alt+p`): what a sync would do, and — when it went wrong —
//! what it did.
//!
//! One card, three stages. **Comparing** while df-core's planner walks the
//! trees on the pool: the card is up at once and counts, because a walk of a
//! big tree takes seconds and a key that shows nothing for five seconds is a
//! key pressed twice. **Ready** once the plan lands: the counts, the list of
//! what will be copied — and, for a mirror, removed — and the switches that
//! change what `Enter` does. And
//! **Result**, only for a run that ended with problems: the same card, naming
//! every file that failed and why. A toast has room for one name, and "2
//! problems" with no names is not something anybody can act on.
//!
//! Like [`crate::dialog`], everything here that decides anything is a plain
//! state machine over df-core's [`SyncPlan`] and [`SyncReport`]; the app wires
//! it to the keyboard, the pointer and the task engine (`app/syncing.rs`),
//! and the paint only reads it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use df_core::sync::rsync::Transfer;
use df_core::sync::{Class, Kind, Mode, Removal, Root, SyncOptions, SyncPlan, SyncReport, Verify};
use df_core::tasks::{FnJob, Job, Lane, TaskCtx, TaskId};
use df_core::text::grouped;
use df_core::DfError;

use crate::chrome::{self, CARD_PAD, FONT, PAD_X};
use crate::dialog::{self, ANSWER_GAP, BUTTON_HEIGHT, MAX_WIDTH, ROW};
use crate::hover::Hovers;
use crate::ripple::Ripples;
use crate::ui::{Control, Painting};

/// How many paths the card lists before it says how many more there are.
///
/// Two hundred is more than anybody reads one by one and few enough that
/// building the rows is nothing. The list is there to recognise — "yes, those
/// are the new photos" — and the counts above it are what is read past that.
pub const LIST_CAP: usize = 200;

/// How many rows the list shows at once before the wheel takes over.
pub const VISIBLE: usize = 10;

/// Between the summary and the first row of the list.
const LIST_GAP: f32 = 8.0;

/// The width of the mark column: one monospace glyph and air after it.
const MARK: f32 = 16.0;

/// Where a comparison's answer lands: the plan, or why there is none.
pub type PlanSlot = Arc<Mutex<Option<Result<SyncPlan, String>>>>;

/// Where a sync's report lands.
pub type ReportSlot = Arc<Mutex<Option<SyncReport>>>;

/// Where the card is in its life.
pub enum Stage {
    /// The planner is walking, as task `id`; `seen` is how many paths it has
    /// looked at so far.
    Comparing {
        id: TaskId,
        slot: PlanSlot,
        seen: u64,
    },
    /// The plan is in, and `Enter` runs it.
    Ready(Arc<SyncPlan>),
    /// A run ended with problems, and these are they.
    Result(Box<SyncReport>),
}

/// How a row is marked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    New,
    Changed,
    /// Only at the destination, and a mirror will remove it.
    Extra,
    /// A source path the sync could not read, or, on the result card, a path
    /// that failed.
    Problem,
    /// A special file — socket, fifo, device — left out, which is no problem.
    Left,
    /// The "… and N more" line at the foot of a capped list.
    More,
}

impl Mark {
    fn glyph(self) -> &'static str {
        match self {
            Mark::New => "+",
            Mark::Changed => "~",
            Mark::Extra => "−",
            Mark::Problem => "!",
            Mark::Left => "·",
            Mark::More => "",
        }
    }
}

/// One line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub mark: Mark,
    pub text: String,
    /// Right-aligned: a file's size, or what went wrong.
    pub detail: String,
}

/// A sync with a server: the `rsync` run it is, and where each source lands
/// as the card names it (`sftp://…` at one end).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub transfer: Transfer,
    pub roots: Vec<Root>,
}

/// The card.
pub struct SyncCard {
    /// What is being synced: the clipboard's paths when the card opened.
    pub sources: Vec<PathBuf>,
    /// Where to.
    pub dest: PathBuf,
    /// `Sync 3 items → ~/Photos` — the card's heading, and the task's name in
    /// the `w` panel, so the two read as one thing.
    pub title: String,
    pub mode: Mode,
    pub verify: Verify,
    pub content: bool,
    pub stage: Stage,
    /// The first row the list shows.
    pub first: usize,
    /// The part of a row the wheel has rolled and not yet spent.
    carry: f32,
    rows: Vec<Row>,
    /// How many rows the list had before a re-comparison emptied it, so the
    /// card holds its size while `c` compares again instead of shrinking and
    /// growing back a moment later.
    reserved: usize,
    /// When one end is a server: what `c` compares again with.
    pub remote: Option<Remote>,
    /// How many rows the list showed when it was last drawn: fewer than
    /// [`VISIBLE`] in a window too short for ten ([`SyncCard::fit`]).
    shown: usize,
    /// When the list last scrolled, for its bar.
    bar: crate::scrollbar::Linger,
}

impl SyncCard {
    /// A card for syncing `sources` into `dest`, comparing as task `id`.
    pub fn new(
        sources: Vec<PathBuf>,
        dest: PathBuf,
        title: String,
        id: TaskId,
        slot: PlanSlot,
    ) -> SyncCard {
        SyncCard {
            sources,
            dest,
            title,
            mode: Mode::Update,
            verify: Verify::Copied,
            content: false,
            stage: Stage::Comparing { id, slot, seen: 0 },
            first: 0,
            carry: 0.0,
            rows: Vec::new(),
            reserved: 0,
            remote: None,
            shown: VISIBLE,
            bar: crate::scrollbar::Linger::default(),
        }
    }

    /// The same card, showing how a run went.
    pub fn result(dest: PathBuf, title: String, report: SyncReport) -> SyncCard {
        let rows = problem_rows(&dest, &report);
        SyncCard {
            sources: Vec::new(),
            dest,
            title,
            mode: report.mode,
            verify: report.verify,
            content: false,
            stage: Stage::Result(Box::new(report)),
            first: 0,
            carry: 0.0,
            rows,
            reserved: 0,
            remote: None,
            shown: VISIBLE,
            bar: crate::scrollbar::Linger::default(),
        }
    }

    /// The options the planner is asked to compare with.
    pub fn options(&self) -> SyncOptions {
        SyncOptions {
            content: self.content,
        }
    }

    /// Back to comparing, as task `id` — after `c` has changed how.
    pub fn compare_again(&mut self, id: TaskId, slot: PlanSlot) {
        self.reserved = self.visible();
        self.rows.clear();
        self.first = 0;
        self.stage = Stage::Comparing { id, slot, seen: 0 };
        // A new list on its way, not the old one scrolled to its top
        // ([`crate::scrollbar::Linger`]).
        self.bar = crate::scrollbar::Linger::default();
    }

    /// The planner's answer is in.
    pub fn land(&mut self, plan: SyncPlan) {
        self.rows = plan_rows(&plan, self.mode);
        self.first = 0;
        self.reserved = 0;
        self.stage = Stage::Ready(Arc::new(plan));
        self.bar = crate::scrollbar::Linger::default();
    }

    /// The comparing task, while there is one.
    pub fn comparing(&self) -> Option<(TaskId, &PlanSlot)> {
        match &self.stage {
            Stage::Comparing { id, slot, .. } => Some((*id, slot)),
            _ => None,
        }
    }

    pub fn plan(&self) -> Option<&Arc<SyncPlan>> {
        match &self.stage {
            Stage::Ready(plan) => Some(plan),
            _ => None,
        }
    }

    pub fn is_result(&self) -> bool {
        matches!(self.stage, Stage::Result(_))
    }

    /// Record how far the comparison has got. Whether it moved, so the frame
    /// knows to draw.
    pub fn set_seen(&mut self, now: u64) -> bool {
        match &mut self.stage {
            Stage::Comparing { seen, .. } if *seen != now => {
                *seen = now;
                true
            }
            _ => false,
        }
    }

    /// `m`: update ⟷ mirror. The plan already knows the extras, so the
    /// summary and the list change at once.
    pub fn toggle_mode(&mut self) {
        self.mode = match self.mode {
            Mode::Update => Mode::Mirror,
            Mode::Mirror => Mode::Update,
        };
        if let Stage::Ready(plan) = &self.stage {
            self.rows = plan_rows(plan, self.mode);
            let last = self.rows.len().saturating_sub(self.visible());
            self.first = self.first.min(last);
            self.bar = crate::scrollbar::Linger::default();
        }
    }

    /// `v`: verify what is copied ⟷ everything.
    pub fn toggle_verify(&mut self) {
        self.verify = match self.verify {
            Verify::Copied => Verify::Everything,
            Verify::Everything => Verify::Copied,
        };
    }

    /// `c`: compare by size and date ⟷ by contents. The plan is stale after
    /// it; the caller compares again.
    pub fn toggle_content(&mut self) {
        self.content = !self.content;
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// How many rows the list would show in a window tall enough for them.
    fn wanted(&self) -> usize {
        if matches!(self.stage, Stage::Comparing { .. }) {
            return self.reserved;
        }
        self.rows.len().min(VISIBLE)
    }

    /// How many rows the list shows: what it wants, as many of them as the
    /// window left room for when the card was last drawn.
    pub fn visible(&self) -> usize {
        self.wanted().min(self.shown)
    }

    /// The card was laid out showing `shown` rows: the keys and the wheel
    /// scroll by that from now on, and a scroll a taller window allowed is
    /// brought back so the last row still ends the list rather than a gap.
    pub fn fit(&mut self, shown: usize, now: std::time::Instant) {
        self.shown = shown;
        self.scroll_by(0);
        self.bar.saw(self.first as f32, now);
    }

    /// When the list last scrolled, for its bar's linger.
    pub fn scrolled_at(&self) -> Option<std::time::Instant> {
        self.bar.scrolled_at()
    }

    /// A hand let go of the bar: it lingers from now
    /// ([`crate::scrollbar::Linger::let_go`]).
    pub fn let_go(&mut self, now: std::time::Instant) {
        self.bar.let_go(now);
    }

    /// Start the list at `first`, kept inside it, for a hand on the bar.
    /// Returns whether the rows moved; the linger is stamped where the card
    /// is told its view ([`SyncCard::fit`]).
    pub fn scroll_to(&mut self, first: usize) -> bool {
        let before = self.first;
        self.first = first.min(self.rows.len().saturating_sub(self.visible()));
        self.first != before
    }

    /// `↑`/`↓`: a row at a time.
    pub fn scroll_by(&mut self, delta: isize) {
        let last = self.rows.len().saturating_sub(self.visible()) as isize;
        self.first = (self.first as isize + delta).clamp(0, last) as usize;
    }

    /// The wheel over the card, in points. Whole rows at a time, the fraction
    /// kept for the next roll, and dropped at either end so the first notch
    /// back moves at once — the tray's rule ([`crate::tray::scroll`]).
    pub fn wheel(&mut self, points: f32) -> bool {
        let before = self.first;
        let rows = crate::mouse::wheel_rows(points, ROW);
        let last = self.rows.len().saturating_sub(self.visible());
        self.first = crate::mouse::roll(self.first, last, &mut self.carry, rows);
        self.first != before
    }

    /// The card's heading.
    pub fn heading(&self) -> String {
        match &self.stage {
            Stage::Result(report) => {
                let n = report.problems();
                format!(
                    "Sync finished with {}",
                    plural(n as u64, "problem", "problems")
                )
            }
            _ => self.title.clone(),
        }
    }

    /// The line under the heading: what the sync will do, in numbers.
    pub fn summary(&self) -> String {
        match &self.stage {
            Stage::Comparing { seen, .. } => format!("Comparing… {} so far", grouped(*seen)),
            Stage::Ready(plan) => {
                let mut parts = if plan.in_sync(self.mode) {
                    vec![
                        "Already in sync".to_string(),
                        plural(plan.unchanged.count, "file", "files"),
                    ]
                } else {
                    vec![
                        format!("{} new", grouped(plan.new.count)),
                        format!("{} changed", grouped(plan.changed.count)),
                        format!("{} unchanged", grouped(plan.unchanged.count)),
                        format!(
                            "{} to copy",
                            crate::format::human_size(plan.bytes_to_copy())
                        ),
                    ]
                };
                if !plan.skipped.is_empty() {
                    parts.push(format!(
                        "{} could not be read",
                        grouped(plan.skipped.len() as u64)
                    ));
                }
                if !plan.specials.is_empty() {
                    parts.push(left_out(plan.specials.len() as u64));
                }
                parts.join(" · ")
            }
            Stage::Result(report) => outcome(report),
        }
    }

    /// A mirror's second line: what it will take away, and where to. Red, as
    /// the delete confirm's answer is, because it is the part of the card
    /// that removes things.
    pub fn removal_line(&self) -> Option<String> {
        let plan = self.plan()?;
        if self.mode != Mode::Mirror || !plan.has_extras() {
            return None;
        }
        Some(format!(
            "{} to {}",
            grouped(plan.extra.count),
            removal_verb(plan.removal)
        ))
    }

    /// Whether the answer destroys something for good: a mirror with nowhere
    /// to trash its extras. Its button is drawn as the delete confirm's is.
    pub fn danger(&self) -> bool {
        self.plan().is_some_and(|plan| {
            self.mode == Mode::Mirror && plan.has_extras() && plan.removal == Removal::Delete
        })
    }

    /// The settings, beside the buttons: what `Enter` will do, read at the
    /// moment the hand is on its way there.
    #[cfg(test)]
    pub fn status(&self) -> String {
        self.switches().join(" · ")
    }

    /// The three settings as words — and, on the card, as the switches
    /// that change them: a click on `Update` makes it `Mirror` (`m`), on
    /// `verify copied` makes it `verify everything` (`v`), on `by size and
    /// date` makes it `by contents` (`c`). In [`SWITCH_KEYS`]' order. A result
    /// has none.
    pub fn switches(&self) -> Vec<&'static str> {
        if self.is_result() {
            return Vec::new();
        }
        let mode = match self.mode {
            Mode::Update => "Update",
            Mode::Mirror => "Mirror",
        };
        let verify = match self.verify {
            Verify::Copied => "verify copied",
            Verify::Everything => "verify everything",
        };
        let compare = if self.content {
            "by contents"
        } else {
            "by size and date"
        };
        vec![mode, verify, compare]
    }

    /// The buttons, left to right: the way out, then the answer. The result
    /// card is only read, so it has the one. A mirror that removes things says
    /// so on its own button — `Sync and trash 3` — so the removal is in the
    /// label the hand is pressing, not only in a line above it.
    pub fn labels(&self) -> Vec<String> {
        let answer = match &self.stage {
            Stage::Result(_) => return vec!["Close".to_string()],
            Stage::Ready(plan) if plan.in_sync(self.mode) => "Verify".to_string(),
            Stage::Ready(plan) if self.mode == Mode::Mirror && plan.has_extras() => format!(
                "Sync and {} {}",
                removal_verb(plan.removal),
                grouped(plan.extra.count)
            ),
            _ => "Sync".to_string(),
        };
        vec!["Cancel".to_string(), answer]
    }

    /// Whether the answer button does anything yet. Not while comparing: there
    /// is no plan to run.
    pub fn can_commit(&self) -> bool {
        matches!(self.stage, Stage::Ready(_))
    }

    /// What `Enter` runs: the card's verify, or — with nothing to copy — a
    /// verify of everything, which is the only thing left worth doing.
    pub fn run_verify(&self) -> Verify {
        match &self.stage {
            Stage::Ready(plan) if plan.in_sync(self.mode) => Verify::Everything,
            _ => self.verify,
        }
    }
}

/// "trash" or "delete": what a mirror does with an extra.
fn removal_verb(removal: Removal) -> &'static str {
    match removal {
        Removal::Trash => "trash",
        Removal::Delete => "delete",
    }
}

/// The list for a plan in `mode`: the new and the changed, then a mirror's
/// extras, then what the sync will not touch and why, capped at
/// [`LIST_CAP`].
fn plan_rows(plan: &SyncPlan, mode: Mode) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut total = 0usize;
    for item in plan.listed(mode) {
        total += 1;
        if rows.len() < LIST_CAP {
            rows.push(Row {
                mark: match item.class {
                    Class::New => Mark::New,
                    Class::Extra => Mark::Extra,
                    _ => Mark::Changed,
                },
                text: plan.label(item),
                detail: if item.kind == Kind::File {
                    crate::format::human_size(item.bytes)
                } else {
                    String::new()
                },
            });
        }
    }
    for (path, why) in &plan.skipped {
        total += 1;
        if rows.len() < LIST_CAP {
            rows.push(Row {
                mark: Mark::Problem,
                text: path.display().to_string(),
                detail: why.clone(),
            });
        }
    }
    for path in &plan.specials {
        total += 1;
        if rows.len() < LIST_CAP {
            rows.push(Row {
                mark: Mark::Left,
                text: path.display().to_string(),
                detail: "special file, left out".to_string(),
            });
        }
    }
    if total > rows.len() {
        rows.push(Row {
            mark: Mark::More,
            text: format!("… and {} more", grouped((total - rows.len()) as u64)),
            detail: String::new(),
        });
    }
    rows
}

/// Every problem a run had, each once: the copies that failed, the files the
/// verify found wrong, then what could not be read to copy at all. Not
/// capped — this is the list the card exists to show.
fn problem_rows(dest: &Path, report: &SyncReport) -> Vec<Row> {
    report
        .errors
        .iter()
        .chain(&report.verify_failures)
        .chain(&report.skipped)
        .map(|(path, why)| Row {
            mark: Mark::Problem,
            text: path
                .strip_prefix(dest)
                .map(|rel| rel.display().to_string())
                .unwrap_or_else(|_| path.display().to_string()),
            detail: why.clone(),
        })
        .collect()
}

/// A finished run in one line, for the toast and the result card's summary.
pub fn outcome(report: &SyncReport) -> String {
    let mut parts = Vec::new();
    if report.copied > 0 {
        parts.push(format!("Synced {}", plural(report.copied, "file", "files")));
        parts.push(crate::format::human_size(report.copied_bytes));
    } else if report.made > 0 {
        parts.push(format!(
            "Synced {}",
            plural(report.made, "folder", "folders")
        ));
    } else if report.removed > 0 {
        parts.push("Mirrored".to_string());
    } else {
        parts.push("Already in sync".to_string());
    }
    if report.removed > 0 {
        let verb = match report.removal {
            Removal::Trash => "trashed",
            Removal::Delete => "deleted",
        };
        parts.push(format!("{} {verb}", grouped(report.removed)));
    }
    if report.cancelled {
        parts.push("cancelled".to_string());
    } else if report.local_only {
        // The server could not hash its side, so nothing was compared, and
        // the toast must not say otherwise.
        parts.push("verified locally only".to_string());
    } else if report.verify_failures.is_empty() && report.verified > 0 {
        // A bare "verified" says the whole of it arrived; with files left
        // unread it did not, so the count of what was verified stands instead.
        let everything =
            report.verify == Verify::Everything || report.copied == 0 || !report.skipped.is_empty();
        parts.push(if everything {
            format!("{} verified", plural(report.verified, "file", "files"))
        } else {
            "verified".to_string()
        });
    }
    if report.unflushed && !report.cancelled {
        parts.push("not flushed on the server".to_string());
    }
    if !report.skipped.is_empty() {
        parts.push(format!(
            "{} could not be read",
            grouped(report.skipped.len() as u64)
        ));
    }
    if report.specials > 0 {
        parts.push(left_out(report.specials));
    }
    parts.join(" · ")
}

/// "1 special file left out" — the archive card's words for the same thing.
fn left_out(n: u64) -> String {
    format!("{} left out", plural(n, "special file", "special files"))
}

/// "1 file" / "1,204 files".
fn plural(n: u64, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{} {many}", grouped(n))
    }
}

// ── The two jobs ────────────────────────────────────────────────────────────

/// The comparison, as a job for the pool, and where it will leave its answer.
///
/// [`Lane::Micro`], as an archive listing is: it reads rather than writes, and
/// the card is waiting on it. A cancel — `Esc` on the card, `c` asking for a
/// different comparison, `x` in the `w` panel — stops the walk at its next
/// entry and leaves the slot empty.
pub fn plan_job(
    name: String,
    sources: Vec<PathBuf>,
    dest: PathBuf,
    options: SyncOptions,
) -> (impl Job, PlanSlot) {
    let slot: PlanSlot = Arc::new(Mutex::new(None));
    let landing = Arc::clone(&slot);
    let job = FnJob::new(name, Lane::Micro, move |ctx: &TaskCtx| {
        let result = df_core::sync::plan(&sources, &dest, options, &|| ctx.is_cancelled(), &|n| {
            ctx.advance(0, n)
        });
        let result = match result {
            Err(DfError::Cancelled) => return Err(DfError::Cancelled),
            other => other.map_err(|e| e.to_string()),
        };
        store(&landing, result);
        Ok(())
    });
    (job, slot)
}

/// The comparison with a server — `rsync`'s dry run — as a job for the pool.
/// The same lane, slot and cancel as [`plan_job`]; a cancel kills the `rsync`.
pub fn remote_plan_job(
    name: String,
    remote: Remote,
    dest: PathBuf,
    options: SyncOptions,
) -> (impl Job, PlanSlot) {
    let slot: PlanSlot = Arc::new(Mutex::new(None));
    let landing = Arc::clone(&slot);
    let job = FnJob::new(name, Lane::Micro, move |ctx: &TaskCtx| {
        let result = df_core::sync::rsync::plan(
            remote.transfer.clone(),
            remote.roots.clone(),
            dest.clone(),
            options,
            &|| ctx.is_cancelled(),
        );
        let result = match result {
            Err(DfError::Cancelled) => return Err(DfError::Cancelled),
            other => other.map_err(|e| e.to_string()),
        };
        store(&landing, result);
        Ok(())
    });
    (job, slot)
}

/// The sync itself, as a job, and where its report will land.
///
/// The report is left in the slot *before* the job says how it ended, and the
/// ending is what the `w` panel shows: cancelled when it was, failed when
/// anything could not be copied or did not verify — so a run with problems is
/// a red row in the panel as well as a card — and done otherwise.
pub fn sync_job(
    name: String,
    plan: Arc<SyncPlan>,
    mode: Mode,
    verify: Verify,
) -> (impl Job, ReportSlot) {
    let slot: ReportSlot = Arc::new(Mutex::new(None));
    let landing = Arc::clone(&slot);
    let job = FnJob::new(name, Lane::Macro, move |ctx: &TaskCtx| {
        let report = df_core::sync::execute(&plan, mode, verify, ctx);
        let (cancelled, problems) = (report.cancelled, report.problems());
        store(&landing, report);
        if cancelled {
            return Err(DfError::Cancelled);
        }
        if problems > 0 {
            return Err(DfError::Op(plural(problems as u64, "problem", "problems")));
        }
        Ok(())
    });
    (job, slot)
}

fn store<T>(slot: &Arc<Mutex<Option<T>>>, value: T) {
    match slot.lock() {
        Ok(mut guard) => *guard = Some(value),
        Err(poisoned) => *poisoned.into_inner() = Some(value),
    }
}

/// Take whatever has landed in a slot.
pub fn take<T>(slot: &Arc<Mutex<Option<T>>>) -> Option<T> {
    match slot.lock() {
        Ok(mut guard) => guard.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    }
}

/// A sync running on the pool, and what its landing owes the UI.
pub struct Running {
    pub id: TaskId,
    pub slot: ReportSlot,
    /// The card's heading, for a result card if one is needed.
    pub title: String,
    /// The directory the sync wrote into: rescanned when it lands.
    pub dest: PathBuf,
    /// The top-level entries it wrote, in plan order: where the cursor goes.
    pub focus: Vec<PathBuf>,
}

/// The top-level entries a plan will write into: every root with something
/// new or changed at or under it.
pub fn focus(plan: &SyncPlan) -> Vec<PathBuf> {
    let mut touched = vec![false; plan.roots.len()];
    for item in plan.listed(Mode::Update) {
        touched[item.root] = true;
    }
    plan.roots
        .iter()
        .zip(touched)
        .filter(|(_, touched)| *touched)
        .map(|(root, _)| root.dst.clone())
        .collect()
}

// ── Geometry ────────────────────────────────────────────────────────────────

/// Where the card's pieces are: one measurement for the hit test and the
/// paint.
#[derive(Debug, Clone, PartialEq)]
pub struct Geometry {
    pub card: egui::Rect,
    pub close: egui::Rect,
    /// The list, every visible row's rect inside it.
    pub body: egui::Rect,
    pub rows: Vec<egui::Rect>,
    /// How many rows the list has room for: [`VISIBLE`] or fewer, and the
    /// space held while a comparison runs, which has no rows in it yet.
    pub visible: usize,
    /// The buttons, left to right.
    pub actions: Vec<egui::Rect>,
    /// The status, on the buttons' line from the card's padding to a gap
    /// short of the first button.
    pub status: egui::Rect,
    /// The switches the status is made of ([`SyncCard::switches`]), each its
    /// own words.
    pub switches: Vec<egui::Rect>,
    /// The band the list's bar is pointed at by, while the list has more rows
    /// than it shows ([`crate::scrollbar::band`]).
    pub band: Option<egui::Rect>,
}

impl Geometry {
    /// What the pointer is over: the `×` and the buttons. The rows are what
    /// the answer is about, not controls — the confirm card's rule.
    pub fn hit(&self, pos: egui::Pos2) -> Option<Control> {
        if self.close.contains(pos) {
            return Some(Control::Close);
        }
        if self.band.is_some_and(|band| band.contains(pos)) {
            return Some(Control::Bar(crate::scrollbar::Bar::Card(
                crate::scrollbar::Surface::Sync,
            )));
        }
        if let Some(i) = self.switches.iter().position(|rect| rect.contains(pos)) {
            return Some(Control::CardButton(i));
        }
        self.actions
            .iter()
            .position(|rect| rect.contains(pos))
            .map(Control::Action)
    }

    pub fn rect_of(&self, control: Control) -> Option<egui::Rect> {
        match control {
            Control::Close => Some(self.close),
            Control::Action(i) => self.actions.get(i).copied(),
            Control::CardButton(i) => self.switches.get(i).copied(),
            Control::Bar(crate::scrollbar::Bar::Card(_)) => self.band,
            _ => None,
        }
    }
}

/// Lay the card out.
///
/// As wide as the conflict card — a path is read left to right and the room
/// is what keeps it whole — and as tall as its list needs, up to [`VISIBLE`]
/// rows and up to what the window has room for ([`dialog::fit_rows`]). Top
/// to bottom: the pad, the heading (with the `×` on its line), the
/// summary, a mirror's removal line, the list, [`ANSWER_GAP`], the status and the buttons on one line,
/// the hint strip, the pad. The buttons are measured and placed by the confirm
/// card's own rule ([`dialog::button_row`]), the last one [`CARD_PAD`] in from
/// the card's right edge, so its corner is concentric with the card's.
/// The keys the status's three switches stand for, in their order
/// ([`SyncCard::switches`]).
pub const SWITCH_KEYS: [char; 3] = ['m', 'v', 'c'];

/// The air either side of a switch's words, inside its plate; the plate's
/// left edge sits this far out from the status's, so the words start where
/// the status's text did.
const SWITCH_PAD: f32 = 6.0;
/// A switch's plate: a row's height, centred on the buttons' line.
const SWITCH_HEIGHT: f32 = 24.0;
/// Between two switches, with the `·` in the middle of it.
const SWITCH_GAP: f32 = 10.0;

pub fn geometry(painter: &egui::Painter, area: egui::Rect, card: &SyncCard) -> Geometry {
    let wanted = card.wanted();
    let gap = if wanted > 0 { LIST_GAP } else { 0.0 };
    // The heading, the summary, and a mirror's line of what it removes.
    let lines = if card.removal_line().is_some() {
        3.0
    } else {
        2.0
    };
    // Everything but the rows, which get what the window leaves above the
    // buttons: a short window scrolls the list rather than running it down
    // behind the answers.
    let fixed = CARD_PAD + ROW * lines + gap + ANSWER_GAP + BUTTON_HEIGHT + CARD_PAD;
    let (visible, rect) = dialog::fit_rows(area, MAX_WIDTH, fixed, ROW, wanted);
    let inner_left = rect.left() + CARD_PAD;
    let inner_right = rect.right() - CARD_PAD;
    let body_top = rect.top() + CARD_PAD + ROW * lines + gap;
    let body = egui::Rect::from_min_max(
        egui::pos2(inner_left, body_top),
        egui::pos2(inner_right, body_top + visible as f32 * ROW),
    );
    let rows = (0..visible.min(card.rows().len()))
        .map(|i| {
            egui::Rect::from_min_size(
                egui::pos2(inner_left, body_top + i as f32 * ROW),
                egui::vec2(body.width(), ROW),
            )
        })
        .collect();
    let buttons_top = rect.bottom() - CARD_PAD - BUTTON_HEIGHT;
    let labels = card.labels();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let actions = dialog::button_row(painter, inner_right, buttons_top, &labels);
    let first_button = actions.first().map_or(inner_right, egui::Rect::left);
    let status = egui::Rect::from_min_max(
        egui::pos2(inner_left, buttons_top),
        egui::pos2(
            (first_button - crate::ui::GAP).max(inner_left),
            buttons_top + BUTTON_HEIGHT,
        ),
    );
    // The switches along the status, each its words with a chip's air round
    // them; one that would run past the status's end is left off.
    let font = egui::FontId::proportional(FONT);
    let mut switches = Vec::new();
    let mut x = status.left() - SWITCH_PAD;
    for words in card.switches() {
        let width = chrome::text_width(painter, words, font.clone()) + SWITCH_PAD * 2.0;
        if x + width > status.right() {
            break;
        }
        switches.push(egui::Rect::from_min_size(
            egui::pos2(x, status.center().y - SWITCH_HEIGHT / 2.0),
            egui::vec2(width, SWITCH_HEIGHT),
        ));
        x += width + SWITCH_GAP;
    }
    Geometry {
        card: rect,
        close: chrome::close_button_rect(rect),
        body,
        rows,
        visible,
        actions,
        status,
        switches,
        band: crate::scrollbar::band(rect, body, visible as f32, card.rows().len() as f32),
    }
}

// ── Painting ────────────────────────────────────────────────────────────────

/// The card's bar, beside its list, while the list has more rows than it
/// shows.
pub fn bar(geometry: &Geometry, card: &SyncCard) -> Option<crate::scrollbar::Geometry> {
    crate::scrollbar::card(
        geometry.card,
        geometry.body,
        card.first as f32,
        geometry.visible as f32,
        card.rows().len() as f32,
    )
}

/// Draw the card, over the scrim the app lays for it.
pub fn paint(
    paint: &Painting<'_>,
    card: &SyncCard,
    geometry: &Geometry,
    hovers: &Hovers<Control>,
    ripples: &Ripples<Control>,
) {
    let palette = paint.palette;
    let painter = paint.painter;
    chrome::card(paint, geometry.card, 1.0);

    let left = geometry.card.left() + CARD_PAD;
    let font = egui::FontId::proportional(FONT);
    chrome::close_button(paint, geometry.close, hovers, ripples);
    chrome::truncated_in(
        painter,
        egui::pos2(left, geometry.card.top() + CARD_PAD + ROW / 2.0),
        &card.heading(),
        palette.text,
        (geometry.close.left() - crate::ui::GAP - left).max(0.0),
        dialog::title_font(),
    );
    let summary_tint = match &card.stage {
        Stage::Comparing { .. } => palette.quiet,
        _ => crate::theme::louder(palette),
    };
    chrome::truncated_in(
        painter,
        egui::pos2(left, geometry.card.top() + CARD_PAD + ROW + ROW / 2.0),
        &card.summary(),
        summary_tint,
        (geometry.card.right() - CARD_PAD - left).max(0.0),
        font.clone(),
    );
    if let Some(line) = card.removal_line() {
        chrome::truncated_in(
            painter,
            egui::pos2(left, geometry.card.top() + CARD_PAD + ROW * 2.0 + ROW / 2.0),
            &line,
            crate::theme::ink(palette, palette.red),
            (geometry.card.right() - CARD_PAD - left).max(0.0),
            font.clone(),
        );
    }

    let clipped = painter.with_clip_rect(geometry.body);
    let mono = egui::FontId::monospace(FONT);
    // How many rows are below the last one drawn: said on that row, where the
    // confirm card says it, since a list that simply stops reads as the end.
    let below = card
        .rows()
        .len()
        .saturating_sub(card.first + geometry.rows.len());
    let last = geometry.rows.len().saturating_sub(1);
    for (i, rect) in geometry.rows.iter().enumerate() {
        let Some(row) = card.rows().get(card.first + i) else {
            break;
        };
        let (detail_text, detail_tint) = if i == last && below > 0 {
            (format!("+{} more", grouped(below as u64)), palette.faint)
        } else if row.mark == Mark::Problem {
            (row.detail.clone(), crate::theme::ink(palette, palette.red))
        } else {
            (row.detail.clone(), palette.quiet)
        };
        let (mark_tint, text_tint) = match row.mark {
            Mark::New => (palette.green, crate::theme::louder(palette)),
            Mark::Changed => (palette.peach, crate::theme::louder(palette)),
            Mark::Extra => (palette.red, crate::theme::louder(palette)),
            Mark::Problem => (palette.red, crate::theme::louder(palette)),
            Mark::Left | Mark::More => (palette.faint, palette.faint),
        };
        let y = rect.center().y;
        clipped.text(
            egui::pos2(rect.left(), y),
            egui::Align2::LEFT_CENTER,
            row.mark.glyph(),
            mono.clone(),
            mark_tint,
        );
        // The detail keeps its room first — a size or a reason is short and
        // is the half of the row that answers something — up to half the row.
        let detail =
            chrome::text_width(painter, &detail_text, font.clone()).min(rect.width() / 2.0);
        if !detail_text.is_empty() {
            chrome::truncated_in(
                &clipped,
                egui::pos2(rect.right() - detail, y),
                &detail_text,
                detail_tint,
                detail + 1.0,
                font.clone(),
            );
        }
        let text_left = rect.left() + MARK;
        let room = rect.right() - detail - PAD_X - text_left;
        chrome::truncated_in(
            &clipped,
            egui::pos2(text_left, y),
            &row.text,
            text_tint,
            room.max(0.0),
            font.clone(),
        );
    }
    if let Some(bar) = bar(geometry, card) {
        crate::scrollbar::paint_card(
            paint,
            &bar,
            crate::scrollbar::Surface::Sync,
            hovers,
            card.scrolled_at(),
            1.0,
        );
    }

    // The status is its switches: each word a ghost chip that lifts under
    // the pointer and flips its setting on a press, with the dots between.
    let words = card.switches();
    for (i, (rect, words)) in geometry.switches.iter().zip(&words).enumerate() {
        let key = Control::CardButton(i);
        let hover = hovers.hover(key);
        let plate = crate::hover::pressed_rect(*rect, hovers.press(key));
        if hover > 0.0 {
            painter.rect_filled(
                plate,
                chrome::CARD_ROW_RADIUS,
                crate::theme::mix(palette.crust, palette.surface1, hover),
            );
        }
        let inside = painter.with_clip_rect(plate);
        for splash in ripples.splashes(key, paint.now) {
            inside.circle_filled(
                splash.center,
                splash.radius,
                crate::theme::splash(palette, splash.alpha),
            );
        }
        // Underlined in the faint ink at rest: the one mark that says these
        // words can be pressed, without making a row of buttons of them.
        let ink = crate::theme::mix(palette.quiet, palette.text, hover);
        let galley = painter.layout_no_wrap((*words).to_string(), font.clone(), ink);
        let at = egui::pos2(
            plate.center().x - galley.size().x / 2.0,
            plate.center().y - galley.size().y / 2.0,
        );
        let underline = at.y + galley.size().y - 1.0;
        painter.line_segment(
            [
                egui::pos2(at.x, underline),
                egui::pos2(at.x + galley.size().x, underline),
            ],
            egui::Stroke::new(1.0, palette.surface2),
        );
        painter.galley(at, galley, ink);
        if i + 1 < geometry.switches.len() {
            painter.text(
                egui::pos2(rect.right() + SWITCH_GAP / 2.0, rect.center().y),
                egui::Align2::CENTER_CENTER,
                "·",
                font.clone(),
                palette.faint,
            );
        }
    }

    let labels = card.labels();
    let last = labels.len().saturating_sub(1);
    for (i, rect) in geometry.actions.iter().enumerate() {
        let Some(label) = labels.get(i) else { break };
        dialog::button(
            paint,
            *rect,
            label,
            i == last,
            i == last && card.danger(),
            Control::Action(i),
            hovers,
            ripples,
        );
        // Veiled rather than swapped while there is no plan to run: the button
        // stays where the hand expects it, at the size it will be.
        if i == last && !card.is_result() && !card.can_commit() {
            painter.rect_filled(
                *rect,
                crate::ui::ROW_RADIUS,
                chrome::fade(palette.crust, 0.55),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // tests: a broken fixture should panic

    use super::*;
    use df_core::sync::{Item, Root, Tally};

    fn plan_with(items: Vec<Item>, new: u64, changed: u64, unchanged: u64, bytes: u64) -> SyncPlan {
        df_core::sync::SyncPlan {
            roots: vec![Root {
                src: PathBuf::from("/src/photos"),
                dst: PathBuf::from("/dst/photos"),
            }],
            dest_dir: PathBuf::from("/dst"),
            options: SyncOptions::default(),
            items,
            new: Tally { count: new, bytes },
            changed: Tally {
                count: changed,
                bytes: 0,
            },
            unchanged: Tally {
                count: unchanged,
                bytes: 0,
            },
            extra: Tally::default(),
            removal: Removal::Trash,
            folders_in_the_way: 0,
            skipped: Vec::new(),
            specials: Vec::new(),
            remote: None,
        }
    }

    fn item(rel: &str, class: Class, kind: Kind, bytes: u64) -> Item {
        Item {
            root: 0,
            rel: PathBuf::from(rel),
            class,
            kind,
            bytes,
            leaf: kind != Kind::Dir,
        }
    }

    fn card() -> SyncCard {
        SyncCard::new(
            vec![PathBuf::from("/src/photos")],
            PathBuf::from("/dst"),
            "Sync 1 item → /dst".to_string(),
            7,
            Arc::new(Mutex::new(None)),
        )
    }

    #[test]
    fn a_comparing_card_counts_and_cannot_be_run() {
        let mut card = card();
        assert_eq!(card.summary(), "Comparing… 0 so far");
        assert!(card.set_seen(1234));
        assert!(!card.set_seen(1234), "no change, no frame");
        assert_eq!(card.summary(), "Comparing… 1,234 so far");
        assert!(!card.can_commit());
        assert_eq!(card.labels(), ["Cancel", "Sync"]);
    }

    #[test]
    fn a_ready_card_says_what_it_will_do_in_numbers_and_rows() {
        let mut card = card();
        card.land(plan_with(
            vec![
                item("", Class::Unchanged, Kind::Dir, 0),
                item("a.jpg", Class::New, Kind::File, 2048),
                item("b.jpg", Class::Changed, Kind::File, 10),
                item("c.jpg", Class::Unchanged, Kind::File, 5),
            ],
            12,
            3,
            1204,
            8_804_682_137,
        ));
        assert_eq!(
            card.summary(),
            "12 new · 3 changed · 1,204 unchanged · 8.2 GB to copy"
        );
        assert_eq!(
            card.rows(),
            [
                // A label is in the platform's separator: `\` on Windows.
                Row {
                    mark: Mark::New,
                    text: format!("photos{}a.jpg", std::path::MAIN_SEPARATOR),
                    detail: "2.0 KB".to_string(),
                },
                Row {
                    mark: Mark::Changed,
                    text: format!("photos{}b.jpg", std::path::MAIN_SEPARATOR),
                    detail: "10 B".to_string(),
                },
            ]
        );
        assert!(card.can_commit());
        assert_eq!(card.labels(), ["Cancel", "Sync"]);
        assert_eq!(card.status(), "Update · verify copied · by size and date");
        card.toggle_verify();
        assert_eq!(
            card.status(),
            "Update · verify everything · by size and date"
        );
        assert_eq!(card.run_verify(), Verify::Everything);
    }

    #[test]
    fn a_plan_with_nothing_to_copy_offers_to_verify() {
        let mut card = card();
        card.land(plan_with(
            vec![
                item("", Class::Unchanged, Kind::Dir, 0),
                item("a.jpg", Class::Unchanged, Kind::File, 5),
            ],
            0,
            0,
            1204,
            0,
        ));
        assert_eq!(card.summary(), "Already in sync · 1,204 files");
        assert_eq!(card.labels(), ["Cancel", "Verify"]);
        assert_eq!(card.run_verify(), Verify::Everything, "whatever `v` says");
        assert!(card.rows().is_empty());
    }

    #[test]
    fn a_long_list_is_capped_and_says_how_many_more() {
        let items = (0..LIST_CAP + 37)
            .map(|i| item(&format!("{i}.jpg"), Class::New, Kind::File, 1))
            .collect();
        let mut card = card();
        card.land(plan_with(items, (LIST_CAP + 37) as u64, 0, 0, 0));
        assert_eq!(card.rows().len(), LIST_CAP + 1);
        assert_eq!(card.rows()[LIST_CAP].text, "… and 37 more");
        assert_eq!(card.rows()[LIST_CAP].mark, Mark::More);

        // The wheel and the arrows scroll it, and stop at either end.
        while card.wheel(-400.0) {}
        assert_eq!(card.first, card.rows().len() - VISIBLE);
        card.scroll_by(-3);
        assert_eq!(card.first, card.rows().len() - VISIBLE - 3);
        card.scroll_by(-10_000);
        assert_eq!(card.first, 0);
    }

    #[test]
    fn comparing_again_keeps_the_card_the_size_it_was() {
        let items = (0..30)
            .map(|i| item(&format!("{i}.jpg"), Class::New, Kind::File, 1))
            .collect();
        let mut card = card();
        card.land(plan_with(items, 30, 0, 0, 30));
        assert_eq!(card.visible(), VISIBLE);
        card.toggle_content();
        card.compare_again(8, Arc::new(Mutex::new(None)));
        assert_eq!(card.visible(), VISIBLE);
        assert!(card.rows().is_empty());
        assert_eq!(card.options(), SyncOptions { content: true });
    }

    #[test]
    fn the_result_card_names_every_problem() {
        let report = SyncReport {
            verify: Verify::Copied,
            copied: 12,
            copied_bytes: 3 * 1024 * 1024,
            made: 1,
            verified: 10,
            verify_failures: vec![(
                PathBuf::from("/dst/photos/b.jpg"),
                "contents differ from the source".to_string(),
            )],
            errors: vec![(
                PathBuf::from("/dst/photos/a.jpg"),
                "Permission denied".to_string(),
            )],
            ..SyncReport::default()
        };
        let card = SyncCard::result(PathBuf::from("/dst"), "Sync 1 item → /dst".into(), report);
        assert_eq!(card.heading(), "Sync finished with 2 problems");
        assert_eq!(card.summary(), "Synced 12 files · 3.0 MB");
        assert_eq!(
            card.rows()
                .iter()
                .map(|row| format!("{} — {}", row.text, row.detail))
                .collect::<Vec<_>>(),
            [
                "photos/a.jpg — Permission denied",
                "photos/b.jpg — contents differ from the source"
            ]
        );
        assert_eq!(card.labels(), ["Close"]);
        assert!(card.switches().is_empty(), "a result has no switches");
    }

    #[test]
    fn a_finished_run_reads_as_one_line() {
        let mut report = SyncReport {
            verify: Verify::Copied,
            copied: 15,
            copied_bytes: 8_804_682_137,
            verified: 15,
            ..SyncReport::default()
        };
        assert_eq!(outcome(&report), "Synced 15 files · 8.2 GB · verified");
        report.verify = Verify::Everything;
        report.verified = 1219;
        assert_eq!(
            outcome(&report),
            "Synced 15 files · 8.2 GB · 1,219 files verified"
        );
        let verify_only = SyncReport {
            verify: Verify::Everything,
            verified: 1204,
            ..SyncReport::default()
        };
        assert_eq!(
            outcome(&verify_only),
            "Already in sync · 1,204 files verified"
        );
        let cancelled = SyncReport {
            copied: 1,
            copied_bytes: 10,
            cancelled: true,
            ..SyncReport::default()
        };
        assert_eq!(outcome(&cancelled), "Synced 1 file · 10 B · cancelled");
    }

    #[test]
    fn the_switches_say_what_is_set() {
        let mut card = card();
        assert_eq!(
            card.switches(),
            ["Update", "verify copied", "by size and date"]
        );
        card.toggle_verify();
        card.toggle_content();
        assert_eq!(
            card.switches(),
            ["Update", "verify everything", "by contents"]
        );
    }

    #[test]
    fn focus_is_the_roots_something_was_written_into() {
        let mut plan = plan_with(
            vec![
                item("", Class::Unchanged, Kind::Dir, 0),
                item("a.jpg", Class::New, Kind::File, 1),
            ],
            1,
            0,
            0,
            1,
        );
        plan.roots.push(Root {
            src: PathBuf::from("/src/notes.txt"),
            dst: PathBuf::from("/dst/notes.txt"),
        });
        plan.items.push(Item {
            root: 1,
            rel: PathBuf::new(),
            class: Class::Unchanged,
            kind: Kind::File,
            bytes: 1,
            leaf: true,
        });
        assert_eq!(focus(&plan), [PathBuf::from("/dst/photos")]);
    }

    /// A plan with one new file and three extras, two of them in a folder.
    fn with_extras(removal: Removal) -> SyncPlan {
        let mut plan = plan_with(
            vec![
                item("", Class::Unchanged, Kind::Dir, 0),
                item("a.jpg", Class::New, Kind::File, 5),
                item("old", Class::Extra, Kind::Dir, 0),
                item("old/x.jpg", Class::Extra, Kind::File, 7),
                item("old/y.jpg", Class::Extra, Kind::File, 7),
                item("stray.txt", Class::Extra, Kind::File, 1),
            ],
            1,
            0,
            0,
            5,
        );
        plan.extra = Tally {
            count: 3,
            bytes: 15,
        };
        plan.removal = removal;
        plan
    }

    #[test]
    fn m_turns_an_update_into_a_mirror_that_says_what_it_removes() {
        let mut card = card();
        card.land(with_extras(Removal::Trash));
        assert_eq!(card.mode, Mode::Update);
        assert_eq!(card.removal_line(), None, "an update removes nothing");
        assert_eq!(card.labels(), ["Cancel", "Sync"]);
        assert_eq!(card.rows().len(), 1);

        card.toggle_mode();
        assert_eq!(card.mode, Mode::Mirror);
        assert_eq!(card.removal_line().as_deref(), Some("3 to trash"));
        assert_eq!(card.labels(), ["Cancel", "Sync and trash 3"]);
        assert!(!card.danger(), "the trash is undoable");
        assert!(card.status().starts_with("Mirror · "));
        // Read with slashes: a label is in the platform's separator.
        assert_eq!(
            card.rows()
                .iter()
                .map(|row| (
                    row.mark,
                    df_core::path::with_slashes(&row.text).into_owned()
                ))
                .collect::<Vec<_>>(),
            [
                (Mark::New, "photos/a.jpg".to_string()),
                (Mark::Extra, "photos/old/".to_string()),
                (Mark::Extra, "photos/old/x.jpg".to_string()),
                (Mark::Extra, "photos/old/y.jpg".to_string()),
                (Mark::Extra, "photos/stray.txt".to_string()),
            ]
        );
        assert_eq!(card.switches()[0], "Mirror");

        card.toggle_mode();
        assert_eq!(card.rows().len(), 1, "and back, at once");
    }

    #[test]
    fn a_mirror_with_nowhere_to_trash_says_delete_and_its_button_is_red() {
        let mut card = card();
        card.land(with_extras(Removal::Delete));
        card.toggle_mode();
        assert_eq!(card.removal_line().as_deref(), Some("3 to delete"));
        assert_eq!(card.labels(), ["Cancel", "Sync and delete 3"]);
        assert!(card.danger());
    }

    #[test]
    fn a_mirror_with_extras_is_not_in_sync_even_with_nothing_to_copy() {
        let mut plan = with_extras(Removal::Trash);
        plan.items.retain(|item| item.class != Class::New);
        plan.new = Tally::default();
        let mut card = card();
        card.land(plan);
        assert_eq!(
            card.labels(),
            ["Cancel", "Verify"],
            "an update has nothing to do"
        );
        card.toggle_mode();
        assert_eq!(card.labels(), ["Cancel", "Sync and trash 3"]);
        assert_eq!(card.run_verify(), Verify::Copied);
    }

    #[test]
    fn a_server_that_could_not_hash_its_side_is_not_called_verified() {
        let report = SyncReport {
            copied: 3,
            copied_bytes: 30,
            local_only: true,
            ..SyncReport::default()
        };
        assert_eq!(
            outcome(&report),
            "Synced 3 files · 30 B · verified locally only"
        );
    }

    #[test]
    fn a_server_that_was_not_flushed_says_so_after_verified() {
        let report = SyncReport {
            copied: 1,
            copied_bytes: 2,
            verified: 1,
            unflushed: true,
            ..SyncReport::default()
        };
        assert_eq!(
            outcome(&report),
            "Synced 1 file · 2 B · verified · not flushed on the server"
        );
    }

    #[test]
    fn files_that_could_not_be_read_keep_a_run_from_reading_as_clean() {
        let report = SyncReport {
            copied: 3,
            copied_bytes: 30,
            verified: 3,
            skipped: vec![
                (
                    PathBuf::from("/src/photos/locked"),
                    "Permission denied".into(),
                ),
                (PathBuf::from("/src/photos/gone"), "No such file".into()),
            ],
            ..SyncReport::default()
        };
        assert_eq!(report.problems(), 2, "each is a problem");
        assert_eq!(
            outcome(&report),
            "Synced 3 files · 30 B · 3 files verified · 2 could not be read"
        );
        // …and the result card, when one is up, names them.
        let card = SyncCard::result(
            PathBuf::from("/dst"),
            "Sync".into(),
            SyncReport {
                errors: vec![(PathBuf::from("/dst/photos/a"), "No space left".into())],
                ..report
            },
        );
        assert_eq!(
            card.rows()
                .iter()
                .map(|row| row.text.as_str())
                .collect::<Vec<_>>(),
            ["photos/a", "/src/photos/locked", "/src/photos/gone"]
        );
        assert_eq!(card.heading(), "Sync finished with 3 problems");
    }

    #[test]
    fn a_special_file_left_out_is_counted_and_is_no_problem() {
        let report = SyncReport {
            copied: 2,
            copied_bytes: 20,
            verified: 2,
            specials: 1,
            ..SyncReport::default()
        };
        assert_eq!(report.problems(), 0);
        assert_eq!(
            outcome(&report),
            "Synced 2 files · 20 B · verified · 1 special file left out"
        );
        assert_eq!(
            left_out(3),
            "3 special files left out",
            "the archive card's words"
        );
    }

    #[test]
    fn a_mirrors_removals_are_in_the_toast() {
        let report = SyncReport {
            mode: Mode::Mirror,
            copied: 2,
            copied_bytes: 10,
            removed: 3,
            removal: Removal::Trash,
            verified: 2,
            ..SyncReport::default()
        };
        assert_eq!(
            outcome(&report),
            "Synced 2 files · 10 B · 3 trashed · verified"
        );
        let only_removed = SyncReport {
            mode: Mode::Mirror,
            removed: 1,
            removal: Removal::Delete,
            ..SyncReport::default()
        };
        assert_eq!(outcome(&only_removed), "Mirrored · 1 deleted");
    }

    /// A short window gets the rows it has room for above the buttons, and
    /// the keys scroll by those; a tall one gets ten, as it always did. The
    /// bar is there only while rows are left out.
    #[test]
    fn a_short_window_scrolls_the_list_above_the_buttons() {
        let photos = |n: usize| {
            (0..n)
                .map(|i| item(&format!("{i}.jpg"), Class::New, Kind::File, 1))
                .collect()
        };
        let mut ready = card();
        ready.land(plan_with(photos(30), 30, 0, 0, 30));
        let mut few = card();
        few.land(plan_with(photos(3), 3, 0, 0, 3));
        let window =
            |height: f32| egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, height));
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(Default::default(), |ui| {
            let tall = window(900.0);
            let g = geometry(ui.painter(), tall, &ready);
            assert_eq!(g.rows.len(), VISIBLE, "the old count");
            assert!(bar(&g, &ready).is_some(), "thirty rows in ten");
            let band = g.band.expect("a band beside the list");
            assert_eq!(
                g.hit(band.center()),
                Some(Control::Bar(crate::scrollbar::Bar::Card(
                    crate::scrollbar::Surface::Sync
                )))
            );
            let g = geometry(ui.painter(), tall, &few);
            assert_eq!(bar(&g, &few), None, "three rows fit");
            let edge = egui::pos2(g.card.right() - 2.0, g.body.center().y);
            assert_eq!(g.hit(edge), None, "no band while the rows fit");

            let short = window(300.0);
            let g = geometry(ui.painter(), short, &ready);
            assert!(short.contains_rect(g.card), "{:?}", g.card);
            assert!(!g.rows.is_empty() && g.rows.len() < VISIBLE);
            assert!(g.body.bottom() <= g.actions[0].top(), "above the buttons");
            assert!(bar(&g, &ready).is_some());
            ready.fit(g.visible, std::time::Instant::now());
            ready.scroll_by(1_000);
            assert_eq!(ready.first, ready.rows().len() - g.rows.len());
        });
    }

    /// The confirm card's rules, on this card: the last button a card's
    /// padding in from the right edge and sitting on the hint strip, so its
    /// corner is concentric with the card's; the status stopping short of the
    /// first button; every row inside the list; every hint on the strip.
    #[test]
    fn the_card_is_laid_out_by_the_confirm_cards_rules() {
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0));
        let items = (0..30)
            .map(|i| item(&format!("{i}.jpg"), Class::New, Kind::File, 1))
            .collect();
        let comparing = card();
        let mut ready = card();
        ready.land(plan_with(items, 30, 0, 0, 30));
        let mut mirror = card();
        mirror.land(with_extras(Removal::Delete));
        mirror.toggle_mode();
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(Default::default(), |ui| {
            for (card, rows) in [(&comparing, 0), (&ready, VISIBLE), (&mirror, 5)] {
                let g = geometry(ui.painter(), area, card);
                assert_eq!(g.rows.len(), rows);
                // The list starts below every summary line.
                let lines = if card.removal_line().is_some() {
                    3.0
                } else {
                    2.0
                };
                assert!(g.body.top() >= g.card.top() + CARD_PAD + ROW * lines);
                assert!(g.rows.iter().all(|row| g.body.contains_rect(*row)));
                assert!(g.card.contains_rect(g.body));
                let last = *g.actions.last().unwrap();
                assert!((g.card.right() - CARD_PAD - last.right()).abs() < 1e-3);
                assert!((g.card.bottom() - CARD_PAD - last.bottom()).abs() < 1e-3);
                assert!(g.status.right() < g.actions[0].left());
                assert!(g.card.contains_rect(g.close));
                // Every switch fits whole on the status's line.
                assert_eq!(g.switches.len(), card.switches().len());
                assert!(g
                    .switches
                    .iter()
                    .all(|s| s.right() <= g.status.right() && g.card.contains_rect(*s)));
            }
        });
    }
}
