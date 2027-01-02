use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::theme::img;
use diddy_core::bot_card::{
    self, BotCard, CardAction, CardTone, Chart, PlayerControls, QueueItem, TrackCard, TrackState,
};
use diddy_core::music_card::{self, MusicCard, MusicService};
use diddy_core::{MessageCard, PreviewImage};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, DispatchPhase, ElementId, EntityId, FontWeight, Global, Hsla, ImageSource,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, SharedString, canvas,
    div, hsla, linear_color_stop, linear_gradient, px, svg,
};

use crate::assets;
use crate::assets::MONO_FONT;
use crate::components::{Tooltip, h_flex, v_flex};
use crate::failed_action::FailedAction;
use crate::link_cache;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, fs};
use crate::track_player::{self, Playback, Track};
use crate::watchers::{self, Watched};

/// Widest bot card.
const CARD_MAX_WIDTH: f32 = 460.;
/// Widest note chip.
const NOTE_MAX_WIDTH: f32 = 520.;
/// Widest music card.
const MUSIC_MAX_WIDTH: f32 = 340.;
/// Buttons stay disabled this long after one was pressed.
const BUSY_FOR: Duration = Duration::from_millis(700);
/// How often a playing track card's bar moves.
const TICK: Duration = Duration::from_secs(1);

/// The volume panel or the "⋯" menu of one card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
    Volume,
    More,
}

#[derive(Default)]
struct CardUi {
    busy_until: Option<Instant>,
    /// The card (by key) whose panel is open.
    open: Option<(String, Panel)>,
    /// The volume slider while it is dragged: card and value.
    volume: Option<(String, f64)>,
    /// The pointer over a seekable bar: card and 0..1.
    hover: Option<(String, f32)>,
    ticking: bool,
    /// When the last ticking card was drawn; the timer stops once none is.
    tick_wanted: Option<Instant>,
}

impl Global for CardUi {}

fn busy(cx: &mut App) -> bool {
    cx.default_global::<CardUi>()
        .busy_until
        .is_some_and(|until| Instant::now() < until)
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0., |d| d.as_millis() as f64)
}

/// Types `command` into the room as you, unless a button was just pressed.
fn send(room_id: &str, command: String, cx: &mut App) {
    if busy(cx) {
        return;
    }
    cx.default_global::<CardUi>().busy_until = Some(Instant::now() + BUSY_FOR);
    let request = AppState::global(cx)
        .read(cx)
        .core()
        .send_card_action(room_id.to_owned(), command);
    cx.spawn(async move |cx| {
        if let Err(err) = request.await {
            cx.update(|cx| FailedAction::CardCommand.tell(&err, cx));
        }
        cx.background_executor().timer(BUSY_FOR).await;
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
    cx.refresh_windows();
}

/// Keeps redrawing once a second while a playing track card is on screen.
fn want_ticks(cx: &mut App) {
    let ui = cx.default_global::<CardUi>();
    ui.tick_wanted = Some(Instant::now());
    if std::mem::replace(&mut ui.ticking, true) {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(TICK).await;
            let keep = cx.update(|cx| {
                let ui = cx.default_global::<CardUi>();
                let keep = ui.tick_wanted.is_some_and(|at| at.elapsed() < TICK * 3);
                if keep {
                    watchers::redraw(Watched::CardClock, cx);
                } else {
                    ui.ticking = false;
                }
                keep
            });
            if !keep {
                break;
            }
        }
    })
    .detach();
}

/// The card of a message. `key` tells cards apart; `room_id` is where the
/// buttons send their commands (no buttons without one).
pub(super) fn render(
    key: &str,
    card: &MessageCard,
    room_id: Option<&str>,
    max_width: f32,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    match card {
        MessageCard::Bot(card) => render_bot_card(key, card, room_id, max_width, view, cx),
        MessageCard::Music(card) => render_music_card(key, card, max_width, view, cx),
    }
}

fn render_bot_card(
    key: &str,
    card: &BotCard,
    room_id: Option<&str>,
    max_width: f32,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    match card {
        BotCard::Note(note) => return render_note(key, note, max_width, &theme),
        BotCard::Track(track) => {
            if let Some(controls) = track.controls.as_ref() {
                return render_player(key, track, controls, room_id, max_width, view, cx);
            }
        }
        _ => {}
    }
    let body: Vec<AnyElement> = match card {
        BotCard::Track(track) => track_body(key, track, room_id, view, cx),
        BotCard::Queue(queue) => queue_body(queue, &theme),
        BotCard::Help { groups, note } => {
            let mut parts: Vec<AnyElement> = groups
                .iter()
                .map(|group| {
                    v_flex()
                        .gap(px(6.))
                        .child(section_title(&group.title))
                        .children(group.items.iter().map(|item| {
                            v_flex()
                                .gap(px(2.))
                                .text_size(fs(13.))
                                .child(code(&item.usage, &theme))
                                .child(SharedString::from(item.desc.clone()))
                        }))
                        .into_any_element()
                })
                .collect();
            parts.extend(note.as_ref().map(|note| hint(note)));
            parts
        }
        BotCard::List(list) => {
            let mut parts = vec![section_title(&format!(
                "{} · {}",
                list.title,
                bot_card::trim_number(list.total)
            ))];
            if list.items.is_empty() {
                parts.push(hint(
                    list.empty
                        .as_deref()
                        .unwrap_or(diddy_i18n::t!("Nothing here.")),
                ));
            } else {
                parts.push(
                    v_flex()
                        .gap(px(4.))
                        .children(list.items.iter().enumerate().map(|(ix, item)| {
                            queue_row(
                                ix + 1,
                                &QueueItem {
                                    title: item.title.clone(),
                                    artist: item.subtitle.clone(),
                                    duration: item.duration,
                                },
                            )
                        }))
                        .into_any_element(),
                );
            }
            parts.extend(bot_card::more_line(list.total, list.items.len()).map(|l| hint(&l)));
            parts
        }
        BotCard::Stats(stats) => {
            let mut parts = vec![
                div()
                    .text_size(fs(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(fs(20.))
                    .child(SharedString::from(stats.title.clone()))
                    .into_any_element(),
            ];
            parts.extend(stats.charts.iter().map(|chart| bar_chart(chart, &theme)));
            parts
        }
        BotCard::Note(_) => Vec::new(),
    };
    let actions = match card {
        BotCard::Track(t) => t.actions.as_slice(),
        BotCard::Queue(q) => q.actions.as_slice(),
        BotCard::List(l) => l.actions.as_slice(),
        BotCard::Stats(s) => s.actions.as_slice(),
        BotCard::Help { .. } | BotCard::Note(_) => &[],
    };
    let buttons = room_id.and_then(|room| card_actions(key, actions, room, &theme, cx));
    card_frame(max_width, &theme)
        .children(body)
        .children(buttons)
        .into_any_element()
}

/// The box every card but the note sits in.
fn card_frame(max_width: f32, theme: &Theme) -> gpui::Div {
    super::file_card::shell(theme)
        .w_full()
        .max_w(px(CARD_MAX_WIDTH.min(max_width)))
        .p(px(12.))
        .gap(px(10.))
}

fn section_title(text: &str) -> AnyElement {
    div()
        .text_size(fs(12.))
        .font_weight(FontWeight::BOLD)
        .opacity(0.7)
        .child(SharedString::from(text.to_uppercase()))
        .into_any_element()
}

fn hint(text: &str) -> AnyElement {
    div()
        .text_size(fs(12.5))
        .line_height(fs(18.))
        .opacity(0.75)
        .child(SharedString::from(text.to_owned()))
        .into_any_element()
}

fn code(text: &str, theme: &Theme) -> AnyElement {
    div()
        .flex_none()
        .max_w_full()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(6.))
        .bg(theme.list_active)
        .font_family(MONO_FONT)
        .text_size(fs(12.5))
        .child(SharedString::from(text.to_owned()))
        .into_any_element()
}

fn title(text: &str) -> AnyElement {
    div()
        .text_size(fs(15.))
        .font_weight(FontWeight::SEMIBOLD)
        .line_height(fs(20.))
        .line_clamp(2)
        .child(SharedString::from(text.to_owned()))
        .into_any_element()
}

fn subtitle(text: &str) -> AnyElement {
    div()
        .text_size(fs(13.))
        .opacity(0.75)
        .truncate()
        .child(SharedString::from(text.to_owned()))
        .into_any_element()
}

fn glyph(path: &'static str, size: f32, color: Hsla) -> AnyElement {
    svg()
        .path(path)
        .size(px(size))
        .flex_none()
        .text_color(color)
        .into_any_element()
}

/// The round pill buttons under classic cards.
fn card_actions(
    key: &str,
    actions: &[CardAction],
    room_id: &str,
    theme: &Theme,
    cx: &mut App,
) -> Option<AnyElement> {
    if actions.is_empty() {
        return None;
    }
    let disabled = busy(cx);
    let hover = theme.ghost_hover;
    let line = theme.surface_variant_line;
    Some(
        h_flex()
            .flex_wrap()
            .gap(px(6.))
            .children(actions.iter().enumerate().map(|(ix, action)| {
                let room = room_id.to_owned();
                let command = action.send.clone();
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "card-action-{key}-{ix}"
                    ))))
                    .px(px(12.))
                    .py(px(5.))
                    .rounded_full()
                    .border_1()
                    .border_color(line)
                    .text_size(fs(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(disabled, |el| el.opacity(0.5))
                    .when(!disabled, |el| {
                        el.cursor_pointer()
                            .hover(move |style| style.bg(hover))
                            .on_click(move |_, _, cx| send(&room, command.clone(), cx))
                    })
                    .child(SharedString::from(action.label.clone()))
            }))
            .into_any_element(),
    )
}

/// The cover of a track: the picture, or a tile with a note.
fn cover(
    thumbnail: Option<&str>,
    size: f32,
    player: bool,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    let picture =
        thumbnail.and_then(|uri| link_cache::picture(&PreviewImage::Mxc(uri.to_owned()), view, cx));
    let tile = div()
        .size(px(size))
        .flex_none()
        .rounded(px(10.))
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center();
    match picture {
        Some(picture) => tile
            .child(
                img(ImageSource::from(picture.image))
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element(),
        None if player => tile
            .bg(linear_gradient(
                135.,
                linear_color_stop(gpui::rgb(0xff6fa5), 0.),
                linear_color_stop(gpui::rgb(0x7a5cff), 1.),
            ))
            .child(glyph(assets::CARD_MUSIC, 24., gpui::white()))
            .into_any_element(),
        None => tile
            .bg(theme.list_active)
            .text_size(fs(28.))
            .child("🎵")
            .into_any_element(),
    }
}

/// The chip of a classic track card: a dot and the state.
fn state_chip(state: TrackState, theme: &Theme) -> AnyElement {
    let (bg, fg) = match state {
        TrackState::Playing => (theme.primary_container, theme.primary_on_container),
        TrackState::Paused => (theme.warning_container, theme.warning_on_container),
        TrackState::Error => (theme.critical_container, theme.critical_on_container),
        _ => (theme.secondary, theme.foreground),
    };
    h_flex()
        .flex_none()
        .gap(px(6.))
        .px(px(8.))
        .py(px(1.))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .text_size(fs(11.))
        .font_weight(FontWeight::BOLD)
        .child(
            div()
                .size(px(6.))
                .rounded_full()
                .bg(fg)
                .when(state.busy(), |el| el.opacity(0.6)),
        )
        .child(SharedString::from(state.label().to_uppercase()))
        .into_any_element()
}

/// The classic track card (bots that send no `controls`).
fn track_body(
    key: &str,
    card: &TrackCard,
    room_id: Option<&str>,
    view: Option<EntityId>,
    cx: &mut App,
) -> Vec<AnyElement> {
    let theme = cx.theme().clone();
    let mut parts = vec![
        h_flex()
            .gap(px(12.))
            .min_w_0()
            .child(cover(
                card.thumbnail.as_deref(),
                64.,
                false,
                &theme,
                view,
                cx,
            ))
            .child(
                v_flex()
                    .min_w_0()
                    .gap(px(2.))
                    .items_start()
                    .child(state_chip(card.state, &theme))
                    .child(title(&card.title))
                    .children(card.artist.as_deref().map(subtitle)),
            )
            .into_any_element(),
    ];
    parts.extend(track_progress(key, card, true, room_id, cx));
    parts.extend(card.note.as_deref().map(hint));
    parts
}

/// The bar of a track card, clickable when the bot gave a seek command, and
/// the times under it. `classic`: the old layout with the volume between the
/// times and a yellow bar while paused.
fn track_progress(
    key: &str,
    card: &TrackCard,
    classic: bool,
    room_id: Option<&str>,
    cx: &mut App,
) -> Option<AnyElement> {
    let theme = cx.theme().clone();
    let now = now_ms();
    let ticks = bot_card::track_ticks(card, now);
    if ticks {
        want_ticks(cx);
    }
    let position = bot_card::live_position(card, now);
    let Some(ratio) = bot_card::track_ratio(position, card.duration) else {
        return card.duration.map(|duration| {
            times_row(vec![diddy_i18n::t!(
                "Length {{time}}",
                time = bot_card::format_card_time(duration)
            )])
        });
    };
    let (position, duration) = (
        position.unwrap_or_default(),
        card.duration.unwrap_or_default(),
    );
    let seekable = room_id.is_some() && bot_card::seekable(card, Some(position));
    let paused = classic && card.state == TrackState::Paused;
    let hover = cx
        .default_global::<CardUi>()
        .hover
        .as_ref()
        .filter(|(hovered, _)| hovered == key)
        .map(|(_, fraction)| *fraction)
        .filter(|_| seekable);
    let bar_height = if hover.is_some() { 7. } else { 5. };
    let bar = div()
        .w_full()
        .h(px(bar_height))
        .rounded_full()
        .bg(theme.list_active)
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(if paused { theme.warning } else { theme.primary })
                .w(gpui::relative(ratio as f32)),
        );
    let mut area = div()
        .id(ElementId::Name(SharedString::from(format!(
            "card-seek-{key}"
        ))))
        .relative()
        .h(px(16.))
        .flex()
        .items_center()
        .child(bar);
    if let (true, Some(room), Some(seek)) = (seekable, room_id, card.seek.clone()) {
        area = area
            .cursor_pointer()
            .child(seek_area(key, room, seek, duration));
        if let Some(fraction) = hover {
            area = area.child(
                div()
                    .absolute()
                    .bottom(px(18.))
                    .left(gpui::relative(fraction))
                    .ml(px(-18.))
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(6.))
                    .bg(theme.foreground)
                    .text_color(theme.background)
                    .text_size(fs(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(SharedString::from(bot_card::format_card_time(
                        f64::from(fraction) * duration,
                    ))),
            );
        }
    }
    let mut times = vec![bot_card::format_card_time(position)];
    if classic && let Some(volume) = card.volume {
        times.push(format!("🔊 {}", volume.round()));
    }
    times.push(bot_card::format_card_time(duration));
    Some(
        v_flex()
            .gap(px(4.))
            .child(area)
            .when(ticks, |el| el.child(watchers::watch(Watched::CardClock)))
            .child(times_row(times))
            .into_any_element(),
    )
}

fn times_row(texts: Vec<String>) -> AnyElement {
    h_flex()
        .justify_between()
        .text_size(fs(12.))
        .opacity(0.75)
        .children(texts.into_iter().map(SharedString::from))
        .into_any_element()
}

/// Clicks on the bar send `<seek> <m:ss>`; the pointer over it shows the time.
fn seek_area(key: &str, room_id: &str, seek: String, duration: f64) -> AnyElement {
    let key = key.to_owned();
    let room_id = room_id.to_owned();
    canvas(
        |bounds, _, _| bounds,
        move |bounds, _, window, _| {
            let fraction_at = move |x: gpui::Pixels| {
                crate::audio_model::seek_fraction(
                    x.into(),
                    bounds.left().into(),
                    bounds.size.width.into(),
                )
            };
            let hovered = key.clone();
            let view = window.current_view();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let ui = cx.default_global::<CardUi>();
                let inside = bounds.contains(&event.position);
                let was = ui.hover.as_ref().is_some_and(|(k, _)| *k == hovered);
                if inside {
                    ui.hover = Some((hovered.clone(), fraction_at(event.position.x)));
                    cx.notify(view);
                } else if was {
                    ui.hover = None;
                    cx.notify(view);
                }
            });
            let room_id = room_id.clone();
            let seek = seek.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Left
                    && bounds.contains(&event.position)
                {
                    let fraction = f64::from(fraction_at(event.position.x));
                    send(
                        &room_id,
                        bot_card::seek_command(&seek, fraction, duration),
                        cx,
                    );
                }
            });
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}

/// A button of the player row.
fn player_button(
    id: String,
    glyph_path: &'static str,
    label: Option<String>,
    primary: bool,
    disabled: bool,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    let (bg, fg, hover) = if primary {
        (theme.primary, theme.primary_foreground, theme.primary_hover)
    } else {
        (
            theme.list_active,
            theme.foreground,
            theme.surface_variant_line,
        )
    };
    div()
        .id(ElementId::Name(SharedString::from(id)))
        .h(fs(32.))
        .min_w(px(32.))
        .px(px(11.))
        .rounded(px(9.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .bg(bg)
        .text_color(fg)
        .text_size(fs(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .when(disabled, |el| el.opacity(0.5))
        .when(!disabled, |el| {
            el.cursor_pointer().hover(move |style| style.bg(hover))
        })
        .child(glyph(glyph_path, 16., fg))
        .children(label.map(SharedString::from))
}

/// The player layout of a track card (the bot sent `controls`).
fn render_player(
    key: &str,
    card: &TrackCard,
    controls: &PlayerControls,
    room_id: Option<&str>,
    max_width: f32,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let playing = card.state == TrackState::Playing;
    let sub = bot_card::player_subtitle(card);
    let disabled = busy(cx);
    let open = cx
        .default_global::<CardUi>()
        .open
        .as_ref()
        .filter(|(open, _)| open == key)
        .map(|(_, panel)| *panel);

    let mut buttons: Vec<AnyElement> = Vec::new();
    let mut panel: Option<AnyElement> = None;
    if let Some(room) = room_id
        && (!controls.is_empty() || !card.more.is_empty())
    {
        let press = |command: &String| {
            let room = room.to_owned();
            let command = command.clone();
            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                send(&room, command.clone(), cx)
            }
        };
        let simple = |id: &str, path, label: Option<&str>, primary, command: &String| {
            player_button(
                format!("card-{id}-{key}"),
                path,
                label.map(ToOwned::to_owned),
                primary,
                disabled,
                &theme,
            )
            .when(!disabled, |el| el.on_click(press(command)))
            .into_any_element()
        };
        if let Some(prev) = &controls.prev {
            buttons.push(simple("prev", assets::CARD_PREV, None, false, prev));
        }
        if let Some(toggle) = &controls.toggle {
            let (path, label) = if playing {
                (assets::CARD_PAUSE, diddy_i18n::t!("Pause"))
            } else {
                (assets::CARD_PLAY, diddy_i18n::t!("Play"))
            };
            buttons.push(simple("toggle", path, Some(label), true, toggle));
        }
        if let Some(skip) = &controls.skip {
            buttons.push(simple(
                "skip",
                assets::CARD_SKIP,
                Some(diddy_i18n::t!("Skip")),
                false,
                skip,
            ));
        }
        if let Some(volume) = &controls.volume {
            let label = card.volume.map(|v| format!("{}%", v.round()));
            buttons.push(panel_toggle(
                key,
                Panel::Volume,
                open,
                assets::CARD_VOLUME,
                label,
                &theme,
            ));
            if open == Some(Panel::Volume) {
                panel = Some(volume_panel(key, room, volume, card, &theme, cx));
            }
        }
        if let Some(dashboard) = &controls.dashboard {
            buttons.push(simple(
                "dashboard",
                assets::CARD_DASHBOARD,
                Some(diddy_i18n::t!("Dashboard")),
                false,
                dashboard,
            ));
        }
        if !card.more.is_empty() {
            buttons.push(panel_toggle(
                key,
                Panel::More,
                open,
                assets::CARD_MORE,
                None,
                &theme,
            ));
            if open == Some(Panel::More) {
                panel = Some(more_panel(key, room, &card.more, disabled, &theme));
            }
        }
    }

    let up_next = (!card.up_next.is_empty()).then(|| {
        v_flex()
            .gap(px(6.))
            .child(eyebrow(diddy_i18n::t!("Up next")))
            .child(
                v_flex()
                    .gap(px(4.))
                    .children(card.up_next.iter().enumerate().map(|(ix, item)| {
                        let name = match &item.artist {
                            Some(artist) => format!("{} · {artist}", item.title),
                            None => item.title.clone(),
                        };
                        h_flex()
                            .gap(px(8.))
                            .text_size(fs(14.))
                            .min_w_0()
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(14.))
                                    .opacity(0.6)
                                    .child(SharedString::from((ix + 1).to_string())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(SharedString::from(name)),
                            )
                    })),
            )
    });

    card_frame(max_width, &theme)
        // The accent stripe of a now-playing widget.
        .border_l(px(4.))
        .border_color(theme.primary)
        .px(px(14.))
        .child(
            h_flex()
                .gap(px(12.))
                .min_w_0()
                .child(cover(
                    card.thumbnail.as_deref(),
                    56.,
                    true,
                    &theme,
                    view,
                    cx,
                ))
                .child(
                    v_flex()
                        .min_w_0()
                        .gap(px(2.))
                        .child(eyebrow(&bot_card::player_header(card)))
                        .child(title(&card.title))
                        .when(!sub.is_empty(), |el| el.child(subtitle(&sub))),
                ),
        )
        .children(track_progress(key, card, false, room_id, cx))
        .children(card.note.as_deref().map(hint))
        .when(!buttons.is_empty(), |el| {
            el.child(h_flex().flex_wrap().gap(px(6.)).children(buttons))
        })
        .children(panel)
        .children(up_next)
        .into_any_element()
}

fn eyebrow(text: &str) -> AnyElement {
    div()
        .text_size(fs(11.))
        .font_weight(FontWeight::BOLD)
        .opacity(0.65)
        .truncate()
        .child(SharedString::from(text.to_uppercase()))
        .into_any_element()
}

/// The volume or "⋯" button: opens and closes its panel inside the card.
fn panel_toggle(
    key: &str,
    which: Panel,
    open: Option<Panel>,
    path: &'static str,
    label: Option<String>,
    theme: &Theme,
) -> AnyElement {
    let was_open = open == Some(which);
    let card = key.to_owned();
    player_button(
        format!("card-panel-{which:?}-{key}"),
        path,
        label,
        false,
        false,
        theme,
    )
    .when(was_open, |el| el.bg(theme.surface_variant_line))
    .on_click(move |_, _, cx| {
        let ui = cx.default_global::<CardUi>();
        // Set from the state when drawn: a click outside already closed it.
        ui.open = (!was_open).then(|| (card.clone(), which));
        ui.volume = None;
        cx.refresh_windows();
    })
    .into_any_element()
}

/// Closes the open panel on a click outside of it.
fn dismiss_outside() -> AnyElement {
    canvas(
        |bounds, _, _| bounds,
        |bounds, _, window, _| {
            window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && !bounds.contains(&event.position) {
                    let ui = cx.default_global::<CardUi>();
                    if ui.open.take().is_some() {
                        ui.volume = None;
                        cx.refresh_windows();
                    }
                }
            });
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}

fn panel_frame(theme: &Theme) -> gpui::Div {
    div()
        .relative()
        .w_full()
        .rounded(px(9.))
        .border_1()
        .border_color(theme.surface_variant_line)
}

/// The slider row of the volume button; letting go sends `<volume> N`.
fn volume_panel(
    key: &str,
    room_id: &str,
    prefix: &str,
    card: &TrackCard,
    theme: &Theme,
    cx: &mut App,
) -> AnyElement {
    let max = card.volume_max.unwrap_or(100.);
    let current = card.volume.unwrap_or(0.).min(max).round();
    let value = cx
        .default_global::<CardUi>()
        .volume
        .as_ref()
        .filter(|(dragged, _)| dragged == key)
        .map_or(current, |(_, value)| *value);
    let fraction = if max > 0. { (value / max) as f32 } else { 0. };
    let slider = {
        let key = key.to_owned();
        let room_id = room_id.to_owned();
        let prefix = prefix.to_owned();
        canvas(
            |bounds, _, _| bounds,
            move |bounds, _, window, _| {
                let view = window.current_view();
                let at = move |x: gpui::Pixels| {
                    f64::from(crate::audio_model::seek_fraction(
                        x.into(),
                        bounds.left().into(),
                        bounds.size.width.into(),
                    )) * max
                };
                let down_key = key.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble
                        && event.button == MouseButton::Left
                        && bounds.contains(&event.position)
                    {
                        cx.default_global::<CardUi>().volume =
                            Some((down_key.clone(), at(event.position.x).round()));
                        cx.refresh_windows();
                    }
                });
                let move_key = key.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let ui = cx.default_global::<CardUi>();
                    if let Some((dragged, value)) = &mut ui.volume
                        && *dragged == move_key
                        && event.pressed_button == Some(MouseButton::Left)
                    {
                        *value = at(event.position.x).round();
                        cx.notify(view);
                    }
                });
                let up_key = key.clone();
                let room_id = room_id.clone();
                let prefix = prefix.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                        return;
                    }
                    let ui = cx.default_global::<CardUi>();
                    let Some((dragged, value)) = ui.volume.clone() else {
                        return;
                    };
                    if dragged != up_key {
                        return;
                    }
                    ui.volume = None;
                    if (value - current).abs() >= 0.5 {
                        send(&room_id, bot_card::volume_command(&prefix, value, max), cx);
                    }
                    cx.refresh_windows();
                });
            },
        )
        .absolute()
        .size_full()
    };
    panel_frame(theme)
        .px(px(12.))
        .py(px(8.))
        .child(dismiss_outside())
        .child(
            h_flex()
                .gap(px(10.))
                .child(glyph(assets::CARD_VOLUME, 16., theme.foreground))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h(px(16.))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .h(px(5.))
                                .rounded_full()
                                .bg(theme.list_active)
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .bg(theme.primary)
                                        .w(gpui::relative(fraction.clamp(0., 1.))),
                                ),
                        )
                        .child(slider),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(38.))
                        .text_right()
                        .text_size(fs(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(SharedString::from(format!("{value}%"))),
                ),
        )
        .into_any_element()
}

/// The extra commands of the "⋯" button, as a row inside the card.
fn more_panel(
    key: &str,
    room_id: &str,
    items: &[CardAction],
    disabled: bool,
    theme: &Theme,
) -> AnyElement {
    let hover = theme.surface_variant_line;
    panel_frame(theme)
        .p(px(6.))
        .child(dismiss_outside())
        .child(
            h_flex()
                .flex_wrap()
                .gap(px(6.))
                .children(items.iter().enumerate().map(|(ix, item)| {
                    let room = room_id.to_owned();
                    let command = item.send.clone();
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "card-more-{key}-{ix}"
                        ))))
                        .min_h(fs(30.))
                        .px(px(10.))
                        .rounded(px(7.))
                        .flex()
                        .items_center()
                        .bg(theme.list_active)
                        .text_size(fs(13.))
                        .when(disabled, |el| el.opacity(0.5))
                        .when(!disabled, |el| {
                            el.cursor_pointer()
                                .hover(move |style| style.bg(hover))
                                .on_click(move |_, _, cx| {
                                    send(&room, command.clone(), cx);
                                    cx.default_global::<CardUi>().open = None;
                                })
                        })
                        .child(SharedString::from(item.label.clone()))
                })),
        )
        .into_any_element()
}

fn queue_row(index: usize, item: &QueueItem) -> AnyElement {
    let name = match &item.artist {
        Some(artist) => format!("{} · {artist}", item.title),
        None => item.title.clone(),
    };
    h_flex()
        .gap(px(8.))
        .text_size(fs(14.))
        .min_w_0()
        .child(
            div()
                .flex_none()
                .w(px(22.))
                .text_right()
                .opacity(0.6)
                .child(SharedString::from(format!("{index}."))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(SharedString::from(name)),
        )
        .children(item.duration.map(|duration| {
            div()
                .flex_none()
                .text_size(fs(12.))
                .opacity(0.6)
                .child(SharedString::from(bot_card::format_card_time(duration)))
        }))
        .into_any_element()
}

fn queue_body(card: &bot_card::QueueCard, theme: &Theme) -> Vec<AnyElement> {
    let mut parts = vec![section_title(&diddy_i18n::t!(
        "Queue · {{total}}",
        total = bot_card::trim_number(card.total)
    ))];
    if let Some(now) = &card.now {
        parts.push(
            v_flex()
                .gap(px(2.))
                .items_start()
                .child(state_chip(TrackState::Playing, theme))
                .child(title(&now.title))
                .children(now.artist.as_deref().map(subtitle))
                .into_any_element(),
        );
    }
    if card.items.is_empty() {
        parts.push(hint(diddy_i18n::t!("The queue is empty.")));
    } else {
        parts.push(
            v_flex()
                .gap(px(4.))
                .children(
                    card.items
                        .iter()
                        .enumerate()
                        .map(|(ix, item)| queue_row(ix + 1, item)),
                )
                .into_any_element(),
        );
    }
    parts.extend(bot_card::more_line(card.total, card.items.len()).map(|l| hint(&l)));
    parts
}

/// One chart of a stats card: label and value on a line, the bar under it.
fn bar_chart(chart: &Chart, theme: &Theme) -> AnyElement {
    let max = chart.items.iter().map(|item| item.value).fold(0., f64::max);
    v_flex()
        .gap(px(6.))
        .child(section_title(&chart.title))
        .children(chart.items.iter().enumerate().map(|(ix, item)| {
            let value = match &chart.unit {
                Some(unit) => format!("{} {unit}", bot_card::trim_number(item.value)),
                None => bot_card::trim_number(item.value),
            };
            v_flex()
                .gap(px(3.))
                .text_size(fs(13.))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .min_w_0()
                        .child(
                            div()
                                .flex_none()
                                .w(px(22.))
                                .text_right()
                                .opacity(0.6)
                                .child(SharedString::from(format!("{}.", ix + 1))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(SharedString::from(item.label.clone())),
                        )
                        .children(item.sub.as_ref().map(|sub| {
                            div()
                                .flex_none()
                                .text_size(fs(12.))
                                .opacity(0.65)
                                .child(SharedString::from(sub.clone()))
                        }))
                        .child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(SharedString::from(value)),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(5.))
                        .rounded_full()
                        .bg(theme.list_active)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .rounded_full()
                                .bg(theme.primary)
                                .w(gpui::relative(
                                    bot_card::chart_fraction(item.value, max) as f32
                                )),
                        ),
                )
        }))
        .into_any_element()
}

/// The note chip: icon, text and an optional link button, in the tone's colours.
fn render_note(key: &str, note: &bot_card::NoteCard, max_width: f32, theme: &Theme) -> AnyElement {
    let (bg, fg, line) = match note.tone {
        CardTone::Info => (
            theme.surface_variant,
            theme.foreground,
            theme.surface_variant_line,
        ),
        CardTone::Success => (
            theme.success_container,
            theme.success_on_container,
            theme.success_line,
        ),
        CardTone::Warning => (
            theme.warning_container,
            theme.warning_on_container,
            theme.warning_line,
        ),
        CardTone::Error => (
            theme.critical_container,
            theme.critical_on_container,
            theme.critical_line,
        ),
    };
    let link = note.url.clone().map(|url| {
        let label = note
            .link_label
            .clone()
            .unwrap_or_else(|| diddy_i18n::t!("Open").to_owned());
        div()
            .id(ElementId::Name(SharedString::from(format!(
                "card-note-link-{key}"
            ))))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(10.))
            .py(px(3.))
            .rounded_full()
            .border_1()
            .border_color(fg)
            .text_size(fs(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(|style| style.bg(hsla(0., 0., 0.5, 0.18)))
            .on_click(move |_, _, cx| cx.open_url(&url))
            .child(SharedString::from(label))
            .child(glyph(assets::CARD_EXTERNAL, 10., fg))
    });
    h_flex()
        .flex_none()
        .max_w(px(NOTE_MAX_WIDTH.min(max_width)))
        .gap(px(8.))
        .px(px(12.))
        .py(px(6.))
        .rounded_full()
        .border_1()
        .border_color(line)
        .bg(bg)
        .text_color(fg)
        .text_size(fs(14.))
        .children(note.icon.as_ref().map(|icon| {
            div()
                .flex_none()
                .text_size(fs(16.))
                .child(SharedString::from(icon.clone()))
        }))
        .child(div().min_w_0().child(SharedString::from(note.text.clone())))
        .children(link)
        .into_any_element()
}

/// A shared song like iMessage's lyrics card: always dark with white text,
/// the cover darkened behind it; a click opens the song, the round button
/// plays the preview.
fn render_music_card(
    key: &str,
    card: &MusicCard,
    max_width: f32,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    let white = gpui::white();
    let picture = card
        .artwork
        .as_ref()
        .and_then(|uri| link_cache::picture(&PreviewImage::Mxc(uri.clone()), view, cx));
    let has_lyrics = !card.lyrics.is_empty();
    let url = card.url.clone();

    let backdrop = picture.as_ref().map(|picture| {
        // GPUI cannot blur: the cover, faded under a shade, stands in for it.
        img(ImageSource::from(picture.image.clone()))
            .absolute()
            .inset_0()
            .size_full()
            .object_fit(ObjectFit::Cover)
            .opacity(0.45)
    });
    let shade = div().absolute().inset_0().bg(linear_gradient(
        180.,
        linear_color_stop(hsla(0., 0., 0., 0.18), 0.),
        linear_color_stop(hsla(0., 0., 0., 0.42), 1.),
    ));

    let lyrics = has_lyrics.then(|| {
        h_flex()
            .items_end()
            .gap(px(10.))
            .px(px(18.))
            .pt(px(18.))
            .pb(px(16.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .text_size(fs(26.))
                    .line_height(fs(30.))
                    .font_weight(FontWeight::BOLD)
                    .children(
                        card.lyrics
                            .iter()
                            .map(|line| SharedString::from(line.clone())),
                    ),
            )
            .children(card.time.map(|time| {
                div()
                    .flex_none()
                    .text_size(fs(14.))
                    .opacity(0.55)
                    .child(SharedString::from(music_card::music_clock(time)))
            }))
    });

    let small_cover = (!has_lyrics).then(|| {
        let tile = div()
            .size(px(56.))
            .flex_none()
            .rounded(px(8.))
            .overflow_hidden()
            .bg(hsla(0., 0., 1., 0.12));
        match &picture {
            Some(picture) => tile.child(
                img(ImageSource::from(picture.image.clone()))
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            ),
            None => tile,
        }
    });

    let service = h_flex()
        .mt(px(2.))
        .gap(px(2.))
        .text_size(fs(15.))
        .font_weight(FontWeight::SEMIBOLD)
        .opacity(0.5)
        .when(card.service == MusicService::Apple, |el| {
            el.child(glyph(assets::CARD_APPLE, 14., white))
        })
        .child(SharedString::from(music_card::service_label(card)));

    let play = card
        .preview
        .as_ref()
        .map(|preview| preview_button(key, preview, cx));

    let footer = h_flex()
        .items_center()
        .gap(px(12.))
        .px(px(18.))
        .py(px(14.))
        .when(has_lyrics, |el| el.bg(hsla(0., 0., 0., 0.14)))
        .children(small_cover)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::BOLD)
                        .text_size(fs(17.))
                        .child(SharedString::from(card.title.clone())),
                )
                .children(card.artist.as_ref().map(|artist| {
                    div()
                        .truncate()
                        .text_size(fs(15.))
                        .opacity(0.85)
                        .child(SharedString::from(artist.clone()))
                }))
                .child(service),
        )
        .children(play);

    v_flex()
        .id(ElementId::Name(SharedString::from(format!("music-{key}"))))
        .relative()
        .w_full()
        .max_w(px(MUSIC_MAX_WIDTH.min(max_width)))
        .rounded(px(22.))
        .overflow_hidden()
        .bg(gpui::rgb(0x2b2b2b))
        .text_color(white)
        .line_height(fs(20.))
        .cursor_pointer()
        .on_click(move |_, _, cx| cx.open_url(&url))
        .children(backdrop)
        .child(shade)
        .child(v_flex().relative().children(lyrics).child(footer))
        .into_any_element()
}

/// The round play button of a music card, with a ring for the progress.
fn preview_button(key: &str, preview: &str, cx: &mut App) -> AnyElement {
    let track = Track::preview(preview);
    let state = track_player::playback(&track.key, cx);
    let (playing, progress) = match &state {
        Playback::Active {
            position,
            duration,
            paused,
        } => (!*paused, crate::audio_model::progress(*position, *duration)),
        _ => (false, 0.),
    };
    let loading = matches!(state, Playback::Loading);
    let tooltip = match state {
        Playback::Failed(error) => {
            diddy_i18n::t!("Could not play: {{error}}", error = error)
        }
        _ if playing => diddy_i18n::t!("Pause").to_owned(),
        _ => diddy_i18n::t!("Play").to_owned(),
    };
    let ring = playing.then(|| progress_ring(progress, track.clone()));
    div()
        .id(ElementId::Name(SharedString::from(format!(
            "music-play-{key}"
        ))))
        .relative()
        .flex_none()
        .size(px(46.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(hsla(0., 0., 1., 0.16))
        .hover(|style| style.bg(hsla(0., 0., 1., 0.24)))
        .when(loading, |el| el.opacity(0.6))
        .tooltip(move |_, cx| Tooltip::text(tooltip.clone(), cx))
        .on_click(move |_, _, cx| {
            // The card itself opens the song; the button only plays.
            cx.stop_propagation();
            track_player::toggle(&track, cx);
        })
        .children(ring)
        .child(watchers::watch(Watched::Track))
        .child(glyph(
            if playing {
                assets::CARD_PREVIEW_PAUSE
            } else {
                assets::CARD_PREVIEW_PLAY
            },
            18.,
            gpui::white(),
        ))
        .into_any_element()
}

/// The ring around the preview button: 0..1 of a circle, from the top,
/// clockwise.
fn progress_ring(progress: f32, track: Track) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let radius = f32::from(bounds.size.width) / 2. - 1.5;
            let length = std::f32::consts::TAU * radius * window.scale_factor();
            track_player::painted(&track, length, cx);
            let points = crate::audio_model::ring_points(progress, 48);
            if points.len() < 2 {
                return;
            }
            let center = bounds.center();
            let mut path = gpui::PathBuilder::stroke(px(2.5));
            for (ix, (x, y)) in points.into_iter().enumerate() {
                let point = gpui::point(center.x + px(x * radius), center.y + px(y * radius));
                if ix == 0 {
                    path.move_to(point);
                } else {
                    path.line_to(point);
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, hsla(0., 0., 1., 0.8));
            }
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}

/// Tells one row's card apart from the others: its event, or its place
/// while it is still being sent.
pub(super) fn card_key(ix: usize, event: &diddy_core::EventItem) -> String {
    event
        .event_id
        .clone()
        .or_else(|| event.transaction_id.clone())
        .unwrap_or_else(|| format!("row-{ix}"))
}
