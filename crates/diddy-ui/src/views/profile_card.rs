//! The profile card: banner, avatar, name in the user's colour, user ID,
//! presence, badges, bio and links. [`card_body`] draws it, for the popover
//! of [`ProfileCard`] next to the clicked name and for the preview of the
//! profile settings.
//!
//! On somebody else's card, Message (the main action), Call and a menu sit
//! right of the avatar, and a row of chips (their role, mutual rooms, a
//! foreign server) below the profile. The menu holds what else one can do:
//! copying, the server, Invite, Block and the moderation of the room the card
//! was opened in (`chips.rs`, `dialogs.rs`).

mod chips;
mod dialogs;
mod modules;
mod phone;
mod verification;

pub(super) use modules::activity_icon;

use std::rc::Rc;
use std::sync::Arc;
use web_time::{Duration, Instant};

use crate::theme::img;
use diddy_core::moderation::ModerationAction;
use diddy_core::{Badge, MemberModeration, PersonVerification, Presence, UserProfile, UserRef};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClipboardItem, Corners, ElementId, Entity, EntityId, EventEmitter,
    FocusHandle, FontWeight, Hsla, ImageSource, KeyDownEvent, ObjectFit, Pixels, Point,
    RenderImage, ScrollHandle, SharedString, Task, Window, anchored, deferred, div,
    linear_color_stop, linear_gradient, point, px,
};

use self::dialogs::CardDialog;
use self::modules::{ModuleData, TabHandler, card_modules};
use super::positioned_image::positioned_image;
use super::profile_decor::{decor_prefs, effect_overlay, frame_room, framed};
use super::styled_name::{name_style_of, styled_name};
use crate::avatar_motion_model::{AvatarPlace, animates};
use crate::components::{Avatar, Spinner, Tooltip, focus, h_flex, icon, status_icon, v_flex};
use crate::icons::Icon;
use crate::images;
use crate::profile_card_model::{
    AwaitedChange, CARD_WIDTH, InviteLoad, LARGE_CARD_WIDTH, WINDOW_MARGIN, card_position,
    dark_text_on,
};
use crate::profile_model::{name_color, parse_color, presence_label, shown_presence};
use crate::rail::RailSelection;
use crate::state::{AppState, StateChange, redraw_on};
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};
use diddy_core::profile::ImagePos;
use diddy_core::profile_decor::{fit_card_width, profile_effect, profile_frame};
use diddy_core::profile_layout::{
    CardLayout, CardTab, CardTheme, card_layout, hero_size, meta_chips, shown_layout,
    visible_modules,
};

/// Ring around the avatar that sets it off from the banner.
const AVATAR_RING: f32 = 4.;
/// The height of the header of a profile without a banner or colours.
const PLAIN_BANNER: f32 = 64.;
/// How long a chip shows its check after copying.
const COPIED_FOR: Duration = Duration::from_secs(2);
/// How long Call waits for a new direct chat to arrive before it calls.
const NEW_CHAT_WAIT: Duration = Duration::from_secs(10);
const NEW_CHAT_POLL: Duration = Duration::from_millis(200);
/// How long the card reads the member again after changing them, until sync
/// brings the change back.
const CHANGE_WAIT: Duration = Duration::from_secs(10);
const CHANGE_POLL: Duration = Duration::from_millis(250);

/// What one card shows.
pub struct CardData<'a> {
    pub user_id: &'a str,
    /// `None` while the profile is loading.
    pub profile: Option<&'a UserProfile>,
    /// Shown while there is no profile, or when it has no name or picture.
    pub fallback_name: &'a str,
    pub fallback_avatar: Option<&'a str>,
    pub presence: Option<Presence>,
    pub status_message: Option<&'a str>,
    /// Pictures that are picked but not uploaded yet.
    pub avatar_preview: Option<Arc<RenderImage>>,
    /// A picked banner and its visible part.
    pub banner_preview: Option<(Arc<RenderImage>, Option<ImagePos>)>,
}

/// Runs on a click on the card's avatar.
pub type AvatarHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// What the owner of a card adds to it.
#[derive(Default)]
pub struct CardParts {
    /// Buttons right of the avatar, below the banner (Message, Call).
    pub actions: Option<AnyElement>,
    /// The button after the user ID that copies it.
    pub id_action: Option<AnyElement>,
    /// The chips below the profile.
    pub meta: Option<AnyElement>,
    /// Notices and errors at the bottom.
    pub footer: Vec<AnyElement>,
    /// The large profile window rather than the popover.
    pub large: bool,
    /// The mutual rooms chip for the Shared tab of the tabs layout.
    pub shared_rooms: Option<AnyElement>,
    /// The open tab of the tabs layout; the first one when `None`.
    pub tab: Option<CardTab>,
    pub on_tab: Option<TabHandler>,
    /// Opens the large profile window.
    pub on_avatar: Option<AvatarHandler>,
    /// The banner's top corners, to fit the surface around the card; small
    /// when `None`.
    pub corner: Option<Pixels>,
    /// A phone preview clips the effect to the cover, just like the live sheet.
    pub banner_effect: Option<AnyElement>,
}

/// The colours of a card: the owner can pin it to light or dark.
pub fn card_theme(profile: Option<&UserProfile>, cx: &App) -> Theme {
    let settings = card_layout(profile.and_then(|p| p.diddy.as_ref()));
    let pinned = match settings.theme {
        CardTheme::Auto => return cx.theme().clone(),
        CardTheme::Light => Theme::light(None),
        CardTheme::Dark => Theme::dark(None),
    };
    if cx.theme().monochrome {
        pinned.into_monochrome()
    } else {
        pinned
    }
}

pub fn card_surface(theme: &Theme) -> Hsla {
    theme.popover
}

/// The card without the surface around it.
pub fn card_body(data: CardData, parts: CardParts, view: EntityId, cx: &mut App) -> AnyElement {
    let theme = card_theme(data.profile, cx);
    let diddy = data.profile.and_then(|p| p.diddy.as_ref());
    let settings = card_layout(diddy);
    let layout = shown_layout(&settings, parts.large);
    let compact = layout == CardLayout::Compact;
    let (banner_height, avatar_size) = hero_size(layout, parts.large.then_some(&settings.big));
    let name = data
        .profile
        .and_then(|p| p.display_name.clone())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| data.fallback_name.to_owned());
    let color = name_color(data.user_id, data.profile, &theme);
    let name_style = name_style_of(data.profile, cx);
    let accent = accent_of(data.profile).map(|(accent, _)| accent);

    let avatar = match data.avatar_preview {
        Some(picture) => img(ImageSource::from(picture))
            .size(px(avatar_size))
            .rounded_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        None => {
            let url = data
                .profile
                .and_then(|p| p.avatar_url.clone())
                .or_else(|| data.fallback_avatar.map(str::to_owned));
            let mut avatar = Avatar::new(name.clone())
                .seed(data.user_id.to_owned())
                .place(AvatarPlace::ProfileCard)
                .image(url)
                .size(px(avatar_size));
            if let Some(presence) = data.presence {
                avatar = avatar.presence(presence);
            }
            avatar.into_any_element()
        }
    };
    let status_message = data
        .status_message
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_owned);

    let corner = parts.corner.unwrap_or(radius::SMALL);
    let banner = banner(
        data.profile,
        data.banner_preview,
        color,
        (banner_height, PLAIN_BANNER),
        corner,
        view,
        cx,
    );
    let banner = cover(banner, parts.banner_effect);
    let badges: Vec<AnyElement> = data
        .profile
        .iter()
        .flat_map(|p| &p.badges)
        .enumerate()
        .map(|(ix, badge)| badge_chip(ix, badge, &theme, view, cx))
        .collect();
    let small = |text: String| {
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(text)
    };
    let modules = card_modules(
        ModuleData {
            diddy,
            accent,
            layout,
            modules: visible_modules(&settings, layout),
            shared_rooms: parts.shared_rooms,
            tab: parts.tab,
            on_tab: parts.on_tab,
        },
        &theme,
    );
    let version = diddy
        .and_then(|d| d.client_version.clone())
        .map(|version| small(diddy_i18n::t!("Diddy {{version}}", version = version)));

    let ring = div()
        .id("profile-card-avatar")
        .flex_none()
        .p(px(AVATAR_RING))
        .rounded_full()
        .bg(card_surface(&theme))
        .child(avatar)
        .when_some(parts.on_avatar, |el, on_avatar| {
            el.cursor_pointer()
                .hover(|el| el.opacity(0.9))
                .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("View Full Profile"), cx))
                .on_click(move |_, window, cx| on_avatar(window, cx))
        });
    let name_size = if parts.large {
        px(font_size::TITLE2)
    } else if compact {
        px(font_size::CALLOUT)
    } else {
        px(font_size::HEADLINE)
    };

    let details = v_flex()
        .px(px(if compact { 12. } else { 16. }))
        .pb(px(if compact { 12. } else { 16. }))
        .gap(px(if compact { 8. } else { 12. }))
        .text_color(theme.foreground)
        .child(
            h_flex()
                .mt(px(-(avatar_size / 2. + AVATAR_RING)))
                .items_end()
                .justify_between()
                .gap_2()
                .child(ring)
                .child(
                    h_flex()
                        .min_w_0()
                        .justify_end()
                        .gap_2()
                        .when(data.profile.is_none(), |el| {
                            el.child(Spinner::new().size(px(16.)))
                        })
                        .children(parts.actions),
                ),
        )
        .child(
            v_flex()
                .gap(px(if compact { 2. } else { 4. }))
                .child(
                    div()
                        .text_size(name_size)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(styled_name(name, &name_style, Some(color))),
                )
                .child(
                    h_flex()
                        .gap(px(4.))
                        .child(small(data.user_id.to_owned()).min_w_0().truncate())
                        .children(parts.id_action),
                )
                .children(data.presence.map(|presence| {
                    h_flex()
                        .gap(px(6.))
                        .child(status_icon(presence, px(10.)))
                        .child(small(presence_label(presence).to_owned()))
                }))
                .children(status_message.map(|message| {
                    div()
                        .text_size(fs(font_size::BODY))
                        .line_height(fs(18.))
                        .child(message)
                }))
                .when(!badges.is_empty(), |el| {
                    el.child(h_flex().flex_wrap().gap_1p5().children(badges))
                }),
        )
        .children(modules)
        .children(parts.meta)
        .children(version)
        .children(parts.footer);

    v_flex()
        .w_full()
        .child(banner)
        .child(details)
        .into_any_element()
}

enum CardFile {
    Banner(String),
    Badge(String),
}

/// A picture of the card besides the profile picture. It moves where that one
/// does.
#[derive(IntoElement)]
struct CardPicture {
    still: Arc<RenderImage>,
    /// Where it may have more frames.
    file: Option<CardFile>,
    pos: Option<ImagePos>,
    corners: Corners<Pixels>,
    view: EntityId,
}

impl RenderOnce for CardPicture {
    // The frame is chosen here and not by the card: only what is laid out within
    // the sheet of a phone knows that no sheet lies over it.
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let places = &crate::settings::get(cx).animated_avatars;
        let moves = animates(AvatarPlace::ProfileCard, places, false, false);
        let view = Some(self.view);
        let frame = match self.file.filter(|_| moves) {
            Some(CardFile::Banner(uri)) => images::moving_banner(&uri, view, cx),
            Some(CardFile::Badge(uri)) => images::animated_thumbnail(&uri, 16, view, cx),
            None => None,
        };
        positioned_image(frame.unwrap_or(self.still), self.pos, self.corners)
    }
}

/// Decorations must never obscure the profile text or its controls.
fn cover(banner: AnyElement, effect: Option<AnyElement>) -> AnyElement {
    let Some(effect) = effect else { return banner };
    div()
        .relative()
        .flex_none()
        .w_full()
        .overflow_hidden()
        .child(banner)
        .child(effect)
        .into_any_element()
}

/// The banner picture, else the card colours of the profile, else the name
/// colour.
fn banner(
    profile: Option<&UserProfile>,
    preview: Option<(Arc<RenderImage>, Option<ImagePos>)>,
    name: Hsla,
    (height, plain): (f32, f32),
    corner: Pixels,
    view: EntityId,
    cx: &mut App,
) -> AnyElement {
    let diddy = profile.and_then(|p| p.diddy.as_ref());
    let picked = preview.is_some();
    let picture = preview.or_else(|| {
        let diddy = diddy?;
        let picture = images::banner(diddy.banner_mxc()?, Some(view), cx)?;
        Some((picture, diddy.banner_pos()))
    });
    if let Some((picture, pos)) = picture {
        let top = Corners {
            top_left: corner,
            top_right: corner,
            ..Corners::default()
        };
        return div()
            .relative()
            .w_full()
            .h(px(height))
            .flex_none()
            .child(CardPicture {
                still: picture,
                file: diddy
                    .and_then(|d| d.banner_mxc())
                    .filter(|_| !picked)
                    .map(|uri| CardFile::Banner(uri.to_owned())),
                pos,
                corners: top,
                view,
            })
            .into_any_element();
    }
    let card = diddy.and_then(|d| d.card.as_ref());
    let color = |value: Option<&String>| value.and_then(|v| parse_color(v));
    let from = card.and_then(|c| color(c.from.as_ref()));
    let to = card.and_then(|c| color(c.to.as_ref()));
    let accent = card.and_then(|c| color(c.accent.as_ref()));
    // Without a picture or colours of their own the header stays low and
    // quiet: a tint of the name colour.
    let height = if from.or(accent).is_none() {
        height.min(plain)
    } else {
        height
    };
    let area = div().w_full().h(px(height)).flex_none().rounded_t(corner);
    match (from, to) {
        (Some(from), Some(to)) => {
            let angle = card.and_then(|c| c.angle).unwrap_or(135.) as f32;
            area.bg(linear_gradient(
                angle,
                linear_color_stop(from, 0.),
                linear_color_stop(to, 1.),
            ))
        }
        _ => area.bg(from.or(accent).unwrap_or_else(|| name.opacity(0.22))),
    }
    .into_any_element()
}

/// A badge as a pill with its picture or emoji; the tooltip says who gave it.
fn badge_chip(ix: usize, badge: &Badge, theme: &Theme, view: EntityId, cx: &mut App) -> AnyElement {
    let border = badge
        .color
        .as_deref()
        .and_then(parse_color)
        .unwrap_or(theme.border);
    let picture = badge.image_mxc.as_deref().and_then(|uri| {
        Some(CardPicture {
            still: images::thumbnail(uri, 16, Some(view), cx)?,
            file: Some(CardFile::Badge(uri.to_owned())),
            pos: None,
            corners: Corners::default(),
            view,
        })
    });
    let emoji = badge.emoji.clone().filter(|_| picture.is_none());
    let tooltip: SharedString = match &badge.given_by {
        Some(giver) => diddy_i18n::t!(
            "{{name}}, given by {{giver}}",
            name = badge.label(),
            giver = giver
        )
        .into(),
        None => badge.label().to_owned().into(),
    };
    h_flex()
        .id(ElementId::named_usize("profile-badge", ix))
        .gap_1()
        .px_2()
        .py_0p5()
        .rounded_full()
        .max_w_full()
        .map(|el| {
            if theme.cell.is_some() {
                el.bg(theme.foreground.opacity(0.06))
                    .text_color(theme.muted_foreground)
            } else {
                el.border_1().border_color(border)
            }
        })
        .text_xs()
        .children(picture.map(|picture| div().relative().flex_none().size(px(14.)).child(picture)))
        .children(emoji)
        .child(div().min_w_0().truncate().child(badge.label().to_owned()))
        .tooltip(move |_, cx| Tooltip::text(tooltip.clone(), cx))
        .into_any_element()
}

/// The profile's accent colour and the text colour that reads on it.
fn accent_of(profile: Option<&UserProfile>) -> Option<(Hsla, Hsla)> {
    let accent = profile?
        .diddy
        .as_ref()?
        .card
        .as_ref()?
        .accent
        .as_deref()
        .and_then(parse_color)?;
    let rgb = accent.to_rgb();
    let text = if dark_text_on(rgb.r, rgb.g, rgb.b) {
        gpui::black()
    } else {
        gpui::white()
    };
    Some((accent, text))
}

pub enum ProfileCardEvent {
    Close,
    /// "Edit Profile" on the own card.
    Edit,
    /// "Explore Community" of the server chip.
    ExploreServer(String),
}

/// The menus of the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CardMenu {
    Server,
    Power,
    Mutual,
    Options,
}

/// Which button shows its check after copying.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Copied {
    /// The user ID or the link to the user.
    User,
    Server,
}

enum Mutual {
    Loading,
    Loaded(Vec<String>),
    /// The server does not tell, and nothing is known locally.
    Failed,
}

pub struct ProfileCard {
    state: Entity<AppState>,
    /// What the opener knew about the user; shown until the profile arrives.
    user: UserRef,
    /// Keeps the user's presence current while the card is open.
    _watched: Rc<[String]>,
    /// The room the card was opened in: moderation and power apply there.
    room_id: Option<String>,
    focus: FocusHandle,
    /// Where the card was clicked, and the span of the window it keeps clear.
    click: Point<Pixels>,
    keep: Option<(f32, f32)>,
    /// The direct chat is being opened.
    opening_chat: bool,
    /// The direct chat is being opened to call.
    calling: bool,
    copied: Option<Copied>,
    copies: u64,
    menu: Option<(CardMenu, Point<Pixels>)>,
    dialog: Option<CardDialog>,
    /// The card was made for its dialog alone: only that is drawn, and the
    /// card goes with it.
    only_dialog: bool,
    /// How often "Invite to Room" was opened: numbers each opening.
    invite_openings: u64,
    /// What the user may do to the member in `room_id`, once known.
    moderation: Option<MemberModeration>,
    /// Reads `moderation`; a newer read drops an older one.
    moderation_read: Option<Task<()>>,
    mutual: Mutual,
    /// Whether the person is verified, once known.
    verification: Option<PersonVerification>,
    /// Reads `verification`; a newer read drops an older one.
    verification_read: Option<Task<()>>,
    /// A verification with the person was under way when last looked.
    flow_open: bool,
    /// Whether the user is on the ignore list, once known.
    ignored: Option<bool>,
    blocking: bool,
    /// A power level change is being sent.
    power_busy: bool,
    /// The action of the notice (Unban, Cancel Invite, Let In) that is running.
    notice_busy: Option<ModerationAction>,
    error: Option<SharedString>,
    /// The large profile window, opened from the avatar.
    large: bool,
    /// The open tab of the tabs layout.
    tab: Option<CardTab>,
    /// When the card opened: uploaded effect layers are timed from here.
    opened_at: Instant,
    /// Redraws the card when an effect layer comes or goes.
    effect_tick: Option<Task<()>>,
    /// What scrolls on a phone.
    scroll: ScrollHandle,
}

impl EventEmitter<ProfileCardEvent> for ProfileCard {}

impl ProfileCard {
    /// A card for `user`, next to a click at `click` (window coordinates),
    /// about their membership of `room_id`. `keep` is what it should not
    /// cover (see [`crate::profile_card_model::kept_span`]).
    pub fn new(
        user: UserRef,
        room_id: Option<String>,
        click: Point<Pixels>,
        keep: Option<(f32, f32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |this, _, cx| {
            this.follow_verification(cx);
            cx.notify();
        })
        .detach();
        redraw_on(
            &state,
            cx,
            |this: &Self, change, _| matches!(change, StateChange::Profile(id) | StateChange::Presence(id) if *id == this.user.id),
        );
        // Somebody looking at a profile wants the current one.
        state.update(cx, |state, cx| {
            state.request_profile(user.id.clone(), true, cx)
        });
        let own = state.read(cx).own_user_id() == Some(user.id.as_str());
        if !own {
            let presence = state.read(cx).core().request_presence(user.id.clone());
            crate::spawn_request(cx, async move {
                // Common: many servers do not share presence.
                if let Err(err) = presence.await {
                    tracing::debug!("no presence: {err:#}");
                }
            })
            .detach();
        }
        let watched: Rc<[String]> = (!own).then(|| user.id.clone()).into_iter().collect();
        state.update(cx, |state, cx| state.watch_presence(&watched, cx));
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut this = Self {
            state,
            user,
            _watched: watched,
            room_id,
            focus,
            click,
            keep,
            opening_chat: false,
            calling: false,
            copied: None,
            copies: 0,
            menu: None,
            dialog: None,
            only_dialog: false,
            invite_openings: 0,
            moderation: None,
            moderation_read: None,
            mutual: if own { Mutual::Failed } else { Mutual::Loading },
            verification: None,
            verification_read: None,
            flow_open: false,
            ignored: None,
            blocking: false,
            power_busy: false,
            notice_busy: None,
            error: None,
            large: false,
            tab: None,
            opened_at: Instant::now(),
            effect_tick: None,
            scroll: ScrollHandle::new(),
        };
        this.read_moderation(None, cx);
        if !own {
            this.load_mutual_rooms(cx);
            this.load_ignored(cx);
            this.load_verification(cx);
        }
        this
    }

    /// Whether it is the own card, and whether the person is there with what they say about it.
    fn standing(&self, cx: &App) -> (bool, Option<Presence>, Option<String>) {
        let state = self.state.read(cx);
        let id = &self.user.id;
        if state.own_user_id() == Some(id.as_str()) {
            let own = &state.own_presence;
            return (true, Some(own.presence), own.status_message.clone());
        }
        let known = state.presences.get(id);
        let status = state
            .profile(id)
            .and_then(|p| p.diddy.as_ref())
            .and_then(|d| d.status);
        (
            false,
            shown_presence(known.map(|p| p.state), status),
            known.and_then(|p| p.status_msg.clone()),
        )
    }

    /// The name the card speaks of the user by.
    fn display_name(&self, cx: &App) -> String {
        self.state
            .read(cx)
            .profile(&self.user.id)
            .and_then(|p| p.display_name.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| self.user.name.clone())
    }

    /// Reads where the member stands again after the card changed them, until
    /// the change shows or [`CHANGE_WAIT`] is over.
    fn follow_change(&mut self, change: AwaitedChange, cx: &mut Context<Self>) {
        self.read_moderation(Some(change), cx);
    }

    fn read_moderation(&mut self, awaited: Option<AwaitedChange>, cx: &mut Context<Self>) {
        let Some(room_id) = self.room_id.clone() else {
            return;
        };
        let user_id = self.user.id.clone();
        let started = Instant::now();
        self.moderation_read = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(task) = this.update(cx, |this, cx| {
                    this.state
                        .read(cx)
                        .core()
                        .member_moderation(room_id.clone(), user_id.clone())
                }) else {
                    return;
                };
                let result = task.await;
                let seen = this
                    .update(cx, |this, cx| {
                        let seen = match result {
                            Ok(moderation) => {
                                let seen = awaited.is_none_or(|change| {
                                    change.seen(moderation.standing, moderation.target_power)
                                });
                                this.moderation = Some(moderation);
                                seen
                            }
                            Err(err) => {
                                tracing::debug!("no moderation facts: {err:#}");
                                true
                            }
                        };
                        cx.notify();
                        seen
                    })
                    .unwrap_or(true);
                if seen || started.elapsed() >= CHANGE_WAIT {
                    return;
                }
                cx.background_executor().timer(CHANGE_POLL).await;
            }
        }));
    }

    fn load_mutual_rooms(&mut self, cx: &mut Context<Self>) {
        let task = self
            .state
            .read(cx)
            .core()
            .mutual_rooms(self.user.id.clone());
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.mutual = match result {
                    Ok(rooms) => Mutual::Loaded(rooms),
                    Err(err) => {
                        tracing::debug!("no mutual rooms: {err:#}");
                        Mutual::Failed
                    }
                };
                this.invite_answer(InviteLoad::mutual_known, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_ignored(&mut self, cx: &mut Context<Self>) {
        let task = self.state.read(cx).core().ignored_users();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(users) => this.ignored = Some(users.contains(&this.user.id)),
                    Err(err) => tracing::debug!("no ignore list: {err:#}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn copy(&mut self, text: String, chip: Copied, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(chip);
        self.copies += 1;
        let copies = self.copies;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_FOR).await;
            this.update(cx, |this, cx| {
                if this.copies == copies {
                    this.copied = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Opens the direct chat with the user and closes the card.
    fn message(&mut self, cx: &mut Context<Self>) {
        if self.opening_chat || self.calling {
            return;
        }
        self.opening_chat = true;
        self.error = None;
        cx.notify();
        let ticket = self.state.update(cx, |state, _| state.ask_for_room());
        let start = self.state.read(cx).core().start_dm(self.user.id.clone());
        cx.spawn(async move |this, cx| {
            let result = start.await;
            this.update(cx, |this, cx| {
                this.opening_chat = false;
                match result {
                    Ok(room_id) => {
                        this.state.update(cx, |state, cx| {
                            state.show_asked_room(ticket, RailSelection::Home, room_id, cx)
                        });
                        cx.emit(ProfileCardEvent::Close);
                    }
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Calls the user in the direct chat with them, which is created first
    /// if there is none. A call in a direct chat rings.
    fn call(&mut self, cx: &mut Context<Self>) {
        if self.opening_chat || self.calling {
            return;
        }
        self.calling = true;
        self.error = None;
        cx.notify();
        // The call starts either way; only whether it brings the chat on screen changes.
        let ticket = self.state.update(cx, |state, _| state.ask_for_room());
        let start = self.state.read(cx).core().start_dm(self.user.id.clone());
        cx.spawn(async move |this, cx| {
            let room_id = match start.await {
                Ok(room_id) => room_id,
                Err(err) => {
                    this.update(cx, |this, cx| {
                        this.calling = false;
                        this.error = Some(format!("{err:#}").into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            // A new chat has to be known as a direct one, or the call would
            // notify instead of ring.
            let mut waited = Duration::ZERO;
            while waited < NEW_CHAT_WAIT {
                let known = this
                    .update(cx, |this, cx| {
                        this.state
                            .read(cx)
                            .rooms
                            .iter()
                            .any(|room| room.id == room_id && room.is_direct)
                    })
                    .unwrap_or(true);
                if known {
                    break;
                }
                cx.background_executor().timer(NEW_CHAT_POLL).await;
                waited += NEW_CHAT_POLL;
            }
            this.update(cx, |this, cx| {
                this.calling = false;
                let state = this.state.clone();
                state.update(cx, |state, cx| {
                    state.show_asked_room(ticket, RailSelection::Home, room_id.clone(), cx)
                });
                if !state.read(cx).calls.in_call(&room_id) {
                    super::call::start_call(&state, room_id, false, cx);
                }
                cx.emit(ProfileCardEvent::Close);
            })
            .ok();
        })
        .detach();
    }

    /// Puts the user on the ignore list or takes them off.
    fn toggle_block(&mut self, cx: &mut Context<Self>) {
        if self.blocking {
            return;
        }
        let block = self.ignored != Some(true);
        self.blocking = true;
        self.error = None;
        let core = self.state.read(cx).core().clone();
        let task = if block {
            core.ignore_user(self.user.id.clone())
        } else {
            core.unignore_user(self.user.id.clone())
        };
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.blocking = false;
                match result {
                    Ok(()) => this.ignored = Some(block),
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Redraws the card in `ms`, when an effect layer comes or goes.
    fn schedule_effect(&mut self, ms: Option<f64>, cx: &mut Context<Self>) {
        self.effect_tick = ms.map(|ms| {
            let wait = Duration::from_secs_f64((ms + 1.).max(16.) / 1000.);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
        });
    }

    /// Turns the popover into the large profile window.
    fn open_large(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.large = true;
        self.tab = None;
        self.menu = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    /// A click outside the card closes it, unless a menu or dialog of the
    /// card is open: the click may be on it, and they close themselves.
    fn click_outside(&mut self, cx: &mut Context<Self>) {
        if self.dialog.is_none() && self.menu.is_none() {
            cx.emit(ProfileCardEvent::Close);
        }
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.close_menu(cx);
        } else if self.dialog.is_some() {
            self.close_dialog(window, cx);
        } else {
            cx.emit(ProfileCardEvent::Close);
        }
    }

    /// Message, or Edit profile on the own card, as the main action, then
    /// Call and the menu. Message takes the profile's accent colour.
    fn actions(&self, own: bool, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let profile = self.state.read(cx).profile(&self.user.id);
        let (fill, text) = accent_of(profile).unwrap_or((theme.primary, theme.primary_foreground));
        let solid = {
            let theme = theme.clone();
            move |id: &'static str, glyph: Icon, label: &'static str, busy: bool| {
                focus::control(pill(id, glyph, label, busy), &theme)
                    .bg(fill)
                    .text_color(text)
                    .hover(move |el| el.opacity(0.9))
            }
        };
        let main = if own {
            solid(
                "profile-edit",
                Icon::Pencil,
                diddy_i18n::t!("Edit Profile"),
                false,
            )
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ProfileCardEvent::Edit)))
        } else {
            solid(
                "profile-message",
                Icon::Message,
                diddy_i18n::t!("Message"),
                self.opening_chat,
            )
            .on_click(cx.listener(|this, _, _, cx| this.message(cx)))
        };
        let call = (!own).then(|| {
            let in_call = self.state.read(cx).calls.active_room().is_some();
            let tip = if in_call {
                diddy_i18n::t!("Leaves your current call")
            } else {
                diddy_i18n::t!("Call Privately")
            };
            round("profile-call", Icon::Phone, tip, self.calling, theme)
                .on_click(cx.listener(|this, _, _, cx| this.call(cx)))
        });
        let more = round(
            "profile-more",
            Icon::HorizontalDots,
            diddy_i18n::t!("More options"),
            self.blocking,
            theme,
        )
        .on_click(cx.listener(|this, event, _, cx| this.toggle_menu(CardMenu::Options, event, cx)));
        h_flex()
            .flex_wrap()
            .justify_end()
            .gap(px(4.))
            .child(main)
            .children(call)
            .child(more)
            .into_any_element()
    }

    /// The button after the user ID that copies it.
    fn copy_id(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let id = self.user.id.clone();
        let copied = self.copied == Some(Copied::User);
        let hover = theme.ghost_hover;
        let button = h_flex()
            .id("profile-copy-id")
            .flex_none()
            .size(px(22.))
            .justify_center()
            .rounded(radius::SMALL)
            .child(if copied {
                icon(Icon::Check, px(14.)).color(theme.success)
            } else {
                icon(Icon::Link, px(14.)).color(theme.muted_foreground)
            })
            .tooltip(move |_, cx| {
                let tip = if copied {
                    diddy_i18n::t!("Copied")
                } else {
                    diddy_i18n::t!("Copy User ID")
                };
                Tooltip::text(tip, cx)
            });
        focus::control(button, theme)
            .cursor_pointer()
            .hover(move |el| el.bg(hover))
            .on_click(cx.listener(move |this, _, _, cx| this.copy(id.clone(), Copied::User, cx)))
            .into_any_element()
    }
}

/// A 32 px pill button with an icon, or a spinner while `busy`.
fn pill(
    id: &'static str,
    glyph: Icon,
    label: &'static str,
    busy: bool,
) -> gpui::Stateful<gpui::Div> {
    h_flex()
        .id(id)
        .flex_none()
        .h(fs(32.))
        // Tight, so that the row also fits beside the avatar at the largest
        // text size.
        .px(px(10.))
        .gap(px(6.))
        .rounded_full()
        .cursor_pointer()
        .text_size(fs(font_size::BODY))
        .font_weight(FontWeight::MEDIUM)
        .map(|el| {
            if busy {
                el.child(Spinner::new().size(px(14.)))
            } else {
                el.child(icon(glyph, px(14.)).filled(true))
            }
        })
        .child(label)
}

/// A round 30 px button next to the pill, in the card's colours, which may be
/// pinned to light or dark.
fn round(
    id: &'static str,
    glyph: Icon,
    tooltip: &'static str,
    busy: bool,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    let hover = theme.secondary_hover;
    let button = h_flex()
        .id(id)
        .flex_none()
        // Only an icon, which does not grow with the text either.
        .size(px(30.))
        .justify_center()
        .rounded_full()
        .bg(theme.secondary)
        .border_1()
        .border_color(theme.secondary_line)
        .text_color(theme.foreground)
        .tooltip(move |_, cx| Tooltip::text(tooltip, cx))
        .map(|el| {
            if busy {
                el.child(Spinner::new().size(px(14.)))
            } else {
                el.child(icon(glyph, px(16.)))
            }
        });
    focus::control(button, theme)
        .cursor_pointer()
        .hover(move |el| el.bg(hover))
}

impl Render for ProfileCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::media_budget::begin(cx);
        if self.only_dialog {
            let viewport = window.viewport_size();
            return div()
                .absolute()
                .size_0()
                .children(self.render_dialog(viewport, cx));
        }
        if self.state.read(cx).phone {
            let viewport = window.viewport_size();
            let sheet = self.render_on_phone(window, cx);
            let card = deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .relative()
                        .w(viewport.width)
                        .h(viewport.height)
                        .child(sheet),
                ),
            )
            .with_priority(1);
            return div()
                .absolute()
                .size_0()
                .child(card)
                .children(self.render_menu(cx))
                .children(self.render_dialog(viewport, cx));
        }
        let id = self.user.id.clone();
        let (own, presence, status_message) = self.standing(cx);
        let profile: Option<Arc<UserProfile>> = self.state.read(cx).profiles.get(&id).cloned();
        let card_theme = card_theme(profile.as_deref(), cx);
        let surface = card_surface(&card_theme);
        let settings = card_layout(profile.as_deref().and_then(|p| p.diddy.as_ref()));
        let layout = shown_layout(&settings, self.large);
        let show = meta_chips(layout, &visible_modules(&settings, layout));
        let view = cx.weak_entity();
        let on_tab: TabHandler = Rc::new(move |tab, _, cx| {
            view.update(cx, |this, cx| {
                this.tab = Some(tab);
                cx.notify();
            })
            .ok();
        });
        let view = cx.weak_entity();
        let on_avatar: AvatarHandler = Rc::new(move |window, cx| {
            view.update(cx, |this, cx| this.open_large(window, cx)).ok();
        });
        let parts = CardParts {
            actions: Some(self.actions(own, &card_theme, cx)),
            id_action: Some(self.copy_id(&card_theme, cx)),
            meta: self.chips(own, show, &card_theme, cx),
            footer: self.notices(cx),
            large: self.large,
            shared_rooms: (show.mutual_tab && !own)
                .then(|| self.mutual_chip(&card_theme, cx))
                .flatten(),
            tab: self.tab,
            on_tab: Some(on_tab),
            on_avatar: (!self.large).then_some(on_avatar),
            // Inside the card's border.
            corner: Some(radius::PANEL - px(2.)),
            banner_effect: None,
        };
        let body = card_body(
            CardData {
                user_id: &id,
                profile: profile.as_deref(),
                fallback_name: &self.user.name,
                fallback_avatar: self.user.avatar_url.as_deref(),
                presence,
                status_message: status_message.as_deref(),
                avatar_preview: None,
                banner_preview: None,
            },
            parts,
            cx.entity_id(),
            cx,
        );
        let viewport = window.viewport_size();
        let accent = accent_of(profile.as_deref()).map(|(accent, _)| accent);
        let diddy = profile.as_deref().and_then(|p| p.diddy.as_ref());
        let prefs = decor_prefs(cx);
        let frame = profile_frame(diddy).filter(|_| prefs.frames);
        let available = f32::from(viewport.width) - 2. * WINDOW_MARGIN;
        let preferred = if self.large {
            LARGE_CARD_WIDTH
        } else {
            CARD_WIDTH
        };
        let width = match &frame {
            Some(frame) => fit_card_width(preferred, available, frame.geometry()),
            None => preferred.min(available),
        };
        let room = frame_room(frame.as_ref(), width);
        let max_height = viewport.height - px(2. * WINDOW_MARGIN + room.top + room.bottom);

        let surface = v_flex()
            .id("profile-card")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.escape(window, cx);
                }
            }))
            .occlude()
            .w(px(width))
            .max_h(max_height)
            .overflow_y_scroll()
            .text_color(card_theme.foreground)
            .bg(surface)
            .rounded(radius::PANEL)
            .map(|el| match accent {
                Some(accent) => el.border_2().border_color(accent),
                None => el.border_1().border_color(card_theme.border),
            })
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.click_outside(cx)))
            .child(body);
        let effect = profile_effect(diddy).map(|effect| {
            let elapsed = self.opened_at.elapsed().as_secs_f64() * 1000.;
            effect_overlay(&effect, width, elapsed, cx.entity_id(), cx)
        });
        self.schedule_effect(effect.as_ref().and_then(|e| e.next_change_in), cx);
        let surface = div()
            .relative()
            .flex_none()
            .child(surface)
            .children(effect.map(|effect| effect.element))
            .into_any_element();
        let surface = match &frame {
            Some(frame) => framed(surface, frame, width, cx.entity_id(), cx),
            None => surface,
        };

        let card = if self.large {
            // Centred over a dimmed window; a click on the dim closes it.
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("profile-card-backdrop")
                        .occlude()
                        .w(viewport.width)
                        .h(viewport.height)
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::black().opacity(0.5))
                        .child(surface),
                ),
            )
            .with_priority(1)
        } else {
            let (x, y) = card_position(
                f32::from(self.click.x),
                f32::from(self.click.y),
                f32::from(viewport.width),
                width,
                self.keep,
            );
            deferred(
                anchored()
                    .position(point(px(x), px(y)))
                    .snap_to_window_with_margin(px(WINDOW_MARGIN))
                    .child(surface),
            )
            .with_priority(1)
        };

        div()
            .absolute()
            .size_0()
            .child(card)
            .children(self.render_menu(cx))
            .children(self.render_dialog(viewport, cx))
    }
}
