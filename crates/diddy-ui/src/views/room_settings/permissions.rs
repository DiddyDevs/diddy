//! The "Permissions" page: the room's founders, its power levels as named
//! roles with a form for a new one, and the power everybody has by default.
//! The rules are [`diddy_core::room_permissions`].

use diddy_core::{
    Permission, ROLE_COLORS, Role, RoomChange, RoomSetting, RoomSettings, check_new_role,
};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, SharedString, Window, div, px};

use super::RoomSettingsDialog;
use crate::components::{InputEvent, TextInput, h_flex, v_flex};
use crate::profile_model::parse_color;
use crate::theme::ActiveTheme as _;
use crate::views::settings::kit::{self, Tone, button, disabled_button, fs};

/// What the page keeps between renders: the "New Power Level" form.
pub(super) struct PermissionsState {
    creating: bool,
    name: Entity<TextInput>,
    power: Entity<TextInput>,
    color: Option<&'static str>,
    /// Why what was typed cannot be saved.
    form_error: Option<SharedString>,
}

impl PermissionsState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<RoomSettingsDialog>) -> Self {
        Self {
            creating: false,
            name: input("Bot", window, cx),
            power: input("75", window, cx),
            color: None,
            form_error: None,
        }
    }
}

fn input(
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<RoomSettingsDialog>,
) -> Entity<TextInput> {
    let input = cx.new(|cx| {
        TextInput::new(window, cx)
            .placeholder(placeholder)
            .bare(true)
            .text_size(13.)
    });
    cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
        InputEvent::PressEnter { .. } => this.save_role(cx),
        InputEvent::Change => {
            this.permissions.form_error = None;
            cx.notify();
        }
        _ => {}
    })
    .detach();
    input
}

impl RoomSettingsDialog {
    pub(super) fn permissions_page(
        &mut self,
        settings: &RoomSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let founders = (!settings.roles.founders.is_empty()).then(|| {
            let row = founders_row(&settings.roles.founders, cx);
            kit::card(cx, vec![row])
        });
        let roles = vec![
            roles_row(&settings.roles.roles, cx),
            self.new_role_row(settings, cx),
        ];
        let default_power = self.default_power_row(settings, window, cx);
        founders
            .into_iter()
            .chain([
                kit::section("Power Levels", vec![kit::card(cx, roles)]),
                kit::section("Users", vec![kit::card(cx, vec![default_power])]),
            ])
            .collect()
    }

    fn open_role_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = &mut self.permissions;
        form.creating = true;
        form.color = None;
        form.form_error = None;
        for input in [&form.name, &form.power] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    fn save_role(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = &self.settings else {
            return;
        };
        if self.busy.is_some() || settings.access.denial(RoomSetting::Roles).is_some() {
            return;
        }
        let form = &self.permissions;
        let checked = check_new_role(
            &settings.roles,
            form.name.read(cx).value(),
            form.power.read(cx).value(),
            form.color,
        );
        match checked {
            Ok(role) => self.change_then(
                RoomChange::AddRole(role),
                |this| this.permissions.creating = false,
                cx,
            ),
            Err(error) => {
                self.permissions.form_error = Some(error.into());
                cx.notify();
            }
        }
    }

    fn new_role_row(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> AnyElement {
        let title = "New Power Level";
        let description = "Create a new power level.";
        let denial = settings.access.denial(RoomSetting::Roles);
        if let Some(denial) = denial {
            let create = disabled_button(cx, "room-role-create", "Create", Tone::Secondary);
            return kit::row(
                cx,
                title,
                Some(format!("{description} {denial}").into()),
                Some(create.into_any_element()),
            );
        }
        if !self.permissions.creating {
            let create = button(
                cx,
                "room-role-create",
                "Create",
                Tone::Secondary,
                cx.listener(|this, _, window, cx| this.open_role_form(window, cx)),
            );
            return kit::row(
                cx,
                title,
                Some(description.into()),
                Some(create.into_any_element()),
            );
        }
        let form = self.role_form(cx);
        kit::row_with(cx, title, Some(description.into()), None, form)
    }

    fn role_form(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = &self.permissions;
        let labelled = |label: &'static str, control: AnyElement| {
            v_flex()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(fs(12.))
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(control)
        };
        let swatches = ROLE_COLORS.into_iter().enumerate().map(|(index, color)| {
            let selected = state.color == Some(color);
            div()
                .id(("room-role-color", index))
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(if selected {
                    theme.foreground
                } else {
                    gpui::transparent_black()
                })
                .cursor_pointer()
                .child(dot(Some(color), px(16.), cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // Clicking the chosen colour again leaves the role without.
                    this.permissions.color = (!selected).then_some(color);
                    cx.notify();
                }))
        });
        let swatches: Vec<_> = swatches.collect();
        let save = if self.busy.is_some() {
            disabled_button(cx, "room-role-save", "Saving…", Tone::Primary)
        } else {
            button(
                cx,
                "room-role-save",
                "Save",
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.save_role(cx)),
            )
        };
        let cancel = button(
            cx,
            "room-role-cancel",
            "Cancel",
            Tone::Quiet,
            cx.listener(|this, _, _, cx| {
                this.permissions.creating = false;
                cx.notify();
            }),
        );
        v_flex()
            .gap(px(12.))
            .child(
                h_flex()
                    .gap(px(12.))
                    .items_start()
                    .child(
                        labelled("Name", kit::field(cx, state.name.clone()))
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        labelled("Power", kit::field(cx, state.power.clone()))
                            .w(px(110.))
                            .flex_none(),
                    ),
            )
            .child(labelled(
                "Color",
                h_flex().gap(px(6.)).children(swatches).into_any_element(),
            ))
            .child(h_flex().gap(px(8.)).child(save).child(cancel))
            .children(
                state
                    .form_error
                    .clone()
                    .map(|error| kit::error_line(cx, error)),
            )
            .into_any_element()
    }

    fn default_power_row(
        &self,
        settings: &RoomSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = settings.roles.level(Permission::UsersDefault);
        let denial = settings
            .access
            .denial(RoomSetting::Permissions)
            .map(str::to_owned)
            .or_else(|| settings.roles.locked(current));
        let control = if denial.is_some() || self.busy.is_some() {
            let label = settings.roles.tag(current).name;
            disabled_button(cx, "room-default-power", label, Tone::Secondary).into_any_element()
        } else {
            let choices = settings.roles.assignable();
            let labels: Vec<SharedString> =
                choices.iter().map(|role| role_label(role).into()).collect();
            let levels: Vec<i64> = choices.iter().map(|role| role.level).collect();
            let selected = levels
                .iter()
                .position(|level| *level == current)
                .unwrap_or(0);
            let view = cx.weak_entity();
            kit::select(
                cx,
                window,
                "room-default-power",
                &labels,
                selected,
                move |index, _, cx| {
                    let level = levels[index];
                    if level != current {
                        view.update(cx, |this, cx| {
                            let change = vec![(Permission::UsersDefault, level)];
                            this.change(RoomChange::Permissions(change), cx);
                        })
                        .ok();
                    }
                },
            )
        };
        let description = "Default power level for all users.";
        let description = match denial {
            Some(denial) => format!("{description} {denial}"),
            None => description.to_owned(),
        };
        kit::row(cx, "Default Power", Some(description.into()), Some(control))
    }
}

fn founders_row(founders: &[String], cx: &gpui::App) -> AnyElement {
    let chips = founders
        .iter()
        .map(|founder| chip(cx, None, founder.clone()));
    kit::row_with(
        cx,
        "Founders",
        Some("Founding members have full room permissions.".into()),
        None,
        h_flex()
            .flex_wrap()
            .gap(px(8.))
            .children(chips)
            .into_any_element(),
    )
}

fn roles_row(roles: &[Role], cx: &gpui::App) -> AnyElement {
    let chips = roles.iter().map(|role| {
        chip(
            cx,
            Some(dot(role.tag.color.as_deref(), px(10.), cx)),
            role_label(role),
        )
    });
    kit::row_with(
        cx,
        "Roles",
        Some("Configured power levels for this room.".into()),
        None,
        h_flex()
            .flex_wrap()
            .gap(px(8.))
            .children(chips)
            .into_any_element(),
    )
}

/// A role's colour; grey for one without.
fn dot(color: Option<&str>, size: gpui::Pixels, cx: &gpui::App) -> AnyElement {
    let color = color
        .and_then(parse_color)
        .unwrap_or_else(|| cx.theme().muted_foreground);
    div()
        .flex_none()
        .size(size)
        .rounded_full()
        .bg(color)
        .into_any_element()
}

fn chip(cx: &gpui::App, before: Option<AnyElement>, label: impl Into<SharedString>) -> AnyElement {
    h_flex()
        .h(px(28.))
        .px(px(10.))
        .gap(px(6.))
        .rounded(px(6.))
        .bg(cx.theme().secondary)
        .text_size(fs(13.))
        .children(before)
        .child(label.into())
        .into_any_element()
}

/// "Moderator (50)".
fn role_label(role: &Role) -> String {
    format!("{} ({})", role.tag.name, role.level)
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::PowerTag;

    #[test]
    fn roles_are_listed_with_their_power() {
        let role = Role {
            level: 50,
            tag: PowerTag {
                name: "Moderator".to_owned(),
                color: None,
                icon: None,
            },
        };
        assert_eq!(role_label(&role), "Moderator (50)");
    }
}
