//! The window's half of the print card (`print`, and the `print` opener):
//! putting it up over the files, its keys and its clicks, and the run of
//! print jobs its answer starts.
//!
//! A child of `app` for the reason `permissions` is: it needs the private
//! fields every surface's glue does. The card itself is
//! [`crate::printcard`]; one file's job is `print_file` in `app`, and the
//! printing is [`crate::print`].

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use df_core::keymap::Chord;

use super::{App, Dialog, PrintRun};
use crate::printcard::{Outcome, PrintCard, Target};

impl App {
    /// Put the card up over `files`, which are files and not folders
    /// ([`App::print_paths`] has left those out). Its thread rings the
    /// app's bell as the answers come in.
    pub(super) fn open_print_card(&mut self, files: Vec<PathBuf>) {
        let waker = self.waker.named("print");
        let card = PrintCard::open(
            files,
            crate::remote::is_remote,
            Arc::new(move || waker.wake()),
        );
        self.dialog = Some(Dialog::Print(Box::new(card)));
        self.sync_context();
    }

    /// One keystroke into the card, before the registry sees it. Returns
    /// whether the card took it.
    pub(super) fn print_key(&mut self, chord: Chord, now: Instant) -> bool {
        let Some(Dialog::Print(card)) = &mut self.dialog else {
            return false;
        };
        match card.key(chord) {
            Outcome::Consumed => true,
            Outcome::Ignored => false,
            Outcome::Submit => {
                self.submit_print(now);
                true
            }
        }
    }

    /// A press on one of the card's controls: the button prints, and the
    /// rest are the card's.
    pub(super) fn print_click(&mut self, index: usize, now: Instant) {
        match crate::printcard::target_of(index) {
            Some(Target::Print) => self.submit_print(now),
            Some(target) => {
                if let Some(Dialog::Print(card)) = &mut self.dialog {
                    card.press(target);
                }
            }
            None => {}
        }
    }

    /// `Enter`, and the Print button: the card goes, and its files go to the
    /// printer under its choices, one job each — after a run already going,
    /// when there is one. Nothing while the card cannot print yet; its
    /// footnote says why.
    pub(super) fn submit_print(&mut self, _now: Instant) {
        let Some(Dialog::Print(card)) = &self.dialog else {
            return;
        };
        let Some(request) = card.request() else {
            return;
        };
        let Some(Dialog::Print(card)) = self.dialog.take() else {
            return;
        };
        self.sync_context();
        let turns = card.files.into_iter().map(|file| (file, request.clone()));
        if let Some(run) = &mut self.printing {
            run.rest.extend(turns);
            return;
        }
        let mut rest: VecDeque<(PathBuf, crate::cups::LpRequest)> = turns.collect();
        if let Some((first, request)) = rest.pop_front() {
            let id = self.spawn_print(first, request);
            self.printing = Some(PrintRun { id, rest });
        }
    }
}
