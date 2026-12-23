//! The `~` / `F1` help browser: every binding that is live right now, read
//! straight out of the registry.
//!
//! This is the surface PLAN §4 is really about — "one registry of
//! `(context, chord, when) → Command` feeds four surfaces", and this is the one
//! where the keymap documents itself. There is no hand-written list of shortcuts
//! anywhere in delightfile, and there must never be one: a binding that exists
//! appears here because [`Registry::active_bindings`] returned it, and a binding
//! that has been rebound in `keymap.toml` appears here under its new keys for
//! free.
//!
//! What this module does with those rows is two things, both pure:
//!
//! 1. flatten them into printable lines, keeping df-core's ordering (but for
//!    the sheet's own keys, which go last) — most-specific context first, **declaration order** inside a context, which
//!    PLAN §4 asks for explicitly ("`[which]` ordering preserves declaration
//!    order, not alphabetical"); and
//! 2. narrow them by the `f` filter field, using the same smart-case matcher the
//!    file listing uses, so `f` means the same thing in both places.
//!
//! ## …and one thing that is not a binding
//!
//! [`LEGEND`] — what the *marks* on a row mean. A dimmed row, a coloured bar
//! down an edge, a dot before the size: the window says a dozen things without
//! words, and until now there was nowhere to look them up. It lives here rather
//! than in a second overlay because "what does that mean" and "what do I press"
//! are the same reflex, reached by the same key, and a second sheet would be a
//! second thing to remember the existence of.
//!
//! It is hand-written, and that is the one exception to this file's rule that
//! nothing is. A binding can be read out of the registry because the registry
//! *is* the binding; a colour's meaning lives in a painter's argument list and
//! cannot be read out of anything. The unit test below is the substitute: it
//! pins the wording, so a legend that drifts from the painter drifts loudly.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::time::Instant;

use df_core::fs::match_name;
use df_core::keymap::{Command, Context, ContextStack, Registry, WhenFlags};

/// One binding, flattened for printing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpRow {
    pub context: Context,
    /// `g g`, `Ctrl+p`, `, m` — what [`Binding::label`] renders, once for each
    /// way of pressing it.
    ///
    /// [`Binding::label`]: df_core::keymap::Binding::label
    pub keys: Vec<String>,
    pub description: String,
    /// The command id, which is also the vocabulary of `keymap.toml`, so that
    /// the help sheet tells you what to write in the file (PLAN §3). Shown on
    /// the row being looked at ([`HelpRow::shows_id`]): a column of a hundred
    /// and sixty of them was the widest thing on the sheet and the least read.
    pub id: String,
}

impl HelpRow {
    /// Whether the row shows its id: the cursor or the pointer is on it, or the
    /// id is what the filter found, which without it would look like a mistake.
    pub fn shows_id(&self, looked_at: bool, query: &str) -> bool {
        looked_at
            || (!query.is_empty()
                && match_name(&self.description, query).is_none()
                && !self.keys.iter().any(|k| match_name(k, query).is_some()))
    }
}

/// The mark itself, so the legend can *draw* what it is naming.
///
/// A sheet that says "yellow bar" in the same grey as every other line asks the
/// reader to take its word for the colour, which is the one thing they came
/// here unsure about. Every variant is painted by [`crate::chrome::help`] out
/// of the palette and the constants the row painter itself uses, so a swatch
/// cannot drift from the mark it stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Swatch {
    /// Nothing to draw: the row is about text, and the words are the mark.
    None,
    /// A git dot, in that status's own colour.
    Dot(df_core::git::FileStatus),
    /// One of the three row bars.
    Bar(Mark),
}

/// Which row bar a [`Swatch::Bar`] stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Selected,
    Yanked,
    Cut,
}

/// One entry in the legend: a mark, and what it means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegendRow {
    /// What you see on a row — `dimmed`, `yellow bar`, `~4.2 MB`.
    pub mark: &'static str,
    /// The mark itself, drawn beside the word.
    pub swatch: Swatch,
    pub meaning: &'static str,
}

/// Every wordless thing the list pane says, in one place.
///
/// Ordered by how often a person meets it rather than by colour: the dim is
/// what sends people looking, the bars are what an operation is about to act
/// on, and the dots are git. The size column's two marks come last because they
/// explain themselves the moment they change.
///
/// The wording is shared with the rest of the window on purpose — `ignored` is
/// the word on the tag in [`crate::ui::IGNORED_TAG`] and in the spot card's
/// "Visibility" row, so the three surfaces teach one vocabulary.
pub const LEGEND: &[LegendRow] = &[
    LegendRow {
        mark: "dimmed row",
        swatch: Swatch::None,
        meaning: "hidden, git is ignoring it, it has been cut, or it is in the parent column",
    },
    LegendRow {
        mark: "yellow bar, left",
        swatch: Swatch::Bar(Mark::Selected),
        meaning: "selected — what the next operation acts on",
    },
    LegendRow {
        mark: "teal bar, right",
        swatch: Swatch::Bar(Mark::Yanked),
        meaning: "copied: a paste puts a copy, and it stays where it was",
    },
    LegendRow {
        mark: "peach bar, right",
        swatch: Swatch::Bar(Mark::Cut),
        meaning: "cut: it moves when you paste",
    },
    LegendRow {
        mark: "green dot",
        swatch: Swatch::Dot(df_core::git::FileStatus::Added),
        meaning: "added to the index",
    },
    LegendRow {
        mark: "faint green dot",
        swatch: Swatch::Dot(df_core::git::FileStatus::Untracked),
        meaning: "untracked: git has never seen it",
    },
    LegendRow {
        mark: "peach dot",
        swatch: Swatch::Dot(df_core::git::FileStatus::Modified),
        meaning: "modified since the last commit",
    },
    LegendRow {
        mark: "maroon dot",
        swatch: Swatch::Dot(df_core::git::FileStatus::Deleted),
        meaning: "deleted",
    },
    LegendRow {
        mark: "blue dot",
        swatch: Swatch::Dot(df_core::git::FileStatus::Renamed),
        meaning: "renamed",
    },
    LegendRow {
        mark: "yellow dot",
        swatch: Swatch::Dot(df_core::git::FileStatus::Typechange),
        meaning: "type changed — a file became a link, or the other way round",
    },
    LegendRow {
        mark: "red dot",
        swatch: Swatch::Dot(df_core::git::FileStatus::Conflict),
        meaning: "conflicted: a merge left it for you",
    },
    LegendRow {
        mark: "green name",
        swatch: Swatch::None,
        meaning: "you can run it",
    },
    LegendRow {
        mark: "grey name",
        swatch: Swatch::None,
        meaning: "configuration or a lockfile — there, and rarely what you want",
    },
    // Spelled exactly as the column spells it (`crate::format::human_size` with
    // `folder_size_text`'s tilde), so the sheet and the row are quotable
    // against each other. The test below pins the pair.
    LegendRow {
        mark: "~4.2 MB",
        swatch: Swatch::None,
        meaning: "a folder still being measured; the number only goes up",
    },
    LegendRow {
        mark: "12 items",
        swatch: Swatch::None,
        meaning: "a folder counted but not yet measured",
    },
];

/// A printable line: a context heading, one binding, or one legend entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelpLine {
    Group(&'static str),
    Row(HelpRow),
    /// A mark and its meaning. Not selectable: there is nothing to press.
    Legend(LegendRow),
}

impl HelpLine {
    /// Whether the cursor can land here. Headings and legend entries are read,
    /// not selected.
    pub fn selectable(&self) -> bool {
        matches!(self, HelpLine::Row(_))
    }
}

/// Every binding reachable in this context stack, in the order the registry
/// returns them — except the sheet's own keys, which go last. They are the most
/// specific context while it is open, so they used to fill the top of the page
/// somebody opened to look up a file command.
///
/// Two keys for one command are one row with both on it.
pub fn all_rows(registry: &Registry, stack: &ContextStack, flags: WhenFlags) -> Vec<HelpRow> {
    let mut rows: Vec<HelpRow> = Vec::new();
    let mut at: HashMap<(Context, Command), usize> = HashMap::new();
    for binding in registry.active_bindings(stack, flags) {
        match at.entry((binding.context, binding.command)) {
            Entry::Occupied(row) => rows[*row.get()].keys.push(binding.label()),
            Entry::Vacant(slot) => {
                slot.insert(rows.len());
                rows.push(HelpRow {
                    context: binding.context,
                    keys: vec![binding.label()],
                    description: binding.description.clone(),
                    id: binding.command.id(),
                });
            }
        }
    }
    rows.sort_by_key(|row| row.context == Context::Help);
    rows
}

/// The lines to draw: `rows` narrowed by `query` and split into groups.
///
/// A group whose every row was filtered out disappears with them — a heading
/// over nothing is a claim that there is something there.
pub fn lines(rows: &[HelpRow], query: &str) -> Vec<HelpLine> {
    let mut out: Vec<HelpLine> = Vec::new();
    let mut current: Option<Context> = None;
    for row in rows.iter().filter(|r| matches(r, query)) {
        if current != Some(row.context) {
            current = Some(row.context);
            out.push(HelpLine::Group(context_title(row.context)));
        }
        out.push(HelpLine::Row(row.clone()));
    }

    // The legend goes last, under its own heading, and narrows to the same
    // query — so typing `ignored` finds the explanation as readily as typing
    // `sort` finds the chord.
    let legend: Vec<&LegendRow> = LEGEND
        .iter()
        .filter(|entry| legend_matches(entry, query))
        .collect();
    if !legend.is_empty() {
        out.push(HelpLine::Group("Marks"));
        out.extend(legend.into_iter().map(|entry| HelpLine::Legend(*entry)));
    }
    out
}

/// Does this row survive the filter?
///
/// The query is matched against the keys, the description **and** the command
/// id, because all three are things a person types into this box: `ctrl` to see
/// what the modifier does, `sort` to find the sort chord, `linemode` because
/// they read the id in `keymap.toml` and want to know what it is bound to.
fn matches(row: &HelpRow, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    row.keys
        .iter()
        .chain([&row.description, &row.id])
        .any(|field| match_name(field, query).is_some())
}

fn legend_matches(entry: &LegendRow, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    [entry.mark, entry.meaning]
        .into_iter()
        .any(|field| match_name(field, query).is_some())
}

/// A context's heading. Capitalised rather than [`Context::name`]'s lowercase
/// config spelling — the file format and the prose are two different registers.
pub fn context_title(context: Context) -> &'static str {
    match context {
        Context::Global => "Global",
        Context::Files => "Files",
        Context::Sidebar => "Sidebar",
        Context::Input => "Input",
        Context::Confirm => "Confirm",
        Context::Pick => "Pick",
        Context::Tasks => "Tasks",
        Context::Spot => "File info",
        Context::Help => "Help",
        Context::Palette => "Palette",
    }
}

/// What the sheet's heading says about the filter: the query it is narrowed by,
/// and where the field's caret is in it while the field is open.
///
/// One struct rather than two arguments because the two are one thing — the
/// query without the caret is a *committed* filter, the query with it is a
/// field being typed into, and the heading draws them differently.
#[derive(Debug, Clone, Copy, Default)]
pub struct Filter<'a> {
    pub query: &'a str,
    /// The caret's byte offset into `query`, or `None` when the field is shut.
    pub caret: Option<usize>,
}

/// The help overlay's own view state: where the cursor is and where the list
/// has scrolled to. The scrolling itself is [`crate::viewport`]'s rule, the
/// same one the file panes use.
#[derive(Debug, Clone, Copy, Default)]
pub struct Help {
    pub cursor: usize,
    pub first: usize,
    /// The wheel's roll that has not come to a whole line yet
    /// ([`crate::mouse::roll`]).
    carry: f32,
    /// The wheel has scrolled the sheet off the cursor, and it stays where
    /// the wheel left it until a key moves the cursor: the panes' rule
    /// ([`crate::tab::Listing::attach`]).
    detached: bool,
    /// When the lines last scrolled, for their bar.
    bar: crate::scrollbar::Linger,
    /// How many lines the sheet showed when it was last drawn, so a window
    /// made taller or shorter under it is told from a scroll.
    shown: usize,
}

impl Help {
    /// Move the cursor by `delta` *selectable* lines, skipping the headings and
    /// clamping at both ends.
    ///
    /// The step is **saturating**, so `isize::MIN` and `isize::MAX` are the two
    /// ends of the sheet — which is what `Home` and `End` pass, rather than a
    /// count of lines the caller would have to ask for first.
    pub fn move_cursor(&mut self, lines: &[HelpLine], delta: isize) {
        self.detached = false;
        let selectable: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.selectable())
            .map(|(i, _)| i)
            .collect();
        if selectable.is_empty() {
            self.cursor = 0;
            return;
        }
        // Where the cursor is among the selectable lines — or the nearest one
        // below it, which is where it lands after a filter change dropped the
        // line it was on.
        let at = selectable
            .iter()
            .position(|i| *i >= self.cursor)
            .unwrap_or(selectable.len() - 1) as isize;
        let next = at
            .saturating_add(delta)
            .clamp(0, selectable.len() as isize - 1) as usize;
        self.cursor = selectable[next];
    }

    /// Put the cursor on the first binding — where it goes when the overlay
    /// opens and every time the filter changes what is in it.
    ///
    /// A sheet opened or narrowed is a new list, not the old one scrolled
    /// back to its top, so its bar has nothing to linger for
    /// ([`crate::scrollbar::Linger`]).
    pub fn reset(&mut self, lines: &[HelpLine]) {
        self.cursor = lines.iter().position(HelpLine::selectable).unwrap_or(0);
        self.first = 0;
        self.carry = 0.0;
        self.detached = false;
        self.bar = crate::scrollbar::Linger::default();
    }

    /// Where the sheet starts for `lines` lines in a `page` of them: by the
    /// panes' scrolloff rule around the cursor, or — while the wheel has
    /// taken it off the cursor — where the wheel left it, inside the lines,
    /// which a filter may have made fewer. Asked once a frame, so a start
    /// that moved since the last is a scroll, and the bar lingers from it.
    ///
    /// Not when the page itself changed: a window made taller or shorter
    /// turns the sheet under the cursor, and that is the sheet laid out
    /// again, not scrolled, so the bar starts afresh rather than flashing up
    /// for a scroll nobody made.
    pub fn settle(&mut self, lines: usize, page: usize, scrolloff: usize, now: Instant) {
        if page != self.shown {
            self.shown = page;
            self.bar = crate::scrollbar::Linger::default();
        }
        self.first = if self.detached {
            self.first.min(lines.saturating_sub(page))
        } else {
            crate::viewport::first_visible(self.first, self.cursor, lines, page, scrolloff)
        };
        self.bar.saw(self.first as f32, now);
    }

    /// The wheel over the sheet, in points, with `lines` lines in a `page` of
    /// them: whole lines at a time ([`crate::mouse::roll`]), the sheet
    /// leaving the cursor where it was. Returns whether the lines moved.
    pub fn wheel(&mut self, points: f32, lines: usize, page: usize, now: Instant) -> bool {
        let rows = crate::mouse::wheel_rows(points, crate::chrome::HELP_ROW);
        let last = lines.saturating_sub(page);
        let first = crate::mouse::roll(self.first, last, &mut self.carry, rows);
        self.scroll_to(first, lines, page, now)
    }

    /// Start the sheet at line `first` of `lines`, kept inside them for a
    /// `page` of them, off the cursor until a key moves it: the wheel's
    /// scroll and the bar's, one setter for both, as the palette's is.
    /// Returns whether the lines moved.
    pub fn scroll_to(&mut self, first: usize, lines: usize, page: usize, now: Instant) -> bool {
        let first = first.min(lines.saturating_sub(page));
        if first == self.first {
            return false;
        }
        self.first = first;
        self.detached = true;
        self.bar.saw(first as f32, now);
        true
    }

    /// The lines were rebuilt under the sheet — the keymap they are read
    /// out of changed — and a view their new count clamps is the sheet laid
    /// out again, not scrolled: the bar starts afresh
    /// ([`crate::scrollbar::Linger`]). The cursor and the view stay where
    /// they are, as far as the new lines let them.
    pub fn lines_changed(&mut self) {
        self.bar = crate::scrollbar::Linger::default();
    }

    /// When the lines last scrolled, for their bar's linger.
    pub fn scrolled_at(&self) -> Option<Instant> {
        self.bar.scrolled_at()
    }

    /// A hand let go of the bar: it lingers from now
    /// ([`crate::scrollbar::Linger::let_go`]).
    pub fn let_go(&mut self, now: Instant) {
        self.bar.let_go(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(context: Context, keys: &str, description: &str, id: &str) -> HelpRow {
        HelpRow {
            context,
            keys: vec![keys.to_string()],
            description: description.to_string(),
            id: id.to_string(),
        }
    }

    fn sample() -> Vec<HelpRow> {
        vec![
            row(Context::Files, "q", "Quit", "quit"),
            row(Context::Files, ", m", "Sort by modified", "sort-mtime"),
            row(
                Context::Files,
                "f",
                "Filter this folder, hide the rest",
                "filter",
            ),
            row(
                Context::Global,
                "Ctrl+p",
                "Command palette",
                "command-palette",
            ),
        ]
    }

    /// An unfiltered sheet keeps the registry's order and heads each group.
    #[test]
    fn every_group_gets_one_heading_in_order() {
        let lines = lines(&sample(), "");
        assert_eq!(
            lines.len(),
            6 + 1 + LEGEND.len(),
            "four rows, two headings, and the legend under its own"
        );
        assert_eq!(lines[0], HelpLine::Group("Files"));
        assert!(matches!(&lines[1], HelpLine::Row(r) if r.keys == ["q"]));
        assert!(matches!(&lines[2], HelpLine::Row(r) if r.keys == [", m"]));
        assert_eq!(lines[4], HelpLine::Group("Global"));
        assert_eq!(lines[6], HelpLine::Group("Marks"));
        assert!(matches!(lines[7], HelpLine::Legend(_)));
    }

    /// The legend answers the question people actually arrive with — "why is
    /// that row grey" — and it answers it in the same word the row itself uses.
    #[test]
    fn the_legend_explains_the_marks_the_pane_draws() {
        let marks: Vec<&str> = LEGEND.iter().map(|e| e.mark).collect();
        assert!(marks.contains(&"dimmed row"), "{marks:?}");
        assert!(
            marks.iter().any(|m| m.contains("yellow bar")),
            "the selection bar: {marks:?}"
        );
        assert!(
            marks.iter().any(|m| m.contains("teal bar"))
                && marks.iter().any(|m| m.contains("peach bar")),
            "both yank bars: {marks:?}"
        );
        assert!(
            marks.iter().filter(|m| m.ends_with("dot")).count() >= 7,
            "every git status has a dot: {marks:?}"
        );
        // Every entry says something, and says it once.
        let mut seen = std::collections::HashSet::new();
        for entry in LEGEND {
            assert!(seen.insert(entry.mark), "{} appears twice", entry.mark);
            assert!(!entry.meaning.is_empty(), "{} explains nothing", entry.mark);
        }
        // …and the size column's two marks are quoted from the formatter
        // rather than paraphrased: a legend that spells `~ 4.2 MB` while the
        // column draws `~4.2 MB` is teaching a mark that does not exist.
        let bytes = 4 * 1024 * 1024 + 205 * 1024;
        let running = crate::format::folder_size_text(
            Some(crate::folders::Size {
                bytes,
                settled: false,
            }),
            None,
        )
        .expect("a size formats");
        assert!(marks.contains(&running.as_str()), "{running}: {marks:?}");
        let counted = crate::format::folder_size_text(
            None,
            Some(df_core::du::ChildCount {
                entries: 12,
                capped: false,
            }),
        )
        .expect("a count formats");
        assert!(marks.contains(&counted.as_str()), "{counted}: {marks:?}");

        // Every mark that names a drawn thing carries the thing itself, so the
        // sheet is readable in a monochrome screenshot of it.
        for entry in LEGEND {
            if entry.mark.ends_with("dot") {
                assert!(
                    matches!(entry.swatch, Swatch::Dot(_)),
                    "{} has no dot to draw",
                    entry.mark
                );
            }
            if entry.mark.contains("bar") {
                assert!(
                    matches!(entry.swatch, Swatch::Bar(_)),
                    "{} has no bar to draw",
                    entry.mark
                );
            }
        }
    }

    /// …and it narrows with everything else, so the sheet does not turn into a
    /// wall of legend the moment you filter the bindings away.
    #[test]
    fn the_legend_answers_the_filter_too() {
        let found = lines(&sample(), "ignoring");
        assert_eq!(found[0], HelpLine::Group("Marks"), "{found:?}");
        assert!(found.iter().all(|l| !l.selectable()), "{found:?}");

        // A query that matches neither takes the heading with it.
        assert!(lines(&sample(), "nothing at all").is_empty());
    }

    /// The filter reads the keys, the description and the command id.
    #[test]
    fn the_filter_matches_all_three_columns() {
        let rows = sample();
        let only = |query: &str| -> Vec<String> {
            lines(&rows, query)
                .into_iter()
                .filter_map(|l| match l {
                    HelpLine::Row(r) => Some(r.id),
                    HelpLine::Group(_) | HelpLine::Legend(_) => None,
                })
                .collect()
        };
        assert_eq!(only("sort"), vec!["sort-mtime"], "by id");
        assert_eq!(only("modified"), vec!["sort-mtime"], "by description");
        assert_eq!(only("ctrl"), vec!["command-palette"], "by keys");
        assert!(only("nothing at all").is_empty());
    }

    /// Smart case, exactly as in the file listing: a lowercase query matches
    /// anything, a capital means the capital.
    #[test]
    fn the_filter_is_smart_case() {
        let rows = sample();
        assert_eq!(lines(&rows, "quit").len(), 2, "heading + row");
        assert_eq!(lines(&rows, "Quit").len(), 2, "the description shouts too");
        assert!(lines(&rows, "QUIT").is_empty());
    }

    /// A heading over nothing is a claim there is something there.
    #[test]
    fn a_group_with_no_matches_takes_its_heading_with_it() {
        let lines = lines(&sample(), "palette");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], HelpLine::Group("Global"));
    }

    /// The cursor lands on bindings and steps over the headings — and over the
    /// legend, which has nothing to press.
    #[test]
    fn the_cursor_skips_the_headings() {
        let lines = lines(&sample(), "");
        let mut help = Help::default();
        help.reset(&lines);
        assert_eq!(help.cursor, 1, "the first binding, not the heading");
        help.move_cursor(&lines, 1);
        assert_eq!(help.cursor, 2);
        help.move_cursor(&lines, 1);
        assert_eq!(help.cursor, 3);
        // Over the "Global" heading at 4, onto the row at 5.
        help.move_cursor(&lines, 1);
        assert_eq!(help.cursor, 5);
        help.move_cursor(&lines, 1);
        assert_eq!(help.cursor, 5, "and it stops at the bottom");
        help.move_cursor(&lines, -10);
        assert_eq!(help.cursor, 1, "…and at the top");
    }

    /// `Home` and `End` are a saturating step, not a counted one: the caller
    /// passes the two ends of `isize` and lands on the two ends of the sheet.
    /// The step used to be a plain `+`, which overflowed on exactly that.
    #[test]
    fn the_ends_of_the_sheet_are_one_step_away() {
        let lines = lines(&sample(), "");
        let last = lines
            .iter()
            .rposition(HelpLine::selectable)
            .expect("the sample has rows");
        let mut help = Help::default();
        help.reset(&lines);
        help.move_cursor(&lines, isize::MAX);
        assert_eq!(help.cursor, last, "End is the last binding");
        help.move_cursor(&lines, isize::MIN);
        assert_eq!(help.cursor, 1, "…and Home is the first, over its heading");
        // A page is an ordinary step, and it stops at the ends like any other.
        help.move_cursor(&lines, 2);
        assert_eq!(help.cursor, 3);
        help.move_cursor(&lines, 40);
        assert_eq!(help.cursor, last);
    }

    /// An empty sheet — every binding filtered away — must not leave the cursor
    /// pointing at a line that is not there.
    #[test]
    fn an_empty_sheet_parks_the_cursor() {
        let mut help = Help::default();
        help.reset(&[]);
        help.move_cursor(&[], 1);
        assert_eq!(help.cursor, 0);
    }

    /// The sheet's bar lingers from the frame its lines moved — under the
    /// wheel, or under a cursor a key carried past the page — and not for the
    /// sheet opening, narrowing, or a window made shorter turning its page.
    #[test]
    fn the_sheet_lingers_from_a_scroll_and_not_from_a_new_page() {
        use std::time::Duration;
        let rows: Vec<HelpRow> = (0..60)
            .map(|n| row(Context::Files, "x", &format!("Thing {n}"), "thing"))
            .collect();
        let lines = lines(&rows, "");
        let (count, page, scrolloff) = (lines.len(), 10, 3);
        let at = Instant::now();
        let mut help = Help::default();
        help.reset(&lines);
        help.settle(count, page, scrolloff, at);
        assert_eq!(help.scrolled_at(), None, "opening is not a scroll");

        // A notch down is fifty points up the page, and a line twenty.
        let t1 = at + Duration::from_millis(16);
        assert!(help.wheel(-50.0, count, page, t1));
        assert_eq!(help.first, 2);
        assert_eq!(help.scrolled_at(), Some(t1));
        help.settle(count, page, scrolloff, t1 + Duration::from_secs(1));
        assert_eq!(help.first, 2, "the scrolloff rule took the view back");
        assert_eq!(help.scrolled_at(), Some(t1), "standing still stamped");

        let t2 = t1 + Duration::from_secs(5);
        help.move_cursor(&lines, 20);
        help.settle(count, page, scrolloff, t2);
        assert!(help.first > 2, "the cursor left the page");
        assert_eq!(help.scrolled_at(), Some(t2));

        let t3 = t2 + Duration::from_secs(5);
        let before = help.first;
        help.settle(count, 4, scrolloff, t3);
        assert_ne!(help.first, before, "a shorter window turned no page");
        assert_eq!(help.scrolled_at(), None, "a resize is not a scroll");

        let t4 = t3 + Duration::from_secs(5);
        assert!(help.scroll_to(30, count, 4, t4));
        assert_eq!(help.scrolled_at(), Some(t4));
        help.reset(&lines);
        help.settle(count, 4, scrolloff, t4 + Duration::from_secs(1));
        assert_eq!(help.scrolled_at(), None, "a narrowed sheet scrolled");
        // Past the last page the setter holds at the last page.
        assert!(help.scroll_to(count * 2, count, 4, t4));
        assert_eq!(help.first, count - 4);

        // A keymap rebuilt under the sheet with fewer lines: the clamp moves
        // the view, and that is no scroll either.
        let t5 = t4 + Duration::from_secs(5);
        assert!(help.scroll_to(0, count, 4, t5));
        assert!(help.scroll_to(count, count, 4, t5));
        assert_eq!(help.scrolled_at(), Some(t5));
        help.lines_changed();
        help.settle(count - 10, 4, scrolloff, t5 + Duration::from_secs(1));
        assert_eq!(help.first, count - 14, "the clamp moved nothing");
        assert_eq!(help.scrolled_at(), None, "a rebuilt keymap scrolled");
    }

    /// The rows really do come from the registry, keys and ids and all.
    #[test]
    fn the_sheet_is_read_out_of_the_registry() {
        let registry = Registry::defaults();
        let rows = all_rows(&registry, &ContextStack::browser(), WhenFlags::NONE);
        // A Mac has Cmd+Q for it as well, on the same row.
        assert!(rows
            .iter()
            .any(|r| r.id == "quit" && r.keys.iter().any(|k| k == "q")));
        assert!(rows
            .iter()
            .any(|r| r.id == "sort-mtime" && r.keys == [", m"]));
        // Most-specific context first: every Files row precedes every Global one.
        let last_files = rows.iter().rposition(|r| r.context == Context::Files);
        let first_global = rows.iter().position(|r| r.context == Context::Global);
        assert!(
            matches!((last_files, first_global), (Some(a), Some(b)) if a < b),
            "{last_files:?} / {first_global:?}"
        );
    }

    /// Two keys for one thing are one row, and the sheet's own keys are at the
    /// end of it, not in front of the ones it was opened for.
    #[test]
    fn a_command_has_one_row_and_the_sheets_own_keys_go_last() {
        let mut stack = ContextStack::browser();
        stack.push(Context::Help);
        let rows = all_rows(&Registry::defaults(), &stack, WhenFlags::NONE);
        assert_eq!(rows[0].context, Context::Files);
        let first_help = rows.iter().position(|r| r.context == Context::Help);
        assert!(first_help.is_some_and(|at| rows[at..].iter().all(|r| r.context == Context::Help)));

        let open: Vec<&HelpRow> = rows.iter().filter(|r| r.id == "open").collect();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].keys.len(), 2, "{:?}", open[0].keys);
        assert!(matches(open[0], &open[0].keys[1]), "found by either key");
    }

    /// The id is there for the row being read, and for a row nothing else
    /// explains.
    #[test]
    fn an_id_shows_where_it_answers_something() {
        let sort = row(Context::Files, ", m", "Sort by modified", "sort-mtime");
        assert!(sort.shows_id(true, ""));
        assert!(!sort.shows_id(false, ""));
        assert!(!sort.shows_id(false, "modified"));
        assert!(sort.shows_id(false, "mtime"));
    }
}
