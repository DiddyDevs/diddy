//! The "Permissions" page: the room's founders, its power levels as named
//! roles with a form for a new one and for changing one, the power everybody has by default, and
//! the level each action needs. Changed levels are held back until "Apply
//! Changes" in the bar below the page writes them in one go. The rules are
//! [`diddy_core::room_permissions`].

use diddy_core::{
    PendingPermissions, Permission, PowerTag, ROLE_COLORS, Role, RoleRemoval, RoomChange,
    RoomRoles, RoomSetting, RoomSettings, check_edited_role, check_new_role, permission_groups,
};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, FontWeight, SharedString, Task, Window, div, px};

use super::RoomSettingsDialog;
use crate::components::{InputEvent, TextInput, focus, h_flex, v_flex};
use crate::native::FieldKind;
use crate::profile_model::parse_color;
use crate::theme::{ActiveTheme as _, radius};
use crate::views::message_actions::ReactionPicker;
use crate::views::settings::kit::{self, Tone, button, disabled_button, fs};
use crate::views::timeline::sender::role_icon;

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

/// What the form for a role is open for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RoleForm {
    New,
    /// Changing the role of this level.
    Edit(i64),
}

/// What the page keeps between renders: the levels waiting to be applied and
/// the form for a role.
pub(super) struct PermissionsState {
    pub(super) pending: PendingPermissions,
    form: Option<RoleForm>,
    /// The role when the form opened to change it.
    before: PowerTag,
    name: Entity<TextInput>,
    power: Entity<TextInput>,
    color: Option<String>,
    icon: Option<String>,
    /// Open to choose [`Self::icon`].
    icon_picker: Option<ReactionPicker>,
    /// A picture chosen to be [`Self::icon`]. Dropped when the form opens for
    /// another role, which must not get it.
    icon_file: Option<Task<()>>,
    /// Whether that picture is on its way to the server.
    icon_uploading: bool,
    /// Why what was typed cannot be saved.
    form_error: Option<SharedString>,
}

impl PermissionsState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<RoomSettingsDialog>) -> Self {
        Self {
            pending: PendingPermissions::default(),
            form: None,
            before: PowerTag::default(),
            name: input(diddy_i18n::t!("Bot"), window, cx),
            power: input("75", window, cx),
            color: None,
            icon: None,
            icon_picker: None,
            icon_file: None,
            icon_uploading: false,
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
            .kind(FieldKind::Name)
            .placeholder(placeholder)
            .bare(true)
            .text_size(kit::field_size(cx))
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
        let mut roles = vec![self.roles_row(settings, cx)];
        roles.extend(self.edit_role_row(settings, cx));
        roles.push(self.new_role_row(settings, cx));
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
                "room-permissions-reset",
                diddy_i18n::t!("Reset"),
                Tone::Secondary,
            )
        } else {
            button(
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
        let phone = crate::state::on_phone(cx);
        let apply_label = if phone {
            diddy_i18n::t!("Save")
        } else {
            diddy_i18n::t!("Apply Changes")
        };
        let apply = if self.busy.is_some() {
            let label = if self.busy == Some(RoomSetting::Permissions) {
                diddy_i18n::t!("Applying…")
            } else {
                apply_label
            };
            disabled_button("room-permissions-apply", label, Tone::Primary)
        } else {
            button(
                "room-permissions-apply",
                apply_label,
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.apply_permissions(cx)),
            )
        };
        if phone {
            return Some(
                h_flex()
                    .flex_none()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(16.))
                    .py(px(8.))
                    .child(reset)
                    .child(apply)
                    .into_any_element(),
            );
        }
        let bar = h_flex()
            .flex_wrap()
            .px(px(16.))
            .py(px(10.))
            .gap(px(8.))
            .rounded(radius::ROW)
            .border_1()
            .border_color(theme.primary.opacity(0.5))
            .bg(theme.primary.opacity(0.12))
            .child(
                div()
                    .flex_1()
                    .min_w(fs(200.))
                    .text_size(fs(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(diddy_i18n::t!(
                        "Unsaved permission changes. Apply when ready."
                    )),
            )
            .child(reset)
            .child(apply);
        Some(
            div()
                .flex_none()
                .py(px(12.))
                .border_t_1()
                .border_color(theme.border)
                .child(kit::centered(v_flex().child(bar)))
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
            disabled_button(id, label(value), Tone::Secondary).into_any_element()
        } else {
            let levels: Vec<i64> = roles.assignable().iter().map(|role| role.level).collect();
            let labels: Vec<SharedString> =
                levels.iter().map(|level| label(*level).into()).collect();
            let selected = levels.iter().position(|level| *level == value).unwrap_or(0);
            let view = cx.weak_entity();
            let title = row.title();
            kit::select(
                cx,
                window,
                id,
                title,
                &labels,
                selected,
                move |index, _, cx| {
                    let level = levels[index];
                    view.update(cx, |this, cx| {
                        this.permissions.pending.set(permission, level, current);
                        cx.notify();
                    })
                    .ok();
                },
            )
        };
        // A frame marks what is not applied yet.
        let control = div()
            .rounded(radius::CONTROL)
            .border_2()
            .border_color(if value != current {
                cx.theme().primary
            } else {
                gpui::transparent_black()
            })
            .child(control)
            .into_any_element();
        let description = match row {
            PickerRow::DefaultPower => {
                let base =
                    diddy_i18n::t!("Everyone has this level unless given another one.").to_owned();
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

    fn open_role_form(&mut self, form: RoleForm, window: &mut Window, cx: &mut Context<Self>) {
        let tag = match (form, &self.settings) {
            (RoleForm::Edit(level), Some(settings)) => Some(settings.roles.tag(level)),
            _ => None,
        };
        let state = &mut self.permissions;
        state.form = Some(form);
        state.before = tag.clone().unwrap_or_default();
        state.form_error = None;
        let name = tag.as_ref().map(|tag| tag.label()).unwrap_or_default();
        (state.color, state.icon) = tag.map(|tag| (tag.color, tag.icon)).unwrap_or_default();
        state.icon_picker = None;
        state.icon_file = None;
        state.icon_uploading = false;
        for (input, value) in [(&state.name, name), (&state.power, String::new())] {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        cx.notify();
    }

    /// Emoji and the custom ones of the room, to be the icon of the role.
    fn choose_role_icon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let core = self.state.read(cx).core().clone();
        let picker = ReactionPicker::open(
            String::new(),
            &core,
            self.room_id.clone(),
            window,
            cx,
            |this: &mut Self, _, picked, _, window, cx| {
                if let Some(emoji) = picked {
                    this.permissions.icon = Some(emoji.reaction().0);
                    // Instead of a picture that is still on its way.
                    this.permissions.icon_file = None;
                    this.permissions.icon_uploading = false;
                }
                this.permissions.icon_picker = None;
                this.focus.focus(window, cx);
                cx.notify();
            },
        );
        self.permissions.icon_picker = Some(picker.single(cx));
        cx.notify();
    }

    /// A picture from a file, to be the icon of the role.
    fn upload_role_icon(&mut self, cx: &mut Context<Self>) {
        let picked = crate::choose_picture(cx);
        self.permissions.icon_file = Some(cx.spawn(async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(err)) => {
                    let error = diddy_i18n::t!(
                        "Could not open the file dialog: {{error}}",
                        error = format!("{err:#}")
                    );
                    this.update(cx, |this, cx| this.role_icon_failed(error, cx))
                        .ok();
                    return;
                }
                _ => None,
            };
            let Some(path) = path else { return };
            let Ok(upload) = this.update(cx, |this, cx| {
                this.permissions.icon_uploading = true;
                this.permissions.form_error = None;
                cx.notify();
                this.state.read(cx).core().upload_role_icon(path)
            }) else {
                return;
            };
            let uploaded = upload.await;
            this.update(cx, |this, cx| match uploaded {
                Ok(uri) => {
                    this.permissions.icon_uploading = false;
                    this.permissions.icon = Some(uri);
                    cx.notify();
                }
                Err(err) => this.role_icon_failed(format!("{err:#}"), cx),
            })
            .ok();
        }));
    }

    fn role_icon_failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.permissions.icon_uploading = false;
        self.permissions.form_error = Some(error.into());
        cx.notify();
    }

    /// Whether the names of roles can be changed right now.
    fn may_change_roles(&self) -> bool {
        self.busy.is_none()
            && self
                .settings
                .as_ref()
                .is_some_and(|settings| settings.access.denial(RoomSetting::Roles).is_none())
    }

    fn save_role(&mut self, cx: &mut Context<Self>) {
        let (Some(settings), Some(open), true) = (
            &self.settings,
            self.permissions.form,
            self.may_change_roles(),
        ) else {
            return;
        };
        let form = &self.permissions;
        let (name, color) = (form.name.read(cx).value(), form.color.as_deref());
        let icon = form.icon.as_deref();
        let checked = match open {
            RoleForm::New => {
                let power = form.power.read(cx).value();
                check_new_role(&settings.roles, name, power, color, icon)
            }
            RoleForm::Edit(level) => {
                check_edited_role(&settings.roles, level, &form.before, name, color, icon)
            }
        };
        match checked {
            Ok(role) => self.change_role(RoomChange::SaveRole(role), cx),
            Err(error) => {
                self.permissions.form_error = Some(error.into());
                cx.notify();
            }
        }
    }

    fn change_role(&mut self, change: RoomChange, cx: &mut Context<Self>) {
        self.change_then(change, |this| this.permissions.form = None, cx);
    }

    /// The roles; one of them opens the form to change it.
    fn roles_row(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let may_change = settings.access.denial(RoomSetting::Roles).is_none();
        let open = self.permissions.form;
        let view = cx.entity_id();
        let mut any = false;
        let mut chips = Vec::new();
        for role in &settings.roles.roles {
            let level = role.level;
            let label = role_label(role);
            let dot = dot(role.tag.color.as_deref(), px(10.), cx);
            let icon = (role.tag.icon.as_deref()).map(|key| role_icon(key, Some(view), cx));
            if !may_change || !settings.roles.may_edit(level) {
                chips.push(chip(cx, Some(dot), label).children(icon).into_any_element());
                continue;
            }
            any = true;
            let form = RoleForm::Edit(level);
            let selected = open == Some(form);
            let chip = chip(cx, Some(dot), label.clone())
                .children(icon)
                .id(SharedString::from(format!("room-role-{level}")))
                .border_1()
                .border_color(if selected {
                    theme.primary
                } else {
                    theme.border
                })
                .cursor_pointer()
                .hover(|chip| chip.bg(theme.secondary_hover));
            chips.push(
                focus::control(chip, &theme)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if selected {
                            this.permissions.form = None;
                            cx.notify();
                        } else {
                            this.open_role_form(form, window, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        let mut description = diddy_i18n::t!("Configured power levels for this room.").to_owned();
        if any {
            description = format!(
                "{description} {}",
                diddy_i18n::t!("Choose one to change it.")
            );
        }
        kit::row_with(
            cx,
            diddy_i18n::t!("Roles"),
            Some(description.into()),
            None,
            h_flex()
                .flex_wrap()
                .gap(px(8.))
                .children(chips)
                .into_any_element(),
        )
    }

    fn edit_role_row(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(RoleForm::Edit(level)) = self.permissions.form else {
            return None;
        };
        // The right to do so can go while the form is open.
        if settings.access.denial(RoomSetting::Roles).is_some() || !settings.roles.may_edit(level) {
            return None;
        }
        let title = diddy_i18n::t!("Change {{role}}", role = settings.roles.tag(level).label());
        let description = removal_hint(&settings.roles, level);
        let form = self.role_form(settings.roles.removal(level), cx);
        Some(kit::row_with(
            cx,
            title,
            description.map(SharedString::from),
            None,
            form,
        ))
    }

    fn new_role_row(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> AnyElement {
        let title = diddy_i18n::t!("New Power Level");
        let description = diddy_i18n::t!("Add a role with its own level.");
        let denial = settings.access.denial(RoomSetting::Roles);
        if let Some(denial) = denial {
            let create = disabled_button(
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
        if self.permissions.form != Some(RoleForm::New) {
            let create = button(
                "room-role-create",
                diddy_i18n::t!("Create"),
                Tone::Secondary,
                cx.listener(|this, _, window, cx| this.open_role_form(RoleForm::New, window, cx)),
            );
            return kit::row(
                cx,
                title,
                Some(description.into()),
                Some(create.into_any_element()),
            );
        }
        let form = self.role_form(None, cx);
        kit::row_with(cx, title, Some(description.into()), None, form)
    }

    /// The fields of a role and what can be done with them.
    fn role_form(&self, removal: Option<RoleRemoval>, cx: &mut Context<Self>) -> AnyElement {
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
        let colors = colors_to_offer(state.color.as_deref());
        let swatches = colors.into_iter().enumerate().map(|(index, color)| {
            let selected = state.color.as_ref() == Some(&color);
            let swatch = div()
                .id(("room-role-color", index))
                .size(px(28.))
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
                .cursor_pointer();
            focus::control(swatch, &theme)
                .child(dot(Some(&color), px(18.), cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // Clicking the chosen colour again leaves the role without.
                    this.permissions.color = (!selected).then(|| color.clone());
                    cx.notify();
                }))
        });
        let swatches: Vec<_> = swatches.collect();
        let icon = h_flex()
            .gap(px(8.))
            .children((state.icon.as_deref()).map(|key| role_icon(key, Some(cx.entity_id()), cx)))
            .child(button(
                "room-role-icon",
                diddy_i18n::t!("Choose"),
                Tone::Secondary,
                cx.listener(|this, _, window, cx| this.choose_role_icon(window, cx)),
            ))
            .child(if state.icon_uploading {
                disabled_button(
                    "room-role-icon-file",
                    diddy_i18n::t!("Uploading…"),
                    Tone::Secondary,
                )
            } else {
                button(
                    "room-role-icon-file",
                    diddy_i18n::t!("Upload"),
                    Tone::Secondary,
                    cx.listener(|this, _, _, cx| this.upload_role_icon(cx)),
                )
            })
            .children(state.icon.is_some().then(|| {
                button(
                    "room-role-no-icon",
                    diddy_i18n::t!("Remove"),
                    Tone::Quiet,
                    cx.listener(|this, _, _, cx| {
                        this.permissions.icon = None;
                        cx.notify();
                    }),
                )
            }));
        let picker = state.icon_picker.as_ref().map(|picker| {
            let this = cx.weak_entity();
            let close = move |_: &mut Window, cx: &mut gpui::App| {
                this.update(cx, |this, cx| {
                    this.permissions.icon_picker = None;
                    cx.notify();
                })
                .ok();
            };
            picker.render(close, cx)
        });
        let save = if self.busy.is_some() {
            disabled_button("room-role-save", diddy_i18n::t!("Saving…"), Tone::Primary)
        } else if state.icon_uploading {
            // Saved now, the role would not get the picture.
            disabled_button("room-role-save", diddy_i18n::t!("Save"), Tone::Primary)
        } else {
            button(
                "room-role-save",
                diddy_i18n::t!("Save"),
                Tone::Primary,
                cx.listener(|this, _, _, cx| this.save_role(cx)),
            )
        };
        let cancel = button(
            "room-role-cancel",
            diddy_i18n::t!("Cancel"),
            Tone::Quiet,
            cx.listener(|this, _, _, cx| {
                this.permissions.form = None;
                cx.notify();
            }),
        );
        // A role keeps its level.
        let power = (state.form == Some(RoleForm::New)).then(|| {
            labelled(diddy_i18n::t!("Power"), kit::field(cx, state.power.clone()))
                .w(px(110.))
                .flex_none()
        });
        let remove = match (state.form, removal) {
            (Some(RoleForm::Edit(level)), Some(removal)) => {
                let (label, usable) = match removal {
                    RoleRemoval::Reset => (diddy_i18n::t!("Reset"), true),
                    RoleRemoval::Remove => (diddy_i18n::t!("Remove"), true),
                    RoleRemoval::InUse => (diddy_i18n::t!("Remove"), false),
                };
                let id = "room-role-remove";
                Some(if usable && self.busy.is_none() {
                    button(
                        id,
                        label,
                        Tone::CriticalSoft,
                        cx.listener(move |this, _, _, cx| {
                            this.change_role(RoomChange::RemoveRole(level), cx)
                        }),
                    )
                } else {
                    disabled_button(id, label, Tone::CriticalSoft)
                })
            }
            _ => None,
        };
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
                    .children(power),
            )
            .child(labelled(
                diddy_i18n::t!("Color"),
                h_flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(swatches)
                    .into_any_element(),
            ))
            .child(labelled(diddy_i18n::t!("Icon"), icon.into_any_element()))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(save)
                    .child(cancel)
                    .child(div().flex_1())
                    .children(remove),
            )
            .children(
                state
                    .form_error
                    .clone()
                    .map(|error| kit::error_line(cx, error)),
            )
            .children(picker)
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

/// The colours of the form: those of the usual roles, and the one the role
/// got elsewhere.
fn colors_to_offer(current: Option<&str>) -> Vec<String> {
    let other = current.filter(|color| !ROLE_COLORS.contains(color));
    ROLE_COLORS
        .into_iter()
        .chain(other)
        .map(str::to_owned)
        .collect()
}

/// What to know before a role's name is taken away.
fn removal_hint(roles: &RoomRoles, level: i64) -> Option<String> {
    Some(match roles.removal(level)? {
        RoleRemoval::Reset => diddy_i18n::t!(
            "Reset gives the role its usual name and color back and takes its icon away."
        )
        .to_owned(),
        RoleRemoval::InUse => diddy_i18n::t!(
            "Somebody has power {{level}}, or a permission needs it. The role can be removed once nothing uses it.",
            level = level
        ),
        RoleRemoval::Remove => return None,
    })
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

fn chip(cx: &gpui::App, before: Option<AnyElement>, label: impl Into<SharedString>) -> gpui::Div {
    h_flex()
        .max_w_full()
        .min_h(fs(28.))
        .px(px(10.))
        .gap(px(6.))
        .rounded(radius::SMALL)
        .bg(cx.theme().secondary)
        .text_size(fs(13.))
        .children(before)
        .child(div().min_w_0().child(label.into()))
}

/// "Moderator (50)".
fn role_label(role: &Role) -> String {
    format!("{} ({})", role.tag.label(), role.level)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn a_color_from_elsewhere_can_be_kept() {
        assert_eq!(colors_to_offer(None), ROLE_COLORS);
        assert_eq!(colors_to_offer(ROLE_COLORS.last().copied()), ROLE_COLORS);
        let other = colors_to_offer(Some("#123456"));
        assert_eq!(other.len(), ROLE_COLORS.len() + 1);
        assert_eq!(other.last().unwrap(), "#123456");
    }
}
