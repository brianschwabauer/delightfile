//! The print card (`print`, and the `print` opener): which printer, how many,
//! which pages, what paper — one setting per row, a Print button at the
//! bottom, and the `×` in the corner.
//!
//! **delightviewer's Print card, drawn in delightfile's colours.** The rows,
//! their order, what each offers and what the card sends are the same as
//! delightviewer's (`dlv-app/src/ui/printdialog.rs`), so printing a PDF from
//! either program is one set of choices with one set of defaults: Actual size
//! first, the driver's paper, duplex and quality, grey on a printer that has
//! nothing else. It replaced the desktop's print dialog (the portal's), which
//! sent the PDF to CUPS as it was and so printed whatever CUPS's PDF code made
//! of it ([`crate::print::draw_pages`] says what that came to).
//!
//! **Its keys.** `↑`/`↓` (and `Tab`) walk the rows and wrap, `←`/`→` move
//! within the focused one, `Space` presses it, `Enter` prints from anywhere
//! and `Esc` closes. Every row is a mouse target as well as a keyboard one,
//! and the `×` is `Esc` as a thing to click; the keys are not written on the
//! card, because the button and the `×` already say what there is to do.
//! Rows that would do nothing are not drawn: no Pages row but for a single PDF
//! of more than one page, no Scale row for pictures alone (a picture always
//! fits its paper), no Colour row on a printer that only has grey, no Duplex
//! row on one that cannot turn the paper over.
//!
//! **The page range** is typed into a field of the card's own, which takes
//! digits, `-`, `,` and spaces. While it has the keyboard `↑`/`↓` leave it
//! for the next row and `Esc` steps back out to its row rather than closing
//! the card: the field is where a typo happens, and losing the whole card to
//! one is the wrong size of undo.
//!
//! **What it knows about printers and files it learns on a thread.** `lpstat`
//! and `lpoptions` are a scheduler round trip each — milliseconds, usually,
//! and seconds when cupsd is waking a USB printer — and a PDF's pages are
//! counted by opening it; so the card opens at once, says it is looking, and
//! fills in when the answers ring the app's bell. A printer's options are
//! asked for once and kept, so cycling back to one is instant.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use df_core::keymap::{Chord, Key, Mods};
use df_core::text::grouped;

use crate::chrome::{self, CARD_PAD, FONT, PAD_X};
use crate::cups::{self, LpRequest, Orientation, Printer, PrinterOption};
use crate::dialog::{self, BUTTON_HEIGHT, ROW};
use crate::hover::{pressed_rect, Hovers};
use crate::ripple::Ripples;
use crate::theme::mix;
use crate::ui::{Control, Painting, ROW_RADIUS};

/// The card's width: delightviewer's.
pub const WIDTH: f32 = 420.0;
/// The label column. Wide enough for "Orientation" with air after it.
const LABEL_W: f32 = 92.0;
/// A row's control, and the gap between two.
const ROW_H: f32 = 26.0;
const ROW_GAP: f32 = 6.0;
/// Between the title and the first row.
const HEADER_GAP: f32 = 12.0;
/// The footnote's band, between the last row and the button: what is wrong
/// with the card or what it is waiting for, on clear air above the button.
/// Held whether or not there is anything to say, so a note arriving moves
/// nothing under the pointer.
const NOTE_H: f32 = 24.0;
/// A cycler's two arrows.
const ARROW_W: f32 = 28.0;
/// The page-range field, and the gap between it and the Pages segments.
const FIELD_W: f32 = 100.0;
const FIELD_GAP: f32 = 8.0;
/// Inside a control's plate, the inset of a segment's fill: the plate's
/// corner less this is the fill's, so the two are concentric.
const INSET: f32 = 2.0;

/// The card's controls, as [`Control::Action`] indices: the button, the
/// field, then each row's arrows and segments ([`target_index`]).
pub const PRINT: usize = 0;
const RANGE: usize = 1;
const FIRST_ROW_CONTROL: usize = 2;
/// Room for a row's targets: two arrows, or up to this many segments.
const ROW_SLOTS: usize = 8;

/// One row of the card — a stop on the vertical walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Printer,
    Copies,
    Pages,
    Paper,
    Orientation,
    Scale,
    Colour,
    Duplex,
    Quality,
    Print,
}

const STOPS: [Stop; 10] = [
    Stop::Printer,
    Stop::Copies,
    Stop::Pages,
    Stop::Paper,
    Stop::Orientation,
    Stop::Scale,
    Stop::Colour,
    Stop::Duplex,
    Stop::Quality,
    Stop::Print,
];

impl Stop {
    fn label(self) -> &'static str {
        match self {
            Stop::Printer => "Printer",
            Stop::Copies => "Copies",
            Stop::Pages => "Pages",
            Stop::Paper => "Paper",
            Stop::Orientation => "Orientation",
            Stop::Scale => "Scale",
            Stop::Colour => "Colour",
            Stop::Duplex => "Duplex",
            Stop::Quality => "Quality",
            Stop::Print => "Print",
        }
    }

    /// A cycler steps through a list too long to lay out — every printer,
    /// every paper size, ninety-nine copies. Everything else is segments.
    fn cycles(self) -> bool {
        matches!(self, Stop::Printer | Stop::Copies | Stop::Paper)
    }
}

/// Which pages of the PDF. delightviewer's card has a third, "This page",
/// which is the page on screen; a file manager has no page on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pages {
    All,
    Range,
}

const PAGES: [Pages; 2] = [Pages::All, Pages::Range];
const ORIENTATIONS: [Orientation; 3] = [
    Orientation::Auto,
    Orientation::Portrait,
    Orientation::Landscape,
];
/// The PPD's duplex values, in the order the segments show them, and what a
/// person calls each one.
const DUPLEX: [(&str, &str); 3] = [
    ("None", "Off"),
    ("DuplexNoTumble", "Long edge"),
    ("DuplexTumble", "Short edge"),
];

/// What the pointer is over. Finer than [`Stop`]: a press has to know which
/// arrow or which segment it landed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// One of a cycler's arrows, and which way it steps.
    Step(Stop, i32),
    /// One segment of a row.
    Seg(Stop, usize),
    /// The page-range field.
    Range,
    Print,
}

impl Target {
    pub fn stop(self) -> Stop {
        match self {
            Target::Step(stop, _) | Target::Seg(stop, _) => stop,
            Target::Range => Stop::Pages,
            Target::Print => Stop::Print,
        }
    }
}

/// The [`Control::Action`] index of `target`.
pub fn target_index(target: Target) -> usize {
    let row = |stop: Stop, slot: usize| {
        let at = STOPS.iter().position(|s| *s == stop).unwrap_or(0);
        FIRST_ROW_CONTROL + at * ROW_SLOTS + slot.min(ROW_SLOTS - 1)
    };
    match target {
        Target::Print => PRINT,
        Target::Range => RANGE,
        Target::Step(stop, delta) => row(stop, usize::from(delta > 0)),
        Target::Seg(stop, i) => row(stop, i),
    }
}

/// The target a [`Control::Action`] index names: [`target_index`] backwards.
pub fn target_of(index: usize) -> Option<Target> {
    match index {
        PRINT => Some(Target::Print),
        RANGE => Some(Target::Range),
        index => {
            let at = index.checked_sub(FIRST_ROW_CONTROL)?;
            let stop = *STOPS.get(at / ROW_SLOTS)?;
            let slot = at % ROW_SLOTS;
            Some(match stop.cycles() {
                true => Target::Step(stop, if slot == 0 { -1 } else { 1 }),
                false => Target::Seg(stop, slot),
            })
        }
    }
}

/// What a keystroke asks of the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Handled on the card.
    Consumed,
    /// Not the card's: the registry's, which is where `Enter` and `Esc` are.
    Ignored,
    /// Print.
    Submit,
}

/// What the files are, as the card's thread found them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Files {
    /// The PDF's page count, for a card about one PDF on this machine whose
    /// pages pdfium could count; `None` for anything else.
    pub pages: Option<usize>,
    /// Whether any of them prints as a document rather than as a picture: a
    /// document has a Scale row, and a picture is always fitted to its paper.
    pub documents: bool,
}

/// What the card's thread answers with.
enum Answer {
    Files(Files),
    Printers(Result<Vec<Printer>, String>),
    Options(String, Result<Vec<PrinterOption>, String>),
}

/// The bell the thread rings after each answer, so the card is drawn again.
pub type Bell = Arc<dyn Fn() + Send + Sync>;

/// The card, while it is up.
pub struct PrintCard {
    /// What is being printed, in the order asked for.
    pub files: Vec<PathBuf>,
    /// `None` until the thread has looked at them.
    kinds: Option<Files>,
    /// `None` until `lpstat` has answered.
    printers: Option<Result<Vec<Printer>, String>>,
    printer: usize,
    /// Each printer's options once `lpoptions` has answered for it. A printer
    /// whose options could not be read has an empty list here — it can still
    /// print, on its own defaults.
    options: Vec<(String, Vec<PrinterOption>)>,
    /// Printers whose options have been asked for, so a quick `→ ← →` does
    /// not start three threads asking the same question.
    asked: Vec<String>,
    /// Printers whose options could not be read, and `lpoptions`' reason, so
    /// the footnote can say the card is printing on that printer's defaults.
    option_errors: Vec<(String, String)>,
    pub focus: Stop,
    pub copies: u32,
    pub pages: Pages,
    pub range: String,
    /// The range field has the keyboard.
    pub typing: bool,
    paper: usize,
    pub orientation: Orientation,
    /// Fit the page to the paper (the Scale row). Off — actual size — to
    /// start with: a document is almost always laid out for its paper
    /// already, and fitting it shrinks every page a little for the printer's
    /// margins.
    pub fit: bool,
    colour: bool,
    duplex: usize,
    quality: usize,
    tx: Sender<Answer>,
    rx: Receiver<Answer>,
    bell: Bell,
}

impl PrintCard {
    /// Put the card up over `files` and start asking: what the files are,
    /// then the printers, then the options of the one the card opens on.
    /// Every answer comes back on the channel, and `bell` is rung after each.
    /// `is_remote` says which files are on a server, which the thread does
    /// not open: they are downloaded only when they are printed.
    pub fn open(
        files: Vec<PathBuf>,
        is_remote: fn(&std::path::Path) -> bool,
        bell: Bell,
    ) -> PrintCard {
        let card = PrintCard::waiting(files, bell);
        let (tx, bell) = (card.tx.clone(), Arc::clone(&card.bell));
        let files = card.files.clone();
        std::thread::spawn(move || {
            let local: Vec<&PathBuf> = files.iter().filter(|f| !is_remote(f)).collect();
            let pages = match (files.as_slice(), local.as_slice()) {
                ([_], [one]) if crate::print::is_pdf(one) => crate::print::page_count(one),
                _ => None,
            };
            let documents =
                local.len() < files.len() || local.iter().any(|f| !crate::print::is_picture(f));
            if tx.send(Answer::Files(Files { pages, documents })).is_err() {
                return;
            }
            bell();
            let printers = cups::list_printers();
            let first = printers
                .as_ref()
                .ok()
                .and_then(|list| starting_printer(list))
                .map(|p| p.name.clone());
            if tx.send(Answer::Printers(printers)).is_err() {
                return;
            }
            bell();
            if let Some(name) = first {
                let options = cups::printer_options(&name);
                if tx.send(Answer::Options(name, options)).is_ok() {
                    bell();
                }
            }
        });
        card
    }

    /// The card with nothing asked yet: [`PrintCard::open`] without the
    /// thread, which the tests answer for.
    fn waiting(files: Vec<PathBuf>, bell: Bell) -> PrintCard {
        let (tx, rx) = mpsc::channel();
        PrintCard {
            files,
            kinds: None,
            printers: None,
            printer: 0,
            options: Vec::new(),
            asked: Vec::new(),
            option_errors: Vec::new(),
            focus: Stop::Printer,
            copies: 1,
            pages: Pages::All,
            range: String::new(),
            typing: false,
            paper: 0,
            orientation: Orientation::Auto,
            fit: false,
            colour: true,
            duplex: 0,
            quality: 0,
            tx,
            rx,
            bell,
        }
    }

    /// A card over `files` answered as this machine's brother answers —
    /// a document, one grey laser with a duplexer — and ready to print, for
    /// the app's tests, which must not depend on the printers of the machine
    /// they run on.
    #[cfg(test)]
    pub fn answered(files: Vec<PathBuf>) -> PrintCard {
        let mut card = PrintCard::waiting(files, Arc::new(|| {}));
        let _ = card.tx.send(Answer::Files(Files {
            pages: None,
            documents: true,
        }));
        let _ = card.tx.send(Answer::Printers(Ok(cups::parse_lpstat(
            "printer brother is idle.  enabled since x\n",
        ))));
        let _ = card.tx.send(Answer::Options(
            "brother".into(),
            Ok(cups::parse_lpoptions(
                "PageSize/Media Size: A4 *Letter\nColorModel/Output Mode: *Gray\nDuplex/Duplex: *None DuplexNoTumble\n",
            )),
        ));
        card.poll();
        card
    }

    /// The line beside "Print": the file's name, or how many there are.
    pub fn subtitle(&self) -> String {
        match self.files.as_slice() {
            [one] => one
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| one.to_string_lossy().into_owned()),
            many => format!("{} files", grouped(many.len() as u64)),
        }
    }

    /// Take in whatever the thread has answered. `true` when something
    /// changed, which is what tells the app it has a frame to draw.
    pub fn poll(&mut self) -> bool {
        let mut got = false;
        while let Ok(answer) = self.rx.try_recv() {
            got = true;
            match answer {
                Answer::Files(files) => self.kinds = Some(files),
                Answer::Printers(list) => {
                    match &list {
                        Ok(printers) => {
                            let start = starting_printer(printers);
                            self.printer = start
                                .and_then(|p| printers.iter().position(|q| q.name == p.name))
                                .unwrap_or(0);
                            // The thread that found it is already asking.
                            if let Some(p) = start {
                                self.asked.push(p.name.clone());
                            }
                        }
                        Err(e) => log::warn!("print: {e}"),
                    }
                    self.printers = Some(list);
                }
                Answer::Options(name, options) => {
                    self.option_errors.retain(|(n, _)| *n != name);
                    let options = match options {
                        Ok(options) => options,
                        Err(e) => {
                            log::warn!("print: {name}'s options: {e}");
                            self.option_errors.push((name.clone(), e));
                            Vec::new()
                        }
                    };
                    self.options.retain(|(n, _)| *n != name);
                    self.options.push((name.clone(), options));
                    if self.printer_name() == Some(name.as_str()) {
                        self.apply_defaults();
                    }
                }
            }
        }
        if got {
            self.settle_focus();
        }
        got
    }

    /// The printers, once there are any.
    fn printer_list(&self) -> &[Printer] {
        match &self.printers {
            Some(Ok(list)) => list,
            _ => &[],
        }
    }

    fn current_printer(&self) -> Option<&Printer> {
        self.printer_list().get(self.printer)
    }

    pub fn printer_name(&self) -> Option<&str> {
        self.current_printer().map(|p| p.name.as_str())
    }

    /// The current printer's options, or `None` while they are being asked
    /// for.
    fn current_options(&self) -> Option<&[PrinterOption]> {
        let name = self.printer_name()?;
        self.options
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, o)| o.as_slice())
    }

    fn option(&self, keyword: &str) -> Option<&PrinterOption> {
        self.current_options()?
            .iter()
            .find(|o| o.keyword == keyword)
    }

    fn values(&self, keyword: &str) -> &[String] {
        self.option(keyword)
            .map(|o| o.values.as_slice())
            .unwrap_or(&[])
    }

    fn paper_values(&self) -> &[String] {
        self.values("PageSize")
    }

    fn quality_values(&self) -> &[String] {
        self.values("cupsPrintQuality")
    }

    /// The PDF's page count, once it has been counted.
    fn page_count(&self) -> Option<usize> {
        self.kinds.and_then(|k| k.pages)
    }

    /// The `ColorModel` values for grey and for colour — `None` unless the
    /// printer has both, because one of them alone is not a choice.
    fn colour_values(&self) -> Option<(String, String)> {
        let o = self.option("ColorModel")?;
        let grey = o
            .values
            .iter()
            .find(|v| *v == "Gray")
            .or_else(|| o.values.iter().find(|v| is_grey(v)))?;
        let colour = o
            .default_value()
            .filter(|v| !is_grey(v))
            .or_else(|| o.values.iter().find(|v| !is_grey(v)).map(String::as_str))?;
        Some((grey.clone(), colour.to_string()))
    }

    /// The duplex segments this printer can actually do, as `(value, label)`.
    fn duplex_choices(&self) -> Vec<(&'static str, &'static str)> {
        let Some(o) = self.option("Duplex") else {
            return Vec::new();
        };
        DUPLEX
            .iter()
            .copied()
            .filter(|(v, _)| o.values.iter().any(|x| x == v))
            .collect()
    }

    /// Paper, colour, duplex and quality back to what *this* printer's driver
    /// starred: a paper size picked for one printer is an index into another
    /// printer's list.
    fn apply_defaults(&mut self) {
        self.paper = self.option("PageSize").map(|o| o.default).unwrap_or(0);
        self.quality = self
            .option("cupsPrintQuality")
            .map(|o| o.default)
            .unwrap_or(0);
        self.colour = self
            .option("ColorModel")
            .and_then(PrinterOption::default_value)
            .is_none_or(|v| !is_grey(v));
        let starred = self
            .option("Duplex")
            .and_then(PrinterOption::default_value)
            .map(str::to_string);
        self.duplex = self
            .duplex_choices()
            .iter()
            .position(|(v, _)| Some(*v) == starred.as_deref())
            .unwrap_or(0);
    }

    /// The rows the card has right now, Print last. Empty until there is a
    /// printer to print on and the files have been looked at.
    pub fn stops(&self) -> Vec<Stop> {
        let Some(kinds) = self.kinds else {
            return Vec::new();
        };
        if self.printer_list().is_empty() {
            return Vec::new();
        }
        let mut out = vec![Stop::Printer, Stop::Copies];
        if kinds.pages.is_some_and(|n| n > 1) {
            out.push(Stop::Pages);
        }
        if self.paper_values().len() > 1 {
            out.push(Stop::Paper);
        }
        out.push(Stop::Orientation);
        if kinds.documents {
            out.push(Stop::Scale);
        }
        if self.colour_values().is_some() {
            out.push(Stop::Colour);
        }
        if self.duplex_choices().len() > 1 {
            out.push(Stop::Duplex);
        }
        if self.quality_values().len() > 1 {
            out.push(Stop::Quality);
        }
        out.push(Stop::Print);
        out
    }

    /// `↑`/`↓` — one row, wrapping at both ends. Leaving the Pages row
    /// leaves its field too.
    pub fn step_focus(&mut self, delta: i32) {
        let stops = self.stops();
        if stops.is_empty() {
            return;
        }
        let here = stops.iter().position(|s| *s == self.focus).unwrap_or(0);
        self.focus = stops[(here as i32 + delta).rem_euclid(stops.len() as i32) as usize];
        self.typing = false;
    }

    /// Keep the focus on a row that still exists — the printer-specific rows
    /// come and go with the printer.
    fn settle_focus(&mut self) {
        let stops = self.stops();
        if !stops.is_empty() && !stops.contains(&self.focus) {
            self.focus = stops[0];
        }
    }

    /// `←`/`→` — move within the focused row. Lists wrap; the copy count
    /// stops at its ends. On the Pages row `→` from Range goes *into* the
    /// field, and arriving on Range does the same: choosing a range and
    /// typing it are one act.
    pub fn step_value(&mut self, delta: i32) {
        let wrap = |i: usize, n: usize| (i as i32 + delta).rem_euclid(n.max(1) as i32) as usize;
        match self.focus {
            Stop::Printer => self.step_printer(delta),
            Stop::Copies => self.copies = (self.copies as i32 + delta).clamp(1, 99) as u32,
            Stop::Pages => {
                if self.pages == Pages::Range && delta > 0 {
                    self.typing = true;
                    return;
                }
                let at = PAGES.iter().position(|p| *p == self.pages).unwrap_or(0);
                self.set_pages(PAGES[wrap(at, PAGES.len())]);
            }
            Stop::Paper => self.paper = wrap(self.paper, self.paper_values().len()),
            Stop::Orientation => {
                let at = ORIENTATIONS
                    .iter()
                    .position(|o| *o == self.orientation)
                    .unwrap_or(0);
                self.orientation = ORIENTATIONS[wrap(at, ORIENTATIONS.len())];
            }
            Stop::Scale => self.fit = !self.fit,
            Stop::Colour => self.colour = !self.colour,
            Stop::Duplex => self.duplex = wrap(self.duplex, self.duplex_choices().len()),
            Stop::Quality => self.quality = wrap(self.quality, self.quality_values().len()),
            Stop::Print => {}
        }
    }

    fn set_pages(&mut self, pages: Pages) {
        self.pages = pages;
        self.typing = pages == Pages::Range;
    }

    fn step_printer(&mut self, delta: i32) {
        let n = self.printer_list().len();
        if n < 2 {
            return;
        }
        self.printer = (self.printer as i32 + delta).rem_euclid(n as i32) as usize;
        let Some(name) = self.printer_name().map(str::to_string) else {
            return;
        };
        if self.options.iter().any(|(n, _)| *n == name) {
            self.apply_defaults();
        } else if !self.asked.contains(&name) {
            self.asked.push(name.clone());
            let (tx, bell) = (self.tx.clone(), Arc::clone(&self.bell));
            std::thread::spawn(move || {
                let options = cups::printer_options(&name);
                if tx.send(Answer::Options(name, options)).is_ok() {
                    bell();
                }
            });
        }
        self.settle_focus();
    }

    /// Can this arrow move anything? A dead arrow neither lights nor answers.
    fn can_step(&self, stop: Stop, delta: i32) -> bool {
        match stop {
            Stop::Printer => self.printer_list().len() > 1,
            Stop::Copies => match delta < 0 {
                true => self.copies > 1,
                false => self.copies < 99,
            },
            Stop::Paper => self.paper_values().len() > 1,
            _ => false,
        }
    }

    /// A press on the card: focus its row, then do what the target says. A
    /// row of alternatives is one decision, so a segment acts on the press;
    /// the button is the app's to run.
    pub fn press(&mut self, target: Target) {
        self.focus = target.stop();
        self.typing = false;
        match target {
            Target::Step(stop, delta) => {
                if self.can_step(stop, delta) {
                    self.step_value(delta);
                }
            }
            Target::Seg(Stop::Pages, i) => self.set_pages(PAGES[i.min(PAGES.len() - 1)]),
            Target::Seg(Stop::Orientation, i) => {
                self.orientation = ORIENTATIONS[i.min(ORIENTATIONS.len() - 1)]
            }
            Target::Seg(Stop::Scale, i) => self.fit = i == 0,
            Target::Seg(Stop::Colour, i) => self.colour = i == 0,
            Target::Seg(Stop::Duplex, i) => self.duplex = i,
            Target::Seg(Stop::Quality, i) => self.quality = i,
            Target::Seg(..) | Target::Print => {}
            Target::Range => self.typing = true,
        }
    }

    // ── Keys ────────────────────────────────────────────────────────────────

    /// One keystroke. The arrows, `Tab`, `Space` and the field's characters
    /// are the card's; `Enter` and `Esc` are the registry's, so the `×` and
    /// the button run what the keys run — except `Esc` in the field, which
    /// steps back out to its row. Any other plain character is swallowed: a
    /// letter here means nothing, and must not reach a table where it does.
    pub fn key(&mut self, chord: Chord) -> Outcome {
        let plain = chord.mods.is_none();
        if self.typing {
            match chord.key {
                Key::Escape if plain => self.typing = false,
                Key::ArrowDown | Key::Tab if plain => self.step_focus(1),
                Key::ArrowUp if plain => self.step_focus(-1),
                Key::Tab if chord.mods == Mods::SHIFT => self.step_focus(-1),
                Key::Backspace if plain => {
                    self.range.pop();
                }
                Key::Space if plain => self.range.push(' '),
                Key::Char(c) if plain && is_range_char(c) => self.range.push(c),
                Key::Char(_) | Key::ArrowLeft | Key::ArrowRight => {}
                _ => return Outcome::Ignored,
            }
            return Outcome::Consumed;
        }
        match chord.key {
            Key::ArrowDown | Key::Tab if plain => self.step_focus(1),
            Key::ArrowUp if plain => self.step_focus(-1),
            Key::Tab if chord.mods == Mods::SHIFT => self.step_focus(-1),
            Key::ArrowLeft if plain => self.step_value(-1),
            Key::ArrowRight if plain => self.step_value(1),
            Key::Space if plain => match self.focus {
                Stop::Print => return Outcome::Submit,
                _ => self.step_value(1),
            },
            // A page typed on the Pages row starts the range with it.
            Key::Char(c) if plain && self.focus == Stop::Pages && c.is_ascii_digit() => {
                self.set_pages(Pages::Range);
                self.range = c.to_string();
            }
            Key::Char(_) if plain => {}
            _ => return Outcome::Ignored,
        }
        Outcome::Consumed
    }

    /// The segments a row shows.
    fn segments(&self, stop: Stop) -> Vec<String> {
        let owned = |list: &[&str]| list.iter().map(|s| s.to_string()).collect();
        match stop {
            Stop::Pages => owned(&["All", "Range"]),
            Stop::Orientation => owned(&["Auto", "Portrait", "Landscape"]),
            Stop::Scale => owned(&["Fit page", "Actual size"]),
            Stop::Colour => owned(&["Colour", "Greyscale"]),
            Stop::Duplex => self
                .duplex_choices()
                .iter()
                .map(|(_, label)| label.to_string())
                .collect(),
            Stop::Quality => self.quality_values().to_vec(),
            _ => Vec::new(),
        }
    }

    fn selected(&self, stop: Stop) -> usize {
        match stop {
            Stop::Pages => PAGES.iter().position(|p| *p == self.pages).unwrap_or(0),
            Stop::Orientation => ORIENTATIONS
                .iter()
                .position(|o| *o == self.orientation)
                .unwrap_or(0),
            Stop::Scale => usize::from(!self.fit),
            Stop::Colour => usize::from(!self.colour),
            Stop::Duplex => self.duplex,
            Stop::Quality => self.quality,
            _ => 0,
        }
    }

    /// What a cycler shows: the value, and a dim note after it.
    fn cycler_text(&self, stop: Stop) -> (String, Option<String>) {
        match stop {
            Stop::Printer => match self.current_printer() {
                Some(p) => (p.name.clone(), (p.state != "idle").then(|| p.state.clone())),
                None => (String::new(), None),
            },
            Stop::Copies => (self.copies.to_string(), None),
            Stop::Paper => (
                self.paper_values()
                    .get(self.paper)
                    .cloned()
                    .unwrap_or_default(),
                None,
            ),
            _ => (String::new(), None),
        }
    }

    /// What is wrong with the card as it stands, as the footnote says it.
    pub fn error(&self) -> Option<String> {
        let count = self.page_count()?;
        match self.pages {
            Pages::Range if count > 1 => cups::validate_pages(&self.range, count).err(),
            _ => None,
        }
    }

    /// Can `Enter` print? Not before there is a printer and the files have
    /// been looked at, not while its options are on their way — they decide
    /// the paper — and not with a page range that names a page not there.
    pub fn ready(&self) -> bool {
        self.kinds.is_some() && self.current_options().is_some() && self.error().is_none()
    }

    /// The line between the rows and the button, and whether it is a
    /// warning: what is wrong with the card, else what it is still waiting
    /// for — and nothing once it is ready.
    pub fn footnote(&self) -> Option<(String, bool)> {
        if let Some(e) = self.error() {
            return Some((e, true));
        }
        let printer = self.printer_name().unwrap_or("the printer");
        let unread = self.option_errors.iter().any(|(n, _)| n == printer);
        match self.current_options() {
            None => Some((format!("Reading {printer}’s settings…"), false)),
            Some(_) if unread => Some((
                format!("Couldn't read {printer}'s settings — printing on its defaults"),
                false,
            )),
            Some(_) => None,
        }
    }

    /// Whether a document's pages should be drawn in grey: greyscale was
    /// chosen, or the printer's colour modes are all grey ones. A printer
    /// whose options could not be read is drawn for in colour, which every
    /// printer can print.
    fn grey(&self) -> bool {
        if self.colour_values().is_some() {
            return !self.colour;
        }
        self.option("ColorModel")
            .is_some_and(|o| !o.values.is_empty() && o.values.iter().all(|v| is_grey(v)))
    }

    /// What the card says to print with, once it is [`ready`](Self::ready).
    /// The title is the card's; each file's job puts its own name on it.
    pub fn request(&self) -> Option<LpRequest> {
        if !self.ready() {
            return None;
        }
        let printer = self.printer_name()?.to_string();
        let pages = match (self.page_count(), self.pages) {
            (Some(count), Pages::Range) if count > 1 => Some(cups::pages_arg(&self.range)),
            _ => None,
        };
        let duplex = self.duplex_choices();
        let quality = self.quality_values();
        let documents = self.kinds.is_some_and(|k| k.documents);
        Some(LpRequest {
            printer,
            copies: self.copies,
            pages,
            // Sent even when the row is not drawn: one size is still a size,
            // and saying it costs nothing.
            page_size: self.paper_values().get(self.paper).cloned(),
            orientation: self.orientation,
            fit_to_page: !documents || self.fit,
            color_model: self
                .colour_values()
                .map(|(grey, colour)| if self.colour { colour } else { grey }),
            grey: self.grey(),
            duplex: (duplex.len() > 1)
                .then(|| duplex.get(self.duplex).map(|(v, _)| v.to_string()))
                .flatten(),
            quality: (quality.len() > 1)
                .then(|| quality.get(self.quality).cloned())
                .flatten(),
            title: self.subtitle(),
        })
    }
}

/// The printer the card opens on: CUPS's default, else the first one.
fn starting_printer(list: &[Printer]) -> Option<&Printer> {
    list.iter().find(|p| p.is_default).or(list.first())
}

fn is_grey(value: &str) -> bool {
    let v = value.to_ascii_lowercase();
    v.contains("gray") || v.contains("grey")
}

/// What the range field takes: page numbers, ranges and the commas between.
fn is_range_char(c: char) -> bool {
    c.is_ascii_digit() || c == '-' || c == ','
}

// ── Geometry ────────────────────────────────────────────────────────────────

/// Where the card's pieces are: one measurement for the hit test and the
/// paint.
#[derive(Debug, Clone, PartialEq)]
pub struct Geometry {
    pub card: egui::Rect,
    /// The title's line, up to a gap short of the `×`.
    pub title: egui::Rect,
    /// The `×` ([`Control::Close`]).
    pub close: egui::Rect,
    /// Each row's control — its label is drawn in the column to its left.
    pub rows: Vec<(Stop, egui::Rect)>,
    /// The page-range field, while Range is chosen.
    pub field: Option<egui::Rect>,
    /// The footnote's band, or on a card with no rows the message's.
    pub note: egui::Rect,
    pub button: Option<egui::Rect>,
    /// Everything a press does something on, and where: worked out with the
    /// card in hand, so the hit test needs only this. A dead arrow and a
    /// button that cannot print are not here — no pointing hand and no hover
    /// for a press that would do nothing, as the key would do nothing.
    pub targets: Vec<(Target, egui::Rect)>,
}

impl Geometry {
    pub fn hit(&self, pos: egui::Pos2) -> Option<Control> {
        self.target(pos)
            .map(|target| Control::Action(target_index(target)))
    }

    fn target(&self, pos: egui::Pos2) -> Option<Target> {
        self.targets
            .iter()
            .find(|(_, rect)| rect.contains(pos))
            .map(|(target, _)| *target)
    }

    pub fn rect_of(&self, control: Control) -> Option<egui::Rect> {
        let Control::Action(index) = control else {
            return (control == Control::Close).then_some(self.close);
        };
        let target = target_of(index)?;
        self.targets
            .iter()
            .find(|(t, _)| *t == target)
            .map(|(_, rect)| *rect)
    }
}

/// Lay the card out: the pad, the title with the `×` at its end,
/// [`HEADER_GAP`], one row per stop, the footnote's band, the button the
/// card's width, the pad. The button is [`CARD_PAD`] in from three sides,
/// so its corner is concentric with the card's.
pub fn geometry(area: egui::Rect, card: &PrintCard) -> Geometry {
    let stops = card.stops();
    let rows: Vec<Stop> = stops
        .iter()
        .copied()
        .filter(|s| *s != Stop::Print)
        .collect();
    let body = match stops.is_empty() {
        true => ROW,
        false => rows.len() as f32 * (ROW_H + ROW_GAP) + NOTE_H + BUTTON_HEIGHT,
    };
    let height = CARD_PAD * 2.0 + ROW + HEADER_GAP + body;
    let rect = dialog::place_card(area, WIDTH, height);
    let left = rect.left() + CARD_PAD;
    let right = rect.right() - CARD_PAD;
    let close = chrome::close_button_rect(rect);
    let title = egui::Rect::from_min_max(
        egui::pos2(left, rect.top() + CARD_PAD),
        egui::pos2(
            (close.left() - crate::ui::GAP).max(left),
            rect.top() + CARD_PAD + ROW,
        ),
    );
    let control_x = left + LABEL_W;
    let control_w = (right - control_x).max(0.0);
    let mut y = title.bottom() + HEADER_GAP;
    let mut out = Vec::with_capacity(rows.len());
    let mut field = None;
    for stop in rows {
        let mut w = control_w;
        if stop == Stop::Pages {
            // The field's slot is held whether or not it is showing, so
            // choosing Range does not slide the segments out from under the
            // pointer that chose it.
            w = (control_w - FIELD_W - FIELD_GAP).max(0.0);
            if card.pages == Pages::Range {
                field = Some(egui::Rect::from_min_size(
                    egui::pos2(control_x + w + FIELD_GAP, y),
                    egui::vec2(FIELD_W, ROW_H),
                ));
            }
        }
        out.push((
            stop,
            egui::Rect::from_min_size(egui::pos2(control_x, y), egui::vec2(w, ROW_H)),
        ));
        y += ROW_H + ROW_GAP;
    }
    let note = egui::Rect::from_min_max(
        egui::pos2(left, y),
        egui::pos2(
            right,
            y + if stops.is_empty() {
                ROW
            } else {
                NOTE_H - ROW_GAP
            },
        ),
    );
    let button = (!stops.is_empty()).then(|| {
        egui::Rect::from_min_max(
            egui::pos2(left, rect.bottom() - CARD_PAD - BUTTON_HEIGHT),
            egui::pos2(right, rect.bottom() - CARD_PAD),
        )
    });
    let mut targets = Vec::new();
    if let Some(button) = button.filter(|_| card.ready()) {
        targets.push((Target::Print, button));
    }
    if let Some(field) = field {
        targets.push((Target::Range, field));
    }
    for (stop, ctrl) in &out {
        if stop.cycles() {
            // The halves, not just the glyphs: the whole plate is the control,
            // and a press a few points wide of an arrow meant that arrow.
            let (left_half, right_half) = (
                egui::Rect::from_min_max(ctrl.min, egui::pos2(ctrl.center().x, ctrl.max.y)),
                egui::Rect::from_min_max(egui::pos2(ctrl.center().x, ctrl.min.y), ctrl.max),
            );
            for (half, delta) in [(left_half, -1), (right_half, 1)] {
                if card.can_step(*stop, delta) {
                    targets.push((Target::Step(*stop, delta), half));
                }
            }
        } else {
            let n = card.segments(*stop).len();
            for (i, cell) in cells(*ctrl, n).into_iter().enumerate() {
                targets.push((Target::Seg(*stop, i), cell));
            }
        }
    }
    Geometry {
        card: rect,
        title,
        close,
        rows: out,
        field,
        note,
        button,
        targets,
    }
}

/// The cells of a segmented row.
fn cells(strip: egui::Rect, n: usize) -> Vec<egui::Rect> {
    let w = strip.width() / n.max(1) as f32;
    (0..n)
        .map(|i| {
            egui::Rect::from_min_size(
                egui::pos2(strip.left() + i as f32 * w, strip.top()),
                egui::vec2(w, strip.height()),
            )
        })
        .collect()
}

/// A cycler's two arrows, left and right.
fn arrows(ctrl: egui::Rect) -> (egui::Rect, egui::Rect) {
    (
        egui::Rect::from_min_size(ctrl.left_top(), egui::vec2(ARROW_W, ctrl.height())),
        egui::Rect::from_min_size(
            egui::pos2(ctrl.right() - ARROW_W, ctrl.top()),
            egui::vec2(ARROW_W, ctrl.height()),
        ),
    )
}

// ── Painting ────────────────────────────────────────────────────────────────

/// Draw the card, over the scrim the app lays for it.
pub fn paint(
    paint: &Painting<'_>,
    card: &PrintCard,
    geometry: &Geometry,
    hovers: &Hovers<Control>,
    ripples: &Ripples<Control>,
) {
    let palette = paint.palette;
    let painter = paint.painter;
    let font = egui::FontId::proportional(FONT);
    chrome::card(paint, geometry.card, 1.0);

    // "Print", and what is being printed after it, dimmed — the file is
    // context, the verb is the card. A long name loses its middle, not its
    // extension.
    let title_font = dialog::title_font();
    let left = geometry.title.left();
    painter.text(
        egui::pos2(left, geometry.title.center().y),
        egui::Align2::LEFT_CENTER,
        "Print",
        title_font.clone(),
        palette.text,
    );
    let name_x = left + chrome::text_width(painter, "Print", title_font) + PAD_X;
    let room = (geometry.title.right() - name_x).max(0.0);
    let name = chrome::elide_middle(painter, &card.subtitle(), font.clone(), room);
    painter.text(
        egui::pos2(name_x, geometry.title.center().y + 0.5),
        egui::Align2::LEFT_CENTER,
        name,
        font.clone(),
        palette.subtext0,
    );
    chrome::close_button(paint, geometry.close, hovers, ripples);

    let Some(button) = geometry.button else {
        let (message, warning) = match &card.printers {
            None if card.kinds.is_none() => ("Looking at the files…".to_string(), false),
            None => ("Looking for printers…".to_string(), false),
            Some(Ok(_)) => ("No printers are set up".to_string(), true),
            Some(Err(e)) => (e.clone(), true),
        };
        note(paint, geometry.note, &message, warning);
        return;
    };

    for (stop, ctrl) in &geometry.rows {
        let focused = card.focus == *stop;
        painter.text(
            egui::pos2(left, ctrl.center().y),
            egui::Align2::LEFT_CENTER,
            stop.label(),
            font.clone(),
            if focused {
                palette.text
            } else {
                palette.subtext0
            },
        );
        if stop.cycles() {
            cycler(paint, *ctrl, card, *stop, focused, hovers, ripples);
        } else {
            // While the field has the keyboard the outline goes to the
            // field: one focus ring on a row, on the thing that is listening.
            segments(
                paint,
                *ctrl,
                card,
                *stop,
                focused && !card.typing,
                hovers,
                ripples,
            );
        }
    }
    if let Some(rect) = geometry.field {
        field(paint, card, rect, hovers);
    }
    if let Some((text, warning)) = card.footnote() {
        note(paint, geometry.note, &text, warning);
    }
    let key = Control::Action(PRINT);
    dialog::button(paint, button, "Print", true, false, key, hovers, ripples);
    if card.focus == Stop::Print {
        // Outside the button: a focus line inside a lit button is one
        // nobody can see.
        painter.rect_stroke(
            pressed_rect(button, hovers.press(key)).expand(2.5),
            ROW_RADIUS + 2,
            egui::Stroke::new(1.5, palette.blue),
            egui::StrokeKind::Outside,
        );
    }
    // Veiled rather than taken away while it cannot print: the button stays
    // where the hand expects it, and the footnote says why.
    if !card.ready() {
        painter.rect_filled(button, ROW_RADIUS, chrome::fade(palette.crust, 0.55));
    }
}

/// The footnote, or the message on a card with no rows yet.
fn note(paint: &Painting<'_>, rect: egui::Rect, text: &str, warning: bool) {
    let palette = paint.palette;
    chrome::truncated_in(
        paint.painter,
        egui::pos2(rect.left(), rect.center().y),
        text,
        if warning {
            crate::theme::ink(palette, palette.peach)
        } else {
            palette.quiet
        },
        rect.width().max(0.0),
        egui::FontId::proportional(FONT - 0.5),
    );
}

/// A control's plate: the field's fill and an outline, blue while it has
/// the keyboard.
fn plate(paint: &Painting<'_>, rect: egui::Rect, focused: bool, hover: f32) {
    let palette = paint.palette;
    paint
        .painter
        .rect_filled(rect, ROW_RADIUS, mix(palette.crust, palette.surface0, 0.5));
    paint.painter.rect_stroke(
        rect,
        ROW_RADIUS,
        egui::Stroke::new(
            if focused { 1.5 } else { 1.0 },
            if focused {
                palette.blue
            } else {
                mix(palette.surface1, palette.surface2, hover)
            },
        ),
        egui::StrokeKind::Inside,
    );
}

/// One target inside a plate: its lift under the pointer, the ripple from
/// where it was pressed, and the fill when it is the chosen one.
fn cell(
    paint: &Painting<'_>,
    rect: egui::Rect,
    key: Control,
    chosen: bool,
    hovers: &Hovers<Control>,
    ripples: &Ripples<Control>,
) -> egui::Rect {
    let palette = paint.palette;
    let hover = hovers.hover(key);
    let rect = pressed_rect(rect.shrink(INSET), hovers.press(key));
    let radius = ROW_RADIUS - INSET as u8;
    if chosen {
        paint.painter.rect_filled(
            rect,
            radius,
            mix(
                mix(palette.crust, palette.blue, 0.24),
                palette.blue,
                hover * 0.08,
            ),
        );
    } else if hover > 0.0 {
        paint
            .painter
            .rect_filled(rect, radius, mix(palette.crust, palette.surface1, hover));
    }
    let inside = paint.painter.with_clip_rect(rect);
    for splash in ripples.splashes(key, paint.now) {
        inside.circle_filled(
            splash.center,
            splash.radius,
            crate::theme::splash(palette, splash.alpha),
        );
    }
    rect
}

/// A segmented picker: one outline round the group, the chosen one filled,
/// a hairline between two neighbours that are not.
fn segments(
    paint: &Painting<'_>,
    strip: egui::Rect,
    card: &PrintCard,
    stop: Stop,
    focused: bool,
    hovers: &Hovers<Control>,
    ripples: &Ripples<Control>,
) {
    let palette = paint.palette;
    let labels = card.segments(stop);
    let selected = card.selected(stop);
    plate(paint, strip, focused, 0.0);
    for (i, rect) in cells(strip, labels.len()).iter().enumerate() {
        let on = i == selected;
        let key = Control::Action(target_index(Target::Seg(stop, i)));
        let lit = cell(paint, *rect, key, on, hovers, ripples);
        // Never beside the filled one, where a divider touching a selection
        // reads as part of it.
        if i > 0 && !on && i != selected + 1 {
            paint.painter.line_segment(
                [
                    egui::pos2(rect.left(), rect.top() + 7.0),
                    egui::pos2(rect.left(), rect.bottom() - 7.0),
                ],
                egui::Stroke::new(1.0, mix(palette.crust, palette.surface1, 0.7)),
            );
        }
        let text = labels.get(i).map(String::as_str).unwrap_or_default();
        chrome::truncated_in(
            paint.painter,
            egui::pos2(
                lit.center().x
                    - chrome::text_width(paint.painter, text, egui::FontId::proportional(FONT))
                        .min(lit.width() - PAD_X)
                        / 2.0,
                lit.center().y,
            ),
            text,
            if on {
                palette.text
            } else {
                mix(palette.subtext0, palette.text, hovers.hover(key))
            },
            (lit.width() - PAD_X).max(0.0),
            egui::FontId::proportional(FONT),
        );
    }
}

/// A cycler: one plate, an arrow at each end, and the value between them.
fn cycler(
    paint: &Painting<'_>,
    ctrl: egui::Rect,
    card: &PrintCard,
    stop: Stop,
    focused: bool,
    hovers: &Hovers<Control>,
    ripples: &Ripples<Control>,
) {
    let palette = paint.palette;
    let painter = paint.painter;
    plate(paint, ctrl, focused, 0.0);
    let (left, right) = arrows(ctrl);
    for (rect, delta) in [(left, -1), (right, 1)] {
        let live = card.can_step(stop, delta);
        let key = Control::Action(target_index(Target::Step(stop, delta)));
        let lit = match live {
            true => cell(paint, rect, key, false, hovers, ripples),
            false => rect.shrink(INSET),
        };
        // A chevron drawn rather than typed, so it sits on the centre line
        // whatever the font thinks a `‹` is.
        let c = lit.center();
        let (dx, dy) = (3.0 * delta as f32, 4.5);
        let ink = match live {
            true => mix(palette.subtext0, palette.text, hovers.hover(key)),
            false => palette.faint,
        };
        painter.line(
            vec![
                egui::pos2(c.x - dx, c.y - dy),
                egui::pos2(c.x + dx, c.y),
                egui::pos2(c.x - dx, c.y + dy),
            ],
            egui::Stroke::new(1.4, ink),
        );
    }
    let (value, aside) = card.cycler_text(stop);
    let font = egui::FontId::proportional(FONT);
    let room = (ctrl.width() - ARROW_W * 2.0).max(0.0);
    let aside = aside.map(|n| format!(" · {n}"));
    let aside_w = aside
        .as_deref()
        .map(|n| chrome::text_width(painter, n, font.clone()))
        .unwrap_or(0.0);
    let value_w = chrome::text_width(painter, &value, font.clone()).min((room - aside_w).max(0.0));
    let x = ctrl.center().x - (value_w + aside_w) / 2.0;
    chrome::truncated_in(
        painter,
        egui::pos2(x, ctrl.center().y),
        &value,
        palette.text,
        (room - aside_w).max(0.0),
        font.clone(),
    );
    if let Some(aside) = aside {
        painter.text(
            egui::pos2(x + value_w, ctrl.center().y),
            egui::Align2::LEFT_CENTER,
            aside,
            font,
            palette.quiet,
        );
    }
}

/// The page-range field: a plate in the pickers' shape, what was typed (or
/// what to type, faint), and a caret while it has the keyboard.
fn field(paint: &Painting<'_>, card: &PrintCard, rect: egui::Rect, hovers: &Hovers<Control>) {
    let palette = paint.palette;
    let painter = paint.painter;
    let hover = hovers.hover(Control::Action(RANGE));
    let bad = card.error().is_some() && !card.range.trim().is_empty() && !card.typing;
    painter.rect_filled(rect, ROW_RADIUS, mix(palette.crust, palette.surface0, 0.5));
    painter.rect_stroke(
        rect,
        ROW_RADIUS,
        egui::Stroke::new(
            if card.typing { 1.5 } else { 1.0 },
            if card.typing {
                palette.blue
            } else if bad {
                crate::theme::ink(palette, palette.peach)
            } else {
                mix(palette.surface1, palette.surface2, hover)
            },
        ),
        egui::StrokeKind::Inside,
    );
    let font = egui::FontId::proportional(FONT);
    let (text, ink) = match card.range.is_empty() {
        true => ("1-3,5", palette.faint),
        false => (card.range.as_str(), palette.text),
    };
    let galley = painter.layout_no_wrap(text.to_string(), font, ink);
    let at = egui::pos2(rect.left() + PAD_X, rect.center().y - galley.size().y / 2.0);
    let typed_w = if card.range.is_empty() {
        0.0
    } else {
        galley.size().x
    };
    painter
        .with_clip_rect(rect.shrink(1.0))
        .galley(at, galley, ink);
    if card.typing {
        let x = (at.x + typed_w + 1.0).min(rect.right() - PAD_X);
        painter.line_segment(
            [
                egui::pos2(x, rect.center().y - 7.0),
                egui::pos2(x, rect.center().y + 7.0),
            ],
            egui::Stroke::new(chrome::CARET_WIDTH, palette.text),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A card whose answers the test gives, rather than this machine's
    /// scheduler: what the card *does* with an answer must not depend on what
    /// printers the machine running the tests happens to have.
    fn card(files: &[&str], kinds: Files) -> PrintCard {
        let card = PrintCard::waiting(
            files
                .iter()
                .map(|f| PathBuf::from("/tmp").join(f))
                .collect(),
            Arc::new(|| {}),
        );
        let _ = card.tx.send(Answer::Files(kinds));
        card
    }

    fn pdf(pages: usize) -> PrintCard {
        card(
            &["packet.pdf"],
            Files {
                pages: Some(pages),
                documents: true,
            },
        )
    }

    fn brother() -> Vec<Printer> {
        cups::parse_lpstat("printer brother is idle.  enabled since Mon 09 Nov 2026 07:34:02 AM CST\nno system default destination\n")
    }

    /// This machine's real `lpoptions -p brother -l`.
    fn brother_options() -> Vec<PrinterOption> {
        cups::parse_lpoptions(
            "PageSize/Media Size: 195x270mm 210x270mm 215x345mm 3x5 A4 A5 A6 B5 B6 Env10 EnvC5 EnvDL EnvMonarch Executive FanFoldGermanLegal ISOB5 Legal *Letter Oficio Custom.WIDTHxHEIGHT\n\
cupsPrintQuality/cupsPrintQuality: Draft *Normal High\n\
ColorModel/Output Mode: *Gray\n\
Duplex/Duplex: *None DuplexNoTumble DuplexTumble\n",
        )
    }

    /// Answer the card the way the thread would.
    fn answer(card: &mut PrintCard, printers: Vec<Printer>, options: Vec<PrinterOption>) {
        let name = printers.first().map(|p| p.name.clone()).unwrap_or_default();
        let _ = card.tx.send(Answer::Printers(Ok(printers)));
        let _ = card.tx.send(Answer::Options(name, Ok(options)));
        assert!(card.poll());
    }

    fn area() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1400.0, 900.0))
    }

    #[test]
    fn nothing_prints_until_cups_has_answered() {
        let mut card = pdf(3);
        assert!(card.poll(), "the files' answer");
        assert!(card.stops().is_empty());
        assert!(!card.ready());
        assert!(card.request().is_none());
        assert!(!card.poll(), "nothing more has arrived");
        answer(&mut card, brother(), brother_options());
        assert!(card.ready());
    }

    /// The brother: a grey-only laser with a duplexer and three qualities. A
    /// three-page PDF gets every row but Colour; a picture gets neither a
    /// page range nor a scale; a one-page PDF has no page to choose.
    #[test]
    fn a_pdf_on_the_brother_has_the_rows_it_needs_and_no_others() {
        let mut card = pdf(3);
        answer(&mut card, brother(), brother_options());
        assert_eq!(
            card.stops(),
            vec![
                Stop::Printer,
                Stop::Copies,
                Stop::Pages,
                Stop::Paper,
                Stop::Orientation,
                Stop::Scale,
                Stop::Duplex,
                Stop::Quality,
                Stop::Print,
            ]
        );
        let pictures = Files {
            pages: None,
            documents: false,
        };
        let mut card = card_of(&["a.jpg", "b.png"], pictures);
        answer(&mut card, brother(), brother_options());
        assert!(!card.stops().contains(&Stop::Pages));
        assert!(!card.stops().contains(&Stop::Scale));
        assert_eq!(card.subtitle(), "2 files");
        let mut card = pdf(1);
        answer(&mut card, brother(), brother_options());
        assert!(!card.stops().contains(&Stop::Pages));
        assert!(card.stops().contains(&Stop::Scale));
    }

    fn card_of(files: &[&str], kinds: Files) -> PrintCard {
        card(files, kinds)
    }

    /// The defaults are the driver's stars, actual size, and grey pages on a
    /// printer with nothing but grey.
    #[test]
    fn the_request_starts_at_actual_size_on_the_drivers_defaults() {
        let mut card = pdf(3);
        answer(&mut card, brother(), brother_options());
        let req = card.request().expect("ready");
        assert_eq!(req.printer, "brother");
        assert_eq!(req.copies, 1);
        assert_eq!(req.pages, None);
        assert_eq!(req.page_size.as_deref(), Some("Letter"));
        assert_eq!(req.orientation, Orientation::Auto);
        assert!(!req.fit_to_page, "actual size");
        assert_eq!(req.color_model, None, "one mode is not a choice");
        assert!(req.grey);
        assert_eq!(req.duplex.as_deref(), Some("None"));
        assert_eq!(req.quality.as_deref(), Some("Normal"));
        assert_eq!(req.title, "packet.pdf");
        assert_eq!(card.footnote(), None, "a ready card says nothing");
    }

    /// A range is typed into the card's own field, checked against the page
    /// count, and sent without its spaces.
    #[test]
    fn a_range_is_typed_validated_and_sent_without_its_spaces() {
        let mut card = pdf(3);
        answer(&mut card, brother(), brother_options());
        card.focus = Stop::Pages;
        assert_eq!(card.key(Chord::plain(Key::ArrowRight)), Outcome::Consumed);
        assert_eq!(card.pages, Pages::Range);
        assert!(card.typing, "choosing a range is starting to type one");
        assert!(card.error().is_some(), "an empty range is not all of them");
        assert!(!card.ready());
        for c in ['1', ',', 'x', '3'] {
            card.key(Chord::plain(Key::Char(c)));
        }
        card.key(Chord::plain(Key::Space));
        assert_eq!(card.range, "1,3 ", "a letter is not a page");
        assert_eq!(card.request().and_then(|r| r.pages).as_deref(), Some("1,3"));
        card.key(Chord::plain(Key::Backspace));
        card.key(Chord::plain(Key::Backspace));
        card.key(Chord::plain(Key::Char('9')));
        assert!(card.error().is_some_and(|e| e.contains("no page 9")));
        assert!(card.footnote().is_some_and(|(_, warning)| warning));
        assert!(card.request().is_none());
        // Esc leaves the field and keeps the card; the registry's Esc closes.
        assert_eq!(card.key(Chord::plain(Key::Escape)), Outcome::Consumed);
        assert!(!card.typing);
        assert_eq!(card.key(Chord::plain(Key::Escape)), Outcome::Ignored);
        assert_eq!(card.key(Chord::plain(Key::Enter)), Outcome::Ignored);
    }

    /// A digit on the Pages row starts a range with it.
    #[test]
    fn a_digit_on_the_pages_row_starts_a_range() {
        let mut card = pdf(5);
        answer(&mut card, brother(), brother_options());
        card.focus = Stop::Pages;
        card.key(Chord::plain(Key::Char('2')));
        assert!(card.typing);
        assert_eq!(card.range, "2");
        assert_eq!(card.request().and_then(|r| r.pages).as_deref(), Some("2"));
        // Elsewhere a letter or a digit is swallowed, not handed on.
        card.key(Chord::plain(Key::ArrowDown));
        assert_eq!(card.key(Chord::plain(Key::Char('d'))), Outcome::Consumed);
    }

    #[test]
    fn the_walk_wraps_and_space_on_the_button_prints() {
        let mut card = pdf(1);
        answer(&mut card, brother(), brother_options());
        assert_eq!(card.focus, Stop::Printer);
        card.key(Chord::plain(Key::ArrowUp));
        assert_eq!(card.focus, Stop::Print);
        assert_eq!(card.key(Chord::plain(Key::Space)), Outcome::Submit);
        card.key(Chord::plain(Key::Tab));
        assert_eq!(card.focus, Stop::Printer);
        card.key(Chord::shift(Key::Tab));
        assert_eq!(card.focus, Stop::Print);
    }

    #[test]
    fn copies_stop_at_their_ends() {
        let mut card = pdf(1);
        answer(&mut card, brother(), brother_options());
        card.focus = Stop::Copies;
        card.step_value(-1);
        assert_eq!(card.copies, 1);
        assert!(
            !card.can_step(Stop::Copies, -1),
            "a dead arrow does not light"
        );
        card.copies = 99;
        card.step_value(1);
        assert_eq!(card.copies, 99);
    }

    /// A colour printer: the row appears, starts on the driver's colour mode,
    /// and greyscale sends `Gray` and draws grey pages.
    #[test]
    fn a_colour_printer_offers_colour_and_greyscale() {
        let mut card = pdf(1);
        let options = cups::parse_lpoptions("ColorModel/Output Mode: Gray *RGB\n");
        answer(&mut card, brother(), options);
        assert!(card.stops().contains(&Stop::Colour));
        let req = card.request().expect("ready");
        assert_eq!(req.color_model.as_deref(), Some("RGB"));
        assert!(!req.grey);
        card.press(Target::Seg(Stop::Colour, 1));
        let req = card.request().expect("ready");
        assert_eq!(req.color_model.as_deref(), Some("Gray"));
        assert!(req.grey);
    }

    /// A printer whose settings could not be read prints on its defaults, in
    /// colour, and the footnote says so.
    #[test]
    fn a_printer_whose_settings_could_not_be_read_prints_on_its_defaults() {
        let mut card = pdf(3);
        let _ = card.tx.send(Answer::Printers(Ok(brother())));
        let _ = card.tx.send(Answer::Options(
            "brother".into(),
            Err("Unable to get PPD file for brother".into()),
        ));
        assert!(card.poll());
        assert!(card.ready());
        let req = card.request().expect("ready");
        assert_eq!(req.page_size, None, "nothing is said for it");
        assert!(!req.grey);
        assert_eq!(
            card.footnote(),
            Some((
                "Couldn't read brother's settings — printing on its defaults".to_string(),
                false
            ))
        );
    }

    /// Every target's control index comes back as the target, and none two
    /// share one.
    #[test]
    fn every_target_has_an_index_of_its_own() {
        let mut targets = vec![Target::Print, Target::Range];
        for stop in STOPS {
            match stop.cycles() {
                true => targets.extend([Target::Step(stop, -1), Target::Step(stop, 1)]),
                false => targets.extend((0..4).map(|i| Target::Seg(stop, i))),
            }
        }
        let mut indices: Vec<usize> = targets.iter().map(|t| target_index(*t)).collect();
        for (target, index) in targets.iter().zip(&indices) {
            assert_eq!(target_of(*index), Some(*target));
        }
        let n = indices.len();
        indices.sort_unstable();
        indices.dedup();
        assert_eq!(indices.len(), n);
    }

    /// The tallest card fits the window, every row is hit where it is drawn,
    /// the button is a target only when it would print, and its corner is
    /// concentric with the card's.
    #[test]
    fn the_hit_test_finds_what_is_drawn() {
        let mut card = pdf(3);
        let options = cups::parse_lpoptions(
            "PageSize/Media Size: Letter *A4\nColorModel/Output Mode: Gray *RGB\nDuplex/Duplex: *None DuplexNoTumble DuplexTumble\ncupsPrintQuality/cupsPrintQuality: Draft *Normal High\n",
        );
        let two = cups::parse_lpstat(
            "printer brother is idle.  enabled since x\nprinter office is idle.  enabled since y\n",
        );
        answer(&mut card, two, options);
        assert_eq!(card.stops().len(), 10, "every row");
        let g = geometry(area(), &card);
        assert!(g.card.height() < 600.0, "{}", g.card.height());
        for (stop, ctrl) in &g.rows {
            assert!(ctrl.height() >= 24.0, "{stop:?}");
            let hit = g.target(ctrl.right_center() - egui::vec2(4.0, 0.0));
            assert_eq!(hit.map(Target::stop), Some(*stop), "{stop:?}");
            let control = g.hit(ctrl.right_center() - egui::vec2(4.0, 0.0));
            assert!(control.and_then(|c| g.rect_of(c)).is_some(), "{stop:?}");
        }
        let button = g.button.expect("a button");
        assert_eq!(g.hit(button.center()), Some(Control::Action(PRINT)));
        assert!((g.card.bottom() - button.bottom() - CARD_PAD).abs() < 0.01);
        assert!((button.left() - g.card.left() - CARD_PAD).abs() < 0.01);
        assert!((g.card.right() - button.right() - CARD_PAD).abs() < 0.01);
        assert!(g.card.contains_rect(g.close));
        // Choosing Range does not move the segments the pointer pressed.
        let pages = |g: &Geometry| {
            g.rows
                .iter()
                .find(|(s, _)| *s == Stop::Pages)
                .map(|(_, r)| *r)
        };
        let before = pages(&g);
        card.press(Target::Seg(Stop::Pages, 1));
        let g = geometry(area(), &card);
        assert_eq!(pages(&g), before);
        let field = g.field.expect("the field shows");
        assert_eq!(g.target(field.center()), Some(Target::Range));
        // An empty range cannot print, so the button is no target.
        assert_eq!(g.hit(button.center()), None);
        assert_eq!(g.hit(g.close.center()), None, "the × is the app's");
    }

    /// The card paints in every state it has, in a window too small for it
    /// as well.
    #[test]
    fn the_card_paints_in_every_state() {
        let looking = pdf(3);
        let mut ready = pdf(3);
        answer(&mut ready, brother(), brother_options());
        let mut typing = pdf(3);
        answer(&mut typing, brother(), brother_options());
        typing.press(Target::Seg(Stop::Pages, 1));
        typing.range = "9".into();
        let mut none = pdf(3);
        let _ = none.tx.send(Answer::Printers(Ok(Vec::new())));
        none.poll();
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(Default::default(), |ui| {
            let palette = crate::theme::Palette::default();
            let theme = df_core::config::Theme::default();
            let paint = Painting {
                tips: None,
                held: None,
                painter: ui.painter(),
                palette: &palette,
                theme: &theme,
                tags: &crate::tags::BUILT_IN,
                nerd: false,
                show_symlink: true,
                now: std::time::Instant::now(),
                focus: None,
            };
            let hovers = Hovers::new();
            let ripples = Ripples::new();
            for card in [&looking, &ready, &typing, &none] {
                let g = geometry(area(), card);
                super::paint(&paint, card, &g, &hovers, &ripples);
                let tiny = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(120.0, 90.0));
                let g = geometry(tiny, card);
                super::paint(&paint, card, &g, &hovers, &ripples);
            }
        });
    }
}
