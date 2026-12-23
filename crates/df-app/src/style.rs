//! What the desktop says about how a program should look and move: the font its
//! own menus are set in, and whether the person has asked for less motion.
//!
//! Asked once, as the window starts, by the platform's
//! ([`crate::platform::style::read`]) on a thread of its own, because on Linux
//! the answer is a round trip to the portal and a run of `fc-match`, and the
//! window has a surface to make meanwhile. [`Asked::answer`] waits a moment
//! for a slow one and no longer: a window in the bundled face, a quarter of a
//! second late once, is a better start than one that waits on a portal.

use std::path::PathBuf;
use std::time::Duration;

use crossbeam_channel::{bounded, Receiver};

/// How long the first frame waits for the answer, counted from when the window
/// is otherwise ready. The lookup has had the whole of the window's making by
/// then, and in practice is long done.
const WAIT: Duration = Duration::from_millis(150);

/// A face in a font file: a collection holds several.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Face {
    pub path: PathBuf,
    pub index: u32,
}

/// The desktop's answers. The default is a desktop with nothing to say: the
/// bundled face, and motion as designed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Style {
    pub face: Option<Face>,
    pub reduced_motion: bool,
}

/// A question that has gone out.
pub struct Asked(Receiver<Style>);

impl Asked {
    pub fn ask() -> Asked {
        let (tx, rx) = bounded(1);
        let spawned = std::thread::Builder::new()
            .name("df-style".to_string())
            .spawn(move || {
                // Nobody listening any more is a window that has closed.
                let _ = tx.send(crate::platform::style::read());
            });
        if let Err(e) = spawned {
            log::debug!("the desktop was not asked for its font: {e}");
        }
        Asked(rx)
    }

    /// The answer, or the default when it has not come in time.
    pub fn answer(self) -> Style {
        self.0.recv_timeout(WAIT).unwrap_or_else(|_| {
            log::info!("the desktop did not say which font it uses; using the bundled one");
            Style::default()
        })
    }
}
