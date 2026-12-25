//! The picture viewer under the fingers of a phone, see [`crate::phone_model::flick`].

use gpui::prelude::*;
use gpui::{
    ClickEvent, Context, DispatchPhase, PinchEvent, ScrollEvent, ScrollSource, Window, canvas, div,
    px,
};
use web_time::Instant;

use super::ImageViewer;
use crate::media_model::{is_fitted, pinch, within_edges};
use crate::phone_model::flick::{Beside, Flicked, Place};

/// How large a double tap makes a picture.
const DOUBLE_TAP: f32 = 2.5;

impl ImageViewer {
    /// Where the picture is while it is flicked aside or away.
    pub(super) fn phone_place(
        &mut self,
        phone: bool,
        area: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Place {
        self.flick.set_size(area);
        let place = self.flick.frame(Instant::now(), cx.reduce_motion());
        if phone && (place.moving || self.flick.is_leaving()) {
            window.request_animation_frame();
        }
        if let Some(flicked) = self.flick.take() {
            // Not while everything is being drawn.
            cx.defer_in(window, move |this, window, cx| match flicked {
                Flicked::Next => this.step(true, window, cx),
                Flicked::Previous => this.step(false, window, cx),
                Flicked::PutAway => this.close(cx),
            });
        }
        place
    }

    /// The whole screen as what the fingers move: under the picture, whose own presses come
    /// first.
    pub(super) fn fingers(
        &self,
        size: (f32, f32),
        area: (f32, f32),
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (scrolled, pinched) = (cx.weak_entity(), cx.weak_entity());
        let listen = canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &ScrollEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble || event.source != ScrollSource::Touch {
                        return;
                    }
                    let delta = event.delta.pixel_delta(px(20.));
                    let delta = (delta.x.into(), delta.y.into());
                    scrolled
                        .update(cx, |this, cx| {
                            if is_fitted(this.zoom) {
                                let beside = Beside {
                                    previous: this.gallery.can_step(false),
                                    next: this.gallery.can_step(true),
                                };
                                let now = Instant::now();
                                this.flick.step(event.touch_phase, delta, beside, now);
                            } else {
                                let pan = (this.pan.0 + delta.0, this.pan.1 + delta.1);
                                this.pan = within_edges(pan, size, area);
                            }
                            cx.notify();
                        })
                        .ok();
                });
                window.on_mouse_event(move |event: &PinchEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let at = (
                        f32::from(event.position.x) - area.0 / 2.,
                        f32::from(event.position.y) - area.1 / 2.,
                    );
                    pinched
                        .update(cx, |this, cx| {
                            if !this.is_video() {
                                (this.zoom, this.pan) =
                                    pinch(this.zoom, this.pan, 1. + event.delta, at);
                                cx.notify();
                            }
                        })
                        .ok();
                });
            },
        )
        .absolute()
        .size_0();
        div()
            .id("viewer-fingers")
            .absolute()
            .inset_0()
            .child(listen)
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| this.tapped(event, cx)))
    }

    /// A tap takes the bars off the picture and brings them back, a second one zooms.
    pub(super) fn tapped(&mut self, event: &ClickEvent, cx: &mut Context<Self>) {
        self.bare = !self.bare;
        if event.click_count() == 2 && !self.is_video() {
            let zoom = if is_fitted(self.zoom) { DOUBLE_TAP } else { 1. };
            self.set_zoom(zoom, cx);
        }
        cx.notify();
    }
}
