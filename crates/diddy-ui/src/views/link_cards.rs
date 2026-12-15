//! Link cards under messages: title, text and picture of a page, a post on X,
//! or a video link with a play badge. Cards load once per link and show
//! nothing if there is nothing to show.
//!
//! The previous client's `UrlPreviewCard` and `XPostPreview`; the rules live
//! in `diddy_core::link_preview` and [`crate::link_card_model`].

use super::video_message;
use crate::theme::img;
use crate::video_player;
use diddy_core::{
    EventItem, LinkCard, LinkPreview, PreviewImage, XPost, XPostContent, XPostMedia, link_preview,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, ElementId, EntityId, FontWeight, ImageSource, MouseButton, ObjectFit,
    SharedString, div, px,
};

use crate::components::{Spinner, h_flex, v_flex};
use crate::link_cache::{self, CardState};
use crate::link_card_model::{
    CARD_WIDTH, PICTURE_INSET, PICTURE_MAX_HEIGHT, POST_PICTURE_MAX_HEIGHT, card_urls,
    parse_hex_color, picture_box, post_date_label, post_stats,
};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size};

/// The cards of a message, as a row under it. `None` if the message has no
/// links, previews are off for this room, or the message is still sending.
pub(super) fn for_event<V: 'static>(
    event: &EventItem,
    max_width: f32,
    cx: &mut Context<V>,
) -> Option<AnyElement> {
    let urls = card_urls(&event.content);
    if urls.is_empty() {
        return None;
    }
    let encrypted = AppState::global(cx)
        .read(cx)
        .selected_room()
        .is_some_and(|room| room.is_encrypted);
    let enabled = {
        let store = crate::settings::store(cx).read(cx);
        let settings = store.settings();
        link_preview::previews_enabled(
            encrypted,
            settings.url_preview,
            settings.url_preview_encrypted,
        )
    };
    if !enabled {
        return None;
    }
    let width = CARD_WIDTH.min(max_width);
    let key = event
        .event_id
        .as_deref()
        .or(event.transaction_id.as_deref())
        .unwrap_or("local")
        .to_owned();
    let theme = cx.theme().clone();
    let states: Vec<_> = urls
        .iter()
        .map(|url| {
            (
                url,
                link_cache::card(url, event.timestamp_ms, encrypted, cx),
            )
        })
        .filter(|(_, state)| !matches!(state, CardState::Empty))
        .collect();
    if states.is_empty() {
        return None;
    }
    let view = Some(cx.entity_id());
    let cards: Vec<AnyElement> = states
        .into_iter()
        .enumerate()
        .map(|(ix, (url, state))| {
            render_card(&format!("{key}-{ix}"), url, state, width, &theme, view, cx)
        })
        .collect();
    Some(
        div()
            .mt(px(8.))
            .w_full()
            .child(
                h_flex()
                    .id(ElementId::Name(SharedString::from(format!("cards-{key}"))))
                    .gap(px(8.))
                    .items_start()
                    .overflow_x_scroll()
                    .children(cards),
            )
            .into_any_element(),
    )
}

fn render_card(
    key: &str,
    url: &str,
    state: CardState,
    width: f32,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    let id = ElementId::Name(SharedString::from(format!("card-{key}")));
    match state {
        // Nothing to show: the caller leaves these out.
        CardState::Empty => div().into_any_element(),
        CardState::Loading => shell(id, width, theme.primary, theme)
            .h(px(80.))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new().size(px(20.))),
            )
            .into_any_element(),
        CardState::Ready(card) => match &*card {
            LinkCard::Page(preview) => page_card(key, url, preview, width, theme, view, cx),
            LinkCard::XPost(post) => post_card(id, key, post, width, theme, view, cx),
        },
    }
}

/// The frame of every card: surface fill, border, accent stripe on the left.
fn shell(
    id: ElementId,
    width: f32,
    accent: gpui::Hsla,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .flex_none()
        .w(px(width))
        .max_w_full()
        .bg(theme.surface_variant)
        .border_1()
        .border_color(theme.surface_variant_line)
        .rounded(px(8.))
        .overflow_hidden()
        .text_color(theme.foreground)
        // GPUI cannot colour one side of a border: the stripe is its own box.
        .child(div().w(px(4.)).flex_none().bg(accent))
}

/// The column next to the stripe.
fn column() -> gpui::Div {
    v_flex().flex_1().min_w_0()
}

fn accent(color: Option<&str>, theme: &Theme) -> gpui::Hsla {
    color
        .and_then(parse_hex_color)
        .map_or(theme.primary, |rgb| gpui::rgb(rgb).into())
}

fn page_card(
    key: &str,
    url: &str,
    preview: &LinkPreview,
    width: f32,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    let id = ElementId::Name(SharedString::from(format!("card-{key}")));
    let site = preview
        .site_name
        .clone()
        .unwrap_or_else(|| link_preview::display_host(url));
    let target = url.to_owned();
    let open = move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| cx.open_url(&target);
    let picture = preview
        .image
        .as_ref()
        .and_then(|image| link_cache::picture(image, view, cx))
        .map(|picture| {
            let inner = width - PICTURE_INSET;
            let (w, h) = picture_box(picture.size, inner, PICTURE_MAX_HEIGHT);
            let play = preview.video;
            let open = open.clone();
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "card-picture-{key}"
                ))))
                .relative()
                .mx(px(12.))
                .mb(px(12.))
                .w(px(w))
                .h(px(h))
                .flex_none()
                .rounded(px(8.))
                .overflow_hidden()
                .cursor_pointer()
                .hover(|style| style.opacity(0.9))
                .child(
                    img(ImageSource::from(picture.image))
                        .w(px(w))
                        .h(px(h))
                        .object_fit(ObjectFit::Cover),
                )
                .when(play, |el| el.child(play_badge()))
                .on_click(open)
        });
    let texts = v_flex()
        .p(px(12.))
        .gap(px(4.))
        .child(
            div()
                .text_size(px(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .truncate()
                .child(SharedString::from(site)),
        )
        .when_some(preview.title.clone(), |el, title| {
            el.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "card-title-{key}"
                    ))))
                    .text_size(px(14.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.success)
                    .line_clamp(2)
                    .cursor_pointer()
                    .hover(|style| style.underline())
                    .child(SharedString::from(title))
                    .on_click(open.clone()),
            )
        })
        .when_some(preview.description.clone(), |el, text| {
            el.child(
                div()
                    .text_size(px(font_size::CAPTION))
                    .text_color(theme.muted_foreground)
                    .line_clamp(3)
                    .child(SharedString::from(text)),
            )
        })
        .when(preview.title.is_none(), |el| {
            el.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "card-url-{key}"
                    ))))
                    .text_size(px(font_size::CAPTION))
                    .text_color(theme.success)
                    .truncate()
                    .cursor_pointer()
                    .hover(|style| style.underline())
                    .child(SharedString::from(url.to_owned()))
                    .on_click(open.clone()),
            )
        });
    shell(id, width, accent(preview.color.as_deref(), theme), theme)
        .child(column().child(texts).children(picture))
        .into_any_element()
}

/// A round dark button with a play glyph, centred on its parent.
fn play_badge() -> AnyElement {
    div()
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(48.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.72))
                .text_color(gpui::white())
                .text_lg()
                .child("▶"),
        )
        .into_any_element()
}

/// Width of the author's picture in a post.
const AVATAR_SIZE: f32 = 40.;

fn post_card(
    id: ElementId,
    key: &str,
    post: &XPost,
    width: f32,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    shell(id, width, theme.primary, theme)
        .child(
            column()
                .p(px(12.))
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .child("X"),
                )
                .child(post_body(
                    key,
                    &post.post,
                    width - PICTURE_INSET,
                    theme,
                    view,
                    cx,
                ))
                .when_some(post.quote.as_ref(), |el, quote| {
                    el.child(
                        v_flex()
                            .mt(px(4.))
                            .p(px(12.))
                            .gap(px(4.))
                            .border_1()
                            .border_color(theme.surface_variant_line)
                            .rounded(px(8.))
                            .child(
                                div()
                                    .text_size(px(font_size::CAPTION))
                                    .text_color(theme.muted_foreground)
                                    .child("Quoted post"),
                            )
                            .child(post_body(
                                &format!("{key}-quote"),
                                quote,
                                width - PICTURE_INSET - 26.,
                                theme,
                                view,
                                cx,
                            )),
                    )
                }),
        )
        .into_any_element()
}

fn post_body(
    key: &str,
    post: &XPostContent,
    width: f32,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    let link = format!("https://x.com/i/status/{}", post.id);
    let media: Vec<AnyElement> = post
        .media
        .iter()
        .enumerate()
        .map(|(ix, media)| post_media(&format!("{key}-{ix}"), media, width, theme, view, cx))
        .collect();
    let avatar = post
        .avatar
        .as_ref()
        .and_then(|url| link_cache::picture(&PreviewImage::Http(url.clone()), view, cx));
    let initial = post
        .author
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    let stats = post_stats(post);
    let date = post
        .created
        .and_then(|seconds| post_date_label(&chrono::Local, seconds));
    v_flex()
        .gap(px(4.))
        .child(
            h_flex()
                .id(ElementId::Name(SharedString::from(format!(
                    "post-author-{key}"
                ))))
                .gap(px(8.))
                .items_center()
                .cursor_pointer()
                .child(
                    div()
                        .size(px(AVATAR_SIZE))
                        .flex_none()
                        .rounded_full()
                        .overflow_hidden()
                        .bg(theme.list_hover)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme.muted_foreground)
                        .map(|el| match avatar {
                            Some(picture) => el.child(
                                img(ImageSource::from(picture.image))
                                    .size(px(AVATAR_SIZE))
                                    .object_fit(ObjectFit::Cover),
                            ),
                            None => el.child(SharedString::from(initial)),
                        }),
                )
                .child(
                    v_flex()
                        .child(
                            h_flex()
                                .gap(px(4.))
                                .items_center()
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::BOLD)
                                        .hover(|style| style.underline())
                                        .child(SharedString::from(post.author.clone())),
                                )
                                .when(post.verified, |el| {
                                    el.child(
                                        div()
                                            .text_size(px(font_size::CAPTION))
                                            .text_color(theme.primary)
                                            .child("✓"),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(font_size::CAPTION))
                                .text_color(theme.muted_foreground)
                                .child(SharedString::from(format!("@{}", post.handle))),
                        ),
                )
                .on_click({
                    let link = link.clone();
                    move |_, _, cx| cx.open_url(&link)
                }),
        )
        .when(!post.text.is_empty(), |el| {
            el.child(
                div()
                    .text_size(px(14.))
                    .child(SharedString::from(post.text.clone())),
            )
        })
        .children(media)
        .when_some(date, |el, date| {
            el.child(
                div()
                    .mt(px(4.))
                    .text_size(px(font_size::CAPTION))
                    .text_color(theme.muted_foreground)
                    .child(SharedString::from(date)),
            )
        })
        .when(!stats.is_empty(), |el| {
            el.child(
                div()
                    .text_size(px(font_size::CAPTION))
                    .text_color(theme.muted_foreground)
                    .child(SharedString::from(stats.join(" · "))),
            )
        })
        .into_any_element()
}

fn post_media(
    key: &str,
    media: &XPostMedia,
    width: f32,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    let (shown, target, video) = crate::link_card_model::post_media_sources(media);
    let state = video.as_ref().map(|m| video_message::shown(m, cx));
    let picture = shown
        .as_ref()
        .and_then(|image| link_cache::picture(image, view, cx));
    let (w, h) = match &picture {
        Some(picture) => picture_box(picture.size, width, POST_PICTURE_MAX_HEIGHT),
        // The usual shape of a video until its poster arrives.
        None => (width, (width * 9. / 16.).round()),
    };
    let picture = picture.filter(|_| !state.as_ref().is_some_and(|s| s.frame.is_some()));
    div()
        .id(ElementId::Name(SharedString::from(format!(
            "post-media-{key}"
        ))))
        .relative()
        .mt(px(4.))
        .w(px(w))
        .h(px(h))
        .flex_none()
        .rounded(px(8.))
        .overflow_hidden()
        .bg(if video.is_some() {
            gpui::black()
        } else {
            theme.list_hover
        })
        .cursor_pointer()
        .when_some(picture, |el, picture| {
            el.child(
                img(ImageSource::from(picture.image))
                    .w(px(w))
                    .h(px(h))
                    .object_fit(ObjectFit::Contain),
            )
        })
        .on_mouse_down(MouseButton::Left, |_, _, _| {})
        .map(|el| match video.zip(state) {
            Some((media, state)) if state.error.is_none() => el
                .when_some(state.frame.clone(), |el, frame| {
                    el.child(
                        img(ImageSource::Render(frame))
                            .absolute()
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                })
                .when(!state.active || state.paused, |el| {
                    el.child(video_message::big_play_button(state.loading))
                })
                .when(state.active, |el| {
                    el.child(video_message::playback_controls(
                        key, &media, &state, None, cx,
                    ))
                    .child(video_message::paint_hook(&media))
                })
                .on_click(move |_, _, cx| video_player::toggle(&media, cx)),
            fallback => el
                .when(fallback.is_some(), |el| {
                    el.child(
                        div()
                            .absolute()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(gpui::hsla(0., 0., 0., 0.72))
                            .text_color(gpui::white())
                            .child("Can’t play video · Open in browser"),
                    )
                })
                .on_click(move |_, _, cx| cx.open_url(&target)),
        })
        .into_any_element()
}
