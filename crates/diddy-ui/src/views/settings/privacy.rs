//! Settings → Privacy (#688): where Diddy keeps what, who sees what and when
//! it contacts other services, with the current values and a button to the
//! page that has the control.

use diddy_core::UpdateChannel;
use diddy_core::profile::sharing::{Audience, ProfileSharing};
use diddy_core::settings::Settings;
use diddy_core::settings_sync::is_synced;
use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, SharedString, Window, div, px};

use super::cells::{Cell, Cells, End};
use super::kit::{Tone, button, card, error_line, fs, hint, row_with, section, segmented};
use super::layout::{Screen, Setting};
use super::rows::Row;
use super::{Page, SettingsView};
use crate::components::v_flex;
use crate::profile_sharing_model::{self, AUDIENCES};
use crate::settings as prefs;
use crate::theme::ActiveTheme as _;
use crate::views::proxy::{OpenProxy, proxy_note};

/// One choice that touches privacy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: &'static str,
    pub title: &'static str,
    /// What is set now.
    pub value: String,
    /// Where the choice is kept, and whether other devices follow it.
    pub scope: &'static str,
    /// Who sees or receives something, and when.
    pub detail: &'static str,
    /// The page with the control.
    pub page: Page,
}

/// The groups of the overview: who or what gets to see a choice's effect.
pub const GROUPS: [(&str, &[&str]); 3] = [
    (
        diddy_i18n::t_mark!("What others see"),
        &[
            "privacy-activity",
            "privacy-profile",
            "privacy-message-keys",
            "privacy-call-keys",
        ],
    ),
    (
        diddy_i18n::t_mark!("What contacts other services"),
        &["privacy-link-previews", "privacy-sounds", "privacy-updates"],
    ),
    (
        diddy_i18n::t_mark!("What stays on this device"),
        &[
            "privacy-notifications",
            "privacy-diagnostics",
            "privacy-local-data",
        ],
    ),
];

/// Where a setting lives: the keys that are shared between devices follow the
/// account when "Sync settings between devices" is on.
fn scope_of(settings: &Settings, key: &str) -> &'static str {
    if !is_synced(key) {
        diddy_i18n::t!("Kept on this device only.")
    } else if settings.sync_settings {
        diddy_i18n::t!("Shared with your other devices.")
    } else {
        diddy_i18n::t!("Kept on this device (settings sync is off).")
    }
}

/// What the link preview switches say together.
pub fn link_preview_value(url_preview: bool, in_encrypted_rooms: bool) -> String {
    match (url_preview, in_encrypted_rooms) {
        (false, false) => diddy_i18n::t!("Off").to_owned(),
        (false, true) => diddy_i18n::t!("Only in encrypted rooms").to_owned(),
        (true, true) => diddy_i18n::t!("On, also in encrypted rooms").to_owned(),
        (true, false) => diddy_i18n::t!("On, not in encrypted rooms").to_owned(),
    }
}

/// What the typing and read receipt switches say together.
pub fn activity_value(send_typing: bool, send_read_receipts: bool) -> String {
    let typing = if send_typing {
        diddy_i18n::t!("sent")
    } else {
        diddy_i18n::t!("not sent")
    };
    let receipts = if send_read_receipts {
        diddy_i18n::t!("public")
    } else {
        diddy_i18n::t!("private")
    };
    diddy_i18n::t!(
        "Typing status: {{typing}} · Read receipts: {{receipts}}",
        typing = typing,
        receipts = receipts
    )
}

/// What the update switches say together.
pub fn update_value(check: bool, channel: UpdateChannel) -> String {
    match (check, channel) {
        (false, _) => diddy_i18n::t!("Off").to_owned(),
        (true, UpdateChannel::Stable) => diddy_i18n::t!("On, stable releases").to_owned(),
        (true, UpdateChannel::Nightly) => diddy_i18n::t!("On, including nightly builds").to_owned(),
    }
}

/// What the soundboard download switch says.
pub fn sound_download_value(automatic: bool) -> String {
    if automatic {
        diddy_i18n::t!("Synced sounds are downloaded automatically").to_owned()
    } else {
        diddy_i18n::t!("Only when you ask").to_owned()
    }
}

/// Which devices get our call media keys.
pub fn call_keys_value(verified_only: bool) -> String {
    if verified_only {
        diddy_i18n::t!("Only verified devices").to_owned()
    } else {
        diddy_i18n::t!("Every device of the people in the call").to_owned()
    }
}

/// Who can read our messages: `in_force` is what the running client does.
pub fn message_keys_value(in_force: bool, pending: bool) -> String {
    let value = if in_force {
        diddy_i18n::t!("Only verified devices")
    } else {
        diddy_i18n::t!("Every device of the people in the room")
    };
    if pending {
        diddy_i18n::t!("{{value}} (changes after a restart)", value = value)
    } else {
        value.to_owned()
    }
}

/// The overview for `settings`. `messages_verified` is the value of "Only
/// verified devices" for messages that the running client has.
pub fn items(
    settings: &Settings,
    messages_verified: bool,
    pending: bool,
    sharing: Option<ProfileSharing>,
) -> Vec<Item> {
    vec![
        Item {
            id: "privacy-link-previews",
            title: diddy_i18n::t!("Link previews"),
            value: link_preview_value(
                settings.embeds.any() && settings.url_preview,
                settings.embeds.any() && settings.url_preview_encrypted,
            ),
            scope: scope_of(settings, "embeds"),
            detail: diddy_i18n::t!(
                "Only services selected on this device can load previews. They see your IP address and the link or post ID."
            ),
            page: Page::Chat,
        },
        Item {
            id: "privacy-activity",
            title: diddy_i18n::t!("Typing & read receipts"),
            value: activity_value(
                settings.send_typing_notifications,
                settings.send_read_receipts,
            ),
            scope: scope_of(settings, "send_read_receipts"),
            detail: diddy_i18n::t!(
                "Typing status and public read receipts go to your homeserver and are shown to the other people in the room. A private receipt only marks your own place."
            ),
            page: Page::Chat,
        },
        Item {
            id: "privacy-notifications",
            title: diddy_i18n::t!("Notification content"),
            value: format!(
                "{}{}",
                settings.notification_content.label(),
                if settings.show_notifications {
                    ""
                } else {
                    diddy_i18n::t!(" (desktop notifications are off)")
                }
            ),
            scope: scope_of(settings, "notification_content"),
            detail: diddy_i18n::t!(
                "What system and in-app notifications show. The lock screen and the notification centre belong to this device."
            ),
            page: Page::Notifications,
        },
        Item {
            id: "privacy-message-keys",
            title: diddy_i18n::t!("Message encryption"),
            value: message_keys_value(messages_verified, pending),
            scope: scope_of(settings, "message_verified_devices_only"),
            detail: diddy_i18n::t!(
                "Who gets the keys to your messages in encrypted rooms, and whose messages Diddy shows. \"Only verified devices\" leaves out devices their owner has not verified."
            ),
            page: Page::Chat,
        },
        Item {
            id: "privacy-call-keys",
            title: diddy_i18n::t!("Call encryption keys"),
            value: call_keys_value(settings.call_verified_devices_only || messages_verified),
            scope: scope_of(settings, "call_verified_devices_only"),
            detail: diddy_i18n::t!(
                "In an encrypted room, calls are end-to-end encrypted: each device in the call sends its key to the others, encrypted for each device, and the call server only passes on what it cannot read. By default the people in the call get your key on all their devices and you take theirs, verified or not, as in Element; \"Only verified devices\" limits that to devices their owner verified."
            ),
            page: Page::Calls,
        },
        Item {
            id: "privacy-sounds",
            title: diddy_i18n::t!("Soundboard downloads"),
            value: sound_download_value(settings.soundboard_auto_download),
            scope: scope_of(settings, "soundboard_auto_download"),
            detail: diddy_i18n::t!(
                "Your list of MyInstants sounds is saved to your account. A missing sound is downloaded from MyInstants, an outside service that sees this device's network address."
            ),
            page: Page::Calls,
        },
        Item {
            id: "privacy-updates",
            title: diddy_i18n::t!("Update checks"),
            value: update_value(settings.check_updates_at_start, settings.update_channel),
            scope: scope_of(settings, "check_updates_at_start"),
            detail: diddy_i18n::t!(
                "Diddy asks GitHub for new releases about once an hour. GitHub sees your IP address; nothing of your Matrix account is sent."
            ),
            page: Page::About,
        },
        Item {
            id: "privacy-diagnostics",
            title: diddy_i18n::t!("Diagnostics"),
            value: diddy_i18n::t!("Logs stay on this device").to_owned(),
            scope: diddy_i18n::t!("Kept on this device only."),
            detail: diddy_i18n::t!(
                "Nothing is sent. \"Save diagnostic report…\" writes a copy of the logs with user and room IDs, server names and web addresses replaced."
            ),
            page: Page::About,
        },
        Item {
            id: "privacy-local-data",
            title: diddy_i18n::t!("Local data"),
            value: diddy_i18n::t!("Cached data per account, one playback cache for all").to_owned(),
            scope: diddy_i18n::t!("Kept on this device only."),
            detail: diddy_i18n::t!(
                "Each account's cache can be cleared without signing out. The playback cache is shared by all accounts on this device. Signing out removes an account's local data."
            ),
            page: Page::About,
        },
        Item {
            id: "privacy-profile",
            title: diddy_i18n::t!("Who can see your Diddy profile"),
            value: profile_sharing_model::value(sharing).to_owned(),
            scope: diddy_i18n::t!("Kept on your account."),
            detail: diddy_i18n::t!(
                "Your profile card, name colour, status and badges. Contacts are the people you have a direct chat with. Your display name and picture are part of your Matrix account and always public. After a change, other servers may show the old version for a while."
            ),
            page: Page::Profile,
        },
    ]
}

/// The choice of who can see the Diddy profile.
#[derive(Default)]
pub struct AudienceState {
    /// Being saved.
    saving: Option<Audience>,
    error: Option<SharedString>,
}

impl SettingsView {
    fn choose_audience(&mut self, audience: Audience, cx: &mut Context<Self>) {
        let core = self.state.read(cx).core().clone();
        if self.audience.saving.is_some()
            || core
                .profile_sharing()
                .is_none_or(|sharing| sharing.audience == audience)
        {
            return;
        }
        self.audience = AudienceState {
            saving: Some(audience),
            error: None,
        };
        cx.notify();
        let request = core.set_profile_audience(audience);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.audience = AudienceState {
                    saving: None,
                    error: result.err().map(|err| format!("{err:#}").into()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The marked choice, see [`profile_sharing_model::marked`].
    fn marked_audience(&self, cx: &gpui::App) -> Option<usize> {
        let sharing = self.state.read(cx).core().profile_sharing();
        profile_sharing_model::marked(sharing, self.audience.saving)
    }

    /// Goes to the choice of who can see the Diddy profile.
    pub(super) fn open_audience(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.read(cx).phone {
            self.push(Screen::ProfileAudience, window, cx);
        } else {
            self.show_page(Page::Privacy, window, cx);
        }
    }

    pub(super) fn privacy_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let items = self.privacy_items(cx);
        let mut groups = Vec::new();
        for (title, ids) in GROUPS {
            let rows = ids
                .iter()
                .filter_map(|id| items.iter().find(|item| item.id == *id))
                .map(|item| self.privacy_row(item, cx))
                .collect();
            let theme = cx.theme();
            groups.push(
                v_flex()
                    .gap(px(6.))
                    .child(
                        div()
                            .px(px(2.))
                            .text_size(fs(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(diddy_i18n::text(title)),
                    )
                    .child(card(cx, rows))
                    .into_any_element(),
            );
        }
        let note = hint(
            cx,
            diddy_i18n::t!(
                "The values are the current ones. You can change them here or on the page that a button opens."
            ),
        );
        groups.insert(0, note);
        let mut sections = vec![section(
            diddy_i18n::t!("What Diddy shares and stores"),
            groups,
        )];
        let connection = self.desktop_rows(&[Setting::Proxy], window, cx);
        if !connection.is_empty() {
            let connection = card(cx, connection);
            sections.push(section(diddy_i18n::t!("Connection"), vec![connection]));
        }
        sections
    }

    pub(super) fn privacy_setting(&self, setting: Setting, cx: &Context<Self>) -> Option<Row> {
        (setting == Setting::Proxy).then(|| {
            Row::new(setting.title())
                .note(proxy_note(&prefs::get(cx).proxy))
                .button(
                    "proxy",
                    diddy_i18n::t!("Change"),
                    Tone::Secondary,
                    |_, window, cx| window.dispatch_action(Box::new(OpenProxy), cx),
                )
                .leads()
        })
    }

    fn privacy_row(&self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let page = item.page;
        let muted = cx.theme().muted_foreground;
        let open = button(
            item.id,
            diddy_i18n::t!("Open {{name}}", name = page.name()),
            Tone::Secondary,
            cx.listener(move |this, _, window, cx| this.show_page(page, window, cx)),
        )
        .into_any_element();
        let is_audience = item.id == "privacy-profile";
        let (value, control) = match self.marked_audience(cx).filter(|_| is_audience) {
            Some(marked) => {
                let view = cx.weak_entity();
                let choices = AUDIENCES.map(|(_, label)| label);
                let title = item.title;
                let control = segmented(item.id, title, &choices, marked, move |choice, _, cx| {
                    view.update(cx, |this, cx| this.choose_audience(AUDIENCES[choice].0, cx))
                        .ok();
                });
                (None, control)
            }
            None => (Some(SharedString::from(item.value.clone())), open),
        };
        row_with(
            cx,
            item.title,
            value,
            Some(control),
            v_flex()
                .gap(px(8.))
                .children(
                    (self.audience.error.clone())
                        .filter(|_| is_audience)
                        .map(|error| error_line(cx, error)),
                )
                .child(
                    div()
                        .text_size(fs(12.))
                        .line_height(fs(16.))
                        .text_color(muted)
                        .child(format!("{} {}", item.scope, item.detail)),
                )
                .into_any_element(),
        )
    }
}

/// The page of a phone that has the control. `None` for what a phone's store does.
pub fn screen_for(id: &str) -> Option<Screen> {
    Some(match id {
        "privacy-link-previews" => Screen::Previews,
        "privacy-activity" => Screen::Privacy,
        "privacy-notifications" => Screen::Notifications,
        "privacy-message-keys" | "privacy-call-keys" => Screen::Trust,
        "privacy-sounds" => Screen::Soundboard,
        "privacy-diagnostics" => Screen::Diagnostics,
        "privacy-local-data" => Screen::Storage,
        "privacy-profile" => Screen::Profile,
        _ => return None,
    })
}

/// The overview on a phone: a list, and a page for each fact.
impl SettingsView {
    fn privacy_items(&self, cx: &gpui::App) -> Vec<Item> {
        let settings = crate::settings::current(cx);
        let state = self.state.read(cx);
        items(
            &settings,
            state.core().message_verified_devices_only_in_force(),
            state.message_trust_pending(settings.message_verified_devices_only),
            state.core().profile_sharing(),
        )
    }

    pub(super) fn overview_cells(&self, cx: &mut Context<Self>) -> Vec<Cells> {
        let items = self.privacy_items(cx);
        GROUPS
            .iter()
            .map(|(title, ids)| {
                let facts = ids
                    .iter()
                    .filter(|id| screen_for(id).is_some())
                    .filter_map(|id| items.iter().find(|item| item.id == *id))
                    .map(|item| {
                        let id = item.id;
                        Cell::new(id, item.title)
                            .detail(Some(item.value.clone().into()))
                            .end(End::Chevron)
                            .on_press(cx.listener(move |this, _, window, cx| {
                                this.push(Screen::Fact(id), window, cx)
                            }))
                    });
                Cells::titled(diddy_i18n::text(title)).cells(facts.collect::<Vec<_>>())
            })
            .collect()
    }

    pub(super) fn fact_title(&self, id: &str, cx: &gpui::App) -> Option<&'static str> {
        let items = self.privacy_items(cx);
        items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.title)
    }

    pub(super) fn fact_cells(&self, id: &'static str, cx: &mut Context<Self>) -> Vec<Cells> {
        let items = self.privacy_items(cx);
        let Some(item) = items.into_iter().find(|item| item.id == id) else {
            return Vec::new();
        };
        let fact = match self.marked_audience(cx).filter(|_| id == "privacy-profile") {
            Some(marked) => {
                let choices = AUDIENCES
                    .iter()
                    .enumerate()
                    .map(|(index, (choice, label))| {
                        let choice = *choice;
                        let end = if self.audience.saving == Some(choice) {
                            End::Busy
                        } else {
                            End::Check(index == marked)
                        };
                        Cell::new(("audience", index), diddy_i18n::text(label))
                            .end(end)
                            .on_press(
                                cx.listener(move |this, _, _, cx| this.choose_audience(choice, cx)),
                            )
                    });
                Cells::new()
                    .cells(choices.collect::<Vec<_>>())
                    .error(self.audience.error.clone())
            }
            None => Cells::new().cell(Cell::new("fact", item.value)),
        };
        let mut groups = vec![fact.note(item.detail).note(item.scope)];
        groups.extend(screen_for(id).map(|screen| {
            Cells::new().cell(
                Cell::new(
                    "fact-page",
                    diddy_i18n::t!("Open {{name}}", name = screen.title()),
                )
                .color(cx.theme().primary)
                .on_press(
                    cx.listener(move |this, _, window, cx| this.push(screen.clone(), window, cx)),
                ),
            )
        }));
        groups
    }
}

#[cfg(test)]
mod tests {
    use diddy_core::settings::NotificationContent;

    use super::*;

    #[test]
    fn link_previews_say_where_they_apply() {
        assert_eq!(link_preview_value(false, true), "Only in encrypted rooms");
        assert_eq!(
            link_preview_value(true, true),
            "On, also in encrypted rooms"
        );
        assert_eq!(
            link_preview_value(true, false),
            "On, not in encrypted rooms"
        );
    }

    #[test]
    fn typing_and_receipts_are_described_separately() {
        assert_eq!(
            activity_value(true, true),
            "Typing status: sent · Read receipts: public"
        );
        assert_eq!(
            activity_value(false, true),
            "Typing status: not sent · Read receipts: public"
        );
        assert_eq!(
            activity_value(false, false),
            "Typing status: not sent · Read receipts: private"
        );
    }

    #[test]
    fn updates_say_what_is_looked_for() {
        assert_eq!(update_value(false, UpdateChannel::Nightly), "Off");
        assert_eq!(
            update_value(true, UpdateChannel::Stable),
            "On, stable releases"
        );
        assert_eq!(
            update_value(true, UpdateChannel::Nightly),
            "On, including nightly builds"
        );
    }

    #[test]
    fn the_overview_follows_the_settings() {
        let defaults = items(&Settings::default(), false, false, None);
        let ids: Vec<_> = defaults.iter().map(|item| item.id).collect();
        assert_eq!(
            ids,
            [
                "privacy-link-previews",
                "privacy-activity",
                "privacy-notifications",
                "privacy-message-keys",
                "privacy-call-keys",
                "privacy-sounds",
                "privacy-updates",
                "privacy-diagnostics",
                "privacy-local-data",
                "privacy-profile",
            ]
        );
        let value = |items: &[Item], id: &str| {
            items
                .iter()
                .find(|item| item.id == id)
                .unwrap()
                .value
                .clone()
        };
        assert_eq!(value(&defaults, "privacy-notifications"), "Full preview");
        assert_eq!(value(&defaults, "privacy-sounds"), "Only when you ask");
        assert_eq!(
            value(&defaults, "privacy-call-keys"),
            "Every device of the people in the call"
        );

        let private = Settings {
            url_preview: false,
            send_typing_notifications: false,
            send_read_receipts: false,
            check_updates_at_start: false,
            show_notifications: false,
            notification_content: NotificationContent::Minimal,
            soundboard_auto_download: true,
            call_verified_devices_only: true,
            ..Settings::default()
        };
        let strict = items(&Settings::default(), true, false, None);
        assert_eq!(
            value(&strict, "privacy-message-keys"),
            "Only verified devices"
        );
        assert_eq!(value(&strict, "privacy-call-keys"), "Only verified devices");
        assert_eq!(
            message_keys_value(false, true),
            "Every device of the people in the room (changes after a restart)"
        );
        let items = items(&private, false, false, None);
        assert_eq!(value(&items, "privacy-link-previews"), "Off");
        assert_eq!(
            value(&items, "privacy-activity"),
            "Typing status: not sent · Read receipts: private"
        );
        assert_eq!(value(&items, "privacy-updates"), "Off");
        assert_eq!(value(&items, "privacy-call-keys"), "Only verified devices");
        assert_eq!(
            value(&items, "privacy-sounds"),
            "Synced sounds are downloaded automatically"
        );
        assert_eq!(
            value(&items, "privacy-notifications"),
            "\"New message\" only (desktop notifications are off)"
        );
    }

    #[test]
    fn every_row_is_in_exactly_one_group() {
        let mut grouped: Vec<_> = GROUPS.iter().flat_map(|(_, ids)| *ids).copied().collect();
        let mut all: Vec<_> = items(&Settings::default(), false, false, None)
            .iter()
            .map(|item| item.id)
            .collect();
        grouped.sort_unstable();
        all.sort_unstable();
        assert_eq!(grouped, all);
    }

    #[test]
    fn a_phone_leaves_out_only_the_updates() {
        for item in items(&Settings::default(), false, false, None) {
            assert_eq!(
                screen_for(item.id).is_none(),
                item.id == "privacy-updates",
                "{}",
                item.id
            );
        }
    }

    #[test]
    fn every_row_leads_to_a_page_that_can_change_it() {
        for item in items(&Settings::default(), false, false, None) {
            assert!(
                matches!(
                    item.page,
                    Page::Chat | Page::Notifications | Page::Calls | Page::About | Page::Profile
                ),
                "{}",
                item.id
            );
            assert!(!item.scope.is_empty() && !item.detail.is_empty());
        }
    }

    #[test]
    fn the_scope_follows_the_settings_sync_switch() {
        let mut settings = Settings::default();
        assert_eq!(
            scope_of(&settings, "url_preview"),
            "Kept on this device (settings sync is off)."
        );
        settings.sync_settings = true;
        assert_eq!(
            scope_of(&settings, "url_preview"),
            "Shared with your other devices."
        );
        // Typing, notifications and updates never leave the device.
        for key in [
            "send_typing_notifications",
            "notification_content",
            "soundboard_auto_download",
            "call_verified_devices_only",
            "message_verified_devices_only",
            "check_updates_at_start",
        ] {
            assert_eq!(
                scope_of(&settings, key),
                "Kept on this device only.",
                "{key}"
            );
        }
    }
}
