//! Bringing a row on screen in a list that follows its newest one, like the
//! messages of a room or a thread.

use gpui::ListState;

/// Scrolls until row `ix` shows. A list that follows its end goes back there
/// each time it is laid out, so it has to stop that first; it goes on
/// following by itself if its end still shows with the row.
pub(in crate::views) fn reveal_row(list: &ListState, ix: usize) {
    list.pause_following_tail();
    list.scroll_to_reveal_item(ix);
}

/// Whether the end of `list` shows, as it was laid out last. Right after
/// [`reveal_row`] it is not known yet: the rows from there on may be too few
/// to fill the view.
pub(in crate::views) fn shows_end(list: &ListState) -> bool {
    list.logical_scroll_top().item_ix >= list.item_count()
}

#[cfg(test)]
mod tests {
    use gpui::{FollowMode, ListAlignment, px};

    use super::*;

    fn at_the_end(rows: usize) -> ListState {
        let list = ListState::new(rows, ListAlignment::Bottom, px(0.));
        list.set_follow_mode(FollowMode::Tail);
        list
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
