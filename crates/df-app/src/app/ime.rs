//! Input methods: fcitx5 or ibus on Linux, the system's own on macOS and
//! Windows. What lets Chinese, Japanese or Korean be typed into rename, the
//! filter, the palette or a search.
//!
//! winit only talks to an input method while the window has asked for one
//! (`Window::set_ime_allowed`), and it is asked for here only while a text
//! field has the keyboard. In the file list every letter is a command, and an
//! input method there would take them for its own.
//!
//! The asking is egui-winit's. Each frame says where the field with the
//! keyboard and its caret are, or that there is none, in egui's platform
//! output ([`App::ime_request`]), and `handle_platform_output` turns that into
//! `set_ime_allowed` and `set_ime_cursor_area`.
//!
//! What comes back is winit's `Ime` events, handed to [`App::ime`]. A
//! composition is kept here, in the app, and drawn by the field's painter at
//! its caret; it never goes into the field's text. A commit does, whole,
//! through the same door the field already has for composed text and pastes.
//!
//! A key the input method used for itself does not reach the keymap. On
//! Wayland the compositor hands such keys to the input method and not to the
//! window; on X11 winit drops what `XFilterEvent` claims; on macOS it sends no
//! key that `interpretKeyEvents` turned into composition. Windows is the
//! exception: winit delivers those keys as `NamedKey::Process`, and
//! `window_event` skips them ([`crate::keys::used_by_input_method`]).
//!
//! A child of `app` for the reason the other surfaces' glue is: it needs the
//! private fields.

use winit::event::Ime;

use super::{App, Dialog, Typed};
use crate::input::{Composition, Field};
use crate::menu::Menu;

/// The text field that has the keyboard, and where its caret was drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct TextField {
    pub field: Field,
    /// Where its caret was drawn last frame. `None` until its painter has
    /// drawn it.
    pub caret: Option<egui::Rect>,
}

impl App {
    /// Which text field has the keyboard, and where its caret is.
    ///
    /// The one answer to "is something being typed into, and where": the
    /// input method is asked for from it, its commits go where it says, and the
    /// painters draw a composition in the field it names. `None` while the
    /// file list, a card with no field, the help sheet or a menu has the
    /// keyboard.
    ///
    /// Read in [`App::route_chord`]'s order, so it names the surface a key
    /// would go to: the menu above all, then the prompt (the help sheet's
    /// filter is one), then a card — the bulk rename card's fields being the
    /// only ones there with text in them — then the palette and the search
    /// panel, which [`App::overlay_text`] feeds in that order.
    pub(super) fn text_field(&self) -> Option<TextField> {
        let field = if self.menu.as_ref().is_some_and(Menu::live) {
            None
        } else if let Some(prompt) = &self.prompt {
            Some(Field::Prompt(prompt.kind))
        } else if let Some(dialog) = &self.dialog {
            match dialog {
                Dialog::Bulk(bulk) => Some(Field::Bulk(bulk.focus)),
                _ => None,
            }
        } else if self.finder.is_some() {
            Some(Field::Finder)
        } else if self.search.is_some() {
            Some(Field::Search)
        } else {
            None
        }?;
        let caret = self
            .field_caret
            .filter(|(drawn, _)| *drawn == field)
            .map(|(_, caret)| caret);
        Some(TextField { field, caret })
    }

    /// One event from the input method, as winit delivers it.
    ///
    /// A commit is queued with the keys rather than typed now, so it keeps its
    /// place among them: a commit and the `Enter` after it can arrive before
    /// the same frame, and the field has to have the text before `Enter`
    /// submits it. Nothing happens with no field open; the input method is not
    /// asked for then, and an event that comes anyway has nowhere to go.
    pub(super) fn ime(&mut self, event: &Ime) {
        if let Ime::Disabled = event {
            self.composition = None;
            return;
        }
        let Some(field) = self.text_field().map(|field| field.field) else {
            return;
        };
        match event {
            Ime::Enabled | Ime::Disabled => {}
            // An empty composition is the input method saying it has none.
            Ime::Preedit(text, cursor) => {
                self.composition = (!text.is_empty()).then(|| {
                    let composition = Composition {
                        text: text.clone(),
                        cursor: *cursor,
                    };
                    (field, composition)
                });
            }
            Ime::Commit(text) => {
                self.composition = None;
                if !text.is_empty() {
                    self.pending_keys.push(Typed::Commit(text.clone()));
                }
            }
        }
    }

    /// What an input method is composing in `field`, while `field` has the
    /// keyboard.
    pub(super) fn composing(&self, field: Field) -> Option<&Composition> {
        let (owner, composition) = self.composition.as_ref()?;
        let current = self.text_field().map(|text| text.field);
        (*owner == field && current == Some(field)).then_some(composition)
    }

    /// Drop a composition whose field no longer has the keyboard: the field
    /// closed, or a click or a key took the keyboard somewhere else.
    ///
    /// Whether it went because another field has the keyboard now. The input
    /// method is still on then and still holds the composition, and its next
    /// change to it would come up in the new field; [`App::ime_request`] tells
    /// it to drop it. A field that closed needs no telling: no field means the
    /// input method is switched off, which ends the composition anyway.
    pub(super) fn settle_composition(&mut self) -> bool {
        let current = self.text_field().map(|text| text.field);
        let Some((owner, _)) = &self.composition else {
            return false;
        };
        if Some(*owner) == current {
            return false;
        }
        self.composition = None;
        current.is_some()
    }

    /// Already-composed text into the field that has the keyboard, whole:
    /// an input method's commit, or a key's own text of more than one
    /// character. Each field's own door for it, the one a paste goes through.
    pub(super) fn field_text(&mut self, text: &str) {
        let Some(field) = self.text_field() else {
            return;
        };
        match field.field {
            Field::Prompt(_) => self.prompt_text(text),
            Field::Bulk(_) => self.bulk_text(text),
            Field::Finder | Field::Search => self.overlay_composed(text),
        }
    }

    /// What this frame asks of the input method: to be on, beside the caret of
    /// the field with the keyboard, or off. Off too for a field that has not
    /// been drawn yet, since there is nowhere to say its caret is.
    /// `interrupt` asks it to drop what it is composing
    /// ([`App::settle_composition`]).
    ///
    /// The caret goes in `rect` as well as in `cursor_rect`. `rect` is meant
    /// to be the whole field, but egui-winit 0.35 hands `rect`, and only
    /// `rect`, to `set_ime_cursor_area`, and that is where the candidate window
    /// comes up: given the field, it would sit at the field's edge, away from
    /// the text being composed. Nothing else in the program reads either, so
    /// egui-winit stays the only caller of `set_ime_cursor_area`.
    pub(super) fn ime_request(&self, interrupt: bool) -> Option<egui::output::IMEOutput> {
        let caret = self.text_field()?.caret?;
        Some(egui::output::IMEOutput {
            rect: caret,
            cursor_rect: caret,
            should_interrupt_composition: interrupt,
        })
    }
}
