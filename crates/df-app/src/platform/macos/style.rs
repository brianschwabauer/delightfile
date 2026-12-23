//! The system font and the reduced-motion setting, on macOS
//! ([`crate::style`]): San Francisco from the file the system ships it in, and
//! System Settings ▸ Accessibility ▸ Display ▸ Reduce motion.

#![allow(unsafe_code)] // one message to NSWorkspace; the call says why it holds

use std::path::PathBuf;

use objc2::msg_send;
use objc2_app_kit::NSWorkspace;

use crate::style::{Face, Style};

/// San Francisco, a variable font whose default is the regular weight.
const SYSTEM_FONT: &str = "/System/Library/Fonts/SFNS.ttf";

pub fn read() -> Style {
    // SAFETY: the shared workspace is there for the life of the process and
    // may be asked from any thread, and the property (macOS 10.12) takes
    // nothing and gives a BOOL.
    let reduced_motion = unsafe {
        let workspace = NSWorkspace::sharedWorkspace();
        msg_send![&*workspace, accessibilityDisplayShouldReduceMotion]
    };
    let path = PathBuf::from(SYSTEM_FONT);
    Style {
        face: path.is_file().then_some(Face { path, index: 0 }),
        reduced_motion,
    }
}
