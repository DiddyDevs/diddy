//! Where the pictures of a timeline are on the screen of a phone, for the viewer that grows out of
//! one and shrinks back into it.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{Bounds, EntityId, Pixels, canvas};

use crate::phone_model::flick::Frame;

/// How many views are remembered: a room and the thread over it, and those before them.
const VIEWS: usize = 4;

/// Where a thumbnail is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thumbnail {
    pub frame: Frame,
    /// As much of it as the bars leave to see.
    pub seen: Frame,
}

/// The pictures a view drew last, by [`crate::viewer_gallery_model::picture_key`].
type Drawn = HashMap<String, Thumbnail>;

thread_local! {
    static DRAWN: RefCell<Vec<(EntityId, Drawn)>> = const { RefCell::new(Vec::new()) };
}

/// `view` draws itself anew, and with it all its pictures. While it does not, they stay where
/// they are.
pub fn begin(view: EntityId) {
    DRAWN.with_borrow_mut(|views| {
        views.retain(|(known, _)| *known != view);
        views.push((view, Drawn::new()));
        let old = views.len().saturating_sub(VIEWS);
        views.drain(..old);
    });
}

/// Remembers where the picture is that this lies in.
pub fn note(key: &str, view: EntityId) -> impl IntoElement + use<> {
    let key = key.to_owned();
    canvas(
        move |bounds, window, _| {
            let window = window.content_mask().bounds;
            let thumbnail = is_visible(bounds, window).then(|| Thumbnail {
                frame: frame(bounds),
                seen: frame(bounds.intersect(&window)),
            });
            DRAWN.with_borrow_mut(|views| {
                if let Some((_, drawn)) = views.iter_mut().find(|(known, _)| *known == view) {
                    match thumbnail {
                        Some(thumbnail) => drawn.insert(key, thumbnail),
                        None => drawn.remove(&key),
                    };
                }
            });
        },
        |_, _, _, _| (),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

pub fn find(key: &str, view: EntityId) -> Option<Thumbnail> {
    DRAWN.with_borrow(|views| {
        let (_, drawn) = views.iter().find(|(known, _)| *known == view)?;
        drawn.get(key).copied()
    })
}

fn frame(bounds: Bounds<Pixels>) -> Frame {
    Frame {
        left: bounds.left().into(),
        top: bounds.top().into(),
        width: bounds.size.width.into(),
        height: bounds.size.height.into(),
    }
}

/// Whether one sees enough of a picture for the viewer to go there: half of it.
fn is_visible(picture: Bounds<Pixels>, window: Bounds<Pixels>) -> bool {
    let seen = picture.intersect(&window).size;
    let area = |size: gpui::Size<Pixels>| f32::from(size.width) * f32::from(size.height);
    seen.width > Pixels::ZERO && seen.height > Pixels::ZERO && area(seen) >= area(picture.size) / 2.
}

#[cfg(test)]
mod tests {
    use gpui::{point, px, size};

    use super::*;

    #[test]
    fn a_picture_counts_while_half_of_it_shows() {
        let list = Bounds::new(point(px(0.), px(100.)), size(px(400.), px(600.)));
        let at = |top: f32| Bounds::new(point(px(60.), px(top)), size(px(200.), px(100.)));
        assert!(is_visible(at(300.), list));
        assert!(is_visible(at(60.), list));
        assert!(!is_visible(at(40.), list));
        assert!(is_visible(at(650.), list));
        assert!(!is_visible(at(651.), list));
        // Drawn ahead, far outside: both sides are negative there.
        assert!(!is_visible(at(-900.), list));
    }

    #[test]
    fn only_the_last_views_are_remembered() {
        for id in 1..=9_u64 {
            begin(EntityId::from(id));
        }
        DRAWN.with_borrow(|views| assert_eq!(views.len(), VIEWS));
        begin(EntityId::from(9));
        DRAWN.with_borrow(|views| assert_eq!(views.len(), VIEWS));
    }
}
