//! The sidebar's part of discovering and managing spaces.

use super::Sidebar;
use crate::rail::RailSelection;
use crate::state::Page;
use gpui::Context;

/// What clicking a tile in the rail does.
#[derive(Clone)]
pub(super) enum TileTarget {
    /// Shows a list of rooms next to the rail.
    Rail(RailSelection),
    /// Opens a page in place of the room.
    Page(Page),
}

impl From<RailSelection> for TileTarget {
    fn from(selection: RailSelection) -> Self {
        Self::Rail(selection)
    }
}

impl Sidebar {
    pub(super) fn open_tile(&mut self, target: TileTarget, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| match target {
            TileTarget::Rail(selection) => state.select_rail(selection, cx),
            TileTarget::Page(page) => state.open_page(page, cx),
        });
    }
}
