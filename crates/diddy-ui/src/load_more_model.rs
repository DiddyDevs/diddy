//! When a paged list asks for its next page by itself: as the end of the list
//! comes near, instead of behind a "Load more" button. Every paged list but
//! the timeline and the thread panel (which page on rows, not pixels) uses it.

/// How close to the end of a list, in pixels, its next page is asked for.
pub const LOAD_WITHIN: f32 = 400.;

/// Where a paged list stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Paging {
    /// There is another page to ask for.
    pub has_more: bool,
    /// A page is on its way.
    pub loading: bool,
    /// The last page failed. It waits for "Retry", so an error does not
    /// become a stream of requests.
    pub failed: bool,
}

/// Whether to ask for the next page now, with `remaining` pixels of the list
/// below what is shown: 0 when its end is on screen or it does not fill its
/// box, which keeps loading until it does.
pub fn should_load_more(remaining: f32, paging: Paging) -> bool {
    paging.has_more && !paging.loading && !paging.failed && remaining < LOAD_WITHIN
}

/// The pixels of a scrolled list below what is shown, from its scroll
/// handle's vertical offset (0 at the top, negative further down) and largest
/// offset (0 when nothing scrolls).
pub fn remaining_below(offset_y: f32, max_offset_y: f32) -> f32 {
    (max_offset_y + offset_y).max(0.)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MORE: Paging = Paging {
        has_more: true,
        loading: false,
        failed: false,
    };

    #[test]
    fn the_next_page_loads_near_the_end() {
        assert!(should_load_more(0., MORE));
        assert!(should_load_more(LOAD_WITHIN - 1., MORE));
        assert!(!should_load_more(LOAD_WITHIN, MORE));
        assert!(!should_load_more(5000., MORE));
    }

    #[test]
    fn nothing_loads_twice_after_the_end_or_after_an_error() {
        let loading = Paging {
            loading: true,
            ..MORE
        };
        let end = Paging {
            has_more: false,
            ..MORE
        };
        let failed = Paging {
            failed: true,
            ..MORE
        };
        for paging in [loading, end, failed, Paging::default()] {
            assert!(!should_load_more(0., paging), "{paging:?}");
        }
    }

    #[test]
    fn what_is_left_below_the_screen() {
        // Nothing scrolls: the end is on screen.
        assert_eq!(remaining_below(0., 0.), 0.);
        // At the top of a list 1000 px taller than its box.
        assert_eq!(remaining_below(0., 1000.), 1000.);
        assert_eq!(remaining_below(-700., 1000.), 300.);
        // At the bottom, and an offset left over from a longer list.
        assert_eq!(remaining_below(-1000., 1000.), 0.);
        assert_eq!(remaining_below(-1200., 1000.), 0.);
    }

    #[test]
    fn a_short_list_keeps_loading_until_it_fills_its_box() {
        assert!(should_load_more(remaining_below(0., 0.), MORE));
        assert!(!should_load_more(remaining_below(0., 1000.), MORE));
    }
}
