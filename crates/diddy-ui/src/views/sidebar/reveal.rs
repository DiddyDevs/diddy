//! Keeps the room list's view on what matters: it scrolls to a room that is
//! selected out of sight, and chips over the list point to unread rooms above
//! and below.

use std::ops::Range;

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, ListOffset, Pixels, div, px};

use super::Sidebar;
use crate::components::{focus, h_flex, icon, motion};
use crate::icons::Icon;
use crate::room_list_rows::{self as rows, Hidden};
use crate::theme::{ActiveTheme as _, font_size, fs};

const CHIP_HEIGHT: f32 = 28.;

impl Sidebar {
    /// Runs after each layout of the list. `padding` is what the list has
    /// above its rows and `covered` what lies over its end.
    pub(super) fn after_layout(
        &mut self,
        padding: Pixels,
        covered: Pixels,
        cx: &mut Context<Self>,
    ) {
        if self.list.viewport_bounds().size.height <= px(0.) {
            return;
        }
        let visible = self.visible_rows(padding, covered);
        if std::mem::take(&mut self.reveal)
            && let Some(selected) = self.revealed.as_deref()
            && let Some(ix) =
                rows::row_to_reveal(&self.list_rows, visible.clone(), selected, self.cursor)
        {
            self.scroll_to_row(ix);
            cx.notify();
            return;
        }
        // The list builds every row from its top row on, also those above the
        // view. A list put there by pixels from row 0 (see `sync_list`) gets
        // the first row in view as its top row, at the same place: nothing
        // moves, so there is nothing to draw again.
        let top = self.list.logical_scroll_top().item_ix;
        if let Some(ix) = rows::row_to_start_from(top, &visible, self.to_top.is_some())
            && let Some(row) = self.list.bounds_for_item(ix)
        {
            self.list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: self.list.viewport_bounds().top() - row.top(),
            });
        }
        let out_of_view = rows::unread_out_of_view(&self.list_rows, visible);
        // Only when it changes: drawing again runs this again.
        if out_of_view != self.out_of_view {
            self.out_of_view = out_of_view;
            cx.notify();
        }
    }

    /// The rows of which something shows, as of the last layout.
    fn visible_rows(&self, padding: Pixels, covered: Pixels) -> Range<usize> {
        let view = self.list.viewport_bounds();
        let end = view.bottom() - covered;
        let mut ix = self.list.logical_scroll_top().item_ix;
        let mut first = None;
        // The bounds leave out the padding the rows are drawn below.
        while let Some(row) = self.list.bounds_for_item(ix) {
            if row.top() + padding >= end {
                break;
            }
            if first.is_none() && row.bottom() + padding > view.top() {
                first = Some(ix);
            }
            ix += 1;
        }
        first.unwrap_or(ix)..ix
    }

    /// Puts the row near the top of the view.
    fn scroll_to_row(&self, ix: usize) {
        self.list.scroll_to(ListOffset {
            item_ix: rows::reveal_top(ix),
            offset_in_item: px(0.),
        });
    }

    /// Scrolls as little as it takes to show the row. The list's own way to
    /// do that adds up row heights and takes those it has not measured for
    /// nothing, so it does not get far beyond the view.
    pub(super) fn bring_into_view(&self, ix: usize) {
        let top = self.list.logical_scroll_top().item_ix;
        if ix <= top || (top..=ix).all(|ix| self.list.bounds_for_item(ix).is_some()) {
            self.list.scroll_to_reveal_item(ix);
        } else {
            self.scroll_to_row(ix);
        }
    }

    /// "3 unread conversations" at the top and bottom edge of the list.
    pub(super) fn render_unread_chips(
        &self,
        bottom: Pixels,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let edge = || div().absolute().left_0().right_0().flex().justify_center();
        let above = self.out_of_view.above.map(|hidden| {
            edge().top(px(8.)).child(self.render_unread_chip(
                "unread-above",
                Icon::ArrowTop,
                motion::From::Above,
                hidden,
                cx,
            ))
        });
        let below = self.out_of_view.below.map(|hidden| {
            edge().bottom(bottom).child(self.render_unread_chip(
                "unread-below",
                Icon::ArrowBottom,
                motion::From::Below,
                hidden,
                cx,
            ))
        });
        above
            .into_iter()
            .chain(below)
            .map(IntoElement::into_any_element)
            .collect()
    }

    /// One of the chips; a click scrolls to the nearest of its rooms.
    fn render_unread_chip(
        &self,
        id: &'static str,
        glyph: Icon,
        from: motion::From,
        hidden: Hidden,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (fill, hover, border, text) = if hidden.mention {
            (
                theme.primary,
                theme.primary_hover,
                theme.primary,
                theme.primary_foreground,
            )
        } else {
            // An opaque fill, since rows scroll under it.
            (
                theme.menu,
                theme.menu.blend(theme.ghost_active),
                theme.rim,
                theme.foreground,
            )
        };
        let chip = h_flex()
            .id(id)
            .h(fs(CHIP_HEIGHT))
            .px(px(10.))
            .gap(px(4.))
            .rounded_full()
            .bg(fill)
            .border_1()
            .border_color(border)
            .text_color(text)
            .text_size(fs(font_size::CAPTION))
            .font_weight(FontWeight::MEDIUM)
            .shadow(theme.shadow_1());
        let row = hidden.row;
        let chip = focus::control(chip, theme)
            .cursor_pointer()
            .occlude()
            .hover(move |chip| chip.bg(hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.scroll_to_row(row);
                cx.notify();
            }))
            .child(icon(glyph, px(12.)))
            .child(diddy_i18n::tn!(
                "{{count}} unread conversation",
                "{{count}} unread conversations",
                hidden.rooms
            ));
        motion::appear(h_flex().child(chip), id, motion::CALM, from).into_any_element()
    }
}
