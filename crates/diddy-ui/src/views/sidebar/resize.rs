//! The room list's column and its right edge, which is dragged to make the
//! list wider or narrower.

use diddy_core::settings::{
    ROOM_LIST_WIDTH_DEFAULT, ROOM_LIST_WIDTH_MAX, ROOM_LIST_WIDTH_MIN, clamp_room_list_width,
};
use gpui::prelude::*;
use gpui::{
    App, CursorStyle, Entity, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, StyleRefinement, Window, canvas, div, px,
};

use super::Sidebar;
use crate::settings as prefs;
use crate::state::AppState;
use crate::theme::ActiveTheme as _;
use crate::window_bounds::COLUMNS_WIDTH;

/// How far from the edge it can be grabbed.
const GRIP: f32 = 7.;

/// An edge being dragged: where the pointer and the edge were at the start,
/// and the width it makes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Resize {
    from_x: f32,
    from_width: f32,
    width: f32,
}

impl Resize {
    fn to(self, x: f32) -> Self {
        let width = self.from_width + x - self.from_x;
        Self {
            width: width.clamp(ROOM_LIST_WIDTH_MIN.into(), ROOM_LIST_WIDTH_MAX.into()),
            ..self
        }
    }
}

/// How wide the list is in a window: as wide as wanted, as long as the room
/// next to it keeps what it has in the smallest window.
fn fit_width(wanted: f32, window: f32) -> f32 {
    let default = f32::from(ROOM_LIST_WIDTH_DEFAULT);
    let most = default + (window - COLUMNS_WIDTH).max(0.);
    wanted.min(most).max(ROOM_LIST_WIDTH_MIN.into())
}

fn list_width(sidebar: &Entity<Sidebar>, window: &Window, cx: &App) -> f32 {
    let wanted = match sidebar.read(cx).resize {
        Some(resize) => resize.width,
        None => prefs::get(cx).room_list_width.into(),
    };
    fit_width(wanted, window.viewport_size().width.into())
}

/// How much wider than usual the list is, for the layout of what is next to
/// it.
pub fn extra_width(sidebar: &Entity<Sidebar>, window: &Window, cx: &App) -> f32 {
    list_width(sidebar, window, cx) - f32::from(ROOM_LIST_WIDTH_DEFAULT)
}

/// The sidebar as a cached view: hovering or typing elsewhere in the window
/// redraws the workspace, but the room list only when it changed itself
/// (#533). It reads the app state and its room menu, and notifies on both.
pub fn cached(sidebar: &Entity<Sidebar>) -> impl IntoElement {
    Column(sidebar.clone())
}

#[derive(IntoElement)]
struct Column(Entity<Sidebar>);

impl RenderOnce for Column {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let sidebar = self.0;
        // A phone's list takes what the rail leaves, so there is no edge to drag.
        if AppState::global(cx).read(cx).phone {
            return div().flex_1().min_w_0().h_full().child(
                sidebar
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            );
        }
        let width = list_width(&sidebar, window, cx);
        let dragged = sidebar.read(cx).resize.is_some();
        let line = cx.theme().primary;
        let start = sidebar.clone();
        div()
            .relative()
            .flex_none()
            .h_full()
            .w(px(width))
            .child(
                sidebar
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            )
            .child(
                div()
                    .id("room-list-edge")
                    .group("room-list-edge")
                    .absolute()
                    .top_0()
                    .right_0()
                    .h_full()
                    .w(px(GRIP))
                    .cursor_col_resize()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .h_full()
                            .w(px(2.))
                            .bg(line)
                            .when(!dragged, |el| {
                                el.opacity(0.)
                                    .group_hover("room-list-edge", |el| el.opacity(0.6))
                            }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        move |event: &MouseDownEvent, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            if event.click_count == 2 {
                                start.update(cx, |sidebar, cx| {
                                    sidebar.resize = None;
                                    cx.notify();
                                });
                                prefs::edit(cx, |settings| {
                                    settings.room_list_width = ROOM_LIST_WIDTH_DEFAULT
                                });
                                return;
                            }
                            start.update(cx, |sidebar, cx| {
                                sidebar.resize = Some(Resize {
                                    from_x: event.position.x.into(),
                                    from_width: width,
                                    width,
                                });
                                cx.notify();
                            });
                        },
                    ),
            )
            .when(dragged, |el| el.child(drag_listener(sidebar)))
    }
}

/// Follows the pointer over the whole window while the edge is dragged, and
/// keeps the width when it is let go.
fn drag_listener(sidebar: Entity<Sidebar>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            window.set_window_cursor_style(CursorStyle::ResizeColumn);
            let moved = sidebar.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if !phase.capture() {
                    return;
                }
                cx.stop_propagation();
                let let_go = event.pressed_button != Some(MouseButton::Left);
                moved.update(cx, |sidebar, cx| {
                    if let_go {
                        return finish(sidebar, cx);
                    }
                    let next = sidebar
                        .resize
                        .map(|resize| resize.to(event.position.x.into()));
                    if sidebar.resize != next {
                        sidebar.resize = next;
                        cx.notify();
                    }
                });
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase.capture() && event.button == MouseButton::Left {
                    sidebar.update(cx, finish);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

fn finish(sidebar: &mut Sidebar, cx: &mut gpui::Context<Sidebar>) {
    let Some(resize) = sidebar.resize.take() else {
        return;
    };
    cx.notify();
    if resize.width != resize.from_width {
        let width = clamp_room_list_width(resize.width.round() as i64);
        prefs::edit(cx, |settings| settings.room_list_width = width);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_edge_follows_the_pointer_within_its_limits() {
        let start = Resize {
            from_x: 340.,
            from_width: 272.,
            width: 272.,
        };
        assert_eq!(start.to(360.).width, 292.);
        assert_eq!(start.to(0.).width, f32::from(ROOM_LIST_WIDTH_MIN));
        assert_eq!(start.to(2000.).width, f32::from(ROOM_LIST_WIDTH_MAX));
        // Coming back from beyond the limit it is where the pointer is.
        assert_eq!(start.to(2000.).to(350.).width, 282.);
    }

    #[test]
    fn the_room_keeps_its_width_in_a_small_window() {
        assert_eq!(fit_width(400., 1400.), 400.);
        assert_eq!(fit_width(400., 900.), 372.);
        assert_eq!(fit_width(400., 800.), 272.);
        assert_eq!(fit_width(240., 800.), 240.);
        // Even in a window smaller than allowed it can be read.
        assert_eq!(fit_width(400., 300.), 272.);
    }
}
