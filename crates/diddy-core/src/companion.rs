//! "Phone as camera & mic" (#90): the messages between this computer and the
//! Diddy app on the user's own phone, and the rules of who says what when.
//!
//! The computer asks its account's other devices to join its call as camera,
//! microphone and/or screen; the phone answers with what it sends and follows
//! the computer's buttons. The wire format is that of the previous client
//! (`companionProtocol.ts`), whose iPhone and Android apps answer. Encrypted
//! to-device messages between the user's own devices, no server of our own.
//!
//! Everything here is plain data and clocks handed in; sending, receiving and
//! timers are in `companion_service`.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub const REQUEST: &str = "app.diddy.call.companion.request";
pub const STATE: &str = "app.diddy.call.companion.state";
pub const CONTROL: &str = "app.diddy.call.companion.control";

/// How long the phone has to answer; it drops older requests too.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(2 * 60);
/// A connected phone says that it is there every 20 seconds. No word for
/// this long: it is gone (app closed, no network).
pub const LOST_AFTER: Duration = Duration::from_secs(70);
/// How long "your phone left" stays before it clears itself.
pub const NOTICE_FOR: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompanionMedia {
    pub camera: bool,
    pub microphone: bool,
    pub screen: bool,
}

impl CompanionMedia {
    pub fn any(self) -> bool {
        self.camera || self.microphone || self.screen
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompanionPhase {
    /// Asked, no phone has answered yet.
    Waiting,
    Connected,
    /// "Not now" on the phone.
    Declined,
    /// Nobody answered in time.
    TimedOut,
    /// The phone left the call by itself.
    Left,
    /// The phone went silent.
    Lost,
}

/// What the UI shows about the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompanionView {
    pub room_id: String,
    pub phase: CompanionPhase,
    /// What we asked for.
    pub wanted: CompanionMedia,
    /// The phone's device, once it answered.
    pub device_id: Option<String>,
    /// What the phone sends right now.
    pub sends: CompanionMedia,
    /// Diddy is in the background on the phone, which pauses its camera.
    pub background: bool,
}

/// Another device of the account that can be asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompanionDevice {
    pub device_id: String,
    pub name: String,
    /// Milliseconds since the Unix epoch.
    pub last_seen_ts: Option<u64>,
}

/// The devices to offer, the most recently active first: `listed` by the
/// server as (id, name, last seen), only those `with_keys` (nothing can be
/// encrypted for the others), never this computer. One the server does not
/// list yet still counts, under its id.
pub fn candidates(
    listed: Vec<(String, Option<String>, Option<u64>)>,
    own_device: &str,
    with_keys: &[String],
) -> Vec<CompanionDevice> {
    let unlisted: Vec<_> = with_keys
        .iter()
        .filter(|id| !listed.iter().any(|(listed, ..)| listed == *id))
        .map(|id| (id.clone(), None, None))
        .collect();
    let mut devices: Vec<_> = listed
        .into_iter()
        .filter(|(id, ..)| with_keys.contains(id))
        .chain(unlisted)
        .filter(|(id, ..)| id != own_device)
        .map(|(device_id, name, last_seen_ts)| CompanionDevice {
            name: name
                .map(|name| name.trim().chars().take(80).collect::<String>())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| device_id.clone()),
            device_id,
            last_seen_ts,
        })
        .collect();
    devices.sort_by_key(|device| std::cmp::Reverse(device.last_seen_ts));
    devices
}

/// The devices to ask: the chosen one, or all while none (or one that is
/// gone) is chosen; the first phone that joins takes it.
pub fn recipients(candidates: &[CompanionDevice], chosen: Option<&str>) -> Vec<String> {
    let ids = || candidates.iter().map(|device| device.device_id.clone());
    match chosen.filter(|chosen| ids().any(|id| id == *chosen)) {
        Some(chosen) => vec![chosen.to_owned()],
        None => ids().collect(),
    }
}

/// What the phone says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneState {
    pub request_id: String,
    pub device_id: String,
    joined: bool,
    media: CompanionMedia,
    background: bool,
    /// It says regularly that it is there; phones that send `background` do.
    beats: bool,
    /// It joined and sends nothing before our `confirmed`.
    awaiting_confirm: bool,
}

/// The phone's message, or `None` when it is not one.
pub fn parse_state(content: &Value) -> Option<PhoneState> {
    if content["v"].as_u64() != Some(1) {
        return None;
    }
    let text = |key: &str| {
        content[key]
            .as_str()
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let on = |key: &str| content[key].as_bool() == Some(true);
    Some(PhoneState {
        request_id: text("request_id")?,
        device_id: text("device_id")?,
        joined: on("joined"),
        media: CompanionMedia {
            camera: on("camera"),
            microphone: on("microphone"),
            screen: on("screen"),
        },
        background: on("background"),
        beats: content["background"].is_boolean(),
        awaiting_confirm: on("awaiting_confirm"),
    })
}

/// A message to send to some of our own devices.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub event_type: &'static str,
    pub devices: Vec<String>,
    pub content: Value,
}

fn control(request_id: &str, devices: Vec<String>, change: &[(&str, bool)]) -> Outgoing {
    let mut content = json!({ "v": 1, "request_id": request_id });
    for (key, value) in change {
        content[*key] = json!(value);
    }
    Outgoing {
        event_type: CONTROL,
        devices,
        content,
    }
}

/// What a request is about.
pub struct Request {
    pub id: String,
    pub room_id: String,
    pub room_name: String,
    /// This computer.
    pub own_device: String,
    pub wanted: CompanionMedia,
    pub devices: Vec<String>,
}

/// The phone of the call we are in: at most one request at a time.
#[derive(Clone, Debug, Default)]
pub struct Companion {
    current: Option<Current>,
}

#[derive(Clone, Debug)]
struct Current {
    request_id: String,
    /// Whom the request went to.
    asked: Vec<String>,
    view: CompanionView,
    beats: bool,
    /// When the phase began, or the connected phone was last heard.
    since: Instant,
}

impl Companion {
    pub fn view(&self) -> Option<&CompanionView> {
        self.current.as_ref().map(|current| &current.view)
    }

    /// Asks the devices of `request`, calling off an earlier request.
    /// `sent_at_ms` (Unix time) lets a phone that was offline drop it.
    #[must_use]
    pub fn ask(&mut self, request: Request, sent_at_ms: u64, now: Instant) -> Vec<Outgoing> {
        let mut out = self.end();
        out.push(Outgoing {
            event_type: REQUEST,
            devices: request.devices.clone(),
            content: json!({
                "v": 1,
                "request_id": request.id,
                "room_id": request.room_id,
                "room_name": request.room_name.chars().take(200).collect::<String>(),
                "device_id": request.own_device,
                "camera": request.wanted.camera,
                "microphone": request.wanted.microphone,
                "screen": request.wanted.screen,
                "sent_at": sent_at_ms,
                // We answer a join with `confirmed`: the phone starts nothing
                // for a request that was called off meanwhile.
                "confirms_join": true,
            }),
        });
        self.current = Some(Current {
            request_id: request.id,
            asked: request.devices,
            view: CompanionView {
                room_id: request.room_id,
                phase: CompanionPhase::Waiting,
                wanted: request.wanted,
                device_id: None,
                sends: CompanionMedia::default(),
                background: false,
            },
            beats: false,
            since: now,
        });
        out
    }

    /// Takes in what a phone says. One that joined for a request we no longer
    /// wait for, or as a second one, is told to leave, so that it does not
    /// send camera or microphone for nobody.
    #[must_use]
    pub fn receive(&mut self, state: PhoneState, now: Instant) -> Vec<Outgoing> {
        let ours = self.current.as_mut().filter(|current| {
            let view = &current.view;
            current.request_id == state.request_id
                && match view.phase {
                    CompanionPhase::Waiting => true,
                    // Once one phone answered, only that phone counts.
                    CompanionPhase::Connected => view.device_id.as_ref() == Some(&state.device_id),
                    _ => false,
                }
        });
        let phone = vec![state.device_id.clone()];
        let Some(current) = ours else {
            return if state.joined {
                vec![control(&state.request_id, phone, &[("end", true)])]
            } else {
                Vec::new()
            };
        };
        current.since = now;
        let was_waiting = current.view.phase == CompanionPhase::Waiting;
        if !state.joined {
            current.view.phase = if was_waiting {
                CompanionPhase::Declined
            } else {
                CompanionPhase::Left
            };
            current.view.device_id = Some(state.device_id);
            return if was_waiting {
                self.end_for_the_others()
            } else {
                Vec::new()
            };
        }
        current.beats = state.beats;
        current.view.phase = CompanionPhase::Connected;
        current.view.device_id = Some(state.device_id);
        current.view.background = state.background;
        // While it waits for our word it sends nothing yet; what we asked for
        // is what will be on.
        current.view.sends = if state.awaiting_confirm {
            current.view.wanted
        } else {
            state.media
        };
        let mut out = Vec::new();
        if state.awaiting_confirm {
            out.push(control(&state.request_id, phone, &[("confirmed", true)]));
        }
        if was_waiting {
            out.extend(self.end_for_the_others());
        }
        out
    }

    /// Closes the question on the other devices once one has answered.
    fn end_for_the_others(&mut self) -> Vec<Outgoing> {
        let Some(current) = &mut self.current else {
            return Vec::new();
        };
        let others: Vec<String> = std::mem::take(&mut current.asked)
            .into_iter()
            .filter(|device| Some(device) != current.view.device_id.as_ref())
            .collect();
        if others.is_empty() {
            return Vec::new();
        }
        vec![control(&current.request_id, others, &[("end", true)])]
    }

    /// Switches the phone's microphone or camera. Shown at once; the phone's
    /// answer confirms it.
    #[must_use]
    pub fn switch(&mut self, microphone: Option<bool>, camera: Option<bool>) -> Vec<Outgoing> {
        let Some(current) = self
            .current
            .as_mut()
            .filter(|current| current.view.phase == CompanionPhase::Connected)
        else {
            return Vec::new();
        };
        let mut change = Vec::new();
        if let Some(on) = microphone {
            current.view.sends.microphone = on;
            change.push(("microphone", on));
        }
        if let Some(on) = camera {
            current.view.sends.camera = on;
            change.push(("camera", on));
        }
        let phone = current.view.device_id.clone().into_iter().collect();
        vec![control(&current.request_id, phone, &change)]
    }

    /// Ends it: a connected phone leaves the call, an open question closes
    /// on every device that was asked. Also takes away the last notice.
    #[must_use]
    pub fn end(&mut self) -> Vec<Outgoing> {
        let Some(current) = self.current.take() else {
            return Vec::new();
        };
        let devices = match current.view.phase {
            CompanionPhase::Waiting => current.asked,
            CompanionPhase::Connected => current.view.device_id.into_iter().collect(),
            _ => return Vec::new(),
        };
        vec![control(&current.request_id, devices, &[("end", true)])]
    }

    /// Lets time pass: a request nobody answered runs out, a silent phone
    /// counts as lost (and is told to leave, in case it is still there), an
    /// old notice goes away.
    #[must_use]
    pub fn tick(&mut self, now: Instant) -> Vec<Outgoing> {
        let Some(current) = &mut self.current else {
            return Vec::new();
        };
        let passed = now.saturating_duration_since(current.since);
        match current.view.phase {
            CompanionPhase::Waiting if passed >= ANSWER_WITHIN => {
                current.view.phase = CompanionPhase::TimedOut;
                current.since = now;
                self.end_for_the_others()
            }
            CompanionPhase::Connected if current.beats && passed > LOST_AFTER => {
                current.view.phase = CompanionPhase::Lost;
                current.since = now;
                let phone = current.view.device_id.clone().into_iter().collect();
                vec![control(&current.request_id, phone, &[("end", true)])]
            }
            CompanionPhase::Left | CompanionPhase::Lost if passed >= NOTICE_FOR => {
                self.current = None;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: CompanionMedia = CompanionMedia {
        camera: true,
        microphone: true,
        screen: false,
    };

    fn asked(devices: &[&str], now: Instant) -> Companion {
        let mut companion = Companion::default();
        let out = companion.ask(request("r1", devices), 1_700_000_000_000, now);
        assert_eq!(out.len(), 1);
        companion
    }

    fn request(id: &str, devices: &[&str]) -> Request {
        Request {
            id: id.into(),
            room_id: "!room:example.org".into(),
            room_name: "Room".into(),
            own_device: "PC".into(),
            wanted: BOTH,
            devices: devices.iter().map(|id| (*id).to_owned()).collect(),
        }
    }

    fn state(request: &str, device: &str, extra: Value) -> PhoneState {
        let mut content = json!({
            "v": 1, "request_id": request, "device_id": device, "joined": true,
            "background": false, "camera": true, "microphone": true, "screen": false,
        });
        for (key, value) in extra.as_object().unwrap() {
            content[key] = value.clone();
        }
        parse_state(&content).unwrap()
    }

    fn phase(companion: &Companion) -> Option<CompanionPhase> {
        companion.view().map(|view| view.phase)
    }

    fn end(request: &str, devices: &[&str]) -> Outgoing {
        control(
            request,
            devices.iter().map(|id| (*id).to_owned()).collect(),
            &[("end", true)],
        )
    }

    #[test]
    fn the_request_is_what_the_mobile_apps_read() {
        let mut companion = Companion::default();
        let mut long = request("r1", &["PHONE"]);
        long.room_name = "ä".repeat(300);
        let out = companion.ask(long, 1_700_000_000_000, Instant::now());
        assert_eq!(out[0].event_type, "app.diddy.call.companion.request");
        assert_eq!(out[0].devices, ["PHONE"]);
        assert_eq!(
            out[0].content,
            json!({
                "v": 1, "request_id": "r1", "room_id": "!room:example.org",
                "room_name": "ä".repeat(200), "device_id": "PC",
                "camera": true, "microphone": true, "screen": false,
                "sent_at": 1_700_000_000_000_u64, "confirms_join": true,
            })
        );
    }

    #[test]
    fn a_phone_that_joins_is_confirmed_and_the_others_stop_asking() {
        let now = Instant::now();
        let mut companion = asked(&["PHONE", "TABLET"], now);
        let out = companion.receive(
            state(
                "r1",
                "PHONE",
                json!({ "awaiting_confirm": true, "camera": false, "microphone": false }),
            ),
            now,
        );
        assert_eq!(
            out,
            [
                Outgoing {
                    event_type: "app.diddy.call.companion.control",
                    devices: vec!["PHONE".into()],
                    content: json!({ "v": 1, "request_id": "r1", "confirmed": true }),
                },
                end("r1", &["TABLET"]),
            ]
        );
        let view = companion.view().unwrap();
        assert_eq!(view.phase, CompanionPhase::Connected);
        assert_eq!(view.sends, BOTH);
        // It repeats its question while our answer is on the way.
        let again = state("r1", "PHONE", json!({ "awaiting_confirm": true }));
        assert_eq!(companion.receive(again, now).len(), 1);
        // A second phone is told to leave, and changes nothing.
        let second = state("r1", "TABLET", json!({ "camera": false }));
        assert_eq!(companion.receive(second, now), [end("r1", &["TABLET"])]);
        assert_eq!(companion.view().unwrap().sends, BOTH);
    }

    #[test]
    fn late_and_unknown_joins_are_ended_and_other_answers_ignored() {
        let now = Instant::now();
        let mut companion = Companion::default();
        assert_eq!(
            companion.receive(state("old", "PHONE", json!({})), now),
            [end("old", &["PHONE"])]
        );
        let left = state("old", "PHONE", json!({ "joined": false }));
        assert_eq!(companion.receive(left.clone(), now), []);
        let mut companion = asked(&["PHONE"], now);
        assert_eq!(companion.receive(left, now), []);
        assert_eq!(phase(&companion), Some(CompanionPhase::Waiting));
        // Cancelled here while its join was on the way.
        assert_eq!(companion.end(), [end("r1", &["PHONE"])]);
        assert_eq!(companion.view(), None);
        assert_eq!(
            companion.receive(state("r1", "PHONE", json!({})), now),
            [end("r1", &["PHONE"])]
        );
    }

    #[test]
    fn a_phone_declines_leaves_or_goes_silent() {
        let now = Instant::now();
        let no = |id| state("r1", id, json!({ "joined": false }));
        let mut companion = asked(&["PHONE", "TABLET"], now);
        assert_eq!(
            companion.receive(no("PHONE"), now),
            [end("r1", &["TABLET"])]
        );
        assert_eq!(phase(&companion), Some(CompanionPhase::Declined));
        assert_eq!(companion.end(), []);

        let mut companion = asked(&["PHONE"], now);
        let _ = companion.receive(state("r1", "PHONE", json!({})), now);
        assert_eq!(companion.receive(no("PHONE"), now), []);
        assert_eq!(phase(&companion), Some(CompanionPhase::Left));
        assert_eq!(companion.tick(now + NOTICE_FOR), []);
        assert_eq!(companion.view(), None);

        let mut companion = asked(&["PHONE"], now);
        let _ = companion.receive(state("r1", "PHONE", json!({})), now);
        let heard = now + Duration::from_secs(60);
        let _ = companion.receive(state("r1", "PHONE", json!({ "background": true })), heard);
        assert!(companion.view().unwrap().background);
        assert_eq!(companion.tick(heard + LOST_AFTER), []);
        let silent = heard + LOST_AFTER + Duration::from_millis(1);
        assert_eq!(companion.tick(silent), [end("r1", &["PHONE"])]);
        assert_eq!(phase(&companion), Some(CompanionPhase::Lost));
    }

    #[test]
    fn a_phone_that_never_says_it_is_there_is_never_lost() {
        let now = Instant::now();
        let mut companion = asked(&["PHONE"], now);
        let old = json!({ "v": 1, "request_id": "r1", "device_id": "PHONE", "joined": true });
        let _ = companion.receive(parse_state(&old).unwrap(), now);
        assert_eq!(companion.tick(now + LOST_AFTER * 10), []);
        assert_eq!(phase(&companion), Some(CompanionPhase::Connected));
    }

    #[test]
    fn a_request_nobody_answers_runs_out() {
        let now = Instant::now();
        let mut companion = asked(&["PHONE", "TABLET"], now);
        assert_eq!(
            companion.tick(now + ANSWER_WITHIN - Duration::from_secs(1)),
            []
        );
        assert_eq!(
            companion.tick(now + ANSWER_WITHIN),
            [end("r1", &["PHONE", "TABLET"])]
        );
        assert_eq!(phase(&companion), Some(CompanionPhase::TimedOut));
        // Asking again needs no second `end`.
        let out = companion.ask(request("r2", &["PHONE"]), 0, now);
        assert_eq!(out.len(), 1);
        // Asking while a question is open calls the old one off first.
        let out = companion.ask(request("r3", &["PHONE"]), 0, now);
        assert_eq!(out[0], end("r2", &["PHONE"]));
    }

    #[test]
    fn the_switches_only_work_a_connected_phone() {
        let now = Instant::now();
        let mut companion = asked(&["PHONE"], now);
        assert_eq!(companion.switch(Some(false), None), []);
        let _ = companion.receive(state("r1", "PHONE", json!({})), now);
        let out = companion.switch(Some(false), None);
        assert_eq!(
            out[0].content,
            json!({ "v": 1, "request_id": "r1", "microphone": false })
        );
        assert_eq!(out[0].devices, ["PHONE"]);
        assert!(!companion.view().unwrap().sends.microphone);
        assert!(companion.view().unwrap().sends.camera);
        assert_eq!(companion.end(), [end("r1", &["PHONE"])]);
    }

    #[test]
    fn what_is_no_state_is_ignored() {
        for content in [
            json!(null),
            json!([]),
            json!({ "v": 2, "request_id": "r", "device_id": "D" }),
            json!({ "v": 1, "request_id": "", "device_id": "D" }),
            json!({ "v": 1, "request_id": "r" }),
        ] {
            assert_eq!(parse_state(&content), None);
        }
    }

    #[test]
    fn only_other_devices_with_keys_can_be_asked() {
        let listed =
            |id: &str, name: Option<&str>, seen| (id.to_owned(), name.map(str::to_owned), seen);
        let keys = ["PC", "PHONE", "NEW", "BLANK"].map(str::to_owned);
        let found = candidates(
            vec![
                listed("PC", Some("Diddy"), Some(9)),
                listed("BLANK", Some("  "), Some(1)),
                listed("NOKEYS", Some("Web"), Some(8)),
                listed("PHONE", Some(" iPhone "), Some(5)),
            ],
            "PC",
            &keys,
        );
        let shown: Vec<_> = found
            .iter()
            .map(|device| (device.device_id.as_str(), device.name.as_str()))
            .collect();
        assert_eq!(
            shown,
            [("PHONE", "iPhone"), ("BLANK", "BLANK"), ("NEW", "NEW")]
        );
        assert_eq!(recipients(&found, Some("PHONE")), ["PHONE"]);
        assert_eq!(recipients(&found, Some("GONE")).len(), 3);
        assert_eq!(recipients(&found, None).len(), 3);
    }
}

#[cfg(test)]
mod spec;
