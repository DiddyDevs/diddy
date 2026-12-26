use gpui::prelude::*;
use gpui::{
    App, Context, Div, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, SharedString,
    TitlebarOptions, WindowControlArea, div, point, px,
};

use crate::theme::{ActiveTheme as _, fs};

/// Whether the window draws under the system's title bar.
pub(crate) const OVERLAY: bool = cfg!(target_os = "macos");

/// The row above a sheet, a sign-in page or a narrow window, in pixels.
const HEIGHT: f32 = 44.;
/// Where the traffic lights sit, from the window's top left corner: inside the
/// space rail.
const TRAFFIC_LIGHTS: (f32, f32) = (14., 19.);
/// The space rail, wide enough to hold the traffic lights on macOS.
const RAIL: (f32, f32) = (66., 80.);
/// What the rail keeps free above its first tile for the traffic lights.
const RAIL_TOP: f32 = 38.;
/// The top of the window that drags it when there is no row: the card's margin
/// and its header.
const DRAG_BAND: f32 = 8. + crate::views::sidebar::HEADER_HEIGHT;
/// How far a held press moves before it drags the window, so that a click that
/// wobbles stays a click.
const DRAG_SLOP: f32 = 3.;
/// The room the traffic lights take at the start of a row, before its title.
const TITLE_INSET: f32 = 84.;

/// The room the window's own buttons take at the left end of a bar along the
/// window's top edge. `None` where the system draws the title bar.
pub(crate) fn window_buttons_room(overlay: bool) -> Option<f32> {
    overlay.then_some(TITLE_INSET)
}

/// Title bar options of the main window: the default one off macOS.
pub(crate) fn options(title: SharedString) -> TitlebarOptions {
    TitlebarOptions {
        title: Some(title),
        appears_transparent: OVERLAY,
        traffic_light_position: OVERLAY.then(traffic_lights),
    }
}

fn traffic_lights() -> Point<Pixels> {
    point(px(TRAFFIC_LIGHTS.0), px(TRAFFIC_LIGHTS.1))
}

/// How wide the space rail is.
pub(crate) const fn rail_width(overlay: bool) -> f32 {
    if overlay { RAIL.1 } else { RAIL.0 }
}

/// What the rail keeps free at its top. A full screen window has no traffic
/// lights.
pub(crate) fn rail_top(overlay: bool, fullscreen: bool) -> f32 {
    if overlay && !fullscreen { RAIL_TOP } else { 0. }
}

/// Whether a press `y` pixels below the window's top edge takes hold of the
/// window. `taken` says that a control under the pointer wants the press.
fn takes_window(y: f32, taken: bool) -> bool {
    !taken && y < DRAG_BAND
}

/// Whether a held press has moved far enough to drag the window.
fn starts_drag(from: (f32, f32), to: (f32, f32)) -> bool {
    (to.0 - from.0).abs().max((to.1 - from.1).abs()) >= DRAG_SLOP
}

/// Makes the top of `root` drag the window, in place of a title bar row: the
/// headers there stay where they are and their controls keep working. `held`
/// is where the press that may become a drag began.
pub(crate) fn drag_by_top<V: 'static>(
    root: Div,
    held: fn(&mut V) -> &mut Option<Point<Pixels>>,
    cx: &mut Context<V>,
) -> Div {
    root.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |view, event: &MouseDownEvent, window, _| {
            // Controls further in have heard the press by now.
            let takes = takes_window(event.position.y.into(), window.default_prevented());
            *held(view) = None;
            if !takes {
                return;
            }
            if is_double_click(event.click_count) {
                window.titlebar_double_click();
            } else {
                *held(view) = Some(event.position);
            }
        }),
    )
    .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, window, _| {
        let Some(from) = *held(view) else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            *held(view) = None;
        } else if starts_drag(
            (from.x.into(), from.y.into()),
            (event.position.x.into(), event.position.y.into()),
        ) {
            *held(view) = None;
            window.start_window_move();
        }
    }))
}

/// The height the content is pushed down by.
fn inset(overlay: bool) -> f32 {
    if overlay { HEIGHT } else { 0. }
}

/// The height of the row that overlays the top of the window, 0 where the
/// system draws the title bar. Pages that scroll keep their content below it.
pub(crate) fn row_height() -> f32 {
    inset(OVERLAY)
}

/// The top of a card or sheet: `margin` from the window's top edge, or the
/// overlay row's height where the row covers that edge, so the content is not
/// under the traffic lights or the drag strip.
fn clear_of_row(row: f32, margin: f32) -> f32 {
    row.max(margin)
}

/// How far down from the window's top edge a card or sheet starts, see
/// [`clear_of_row`].
pub(crate) fn top_below_row(margin: f32) -> f32 {
    clear_of_row(row_height(), margin)
}

/// Dragging starts on a press; a double click zooms or minimises as the system
/// is set up to.
fn is_double_click(click_count: usize) -> bool {
    click_count == 2
}

/// A 44 px row that drags the window, with the page title when `title` is
/// given (the "dynamic page title" setting). `None` where the system draws the
/// title bar.
pub(crate) fn row(title: Option<String>, cx: &App) -> Option<Div> {
    if inset(OVERLAY) == 0. {
        return None;
    }
    let theme = cx.theme();
    Some(
        div()
            .flex_none()
            .w_full()
            .h(px(HEIGHT))
            .flex()
            .items_center()
            .pl(px(TITLE_INSET))
            .pr(px(16.))
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |event, window, _| {
                if is_double_click(event.click_count) {
                    window.titlebar_double_click();
                } else {
                    window.start_window_move();
                }
            })
            .text_size(fs(12.))
            .text_color(theme.foreground.opacity(0.7))
            .children(title.map(|title| div().truncate().child(title))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_row_exists_only_with_an_overlay_title_bar() {
        assert_eq!(inset(true), 44.);
        assert_eq!(inset(false), 0.);
    }

    #[test]
    fn cards_clear_the_overlay_row_and_keep_their_margin_without_it() {
        assert_eq!(clear_of_row(44., 16.), 44.);
        assert_eq!(clear_of_row(0., 16.), 16.);
    }

    #[test]
    fn the_traffic_lights_fit_inside_the_rail_above_its_first_tile() {
        // Three buttons of at most 14 px, 9 px apart.
        const LIGHTS: (f32, f32) = (3. * 14. + 2. * 9., 14.);
        let position = traffic_lights();
        assert_eq!((position.x, position.y), (px(14.), px(19.)));
        assert!(TRAFFIC_LIGHTS.0 + LIGHTS.0 < rail_width(true));
        // The rail's group keeps 8 px above its first tile.
        assert!(TRAFFIC_LIGHTS.1 + LIGHTS.1 < rail_top(true, false) + 8.);
    }

    #[test]
    fn a_bar_at_the_top_edge_starts_past_the_traffic_lights() {
        // Three buttons of at most 14 px, 9 px apart.
        let lights_end = TRAFFIC_LIGHTS.0 + 3. * 14. + 2. * 9.;
        assert!(window_buttons_room(true).is_some_and(|room| room > lights_end));
        assert_eq!(window_buttons_room(false), None);
    }

    #[test]
    fn the_rail_makes_room_only_for_traffic_lights_that_are_there() {
        assert_eq!((rail_width(false), rail_width(true)), (66., 80.));
        assert_eq!(rail_top(true, false), 38.);
        assert_eq!(rail_top(true, true), 0.);
        assert_eq!(rail_top(false, false), 0.);
    }

    #[test]
    fn the_top_of_the_window_drags_it_except_on_a_control() {
        assert!(takes_window(0., false));
        assert!(takes_window(61., false));
        assert!(!takes_window(62., false));
        assert!(!takes_window(20., true));
    }

    #[test]
    fn a_wobbling_click_does_not_drag_the_window() {
        assert!(!starts_drag((10., 10.), (12., 8.)));
        assert!(starts_drag((10., 10.), (13., 10.)));
        assert!(starts_drag((10., 10.), (10., 7.)));
    }

    #[test]
    fn only_the_second_press_of_a_click_zooms() {
        assert!(!is_double_click(1));
        assert!(is_double_click(2));
        assert!(!is_double_click(3));
    }
}
