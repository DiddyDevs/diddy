//! Bringing a row on screen in a list that follows its newest one, like the
//! messages of a room or a thread.

use gpui::{ListOffset, ListState, Pixels, px};

use crate::timeline_model::jump_offset;

/// Scrolls until row `ix` shows. A list that follows its end goes back there
/// each time it is laid out, so it has to stop that first; it goes on
/// following by itself if its end still shows with the row.
pub(in crate::views) fn reveal_row(list: &ListState, ix: usize) {
    list.pause_following_tail();
    list.scroll_to_reveal_item(ix);
}

/// Has the list start at row `ix`, below some rows before it, if there is
/// enough after them to fill the view.
pub(super) fn start_at_row(list: &ListState, ix: usize) {
    list.pause_following_tail();
    list.scroll_to(ListOffset {
        item_ix: jump_offset(ix),
        offset_in_item: px(0.),
    });
}

/// Whether the end of `list` shows, as it was laid out last. Right after
/// [`reveal_row`] it is not known yet: the rows from there on may be too few
/// to fill the view.
pub(in crate::views) fn shows_end(list: &ListState) -> bool {
    list.logical_scroll_top().item_ix >= list.item_count()
}

/// Has `list`, whose end shows, stay at the rows that are on screen: a list that is at its end
/// keeps to it, and rows that are added there would take the view along, unseen ones and all.
/// `below` is left free under its last row. Whether it was at its end.
pub(super) fn hold_at_end(list: &ListState, below: Pixels) -> bool {
    let viewport = list.viewport_bounds().size.height;
    // Before the first layout nothing is on screen.
    if !shows_end(list) || viewport <= px(0.) {
        return false;
    }
    match held_back(list.max_offset_for_scrollbar().y, viewport, below) {
        Some(distance) => list.scroll_by(distance),
        // All of it is on screen.
        None => list.scroll_to(ListOffset::default()),
    }
    true
}

/// How far to scroll from the end of a list to the row at the top of its view, if its rows
/// `overflow` the view: from there the list is anchored at that row.
fn held_back(overflow: Pixels, viewport: Pixels, below: Pixels) -> Option<Pixels> {
    (overflow > px(0.)).then(|| below - viewport)
}

#[cfg(test)]
mod tests {
    use gpui::{FollowMode, ListAlignment};

    use super::*;

    fn at_the_end(rows: usize) -> ListState {
        let list = ListState::new(rows, ListAlignment::Bottom, px(0.));
        list.set_follow_mode(FollowMode::Tail);
        list
    }

    #[test]
    fn a_list_is_held_at_the_rows_on_screen() {
        // A view of 800 px, 90 of them under what floats over the rows.
        assert_eq!(held_back(px(500.), px(800.), px(90.)), Some(px(-710.)));
        assert_eq!(held_back(px(500.), px(800.), px(0.)), Some(px(-800.)));
        // Rows that all fit are on screen from the first one on.
        assert_eq!(held_back(px(0.), px(800.), px(90.)), None);
    }

    #[test]
    fn a_list_without_layout_is_left_alone() {
        let list = at_the_end(10);
        assert!(!hold_at_end(&list, px(0.)));
        assert!(shows_end(&list));
    }

    #[test]
    fn a_row_is_revealed_from_the_end() {
        let list = at_the_end(10);
        assert!(shows_end(&list));
        reveal_row(&list, 3);
        // Else the next layout would go back to the end.
        assert!(!list.is_following_tail());
        assert_eq!(list.logical_scroll_top().item_ix, 3);
        assert!(!shows_end(&list));
    }

    #[test]
    fn a_list_starts_at_a_row_below_the_ones_before_it() {
        let list = at_the_end(10);
        start_at_row(&list, 5);
        assert!(!list.is_following_tail());
        assert_eq!(list.logical_scroll_top().item_ix, jump_offset(5));
        // In the same place after the rows were replaced.
        list.reset(10);
        start_at_row(&list, 5);
        assert_eq!(list.logical_scroll_top().item_ix, jump_offset(5));
    }

    #[test]
    fn a_page_keeps_the_same_scroll_anchor_as_individual_prepends() {
        let single = at_the_end(10);
        let grouped = at_the_end(10);
        for list in [&single, &grouped] {
            list.pause_following_tail();
            list.scroll_to(ListOffset {
                item_ix: 3,
                offset_in_item: px(7.),
            });
        }
        for _ in 0..9 {
            single.splice(0..0, 1);
        }
        grouped.splice(0..0, 9);
        let top = grouped.logical_scroll_top();
        assert_eq!(top.item_ix, 12);
        assert_eq!(top.item_ix, single.logical_scroll_top().item_ix);
        assert_eq!(
            top.offset_in_item,
            single.logical_scroll_top().offset_in_item
        );
        assert_eq!(top.offset_in_item, px(7.));
    }

    #[test]
    fn new_rows_do_not_move_a_revealed_one() {
        let list = at_the_end(10);
        reveal_row(&list, 3);
        list.splice(10..10, 2);
        assert_eq!(list.logical_scroll_top().item_ix, 3);
        assert!(!list.is_following_tail());
    }

    #[test]
    fn a_row_is_revealed_again_after_all_rows_were_replaced() {
        let list = at_the_end(10);
        reveal_row(&list, 3);
        // Older rows came along, and newer ones.
        list.reset(30);
        reveal_row(&list, 13);
        assert!(!list.is_following_tail());
        assert_eq!(list.logical_scroll_top().item_ix, 13);
    }

    #[test]
    fn going_to_the_latest_follows_again() {
        let list = at_the_end(10);
        reveal_row(&list, 3);
        list.set_follow_mode(FollowMode::Tail);
        assert!(list.is_following_tail());
        assert!(shows_end(&list));
    }
}
