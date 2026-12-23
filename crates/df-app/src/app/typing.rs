//! Typing a letter jumps to a name, for the people who expect a file list to
//! do that.
//!
//! Every other file manager goes to `notes.txt` when `n` `o` is typed into its
//! list; this one opens the opener. Both are right for somebody, so it is a
//! setting: off by default, on from the app menu's Find list or `[mgr]
//! type_to_jump`. While it is on the keymap has no bare letters in it at all
//! ([`df_core::keymap::Registry::unbind_letters`]) — the commands keep their
//! `Ctrl` keys, their function keys and their menus — so nothing in the window
//! teaches a letter that would type instead.

use std::time::{Duration, Instant};

use df_core::keymap::Command;

use super::App;

/// How long after the last letter the next one starts a new name.
const PAUSE: Duration = Duration::from_millis(1_000);

/// The name typed so far.
#[derive(Debug, Default)]
pub(super) struct Typeahead {
    text: String,
    at: Option<Instant>,
}

impl Typeahead {
    fn live(&self, now: Instant) -> bool {
        self.at
            .is_some_and(|at| now.saturating_duration_since(at) < PAUSE)
    }
}

/// Which row `typed` goes to: the first at or after `from`, coming round to
/// the top, whose name starts with it. Case is not looked at.
fn jump(names: &[&str], from: usize, typed: &str) -> Option<usize> {
    let typed = typed.to_lowercase();
    let starts = |name: &str| name.to_lowercase().starts_with(&typed);
    let mut first = None;
    for (index, name) in names.iter().enumerate() {
        if starts(name) {
            if index >= from {
                return Some(index);
            }
            first = first.or(Some(index));
        }
    }
    first
}

impl App {
    /// `text` typed into the list. Returns whether it was taken as a name:
    /// only while the setting is on, with the list holding the keyboard and
    /// no chord half pressed.
    ///
    /// A name starts with a letter or a digit; a space and the marks names
    /// have in them join one already under way, and are keys again the moment
    /// it is over. The same letter again and again goes from one name to the
    /// next, as it does everywhere else.
    pub(super) fn type_to_name(&mut self, text: &str, now: Instant) -> bool {
        if !self.mgr.type_to_jump
            || self.prompt.is_some()
            || self.menu.is_some()
            || self.help.is_some()
            || self.overlay_open()
            || self.keys.is_pending()
            || self.walking()
        {
            return false;
        }
        let going = self.typeahead.live(now);
        let part = |c: char| c.is_alphanumeric() || (going && " -_.()+&'".contains(c));
        if text.is_empty() || !text.chars().all(part) {
            return false;
        }
        if !going {
            self.typeahead.text.clear();
        }
        self.typeahead.text.push_str(text);
        self.typeahead.at = Some(now);

        let typed = self.typeahead.text.clone();
        let dir = &self.tab().cwd.dir;
        let names: Vec<&str> = dir.rows().map(|(entry, _)| entry.name.as_str()).collect();
        let here = dir.cursor();
        // A first letter looks past the row the cursor is on, so it always
        // goes somewhere; the ones after it stay on a row that still matches.
        let from = if going { here } else { here + 1 };
        let mut found = jump(&names, from, &typed);
        if found.is_none() {
            let mut letters = typed.chars();
            let first = letters.next();
            if letters.all(|c| Some(c) == first) {
                let letter: String = first.into_iter().collect();
                found = jump(&names, here + 1, &letter);
            }
        }
        match found {
            Some(row) => {
                self.dir().set_cursor(row);
                self.attach_view();
            }
            None => self
                .toasts
                .notice(format!("Nothing here starts with “{typed}”"), now),
        }
        true
    }

    /// The app menu's "Typing jumps to a name".
    pub(super) fn toggle_type_to_jump(&mut self, now: Instant) {
        self.mgr.type_to_jump = !self.mgr.type_to_jump;
        let mut choices = self.state.choices();
        choices.type_to_jump = Some(self.mgr.type_to_jump);
        self.state.set_choices(choices);
        self.state_changed(now);
        self.typeahead = Typeahead::default();
        self.rebuild_keymap();
        let said = if self.mgr.type_to_jump {
            // The way back, since the key that opened the palette may have
            // been one of the letters.
            match self.keymap.binding_label(Command::AppMenu) {
                Some(key) => format!("Typing jumps to a name · {key} for the menu"),
                None => "Typing jumps to a name".to_string(),
            }
        } else {
            "Letters are commands again".to_string()
        };
        self.toasts.notice(said, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_found_from_the_cursor_on_and_round_again() {
        let names = ["Apples", "avocado", "Bread", "butter", "ápice"];
        let at = |from, typed| jump(&names, from, typed);
        assert_eq!(at(0, "a"), Some(0));
        assert_eq!(at(1, "a"), Some(1));
        assert_eq!(at(2, "A"), Some(0), "past the last one, the first");
        assert_eq!(at(0, "bu"), Some(3));
        assert_eq!(at(0, "Á"), Some(4));
        assert_eq!(at(0, "c"), None);
    }
}
