use crate::theme::img;
use diddy_core::{RoomSenders, UserRef};
use gpui::prelude::*;
use gpui::{AnyElement, ElementId, EventEmitter, FontWeight, div, px};

use crate::components::{Tooltip, h_flex};
use crate::sender_model::{TagIcon, hashed_names, sender_color, tag_icon};
use crate::settings;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, fs};
use crate::views::message_actions::{MessageIntent, sender_link};
use crate::views::styled_name::{name_style_of, styled_name};
use diddy_i18n::t;

/// The colour of a sender's name in this room, or `None` for the text colour.
pub fn name_colour(
    user_id: &str,
    senders: &RoomSenders,
    cx: &gpui::App,
    theme: &Theme,
) -> Option<gpui::Hsla> {
    let profile = AppState::global(cx).read(cx).profile(user_id);
    let tag = senders.tag_of(user_id);
    let legacy = settings::store(cx)
        .read(cx)
        .settings()
        .legacy_username_color;
    sender_color(
        user_id,
        profile,
        tag.color.as_deref(),
        hashed_names(legacy, senders.direct),
        theme,
    )
}

/// "BOT" in the accent container, 16 px high.
fn bot_tag(theme: &Theme) -> AnyElement {
    div()
        .id("bot-tag")
        .flex_none()
        .h(fs(16.))
        .px(px(5.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .bg(theme.primary_container)
        .text_color(theme.primary_on_container)
        .text_size(fs(10.))
        .line_height(fs(10.))
        .font_weight(FontWeight::BOLD)
        .child(t!("BOT"))
        .tooltip(|_, cx| Tooltip::text(t!("This account is a bot"), cx))
        .into_any_element()
}

/// The icon of a power tag at 16 px. `view` draws again once a picture is
/// loaded.
pub fn role_icon(key: &str, view: Option<gpui::EntityId>, cx: &mut gpui::App) -> gpui::Div {
    let content = match tag_icon(key) {
        TagIcon::Emoji(emoji) => div().child(emoji).into_any_element(),
        TagIcon::Image(mxc) => match crate::images::thumbnail(&mxc, 32, view, cx) {
            Some(image) => img(image).size(fs(16.)).into_any_element(),
            None => div().into_any_element(),
        },
    };
    div()
        .flex_none()
        .size(fs(16.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(fs(14.))
        .line_height(fs(16.))
        .child(content)
}

/// [`role_icon`], named by the tag in a tooltip.
fn tag_icon_element(
    id: ElementId,
    key: &str,
    name: String,
    view: Option<gpui::EntityId>,
    cx: &mut gpui::App,
) -> AnyElement {
    role_icon(key, view, cx)
        .id(id)
        .tooltip(move |_, cx| Tooltip::text(name.clone(), cx))
        .into_any_element()
}

/// The name row of a message group: name, BOT tag, power tag icon.
pub fn sender_name<V: EventEmitter<MessageIntent>>(
    id: ElementId,
    sender: &UserRef,
    senders: &RoomSenders,
    cx: &mut gpui::Context<V>,
) -> AnyElement {
    let state = AppState::global(cx);
    state.update(cx, |state, cx| state.ensure_profile(&sender.id, cx));
    let theme = cx.theme().clone();
    let color = name_colour(&sender.id, senders, cx, &theme);
    let tag = senders.tag_of(&sender.id);
    let tag_name = tag.label();
    let icon_id = ElementId::from((id.clone(), "power-tag"));
    let name = sender_link(id, sender, cx)
        .min_w_0()
        .truncate()
        .font_weight(FontWeight::SEMIBOLD)
        .when_some(color, |el, color| el.text_color(color))
        .hover(|style| style.underline())
        .child(styled_name(
            sender.name.clone(),
            &name_style_of(state.read(cx).profile(&sender.id), cx),
            None,
        ));
    h_flex()
        .min_w_0()
        .gap(px(6.))
        .child(name)
        .when(senders.is_bot(&sender.id), |row| row.child(bot_tag(&theme)))
        .when_some(tag.icon, |row, key| {
            row.child(tag_icon_element(
                icon_id,
                &key,
                tag_name,
                Some(cx.entity_id()),
                cx,
            ))
        })
        .into_any_element()
}
