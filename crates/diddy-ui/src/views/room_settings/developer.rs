//! Room and space developer tools. Editing state is separate from sending
//! a timeline event so that clearing a key never changes the event kind.
use diddy_core::room_settings::EditableState;
use gpui::{AnyElement, Context, Entity, SharedString, Window, div, prelude::*, px};

use super::{RoomSettingsDialog, kit};
use crate::components::{Button, InputEvent, TextInput, h_flex};
use crate::theme::ActiveTheme as _;

pub(super) struct Developer {
    event_type: Entity<TextInput>,
    key: Entity<TextInput>,
    content: Entity<TextInput>,
    filter: Entity<TextInput>,
    events: Vec<EditableState>,
    loaded: bool,
    busy: bool,
    result: Option<Result<String, SharedString>>,
}

impl Developer {
    pub fn new(window: &mut Window, cx: &mut Context<RoomSettingsDialog>) -> Self {
        let mut field = |placeholder, multi| {
            let input = cx.new(|cx| {
                TextInput::new(window, cx)
                    .bare(true)
                    .placeholder(placeholder)
                    .multiline(multi)
            });
            cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.developer.result = None;
                    cx.notify();
                }
            })
            .detach();
            input
        };
        Self {
            event_type: field(diddy_i18n::t!("Event type, e.g. org.example.test"), false),
            key: field(diddy_i18n::t!("State key (may be empty)"), false),
            content: field(diddy_i18n::t!("JSON content, e.g. {}"), true),
            filter: field(diddy_i18n::t!("Filter by type or state key"), false),
            events: Vec::new(),
            loaded: false,
            busy: false,
            result: None,
        }
    }
}

fn matches_filter(kind: &str, key: &str, query: &str) -> bool {
    let query = query.trim();
    kind.contains(query) || key.contains(query)
}

impl RoomSettingsDialog {
    fn load_state_events(&mut self, cx: &mut Context<Self>) {
        if self.developer.busy {
            return;
        }
        self.developer.busy = true;
        self.developer.result = None;
        let load = self
            .state
            .read(cx)
            .core()
            .editable_room_state(self.room_id.clone());
        cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |this, cx| {
                let dev = &mut this.developer;
                dev.busy = false;
                match result {
                    Ok(events) => {
                        dev.events = events;
                        dev.loaded = true;
                    }
                    Err(err) => dev.result = Some(Err(format!("{err:#}").into())),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn send_event(&mut self, state: bool, cx: &mut Context<Self>) {
        let dev = &mut self.developer;
        if dev.busy || !crate::settings::current(cx).developer_tools {
            return;
        }
        let send = self.state.read(cx).core().send_custom_room_event(
            self.room_id.clone(),
            dev.event_type.read(cx).value().to_owned(),
            state.then(|| dev.key.read(cx).value().to_owned()),
            dev.content.read(cx).value().to_owned(),
        );
        dev.busy = true;
        dev.result = None;
        cx.spawn(async move |this, cx| {
            let result = send.await;
            this.update(cx, |this, cx| {
                let dev = &mut this.developer;
                dev.busy = false;
                if state && result.is_ok() {
                    dev.loaded = false;
                    dev.events.clear();
                }
                dev.result = Some(
                    result
                        .map(|id| diddy_i18n::t!("Sent {{id}}", id = id))
                        .map_err(|err| format!("{err:#}").into()),
                );
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn developer_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let dev = &self.developer;
        let mut editor = vec![
            kit::hint(
                cx,
                diddy_i18n::t!(
                    "A state event replaces the content at this type and key. Room state is visible without encryption. Timeline events ignore the key."
                ),
            ),
            kit::field(cx, dev.event_type.clone()),
            kit::field(cx, dev.key.clone()),
            div()
                .w_full()
                .min_h(px(150.))
                .p_3()
                .rounded_md()
                .bg(cx.theme().secondary)
                .font_family(crate::assets::MONO_FONT)
                .child(dev.content.clone())
                .into_any_element(),
            h_flex()
                .flex_wrap()
                .gap_2()
                .child(
                    Button::new("send-state", diddy_i18n::t!("Send State Event"))
                        .primary()
                        .disabled(dev.busy)
                        .on_click(cx.listener(|this, _, _, cx| this.send_event(true, cx))),
                )
                .child(
                    Button::new("send-timeline", diddy_i18n::t!("Send Room Event"))
                        .secondary()
                        .disabled(dev.busy)
                        .on_click(cx.listener(|this, _, _, cx| this.send_event(false, cx))),
                )
                .into_any_element(),
        ];
        if let Some(result) = &dev.result {
            editor.push(match result {
                Ok(msg) => kit::hint(cx, msg.clone()),
                Err(err) => kit::error_line(cx, err.clone()),
            });
        }
        let mut list = vec![
            Button::new(
                "load-state",
                if dev.loaded {
                    diddy_i18n::t!("Refresh")
                } else {
                    diddy_i18n::t!("List state events")
                },
            )
            .secondary()
            .disabled(dev.busy)
            .on_click(cx.listener(|this, _, _, cx| this.load_state_events(cx)))
            .into_any_element(),
        ];
        if dev.loaded {
            list.push(kit::field(cx, dev.filter.clone()));
            let query = dev.filter.read(cx).value();
            for (index, event) in dev
                .events
                .iter()
                .enumerate()
                .filter(|(_, e)| matches_filter(&e.event_type, &e.state_key, query))
                .take(51)
                .enumerate()
            {
                if index == 50 {
                    list.push(kit::hint(
                        cx,
                        diddy_i18n::t!(
                            "Showing the first 50 results. Refine the filter to see more."
                        ),
                    ));
                    break;
                }
                let (idx, event) = event;
                let open = Button::new(("edit-event", idx), diddy_i18n::t!("Edit"))
                    .secondary()
                    .disabled(dev.busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let dev = &mut this.developer;
                        let Some(event) = dev.events.get(idx) else {
                            return;
                        };
                        let Ok(json) = serde_json::to_string_pretty(&event.content) else {
                            return;
                        };
                        for (input, value) in [
                            (&dev.event_type, event.event_type.clone()),
                            (&dev.key, event.state_key.clone()),
                            (&dev.content, json),
                        ] {
                            input.update(cx, |field, cx| field.set_value(value, window, cx));
                        }
                        dev.result = None;
                        cx.notify();
                    }));
                list.push(kit::row(
                    cx,
                    event.event_type.clone(),
                    Some(event.state_key.clone().into()),
                    Some(open.into_any_element()),
                ));
            }
        }
        vec![
            kit::section(diddy_i18n::t!("Event Editor"), editor),
            kit::section(diddy_i18n::t!("Room State"), list),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filter_includes_keys_and_preserves_case() {
        assert!(matches_filter("m.room.member", "@Alex:x", " Alex "));
        assert!(!matches_filter("m.room.member", "@Alex:x", "alex"));
        assert!(matches_filter("m.room.name", "", "room"));
        assert!(matches_filter("org.test", "", ""));
    }
}
