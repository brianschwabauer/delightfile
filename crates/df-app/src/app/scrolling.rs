//! The wheel and the panes' scrollbars ([`crate::scrollbar`]): scrolling a
//! listing, and holding, paging and painting a bar.
//!
//! A child of `app` for the reason the other surfaces' glue is: it needs the
//! private fields.

use std::time::{Duration, Instant};

use df_core::keymap::Command;

use super::{App, Dialog, Floating, Geom, OverlayGeom, Pointer};
use crate::scrollbar::Bar;
use crate::ui::{self, Column, Control};
use crate::{chrome, dialog, history, open, overlay, panel, spot};

impl App {
    /// A wheel roll, routed to the pane it was pointed at.
    pub(super) fn wheel(
        &mut self,
        points: f32,
        at: egui::Pos2,
        layout: &ui::Layout,
        page: usize,
        parent_page: usize,
        now: Instant,
    ) {
        // One "row" of the list pane, which is a row of *tiles* when the
        // directory is a grid — so a wheel roll travels the same distance down
        // the window in both views.
        let rows = crate::mouse::wheel_rows(points, self.pane_step);
        if rows == 0.0 {
            return;
        }
        if layout.in_preview(at) {
            // A text body scrolls by lines with the same coast. Every *picture*
            // takes the wheel as a zoom instead, and that pass runs later in
            // the frame (`App::preview_gesture`) — where the video frame's own
            // size is finally known, which is the one thing this early in the
            // frame cannot answer. `Pane::wheel` declines it either way.
            if !self.preview.is_picture() {
                self.preview.wheel(rows, now);
            }
            return;
        }
        if layout.in_parent(at) && self.shows_places() {
            // Held to its travel where it is laid out.
            self.sidebar.scroll = (self.sidebar.scroll - points).max(0.0);
            return;
        }
        if layout.in_parent(at) {
            if let Some(parent) = &mut self.tabs.active_mut().parent {
                parent.dir.cancel_aim();
                parent.wheel(rows, parent_page, 1, now);
            }
            return;
        }
        // Everywhere else is the list: it is the pane a wheel means when it is
        // not pointed at one of the other two.
        let columns = self.columns;
        // Scrolling moves the view and leaves the cursor — and with it the
        // preview, the counter and any visual run — exactly where it was, so
        // there is nothing to re-apply here (see `Listing::wheel`).
        //
        // It does cancel a *pending* one, though. An aim is a cursor move that
        // has not happened yet, waiting on the row it is about; left standing,
        // the batch that brings the row would move the cursor and drag the view
        // back with it, seconds into a scroll nobody had finished.
        //
        // **Only when the wheel actually moved something.** A wheel at the top
        // of a short listing, or against the end of one, does nothing at all —
        // and cancelling an aim on it threw away a `cursor_to_name` still
        // waiting for its row because of a gesture that had no effect. The aim
        // is cancelled by a scroll, not by the wheel being turned.
        let cwd = &mut self.tabs.active_mut().cwd;
        if cwd.wheel(rows, page, columns, now) {
            cwd.dir.cancel_aim();
        }
    }

    /// `Ctrl`+wheel over the list: a rung of the view-scale ladder per notch,
    /// up for a roll away from the hand. `=` and `-` by the wheel, and through
    /// the door those keys go through, so the tab's own step, the jump into
    /// and out of the grid, the toast and any refusal are theirs.
    ///
    /// `ticks` are DOM-signed, so a roll away from the hand is negative. A
    /// notched wheel reports its notches outright. A touchpad reports travel,
    /// dozens of events to a stroke, so that is gathered in
    /// [`App::scale_wheel`] and spent a notch's worth
    /// ([`crate::mouse::POINTS_PER_LINE`], what the list scrolls for a notch)
    /// at a time — a rung per event would run the whole ladder before the
    /// fingers had got anywhere. A stroke that turns back starts again from
    /// nothing, so the first notch the other way is not spent paying off the
    /// travel before it.
    pub(super) fn wheel_scale(
        &mut self,
        ticks: &[(crate::mouse::WheelUnit, egui::Vec2)],
        page: usize,
        now: Instant,
    ) {
        use crate::mouse::{WheelUnit, POINTS_PER_LINE};
        for (unit, delta) in ticks {
            if delta.y == 0.0 {
                continue;
            }
            if self.scale_wheel * delta.y < 0.0 {
                self.scale_wheel = 0.0;
            }
            self.scale_wheel += match unit {
                WheelUnit::Point => delta.y,
                WheelUnit::Line => delta.y * POINTS_PER_LINE,
                // A screenful means nothing on a ladder of four rungs: a page
                // is a notch.
                WheelUnit::Page => delta.y.signum() * POINTS_PER_LINE,
            };
            let notches = (self.scale_wheel / POINTS_PER_LINE).trunc();
            self.scale_wheel -= notches * POINTS_PER_LINE;
            let command = if notches < 0.0 {
                Command::ViewScaleUp
            } else {
                Command::ViewScaleDown
            };
            for _ in 0..notches.abs() as usize {
                self.run(command, page, now);
            }
        }
    }

    // ── The panes' scrollbars ([`crate::scrollbar`]) ────────────────────────

    /// The listing a pane's scrollbar moves.
    pub(super) fn scroll_listing(&mut self, column: Column) -> Option<&mut crate::tab::Listing> {
        let tab = self.tabs.active_mut();
        match column {
            Column::List => Some(&mut tab.cwd),
            Column::Parent => tab.parent.as_mut(),
        }
    }

    /// One frame of a thumb in the hand: the view goes to the row the thumb's
    /// top now stands for, at once — the hand is holding it, and a slide would
    /// put the rows behind the hand.
    ///
    /// `thumb_top` is the pointer less the offset it took hold at. `visible` and
    /// `columns` are the numbers the bar was drawn from: the pane's page, and
    /// how many entries a row of it holds. Like the wheel, the view detaches
    /// from the cursor, and a pending aim is cancelled only by a scroll that
    /// actually moved something.
    pub(super) fn hold_scrollbar(
        &mut self,
        column: Column,
        pane: egui::Rect,
        visible: usize,
        columns: usize,
        thumb_top: f32,
        now: Instant,
    ) {
        let Some(listing) = self.scroll_listing(column) else {
            return;
        };
        let rows = listing.dir.len().div_ceil(columns.max(1));
        // Where the thumb is along the track does not depend on the row the
        // view is on, only its length does — so any first will do here.
        let Some(bar) = crate::scrollbar::geometry(pane, 0.0, visible as f32, rows as f32) else {
            return;
        };
        let first = bar.first_at(thumb_top).round() as usize;
        if listing.scroll_to(first, visible, columns, Duration::ZERO, now) {
            listing.dir.cancel_aim();
        }
    }

    /// One pane's scrollbar, over its rows. Up for the linger after the view
    /// last moved, and while the pointer is in its band or a hand is on its
    /// thumb — the hover's fade is what takes it away when the pointer leaves
    /// a bar nobody has scrolled lately (`delightful-ui` §3: instant in, eased
    /// out).
    pub(super) fn paint_scrollbar(
        &self,
        paint: &ui::Painting<'_>,
        column: Column,
        bar: Option<crate::scrollbar::Geometry>,
        now: Instant,
    ) {
        let Some(bar) = bar else { return };
        let scrolled_at = match column {
            Column::List => self.tab().cwd.scrolled_at(),
            Column::Parent => self.tab().parent.as_ref().and_then(|p| p.scrolled_at()),
        };
        let lit = self.hovers.hover(Control::Bar(Bar::Pane(column)));
        let held = self.held_bar() == Some(Bar::Pane(column));
        let alpha = crate::scrollbar::visibility(scrolled_at, lit, held, now);
        crate::scrollbar::paint(paint, &bar, alpha, lit, held);
    }

    /// A press on the track, above the thumb (`up`) or below it: a page
    /// that way, over the wheel's glide, detached as the wheel is.
    pub(super) fn page_scrollbar(
        &mut self,
        column: Column,
        up: bool,
        visible: usize,
        columns: usize,
        now: Instant,
    ) {
        let Some(listing) = self.scroll_listing(column) else {
            return;
        };
        let first = listing.first();
        let target = if up {
            first.saturating_sub(visible)
        } else {
            first + visible
        };
        if listing.scroll_to(target, visible, columns, crate::mouse::WHEEL_GLIDE, now) {
            listing.dir.cancel_aim();
        }
    }

    /// The bar a hand is on, while it is on one.
    pub(super) fn held_bar(&self) -> Option<Bar> {
        self.press
            .and_then(|press| press.scrollbar)
            .map(|(bar, _)| bar)
    }

    /// Where `bar` is this frame, from the geometry the frame measured: what
    /// the press on it and the paging from it read.
    pub(super) fn bar_geometry(
        &self,
        bar: Bar,
        geom: &Geom<'_>,
    ) -> Option<crate::scrollbar::Geometry> {
        match bar {
            Bar::Pane(column) => geom.bar(column),
            Bar::Bulk => match geom.overlay {
                Some(OverlayGeom::Bulk(geometry)) => geometry.bar,
                _ => None,
            },
            Bar::Menu => geom.menu.as_ref().and_then(|menu| menu.bar),
            Bar::Submenu => geom.menu.as_ref().and_then(|menu| menu.sub_bar),
            Bar::Card(surface) => self.card_bar(
                surface,
                geom.overlay.as_ref(),
                geom.tray,
                geom.which,
                geom.help,
            ),
        }
    }

    /// Where a card's bar is, from the card's geometry and its list: the
    /// function each card's paint draws its bar from, asked here for the
    /// hand. `help` is the help sheet's card, while it is up.
    pub(super) fn card_bar(
        &self,
        surface: crate::scrollbar::Surface,
        overlay: Option<&OverlayGeom>,
        tray: &crate::tray::Geometry,
        which: Option<&crate::whichkey::Geometry>,
        help: Option<egui::Rect>,
    ) -> Option<crate::scrollbar::Geometry> {
        use crate::scrollbar::Surface;
        match (surface, overlay, &self.dialog) {
            (Surface::Palette, Some(OverlayGeom::Finder(geometry)), _) => {
                overlay::finder_bar(geometry, self.finder.as_ref()?)
            }
            (Surface::Tasks, Some(OverlayGeom::Panel(card, rects, rows, _)), _) => {
                panel::bar(*card, rects, self.panel.as_ref()?, rows.len())
            }
            (Surface::Mounts, Some(OverlayGeom::Mounts(geometry)), _) => {
                crate::mounts::bar(geometry, self.mounts.as_ref()?)
            }
            (Surface::Confirm, Some(OverlayGeom::Confirm(geometry)), Some(Dialog::Confirm(c))) => {
                dialog::names_bar(geometry, c)
            }
            (
                Surface::Conflict,
                Some(OverlayGeom::Conflict(geometry)),
                Some(Dialog::Conflict(conflict)),
            ) => dialog::conflicts_bar(geometry, conflict),
            (Surface::Sync, Some(OverlayGeom::Sync(geometry)), Some(Dialog::Sync(card))) => {
                crate::sync::bar(geometry, card)
            }
            (Surface::Picker, Some(OverlayGeom::Picker(card, rows, _)), _) => {
                open::picker_bar(*card, rows, self.picker.as_ref()?)
            }
            (Surface::Spot, Some(OverlayGeom::Spot(geometry)), _) => {
                spot::bar(geometry, self.spot.as_ref()?)
            }
            (Surface::Search, Some(OverlayGeom::Search(geometry)), _) => {
                overlay::search_bar(geometry, self.search.as_ref()?)
            }
            (Surface::History, Some(OverlayGeom::History(geometry)), _) => {
                history::bar(geometry, self.undo_history.as_ref()?)
            }
            (Surface::Tray, _, _) => crate::tray::bar(tray, self.tray_first, self.clipboard.len()),
            (Surface::Paths, _, _) => self.path_menu.bar(),
            (Surface::WhichKey, _, _) => crate::whichkey::bar(which?),
            (Surface::Help, _, _) => {
                chrome::help_bar(help?, self.help.as_ref()?, self.help_line_count)
            }
            _ => None,
        }
    }

    /// Put the list `bar` scrolls at `first`, in the bar's own units — rows,
    /// or points for a list whose rows are not one height — for a hand on
    /// its thumb or its track, with no slide: the list is where the hand put
    /// it. Not a pane's, whose view slides for a page and is moved by
    /// [`App::hold_scrollbar`] and [`App::page_scrollbar`]. `which` is the
    /// which-key card as the frame laid it out. Returns whether the list
    /// moved, so a card is measured again before anything reads it.
    pub(super) fn scroll_bar_to(
        &mut self,
        bar: Bar,
        first: f32,
        which: Option<&crate::whichkey::Geometry>,
        now: Instant,
    ) -> bool {
        use crate::scrollbar::Surface;
        let row = first.round() as usize;
        match bar {
            Bar::Pane(_) => false,
            Bar::Bulk => match &mut self.dialog {
                Some(Dialog::Bulk(bulk)) => {
                    let before = bulk.first;
                    bulk.scroll_to(row);
                    bulk.first != before
                }
                _ => false,
            },
            Bar::Menu | Bar::Submenu => {
                let area = self.menu_area;
                self.menu
                    .as_mut()
                    .is_some_and(|menu| menu.scroll_to(bar == Bar::Submenu, first, area, now))
            }
            Bar::Card(Surface::Palette) => self
                .finder
                .as_mut()
                .is_some_and(|finder| finder.scroll_to(row, now)),
            Bar::Card(Surface::Tasks) => {
                let rows = self.task_rows().len();
                self.panel
                    .as_mut()
                    .is_some_and(|panel| panel.scroll_to(row, rows, now))
            }
            Bar::Card(Surface::Mounts) => self
                .mounts
                .as_mut()
                .is_some_and(|card| card.scroll_to(first, now)),
            Bar::Card(Surface::Picker) => self
                .picker
                .as_mut()
                .is_some_and(|picker| picker.scroll_to(row, now)),
            Bar::Card(Surface::Spot) => self
                .spot
                .as_mut()
                .is_some_and(|spot| spot.scroll_to(first, now)),
            Bar::Card(Surface::History) => {
                let rows = self.history_len();
                self.undo_history
                    .as_mut()
                    .is_some_and(|card| card.scroll_to(row, rows, now))
            }
            Bar::Card(Surface::Confirm | Surface::Conflict | Surface::Sync) => {
                match &mut self.dialog {
                    Some(Dialog::Confirm(confirm)) => confirm.scroll_to(row, now),
                    Some(Dialog::Conflict(conflict)) => conflict.scroll_to(row, now),
                    Some(Dialog::Sync(card)) => card.scroll_to(row),
                    _ => false,
                }
            }
            // Clamped by the bar it was read off, whose travel ends at the
            // last windowful.
            Bar::Card(Surface::Tray) => {
                let moved = row != self.tray_first;
                self.tray_first = row;
                moved
            }
            Bar::Card(Surface::Paths) => self.path_menu.scroll_to(row),
            Bar::Card(Surface::WhichKey) => {
                let Some(which) = which else { return false };
                let before = self.which.first();
                self.which.scroll_to(row, which);
                self.which.first() != before
            }
            // A page of hits as the frame measured it before the keys, as
            // the page keys read it.
            Bar::Card(Surface::Search) => {
                let page = self.search_rows;
                self.search
                    .as_mut()
                    .is_some_and(|search| search.scroll_to(row, page, now))
            }
            Bar::Card(Surface::Help) => {
                let (lines, page) = (self.help_line_count, self.help_rows);
                self.help
                    .as_mut()
                    .is_some_and(|help| help.scroll_to(row, lines, page, now))
            }
        }
    }

    /// One frame of a card's or a menu's thumb in the hand: the list goes to
    /// the row — or the point — the thumb's top now stands for, at once,
    /// wherever the hand has wandered, on the card or off it. Returns the
    /// bar whose list moved, so the frame measures its card again.
    ///
    /// Asked before the hit test, for the reason a pane's thumb is moved
    /// before its rows are measured: the list follows the hand with no
    /// slide, so the frame that reads the pointer has to draw the rows where
    /// it put them. A pane's thumb and the bulk rename card's are moved where
    /// their rows are measured instead ([`App::hold_scrollbar`],
    /// [`App::bulk_layout`]). `floating` is everything floating as the frame
    /// measured it, the wheel's scroll included.
    pub(super) fn hold_bar(
        &mut self,
        pointer: &Pointer,
        floating: &Floating<'_>,
        now: Instant,
    ) -> Option<Bar> {
        let (true, Some(at), Some((bar, grab))) = (
            pointer.down,
            pointer.at,
            self.press.and_then(|press| press.scrollbar),
        ) else {
            return None;
        };
        let geometry = match bar {
            Bar::Pane(_) | Bar::Bulk => None,
            Bar::Menu => floating.menu.and_then(|menu| menu.bar),
            Bar::Submenu => floating.menu.and_then(|menu| menu.sub_bar),
            Bar::Card(surface) => self.card_bar(
                surface,
                floating.overlay,
                floating.tray,
                floating.which,
                floating.help,
            ),
        }?;
        let first = geometry.first_at(at.y - grab);
        self.scroll_bar_to(bar, first, floating.which, now)
            .then_some(bar)
    }

    /// A hand let go of `bar`: it lingers from now, as after a scroll, rather
    /// than leaving at once because the drag held still before the release.
    pub(super) fn let_go_bar(&mut self, bar: Bar, now: Instant) {
        use crate::scrollbar::Surface;
        match bar {
            Bar::Pane(column) => {
                if let Some(listing) = self.scroll_listing(column) {
                    listing.let_go(now);
                }
            }
            // Its bar is always up while its list is longer than it shows.
            Bar::Bulk => {}
            Bar::Menu | Bar::Submenu => {
                if let Some(menu) = &mut self.menu {
                    menu.let_go(bar == Bar::Submenu, now);
                }
            }
            Bar::Card(Surface::Palette) => {
                if let Some(finder) = &mut self.finder {
                    finder.let_go(now);
                }
            }
            Bar::Card(Surface::Tasks) => {
                if let Some(panel) = &mut self.panel {
                    panel.let_go(now);
                }
            }
            Bar::Card(Surface::Mounts) => {
                if let Some(card) = &mut self.mounts {
                    card.let_go(now);
                }
            }
            Bar::Card(Surface::Picker) => {
                if let Some(picker) = &mut self.picker {
                    picker.let_go(now);
                }
            }
            Bar::Card(Surface::Spot) => {
                if let Some(spot) = &mut self.spot {
                    spot.let_go(now);
                }
            }
            Bar::Card(Surface::History) => {
                if let Some(card) = &mut self.undo_history {
                    card.let_go(now);
                }
            }
            Bar::Card(Surface::Confirm | Surface::Conflict | Surface::Sync) => {
                match &mut self.dialog {
                    Some(Dialog::Confirm(confirm)) => confirm.let_go(now),
                    Some(Dialog::Conflict(conflict)) => conflict.let_go(now),
                    Some(Dialog::Sync(card)) => card.let_go(now),
                    _ => {}
                }
            }
            Bar::Card(Surface::Tray) => self.tray_bar.let_go(now),
            Bar::Card(Surface::Paths) => self.path_menu.let_go(now),
            Bar::Card(Surface::WhichKey) => self.which.let_go(now),
            Bar::Card(Surface::Search) => {
                if let Some(search) = &mut self.search {
                    search.let_go(now);
                }
            }
            Bar::Card(Surface::Help) => {
                if let Some(help) = &mut self.help {
                    help.let_go(now);
                }
            }
        }
    }
}
