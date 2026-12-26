//! The modules below the name (about, bio, activity, interests, links and
//! shared rooms) in the layout and order the owner chose: one column, or
//! tabs. The rules are in `diddy_core::profile_layout`.

use std::rc::Rc;

use diddy_core::DiddyProfile;
use diddy_core::profile_layout::{
    CardLayout, CardModule, CardTab, activity_label, card_tabs, link_display_name,
};
use gpui::prelude::*;
use gpui::{AnyElement, App, Div, ElementId, FontWeight, Hsla, SharedString, Window, div, px};

use crate::components::{Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{Theme, font_size, fs, radius};

/// Picks a tab of the tabs layout.
pub type TabHandler = Rc<dyn Fn(CardTab, &mut Window, &mut App)>;

fn about_icon(label: &str) -> Icon {
    match label {
        "Pronouns" => Icon::User,
        "Location" => Icon::Explore,
        "Age" => Icon::Cup,
        "Education" => Icon::Bulb,
        _ => Icon::Category,
    }
}

pub(super) fn link_icon(kind: &str) -> Icon {
    match kind {
        "github" => Icon::Code,
        "gitlab" => Icon::BlockCode,
        "linkedin" => Icon::User,
        "spotify" => Icon::Headphone,
        "youtube" => Icon::Play,
        _ => Icon::Globe,
    }
}

pub(in crate::views) fn activity_icon(kind: &str) -> Icon {
    match kind {
        "music" => Icon::Headphone,
        "game" => Icon::Ball,
        "working" => Icon::Terminal,
        "learning" => Icon::Bookmark,
        _ => Icon::Star,
    }
}

/// A pill tinted with the card's accent, or the neutral surface without one.
fn pill(accent: Option<Hsla>, theme: &Theme) -> Div {
    let (bg, border) = match accent {
        Some(accent) => (accent.opacity(0.16), accent.opacity(0.3)),
        None => (theme.surface_variant, theme.surface_variant_line),
    };
    h_flex()
        .max_w_full()
        .h(px(24.))
        .px(px(8.))
        .gap(px(5.))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_size(fs(font_size::CAPTION))
}

fn section(title: impl Into<SharedString>, theme: &Theme) -> Div {
    v_flex().gap(px(6.)).child(
        div()
            .text_size(fs(font_size::CAPTION))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.muted_foreground)
            .child(title.into()),
    )
}

/// What the modules draw from.
pub(super) struct ModuleData<'a> {
    pub diddy: Option<&'a DiddyProfile>,
    pub accent: Option<Hsla>,
    pub layout: CardLayout,
    pub modules: Vec<CardModule>,
    /// The mutual rooms chip, for the shared rooms module of the tabs layout.
    pub shared_rooms: Option<AnyElement>,
    pub tab: Option<CardTab>,
    pub on_tab: Option<TabHandler>,
}

fn has_content(diddy: Option<&DiddyProfile>, shared: bool, module: CardModule) -> bool {
    let Some(diddy) = diddy else {
        return module == CardModule::SharedRooms && shared;
    };
    match module {
        CardModule::About => diddy.about.as_ref().is_some_and(|a| !a.facts().is_empty()),
        CardModule::Bio => diddy.bio.is_some(),
        CardModule::Activity => diddy.activity.is_some(),
        CardModule::Interests => !diddy.interests.is_empty(),
        CardModule::Links => !diddy.links.is_empty(),
        CardModule::SharedRooms => shared,
    }
}

fn module(
    module: CardModule,
    data: &ModuleData,
    shared_rooms: &mut Option<AnyElement>,
    theme: &Theme,
) -> Option<AnyElement> {
    let accent = data.accent;
    let diddy = data.diddy;
    let compact = data.layout == CardLayout::Compact;
    let long = matches!(data.layout, CardLayout::Expanded | CardLayout::Tabs);
    Some(match module {
        CardModule::About => {
            let facts = diddy?.about.as_ref()?.facts();
            if facts.is_empty() {
                return None;
            }
            h_flex()
                .flex_wrap()
                .gap_1()
                .children(facts.into_iter().map(|(label, value)| {
                    let glyph = icon(about_icon(label), px(12.));
                    let glyph = match accent {
                        Some(accent) => glyph.color(accent),
                        None => glyph,
                    };
                    pill(accent, theme)
                        .child(glyph)
                        .child(div().truncate().child(value.to_owned()))
                }))
                .into_any_element()
        }
        CardModule::Bio => {
            let bio = diddy?.bio.clone()?;
            let text = div()
                .text_size(fs(if compact {
                    font_size::CAPTION
                } else {
                    font_size::BODY
                }))
                .when(!long, |el| el.line_clamp(if compact { 2 } else { 3 }))
                .child(bio);
            if compact {
                text.into_any_element()
            } else {
                section(diddy_i18n::t!("About me"), theme)
                    .child(text)
                    .into_any_element()
            }
        }
        CardModule::Activity => {
            let activity = diddy?.activity.as_ref()?;
            let base = accent.unwrap_or(theme.primary);
            let art = div()
                .flex_none()
                .size(px(48.))
                .rounded(radius::CONTROL)
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::linear_gradient(
                    135.,
                    gpui::linear_color_stop(base, 0.),
                    gpui::linear_color_stop(base.blend(gpui::black().opacity(0.45)), 1.),
                ))
                .text_color(gpui::white())
                .child(icon(activity_icon(&activity.kind), px(22.)).filled(true));
            section(activity_label(&activity.kind), theme)
                .child(
                    h_flex()
                        .gap(px(10.))
                        .p(px(8.))
                        .rounded(radius::CONTROL)
                        .bg(theme.surface_variant)
                        .child(art)
                        .child(
                            v_flex()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    div()
                                        .font_weight(FontWeight::BOLD)
                                        .text_size(fs(font_size::BODY))
                                        .line_clamp(2)
                                        .child(activity.text.clone()),
                                )
                                .children(activity.detail.clone().map(|detail| {
                                    div()
                                        .text_size(fs(font_size::CAPTION))
                                        .text_color(theme.muted_foreground)
                                        .line_clamp(2)
                                        .child(detail)
                                })),
                        ),
                )
                .into_any_element()
        }
        CardModule::Interests => {
            let interests = &diddy?.interests;
            if interests.is_empty() {
                return None;
            }
            section(diddy_i18n::t!("Interests"), theme)
                .child(
                    h_flex().flex_wrap().gap_1().children(
                        interests.iter().map(|tag| {
                            pill(accent, theme).child(div().truncate().child(tag.clone()))
                        }),
                    ),
                )
                .into_any_element()
        }
        CardModule::Links => {
            let links = &diddy?.links;
            if links.is_empty() {
                return None;
            }
            section(diddy_i18n::t!("Links"), theme)
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_1p5()
                        .children(links.iter().enumerate().map(|(ix, link)| {
                            let url = link.url.clone();
                            let tip: SharedString = link.url.clone().into();
                            pill(accent, theme)
                                .id(ElementId::named_usize("profile-link", ix))
                                .h(px(28.))
                                .cursor_pointer()
                                .hover(|el| el.opacity(0.85))
                                .child(icon(link_icon(&link.kind), px(14.)))
                                .child(
                                    div()
                                        .truncate()
                                        .child(link_display_name(&link.kind, &link.url)),
                                )
                                .tooltip(move |_, cx| Tooltip::text(tip.clone(), cx))
                                .on_click(move |_, _, cx| cx.open_url(&url))
                        })),
                )
                .into_any_element()
        }
        CardModule::SharedRooms => {
            let chip = shared_rooms.take()?;
            section(diddy_i18n::t!("Shared rooms"), theme)
                .child(h_flex().child(chip))
                .into_any_element()
        }
    })
}

/// The modules in one column, or as tabs in the tabs layout. `None` when
/// none has anything to show.
pub(super) fn card_modules(mut data: ModuleData, theme: &Theme) -> Option<AnyElement> {
    let mut shared_rooms = data.shared_rooms.take();
    let shared = shared_rooms.is_some();
    if data.layout != CardLayout::Tabs {
        let rendered: Vec<AnyElement> = data
            .modules
            .iter()
            .filter_map(|m| module(*m, &data, &mut shared_rooms, theme))
            .collect();
        if rendered.is_empty() {
            return None;
        }
        let gap = if data.layout == CardLayout::Compact {
            px(8.)
        } else {
            px(12.)
        };
        return Some(v_flex().gap(gap).children(rendered).into_any_element());
    }
    let tabs = card_tabs(&data.modules, |m| has_content(data.diddy, shared, m));
    let active_ix = data
        .tab
        .and_then(|tab| tabs.iter().position(|(t, _)| *t == tab))
        .unwrap_or(0);
    let (_, active_modules) = tabs.get(active_ix)?;
    let bar = (tabs.len() > 1).then(|| {
        h_flex()
            .p(px(3.))
            .gap(px(2.))
            .rounded(radius::CONTROL)
            .bg(theme.surface_variant)
            .children(tabs.iter().enumerate().map(|(ix, (tab, _))| {
                let selected = ix == active_ix;
                let tab = *tab;
                let on_tab = data.on_tab.clone();
                let glyph = icon(
                    match tab {
                        CardTab::Info => Icon::User,
                        CardTab::Activity => Icon::Play,
                        CardTab::Links => Icon::Link,
                        CardTab::Shared => Icon::Hash,
                    },
                    px(12.),
                )
                .filled(selected);
                let glyph = match (selected, data.accent) {
                    (true, Some(accent)) => glyph.color(accent),
                    _ => glyph,
                };
                h_flex()
                    .id(ElementId::named_usize("profile-tab", ix))
                    .flex_1()
                    .min_w_0()
                    .h(px(26.))
                    .justify_center()
                    .gap(px(4.))
                    .rounded(px(7.))
                    .text_size(fs(font_size::CAPTION))
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme.popover).shadow_sm())
                    .when(!selected, |el| el.text_color(theme.muted_foreground))
                    .child(glyph)
                    .child(div().truncate().child(tab.label()))
                    .when_some(on_tab, |el, on_tab| {
                        el.on_click(move |_, window, cx| on_tab(tab, window, cx))
                    })
            }))
    });
    let panel: Vec<AnyElement> = active_modules
        .iter()
        .filter_map(|m| module(*m, &data, &mut shared_rooms, theme))
        .collect();
    Some(
        v_flex()
            .gap(px(12.))
            .children(bar)
            .child(v_flex().gap(px(12.)).children(panel))
            .into_any_element(),
    )
}
