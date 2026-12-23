use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, DispatchPhase, FocusHandle, FontWeight, HitboxBehavior, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PinchEvent, Pixels, Point,
    ScrollEvent, SharedString, Window, anchored, canvas, deferred, div, point, px, rgba,
};

use super::CallView;
use super::tile::{scrim_bar, scrim_button};
use crate::call_state::{self, StreamKey, StreamZoom};
use crate::components::{Tooltip, focus};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

/// A press that moved this far is a drag of the picture, not a click.
const DRAG_THRESHOLD: f32 = 4.;
/// How far one line of the mouse wheel scrolls.
const WHEEL_LINE: f32 = 32.;

/// How the large stream is being looked at.
pub(super) struct StreamView {
    /// The tile the zoom belongs to.
    shown: Option<String>,
    pub zoom: StreamZoom,
    drag: Option<Drag>,
    /// The last press moved the picture, so it is not a click.
    dragged: bool,
    full_screen: Option<FullScreen>,
    last_activity: Instant,
    /// Takes the keys while the stream is large.
    pub focus: FocusHandle,
}

#[derive(Clone, Copy)]
struct Drag {
    start: Point<Pixels>,
    last: Point<Pixels>,
}

struct FullScreen {
    /// The tile that fills the screen.
    key: String,
    /// The window was full screen already, so leaving keeps it that way.
    window_was: bool,
    /// The window has become full screen; it takes a moment.
    entered: bool,
}

impl StreamView {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            shown: None,
            zoom: StreamZoom::default(),
            drag: None,
            dragged: false,
            full_screen: None,
            last_activity: Instant::now(),
            focus,
        }
    }

    pub(super) fn full_screen_key(&self) -> Option<&str> {
        self.full_screen.as_ref().map(|full| full.key.as_str())
    }

    pub(super) fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Whether the controls over the stream are out of the way.
    pub(super) fn controls_hidden(&self) -> bool {
        call_state::stream_controls_hidden(self.full_screen.is_some(), self.last_activity.elapsed())
    }

    /// Takes note of which stream is large. Another one, or none, starts
    /// unzoomed.
    pub(super) fn show(&mut self, key: Option<&str>) {
        if self.shown.as_deref() != key {
            self.shown = key.map(str::to_owned);
            self.zoom = StreamZoom::default();
            self.drag = None;
            self.dragged = false;
        }
    }
}

impl CallView {
    /// Puts the stream of tile `key` on the whole screen, or takes it off.
    pub(super) fn toggle_stream_full_screen(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stream.full_screen.is_some() {
            self.leave_stream_full_screen(window);
        } else {
            let window_was = window.is_fullscreen();
            if !window_was {
                window.toggle_fullscreen();
            }
            self.stream.full_screen = Some(FullScreen {
                key: key.to_owned(),
                window_was,
                entered: window_was,
            });
            self.stream.last_activity = Instant::now();
            window.focus(&self.stream.focus, cx);
        }
        cx.notify();
    }

    /// Ends full screen and gives the window back as it was.
    pub(super) fn leave_stream_full_screen(&mut self, window: &mut Window) {
        if let Some(full) = self.stream.full_screen.take()
            && !full.window_was
            && window.is_fullscreen()
        {
            window.toggle_fullscreen();
        }
    }

    /// Follows the window: full screen ends when its stream is gone, or when
    /// the system took the window out of full screen.
    pub(super) fn sync_stream_full_screen(
        &mut self,
        is_watched_stream: impl Fn(&str) -> bool,
        window: &mut Window,
    ) {
        let Some(full) = self.stream.full_screen.as_mut() else {
            return;
        };
        if !is_watched_stream(&full.key) {
            self.leave_stream_full_screen(window);
        } else if window.is_fullscreen() {
            full.entered = true;
        } else if full.entered {
            self.stream.full_screen = None;
        }
    }

    fn stream_activity(&mut self, cx: &mut Context<Self>) {
        let was_hidden = self.stream.controls_hidden();
        self.stream.last_activity = Instant::now();
        if was_hidden {
            cx.notify();
        }
    }

    fn set_stream_zoom(&mut self, zoom: StreamZoom, cx: &mut Context<Self>) {
        if self.stream.zoom != zoom {
            self.stream.zoom = zoom;
            cx.notify();
        }
    }

    pub(super) fn stream_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shown) = self.stream.shown.clone() else {
            return;
        };
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let shortcut = modifiers.control || modifiers.alt || modifiers.platform;
        // "+" is Shift and "=" on some layouts and a key of its own on others.
        let key = match keystroke.key_char.as_deref() {
            Some("+") => "+",
            _ => keystroke.key.as_str(),
        };
        let Some(action) = call_state::stream_key(key, shortcut) else {
            return;
        };
        cx.stop_propagation();
        self.stream_activity(cx);
        match action {
            StreamKey::ZoomIn => self.set_stream_zoom(self.stream.zoom.stepped_in(), cx),
            StreamKey::ZoomOut => self.set_stream_zoom(self.stream.zoom.stepped_out(), cx),
            StreamKey::ResetZoom => self.set_stream_zoom(StreamZoom::default(), cx),
            StreamKey::ToggleFullScreen => self.toggle_stream_full_screen(&shown, window, cx),
            StreamKey::Back => {
                if self.stream.full_screen.is_some() {
                    self.leave_stream_full_screen(window);
                } else {
                    self.focus = None;
                }
                cx.notify();
            }
        }
    }

    /// A click on the large stream.
    pub(super) fn stream_clicked(
        &mut self,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let full_screen = self.stream.full_screen.is_some();
        if full_screen && event.click_count() == 2 {
            self.leave_stream_full_screen(window);
        } else if call_state::click_closes_stream(
            self.stream.dragged,
            full_screen,
            self.stream.zoom,
        ) {
            self.focus = None;
        } else {
            window.focus(&self.stream.focus, cx);
        }
        self.stream.dragged = false;
        cx.notify();
    }

    /// Lies over the picture and turns the wheel, pinches and drags into zoom
    /// and movement.
    pub(super) fn stream_pointer(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.weak_entity();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, _| {
                let width = f32::from(bounds.size.width).max(1.);
                let height = f32::from(bounds.size.height).max(1.);
                // Where a position is, from 0 to 1 across the tile.
                let across = move |at: Point<Pixels>| {
                    (
                        f32::from(at.x - bounds.origin.x) / width,
                        f32::from(at.y - bounds.origin.y) / height,
                    )
                };

                let (scroll_view, scroll_hitbox) = (view.clone(), hitbox.clone());
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble || !scroll_hitbox.should_handle_scroll(window)
                    {
                        return;
                    }
                    let pixels = f32::from(event.delta.pixel_delta(px(WHEEL_LINE)).y);
                    let factor = call_state::wheel_zoom_factor(pixels, event.modifiers.control);
                    let (x, y) = across(event.position);
                    cx.stop_propagation();
                    scroll_view
                        .update(cx, |this, cx| {
                            this.stream_activity(cx);
                            this.set_stream_zoom(this.stream.zoom.zoomed_at(factor, x, y), cx);
                        })
                        .ok();
                });

                let (pinch_view, pinch_hitbox) = (view.clone(), hitbox.clone());
                window.on_mouse_event(move |event: &PinchEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble || !pinch_hitbox.is_hovered(window) {
                        return;
                    }
                    let (x, y) = across(event.position);
                    let factor = 1. + event.delta;
                    cx.stop_propagation();
                    pinch_view
                        .update(cx, |this, cx| {
                            this.stream_activity(cx);
                            this.set_stream_zoom(this.stream.zoom.zoomed_at(factor, x, y), cx);
                        })
                        .ok();
                });

                let (down_view, down_hitbox) = (view.clone(), hitbox.clone());
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble
                        || event.button != MouseButton::Left
                        || !down_hitbox.is_hovered(window)
                    {
                        return;
                    }
                    down_view
                        .update(cx, |this, cx| {
                            this.stream_activity(cx);
                            this.stream.dragged = false;
                            if this.stream.zoom.is_zoomed() {
                                this.stream.drag = Some(Drag {
                                    start: event.position,
                                    last: event.position,
                                });
                                cx.notify();
                            }
                        })
                        .ok();
                });

                let move_view = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    move_view
                        .update(cx, |this, cx| {
                            if bounds.contains(&event.position) {
                                this.stream_activity(cx);
                            }
                            let Some(drag) = this.stream.drag else {
                                return;
                            };
                            if event.pressed_button != Some(MouseButton::Left) {
                                this.stream.drag = None;
                                cx.notify();
                                return;
                            }
                            let moved = event.position - drag.start;
                            if f32::from(moved.x).hypot(f32::from(moved.y)) > DRAG_THRESHOLD {
                                this.stream.dragged = true;
                            }
                            let step = event.position - drag.last;
                            this.stream.drag = Some(Drag {
                                last: event.position,
                                ..drag
                            });
                            this.set_stream_zoom(
                                this.stream
                                    .zoom
                                    .panned(f32::from(step.x) / width, f32::from(step.y) / height),
                                cx,
                            );
                        })
                        .ok();
                });

                let up_view = view.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        up_view
                            .update(cx, |this, cx| {
                                if this.stream.drag.take().is_some() {
                                    cx.notify();
                                }
                            })
                            .ok();
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    /// Zoom, full screen and "Stop watching", in the corner of the large
    /// stream or camera `key`.
    pub(super) fn stream_toolbar(
        &self,
        key: &str,
        group: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let zoom = self.stream.zoom;
        let full_screen = self.stream.full_screen.is_some();
        let member_id = key.strip_prefix("s:").map(str::to_owned);
        let key = key.to_owned();
        let inset = px(if full_screen { 16. } else { 8. });
        let button = |id: &'static str, glyph: Icon, tip: &'static str, enabled: bool| {
            scrim_button(id, glyph, tip, &theme).when(!enabled, |el| el.opacity(0.4))
        };
        scrim_bar()
            .id("stream-toolbar")
            .absolute()
            .top(inset)
            .right(inset)
            // On the whole screen it hides with a pointer that rests.
            .when(!full_screen, |el| {
                el.opacity(0.).group_hover(group, |el| el.opacity(1.))
            })
            // Presses here are not clicks on the stream.
            .occlude()
            .child(
                button(
                    "stream-zoom-out",
                    Icon::ZoomOut,
                    diddy_i18n::t!("Zoom out"),
                    zoom.is_zoomed(),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.set_stream_zoom(this.stream.zoom.stepped_out(), cx);
                })),
            )
            .child(
                focus::control(
                    div()
                        .id("stream-zoom-reset")
                        .h(px(28.))
                        .min_w(fs(46.))
                        .px(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(radius::SMALL)
                        .text_size(fs(font_size::CAPTION))
                        .font_weight(FontWeight::SEMIBOLD),
                    &theme,
                )
                .cursor_pointer()
                .hover(|el| el.bg(rgba(0xffffff2e)))
                .tooltip(move |_, cx| Tooltip::text(zoom.reset_hint(), cx))
                .child(format!("{}%", zoom.percent()))
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.set_stream_zoom(StreamZoom::default(), cx);
                })),
            )
            .child(
                button(
                    "stream-zoom-in",
                    Icon::ZoomIn,
                    diddy_i18n::t!("Zoom in"),
                    !zoom.is_at_max(),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.set_stream_zoom(this.stream.zoom.stepped_in(), cx);
                })),
            )
            .when(!full_screen, |el| {
                el.child(
                    button(
                        "stream-back",
                        Icon::Pin,
                        diddy_i18n::t!("Back to the grid (Esc)"),
                        true,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.focus = None;
                        cx.notify();
                    })),
                )
            })
            .child(
                button(
                    "stream-full-screen",
                    if full_screen {
                        Icon::FullscreenExit
                    } else {
                        Icon::Fullscreen
                    },
                    if full_screen {
                        diddy_i18n::t!("Exit full screen (Esc)")
                    } else {
                        diddy_i18n::t!("Full screen (F)")
                    },
                    true,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_stream_full_screen(&key, window, cx);
                })),
            )
            .children(member_id.filter(|_| !full_screen).map(|member_id| {
                button(
                    "stream-stop-watching",
                    Icon::EyeBlind,
                    diddy_i18n::t!("Stop watching"),
                    true,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.watch_share(member_id.clone(), false, cx);
                }))
            }))
            .into_any_element()
    }
}

/// `content` over the whole window.
pub(super) fn over_the_window(content: AnyElement, window: &Window) -> AnyElement {
    let size = window.viewport_size();
    deferred(
        anchored().position(point(px(0.), px(0.))).child(
            div()
                .w(size.width)
                .h(size.height)
                .bg(gpui::black())
                .occlude()
                .child(content),
        ),
    )
    .with_priority(1)
    .into_any_element()
}
