//! How things move: one set of durations and springs, so that menus, sheets
//! and switches feel like one app. GPUI draws the end state at once while
//! "reduce motion" is on, so nothing here has to ask for it.

use std::time::Duration;

use gpui::{
    Animation, AnimationElement, AnimationExt as _, App, ElementId, IntoElement, RenderOnce,
    SpringConfig, Styled, Window, ease_out_quint, px,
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

/// Where a repeating animation stands still, or nothing while it runs. GPUI
/// stops one for reduced motion by itself, but not in a window that is not
/// active. There it rests as with reduced motion: at its start.
fn resting_at(window_active: bool, animation: &Animation) -> Option<f32> {
    (!window_active).then(|| (animation.easing)(0.))
}

/// `with_animation` for what repeats: it only runs in the active window, so use
/// this rather than GPUI's for such an animation. In a window that is not active
/// `element` is drawn still and nothing is scheduled. Activation draws the
/// window again, and it moves on.
pub fn repeating<E>(
    element: E,
    id: impl Into<ElementId>,
    animation: Animation,
    animator: impl Fn(E, f32) -> E + 'static,
) -> Repeating<E>
where
    E: IntoElement + 'static,
{
    Repeating {
        element,
        id: id.into(),
        animation,
        animator: Box::new(animator),
    }
}

/// See [`repeating`]. A component, so that it can ask its own window.
#[derive(IntoElement)]
pub struct Repeating<E: IntoElement + 'static> {
    element: E,
    id: ElementId,
    animation: Animation,
    animator: Box<dyn Fn(E, f32) -> E>,
}

impl<E: IntoElement + 'static> RenderOnce for Repeating<E> {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let Self {
            element,
            id,
            animation,
            animator,
        } = self;
        match resting_at(window.is_window_active(), &animation) {
            Some(at) => animator(element, at).into_any_element(),
            None => element
                .with_animation(id, animation, animator)
                .into_any_element(),
        }
    }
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

    #[test]
    fn a_repeating_animation_runs_only_in_the_active_window() {
        let animation = Animation::new(Duration::from_secs(1)).repeat();
        assert_eq!(resting_at(true, &animation), None);
        assert_eq!(resting_at(false, &animation), Some(0.));
    }

    #[test]
    fn a_resting_animation_looks_as_with_reduced_motion() {
        // GPUI draws the eased start there.
        let animation = Animation::new(Duration::from_secs(1))
            .repeat_synced()
            .with_easing(|delta| 0.5 + delta / 2.);
        assert_eq!(resting_at(false, &animation), Some(0.5));
    }
}
