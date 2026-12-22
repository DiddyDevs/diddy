//! The "Permissions" page: the room's founders, its power levels as named
//! roles with a form for a new one, the power everybody has by default, and
//! the level each action needs. Changed levels are held back until "Apply
//! Changes" in the bar below the page writes them in one go. The rules are
//! [`diddy_core::room_permissions`].

use diddy_core::{
    PendingPermissions, Permission, ROLE_COLORS, Role, RoomChange, RoomSetting, RoomSettings,
    check_new_role, permission_groups,
};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, FontWeight, SharedString, Window, div, px};

use super::RoomSettingsDialog;
use crate::components::{InputEvent, TextInput, h_flex, v_flex};
use crate::profile_model::parse_color;
use crate::theme::ActiveTheme as _;
use crate::views::settings::kit::{self, Tone, button, disabled_button, fs};

/// A row of the page with a level to pick.
#[derive(Clone, Copy)]
enum PickerRow {
    /// The level members have: any role, not a threshold.
    DefaultPower,
    /// The level something needs.
    Action(&'static str, Permission),
}

impl PickerRow {
    fn title(self) -> &'static str {
        match self {
            Self::DefaultPower => diddy_i18n::t!("Default Power"),
            Self::Action(name, _) => name,
        }
    }

    fn permission(self) -> Permission {
        match self {
            Self::DefaultPower => Permission::UsersDefault,
            Self::Action(_, permission) => permission,
        }
    }
}

/// What the page keeps between renders: the levels waiting to be applied and
/// the "New Power Level" form.
pub(super) struct PermissionsState {
    pub(super) pending: PendingPermissions,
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
            pending: PendingPermissions::default(),
            creating: false,
            name: input(diddy_i18n::t!("Bot"), window, cx),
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
        is_space: bool,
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
        let default_power = self.permission_row(
            settings,
            PickerRow::DefaultPower,
            "room-default-power".into(),
            window,
            cx,
        );
        // Said once, not on every row.
        let denial = settings
            .access
            .denial(RoomSetting::Permissions)
            .map(|denial| kit::hint(cx, denial.to_owned()));
        let mut sections: Vec<AnyElement> = denial.into_iter().chain(founders).collect();
        sections.push(kit::section(
            diddy_i18n::t!("Power Levels"),
            vec![kit::card(cx, roles)],
        ));
        sections.push(kit::section(
            diddy_i18n::t!("Users"),
            vec![kit::card(cx, vec![default_power])],
        ));
        for (group_index, group) in permission_groups(is_space).iter().enumerate() {
            let mut rows = Vec::new();
            for (index, item) in group.items.iter().enumerate() {
                let id = format!("room-permission-{group_index}-{index}");
                let row = PickerRow::Action(diddy_i18n::text(item.name), item.permission);
                rows.push(self.permission_row(settings, row, id.into(), window, cx));
            }
            sections.push(kit::section(
                diddy_i18n::text(group.name),
                vec![kit::card(cx, rows)],
            ));
        }
        // The pickers open downwards, so the last rows need room below to
        // scroll their menus into the window.
        let room = menu_height(settings.roles.assignable().len());
        sections.push(div().h(px(room)).into_any_element());
        sections
    }

    fn apply_permissions(&mut self, cx: &mut Context<Self>) {
        let changes = self.permissions.pending.changes();
        let sent = changes.clone();
        self.change_then(
            RoomChange::Permissions(changes),
            move |this| {
                // Sync brings them too, a moment later.
                if let Some(settings) = &mut this.settings {
                    settings.roles.apply(&sent);
                }
                this.permissions.pending.clear();
            },
            cx,
        );
    }

    /// "Unsaved permission changes. Apply when ready.", while there are any.
    pub(super) fn apply_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.permissions.pending.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let reset = if self.busy.is_some() {
            disabled_button(
                cx,
                "room-permissions-reset",
                diddy_i18n::t!("Reset"),
                Tone::Secondary,
            )
        } else {
            button(
                cx,
                "room-permissions-reset",
                diddy_i18n::t!("Reset"),
                Tone::Secondary,
                cx.listener(|this, _, _, cx| {
                    this.permissions.pending.clear();
                    this.error = None;
                    cx.notify();
                }),
            )
        };
        let apply = if self.busy.is_some() {
            let label = if self.busy == Some(RoomSetting::Permissions) {
                diddy_i18n::t!("Applying…")
            } else {
                diddy_i18n::t!("Apply Changes")
            };
            disabled_button(cx, "room-permissions-apply", label, Tone::Primary)
        } else {
            button(
                cx,
                "room-permissions-apply",
                diddy_i18n::t!("Apply Changes"),
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.apply_permissions(cx)),
            )
        };
        let bar = h_flex()
            .w(px(kit::COLUMN_WIDTH))
            .max_w_full()
            .px(px(16.))
            .py(px(10.))
            .gap(px(8.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.success.opacity(0.5))
            .bg(theme.success.opacity(0.12))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(fs(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(diddy_i18n::t!(
                        "Unsaved permission changes. Apply when ready."
                    )),
            )
            .child(reset)
            .child(apply);
        Some(
            h_flex()
                .flex_none()
                .justify_center()
                .px(px(24.))
                .py(px(12.))
                .border_t_1()
                .border_color(theme.border)
                .child(bar)
                .into_any_element(),
        )
    }

    /// A row with the picker of the level a permission needs.
    fn permission_row(
        &self,
        settings: &RoomSettings,
        row: PickerRow,
        id: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let permission = row.permission();
        let roles = &settings.roles;
        let current = roles.level(permission);
        let value = self.permissions.pending.get(permission).unwrap_or(current);
        let may_edit = settings.access.denial(RoomSetting::Permissions).is_none();
        // Why this one cannot be changed, if the others can.
        let locked = roles.locked(current).filter(|_| may_edit);
        let label = |level: i64| match row {
            PickerRow::DefaultPower => {
                let name = roles.tag(level).label();
                format!("{name} ({level})")
            }
            PickerRow::Action(..) => roles.threshold_label(level),
        };
        let control = if !may_edit || locked.is_some() || self.busy.is_some() {
            disabled_button(cx, id, label(value), Tone::Secondary).into_any_element()
        } else {
            let levels: Vec<i64> = roles.assignable().iter().map(|role| role.level).collect();
            let labels: Vec<SharedString> =
                levels.iter().map(|level| label(*level).into()).collect();
            let selected = levels.iter().position(|level| *level == value).unwrap_or(0);
            let view = cx.weak_entity();
            kit::select(cx, window, id, &labels, selected, move |index, _, cx| {
                let level = levels[index];
                view.update(cx, |this, cx| {
                    this.permissions.pending.set(permission, level, current);
                    cx.notify();
                })
                .ok();
            })
        };
        // A frame marks what is not applied yet.
        let control = div()
            .rounded(px(8.))
            .border_2()
            .border_color(if value != current {
                cx.theme().success
            } else {
                gpui::transparent_black()
            })
            .child(control)
            .into_any_element();
        let description = match row {
            PickerRow::DefaultPower => {
                let base = diddy_i18n::t!("Default power level for all users.").to_owned();
                Some(match locked {
                    Some(locked) => format!("{base} {locked}"),
                    None => base,
                })
            }
            PickerRow::Action(..) => locked,
        };
        kit::row(
            cx,
            row.title(),
            description.map(SharedString::from),
            Some(control),
        )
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
        let title = diddy_i18n::t!("New Power Level");
        let description = diddy_i18n::t!("Create a new power level.");
        let denial = settings.access.denial(RoomSetting::Roles);
        if let Some(denial) = denial {
            let create = disabled_button(
                cx,
                "room-role-create",
                diddy_i18n::t!("Create"),
                Tone::Secondary,
            );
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
                diddy_i18n::t!("Create"),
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
            disabled_button(
                cx,
                "room-role-save",
                diddy_i18n::t!("Saving…"),
                Tone::Primary,
            )
        } else {
            button(
                cx,
                "room-role-save",
                diddy_i18n::t!("Save"),
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.save_role(cx)),
            )
        };
        let cancel = button(
            cx,
            "room-role-cancel",
            diddy_i18n::t!("Cancel"),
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
                        labelled(diddy_i18n::t!("Name"), kit::field(cx, state.name.clone()))
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        labelled(diddy_i18n::t!("Power"), kit::field(cx, state.power.clone()))
                            .w(px(110.))
                            .flex_none(),
                    ),
            )
            .child(labelled(
                diddy_i18n::t!("Color"),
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
}

fn founders_row(founders: &[String], cx: &gpui::App) -> AnyElement {
    let chips = founders
        .iter()
        .map(|founder| chip(cx, None, founder.clone()));
    kit::row_with(
        cx,
        diddy_i18n::t!("Founders"),
        Some(diddy_i18n::t!("Founding members have full room permissions.").into()),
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
        diddy_i18n::t!("Roles"),
        Some(diddy_i18n::t!("Configured power levels for this room.").into()),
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

/// How far a picker's menu reaches below its button: 35 px per option, up to
/// the height `kit::select` caps it at.
fn menu_height(options: usize) -> f32 {
    (options as f32 * 35. + 8.).min(320.)
}

/// "Moderator (50)".
fn role_label(role: &Role) -> String {
    format!("{} ({})", role.tag.label(), role.level)
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::PowerTag;

    #[test]
    fn there_is_room_for_the_whole_menu_below_the_last_row() {
        assert_eq!(menu_height(3), 113.);
        assert!(menu_height(5) > menu_height(4));
        // A menu with many roles stops growing.
        assert_eq!(menu_height(40), 320.);
    }

    #[test]
    fn roles_are_listed_with_their_power() {
        let role = Role {
            level: 50,
            tag: PowerTag {
                name: "Moderator".to_owned(),
                color: None,
                icon: None,
                built_in: None,
            },
        };
        assert_eq!(role_label(&role), "Moderator (50)");
    }
}
