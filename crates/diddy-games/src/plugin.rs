//! Games page protocol (JSON strings, via diddy.js).
//!
//! Use `diddy.listen(text => render(JSON.parse(text)))`. On connect and every change
//! the page gets a full replacement. On call end it gets JSON null. Example in play:
//!
//! ```json
//! {
//!   "language":"en", "names":{"@a:x":"Alice","@b:x":"Bob"},
//!   "own":{"user_id":"@b:x","device_id":"B"},
//!   "role":"player", "player":2, "can_join":false, "join_refusal":"already_seated",
//!   "can_start":false, "refusal":null, "offset_ms":50,
//!   "table":{
//!     "id":{"generation":1000,"host":{"user_id":"@a:x","device_id":"A"},"nonce":"0123456789abcdef"},
//!     "seq":4, "kind":"poker", "options":{}, "phase":"running",
//!     "players":[{"id":1,"user_id":"@a:x","device_id":"A","private_seq":4},
//!                {"id":2,"user_id":"@b:x","device_id":"B","private_seq":4}],
//!     "left":[{"id":3,"user_id":"@c:x"}],
//!     "public":{}
//!   },
//!   "private":{}
//! }
//! ```
//!
//! * Treat all strings as untrusted text. Names are keyed by Matrix user ID,
//!   fall back to the ID. Language is the host application's language tag.
//! * Table is null before the first invitation. Its id is opaque except for
//!   host. Phase is lobby, running or closed. A closed table retains its last
//!   public view. Only a null or closed table allows opening another one.
//!   A table whose host fell silent is closed too, and runs again if the host does.
//! * Left names those who gave up their seat, which the game may still show.
//! * Role is host (this device opened it), player or spectator. Independently,
//!   player is this device's numeric seat ID or null. A host can leave their
//!   seat and still start or close. Closed tables show the final roster.
//! * can_join and can_start enable those buttons. join_refusal is null when
//!   eligible, otherwise a snake_case refusal code (including encryption_required).
//!   The host makes the final seat check. refusal is null or {number,code} for
//!   the last refused command, cleared on the next command or table change.
//! * table.public is Game::public (null before start). private is Game::private
//!   for this device only, null when absent or awaiting delivery. Always replace
//!   both. While private is null a page may keep the previous hand of the round
//!   in sight, never playable. private_seq is internal to delivery.
//!   Remaining milliseconds = deadline - (Date.now() + offset_ms).
//!
//! Use `diddy.send(JSON.stringify(command))` with exactly one of
//! `{"do":"open","kind":"poker","options":{}}`, `{"do":"join"}`, `{"do":"leave"}`,
//! `{"do":"start"}`, `{"do":"act","action":{}}`, `{"do":"close"}`, `{"do":"hide"}`.
//! Kinds are poker, last_card, blackjack, roulette. Options, action and both
//! game views have the chosen game's schema. Open seats the host when eligible.
//! Hide keeps the game and seat. The Games button shows the panel again.

use std::collections::BTreeMap;

use serde_json::json;

use crate::engine::{Budget, Command, Engine, Factory, Send};
use crate::protocol::{CallDevice, GAMES_EVENT, Phase, decode};
use crate::{Ctx, texts};

pub const TICK_MS: u32 = 200;
pub const SHOW: &str = "show";
pub const HIDE: &str = "hide";
/// The button's and the panel's icon.
pub const ICON: &str = "dice";

/// Supply the current values also on ticks, so keys or language changes
/// without an accompanying device change become visible.
#[derive(Default)]
pub struct Inputs {
    pub language: String,
    pub names: BTreeMap<String, String>,
    pub encrypted: Vec<CallDevice>,
}

pub enum Event {
    CallStarted {
        room: String,
        own: CallDevice,
        devices: Vec<CallDevice>,
    },
    CallDevices(Vec<CallDevice>),
    CallEnded,
    CallMessage {
        event_type: String,
        sender: String,
        content: String,
    },
    Tick,
    PageConnected,
    PageMessage(String),
    UiAction(String),
}

/// No Debug for events or outputs: page messages and encrypted sends may
/// contain hands. Both kinds of Send use GAMES_EVENT.
#[derive(PartialEq, Eq)]
pub enum Output {
    Send(Send),
    SetTicks(Option<u32>),
    SetPage,
    PagePost(String),
    View(CallView),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallView {
    pub button: Option<CallButton>,
    pub panel: Option<CallPanel>,
    pub toast: Option<(u64, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallButton {
    pub icon: &'static str,
    pub label: &'static str,
    pub lit: bool,
    pub action: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallPanel {
    pub icon: &'static str,
    pub title: &'static str,
    pub page: String,
    pub browser_text: &'static str,
    pub browser_button: &'static str,
    pub action: &'static str,
    pub label: &'static str,
}

pub struct GamesPlugin {
    factory: Factory,
    engine: Option<Engine>,
    budget: Budget,
    shown: CallView,
    page: Option<String>,
    visible: bool,
    openings: u64,
    toast_id: u64,
    until: u64,
}

impl Default for GamesPlugin {
    fn default() -> Self {
        Self::new(crate::create)
    }
}

impl GamesPlugin {
    pub fn new(factory: Factory) -> Self {
        Self {
            factory,
            engine: None,
            budget: Budget::default(),
            shown: CallView::default(),
            page: None,
            visible: false,
            openings: 0,
            toast_id: 0,
            until: 0,
        }
    }

    /// The host refused to send `send`, an [`Output::Send`] of the last events. The engine
    /// owes what it can again; the next event shows what changed for the player.
    pub fn unsent(&mut self, send: &Send, now: u64) {
        if let Some(engine) = &mut self.engine {
            engine.unsent(send, now);
        }
    }

    pub fn handle(
        &mut self,
        event: Event,
        now: u64,
        mut pick: impl FnMut(usize) -> usize,
        inputs: &Inputs,
    ) -> Vec<Output> {
        let mut out = vec![];
        let mut ctx = Ctx {
            now,
            pick: &mut pick,
        };
        let event = match event {
            Event::CallStarted { room, own, devices } => {
                self.engine = Some(Engine::new(room, own, devices, self.factory));
                self.visible = false;
                self.until = 0;
                self.page = None;
                out.extend([Output::SetPage, Output::SetTicks(Some(TICK_MS))]);
                Event::Tick
            }
            Event::CallEnded => {
                self.engine = None;
                self.page = None;
                self.shown = CallView::default();
                return vec![
                    Output::SetTicks(None),
                    Output::PagePost("null".into()),
                    Output::View(self.shown.clone()),
                ];
            }
            event => event,
        };
        let Some(engine) = &mut self.engine else {
            return out;
        };
        engine.set_encrypted(inputs.encrypted.clone());
        let before = engine.state().map(|s| s.id.clone());
        match event {
            Event::CallDevices(devices) => engine.participants(devices, &mut ctx),
            Event::CallMessage {
                event_type,
                sender,
                content,
            } if event_type == GAMES_EVENT => engine.receive(&sender, &content, &mut ctx),
            Event::Tick => engine.tick(&mut ctx),
            Event::PageConnected => self.page = None,
            Event::PageMessage(text) => match decode::<Command>(&text) {
                Some(Command::Hide {}) => self.visible = false,
                Some(command) => out.extend(
                    engine
                        .command(command, &mut ctx, &mut self.budget)
                        .map(Output::Send),
                ),
                None => {}
            },
            Event::UiAction(id) if id == SHOW => {
                self.openings = self.openings.saturating_add(1);
                self.visible = true;
                self.until = 0;
            }
            Event::UiAction(id) if id == HIDE => self.visible = false,
            _ => {}
        }
        if let Some(table) = engine.state()
            && before.as_ref() != Some(&table.id)
            && !engine.hosting()
        {
            self.toast_id = self.toast_id.saturating_add(1);
            self.until = now.saturating_add(6000);
        }
        out.extend(
            engine
                .flush(now, &mut self.budget)
                .into_iter()
                .map(Output::Send),
        );
        let page = page_state(engine, inputs);
        if self.page.as_ref() != Some(&page) {
            self.page = Some(page.clone());
            out.push(Output::PagePost(page));
        }
        let view = call_view(
            engine,
            inputs,
            self.visible.then_some(self.openings),
            (now < self.until).then_some(self.toast_id),
        );
        if view != self.shown {
            self.shown = view.clone();
            out.push(Output::View(view));
        }
        out
    }
}

fn page_state(engine: &Engine, inputs: &Inputs) -> String {
    let table = engine.state();
    let own = engine.own();
    let player = table.and_then(|s| s.seat(own)).map(|p| p.id);
    let role = if engine.hosting() {
        "host"
    } else if player.is_some() {
        "player"
    } else {
        "spectator"
    };
    let reason = engine.join_refusal();
    // Bound the names independently of call size. Include only people on screen.
    let mut names = BTreeMap::new();
    let mut include = |user: &str| {
        if let Some(name) = inputs.names.get(user) {
            names.insert(user.to_owned(), name.chars().take(128).collect::<String>());
        }
    };
    include(&own.user_id);
    if let Some(s) = table {
        include(&s.id.host.user_id);
        for p in &s.players {
            include(&p.user_id);
        }
        for p in &s.left {
            include(&p.user_id);
        }
    }
    let page = json!({
        "language":inputs.language.chars().take(32).collect::<String>(),
        "names":names,"own":own,"role":role,"player":player,
        "can_join":reason.is_none(),"join_refusal":reason,"can_start":engine.can_start(),
        "refusal":engine.refusal(),"offset_ms":engine.offset_ms(),
        "table":table,"private":engine.private(),
    })
    .to_string();
    if page.len() <= 64 * 1024 {
        page
    } else {
        "null".into()
    }
}

fn call_view(engine: &Engine, inputs: &Inputs, page: Option<u64>, toast: Option<u64>) -> CallView {
    let active = engine.state().filter(|s| s.phase != Phase::Closed);
    let text = texts::texts(&inputs.language);
    let invitation = toast.zip(active).map(|(id, s)| {
        let user = &s.id.host.user_id;
        let name = inputs
            .names
            .get(user)
            .unwrap_or(user)
            .chars()
            .filter(|c| !c.is_control())
            .take(40)
            .collect::<String>();
        (id, texts::invitation(&inputs.language, &name, s.kind))
    });
    CallView {
        button: Some(CallButton {
            icon: ICON,
            label: text.games,
            lit: active.is_some() || page.is_some(),
            action: SHOW,
        }),
        panel: page.map(|key| CallPanel {
            icon: ICON,
            title: text.games,
            page: format!("games-{key}"),
            browser_text: text.browser_text,
            browser_button: text.browser_button,
            action: HIDE,
            label: text.hide,
        }),
        toast: invitation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn device(name: &str) -> CallDevice {
        CallDevice {
            user_id: format!("@{name}:x"),
            device_id: name.into(),
        }
    }

    fn started(name: &str) -> Event {
        Event::CallStarted {
            room: "!room:x".into(),
            own: device(name),
            devices: vec![device("a"), device("b")],
        }
    }

    fn page(out: &[Output]) -> Value {
        out.iter()
            .find_map(|o| match o {
                Output::PagePost(text) => serde_json::from_str(text).ok(),
                _ => None,
            })
            .expect("page post")
    }

    fn view(out: &[Output]) -> &CallView {
        out.iter()
            .find_map(|o| match o {
                Output::View(v) => Some(v),
                _ => None,
            })
            .expect("view")
    }

    fn handle(p: &mut GamesPlugin, e: Event, now: u64) -> Vec<Output> {
        let inputs = Inputs {
            language: "en".into(),
            encrypted: vec![device("a"), device("b")],
            names: BTreeMap::from([("@a:x".into(), "Alice".into())]),
        };
        p.handle(e, now, |_| 0, &inputs)
    }

    fn click(command: Value) -> Event {
        Event::PageMessage(command.to_string())
    }

    #[test]
    fn page_connect_reload_hide_and_call_end() {
        let mut p = GamesPlugin::default();
        let out = handle(&mut p, started("a"), 1);
        assert!(out.contains(&Output::SetPage));
        assert!(out.contains(&Output::SetTicks(Some(TICK_MS))));
        assert!(page(&out)["table"].is_null());
        assert_eq!(view(&out).button.as_ref().expect("button").action, SHOW);
        assert!(view(&out).panel.is_none());
        let shown = handle(&mut p, Event::UiAction(SHOW.into()), 2);
        let panel = view(&shown).panel.as_ref().expect("panel");
        assert_eq!(panel.action, HIDE);
        let out = handle(
            &mut p,
            click(json!({"do":"open","kind":"blackjack","options":{}})),
            3,
        );
        let snapshot = page(&out);
        assert_eq!(snapshot["role"], "host");
        assert_eq!(snapshot["player"], 1);
        assert_eq!(snapshot["can_start"], true);
        assert_eq!(snapshot["join_refusal"], "already_seated");
        assert!(handle(&mut p, Event::Tick, 4).is_empty());
        assert_eq!(page(&handle(&mut p, Event::PageConnected, 5)), snapshot);
        let hidden = handle(&mut p, click(json!({"do":"hide"})), 6);
        assert!(view(&hidden).panel.is_none());
        let reshown = handle(&mut p, Event::UiAction(SHOW.into()), 7);
        assert_ne!(
            view(&reshown).panel.as_ref().expect("reopen").page,
            panel.page
        );
        assert_eq!(page(&handle(&mut p, Event::PageConnected, 8)), snapshot);
        let ended = handle(&mut p, Event::CallEnded, 9);
        assert!(ended.contains(&Output::SetTicks(None)));
        assert_eq!(view(&ended), &CallView::default());
        assert_eq!(page(&ended), Value::Null);
        assert!(handle(&mut p, Event::Tick, 1000).is_empty());
    }

    #[test]
    fn invitation_and_localized_page_follow_the_host() {
        let mut host = GamesPlugin::default();
        let mut guest = GamesPlugin::default();
        handle(&mut host, started("a"), 1);
        handle(&mut guest, started("b"), 1);
        let opened = handle(
            &mut host,
            click(json!({"do":"open","kind":"last_card","options":{}})),
            500,
        );
        let content = opened
            .into_iter()
            .find_map(|o| match o {
                Output::Send(Send::Ordinary { content, .. }) => Some(content),
                _ => None,
            })
            .expect("announcement");
        let incoming = |event_type: &str| Event::CallMessage {
            sender: "@a:x".into(),
            event_type: event_type.into(),
            content: content.clone(),
        };
        assert!(handle(&mut guest, incoming("other"), 400).is_empty());
        let out = handle(&mut guest, incoming(GAMES_EVENT), 400);
        let invitation = view(&out).toast.as_ref().expect("toast");
        assert!(invitation.1.contains("Alice"));
        assert!(invitation.1.contains("Last Card"));
        let snapshot = page(&out);
        assert_eq!(snapshot["names"]["@a:x"], "Alice");
        assert_eq!(snapshot["offset_ms"], 100);
        assert_eq!(snapshot["role"], "spectator");
        assert_eq!(snapshot["language"], "en");
        assert_eq!(snapshot["can_join"], true);
        assert!(handle(&mut guest, incoming(GAMES_EVENT), 450).is_empty());
        assert!(view(&handle(&mut guest, Event::Tick, 7000)).toast.is_none());
        let refused = handle(&mut guest, click(json!({"do":"close"})), 7100);
        assert_eq!(page(&refused)["refusal"]["code"], "not_allowed");
        let left = handle(&mut guest, Event::CallDevices(vec![device("b")]), 7200);
        assert_eq!(page(&left)["table"]["phase"], "closed");
        assert!(handle(&mut guest, incoming(GAMES_EVENT), 7300).is_empty());
    }
}
