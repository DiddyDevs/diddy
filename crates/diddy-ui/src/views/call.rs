use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use web_time::{Duration, Instant};

use diddy_core::UserRef;
use diddy_core::settings::CallDeviceKind;
use diddy_core::{
    CAMERA_CAPTURE_AVAILABLE, CallAudio, CallFailure, CallNotice, CallStatus, FrameSlot,
    MicProblem, VideoFrame, VideoSource, VideoStream,
};
use gpui::prelude::*;
use gpui::{
    App, Bounds, Entity, EventEmitter, KeyBinding, Pixels, Point, RenderImage, Window, actions, div,
};
use image::{Frame, RgbaImage};

use crate::audio::Audio;
use crate::call_state::{self, CallPrefs, CallUiState, SharePress};
use crate::call_volume_model::Sound;
use crate::companion_model::press_phone_microphone;
use crate::components::v_flex;
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::ActiveTheme as _;

mod clock;
mod companion_dialog;
mod controls;
pub(super) mod devices;
mod header;
mod layout;
mod mic_check;
mod panel;
mod phone;
mod plugin_dialog;
mod plugin_panel;
mod prescreen;
mod share_picker;
mod soundboard;
mod stage;
mod stream_view;
mod strip;
pub(in crate::views) mod tile;
mod volume;
mod widgets;
mod words;

pub use header::CallHeaderButton;
pub use panel::call_panel;
pub(in crate::views) use share_picker::share_picker;
pub use strip::{chat_call_strip, phone_call_bar};

actions!(call, [ToggleMicrophone, ToggleSound]);

/// The keys of the microphone and sound buttons, for their tooltips.
const MIC_KEY: &str = if cfg!(target_os = "macos") {
    "\u{21e7}\u{2318}M"
} else {
    "Ctrl+Shift+M"
};
const SOUND_KEY: &str = if cfg!(target_os = "macos") {
    "\u{21e7}\u{2318}D"
} else {
    "Ctrl+Shift+D"
};

pub(crate) fn key_bindings() -> Vec<KeyBinding> {
    let (mic, sound) = if cfg!(target_os = "macos") {
        ("cmd-shift-m", "cmd-shift-d")
    } else {
        ("ctrl-shift-m", "ctrl-shift-d")
    };
    vec![
        KeyBinding::new(mic, ToggleMicrophone, None),
        KeyBinding::new(sound, ToggleSound, None),
    ]
}

/// Call once at startup. The keys work wherever one is in the app; outside a
/// call they do nothing.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys(key_bindings());
    cx.on_action(|_: &ToggleMicrophone, cx| press_microphone(&AppState::global(cx), cx));
    cx.on_action(|_: &ToggleSound, cx| press_sound(&AppState::global(cx), cx));
}

/// How often to look for a new frame while video is on screen, matching the
/// capped frame rate of the media side.
const REPAINT_INTERVAL: Duration = Duration::from_millis(33);
/// How long to paint nothing while none comes. Painting is what asks for frames,
/// and a video nobody asks for is stopped after a few seconds.
const LONGEST_STILL: Duration = Duration::from_secs(1);

/// What a call command that failed says, and what it was about.
type Failed = (String, Option<CallFailure>);

async fn report(
    result: impl std::future::Future<Output = anyhow::Result<()>> + 'static,
) -> Option<Failed> {
    result.await.err().map(|err| {
        // The log stays in English, whatever the interface speaks.
        tracing::warn!("call command failed: {err:#}");
        (
            call_state::error_text(&err),
            err.downcast_ref::<CallFailure>().cloned(),
        )
    })
}

/// The room whose call the commands act on: the one we are in.
fn command_room(state: &AppState) -> String {
    let room_id = state.calls.active_room().or_else(|| state.call_room());
    room_id.unwrap_or_default().to_owned()
}

/// Runs a call command and shows its failure above the control bar.
pub(super) fn run_command(
    state: &Entity<AppState>,
    cx: &mut App,
    command: impl FnOnce(&diddy_core::Core) -> diddy_core::CoreFuture<()>,
) {
    run_telling(state, cx, CallUiState::fail, command);
}

/// [`run_command`] with the place of the failure: `tell` notes it.
fn run_telling(
    state: &Entity<AppState>,
    cx: &mut App,
    tell: fn(&mut CallUiState, &str, String),
    command: impl FnOnce(&diddy_core::Core) -> diddy_core::CoreFuture<()>,
) {
    let future = command(state.read(cx).core());
    let room_id = command_room(state.read(cx));
    state.update(cx, |state, cx| {
        state.calls.clear_error();
        cx.notify();
    });
    let state = state.clone();
    cx.spawn(async move |cx| {
        if let Some((message, _)) = report(future).await {
            state.update(cx, |state, cx| {
                tell(&mut state.calls, &room_id, message);
                cx.notify();
            });
        }
    })
    .detach();
}

/// The microphone button of the call we are in.
pub(crate) fn press_microphone(state: &Entity<AppState>, cx: &mut App) {
    let calls = &state.read(cx).calls;
    if let Some((on, now)) = calls.phone_microphone().zip(calls.shown_audio()) {
        press_phone(state, on, now, cx);
        return;
    }
    press_audio(state, cx, CallUiState::press_microphone);
}

/// The microphone button while it works the phone (#90).
fn press_phone(state: &Entity<AppState>, on: bool, now: CallAudio, cx: &mut App) {
    let (on, undeafen) = press_phone_microphone(on, now.deafened);
    let next = CallAudio {
        muted: !on,
        deafened: now.deafened && !undeafen,
    };
    play_switch(now, next, cx);
    if undeafen {
        run_command(state, cx, |core| core.set_call_deafened(false));
    }
    crate::companion::switch(Some(on), None, cx);
}

/// The camera button of the call we are in.
pub(super) fn set_camera(state: &Entity<AppState>, on: bool, cx: &mut App) {
    if state.read(cx).calls.phone_camera().is_some() {
        crate::companion::switch(None, Some(on), cx);
    } else {
        run_telling(state, cx, CallUiState::camera_failed, |core| {
            core.set_call_camera(on)
        });
    }
}

/// Starts or stops sharing the screen.
fn toggle_share(state: &Entity<AppState>, sharing: bool, cx: &mut App) {
    let ask = cx.try_global::<crate::AskForScreen>().map(|ask| ask.0);
    match call_state::press_share(sharing, ask) {
        SharePress::Stop => run_command(state, cx, |core| core.stop_call_screen_share()),
        // The browser has a picker of its own, and a phone records nothing but its screen.
        SharePress::Start if ask.is_some() || cfg!(target_family = "wasm") => {
            run_command(state, cx, |core| core.start_call_screen_share(None));
        }
        SharePress::Start => share_picker::choose(state, cx),
        SharePress::NoRecorder => state.update(cx, |state, cx| {
            let room_id = command_room(state);
            let message = call_state::no_recorder_text().to_owned();
            state.calls.fail(&room_id, message);
            cx.notify();
        }),
    }
}

/// The sound button of the call we are in.
pub(crate) fn press_sound(state: &Entity<AppState>, cx: &mut App) {
    press_audio(state, cx, CallUiState::press_sound);
}

fn press_audio(
    state: &Entity<AppState>,
    cx: &mut App,
    press: fn(&mut CallUiState, CallAudio) -> CallAudio,
) {
    let Some((now, next)) = state.update(cx, |state, _| {
        let now = state.calls.live_audio()?;
        Some((now, press(&mut state.calls, now)))
    }) else {
        return;
    };
    play_switch(now, next, cx);
    if next.muted != now.muted {
        run_command(state, cx, |core| core.set_call_muted(next.muted));
    }
    if next.deafened != now.deafened {
        run_command(state, cx, |core| core.set_call_deafened(next.deafened));
    }
}

fn play_switch(now: CallAudio, next: CallAudio, cx: &App) {
    if let Some(audio) = cx.try_global::<Audio>()
        && let Some(sound) = call_state::switch_sound(now, next)
    {
        audio.player.play(sound);
    }
}

/// Joins the call of `room_id` with the switches in `prefs`.
pub fn join_call(state: &Entity<AppState>, room_id: String, prefs: CallPrefs, cx: &mut App) {
    state.update(cx, |state, cx| {
        state.calls.start_join(&room_id);
        if state.phone {
            state.show_call(room_id.clone(), cx);
        }
        // The call view shows the join in progress.
        state.calls.chat_open = false;
        cx.notify();
    });
    let core = state.read(cx).core().clone();
    let audio = CallAudio {
        // Push to talk opens the microphone only while its key is held.
        muted: !prefs.microphone || crate::push_to_talk::starts_closed(cx),
        deafened: !prefs.sound,
    };
    let video = prefs.video && CAMERA_CAPTURE_AVAILABLE;
    let future = core.join_call(room_id.clone(), audio, video);
    let state = state.clone();
    cx.spawn(async move |cx| {
        let error = report(future).await;
        let joined = error.is_none();
        state.update(cx, |state, cx| {
            let (message, failure) = error.unzip();
            state.calls.join_finished(&room_id, message);
            state.calls.explain_error(&room_id, failure.flatten());
            cx.notify();
        });
        // The camera comes on once the call is up, which takes as long as a phone's app is
        // away; microphone and sound were set by the join itself.
        if joined
            && video
            && let Some((message, _)) = report(core.set_call_camera(true)).await
        {
            state.update(cx, |state, cx| {
                state.calls.camera_failed(&room_id, message);
                cx.notify();
            });
        }
    })
    .detach();
}

/// Starts a call from the header: microphone and sound on, camera as asked.
/// The prescreen's own switches stay as they are.
pub fn start_call(state: &Entity<AppState>, room_id: String, video: bool, cx: &mut App) {
    let prefs = CallPrefs {
        video,
        ..CallPrefs::default()
    };
    join_call(state, room_id, prefs, cx);
}

/// The room's picture, in a direct chat the other person's.
fn room_picture(state: &AppState, room: &diddy_core::RoomSummary) -> Option<String> {
    let partner = room.dm_user_id.as_deref().filter(|_| room.is_direct);
    room.avatar_url.clone().or_else(|| {
        room.partner_avatar(partner.and_then(|user_id| state.profile(user_id)))
            .map(str::to_owned)
    })
}

/// A person on the call as the room knows them.
#[derive(Clone)]
pub(super) struct Person {
    pub name: String,
    pub avatar_url: Option<String>,
}

/// Names and avatars of the people of the room whose call is on screen.
#[derive(Default)]
struct People {
    room_id: Option<String>,
    by_id: HashMap<String, Person>,
    /// The users a lookup was started for.
    asked: HashSet<String>,
}

/// The menus of the call view.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum BarMenu {
    Devices(CallDeviceKind),
    Soundboard,
    Share,
    Reactions,
    /// The soundboard and what plugins offer.
    Activities,
    More,
    /// Who is in the call.
    People,
    /// The options of the plugin panel's choice control with this index.
    PluginChoice(String, usize),
}

type MenuPlaces = Rc<RefCell<Vec<(BarMenu, Bounds<Pixels>)>>>;

/// The view of a room's call, in the place of its timeline.
pub struct CallView {
    preview_hidden: bool,
    pub(super) state: Entity<AppState>,
    /// The painted image per video stream, replaced when a newer frame arrives.
    images: HashMap<(String, VideoSource), PaintedFrame>,
    repainting: bool,
    people: People,
    pub(super) menu: Option<BarMenu>,
    /// Where the buttons that open a menu are, as last drawn.
    menu_places: MenuPlaces,
    /// The menu that closed last and when.
    dismissed: Option<(BarMenu, Instant)>,
    /// The press under way closed the menu of the button it is on.
    press_closed_menu: bool,
    /// The stage was drawn last, not the prescreen.
    on_stage: bool,
    /// The room drawn last.
    room: String,
    /// What the control bar shows, as last drawn.
    bar: layout::BarLayout,
    /// The size of the stage, as last drawn.
    stage_size: Rc<Cell<Option<(f32, f32)>>>,
    /// The microphone is being checked before joining this room's call.
    mic_check: Option<(String, Entity<mic_check::MicCheck>)>,
    pub(super) device_menu: Option<Entity<devices::DeviceMenu>>,
    pub(super) soundboard_menu: Option<Entity<soundboard::SoundboardMenu>>,
    /// The tile shown large, as `stage::key` of the item.
    pub(super) focus: Option<String>,
    /// Zoom and full screen of a stream shown large.
    stream: stream_view::StreamView,
    /// The prescreen lists all participants, not only the first four.
    pub(super) all_members: bool,
    /// The dialog of the plugin's button, while open (for watch together: "Paste a YouTube
    /// link").
    pub(super) plugin_dialog: Option<Entity<plugin_dialog::PluginDialog>>,
    /// "Phone as camera & mic", while open.
    pub(super) companion_dialog: Option<Entity<companion_dialog::CompanionDialog>>,
    /// The microphone problem the user has said "OK" to.
    pub(super) dismissed_mic_problem: Option<MicProblem>,
    pub(super) dismissed_notice: Option<CallNotice>,
    /// The user said "OK" to the hint that this device is not verified.
    pub(super) dismissed_unverified_hint: bool,
    /// The right-click menu of a person on the stage: where it was opened,
    /// who, and whether it was opened on their screen share's tile.
    pub(super) user_menu: Option<(Point<Pixels>, UserRef, Sound)>,
}

/// What the call view asks of the workspace.
pub enum CallViewEvent {
    /// "Profile" in a person's menu: their profile card opens.
    OpenProfile(UserRef),
}

impl EventEmitter<CallViewEvent> for CallView {}

struct PaintedFrame {
    slot: FrameSlot,
    image: Option<Arc<RenderImage>>,
}

pub(super) fn to_image(frame: VideoFrame) -> Option<Arc<RenderImage>> {
    #[cfg(target_family = "wasm")]
    if let Some(canvas) = &frame.canvas {
        let canvas = wasm_bindgen::JsCast::dyn_into(canvas.element()?).ok()?;
        return Some(crate::canvas_image::image_on(canvas));
    }
    #[cfg(target_os = "linux")]
    if let Some(planes) = frame.planes {
        return Some(crate::canvas_image::image_of(
            planes,
            frame.width,
            frame.height,
        ));
    }
    // `video` hands over BGRA, which is what GPUI paints.
    let buffer = RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}

impl CallView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |this, state, cx| {
            let session = state.read(cx).calls.session.clone();
            clock::follow(session.as_ref(), cx);
            let state = state.read(cx);
            let session = state.calls.session.as_ref();
            if !session.is_some_and(|s| s.screen_sharing) {
                this.preview_hidden = false;
            }
            if session.is_none() {
                this.people = People::default();
            }
            // The microphone does not stay open for a room left behind.
            if this.mic_check.as_ref().is_some_and(|(room, _)| {
                state.call_room() != Some(room) || state.calls.joining(room)
            }) {
                this.mic_check = None;
            }
            // The workspace keeps this entity even while another room or a
            // page is open. In that case render() never gets to retire old
            // images.
            let release = (state.page.is_some() && !state.phone)
                || !session.is_some_and(|s| Some(s.room_id.as_str()) == state.call_room());
            if release {
                this.release_frames(cx);
            }
            cx.notify();
        })
        .detach();
        redraw_on(&state, cx, |this: &Self, change, cx| {
            let calls = &this.state.read(cx).calls;
            *change == StateChange::CallActivity && calls.shows_call_view(&this.room)
        });
        cx.on_release(|this, cx| {
            for (_, painted) in this.images.drain() {
                if let Some(image) = painted.image {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        Self {
            state,
            images: HashMap::new(),
            repainting: false,
            people: People::default(),
            menu: None,
            menu_places: Rc::default(),
            dismissed: None,
            press_closed_menu: false,
            on_stage: false,
            room: String::new(),
            bar: layout::bar_layout(f32::MAX, 0.),
            stage_size: Rc::default(),
            mic_check: None,
            device_menu: None,
            soundboard_menu: None,
            focus: None,
            stream: stream_view::StreamView::new(cx.focus_handle()),
            all_members: false,
            plugin_dialog: None,
            companion_dialog: None,
            dismissed_mic_problem: None,
            dismissed_notice: None,
            dismissed_unverified_hint: false,
            preview_hidden: false,
            user_menu: None,
        }
    }

    /// Releases held video frames and tells streams nobody is painting them
    /// right now (e.g. when covered by Settings, a page, or a hidden window).
    pub(crate) fn release_frames(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.state.read(cx).calls.session.as_ref() {
            for stream in &session.video {
                stream.slot.release();
            }
        }
        for (_, painted) in self.images.drain() {
            if let Some(image) = painted.image {
                cx.drop_image(image, None);
            }
        }
    }

    /// Closes what belongs to a running call. The workspace asks for it too:
    /// when a call is over the room shows its messages, and this view is not
    /// drawn any more to notice.
    pub(super) fn leave_stage(&mut self, window: &mut Window) {
        // The prescreen has device menus of its own.
        if std::mem::take(&mut self.on_stage) {
            self.menu = None;
            self.device_menu = None;
        }
        self.soundboard_menu = None;
        self.user_menu = None;
        self.plugin_dialog = None;
        self.companion_dialog = None;
        self.focus = None;
        self.leave_stream_full_screen(window);
        self.stream.show(None);
    }

    /// Frames arrive outside GPUI's knowledge, so while video is shown a timer
    /// looks for them. A shared screen on which nothing moves sends hardly any.
    fn ensure_repaint(&mut self, cx: &mut Context<Self>) {
        if self.repainting || !self.state.read(cx).calls.has_video(self.preview_hidden) {
            return;
        }
        self.repainting = true;
        cx.spawn(async move |this, cx| {
            let mut painted = Instant::now();
            loop {
                cx.background_executor().timer(REPAINT_INTERVAL).await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        let calls = &this.state.read(cx).calls;
                        let more = calls.has_video(this.preview_hidden);
                        if more {
                            if calls.video_news(this.preview_hidden)
                                || painted.elapsed() >= LONGEST_STILL
                            {
                                painted = Instant::now();
                                cx.notify();
                            }
                        } else {
                            this.repainting = false;
                        }
                        more
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// The newest frame of a stream as an image, converting only when it changed.
    pub(super) fn frame(
        &mut self,
        member_id: &str,
        source: VideoSource,
        slot: &FrameSlot,
        window: &mut Window,
    ) -> Option<Arc<RenderImage>> {
        let entry = self
            .images
            .entry((member_id.to_owned(), source))
            .or_insert_with(|| PaintedFrame {
                slot: slot.clone(),
                image: None,
            });
        if !entry.slot.same_as(slot) {
            entry.slot = slot.clone();
            if let Some(old) = entry.image.take() {
                let _ = window.drop_image(old);
            }
        }
        // Asked anew each time: the renderer gives up on it after an error.
        #[cfg(target_os = "linux")]
        entry
            .slot
            .accept_planes(gpui_renderer_wgpu::converts_planes());
        if let Some(frame) = entry.slot.take_latest()
            && let Some(image) = to_image(frame)
            && let Some(old) = entry.image.replace(image)
        {
            let _ = window.drop_image(old);
        }
        entry.image.clone()
    }

    pub(super) fn forget_stale(&mut self, streams: &[VideoStream], window: &mut Window) {
        self.images.retain(|(member, source), painted| {
            let keep = streams.iter().any(|v| {
                v.member_id == *member
                    && v.source == *source
                    && !(self.preview_hidden && call_state::is_preview(v))
            });
            if !keep && let Some(old) = painted.image.take() {
                let _ = window.drop_image(old);
                // The browser hands a still picture over once: without this, a preview that
                // is shown again would stay empty.
                if cfg!(target_family = "wasm") {
                    painted.slot.release();
                }
            }
            keep
        });
    }

    /// Looks up names and avatars of `users` in `room_id`, once for each of them.
    pub(super) fn ensure_people(
        &mut self,
        room_id: &str,
        users: &HashSet<String>,
        cx: &mut Context<Self>,
    ) {
        if self.people.room_id.as_deref() != Some(room_id) {
            self.people = People {
                room_id: Some(room_id.to_owned()),
                ..People::default()
            };
        }
        if users.is_subset(&self.people.asked) {
            return;
        }
        let new: Vec<_> = users.difference(&self.people.asked).cloned().collect();
        self.people.asked.extend(new.iter().cloned());
        let people = self
            .state
            .read(cx)
            .core()
            .room_people(room_id.to_owned(), new);
        let room_id = room_id.to_owned();
        cx.spawn(async move |this, cx| {
            let Ok(people) = people.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.people.room_id.as_deref() != Some(room_id.as_str()) {
                    return;
                }
                for (user_id, person) in people {
                    let person = Person {
                        name: person.name,
                        avatar_url: person.avatar_url,
                    };
                    this.people.by_id.insert(user_id, person);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The person for a Matrix ID, the local part of the ID until the room's
    /// members have loaded.
    pub(super) fn person(&self, user_id: &str) -> Person {
        self.people
            .by_id
            .get(user_id)
            .cloned()
            .unwrap_or_else(|| Person {
                name: user_id
                    .trim_start_matches('@')
                    .split(':')
                    .next()
                    .unwrap_or(user_id)
                    .to_owned(),
                avatar_url: None,
            })
    }

    pub(super) fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        self.device_menu = None;
        self.soundboard_menu = None;
        cx.notify();
    }
}

impl Render for CallView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (room_id, session) = {
            let state = self.state.read(cx);
            let room_id = state.call_room().unwrap_or_default().to_owned();
            let session = state
                .calls
                .session
                .clone()
                .filter(|session| session.room_id == room_id);
            (room_id, session)
        };
        if self.room != room_id {
            self.room.clone_from(&room_id);
            self.close_menu(cx);
        }
        let mut users: HashSet<String> = self
            .state
            .read(cx)
            .calls
            .participants_in(&room_id)
            .iter()
            .cloned()
            .collect();
        if let Some(session) = &session {
            users.extend(session.participants.iter().map(|p| p.user_id.clone()));
        }
        self.ensure_people(&room_id, &users, cx);
        self.ensure_repaint(cx);
        match &session {
            Some(session) => self.forget_stale(&session.video, window),
            None => {
                self.forget_stale(&[], window);
                self.focus = None;
            }
        }
        let on_stage = session.as_ref().is_some_and(|session| {
            matches!(
                session.status,
                CallStatus::Ringing | CallStatus::Connected | CallStatus::Reconnecting
            )
        });
        // Clips go into the call on screen, so the soundboard closes with it.
        if self
            .soundboard_menu
            .as_ref()
            .is_some_and(|menu| !on_stage || menu.read(cx).done())
        {
            self.close_menu(cx);
        }
        if self.plugin_dialog.as_ref().is_some_and(|dialog| {
            !crate::plugin_page::views(cx).any(|(id, _)| id == dialog.read(cx).plugin)
        }) {
            self.plugin_dialog = None;
        }
        if let Some(BarMenu::PluginChoice(plugin, _)) = &self.menu
            && crate::plugin_page::front(cx).is_none_or(|(id, _)| id != plugin)
        {
            self.close_menu(cx);
        }
        if on_stage && !self.on_stage {
            self.close_menu(cx);
            self.menu_places.borrow_mut().clear();
            self.mic_check = None;
            self.on_stage = true;
        }
        if !on_stage {
            // The player is part of the stage.
            crate::plugin_page::hide_player(cx);
            self.leave_stage(window);
        }
        let body = match session {
            Some(session) if on_stage => self.stage(&room_id, session, window, cx),
            session => self.prescreen(&room_id, session, cx),
        };
        v_flex()
            .id("call-view")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .relative()
            .bg(theme.background)
            .text_color(theme.foreground)
            .children(self.phone_bar(on_stage, window, cx))
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
            .children(self.open_menu(cx))
            .children(self.plugin_dialog.clone())
            .children(self.companion_dialog.clone())
            .children(self.participant_menu(window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_parse_and_match_their_tooltips() {
        let keys: Vec<_> = key_bindings()
            .iter()
            .map(|binding| binding.keystrokes()[0].key().to_owned())
            .collect();
        assert_eq!(keys, ["m", "d"]);
        assert!(MIC_KEY.ends_with('M') && SOUND_KEY.ends_with('D'));
    }
}
