//! A picture or video over the whole window.

mod hand_over;
mod on_phone;
pub(crate) mod thumbnails;

use std::collections::HashSet;
use std::time::Duration;

use crate::theme::img;
use diddy_core::{
    EventContent, FetchFormat, ItemKind, MediaContent, MediaKind, MediaSourceRef, RoomPermissions,
    TimelineFilter, TimelineItem,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, CursorStyle, Div, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, FontWeight, Hsla, ImageSource, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, PinchEvent, Pixels, Point, ScrollEvent, ScrollSource,
    SharedString, Stateful, Window, div, hsla, px,
};

use super::media_message::play_failure;
use super::video_message::{self, Shown, big_play_button, failure_cover, paint_hook, position_bar};
use crate::animations::{self, Moving, Reel};
use crate::audio_model::audio_time;
use crate::call_state::wheel_zoom_factor;
use crate::components::{Spinner, Tooltip, focus, h_flex, icon, v_flex};
use crate::copy_picture;
use crate::failed_action::FailedAction;
use crate::icons::Icon;
use crate::media_cache::{self, SaveState};
use crate::media_model::{
    ZOOM_MAX, double_click_zoom, fit_within, is_fitted, pan_by, picture_origin, step_zoom,
    toggle_zoom, within_edges, worth_preparing, zoom_at, zoom_label, zoom_limit,
};
use crate::message_model::Available;
use crate::originals::{self, Original};
use crate::settings as prefs;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs};
use crate::timeline_model::{is_shown, local_header_time_label};
use crate::video_model::{play_label, skip_fraction};
use crate::video_player;
use crate::viewer_gallery_model::{Gallery, find, picture_key};
use crate::views::phone;
use crate::views::thread_panel::ThreadPanel;
use crate::views::timeline::TimelineView;
use crate::views::titlebar;
use on_phone::OnPhone;

pub enum ViewerEvent {
    Closed,
}

/// Space kept free around the picture: the bar on top, the control pill below.
const TOP: f32 = 68.;
const BOTTOM: f32 = 76.;
const SIDE: f32 = 56.;
/// The viewers are always dark, in every theme.
pub(super) const ON_DARK: Hsla = hsla(0., 0., 1., 0.92);
pub(super) const ON_DARK_SOFT: Hsla = hsla(0., 0., 1., 0.62);
/// The dark stage the viewers show their content on.
pub(super) const STAGE: Hsla = hsla(0., 0., 0.04, 0.93);

pub(super) use on_phone::{document_bar, round};

pub use crate::viewer_gallery_model::{Credit, ViewerEntry, credit_of};

/// The timeline a viewer is opened from, for its names, dates and arrows.
#[derive(Clone)]
pub enum ViewerSource {
    /// The room's timeline, and the room it showed then.
    Room(Entity<TimelineView>, Option<String>),
    Thread(Entity<ThreadPanel>),
}

impl ViewerSource {
    pub fn room(timeline: Entity<TimelineView>, cx: &App) -> Self {
        let room = timeline.read(cx).room_id().map(str::to_owned);
        Self::Room(timeline, room)
    }

    /// The files it shows now; none once it shows another room.
    pub fn entries(&self, cx: &App) -> Vec<ViewerEntry> {
        match self {
            Self::Room(timeline, room) => room_entries(timeline.read(cx), room.as_deref()),
            Self::Thread(panel) => panel.read(cx).viewer_entries(),
        }
    }
}

impl ViewerSource {
    /// The view that draws the thumbnails.
    fn view(&self) -> EntityId {
        match self {
            Self::Room(timeline, _) => timeline.entity_id(),
            Self::Thread(panel) => panel.entity_id(),
        }
    }

    /// Begins a reply to the message, if the room is still open.
    fn reply_to(&self, event_id: &str, window: &mut Window, cx: &mut App) {
        match self {
            Self::Room(timeline, _) => {
                timeline.update(cx, |timeline, cx| timeline.reply_to(event_id, cx))
            }
            Self::Thread(panel) => {
                panel.update(cx, |panel, cx| panel.reply_to(event_id, window, cx))
            }
        }
    }
}

fn room_entries(timeline: &TimelineView, room: Option<&str>) -> Vec<ViewerEntry> {
    if timeline.room_id() == room {
        timeline.viewer_entries()
    } else {
        Vec::new()
    }
}

/// The files of the messages a timeline shows, oldest first.
pub fn viewer_entries(
    items: &[TimelineItem],
    filter: &TimelineFilter,
    permissions: RoomPermissions,
) -> Vec<ViewerEntry> {
    items
        .iter()
        .enumerate()
        .filter_map(|(ix, item)| {
            let ItemKind::Event(event) = &item.kind else {
                return None;
            };
            let EventContent::Media(media) = &event.content else {
                return None;
            };
            is_shown(items, ix, filter).then(|| ViewerEntry {
                media: MediaContent::clone(media),
                credit: Credit {
                    sender: event.sender.name.clone(),
                    timestamp_ms: event.timestamp_ms,
                },
                event_id: event.event_id.clone(),
                item_id: item.id.clone(),
                key: picture_key(event, media),
                reply_to: Available::for_event(event, permissions, false)
                    .reply
                    .then(|| event.event_id.clone())
                    .flatten(),
            })
        })
        .collect()
}

/// The line under a viewer's title: "Mia · 10:17 PM · 3 of 12".
pub(super) fn credit_line(
    sender: Option<&str>,
    date: Option<&str>,
    position: Option<(usize, usize)>,
) -> String {
    let position = position
        .filter(|(_, count)| *count > 1)
        .map(|(at, count)| diddy_i18n::t!("{{index}} of {{count}}", index = at + 1, count = count));
    [
        sender.map(str::to_owned),
        date.filter(|date| !date.is_empty()).map(str::to_owned),
        position,
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

/// The sender and date of `credit` for [`credit_line`].
pub(super) fn credit_parts(credit: Option<&Credit>) -> (Option<&str>, Option<String>) {
    (
        credit.map(|credit| credit.sender.as_str()),
        credit.map(|credit| local_header_time_label(credit.timestamp_ms)),
    )
}

/// A round 32 px icon button on the dark material, with its tooltip.
pub(super) fn bar_button(
    id: &'static str,
    glyph: Icon,
    tooltip: &'static str,
    theme: &Theme,
) -> Stateful<Div> {
    focus::control(round_button(id, glyph), theme)
        .cursor_pointer()
        .hover(|el| el.bg(hsla(0., 0., 1., 0.14)))
        .tooltip(move |_, cx| Tooltip::text(tooltip, cx))
}

/// The bar at the top of a viewer: what it shows and who sent it, and what one
/// can do with it on the right. Where the window's buttons sit on the bar's
/// left end, the name is centred between them and the actions, else it starts
/// at the left. A click on the bar does not close the viewer.
pub(super) fn top_bar(
    title: String,
    credit: String,
    status: Option<(String, Hsla)>,
    actions: Vec<AnyElement>,
) -> Div {
    let buttons = titlebar::window_buttons_room(titlebar::OVERLAY);
    let name = v_flex()
        .min_w_0()
        .map(|el| match buttons {
            Some(_) => el.text_center(),
            None => el.flex_1(),
        })
        .child(
            div()
                .truncate()
                .text_size(fs(14.))
                .line_height(fs(19.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .when(!credit.is_empty(), |el| {
            el.child(
                div()
                    .truncate()
                    .text_size(fs(font_size::CAPTION))
                    .line_height(fs(16.))
                    .text_color(ON_DARK_SOFT)
                    .child(credit),
            )
        })
        .children(status.map(|(text, color)| {
            div()
                .truncate()
                .text_size(fs(font_size::CAPTION))
                .text_color(color)
                .child(text)
        }));
    h_flex()
        .flex_none()
        .min_h(fs(56.))
        .pr(px(12.))
        .py(px(8.))
        .gap(px(4.))
        .text_color(ON_DARK)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .map(|el| match buttons {
            // Both ends grow alike, which keeps the name in the middle of the
            // window until it needs their room.
            Some(room) => el
                .pl(px(12.))
                .child(div().flex_1().min_w(px(room - 12.)))
                .child(name)
                .child(
                    h_flex()
                        .flex_1()
                        .justify_end()
                        .gap(px(4.))
                        .children(actions),
                ),
            None => el.pl(px(20.)).child(name).children(actions),
        })
}

/// How long the bar says how a copy went.
const COPY_NOTE_STAYS: Duration = Duration::from_millis(2500);

/// Where "Copy Picture" in the viewer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CopyNote {
    Copying,
    Copied,
    Failed,
}

impl CopyNote {
    fn after(result: &anyhow::Result<()>) -> Self {
        if result.is_ok() {
            Self::Copied
        } else {
            Self::Failed
        }
    }

    /// The line for the bar and its colour.
    fn status(self, theme: &Theme) -> (String, Hsla) {
        let (text, color) = match self {
            Self::Copying => (diddy_i18n::t!("Copying…"), ON_DARK_SOFT),
            Self::Copied => (diddy_i18n::t!("Picture copied"), theme.success),
            Self::Failed => (diddy_i18n::t!("Could not copy the picture"), theme.danger),
        };
        (text.to_owned(), color)
    }
}

/// What a save of the file says, for the bar.
pub(super) fn save_status(state: &Option<SaveState>, theme: &Theme) -> Option<(String, Hsla)> {
    super::media_message::download_status(state, theme, ON_DARK_SOFT)
}

/// The original of a picture as far as it is there, and the task that brings
/// the rest. A video's file is not a picture: its poster stands in. One that
/// may move is played ([`animations`]) instead of decoded as a whole.
fn load_original(
    media: &MediaContent,
    side: u32,
    cx: &mut Context<ImageViewer>,
) -> (Option<Result<Original, ()>>, Option<gpui::Task<()>>) {
    if media.kind == MediaKind::Video || media.animated {
        return (None, None);
    }
    let loading = originals::load(&media.source, side, cx);
    // Already there when the pointer rested on the picture.
    let original = originals::finished(&loading).map(|image| image.ok_or(()));
    let task = original.is_none().then(|| {
        cx.spawn(async move |this, cx| {
            let image = loading.await;
            let _ = this.update(cx, |this, cx| {
                this.show(image.ok_or(()), cx);
            });
        })
    });
    (original, task)
}

/// The last frame of a computer's viewer, for what the pointer does over it.
#[derive(Clone, Copy)]
struct Stage {
    /// The picture's size at "fit".
    fitted: (f32, f32),
    /// Its own size in logical pixels, zero while nobody knows it.
    natural: (f32, f32),
    /// The room it has.
    area: (f32, f32),
}

impl Stage {
    fn limit(&self) -> f32 {
        zoom_limit(self.fitted.0, self.natural.0)
    }

    /// `at`, a place in the window, relative to the middle of the area.
    fn off_middle(&self, at: Point<Pixels>) -> (f32, f32) {
        (
            f32::from(at.x) - SIDE - self.area.0 / 2.,
            f32::from(at.y) - TOP - self.area.1 / 2.,
        )
    }
}

pub struct ImageViewer {
    media: MediaContent,
    /// Decoded; belongs to this overlay, not the session cache.
    original: Option<Result<Original, ()>>,
    /// Zooming in asked for every pixel of the original.
    sharpened: bool,
    /// Closing the viewer drops it: nothing is decoded for a closed one.
    _loading: Option<gpui::Task<()>>,
    focus: FocusHandle,
    /// Zoom relative to the fitted picture: 1 is "fit".
    zoom: f32,
    /// How far a zoomed picture was dragged from the centre.
    pan: (f32, f32),
    /// Where the mouse was while the picture is being dragged.
    drag: Option<Point<Pixels>>,
    /// The picture was clicked once, so that a second click on it is a double click. The first
    /// click of a double click on a message only opens the viewer.
    clicked: bool,
    stage: Option<Stage>,
    /// The side the last step went to. Older pictures at first.
    forward: bool,
    /// The originals beside the shown picture that were asked for already.
    fetched_ahead: HashSet<MediaSourceRef>,
    credit: Option<Credit>,
    /// The pictures the arrows step through.
    gallery: Gallery,
    /// What the bar says about "Copy Picture", of the shown picture.
    copy_note: Option<CopyNote>,
    /// Counts copies and steps, so that only the latest copy's news is shown.
    copy_round: u64,
    /// What a phone has instead of the zoom, the arrows and the mouse.
    phone: OnPhone,
}

impl EventEmitter<ViewerEvent> for ImageViewer {}

impl Focusable for ImageViewer {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ImageViewer {
    pub fn new(media: MediaContent, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let (original, task) = load_original(&media, originals::side_in(window), cx);
        cx.on_release(|this, cx| {
            this.stop_on_phone(cx);
            if let Some(Ok(original)) = this.original.take() {
                cx.drop_image(original.image, None);
            }
            this.phone.forget_before(cx);
        })
        .detach();
        Self {
            media,
            original,
            sharpened: false,
            _loading: task,
            focus,
            zoom: 1.,
            pan: (0., 0.),
            drag: None,
            clicked: false,
            stage: None,
            forward: false,
            fetched_ahead: HashSet::new(),
            credit: None,
            gallery: Gallery::default(),
            copy_note: None,
            copy_round: 0,
            phone: OnPhone::default(),
        }
    }

    /// Names the sender and lets the arrows step through the pictures of the
    /// timeline the viewer was opened from, as it goes on.
    pub fn among(mut self, source: ViewerSource, cx: &mut Context<Self>) -> Self {
        let entries = source.entries(cx);
        self.credit = credit_of(&entries, &self.media);
        self.phone.opened(find(&entries, &self.media), &source);
        self.gallery = Gallery::open(entries, &self.media);
        match &source {
            ViewerSource::Room(timeline, room) => {
                let room = room.clone();
                cx.observe(timeline, move |this, timeline, cx| {
                    let entries = room_entries(timeline.read(cx), room.as_deref());
                    this.refresh_gallery(entries);
                    cx.notify();
                })
                .detach();
            }
            ViewerSource::Thread(panel) => {
                cx.observe(panel, |this, panel, cx| {
                    this.refresh_gallery(panel.read(cx).viewer_entries());
                    cx.notify();
                })
                .detach();
            }
        }
        self.fetch_ahead(cx);
        self
    }

    fn refresh_gallery(&mut self, entries: Vec<ViewerEntry>) {
        self.gallery.loaded(entries);
        if let Some(entry) = self.gallery.beside(0) {
            self.credit = Some(entry.credit.clone());
            self.phone.refresh(entry);
        }
    }

    /// Shows `original`, which arrived. One with more pixels that cannot be
    /// loaded leaves the one before.
    fn show(&mut self, original: Result<Original, ()>, cx: &mut Context<Self>) {
        if original.is_err() && matches!(self.original, Some(Ok(_))) {
            return;
        }
        if let Some(Ok(old)) = self.original.replace(original) {
            cx.drop_image(old.image, None);
        }
        self.fetch_ahead(cx);
        cx.notify();
    }

    /// Downloads the originals beside the shown one once that is there, so that a step only has
    /// to decode. Not on a phone, which may be on mobile data.
    fn fetch_ahead(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.original, Some(Ok(_))) || crate::state::on_phone(cx) {
            return;
        }
        let auto_load = prefs::get(cx).media_auto_load;
        let next = if self.forward { 1 } else { -1 };
        let core = AppState::global(cx).read(cx).core();
        for by in [next, -next] {
            let Some(entry) = self.gallery.beside(by) else {
                continue;
            };
            let media = &entry.media;
            if media.animated
                || !worth_preparing(media, auto_load)
                || !self.fetched_ahead.insert(media.source.clone())
            {
                continue;
            }
            // The bytes land in the store; `originals` keeps only one picture decoded.
            let request = core.fetch_media_source(media.source.clone(), FetchFormat::File);
            crate::spawn_request(cx, request).detach();
        }
    }

    /// Loads the original with all its pixels once it is drawn `width`
    /// physical pixels wide and has more than were decoded.
    fn sharpen(&mut self, width: f32, cx: &mut Context<Self>) {
        let coarse = matches!(&self.original, Some(Ok(original)) if original.too_small_for(width));
        if !coarse || std::mem::replace(&mut self.sharpened, true) {
            return;
        }
        let loading = originals::load(&self.media.source, u32::MAX, cx);
        self._loading = Some(cx.spawn(async move |this, cx| {
            let image = loading.await;
            let _ = this.update(cx, |this, cx| this.show(image.ok_or(()), cx));
        }));
    }

    /// A phone plays its videos here, so one that is left stops. On a computer it goes on in the
    /// room it was started in.
    fn stop_on_phone(&self, cx: &mut gpui::App) {
        if self.media.kind == MediaKind::Video && crate::state::on_phone(cx) {
            video_player::pause(&self.media.source, cx);
        }
    }

    /// Shows the next or the previous picture.
    fn step(&mut self, forward: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(entry) = self.gallery.step(forward) else {
            return;
        };
        self.stop_on_phone(cx);
        let before = self.original.take().and_then(Result::ok);
        if crate::state::on_phone(cx) {
            self.phone
                .turned(&entry, before.map(|it| (self.media.source.clone(), it)), cx);
        } else if let Some(original) = before {
            cx.drop_image(original.image, None);
        }
        let (original, task) = load_original(&entry.media, originals::side_in(window), cx);
        self.media = entry.media;
        self.credit = Some(entry.credit);
        self.original = original;
        self.sharpened = false;
        self._loading = task;
        self.zoom = 1.;
        self.pan = (0., 0.);
        self.drag = None;
        self.clicked = false;
        self.stage = None;
        self.forward = forward;
        self.copy_note = None;
        self.copy_round += 1;
        self.fetch_ahead(cx);
        cx.notify();
    }

    /// Copies the shown picture. The copy goes on if one steps away or closes the viewer, and a
    /// failure that the bar can no longer show is told in a notice.
    fn copy_picture(&mut self, cx: &mut Context<Self>) {
        self.copy_round += 1;
        let round = self.copy_round;
        self.copy_note = Some(CopyNote::Copying);
        cx.notify();
        let copying = copy_picture::copy(&self.media, cx);
        cx.spawn(async move |this, cx| {
            // `None`: another copy took its place.
            let Some(result) = copying.await else {
                return;
            };
            let shown = this
                .update(cx, |this, cx| {
                    if this.copy_round != round {
                        return false;
                    }
                    this.copy_note = Some(CopyNote::after(&result));
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !shown {
                if let Err(error) = result {
                    cx.update(|cx| FailedAction::CopyPicture.tell(&error, cx));
                }
                return;
            }
            if let Err(error) = result {
                tracing::warn!("copying a picture failed: {error:#}");
            }
            cx.background_executor().timer(COPY_NOTE_STAYS).await;
            let _ = this.update(cx, |this, cx| {
                if this.copy_round == round {
                    this.copy_note = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Zooms from the buttons and keys, which keep the middle of the picture where it is.
    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        (self.zoom, self.pan) =
            zoom_at(self.zoom, self.pan, zoom / self.zoom, (0., 0.), zoom, zoom);
        cx.notify();
    }

    fn limit(&self) -> f32 {
        self.stage.map_or(ZOOM_MAX, |stage| stage.limit())
    }

    /// Zooms by `factor` keeping what is under the pointer there. Stops at "fit", and comes up
    /// from below it if the buttons went there.
    fn zoom_by(&mut self, factor: f32, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(stage) = self.stage else {
            return;
        };
        (self.zoom, self.pan) = zoom_at(
            self.zoom,
            self.pan,
            factor,
            stage.off_middle(pointer),
            self.zoom.min(1.),
            stage.limit().max(self.zoom),
        );
        cx.notify();
    }

    fn double_click(&mut self, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(stage) = self.stage else {
            return;
        };
        if is_fitted(self.zoom) {
            let zoom = double_click_zoom(stage.fitted.0, stage.natural.0);
            self.zoom_by(zoom / self.zoom, pointer, cx);
        } else {
            self.set_zoom(1., cx);
        }
    }

    /// The wheel zooms; a finger on a touch screen moves the picture.
    fn on_wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_video() {
            return;
        }
        cx.stop_propagation();
        let delta = event.delta.pixel_delta(px(32.));
        if event.source == ScrollSource::Touch {
            let delta = (f32::from(delta.x), f32::from(delta.y));
            self.pan = pan_by(self.pan, delta, self.zoom);
            cx.notify();
        } else {
            let factor = wheel_zoom_factor(f32::from(delta.y), event.modifiers.control);
            self.zoom_by(factor, event.position, cx);
        }
    }

    fn on_pinched(&mut self, event: &PinchEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_video() {
            return;
        }
        cx.stop_propagation();
        self.zoom_by(1. + event.delta, event.position, cx);
    }

    /// A press on the picture itself.
    fn on_picture(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        // It must not close the viewer.
        cx.stop_propagation();
        if self.is_video() {
            self.press_video(cx);
            return;
        }
        let double = event.click_count == 2 && self.clicked;
        self.clicked = event.click_count == 1;
        if double {
            self.drag = None;
            self.double_click(event.position, cx);
        } else if !is_fitted(self.zoom) {
            self.drag = Some(event.position);
            cx.notify();
        }
    }

    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        if crate::state::on_phone(cx) {
            // It flies back first, see `gone`.
            self.phone.flick.leave();
            cx.notify();
        } else {
            cx.emit(ViewerEvent::Closed);
        }
    }

    fn is_video(&self) -> bool {
        self.media.kind == MediaKind::Video
    }

    fn press_video(&self, cx: &mut Context<Self>) {
        let state = video_message::shown(&self.media, Some(cx.entity_id()), cx);
        video_message::press(&self.media, state.error.as_ref(), cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Space on a button reached with Tab presses that button.
        if event.keystroke.key == "space" && !self.focus.is_focused(window) {
            return;
        }
        if event.keystroke.modifiers.secondary(cx) {
            match event.keystroke.key.as_str() {
                // A phone's bar has no room to say that it worked; its menu has "Copy Picture".
                "c" if copy_picture::COPIES_PICTURES
                    && !self.is_video()
                    && !crate::state::on_phone(cx) =>
                {
                    self.copy_picture(cx);
                    return;
                }
                "s" => {
                    media_cache::save(&self.media, cx);
                    return;
                }
                _ => {}
            }
        }
        if self.is_video() {
            match event.keystroke.key.as_str() {
                "escape" => self.close(cx),
                "space" | "k" => self.press_video(cx),
                "m" => video_player::toggle_mute(cx),
                key @ ("left" | "right") => {
                    let state = video_message::shown(&self.media, Some(cx.entity_id()), cx);
                    if state.active {
                        let fraction =
                            skip_fraction(state.position, state.duration, key == "right");
                        video_player::seek(&self.media, fraction, cx);
                    }
                }
                _ => {}
            }
            return;
        }
        if crate::state::on_phone(cx) {
            match event.keystroke.key.as_str() {
                "escape" => self.close(cx),
                "left" => self.turn(false, window, cx),
                "right" => self.turn(true, window, cx),
                _ => {}
            }
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.close(cx),
            "1" | "space" => self.set_zoom(toggle_zoom(self.zoom), cx),
            "0" => self.set_zoom(1., cx),
            "+" | "=" => self.set_zoom(step_zoom(self.zoom, 1, self.limit()), cx),
            "-" => self.set_zoom(step_zoom(self.zoom, -1, self.limit()), cx),
            "left" => self.step(false, window, cx),
            "right" => self.step(true, window, cx),
            _ => {}
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(last) = self.drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        let delta = (
            f32::from(event.position.x - last.x),
            f32::from(event.position.y - last.y),
        );
        self.pan = pan_by(self.pan, delta, self.zoom);
        self.drag = Some(event.position);
        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.notify();
        }
    }
}

/// A round 32 px icon button on the dark material.
fn control(id: &'static str, glyph: Icon, active: bool) -> Stateful<gpui::Div> {
    round_button(id, glyph)
        .when(active, |el| el.bg(hsla(0., 0., 1., 0.14)))
        .hover(|el| el.bg(hsla(0., 0., 1., 0.14)))
}

/// [`control`] without a hover style, which GPUI lets an element have only
/// once.
fn round_button(id: &'static str, glyph: Icon) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(32.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .text_color(ON_DARK)
        .cursor_pointer()
        .child(icon(glyph, px(16.)))
}

/// The arrow beside the picture that leads to the previous or next one.
fn side_button(
    id: &'static str,
    glyph: Icon,
    tooltip: &'static str,
    theme: &Theme,
) -> Stateful<Div> {
    focus::control(round_button(id, glyph).size(px(40.)), theme)
        .bg(hsla(0., 0., 0.14, 0.8))
        .hover(|el| el.bg(hsla(0., 0., 0.24, 0.9)))
        .tooltip(move |_, cx| Tooltip::text(tooltip, cx))
}

impl Render for ImageViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        let theme = cx.theme().clone();
        if theme.cell.is_some() {
            return self.on_phone(window, cx);
        }
        let view = Some(cx.entity_id());
        let video = self
            .is_video()
            .then(|| video_message::shown(&self.media, Some(cx.entity_id()), cx));
        let external = media_cache::play_state(&self.media.source, cx).filter(|_| self.is_video());
        // A video's file is not a picture: its poster stands in until it plays.
        let original = self
            .original
            .as_ref()
            .and_then(|original| original.as_ref().ok());
        let natural = original.map(|original| original.natural);
        let film = (self.media.animated && video.is_none()).then(|| {
            let reel = Reel::Viewer(self.media.source.clone());
            animations::moving(&reel, u32::MAX, view, cx)
        });
        let full = match &film {
            Some(Moving::Ready(frame)) => Some(frame.clone()),
            _ => original.map(|original| original.image.clone()),
        };
        // Until the original arrives, the inline preview is better than nothing.
        let preview = full
            .is_none()
            .then(|| {
                let preview = self.media.preview.as_ref()?;
                media_cache::preview(preview, view, cx)
            })
            .flatten();
        // The previews beside it are decoded before one steps to them.
        if prefs::get(cx).media_auto_load {
            for by in [-1, 1] {
                let entry = self.gallery.beside(by);
                if let Some(preview) = entry.and_then(|entry| entry.media.preview.as_ref()) {
                    media_cache::preview(preview, view, cx);
                }
            }
        }
        let failed = matches!(self.original, Some(Err(()))) || matches!(film, Some(Moving::Failed));
        let loading = video
            .as_ref()
            .map_or(full.is_none() && !failed, |v| v.loading);

        // The original's size in image pixels: decoded, else as the sender
        // declared it (so the box does not jump when it arrives), else that of
        // the preview.
        use on_phone::{declared, pixels_of};
        let pixels = natural
            .map(|(width, height)| (width as f32, height as f32))
            .or_else(|| full.as_deref().map(pixels_of))
            .or_else(|| declared(&self.media))
            .or_else(|| preview.as_deref().map(pixels_of));
        let scale = window.scale_factor();
        let natural = pixels.map(|(w, h)| (w / scale, h / scale));
        let viewport = window.viewport_size();
        let area = (
            f32::from(viewport.width) - 2. * SIDE,
            f32::from(viewport.height) - TOP - BOTTOM,
        );
        let fitted = natural.map_or(area, |natural| fit_within(natural, area));
        self.stage = Some(Stage {
            fitted,
            natural: natural.unwrap_or_default(),
            area,
        });
        let size = (fitted.0 * self.zoom, fitted.1 * self.zoom);
        // No gap at an edge that the picture could fill, also after the window changed.
        self.pan = within_edges(self.pan, size, area);
        self.sharpen(size.0 * scale, cx);
        let (left, top) = picture_origin((SIDE, TOP), area, size, self.pan);
        let fitted_zoom = is_fitted(self.zoom);

        let state = media_cache::save_state(&self.media.source, cx);
        let saving = state.as_ref().is_some_and(SaveState::is_saving);
        // A save that runs says so first.
        let status = match self.copy_note {
            Some(note) if !saving => Some(note.status(&theme)),
            _ => save_status(&state, &theme),
        };
        let media = self.media.clone();
        let dragging = self.drag.is_some();

        let frame = video.as_ref().and_then(|v| v.frame.clone());
        let picture = frame
            .map(ImageSource::Render)
            .or(full.map(ImageSource::Render))
            .or(preview.map(ImageSource::Render))
            .map(|image| {
                img(image)
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .rounded(px(6.))
            });

        let root = v_flex()
            .id("image-viewer")
            .track_focus(&self.focus)
            .key_context("ImageViewer")
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_wheel))
            .on_pinch(cx.listener(Self::on_pinched))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .children(media_cache::watch_save(&state))
            .child(phone::dim(STAGE))
            .text_color(ON_DARK)
            .occlude()
            .child(
                // A click on the dark area around a fitted picture closes the
                // viewer.
                div()
                    .id("viewer-stage")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if is_fitted(this.zoom) {
                                this.close(cx);
                            }
                        }),
                    ),
            )
            // A video without a poster still gets its box, to click on.
            .when(picture.is_some() || video.is_some(), |el| {
                el.child(
                    div()
                        .id("viewer-picture-box")
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(size.0))
                        .h(px(size.1))
                        .when(!fitted_zoom, |el| {
                            el.cursor(if dragging {
                                CursorStyle::ClosedHand
                            } else {
                                CursorStyle::OpenHand
                            })
                        })
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::on_picture))
                        .children(picture)
                        .when_some(video.as_ref(), |el, state| {
                            el.cursor_pointer()
                                .rounded(px(6.))
                                .bg(hsla(0., 0., 0., 1.))
                                .map(|el| match &state.error {
                                    Some(failure) => el.child(failure_cover(
                                        "viewer",
                                        &self.media,
                                        failure,
                                        size,
                                        cx,
                                    )),
                                    None if !state.active || state.paused || state.loading => {
                                        el.child(big_play_button(state.loading))
                                    }
                                    None => el,
                                })
                                .when(state.active, |el| el.child(paint_hook(&self.media)))
                        }),
                )
            })
            .when(loading && video.is_none(), |el| {
                el.child(
                    div()
                        .absolute()
                        .bottom(px(BOTTOM + 8.))
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(Spinner::new()),
                )
            })
            .children(play_failure(external.as_ref(), &theme).map(|line| {
                div()
                    .absolute()
                    .bottom(px(BOTTOM + 8.))
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(line)
            }))
            .when(failed, |el| {
                let again = focus::control(div().id("viewer-again"), &theme)
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(hsla(0., 0., 1., 0.14))
                    .hover(|el| el.bg(hsla(0., 0., 1., 0.24)))
                    .cursor_pointer()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(diddy_i18n::t!("Try again"))
                    .on_click(cx.listener(|this, _, window, cx| this.try_again(window, cx)));
                el.child(
                    div()
                        .absolute()
                        .bottom(px(BOTTOM + 8.))
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(
                            h_flex()
                                .gap_3()
                                // Not the dark area, which closes the viewer.
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(diddy_i18n::t!("Could not load the full picture."))
                                .child(again),
                        ),
                )
            })
            .child({
                let (sender, date) = credit_parts(self.credit.as_ref());
                let line = credit_line(sender, date.as_deref(), self.gallery.position());
                let save = bar_button(
                    "viewer-save",
                    Icon::Download,
                    diddy_i18n::t!("Download"),
                    &theme,
                )
                .on_click(move |_, _, cx| {
                    if !saving {
                        media_cache::save(&media, cx)
                    }
                });
                let close =
                    bar_button("viewer-close", Icon::Cross, diddy_i18n::t!("Close"), &theme)
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx)));
                let copy = (copy_picture::COPIES_PICTURES && !self.is_video()).then(|| {
                    bar_button(
                        "viewer-copy",
                        Icon::Photo,
                        diddy_i18n::t!("Copy Picture"),
                        &theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.copy_picture(cx)))
                    .into_any_element()
                });
                let actions = copy
                    .into_iter()
                    .chain([save.into_any_element(), close.into_any_element()])
                    .collect();
                top_bar(self.media.filename.clone(), line, status, actions)
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
            })
            .when(
                self.gallery.can_step(false) || self.gallery.can_step(true),
                |el| {
                    let beside = |left: bool, button: Stateful<Div>| {
                        div()
                            .absolute()
                            .top(px(TOP))
                            .bottom(px(BOTTOM))
                            .map(|el| {
                                if left {
                                    el.left(px(8.))
                                } else {
                                    el.right(px(8.))
                                }
                            })
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(button),
                            )
                    };
                    el.when(self.gallery.can_step(false), |el| {
                        el.child(beside(
                            true,
                            side_button(
                                "viewer-previous",
                                Icon::ChevronLeft,
                                diddy_i18n::t!("Previous"),
                                &theme,
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.step(false, window, cx)),
                            ),
                        ))
                    })
                    .when(self.gallery.can_step(true), |el| {
                        el.child(beside(
                            false,
                            side_button(
                                "viewer-next",
                                Icon::ChevronRight,
                                diddy_i18n::t!("Next"),
                                &theme,
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.step(true, window, cx)),
                            ),
                        ))
                    })
                },
            )
            .child(
                h_flex()
                    .absolute()
                    .bottom(px(20.))
                    .left_0()
                    .right_0()
                    .justify_center()
                    .child(
                        h_flex()
                            .p(px(4.))
                            .gap(px(2.))
                            .rounded_full()
                            .bg(hsla(0., 0., 0.12, 0.72))
                            .border_1()
                            .border_color(hsla(0., 0., 1., 0.1))
                            .shadow_lg()
                            // Not the dark area: a click here must not close the viewer.
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .map(|el| match &video {
                                Some(state) => el.children(self.video_controls(state, cx)),
                                None => el.children(self.zoom_controls(cx)),
                            }),
                    ),
            );
        focus::trap(root, &self.focus).into_any_element()
    }
}

impl ImageViewer {
    /// Zoom out, the zoom chip and zoom in.
    fn zoom_controls(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let hint = if is_fitted(self.zoom) {
            diddy_i18n::t!("Scroll or pinch to zoom")
        } else {
            diddy_i18n::t!("Reset zoom")
        };
        vec![
            control("viewer-zoom-out", Icon::Minus, self.zoom < 1.)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_zoom(step_zoom(this.zoom, -1, this.limit()), cx)
                }))
                .into_any_element(),
            div()
                .id("viewer-zoom-label")
                .min_w(px(48.))
                .h(px(32.))
                .px_2()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .text_size(fs(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ON_DARK_SOFT)
                .cursor_pointer()
                .hover(|el| el.bg(hsla(0., 0., 1., 0.14)))
                .child(zoom_label(self.zoom))
                .tooltip(move |_, cx| Tooltip::text(hint, cx))
                .on_click(cx.listener(|this, _, _, cx| this.set_zoom(toggle_zoom(this.zoom), cx)))
                .into_any_element(),
            control("viewer-zoom-in", Icon::Plus, self.zoom > 1.)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_zoom(step_zoom(this.zoom, 1, this.limit()), cx)
                }))
                .into_any_element(),
        ]
    }

    /// Play/pause, the time, the position bar and mute.
    fn video_controls(&self, state: &Shown, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let muted = video_player::muted(cx);
        let label = play_label(state.active, state.paused);
        vec![
            control(
                "viewer-play",
                if state.active && !state.paused {
                    Icon::Pause
                } else {
                    Icon::Play
                },
                false,
            )
            .tooltip(move |_, cx| Tooltip::text(label, cx))
            .on_click(cx.listener(|this, _, _, cx| this.press_video(cx)))
            .into_any_element(),
            div()
                .flex_none()
                .px_1()
                .text_size(fs(12.))
                .text_color(ON_DARK_SOFT)
                .child(SharedString::from(audio_time(
                    state.position,
                    state.duration,
                )))
                .into_any_element(),
            div()
                .w(px(240.))
                .flex()
                .items_center()
                .child(position_bar(&self.media, state.fraction))
                .into_any_element(),
            control(
                "viewer-mute",
                if muted {
                    Icon::VolumeMute
                } else {
                    Icon::VolumeHigh
                },
                muted,
            )
            .on_click(|_, _, cx| video_player::toggle_mute(cx))
            .into_any_element(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_under_the_title_says_who_when_and_which() {
        assert_eq!(
            credit_line(Some("Mia"), Some("today"), Some((2, 12))),
            "Mia · today · 3 of 12"
        );
        assert_eq!(credit_line(Some("Mia"), None, Some((0, 1))), "Mia");
        assert_eq!(credit_line(None, None, None), "");
    }

    #[test]
    fn viewer_buttons_set_hover_only_once() {
        // GPUI debug-asserts on a second hover during construction, before
        // drawing the window or loading the media.
        let theme = Theme::dark(None);
        let _ = bar_button("viewer-close", Icon::Cross, "Close", &theme);
        let _ = side_button("viewer-next", Icon::ChevronRight, "Next", &theme);
        let _ = control("viewer-play", Icon::Play, true);
    }
}
