//! The chips below the profile (role, mutual rooms and a foreign server), the
//! menus they open and the menu of the card's "…" button.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, Hsla, Pixels, Point, SharedString,
    Stateful, WeakEntity, Window, anchored, deferred, div, point, px,
};

use super::{CardMenu, Copied, Mutual, ProfileCard, ProfileCardEvent};
use diddy_core::PersonTrust;
use diddy_core::member_moderation::menu_label;
use diddy_core::profile_layout::MetaChips;

use crate::components::sheet::{PopoverSheet, Pulled};
use crate::components::{Avatar, ContextMenu, Glyph, Spinner, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::profile_card_model::{
    group_mutual_rooms, invite_candidates, mutual_rooms_label, server_of, server_url, user_link,
};
use crate::profile_model::parse_color;
use crate::theme::{ActiveTheme as _, Theme, font_size, fs, radius};

const CHIP_HEIGHT: f32 = 28.;
const MENU_WIDTH: f32 = 200.;
/// Where a chip's menu opens relative to the click on the chip.
const MENU_OFFSET: Point<Pixels> = point(px(-16.), px(16.));

/// The look of a chip; `tone` colours it (foreign server, copied, verified).
fn chip_shape(id: impl Into<ElementId>, tone: Option<Hsla>, theme: &Theme) -> Stateful<Div> {
    let (bg, border, fg) = match tone {
        Some(tone) => (tone.opacity(0.12), tone.opacity(0.4), tone),
        None => (
            theme.surface_variant,
            theme.surface_variant_line,
            theme.foreground,
        ),
    };
    h_flex()
        .id(id)
        .flex_none()
        .max_w(px(220.))
        .h(fs(CHIP_HEIGHT))
        .px(px(10.))
        .gap(px(6.))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(fs(font_size::CAPTION))
        .font_weight(FontWeight::MEDIUM)
}

/// A chip that does something on a click.
fn chip(id: impl Into<ElementId>, tone: Option<Hsla>, theme: &Theme) -> Stateful<Div> {
    let hover = match tone {
        Some(tone) => tone.opacity(0.2),
        None => theme.secondary_hover,
    };
    focus::control(chip_shape(id, tone, theme), theme)
        .cursor_pointer()
        .hover(move |el| el.bg(hover))
}

/// The small round dot in a power tag's colour.
pub(super) fn color_dot(color: Option<&str>, theme: &Theme) -> Div {
    let color = color
        .and_then(parse_color)
        .unwrap_or(theme.muted_foreground);
    div().flex_none().size(px(10.)).rounded_full().bg(color)
}

/// The icon at the start of a chip: a chevron while its menu is open.
fn lead(open: bool, glyph: Icon) -> Glyph {
    icon(if open { Icon::ChevronBottom } else { glyph }, px(14.))
}

/// A menu below a chip, closed by a click outside it.
fn menu_popover(
    id: &'static str,
    position: Point<Pixels>,
    on_dismiss: impl Fn(&mut gpui::Window, &mut App) + 'static,
    body: impl IntoElement,
    theme: &Theme,
) -> AnyElement {
    if theme.cell.is_some() {
        let body = div().px(px(12.)).text_size(fs(font_size::BODY)).child(body);
        return PopoverSheet::new(id, body, on_dismiss)
            .pulled(Pulled::Anywhere)
            .into_any_element();
    }
    deferred(
        anchored()
            .position(position + MENU_OFFSET)
            .snap_to_window_with_margin(px(8.))
            .child(
                v_flex()
                    .id(id)
                    .occlude()
                    .min_w(px(160.))
                    .max_w(px(MENU_WIDTH + 80.))
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .p_1()
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .text_color(theme.foreground)
                    .text_size(fs(font_size::BODY))
                    .shadow_lg()
                    .on_mouse_down_out(move |_, window, cx| on_dismiss(window, cx))
                    .child(body),
            ),
    )
    .with_priority(2)
    .into_any_element()
}

/// A row of a chip menu with just a label.
fn menu_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    critical: bool,
    disabled: bool,
    theme: &Theme,
) -> Stateful<Div> {
    menu_row(id, critical, disabled, theme).child(div().flex_1().truncate().child(label.into()))
}

/// An empty row of a chip menu, for rows with more than a label.
fn menu_row(
    id: impl Into<ElementId>,
    critical: bool,
    disabled: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let color = if critical {
        theme.danger
    } else {
        theme.foreground
    };
    let phone = theme.cell.is_some();
    h_flex()
        .id(id)
        .min_h(if phone { fs(48.) } else { fs(32.) })
        .when(phone, |el| el.text_size(fs(17.)))
        .px_2()
        .gap_2()
        .rounded(radius::SMALL)
        .text_color(color)
        .when(disabled, |el| el.opacity(0.5))
        .when(!disabled, |el| {
            focus::control(el, theme)
                .cursor_pointer()
                .hover(|el| el.bg(theme.list_hover))
                .active(|el| el.bg(theme.list_active))
        })
}

fn separator(theme: &Theme) -> Div {
    div().my_1().h(px(1.)).bg(theme.border)
}

fn heading(text: &'static str, theme: &Theme) -> Div {
    div()
        .px_2()
        .pt_1()
        .text_size(fs(font_size::CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.muted_foreground)
        .child(text)
}

impl ProfileCard {
    pub(super) fn toggle_menu(
        &mut self,
        menu: CardMenu,
        event: &ClickEvent,
        cx: &mut Context<Self>,
    ) {
        self.menu = match self.menu {
            Some((open, _)) if open == menu => None,
            _ => Some((menu, event.position())),
        };
        cx.notify();
    }

    fn menu_open(&self, menu: CardMenu) -> bool {
        self.menu.is_some_and(|(open, _)| open == menu)
    }

    /// The chips row of the card, if it has any: the role in the room, the
    /// rooms in common and the server, when it is another one than one's own.
    pub(super) fn chips(
        &self,
        own: bool,
        show: MetaChips,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = theme.clone();
        let state = self.state.read(cx);
        let own_server = state.own_user_id().and_then(server_of).map(str::to_owned);
        let user_id = self.user.id.clone();

        let server = server_of(&user_id)
            .filter(|_| show.server_and_power)
            .filter(|server| own_server.as_deref() != Some(*server))
            .map(|server| {
                let copied = self.copied == Some(Copied::Server);
                let tone = if copied { theme.success } else { theme.warning };
                chip("profile-chip-server", Some(tone), &theme)
                    .child(if copied {
                        icon(Icon::Check, px(14.))
                    } else {
                        lead(self.menu_open(CardMenu::Server), Icon::Server)
                    })
                    .child(div().truncate().child(server.to_owned()))
                    .on_click(cx.listener(|this, event, _, cx| {
                        this.toggle_menu(CardMenu::Server, event, cx)
                    }))
                    .into_any_element()
            });

        let power = self
            .moderation
            .as_ref()
            .filter(|_| show.server_and_power)
            .map(|moderation| {
                let (role, color) = moderation.role();
                let creator = moderation.target_creator();
                let busy = self.power_busy;
                chip(
                    "profile-chip-power",
                    creator.then_some(theme.success),
                    &theme,
                )
                .map(|el| {
                    if busy {
                        el.child(Spinner::new().size(px(12.)))
                    } else if self.menu_open(CardMenu::Power) {
                        el.child(icon(Icon::ChevronBottom, px(14.)))
                    } else {
                        el.child(color_dot(color.as_deref(), &theme))
                    }
                })
                .child(div().truncate().child(role))
                .when(!creator, |el| {
                    el.on_click(cx.listener(|this, event, _, cx| {
                        this.toggle_menu(CardMenu::Power, event, cx)
                    }))
                })
                .into_any_element()
            });

        let mutual = (!own && show.mutual_chip)
            .then(|| self.mutual_chip(&theme, cx))
            .flatten();

        // A signature on the server cannot be taken back from here, so it does
        // nothing on a click.
        let verified = (self.trust() == Some(PersonTrust::Verified)).then(|| {
            chip_shape("profile-chip-verified", Some(theme.success), &theme)
                .child(icon(Icon::ShieldUser, px(14.)))
                .child(diddy_i18n::t!("Verified"))
                .into_any_element()
        });

        let chips: Vec<AnyElement> = [verified, power, mutual, server]
            .into_iter()
            .flatten()
            .collect();
        (!chips.is_empty()).then(|| {
            h_flex()
                .flex_wrap()
                .gap_1p5()
                .children(chips)
                .into_any_element()
        })
    }

    /// The mutual rooms chip; `None` when the server does not tell.
    pub(super) fn mutual_chip(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = theme.clone();
        match &self.mutual {
            Mutual::Failed => None,
            Mutual::Loading => Some(
                chip("profile-chip-mutual", None, &theme)
                    .cursor_default()
                    .child(Spinner::new().size(px(12.)))
                    .child(mutual_rooms_label(None)),
            ),
            Mutual::Loaded(rooms) => {
                let count = rooms.len();
                Some(
                    chip("profile-chip-mutual", None, &theme)
                        .child(mutual_rooms_label(Some(count)))
                        .map(|el| {
                            if count == 0 {
                                el.cursor_default().opacity(0.6)
                            } else {
                                el.on_click(cx.listener(|this, event, _, cx| {
                                    this.toggle_menu(CardMenu::Mutual, event, cx)
                                }))
                            }
                        }),
                )
            }
        }
        .map(IntoElement::into_any_element)
    }

    /// The open menu of the card, if any.
    pub(super) fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (menu, position) = self.menu?;
        let theme = cx.theme().clone();
        let dismiss = {
            let view = cx.weak_entity();
            move |_: &mut gpui::Window, cx: &mut App| {
                view.update(cx, |this, cx| this.close_menu(cx)).ok();
            }
        };
        let body = match menu {
            CardMenu::Server => self.server_menu(&theme, cx)?,
            CardMenu::Power => self.power_menu(&theme, cx)?,
            CardMenu::Mutual => self.mutual_menu(&theme, cx)?,
            CardMenu::Options => {
                return Some(self.options_menu(position, cx).into_any_element());
            }
        };
        Some(menu_popover(
            "profile-card-menu",
            position,
            dismiss,
            body,
            &theme,
        ))
    }

    fn server_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let server = server_of(&self.user.id)?.to_owned();
        let own_server = self
            .state
            .read(cx)
            .own_user_id()
            .and_then(server_of)
            .map(str::to_owned);
        let foreign = own_server.as_deref() != Some(server.as_str());
        let (copy, explore, open) = (server.clone(), server.clone(), server_url(&server));
        Some(
            v_flex()
                .child(
                    menu_item(
                        "server-copy",
                        diddy_i18n::t!("Copy Server"),
                        false,
                        false,
                        theme,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        this.copy(copy.clone(), Copied::Server, cx);
                    })),
                )
                .child(
                    menu_item(
                        "server-explore",
                        diddy_i18n::t!("Explore Community"),
                        false,
                        false,
                        theme,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        cx.emit(ProfileCardEvent::ExploreServer(explore.clone()));
                    })),
                )
                .child(separator(theme))
                .child(
                    menu_item(
                        "server-open",
                        diddy_i18n::t!("Open in Browser"),
                        foreign,
                        false,
                        theme,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_menu(cx);
                        cx.open_url(&open);
                    })),
                )
                .into_any_element(),
        )
    }

    fn power_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let moderation = self.moderation.as_ref()?;
        let current = moderation.target_power;
        let rows = moderation.power_choices().into_iter().map(|(power, tag)| {
            let allowed = moderation.may_assign(power) && !self.power_busy;
            let selected = power == current;
            menu_row(
                SharedString::from(format!("power-level-{power}")),
                false,
                !allowed && !selected,
                theme,
            )
            .child(color_dot(tag.color.as_deref(), theme))
            .child(div().flex_1().truncate().child(tag.label()))
            .when(selected, |el| {
                el.text_color(theme.primary)
                    .child(icon(Icon::Check, px(14.)))
            })
            .when(allowed && !selected, |el| {
                el.on_click(cx.listener(move |this, _, window, cx| {
                    this.menu = None;
                    this.pick_power(power, window, cx);
                }))
            })
        });
        Some(v_flex().children(rows).into_any_element())
    }

    fn mutual_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Mutual::Loaded(ids) = &self.mutual else {
            return None;
        };
        let state = self.state.read(cx);
        let groups = group_mutual_rooms(ids, &state.rooms, &state.spaces);
        let mut body = v_flex().w(px(MENU_WIDTH)).gap_1();
        for (title, entries) in groups.sections() {
            body = body.child(heading(title, theme));
            for entry in entries {
                let room_id = entry.id.clone();
                body = body.child(
                    menu_row(
                        SharedString::from(format!("mutual-{}", entry.id)),
                        false,
                        false,
                        theme,
                    )
                    .child(
                        Avatar::new(entry.name.clone())
                            .seed(entry.id.clone())
                            .image(entry.avatar_url.clone())
                            .radius(px(6.))
                            .size(px(20.)),
                    )
                    .child(div().flex_1().truncate().child(entry.name.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        let room_id = room_id.clone();
                        this.state
                            .update(cx, |state, cx| state.reveal_room(room_id, cx));
                        cx.emit(ProfileCardEvent::Close);
                    })),
                );
            }
        }
        Some(body.into_any_element())
    }

    /// Everything else one can do with this person, behind the "…" button.
    fn options_menu(&self, position: Point<Pixels>, cx: &mut Context<Self>) -> ContextMenu {
        let view = cx.weak_entity();
        let state = self.state.read(cx);
        let own = state.own_user_id() == Some(self.user.id.as_str());
        let own_server = state.own_user_id().and_then(server_of).map(str::to_owned);
        let blocked = self.ignored == Some(true);
        let mutual: &[String] = match &self.mutual {
            Mutual::Loaded(ids) => ids,
            _ => &[],
        };
        let can_invite = !own
            && !invite_candidates(
                &state.rooms,
                &state.spaces,
                mutual,
                self.room_id.as_deref(),
                None,
            )
            .is_empty();
        // Only for somebody not verified yet: a changed identity has its
        // notice, and what cannot be verified has neither.
        let verify = !own && self.trust() == Some(PersonTrust::Unverified);
        let verify_open = self.flow_with_person(cx);
        let moderation = self
            .moderation
            .as_ref()
            .filter(|_| !own)
            .map(|m| m.menu_actions())
            .unwrap_or_default();
        // Runs `act` on the card.
        fn on_card(
            view: &WeakEntity<ProfileCard>,
            act: impl Fn(&mut ProfileCard, &mut Window, &mut Context<ProfileCard>) + 'static,
        ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
            let view = view.clone();
            move |_, window, cx| {
                view.update(cx, |this, cx| {
                    this.menu = None;
                    act(this, window, cx);
                    cx.notify();
                })
                .ok();
            }
        }
        let dismiss = {
            let view = view.clone();
            move |_: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| this.close_menu(cx)).ok();
            }
        };
        let id = self.user.id.clone();
        let link = user_link(&id);
        let mut menu = ContextMenu::new(position, dismiss)
            .item(
                diddy_i18n::t!("Copy User ID"),
                None,
                false,
                on_card(&view, move |this, _, cx| {
                    this.copy(id.clone(), Copied::User, cx)
                }),
            )
            .phone_icon(Icon::Mention, cx)
            .item(
                diddy_i18n::t!("Copy User Link"),
                None,
                false,
                on_card(&view, move |this, _, cx| {
                    this.copy(link.clone(), Copied::User, cx)
                }),
            )
            .phone_icon(Icon::Link, cx);
        if let Some(server) = server_of(&self.user.id) {
            let foreign = own_server.as_deref() != Some(server);
            let (copy, explore, url) = (server.to_owned(), server.to_owned(), server_url(server));
            menu = menu
                .separator()
                .item(
                    diddy_i18n::t!("Copy Server"),
                    None,
                    false,
                    on_card(&view, move |this, _, cx| {
                        this.copy(copy.clone(), Copied::Server, cx)
                    }),
                )
                .phone_icon(Icon::Server, cx)
                .item(
                    diddy_i18n::t!("Explore Community"),
                    None,
                    false,
                    on_card(&view, move |_, _, cx| {
                        cx.emit(ProfileCardEvent::ExploreServer(explore.clone()))
                    }),
                )
                .phone_icon(Icon::Explore, cx)
                .item(
                    diddy_i18n::t!("Open in Browser"),
                    None,
                    false,
                    on_card(&view, move |_, _, cx| cx.open_url(&url)),
                )
                .phone_icon(Icon::External, cx);
            if foreign {
                menu = menu.danger();
            }
        }
        if can_invite {
            menu = menu
                .separator()
                .item(
                    diddy_i18n::t!("Invite to Room"),
                    None,
                    false,
                    on_card(&view, |this, window, cx| this.open_invite(window, cx)),
                )
                .phone_icon(Icon::UserPlus, cx);
        }
        if verify {
            if !can_invite {
                menu = menu.separator();
            }
            menu = menu
                .item(
                    diddy_i18n::t!("Verify…"),
                    None,
                    verify_open,
                    on_card(&view, |this, window, cx| {
                        this.open_verify_person(window, cx)
                    }),
                )
                .phone_icon(Icon::ShieldUser, cx);
        }
        if !moderation.is_empty() || !own {
            menu = menu.separator();
        }
        for action in moderation {
            use diddy_core::moderation::ModerationAction;
            let sign = match action {
                ModerationAction::Kick => Icon::ArrowGoRight,
                ModerationAction::Ban => Icon::NoEntry,
                ModerationAction::Unban => Icon::Check,
                ModerationAction::Disinvite => Icon::Cross,
                ModerationAction::Invite => Icon::UserPlus,
            };
            menu = menu
                .item(
                    menu_label(action),
                    None,
                    false,
                    on_card(&view, move |this, window, cx| {
                        this.open_moderation(action, window, cx)
                    }),
                )
                .phone_icon(sign, cx)
                .danger();
        }
        if !own {
            menu = menu
                .item(
                    if blocked {
                        diddy_i18n::t!("Unblock User")
                    } else {
                        diddy_i18n::t!("Block User")
                    },
                    None,
                    self.blocking,
                    on_card(&view, |this, _, cx| this.toggle_block(cx)),
                )
                .phone_icon(
                    if blocked {
                        Icon::Check
                    } else {
                        Icon::Prohibited
                    },
                    cx,
                )
                .danger();
        }
        menu
    }
}
