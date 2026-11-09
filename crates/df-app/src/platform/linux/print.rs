//! Whether this platform prints: yes, through CUPS.
//!
//! The print card ([`crate::printcard`]) asks CUPS's own tools what printers
//! there are and hands each file to `lp` ([`crate::cups`]); nothing here is
//! the desktop's. Printing once went through the desktop portal's print
//! dialog (`org.freedesktop.portal.Print`), which handed CUPS the PDF as it
//! was; it was replaced in November 2026, when the pages of some PDFs came
//! out of CUPS blank (`crate::print::draw_pages` says why).

/// Whether this platform can print at all.
pub const SUPPORTED: bool = true;
