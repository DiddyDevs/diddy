//! How things move: one set of durations and springs, so that menus, sheets
//! and switches feel like one app. GPUI draws the end state at once while
//! "reduce motion" is on, so nothing here has to ask for it.

use std::time::Duration;

use gpui::{
    Animation, AnimationElement, AnimationExt as _, ElementId, IntoElement, SpringConfig, Styled,
    ease_out_quint, px,
};

/// Menus, popovers and tooltips: there before one waits for them.
pub const QUICK: Duration = Duration::from_millis(120);
/// Sheets, alerts and pages.
pub const CALM: Duration = Duration::from_millis(180);

/// The knob of a switch and the thumb of a segmented control: quick, and it
/// stops where it belongs instead of bouncing.
pub const SNAP: SpringConfig = SpringConfig::new(700., 48., 1.);

/// Where an element that fades in comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum From {
    /// Stays in place.
    Here,
    /// Rises into place, for what opens upwards or in the middle.
    Below,
    /// Sinks into place, for what hangs under its button.
    Above,
}

/// How far an element travels while it appears.
const TRAVEL: f32 = 6.;

/// How far from its place, downwards, an element is at `progress`.
fn travel(from: From, progress: f32) -> f32 {
    let left = TRAVEL * (1. - progress.clamp(0., 1.));
    match from {
        From::Here => 0.,
        From::Below => left,
        From::Above => -left,
    }
}

/// Fades `element` in when it is first drawn under `id`. It is moved with
/// `relative` and `top`, so do not use those on the element itself.
pub fn appear<E>(
    element: E,
    id: impl Into<ElementId>,
    duration: Duration,
    from: From,
) -> AnimationElement<E>
where
    E: Styled + IntoElement + 'static,
{
    element.with_animation(
        id,
        Animation::new(duration).with_easing(ease_out_quint()),
        move |element, progress| {
            element
                .relative()
                .top(px(travel(from, progress)))
                .opacity(progress.clamp(0., 1.))
        },
    )
}

/// How far below its place a sheet starts: more than most are high, so that it comes from the
/// edge of the screen.
const SHEET_TRAVEL: f32 = 480.;

/// Slides a sheet up from the bottom edge of a phone. Moves it like [`appear`].
pub fn rise<E>(element: E, id: impl Into<ElementId>) -> AnimationElement<E>
where
    E: Styled + IntoElement + 'static,
{
    element.with_animation(
        id,
        Animation::new(crate::phone_model::SLIDE).with_easing(ease_out_quint()),
        |element, progress| {
            element
                .relative()
                .top(px(SHEET_TRAVEL * (1. - progress.clamp(0., 1.))))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_ends_in_its_place() {
        for from in [From::Here, From::Below, From::Above] {
            assert_eq!(travel(from, 1.), 0.);
            assert_eq!(travel(from, 1.4), 0.);
        }
        assert_eq!(travel(From::Below, 0.), TRAVEL);
        assert_eq!(travel(From::Above, 0.), -TRAVEL);
        assert_eq!(travel(From::Here, 0.), 0.);
    }

    #[test]
    fn the_snap_does_not_bounce() {
        let (_, damping_ratio) = SNAP.canonical();
        assert!((0.85..=1.1).contains(&damping_ratio), "{damping_ratio}");
    }
}
