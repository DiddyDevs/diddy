//! The viewer on a phone: the picture as large as the screen, under the fingers
//! ([`crate::phone_model::flick`]), with a few round buttons over it that a tap takes away.

use std::sync::Arc;
use std::time::Duration;

use diddy_core::{MediaContent, MediaSourceRef};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, DispatchPhase, Div, EntityId, FontWeight,
    HitboxBehavior, Hsla, ImageSource, ObjectFit, PinchEvent, Pixels, Point, RenderImage, Stateful,
    Task, TouchDragEvent, TouchPhase, Window, canvas, div, hsla, linear_color_stop,
    linear_gradient, px,
};
use web_time::Instant;

use super::hand_over::{Goal, HandOver, sharing};
use super::{
    ImageViewer, ON_DARK, ON_DARK_SOFT, ViewerEntry, ViewerEvent, ViewerSource, credit_parts,
    save_status,
    thumbnails::{self, Thumbnail},
};
use crate::animations::{self, Moving, Reel};
use crate::audio_model::{audio_time, seek_fraction};
use crate::components::{Spinner, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::media_cache::{self, SaveState};
use crate::media_model::{PICTURE_RADIUS, fit_screen};
use crate::originals::{self, Original};
use crate::phone_model::TOUCH_TARGET;
use crate::phone_model::flick::{
    Beside, Did, Drawn, Flick, Frame, SECOND_TAP, Stage, backdrop, bars_opacity, beside, drawn,
    showing,
};
use crate::theme::{ActiveTheme as _, img};
use crate::video_model::Remedy;
use crate::video_player;
use crate::views::phone;
use crate::views::video_message::{self, Shown, paint_hook, position_bar};

/// The buttons and labels that lie on the picture itself.
const GLASS: Hsla = hsla(0., 0., 0.16, 0.72);

/// Loading is only worth a word once it takes this long.
const SLOW: Duration = Duration::from_millis(400);

/// In place of a picture of which nothing is there yet.
const EMPTY: Hsla = hsla(0., 0., 0.11, 1.);

/// The pictures whose thumbnails are loaded before they are needed.
const AHEAD: [isize; 4] = [1, -1, 2, -2];

/// Between the buttons and the edges of the screen.
const MARGIN: f32 = 16.;

#[derive(Default)]
pub(super) struct OnPhone {
    pub flick: Flick,
    /// Who draws the thumbnails, and which one is this picture's.
    source: Option<ViewerSource>,
    key: Option<String>,
    /// The message to reply to, and that this is wanted once the viewer is gone.
    reply_to: Option<String>,
    reply: bool,
    /// Where the picture comes from or goes to, asked once for each way.
    home: Option<Option<Thumbnail>>,
    /// The picture before this one, sharp until it is off the screen.
    before: Option<(MediaSourceRef, Original)>,
    /// Loading takes long.
    slow: bool,
    slow_timer: Option<Task<()>>,
    pub hand_over: HandOver,
}

impl OnPhone {
    pub fn opened(&mut self, entry: Option<&ViewerEntry>, source: &ViewerSource) {
        self.source = Some(source.clone());
        self.key = entry.map(|entry| entry.key.clone());
        self.reply_to = entry.and_then(|entry| entry.reply_to.clone());
    }

    pub fn refresh(&mut self, entry: &ViewerEntry) {
        self.key = Some(entry.key.clone());
        self.reply_to = entry.reply_to.clone();
    }

    /// `entry` takes the place of the picture `before`.
    pub fn turned(
        &mut self,
        entry: &ViewerEntry,
        before: Option<(MediaSourceRef, Original)>,
        cx: &mut Context<ImageViewer>,
    ) {
        self.refresh(entry);
        self.slow = false;
        self.slow_timer = None;
        self.forget_before(cx);
        self.before = before;
    }

    pub fn forget_before(&mut self, cx: &mut App) {
        if let Some((_, original)) = self.before.take() {
            cx.drop_image(original.image, None);
        }
    }

    /// Where the picture's thumbnail is, for the whole way there or back. While the viewer hides
    /// the room it can move.
    fn home(&mut self, hidden: bool) -> Option<Thumbnail> {
        if hidden {
            self.home = None;
            return None;
        }
        let (key, source) = (&self.key, &self.source);
        *self
            .home
            .get_or_insert_with(|| thumbnails::find(key.as_deref()?, source.as_ref()?.view()))
    }
}

/// What there is to draw of a picture.
struct Picture {
    image: Option<Arc<RenderImage>>,
    /// Its own size, `None` while nobody knows it.
    pixels: Option<(f32, f32)>,
}

impl ImageViewer {
    pub(super) fn on_phone(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let viewport = window.viewport_size();
        let screen = (f32::from(viewport.width), f32::from(viewport.height));
        let view = cx.entity_id();
        let video = self
            .is_video()
            .then(|| video_message::shown(&self.media, Some(view), cx));
        let (picture, failed) = self.picture(video.as_ref(), view, cx);
        let size = picture
            .pixels
            .map_or(screen, |pixels| fit_screen(pixels, screen));
        let flick = &mut self.phone.flick;
        flick.set_stage(Stage {
            screen,
            picture: size,
            zooms: video.is_none(),
        });
        let place = flick.frame(Instant::now(), cx.reduce_motion());
        if place.moving {
            window.request_animation_frame();
        }
        if flick.has_left() {
            // Not while everything is being drawn.
            cx.defer_in(window, Self::gone);
        }
        let zoom = flick.zoom();
        self.sharpen(size.0 * zoom * window.scale_factor(), cx);

        let black = backdrop(&place, screen);
        let home = self.phone.home(black >= 1.);
        let thumbnail = home.map(|home| (home.frame, PICTURE_RADIUS));
        let part = showing(&place, home.map(|home| home.seen), screen);
        let mut here = drawn(&place, size, screen, thumbnail);
        here.frame.left -= part.left;
        here.frame.top -= part.top;
        let beside = beside(&place).and_then(|(forward, place)| {
            let entry = self.gallery.beside(if forward { 1 } else { -1 })?.clone();
            let picture = self.neighbour(&entry.media, view, cx);
            let size = fit_screen(picture.pixels?, screen);
            Some(pictured(&drawn(&place, size, screen, None), picture.image))
        });
        if place.aside == 0. {
            // Those next to it are there before a finger asks for them.
            for by in AHEAD {
                if let Some(entry) = self.gallery.beside(by).cloned() {
                    self.neighbour(&entry.media, view, cx);
                }
            }
            if self.phone.before.is_some() {
                cx.defer_in(window, |this, _, cx| this.phone.forget_before(cx));
            }
        }
        let loading = video.is_none() && !failed && self.is_loading(cx);
        self.time_loading(loading, cx);

        let bars = bars_opacity(&place, screen);
        let root = v_flex()
            .id("image-viewer")
            .track_focus(&self.focus)
            .key_context("ImageViewer")
            .on_key_down(cx.listener(Self::on_key))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .overflow_hidden()
            .occlude()
            .text_color(ON_DARK)
            // The picture was taken out of the room, so it is not there as well.
            .children(home.map(|home| framed(&home.seen).bg(cx.theme().background)))
            .child(phone::dim(gpui::black().opacity(black)))
            .child(self.fingers(screen, cx))
            .children(beside)
            .child(
                framed(&part).overflow_hidden().child(
                    pictured(&here, picture.image)
                        .when(video.is_some(), |el| el.bg(gpui::black()))
                        .when(video.as_ref().is_some_and(|video| video.active), |el| {
                            el.child(paint_hook(&self.media))
                        }),
                ),
            )
            .when(place.open >= 1. && place.aside == 0., |el| {
                el.children(video.as_ref().and_then(|video| self.play_button(video, cx)))
            })
            .when(bars > 0.01, |el| {
                // Those that are on their way out are not pressed any more.
                let live = self.phone.flick.bars_show() && !self.phone.flick.is_leaving();
                el.child(
                    self.bar_above(bars, live, window, cx)
                        .opacity(bars)
                        .when(live, |el| el.occlude()),
                )
                .child(
                    self.bar_below(video.as_ref(), bars, live, window, cx)
                        .opacity(bars)
                        .when(live, |el| el.occlude()),
                )
            })
            .children(self.note_over_bar(failed, video.as_ref(), cx));
        focus::trap(root, &self.focus).into_any_element()
    }

    /// The picture on screen, and whether it cannot be loaded.
    fn picture(
        &self,
        video: Option<&Shown>,
        view: EntityId,
        cx: &mut Context<Self>,
    ) -> (Picture, bool) {
        let mut failed = matches!(self.original, Some(Err(())));
        let mut image = video.and_then(|video| video.frame.clone());
        let mut pixels = declared(&self.media);
        if let Some(Ok(original)) = &self.original {
            let (width, height) = original.natural;
            pixels = Some((width as f32, height as f32));
            image = Some(original.image.clone());
        }
        if self.media.animated && video.is_none() {
            let reel = Reel::Viewer(self.media.source.clone());
            match animations::moving(&reel, u32::MAX, Some(view), cx) {
                Moving::Ready(frame) => {
                    pixels = Some(pixels_of(&frame));
                    image = Some(frame);
                }
                Moving::Failed => failed = true,
                Moving::Loading => {}
            }
        }
        let picture = if image.is_some() {
            Picture {
                pixels: pixels.or_else(|| image.as_deref().map(pixels_of)),
                image,
            }
        } else {
            thumbnail(&self.media, view, cx)
        };
        (picture, failed)
    }

    /// A picture beside the one on screen.
    fn neighbour(&self, media: &MediaContent, view: EntityId, cx: &mut Context<Self>) -> Picture {
        if let Some((source, original)) = &self.phone.before
            && *source == media.source
        {
            let (width, height) = original.natural;
            return Picture {
                image: Some(original.image.clone()),
                pixels: Some((width as f32, height as f32)),
            };
        }
        thumbnail(media, view, cx)
    }

    fn is_loading(&self, cx: &mut Context<Self>) -> bool {
        if self.media.animated {
            let reel = Reel::Viewer(self.media.source.clone());
            let view = Some(cx.entity_id());
            matches!(
                animations::moving(&reel, u32::MAX, view, cx),
                Moving::Loading
            )
        } else {
            self.original.is_none()
        }
    }

    fn time_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        if !loading {
            self.phone.slow = false;
            self.phone.slow_timer = None;
        } else if !self.phone.slow && self.phone.slow_timer.is_none() {
            self.phone.slow_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SLOW).await;
                this.update(cx, |this, cx| {
                    this.phone.slow = true;
                    cx.notify();
                })
                .ok();
            }));
        }
    }

    /// Loads a picture that failed once more.
    pub(super) fn try_again(&mut self, window: &Window, cx: &mut Context<Self>) {
        // One that does not play may still have a first frame.
        self.media.animated = false;
        self.sharpened = false;
        let side = originals::side_in(window);
        (self.original, self._loading) = super::load_original(&self.media, side, cx);
        cx.notify();
    }

    /// It has flown back.
    fn gone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(ViewerEvent::Closed);
        if self.phone.reply
            && let (Some(source), Some(event)) = (&self.phone.source, &self.phone.reply_to)
        {
            let (source, event) = (source.clone(), event.clone());
            // Once nothing lies over the message field.
            window.defer(cx, move |window, cx| source.reply_to(&event, window, cx));
        }
    }

    /// Slides on to the next or the previous picture without a finger.
    pub(super) fn turn(&mut self, forward: bool, window: &Window, cx: &mut Context<Self>) {
        if self.gallery.can_step(forward) && !self.phone.flick.is_leaving() {
            self.phone.flick.turn(forward);
            self.step(forward, window, cx);
        }
    }

    /// The whole screen as what the fingers move. The bars lie over it.
    fn fingers(&self, screen: (f32, f32), cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let from_middle = move |at: Point<Pixels>| {
            (
                f32::from(at.x) - screen.0 / 2.,
                f32::from(at.y) - screen.1 / 2.,
            )
        };
        let (dragged, pinched) = (cx.weak_entity(), cx.weak_entity());
        let listen = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if event.phase == TouchPhase::Started {
                        if !hitbox.is_hovered(window) {
                            return;
                        }
                        // The whole touch is ours, taps included.
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                    dragged
                        .update(cx, |this, cx| {
                            this.touched(event, from_middle(event.position), window, cx)
                        })
                        .ok();
                });
                window.on_mouse_event(move |event: &PinchEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        let at = from_middle(event.position);
                        pinched
                            .update(cx, |this, cx| {
                                this.phone.flick.pinch(event.phase, 1. + event.delta, at);
                                cx.notify();
                            })
                            .ok();
                    }
                });
            },
        )
        .size_full();
        div()
            .id("viewer-fingers")
            .absolute()
            .inset_0()
            .child(listen)
            // With a mouse in a narrow window; fingers never get here.
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.tapped(from_middle(event.position()), cx)
            }))
    }

    fn touched(
        &mut self,
        event: &TouchDragEvent,
        at: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moved = event.position - event.start_position;
        let beside = Beside {
            previous: self.gallery.can_step(false),
            next: self.gallery.can_step(true),
        };
        let did = self.phone.flick.touch(
            event.phase,
            (moved.x.into(), moved.y.into()),
            beside,
            Instant::now(),
        );
        match did {
            Some(Did::Next) => self.step(true, window, cx),
            Some(Did::Previous) => self.step(false, window, cx),
            Some(Did::Tap) => self.tapped(at, cx),
            None => {}
        }
        cx.notify();
    }

    fn tapped(&mut self, at: (f32, f32), cx: &mut Context<Self>) {
        if let Some(tap) = self.phone.flick.tapped(at) {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SECOND_TAP).await;
                this.update(cx, |this, cx| {
                    this.phone.flick.tap_over(tap);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// Close, and who sent it when.
    fn bar_above(
        &self,
        opacity: f32,
        live: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let this = cx.weak_entity();
        let close = viewer_button(
            "viewer-close",
            Icon::Cross,
            diddy_i18n::t!("Close"),
            opacity,
            live,
        )
        .render(window, cx, move |_, cx| {
            this.update(cx, |this, cx| this.close(cx)).ok();
        })
        .unwrap_or_else(|| {
            round("viewer-close", Icon::Cross, true)
                .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                .into_any_element()
        });
        let (sender, date) = credit_parts(self.credit.as_ref());
        let title = v_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .children(sender.map(|sender| {
                line(15., 20., ON_DARK)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(sender.to_owned())
            }))
            .children(date.map(|date| line(12., 16., ON_DARK_SOFT).child(date)));
        h_flex()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .pt(phone::insets().top + px(6.))
            .pb(px(28.))
            .px(px(MARGIN))
            .gap(px(12.))
            .bg(shade(180.))
            .child(close)
            .child(title)
            // As wide as the button, so that the name is in the middle.
            .child(div().flex_none().w(px(TOUCH_TARGET)))
    }

    /// Share, save, which one of how many, and reply; over them the controls of a video.
    fn bar_below(
        &self,
        video: Option<&Shown>,
        opacity: f32,
        live: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme().clone();
        let shares = sharing(cx).is_some();
        let under_way = self.phone.hand_over.task.as_ref().map(|(goal, _)| *goal);
        let mut hands = |id, glyph, goal| {
            if under_way == Some(goal) {
                return busy().into_any_element();
            }
            let label = match goal {
                Goal::Share => diddy_i18n::t!("Share"),
                Goal::Photos => diddy_i18n::t!("Save"),
            };
            let this = cx.weak_entity();
            let button = viewer_button(id, glyph, label, opacity, live && under_way.is_none());
            if let Some(button) = button.render(window, cx, move |window, cx| {
                // A share popover on an iPad needs the bounds of its source button.
                let side = px(TOUCH_TARGET);
                let top = window.viewport_size().height
                    - phone::home_indicator().max(px(10.))
                    - px(6.)
                    - side;
                let from = Bounds::new(gpui::point(px(MARGIN), top), gpui::size(side, side));
                this.update(cx, |this, cx| this.hand_over(goal, from, cx))
                    .ok();
            }) {
                return button;
            }
            round(id, glyph, under_way.is_none())
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    let half = px(TOUCH_TARGET / 2.);
                    let from = Bounds::centered_at(event.position(), gpui::size(half, half));
                    this.hand_over(goal, from, cx)
                }))
                .into_any_element()
        };
        let share = shares.then(|| hands("viewer-share", Icon::Share, Goal::Share));
        let save = if shares {
            hands("viewer-save", Icon::Download, Goal::Photos)
        } else {
            // A narrow window of a computer.
            let state = media_cache::save_state(&self.media.source, cx);
            let saving = state.as_ref().is_some_and(SaveState::is_saving);
            let media = self.media.clone();
            round("viewer-save", Icon::Download, !saving)
                .on_click(move |_, _, cx| media_cache::save(&media, cx))
                .into_any_element()
        };
        let reply = self.phone.reply_to.is_some().then(|| {
            let this = cx.weak_entity();
            let reply = |this: &mut Self, cx: &mut Context<Self>| {
                this.phone.reply = true;
                this.close(cx);
            };
            viewer_button(
                "viewer-reply",
                Icon::ReplyArrow,
                diddy_i18n::t!("Reply"),
                opacity,
                live,
            )
            .render(window, cx, move |_, cx| {
                this.update(cx, reply).ok();
            })
            .unwrap_or_else(|| {
                round("viewer-reply", Icon::ReplyArrow, true)
                    .on_click(cx.listener(move |this, _, _, cx| reply(this, cx)))
                    .into_any_element()
            })
        });
        let position =
            self.gallery
                .position()
                .filter(|(_, count)| *count > 1)
                .map(|(at, count)| {
                    diddy_i18n::t!("{{index}} of {{count}}", index = at + 1, count = count)
                });
        let state = media_cache::save_state(&self.media.source, cx);
        let status = save_status(&state, &theme).filter(|_| !shares);
        v_flex()
            .children(media_cache::watch_save(&state))
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .px(px(MARGIN))
            .pt(px(28.))
            .pb(phone::home_indicator().max(px(10.)) + px(6.))
            .gap(px(12.))
            .bg(shade(0.))
            .children(status.map(|(text, color)| line(13., 18., color).text_center().child(text)))
            .children(video.map(|video| self.film_controls(video, cx)))
            .child(
                h_flex()
                    .relative()
                    .h(px(TOUCH_TARGET))
                    .justify_between()
                    .children(position.map(|position| {
                        h_flex()
                            .absolute()
                            .inset_0()
                            .justify_center()
                            .child(line(13., 18., ON_DARK_SOFT).child(position))
                    }))
                    .child(h_flex().gap(px(12.)).children(share).child(save))
                    .children(reply),
            )
    }

    /// What is wrong or takes long, in the middle over the lower bar.
    fn note_over_bar(
        &self,
        failed: bool,
        video: Option<&Shown>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.phone.flick.is_leaving() {
            return None;
        }
        let problem = video.and_then(|video| video.error.clone());
        let note = if let Some(said) = &self.phone.hand_over.said {
            pill().child(line(15., 20., ON_DARK).child(said.clone()))
        } else if let Some(failure) = problem {
            let text = failure.title(media_cache::OPENS_OTHER_APPS);
            pill().child(
                div()
                    .min_w_0()
                    .py(px(8.))
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .child(text),
            )
        } else if failed {
            pill()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .child(diddy_i18n::t!("Could not load the full picture.")),
                )
                .child(
                    h_flex()
                        .id("viewer-again")
                        .flex_none()
                        .h(px(TOUCH_TARGET))
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .occlude()
                        .active(|el| el.opacity(0.5))
                        .child(diddy_i18n::t!("Try again"))
                        .on_click(cx.listener(|this, _, window, cx| this.try_again(window, cx))),
                )
        } else if self.phone.slow {
            pill()
                .size(px(TOUCH_TARGET))
                .px_0()
                .justify_center()
                .child(Spinner::new().size(px(20.)).color(ON_DARK))
        } else {
            return None;
        };
        let above_bar = if video.is_some() { 132. } else { 76. };
        Some(
            h_flex()
                .absolute()
                .left_0()
                .right_0()
                .bottom(phone::home_indicator() + px(above_bar))
                .px(px(MARGIN))
                .justify_center()
                .child(note),
        )
    }

    /// The button in the middle of a video that does not run.
    fn play_button(&self, video: &Shown, cx: &mut Context<Self>) -> Option<Div> {
        let runs = video.active && !video.paused;
        if runs && !video.loading {
            return None;
        }
        let sign = match &video.error {
            Some(failure) => match failure.remedy(media_cache::OPENS_OTHER_APPS)? {
                Remedy::OtherPlayer => icon(Icon::External, px(28.)),
                Remedy::TryAgain => icon(Icon::Reload, px(28.)),
            },
            None => icon(Icon::Play, px(32.)).filled(true),
        };
        let glyph = if video.loading {
            Spinner::new()
                .size(px(28.))
                .color(ON_DARK)
                .into_any_element()
        } else {
            sign.color(ON_DARK).into_any_element()
        };
        let button = h_flex()
            .id("viewer-play-big")
            .size(px(72.))
            .justify_center()
            .rounded_full()
            .bg(GLASS)
            .occlude()
            .active(|el| el.opacity(0.6))
            .child(glyph)
            .on_click(cx.listener(|this, _, _, cx| this.play_or_pause(cx)));
        Some(h_flex().absolute().inset_0().justify_center().child(button))
    }

    /// The bars go with the film and come back when it stops.
    fn play_or_pause(&mut self, cx: &mut Context<Self>) {
        let video = video_message::shown(&self.media, Some(cx.entity_id()), cx);
        let runs = video.active && !video.paused;
        self.phone.flick.show_bars(runs || video.error.is_some());
        video_message::press(&self.media, video.error.as_ref(), cx);
        cx.notify();
    }

    fn film_controls(&self, video: &Shown, cx: &mut Context<Self>) -> Div {
        let muted = video_player::muted(cx);
        let glyph = |id: &'static str, glyph: Icon| {
            h_flex()
                .id(id)
                .flex_none()
                .size(px(TOUCH_TARGET))
                .justify_center()
                .active(|el| el.opacity(0.5))
                .child(icon(glyph, px(22.)).filled(true).color(ON_DARK))
        };
        let play = if video.active && !video.paused {
            Icon::Pause
        } else {
            Icon::Play
        };
        let sound = if muted {
            Icon::VolumeMute
        } else {
            Icon::VolumeHigh
        };
        h_flex()
            .h(px(TOUCH_TARGET))
            .rounded_full()
            .bg(GLASS)
            .child(
                glyph("viewer-play", play)
                    .on_click(cx.listener(|this, _, _, cx| this.play_or_pause(cx))),
            )
            .child(
                h_flex()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(position_bar(&self.media, video.fraction))
                    .child(scrub(&self.media)),
            )
            .child(
                line(12., 16., ON_DARK_SOFT)
                    .flex_none()
                    .pl(px(12.))
                    .child(audio_time(video.position, video.duration)),
            )
            .child(glyph("viewer-mute", sound).on_click(|_, _, cx| video_player::toggle_mute(cx)))
    }
}

/// Lets a finger seek along the bar.
fn scrub(media: &MediaContent) -> impl IntoElement + use<> {
    let media = media.clone();
    canvas(
        |bounds, _, _| bounds,
        move |bounds, _, window, _| {
            window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let at = seek_fraction(
                    event.position.x.into(),
                    bounds.left().into(),
                    bounds.size.width.into(),
                );
                match event.phase {
                    TouchPhase::Started => {
                        if bounds.contains(&event.start_position) {
                            window.prevent_default();
                            cx.stop_propagation();
                            video_player::begin_scrub(&media.source, at, cx);
                        }
                    }
                    TouchPhase::Moved => video_player::move_scrub(&media.source, at, cx),
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        video_player::end_scrub(&media, at, cx)
                    }
                }
            });
        },
    )
    .absolute()
    .size_full()
}

/// What the timeline shows of it, which is there at once, else its blur.
fn thumbnail(media: &MediaContent, view: EntityId, cx: &mut App) -> Picture {
    let view = Some(view);
    let preview = media.preview.as_ref();
    let playing = preview.filter(|_| media.animated).and_then(|preview| {
        let reel = Reel::Media((preview.source.clone(), preview.format));
        let side = crate::preview_shrink::side();
        match animations::moving(&reel, side, view, cx) {
            Moving::Ready(frame) => Some(frame),
            _ => None,
        }
    });
    let image = playing.or_else(|| {
        let preview = preview.filter(|_| !media.animated)?;
        media_cache::preview(preview, view, cx)
    });
    let pixels = declared(media).or_else(|| image.as_deref().map(pixels_of));
    let image = image.or_else(|| {
        let hash = media.blurhash.as_deref()?;
        media_cache::blurhash_image(hash, pixels?, cx)
    });
    Picture { image, pixels }
}

/// The size its sender says it has.
pub(super) fn declared(media: &MediaContent) -> Option<(f32, f32)> {
    match (media.width, media.height) {
        (Some(width), Some(height)) if width > 0 && height > 0 => {
            Some((width as f32, height as f32))
        }
        _ => None,
    }
}

pub(super) fn pixels_of(image: &RenderImage) -> (f32, f32) {
    let size = image.size(0);
    (size.width.0 as f32, size.height.0 as f32)
}

fn framed(frame: &Frame) -> Div {
    div()
        .absolute()
        .left(px(frame.left))
        .top(px(frame.top))
        .w(px(frame.width))
        .h(px(frame.height))
}

/// The picture where it is drawn, an empty one until there is anything of it.
fn pictured(drawn: &Drawn, image: Option<Arc<RenderImage>>) -> Div {
    let radius = px(drawn.radius);
    framed(&drawn.frame)
        .opacity(drawn.opacity)
        .rounded(radius)
        .map(|el| match image {
            Some(image) => el.child(
                img(ImageSource::Render(image))
                    .rounded(radius)
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            ),
            None => el.bg(EMPTY),
        })
}

/// One line of text of these sizes in points.
fn line(size: f32, height: f32, color: Hsla) -> Div {
    div()
        .max_w_full()
        .truncate()
        .text_size(px(size))
        .line_height(px(height))
        .text_color(color)
}

/// The viewer is dark even when the app is light. UIKit draws on a separate layer,
/// so it needs the opacity of the viewer's bars as well.
fn viewer_button(
    id: &'static str,
    glyph: Icon,
    label: &'static str,
    opacity: f32,
    enabled: bool,
) -> phone::glass::Button {
    let mut button = phone::glass::Button::new(id, glyph, label);
    button.tint = Some(ON_DARK);
    button.dark = Some(true);
    button.opacity = opacity;
    button.enabled = enabled;
    button
}

/// A round button on the picture.
pub(in crate::views) fn round(id: &'static str, glyph: Icon, enabled: bool) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_none()
        .size(px(TOUCH_TARGET))
        .justify_center()
        .rounded_full()
        .bg(GLASS)
        .text_color(ON_DARK)
        .when(!enabled, |el| el.opacity(0.5))
        .active(|el| el.opacity(0.6))
        .child(icon(glyph, px(22.)))
}

/// In place of a button whose work takes a moment.
fn busy() -> Div {
    h_flex()
        .flex_none()
        .size(px(TOUCH_TARGET))
        .justify_center()
        .rounded_full()
        .bg(GLASS)
        .child(Spinner::new().size(px(20.)).color(ON_DARK))
}

fn pill() -> Div {
    h_flex()
        .max_w_full()
        .min_h(px(TOUCH_TARGET))
        .px(px(16.))
        .gap(px(16.))
        .rounded(px(TOUCH_TARGET / 2.))
        .bg(GLASS)
}

/// Darkens a picture that reaches under the bars, so that one can read them.
fn shade(angle: f32) -> gpui::Background {
    linear_gradient(
        angle,
        linear_color_stop(gpui::black().opacity(0.55), 0.),
        linear_color_stop(gpui::black().opacity(0.), 1.),
    )
}

/// The bar over a document, whose name matters, between its [`round`] buttons.
pub(in crate::views) fn document_bar(
    title: String,
    credit: String,
    status: Option<(String, Hsla)>,
    close: Stateful<Div>,
    action: Stateful<Div>,
) -> Div {
    let (under, color) = status.unwrap_or((credit, ON_DARK_SOFT));
    h_flex()
        .flex_none()
        .px(px(MARGIN))
        .py(px(6.))
        .gap(px(12.))
        .child(close)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .child(
                    line(15., 20., ON_DARK)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(line(12., 16., color).child(under)),
        )
        .child(action)
}
