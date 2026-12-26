use diddy_core::{AddressChange, PublishedAddresses, RoomChange, RoomSetting, RoomSettings};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, FontWeight, SharedString, Window, div, px};

use super::RoomSettingsDialog;
use crate::components::{InputEvent, Spinner, TextInput, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, radius};
use crate::views::settings::kit::{self, Tone, button, disabled_button, fs};

/// What the section keeps between renders.
pub(super) struct AddressesState {
    /// The homeserver's addresses, asked for when the list is first opened.
    local: Local,
    expanded: bool,
    selected: Vec<String>,
    /// "Delete" was clicked once for the ticked addresses.
    confirm_delete: bool,
    input: Entity<TextInput>,
    /// Whether an address is being added or deleted.
    working: bool,
    /// Why the last address could not be added.
    add_error: Option<SharedString>,
}

enum Local {
    NotAsked,
    Loading,
    Loaded(Vec<String>),
    Failed(SharedString),
}

impl AddressesState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<RoomSettingsDialog>) -> Self {
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("name")
                .bare(true)
                .text_size(kit::field_size(cx))
        });
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.add_address(window, cx),
                InputEvent::Change => {
                    this.general.addresses.add_error = None;
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        Self {
            local: Local::NotAsked,
            expanded: false,
            selected: Vec::new(),
            confirm_delete: false,
            input,
            working: false,
            add_error: None,
        }
    }
}

impl RoomSettingsDialog {
    pub(super) fn addresses_section(
        &self,
        settings: &RoomSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let published = self.published_row(settings, cx);
        let local = self.local_row(settings, cx);
        kit::section(
            diddy_i18n::t!("Addresses"),
            vec![kit::card(cx, vec![published]), kit::card(cx, vec![local])],
        )
    }

    fn load_local_addresses(&mut self, cx: &mut Context<Self>) {
        // A list already shown stays up while it is read again.
        if !matches!(self.general.addresses.local, Local::Loaded(_)) {
            self.general.addresses.local = Local::Loading;
        }
        let request = self
            .state
            .read(cx)
            .core()
            .local_addresses(self.room_id.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                let addresses = &mut this.general.addresses;
                addresses.local = match result {
                    Ok(local) => {
                        addresses.selected.retain(|alias| local.contains(alias));
                        Local::Loaded(local)
                    }
                    Err(err) => Local::Failed(format!("{err:#}").into()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn toggle_local_addresses(&mut self, cx: &mut Context<Self>) {
        let addresses = &mut self.general.addresses;
        addresses.expanded = !addresses.expanded;
        if addresses.expanded && matches!(addresses.local, Local::NotAsked | Local::Failed(_)) {
            self.load_local_addresses(cx);
        }
        cx.notify();
    }

    fn add_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.general.addresses.input.read(cx).value().to_owned();
        if input.trim().is_empty() || self.general.addresses.working {
            return;
        }
        self.general.addresses.working = true;
        self.general.addresses.add_error = None;
        let request = self
            .state
            .read(cx)
            .core()
            .add_local_address(self.room_id.clone(), input);
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                this.general.addresses.working = false;
                match result {
                    Ok(()) => {
                        this.general
                            .addresses
                            .input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        this.load_local_addresses(cx);
                    }
                    Err(err) => {
                        this.general.addresses.add_error = Some(format!("{err:#}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn delete_addresses(&mut self, cx: &mut Context<Self>) {
        if self.general.addresses.working {
            return;
        }
        self.general.addresses.working = true;
        self.error = None;
        let request = self
            .state
            .read(cx)
            .core()
            .delete_local_addresses(self.general.addresses.selected.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.general.addresses.working = false;
                if let Err(err) = result {
                    this.error = Some(format!("{err:#}").into());
                }
                // Some may be gone even if one was refused.
                this.load_local_addresses(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn change_addresses(&mut self, change: AddressChange, cx: &mut Context<Self>) {
        self.change_then(
            RoomChange::Addresses(change),
            |this| this.general.addresses.selected.clear(),
            cx,
        );
    }

    fn published_row(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let published = &settings.addresses;
        let denial = settings.access.denial(RoomSetting::CanonicalAlias);
        let list = if published.all().is_empty() {
            v_flex()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(fs(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(diddy_i18n::t!("No Addresses")),
                )
                .child(
                    div()
                        .text_size(fs(12.))
                        .text_color(theme.muted_foreground)
                        .child(diddy_i18n::t!(
                            "To publish an address, it needs to be set as a local address first"
                        )),
                )
                .into_any_element()
        } else {
            let rows = published
                .all()
                .into_iter()
                .enumerate()
                .map(|(index, alias)| {
                    let is_main = published.main.as_deref() == Some(alias);
                    let action = denial.is_none().then(|| {
                        let label = main_label(is_main);
                        let target = (!is_main).then(|| alias.to_owned());
                        let id = ("room-address-main", index);
                        if self.busy.is_some() {
                            disabled_button(cx, id, label, Tone::Quiet)
                        } else {
                            button(
                                cx,
                                id,
                                label,
                                Tone::Secondary,
                                cx.listener(move |this, _, _, cx| {
                                    this.change_addresses(AddressChange::Main(target.clone()), cx);
                                }),
                            )
                        }
                    });
                    h_flex()
                        .gap(px(8.))
                        .min_h(px(28.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(fs(13.))
                                .when(is_main, |el| el.font_weight(FontWeight::BOLD))
                                .child(SharedString::from(alias.to_owned())),
                        )
                        .when(is_main, |el| el.child(badge(cx, diddy_i18n::t!("Main"))))
                        .child(div().flex_1())
                        .children(action)
                });
            v_flex()
                .gap(px(8.))
                .children(rows.collect::<Vec<_>>())
                .into_any_element()
        };
        let description = diddy_i18n::t!(
            "If access is Public, Published addresses will be used to join by anyone."
        );
        let description = match denial {
            Some(denial) => format!("{description} {denial}"),
            None => description.to_owned(),
        };
        kit::row_with(
            cx,
            diddy_i18n::t!("Published Addresses"),
            Some(description.into()),
            None,
            list,
        )
    }

    fn local_row(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> AnyElement {
        let expanded = self.general.addresses.expanded;
        let toggle = button(
            cx,
            "room-addresses-expand",
            if expanded {
                diddy_i18n::t!("Collapse")
            } else {
                diddy_i18n::t!("Expand")
            },
            Tone::Secondary,
            cx.listener(|this, _, _, cx| this.toggle_local_addresses(cx)),
        )
        .into_any_element();
        let title = diddy_i18n::t!("Local Addresses");
        let description = Some(
            diddy_i18n::t!("Set local address so users can join through your homeserver.").into(),
        );
        if !expanded {
            return kit::row(cx, title, description, Some(toggle));
        }
        let below = v_flex()
            .gap(px(12.))
            .child(self.local_list(settings, cx))
            .child(self.new_address(cx))
            .into_any_element();
        kit::row_with(cx, title, description, Some(toggle), below)
    }

    fn local_list(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let local = match &self.general.addresses.local {
            Local::NotAsked | Local::Loading => return Spinner::new().into_any_element(),
            Local::Failed(error) => {
                return h_flex()
                    .gap(px(8.))
                    .child(div().flex_1().child(kit::error_line(cx, error.clone())))
                    .child(button(
                        cx,
                        "room-addresses-retry",
                        diddy_i18n::t!("Retry"),
                        Tone::Secondary,
                        cx.listener(|this, _, _, cx| this.load_local_addresses(cx)),
                    ))
                    .into_any_element();
            }
            Local::Loaded(local) => local,
        };
        if local.is_empty() {
            return div()
                .text_size(fs(13.))
                .font_weight(FontWeight::MEDIUM)
                .child(diddy_i18n::t!("No Addresses"))
                .into_any_element();
        }
        let selected = &self.general.addresses.selected;
        let bar = (!selected.is_empty()).then(|| self.selection_bar(settings, cx));
        let rows = local.iter().enumerate().map(|(index, alias)| {
            let checked = selected.contains(alias);
            let target = alias.clone();
            let line = h_flex()
                .id(("room-local-address", index))
                .gap(px(8.))
                .min_h(px(28.))
                .rounded(radius::SMALL)
                .cursor_pointer();
            focus::control(line, &theme)
                .child(
                    h_flex()
                        .flex_none()
                        .size(px(16.))
                        .justify_center()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(if checked {
                            theme.primary
                        } else {
                            theme.muted_foreground
                        })
                        .when(checked, |el| {
                            el.bg(theme.primary)
                                .child(icon(Icon::Check, px(12.)).color(theme.primary_foreground))
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(fs(13.))
                        .child(SharedString::from(alias.clone())),
                )
                .when(settings.addresses.contains(alias), |el| {
                    el.child(badge(cx, diddy_i18n::t!("Published")))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    toggle_selected(&mut this.general.addresses.selected, &target);
                    this.general.addresses.confirm_delete = false;
                    cx.notify();
                }))
        });
        v_flex()
            .gap(px(8.))
            .children(bar)
            .children(rows.collect::<Vec<_>>())
            .into_any_element()
    }

    /// What can be done with the ticked addresses.
    fn selection_bar(&self, settings: &RoomSettings, cx: &mut Context<Self>) -> AnyElement {
        let selected = &self.general.addresses.selected;
        let count = selected.len();
        let idle = self.busy.is_none() && !self.general.addresses.working;
        let may_publish = settings
            .access
            .denial(RoomSetting::CanonicalAlias)
            .is_none();
        let publish = may_publish.then(|| {
            let (label, change) = bulk_change(selected, &settings.addresses);
            match change.filter(|_| idle) {
                Some(change) => button(
                    cx,
                    "room-addresses-publish",
                    label,
                    Tone::Primary,
                    cx.listener(move |this, _, _, cx| this.change_addresses(change.clone(), cx)),
                ),
                None => disabled_button(cx, "room-addresses-publish", label, Tone::Secondary),
            }
        });
        let (label, tone) = if self.general.addresses.confirm_delete {
            (diddy_i18n::t!("Really delete?"), Tone::Critical)
        } else {
            (diddy_i18n::t!("Delete"), Tone::CriticalSoft)
        };
        let delete = if idle {
            button(
                cx,
                "room-addresses-delete",
                label,
                tone,
                cx.listener(|this, _, _, cx| {
                    // The first click asks, the second deletes.
                    if std::mem::take(&mut this.general.addresses.confirm_delete) {
                        this.delete_addresses(cx);
                    } else {
                        this.general.addresses.confirm_delete = true;
                        cx.notify();
                    }
                }),
            )
        } else {
            disabled_button(cx, "room-addresses-delete", label, tone)
        };
        h_flex()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .text_size(fs(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(diddy_i18n::t!("{{count}} Selected", count = count)),
            )
            .children(publish)
            .child(delete)
            .into_any_element()
    }

    /// `# [name] :server  Save`
    fn new_address(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let server: SharedString = self
            .state
            .read(cx)
            .own_user_id()
            .and_then(|id| id.split_once(':'))
            .map(|(_, server)| format!(":{server}"))
            .unwrap_or_default()
            .into();
        let state = &self.general.addresses;
        let typed = !state.input.read(cx).value().trim().is_empty();
        let save = if typed && !state.working {
            button(
                cx,
                "room-address-add",
                diddy_i18n::t!("Save"),
                Tone::Primary,
                cx.listener(|this, _, window, cx| this.add_address(window, cx)),
            )
        } else {
            disabled_button(
                cx,
                "room-address-add",
                diddy_i18n::t!("Save"),
                Tone::Secondary,
            )
        };
        v_flex()
            .gap(px(6.))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(div().text_size(fs(13.)).text_color(muted).child("#"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(kit::field(cx, state.input.clone())),
                    )
                    .child(
                        div()
                            .max_w(px(260.))
                            .truncate()
                            .text_size(fs(13.))
                            .text_color(muted)
                            .child(server),
                    )
                    .child(save),
            )
            .children(
                state
                    .add_error
                    .clone()
                    .map(|error| kit::error_line(cx, error)),
            )
            .into_any_element()
    }
}

/// A small green tag after an address.
fn badge(cx: &gpui::App, label: &'static str) -> AnyElement {
    let theme = cx.theme();
    div()
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(6.))
        .bg(theme.success.opacity(0.18))
        .text_color(theme.success)
        .text_size(fs(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
        .into_any_element()
}

/// The button beside a published address.
fn main_label(is_main: bool) -> &'static str {
    if is_main {
        diddy_i18n::t!("Unset Main")
    } else {
        diddy_i18n::t!("Set Main")
    }
}

fn toggle_selected(selected: &mut Vec<String>, alias: &str) {
    match selected.iter().position(|other| other == alias) {
        Some(index) => {
            selected.remove(index);
        }
        None => selected.push(alias.to_owned()),
    }
}

/// What the button beside "N Selected" says and does: "Unpublish" as soon as
/// one of them is published, else "Publish". `None` if it would change
/// nothing, as with only the main address ticked.
fn bulk_change(
    selected: &[String],
    published: &PublishedAddresses,
) -> (&'static str, Option<AddressChange>) {
    let (label, change) = if selected.iter().any(|alias| published.contains(alias)) {
        (
            diddy_i18n::t!("Unpublish"),
            AddressChange::Unpublish(selected.to_vec()),
        )
    } else {
        (
            diddy_i18n::t!("Publish"),
            AddressChange::Publish(selected.to_vec()),
        )
    };
    let does_something = change.apply(published) != *published;
    (label, does_something.then_some(change))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(aliases: &[&str]) -> Vec<String> {
        aliases.iter().map(|alias| alias.to_string()).collect()
    }

    #[test]
    fn ticking_twice_unticks() {
        let mut selected = Vec::new();
        toggle_selected(&mut selected, "#a:x.org");
        toggle_selected(&mut selected, "#b:x.org");
        toggle_selected(&mut selected, "#a:x.org");
        assert_eq!(selected, list(&["#b:x.org"]));
    }

    #[test]
    fn the_selection_is_unpublished_once_any_of_it_is_published() {
        let published =
            PublishedAddresses::new(Some("#main:x.org".to_owned()), list(&["#a:x.org"]));
        let new = list(&["#b:x.org"]);
        assert_eq!(
            bulk_change(&new, &published),
            ("Publish", Some(AddressChange::Publish(new.clone())))
        );
        let mixed = list(&["#a:x.org", "#b:x.org"]);
        assert_eq!(
            bulk_change(&mixed, &published),
            ("Unpublish", Some(AddressChange::Unpublish(mixed.clone())))
        );
        // The main address has to be unset first.
        assert_eq!(
            bulk_change(&list(&["#main:x.org"]), &published),
            ("Unpublish", None)
        );
    }

    #[test]
    fn the_main_address_offers_to_stop_being_it() {
        assert_eq!(main_label(true), "Unset Main");
        assert_eq!(main_label(false), "Set Main");
    }
}
