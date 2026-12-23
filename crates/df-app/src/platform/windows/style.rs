//! The system font and the reduced-motion setting, on Windows
//! ([`crate::style`]): Segoe UI from the fonts folder, and Settings ▸
//! Accessibility ▸ Visual effects ▸ Animation effects.

#![allow(unsafe_code)] // one SystemParametersInfoW; the call says why it holds

use std::path::PathBuf;

use windows_sys::Win32::Foundation::BOOL;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
};

use crate::style::{Face, Style};

/// The interface's face on every Windows this program runs on.
const SYSTEM_FONT: &str = r"C:\Windows\Fonts\segoeui.ttf";

pub fn read() -> Style {
    let mut animates: BOOL = 1;
    // SAFETY: the question writes one BOOL, into a live one of ours, and
    // changes nothing (no `SPIF_` flag).
    let answered = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut animates as *mut BOOL).cast(),
            0,
        )
    };
    let path = PathBuf::from(SYSTEM_FONT);
    Style {
        face: path.is_file().then_some(Face { path, index: 0 }),
        reduced_motion: answered != 0 && animates == 0,
    }
}
