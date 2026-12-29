use super::video_message;
use crate::chat_player::Ticket;
use crate::theme::img;
use crate::video_player;
use diddy_core::{
    EventItem, LinkCard, LinkPreview, MediaSourceRef, PreviewImage, SocialPost, SocialPostContent,
    SocialPostMedia, link_preview,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, ElementId, EntityId, FontWeight, Global, ImageSource, ObjectFit,
    SharedString, div, px,
};

use super::file_card;
use crate::components::{Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::link_cache::{self, CardState};
use crate::link_card_model::{
    CARD_WIDTH, LinkFolds, PICTURE_INSET, PICTURE_MAX_HEIGHT, POST_PICTURE_MAX_HEIGHT, card_videos,
    parse_hex_color, picture_box, post_date_label, post_stats, row_opens, row_picture, row_texts,
    whole_picture_box,
};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs};
use crate::timeline_model::ATTACHMENT_GAP;

impl Global for LinkFolds {}

/// What shows under a message for its links: the card of a single one, a
/// list of several. `None` if `urls` is empty, previews are off for this
/// room, or the message is still sending.
pub(super) fn for_urls<V: 'static>(
    event: &EventItem,
    urls: &[String],
    max_width: f32,
    cx: &mut Context<V>,
) -> Option<AnyElement> {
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
        settings.embeds.any()
            && link_preview::previews_enabled(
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
    let view = Some(cx.entity_id());
    let mut states: Vec<_> = urls
        .iter()
        .map(|url| {
            (
                url,
                link_cache::card(url, event.timestamp_ms, encrypted, view, cx),
            )
        })
        .collect();
    states.retain(|(url, state)| match state {
        CardState::Empty => Ticket::new(&key, url, cx).is_some(),
        CardState::Loading => true,
        // Nothing is left of a picture that cannot be shown.
        CardState::Ready(card) => match &**card {
            LinkCard::Picture(picture) => !link_cache::is_unreadable(picture, cx),
            LinkCard::Page(_) | LinkCard::SocialPost(_) => true,
        },
    });
    if states.is_empty() {
        return None;
    }
    let shown = match states.as_slice() {
        [(url, state)] => render_card(&format!("{key}-0"), url, state, width, &theme, view, cx),
        _ => link_list(&key, &states, width, &theme, view, cx),
    };
    Some(
        div()
            .mt(px(ATTACHMENT_GAP))
            .w_full()
            .child(shown)
            .into_any_element(),
    )
}

/// Several links under one message: one box with a row for each, so that
/// they stay short and never scroll sideways.
fn link_list(
    message: &str,
    links: &[(&String, CardState)],
    width: f32,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    let folds = cx.default_global::<LinkFolds>().clone();
    let count = links.len();
    let mut rows = Vec::new();
    for (ix, (url, state)) in links.iter().enumerate() {
        if folds.shows(message, url, ix, count) {
            let open = folds.is_open(message, url);
            let key = format!("{message}-{ix}");
            rows.push(link_row(
                &key, message, url, state, open, width, theme, view, cx,
            ));
        }
    }
    let rows = rows.into_iter().enumerate().map(|(ix, row)| {
        div()
            .when(ix > 0, |el| el.border_t_1().border_color(line(theme)))
            .child(row)
    });
    let more = LinkFolds::folds(count).then(|| {
        let unfolded = folds.is_unfolded(message);
        let label = if unfolded {
            diddy_i18n::t!("Show fewer").to_string()
        } else {
            diddy_i18n::t!("Show all {{count}}", count = count).to_string()
        };
        let message = message.to_owned();
        let links: Vec<(String, Vec<MediaSourceRef>)> = links
            .iter()
            .map(|(url, state)| ((*url).clone(), videos(state)))
            .collect();
        div()
            .id(ElementId::Name(SharedString::from(format!(
                "cards-more-{message}"
            ))))
            .px(px(12.))
            .py(px(6.))
            .border_t_1()
            .border_color(line(theme))
            .text_size(fs(font_size::CAPTION))
            .text_color(theme.link)
            .cursor_pointer()
            .hover(|style| style.bg(theme.foreground.opacity(0.04)))
            .child(SharedString::from(label))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let urls: Vec<&str> = links.iter().map(|(url, _)| url.as_str()).collect();
                let closed = cx
                    .default_global::<LinkFolds>()
                    .toggle_list(&message, &urls);
                for (_, videos) in links.iter().filter(|(url, _)| closed.contains(url)) {
                    for video in videos {
                        video_player::pause(video, cx);
                    }
                }
                redraw(view, cx);
            })
    });
    file_card::shell(theme)
        .w(px(width))
        .overflow_hidden()
        .children(rows)
        .children(more)
        .into_any_element()
}

/// The line between the rows of a list.
fn line(theme: &Theme) -> gpui::Hsla {
    theme.foreground.opacity(0.08)
}

fn videos(state: &CardState) -> Vec<MediaSourceRef> {
    match state {
        CardState::Ready(card) => card_videos(card),
        CardState::Loading | CardState::Empty => Vec::new(),
    }
}

fn redraw(view: Option<EntityId>, cx: &mut App) {
    match view {
        Some(view) => cx.notify(view),
        None => cx.refresh_windows(),
    }
}

/// The picture of a row in a list, about the shape pages give theirs, so that
/// little of a logo is cut off.
const THUMBNAIL: (f32, f32) = (72., 40.);

/// One link of a list: its picture, where it leads and what is there. The
/// arrow opens the whole preview below.
#[allow(clippy::too_many_arguments)]
fn link_row(
    key: &str,
    message: &str,
    url: &str,
    state: &CardState,
    open: bool,
    width: f32,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    if matches!(state, CardState::Empty) {
        return render_card(key, url, state, width, theme, view, cx);
    }
    let card = match state {
        CardState::Ready(card) => Some(&**card),
        CardState::Loading | CardState::Empty => None,
    };
    let (site, title) = row_texts(card, url);
    let (image, video) = card.map(row_picture).unwrap_or_default();
    let picture = image
        .as_ref()
        .and_then(|image| link_cache::picture(image, view, cx));
    let initial = site
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    let thumbnail = div()
        .relative()
        .w(px(THUMBNAIL.0))
        .h(px(THUMBNAIL.1))
        .flex_none()
        .rounded(px(6.))
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.foreground.opacity(0.06))
        .text_color(theme.muted_foreground)
        .map(|el| match picture {
            Some(picture) => el.child(
                img(ImageSource::from(picture.image))
                    .w(px(THUMBNAIL.0))
                    .h(px(THUMBNAIL.1))
                    .object_fit(ObjectFit::Cover),
            ),
            None => el.child(SharedString::from(initial)),
        })
        .when(video && link_preview::player_url(url).is_none(), |el| {
            el.child(play_badge(24.))
        });
    let arrow = card.filter(|card| row_opens(card)).map(|card| {
        let message = message.to_owned();
        let url = url.to_owned();
        let videos = card_videos(card);
        let label = if open {
            diddy_i18n::t!("Hide preview")
        } else {
            diddy_i18n::t!("Show preview")
        };
        let label = SharedString::from(label.to_string());
        div()
            .id(ElementId::Name(SharedString::from(format!(
                "card-open-{key}"
            ))))
            .size(px(28.))
            .flex_none()
            .rounded(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style.bg(theme.foreground.opacity(0.08)))
            .tooltip(move |_, cx| Tooltip::text(label.clone(), cx))
            .child(
                icon(
                    if open {
                        Icon::ChevronTop
                    } else {
                        Icon::ChevronBottom
                    },
                    px(14.),
                )
                .color(theme.muted_foreground),
            )
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if cx.default_global::<LinkFolds>().toggle_row(&message, &url) {
                    for video in &videos {
                        video_player::pause(video, cx);
                    }
                }
                redraw(view, cx);
            })
    });
    let target = url.to_owned();
    let row = h_flex()
        .id(ElementId::Name(SharedString::from(format!(
            "card-row-{key}"
        ))))
        .gap(px(10.))
        .items_center()
        .px(px(8.))
        .py(px(6.))
        .cursor_pointer()
        .hover(|style| style.bg(theme.foreground.opacity(0.04)))
        .child(thumbnail)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(fs(font_size::CAPTION))
                        .line_height(fs(17.))
                        .text_color(theme.muted_foreground)
                        .child(SharedString::from(site)),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(fs(14.))
                        .line_height(fs(20.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.link)
                        .child(SharedString::from(title)),
                ),
        )
        .children(arrow)
        .on_click(move |_, _, cx| cx.open_url(&target));
    let details = card
        .filter(|_| open)
        .map(|card| row_details(key, url, card, width, theme, view, cx));
    v_flex().child(row).children(details).into_any_element()
}

/// What an open row shows below itself.
fn row_details(
    key: &str,
    url: &str,
    card: &LinkCard,
    width: f32,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    match card {
        LinkCard::Page(preview) => v_flex()
            .when_some(preview.description.clone(), |el, text| {
                el.child(description(text, theme).px(px(12.)).pt(px(4.)).pb(px(8.)))
            })
            .children(page_picture(key, url, preview, width, view, cx))
            .into_any_element(),
        LinkCard::Picture(picture) => v_flex()
            .children(
                linked_picture(key, url, picture, width - PICTURE_INSET, view, cx)
                    .map(|picture| picture.mx(px(12.)).mb(px(12.))),
            )
            .into_any_element(),
        LinkCard::SocialPost(post) => v_flex()
            .px(px(12.))
            .pt(px(4.))
            .pb(px(12.))
            .gap(px(4.))
            .children(post_with_quote(key, post, width, theme, view, cx))
            .into_any_element(),
    }
}

fn render_card(
    key: &str,
    url: &str,
    state: &CardState,
    width: f32,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    let id = ElementId::Name(SharedString::from(format!("card-{key}")));
    match state {
        // The official player also works without oEmbed metadata.
        CardState::Empty => div()
            .children(player(key, url, None, width, theme, view, cx))
            .into_any_element(),
        CardState::Loading => loading_card(id, width, theme),
        CardState::Ready(card) => match &**card {
            LinkCard::Page(preview) => page_card(key, url, preview, width, theme, view, cx),
            LinkCard::Picture(picture) => {
                match linked_picture(key, url, picture, width, view, cx) {
                    Some(picture) => picture.into_any_element(),
                    None => loading_card(id, width, theme),
                }
            }
            LinkCard::SocialPost(post) => post_card(id, key, post, width, theme, view, cx),
        },
    }
}

fn loading_card(id: ElementId, width: f32, theme: &Theme) -> AnyElement {
    shell(id, width, theme.primary, theme)
        .h(fs(84.))
        .child(
            // Still bars: a breathing skeleton would draw the whole
            // timeline again and again.
            column()
                .p(px(12.))
                .gap(px(8.))
                .children(
                    [(80., 10.), (220., 12.), (180., 10.)].map(|(width, height)| {
                        div()
                            .w(px(width))
                            .h(px(height))
                            .rounded_full()
                            .bg(theme.foreground.opacity(0.08))
                    }),
                ),
        )
        .into_any_element()
}

/// The frame of every card: surface fill, border, accent stripe on the left.
fn shell(
    id: ElementId,
    width: f32,
    accent: gpui::Hsla,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    file_card::shell(theme)
        .id(id)
        .flex_row()
        .flex_none()
        .w(px(width))
        .overflow_hidden()
        // GPUI cannot colour one side of a border: the stripe is its own box.
        .children(
            theme
                .cell
                .is_none()
                .then(|| div().w(px(3.)).flex_none().bg(accent)),
        )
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
    let picture = page_picture(key, url, preview, width, view, cx);
    let texts = v_flex()
        .p(px(12.))
        .gap(px(4.))
        .child(
            div()
                .text_size(fs(font_size::CAPTION))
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
                    .text_size(fs(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.link)
                    .line_clamp(2)
                    .cursor_pointer()
                    .hover(|style| style.underline())
                    .child(SharedString::from(title))
                    .on_click(open.clone()),
            )
        })
        .when_some(preview.description.clone(), |el, text| {
            el.child(description(text, theme))
        })
        .when(preview.title.is_none(), |el| {
            el.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "card-url-{key}"
                    ))))
                    .text_size(fs(font_size::CAPTION))
                    .text_color(theme.link)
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

/// The first lines of a page's description.
fn description(text: String, theme: &Theme) -> gpui::Div {
    div()
        .text_size(fs(font_size::CAPTION))
        .text_color(theme.muted_foreground)
        .line_clamp(3)
        .child(SharedString::from(text))
}

/// The picture of a page, which opens its link.
fn page_picture(
    key: &str,
    url: &str,
    preview: &LinkPreview,
    width: f32,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<gpui::Stateful<gpui::Div>> {
    let picture = link_cache::picture(preview.image.as_ref()?, view, cx)?;
    let size = picture_box(picture.size, width - PICTURE_INSET, PICTURE_MAX_HEIGHT);
    Some(
        opening_picture(key, url, picture, size)
            .mx(px(12.))
            .mb(px(12.))
            .when(preview.video, |el| el.child(play_badge(48.))),
    )
}

/// The picture a link leads to. `None` until it is there.
fn linked_picture(
    key: &str,
    url: &str,
    image: &PreviewImage,
    width: f32,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<gpui::Stateful<gpui::Div>> {
    let picture = link_cache::picture(image, view, cx)?;
    let size = whole_picture_box(picture.size, width, PICTURE_MAX_HEIGHT);
    Some(opening_picture(key, url, picture, size))
}

/// A picture that opens `url`.
fn opening_picture(
    key: &str,
    url: &str,
    picture: link_cache::Picture,
    (w, h): (f32, f32),
) -> gpui::Stateful<gpui::Div> {
    let target = url.to_owned();
    div()
        .id(ElementId::Name(SharedString::from(format!(
            "card-picture-{key}"
        ))))
        .relative()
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
        .on_click(move |_, _, cx| cx.open_url(&target))
}

/// A round dark button with a play glyph, centred on its parent.
fn play_badge(size: f32) -> AnyElement {
    div()
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(size))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., 0.72))
                .text_color(gpui::white())
                .text_size(px(size * 0.4))
                .child("▶"),
        )
        .into_any_element()
}

/// Width of the author's picture in a post.
const AVATAR_SIZE: f32 = 40.;

fn post_card(
    id: ElementId,
    key: &str,
    post: &SocialPost,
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
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .child(post.post.platform),
                )
                .children(post_with_quote(key, post, width, theme, view, cx)),
        )
        .into_any_element()
}

/// A post and the one it quotes.
fn post_with_quote(
    key: &str,
    post: &SocialPost,
    width: f32,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> Vec<AnyElement> {
    let mut parts = vec![post_body(
        key,
        &post.post,
        width - PICTURE_INSET,
        theme,
        view,
        cx,
    )];
    if let Some(quote) = &post.quote {
        parts.push(
            v_flex()
                .mt(px(4.))
                .p(px(12.))
                .gap(px(4.))
                .border_1()
                .border_color(theme.surface_variant_line)
                .rounded(px(8.))
                .child(
                    div()
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .child(diddy_i18n::t!("Quoted post")),
                )
                .child(post_body(
                    &format!("{key}-quote"),
                    quote,
                    width - PICTURE_INSET - 26.,
                    theme,
                    view,
                    cx,
                ))
                .into_any_element(),
        );
    }
    parts
}

fn post_body(
    key: &str,
    post: &SocialPostContent,
    width: f32,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    let link = post.link.clone();
    let poster = post.media.iter().find_map(|m| match m {
        SocialPostMedia::Thumbnail { url, .. } => Some(url),
        _ => None,
    });
    let inline = player(key, &link, poster, width, theme, view, cx);
    let media: Vec<AnyElement> = post
        .media
        .iter()
        .enumerate()
        .filter(|(_, media)| !matches!(media, SocialPostMedia::Thumbnail { .. }))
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
    let date = post.created.and_then(|seconds| {
        post_date_label(
            &jiff::tz::TimeZone::system(),
            seconds,
            crate::settings::hour24(cx),
        )
    });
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
                                        .text_size(fs(14.))
                                        .font_weight(FontWeight::BOLD)
                                        .hover(|style| style.underline())
                                        .child(SharedString::from(post.author.clone())),
                                )
                                .when(post.verified, |el| {
                                    el.child(
                                        div()
                                            .text_size(fs(font_size::CAPTION))
                                            .text_color(theme.primary)
                                            .child("✓"),
                                    )
                                }),
                        )
                        .when(!post.handle.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(fs(font_size::CAPTION))
                                    .text_color(theme.muted_foreground)
                                    .child(SharedString::from(post.byline())),
                            )
                        }),
                )
                .on_click({
                    let link = link.clone();
                    move |_, _, cx| cx.open_url(&link)
                }),
        )
        .when(!post.text.is_empty(), |el| {
            el.child(
                div()
                    .text_size(fs(14.))
                    .child(SharedString::from(post.text.clone())),
            )
        })
        .children(inline)
        .children(media)
        .when_some(date, |el, date| {
            el.child(
                div()
                    .mt(px(4.))
                    .text_size(fs(font_size::CAPTION))
                    .text_color(theme.muted_foreground)
                    .child(SharedString::from(date)),
            )
        })
        .when(!stats.is_empty(), |el| {
            el.child(
                div()
                    .text_size(fs(font_size::CAPTION))
                    .text_color(theme.muted_foreground)
                    .child(SharedString::from(stats.join(" · "))),
            )
        })
        .into_any_element()
}

fn post_media(
    key: &str,
    media: &SocialPostMedia,
    width: f32,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> AnyElement {
    let (shown, target, video) = crate::link_card_model::post_media_sources(media);
    let state = video.as_ref().map(|m| video_message::shown(m, view, cx));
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
                        key,
                        &media,
                        &state,
                        None,
                        px(8.),
                        cx,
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
                            .child(diddy_i18n::t!("Can’t play video · Open in browser")),
                    )
                })
                .on_click(move |_, _, cx| cx.open_url(&target)),
        })
        .into_any_element()
}

fn player(
    key: &str,
    link: &str,
    poster: Option<&String>,
    width: f32,
    theme: &Theme,
    view: Option<EntityId>,
    cx: &mut App,
) -> Option<AnyElement> {
    let ticket = Ticket::new(key, link, cx)?;
    let active = ticket.selected(cx);
    let failed = ticket.failed(cx) || width < 200.;
    let target = link.to_owned();
    let mut column = v_flex().gap(px(6.)).w(px(width));
    if !failed {
        let height = (width * 9. / 16.).round().max(200.);
        let surface = div()
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .bg(gpui::black());
        column = column.child(if active {
            let paint = ticket.clone();
            surface
                .child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| paint.paint(bounds, window, cx),
                    )
                    .size_full(),
                )
                .into_any_element()
        } else {
            let click = ticket.clone();
            let picture = poster
                .and_then(|url| link_cache::picture(&PreviewImage::Http(url.clone()), view, cx));
            surface
                .id(SharedString::from(format!("play-{key}")))
                .cursor_pointer()
                .when_some(picture, |el, picture| {
                    el.child(
                        img(ImageSource::from(picture.image))
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                })
                .child(play_badge(48.))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    click.clone().toggle(cx)
                })
                .into_any_element()
        });
    }
    let label = if failed {
        diddy_i18n::t!("Player unavailable")
    } else if active {
        diddy_i18n::t!("Close player")
    } else {
        diddy_i18n::t!("Play in chat")
    };
    Some(
        column
            .child(
                h_flex()
                    .justify_between()
                    .text_size(fs(13.))
                    .text_color(theme.link)
                    .child(
                        div()
                            .id(SharedString::from(format!("toggle-{key}")))
                            .child(label)
                            .when(!failed, |el| {
                                el.cursor_pointer().hover(|s| s.underline()).on_click(
                                    move |_, _, cx| {
                                        cx.stop_propagation();
                                        ticket.clone().toggle(cx)
                                    },
                                )
                            }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("external-{key}")))
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child(diddy_i18n::t!("Open link ↗"))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                cx.open_url(&target)
                            }),
                    ),
            )
            .into_any_element(),
    )
}
