//! The settings the menus keep: what the left pane shows, and whether typing
//! a letter jumps to a name.
//!
//! Both have a key in `[mgr]` ([`crate::config::MgrConfig::sidebar`],
//! [`crate::config::MgrConfig::type_to_jump`]), and the config stays the
//! owner's to write: a click in a menu is remembered here instead, as a drag
//! on a divider is ([`super::panes`]). A choice made in a menu wins over the
//! config's from then on. One never made is `None`, and the config answers.
//!
//! # The format
//!
//! One line, with only the choices that were made:
//!
//! ```text
//! !choices\tsidebar=parent\ttype_to_jump=1
//! ```

use super::{bool_bytes, push_field, split_field, text, StateStore};
use crate::config::Sidebar;

/// The record key. `!` cannot begin an absolute path, so it cannot collide
/// with a directory's record.
pub const CHOICES_KEY: &str = "!choices";

/// What the menus were last told. `None` is "never said", and the config's
/// answer stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Choices {
    pub sidebar: Option<Sidebar>,
    pub type_to_jump: Option<bool>,
}

impl StateStore {
    pub fn choices(&self) -> Choices {
        self.choices
    }

    pub fn set_choices(&mut self, choices: Choices) {
        if self.choices != choices {
            self.choices = choices;
            self.dirty = true;
        }
    }

    /// The choices' line, for [`StateStore::render`]: none while no choice has
    /// been made.
    pub(super) fn render_choices(&self, out: &mut Vec<u8>) {
        if self.choices == Choices::default() {
            return;
        }
        out.extend_from_slice(CHOICES_KEY.as_bytes());
        if let Some(sidebar) = self.choices.sidebar {
            push_field(out, "sidebar", sidebar.name().as_bytes());
        }
        if let Some(on) = self.choices.type_to_jump {
            push_field(out, "type_to_jump", bool_bytes(on));
        }
        out.push(b'\n');
    }

    /// The `!choices` line, for [`StateStore::parse`]. A field that cannot be
    /// read, or is a newer build's, is let go and the rest of the line stands.
    pub(super) fn parse_choices<'a>(
        &mut self,
        fields: impl Iterator<Item = &'a [u8]>,
        line: usize,
    ) {
        for field in fields {
            let Some((name, value)) = split_field(field) else {
                log::warn!(
                    "state: {}:{line}: malformed choice; skipped",
                    self.path.display()
                );
                continue;
            };
            match name.as_slice() {
                b"sidebar" => self.choices.sidebar = Sidebar::from_name(&text(&value)),
                b"type_to_jump" => {
                    self.choices.type_to_jump = Some(value.as_slice() == b"1".as_slice());
                }
                _ => log::debug!(
                    "state: {}:{line}: unknown choice {}",
                    self.path.display(),
                    text(&name)
                ),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // tests: panicking on setup failure is the point

    use super::*;
    use crate::ops::fixture::TempTree;

    /// Nothing chosen writes nothing; what is chosen comes back; a value from
    /// a newer build is no choice and costs nothing beside it.
    #[test]
    fn a_choice_survives_a_save_and_none_is_no_line() {
        let tree = TempTree::new("state-choices");
        let path = tree.join("state");
        let mut store = StateStore::load_from(&path);
        assert!(!String::from_utf8(store.render())
            .unwrap()
            .contains(CHOICES_KEY));

        store.set_choices(Choices {
            sidebar: Some(Sidebar::Parent),
            type_to_jump: None,
        });
        store.flush().unwrap();
        let back = StateStore::load_from(&path);
        assert_eq!(back.choices(), store.choices());
        assert!(!back.is_dirty());

        std::fs::write(&path, "!choices\tsidebar=ribbon\ttype_to_jump=1\n").unwrap();
        let odd = StateStore::load_from(&path).choices();
        assert_eq!(odd.sidebar, None);
        assert_eq!(odd.type_to_jump, Some(true));
    }
}
