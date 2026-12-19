//! The macOS overlay title bar: the window has no title bar of its own, the
//! traffic lights sit inside it and a transparent row on top drags it, like the
//! previous client. Windows and Linux keep their native decorations.

use gpui::prelude::*;
use gpui::{
    App, Div, MouseButton, Pixels, Point, SharedString, TitlebarOptions, WindowControlArea, div,
    point, px,
};

use crate::theme::ActiveTheme as _;

/// Whether the window draws under the system's title bar.
pub(crate) const OVERLAY: bool = cfg!(target_os = "macos");

/// The row above the rail and the card, in pixels.
const HEIGHT: f32 = 44.;
/// Where the traffic lights sit, from the window's top left corner.
const TRAFFIC_LIGHTS: (f32, f32) = (20., 23.);
/// The room the traffic lights take at the row's start before the title.
const TITLE_INSET: f32 = 84.;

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

/// The 44 px row that drags the window, with the page title when `title` is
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
            .text_size(px(12.))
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
    fn traffic_lights_sit_where_the_previous_client_puts_them() {
        assert_eq!(TRAFFIC_LIGHTS, (20., 23.));
        let position = traffic_lights();
        assert_eq!((position.x, position.y), (px(20.), px(23.)));
    }

    #[test]
    fn only_the_second_press_of_a_click_zooms() {
        assert!(!is_double_click(1));
        assert!(is_double_click(2));
        assert!(!is_double_click(3));
    }
}
