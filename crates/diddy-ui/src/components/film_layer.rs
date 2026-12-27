//! Profile pictures that move, drawn over a cached view instead of in it.
//!
//! GPUI draws a view whole or takes all of it from the last frame. So one avatar that turns had
//! the rows of a whole list built, laid out and painted again. With a [`FilmLayer`] the row only
//! keeps a place free, and who shows the view draws the picture there ([`with_films`]), and draws
//! it again when it turns. The view itself then comes from the last frame.
//!
//! The pictures lie over everything the view draws itself. So a row gives one away
//! ([`super::Avatar::in_layer`]) only where nothing of the view can lie over it.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ContentMask, Element, ElementId, GlobalElementId, InspectorElementId,
    LayoutId, Pixels, Window, canvas, px,
};

use super::Avatar;

/// The moving pictures of one view.
#[derive(Clone, Default)]
pub struct FilmLayer(Rc<RefCell<Places<Avatar>>>);

impl FilmLayer {
    /// The view renders: its rows say anew where their pictures are.
    pub fn begin(&self) {
        self.0.borrow_mut().places.clear();
    }

    /// Whether the view is being drawn by [`with_films`].
    pub(super) fn is_open(&self) -> bool {
        self.0.borrow().open
    }

    /// Keeps a place of `size` free for `avatar`.
    pub(super) fn place(&self, avatar: Avatar, size: Pixels) -> impl IntoElement + use<> {
        let (noted, kept) = (self.0.clone(), self.0.clone());
        canvas(
            move |bounds, window, _| {
                let clip = window.content_mask().bounds;
                noted.borrow_mut().note(avatar, bounds, clip)
            },
            move |_, place, _, _| kept.borrow_mut().keep(place),
        )
        .flex_none()
        .size(size)
    }
}

/// How far the presence shape of an avatar can stick out of it.
const OUTSET: Pixels = px(4.);

/// Where a view wants its pictures.
struct Places<T> {
    /// Somebody draws them.
    open: bool,
    places: Vec<Place<T>>,
}

#[derive(Clone)]
struct Place<T> {
    picture: T,
    bounds: Bounds<Pixels>,
    /// What the view shows of itself there.
    clip: Bounds<Pixels>,
    /// The row was painted. A list that scrolls while it is laid out drops rows it has placed.
    painted: bool,
}

impl<T> Default for Places<T> {
    fn default() -> Self {
        Self {
            open: false,
            places: Vec::new(),
        }
    }
}

impl<T> Places<T> {
    fn note(&mut self, picture: T, bounds: Bounds<Pixels>, clip: Bounds<Pixels>) -> usize {
        self.places.push(Place {
            picture,
            bounds,
            clip,
            painted: false,
        });
        self.places.len() - 1
    }

    fn keep(&mut self, place: usize) {
        if let Some(place) = self.places.get_mut(place) {
            place.painted = true;
        }
    }

    /// The places of which something shows, by number.
    fn in_sight(&self) -> impl Iterator<Item = (usize, &Place<T>)> {
        let places = self.places.iter().enumerate();
        places.filter(|(_, place)| place.bounds.dilate(OUTSET).intersects(&place.clip))
    }

    fn is_painted(&self, place: usize) -> bool {
        self.places.get(place).is_some_and(|place| place.painted)
    }
}

/// `view`, which is cached, and over it the pictures it gave to `layer`.
pub fn with_films(layer: FilmLayer, view: impl IntoElement) -> impl IntoElement {
    WithFilms {
        layer,
        view: view.into_any_element(),
    }
}

struct WithFilms {
    layer: FilmLayer,
    view: AnyElement,
}

/// A picture on its way to the screen: its place, its clip and what draws it.
type Drawn = (usize, ContentMask<Pixels>, AnyElement);

impl Element for WithFilms {
    type RequestLayoutState = ();
    type PrepaintState = Vec<Drawn>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.view.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Drawn> {
        let places = &self.layer.0;
        places.borrow_mut().open = true;
        // Renders the view, unless it comes from the last frame with the places it had then.
        self.view.prepaint(window, cx);
        places.borrow_mut().open = false;
        let shown: Vec<_> = (places.borrow().in_sight())
            .map(|(ix, place)| (ix, place.clone()))
            .collect();
        shown
            .into_iter()
            .map(|(ix, place)| {
                let clip = ContentMask { bounds: place.clip };
                let mut picture = place.picture.into_any_element();
                window.with_content_mask(Some(clip), |window| {
                    let size = place.bounds.size.into();
                    picture.prepaint_as_root(place.bounds.origin, size, window, cx);
                });
                (ix, clip, picture)
            })
            .collect()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        pictures: &mut Vec<Drawn>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.view.paint(window, cx);
        for (ix, clip, picture) in pictures {
            if self.layer.0.borrow().is_painted(*ix) {
                window.with_content_mask(Some(*clip), |window| picture.paint(window, cx));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, size};

    use super::*;

    fn at(y: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(20.), px(y)), size(px(40.), px(40.)))
    }

    fn shown(places: &Places<&'static str>) -> Vec<&'static str> {
        let painted =
            |(ix, place): (usize, &Place<_>)| places.is_painted(ix).then_some(place.picture);
        places.in_sight().filter_map(painted).collect()
    }

    #[test]
    fn only_rows_that_were_painted_show_their_picture() {
        let clip = Bounds::new(point(px(0.), px(0.)), size(px(300.), px(500.)));
        let mut places = Places::default();
        // The list was laid out, scrolled to a message and was laid out again.
        places.note("above", at(100.), clip);
        for (name, y) in [("here", 200.), ("below", 300.)] {
            let place = places.note(name, at(y), clip);
            places.keep(place);
        }
        assert_eq!(shown(&places), ["here", "below"]);
    }

    #[test]
    fn a_picture_out_of_sight_is_not_drawn() {
        let clip = Bounds::new(point(px(0.), px(50.)), size(px(300.), px(500.)));
        let mut places = Places::default();
        for (name, y) in [
            ("scrolled away", 0.),
            // Its presence shape still shows.
            ("nearly", 8.),
            ("cut", 540.),
            ("rendered ahead", 560.),
        ] {
            let place = places.note(name, at(y), clip);
            places.keep(place);
        }
        assert_eq!(shown(&places), ["nearly", "cut"]);
    }
}
