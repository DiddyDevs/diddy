//! The plugin as Diddy sees it: the events of the `diddy:plugin` world go in, what to ask of
//! the host comes out. One [`Engine`] per call; between calls there is nothing to do. The WIT
//! glue (`diddy-watch-together-plugin`) only converts types and calls the host, so everything
//! that decides something is here and tested.

use std::collections::HashMap;

use crate::engine::{Effect, Engine, WatchSnapshot};
use crate::player::{PlayerCommand, PlayerReport};
use crate::prefs::WatchPrefs;
use crate::protocol::{CallDevice, Incoming, WATCH_EVENT};
use crate::sponsorblock::{SponsorCategory, request_url, segments_of_response};
use crate::youtube::parse_youtube_url;

/// How often the player is compared with the shared state (ms).
pub const TICK_MS: u32 = 500;

/// What the user is told when the pasted text is no YouTube link.
pub const NOT_A_LINK: &str = "That is not a link to a YouTube video.";
const NO_CALL: &str = "Watching together needs a call.";

/// An event of the host, in this crate's types.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    CallStarted {
        room: String,
        own_user: String,
        own_device: String,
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
    /// The answer to the request with this id: status and body, or why there is none.
    HttpResponse {
        id: u64,
        result: Result<(u16, String), String>,
    },
    /// A page started; its origin, which the embedded player needs to know.
    PageConnected(String),
    /// A message of the YouTube player, as the page forwarded it.
    PlayerMessage(String),
    Prefs(WatchPrefs),
    Start(String),
    StopForEveryone,
    CloseForMe,
    Reopen,
}

/// What the call view shows (the WIT `watch-view`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub video: Option<ViewVideo>,
    pub closed: bool,
    pub toast: Option<(u64, String)>,
    pub error: Option<String>,
    pub quality: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewVideo {
    pub session: String,
    pub video_id: String,
    pub changed_by: String,
}

impl View {
    fn of(snapshot: &WatchSnapshot) -> Self {
        let video = snapshot
            .shared
            .as_ref()
            .filter(|shared| shared.is_running())
            .map(|shared| ViewVideo {
                session: shared.session.clone(),
                video_id: shared.video_id.clone(),
                changed_by: shared.sender.clone(),
            });
        Self {
            closed: snapshot.hidden(),
            video,
            toast: snapshot
                .toast
                .as_ref()
                .map(|toast| (toast.id, toast.text.clone())),
            error: snapshot.error.as_ref().map(|error| error.text.clone()),
            quality: snapshot.quality.current.clone(),
        }
    }
}

/// What the glue asks of the host.
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    /// `send-call-message` of [`WATCH_EVENT`].
    Send {
        content: String,
        to: Vec<CallDevice>,
    },
    /// `set-page` with [`crate::page::PAGE`].
    SetPage,
    /// `page-post` of [`crate::page::page_messages`] for the page's [`WatchPlugin::origin`].
    Player(PlayerCommand),
    /// `http-get`; hand the request id to [`WatchPlugin::request_sent`].
    Fetch {
        url: String,
        request: Request,
    },
    SetTicks(Option<u32>),
    View(View),
}

/// What a SponsorBlock request was for.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    generation: u64,
    video_id: String,
    categories: Vec<SponsorCategory>,
}

/// The plugin's state between two events.
#[derive(Default)]
pub struct WatchPlugin {
    engine: Option<Engine>,
    prefs: WatchPrefs,
    requests: HashMap<u64, Request>,
    /// The view the host shows, to send it only when it changed.
    shown: Option<View>,
    /// The origin of the page, once one connected.
    origin: String,
}

impl WatchPlugin {
    /// Handles one event at `now` (ms since the epoch). `pick(n)` is a random number below
    /// `n` (for session ids). An error is for the user (a link that is none, no call).
    pub fn handle(
        &mut self,
        event: Event,
        now: u64,
        pick: impl FnMut(usize) -> usize,
    ) -> Result<Vec<Output>, String> {
        let effects = match event {
            Event::CallStarted {
                room,
                own_user,
                own_device,
                devices,
            } => {
                let mut engine =
                    Engine::new(room, own_user, own_device, devices, self.prefs.clone());
                let effects = engine.begin(now);
                self.engine = Some(engine);
                self.requests.clear();
                let mut out = vec![Output::SetPage, Output::SetTicks(Some(TICK_MS))];
                out.extend(self.outputs(effects));
                return Ok(out);
            }
            Event::CallEnded => {
                self.engine = None;
                self.requests.clear();
                let mut out = vec![
                    Output::SetTicks(None),
                    Output::Player(PlayerCommand::Unload),
                ];
                out.extend(self.view_change());
                return Ok(out);
            }
            Event::Prefs(prefs) => {
                self.prefs = prefs.clone();
                match &mut self.engine {
                    Some(engine) => engine.set_prefs(prefs, now),
                    None => Vec::new(),
                }
            }
            Event::HttpResponse { id, result } => {
                if let (Some(request), Some(engine)) =
                    (self.requests.remove(&id), self.engine.as_mut())
                {
                    let segments = match result {
                        Ok((status, body)) => segments_of_response(
                            status,
                            &body,
                            &request.video_id,
                            &request.categories,
                        ),
                        Err(_) => Vec::new(),
                    };
                    engine.on_segments(request.generation, segments);
                }
                Vec::new()
            }
            event => {
                let Some(engine) = self.engine.as_mut() else {
                    return match event {
                        Event::Start(_) => Err(NO_CALL.into()),
                        _ => Ok(Vec::new()),
                    };
                };
                match event {
                    Event::CallDevices(devices) => engine.set_participants(devices, now),
                    Event::CallMessage {
                        event_type,
                        sender,
                        content,
                    } => {
                        let room = engine.room().to_owned();
                        match Incoming::parse(&sender, &content, &room) {
                            Some(incoming) if event_type == WATCH_EVENT => {
                                engine.on_incoming(incoming, now)
                            }
                            _ => Vec::new(),
                        }
                    }
                    Event::Tick => engine.tick(now),
                    Event::PageConnected(origin) => {
                        self.origin = origin;
                        engine.on_report(PlayerReport::Connected, now)
                    }
                    Event::PlayerMessage(data) => match PlayerReport::from_message(&data) {
                        Some(report) => engine.on_report(report, now),
                        None => Vec::new(),
                    },
                    Event::Start(input) => {
                        let video = parse_youtube_url(&input).ok_or(NOT_A_LINK)?;
                        engine.start(&video, now, pick)
                    }
                    Event::StopForEveryone => engine.stop_for_everyone(now),
                    Event::CloseForMe => engine.close_for_me(now),
                    Event::Reopen => engine.reopen(now),
                    Event::CallStarted { .. }
                    | Event::CallEnded
                    | Event::Prefs(_)
                    | Event::HttpResponse { .. } => Vec::new(),
                }
            }
        };
        Ok(self.outputs(effects))
    }

    /// The page's origin (empty until a page connected).
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// The host started the request for `request` under `id`.
    pub fn request_sent(&mut self, id: u64, request: Request) {
        self.requests.insert(id, request);
    }

    fn outputs(&mut self, effects: Vec<Effect>) -> Vec<Output> {
        let mut out: Vec<Output> = effects
            .into_iter()
            .filter_map(|effect| match effect {
                Effect::Send { content, to } => Some(Output::Send {
                    content: content.to_string(),
                    to,
                }),
                Effect::Player(command) => Some(Output::Player(command)),
                Effect::FetchSegments {
                    generation,
                    video_id,
                    categories,
                } => request_url(&video_id, &categories).map(|url| Output::Fetch {
                    url: url.into(),
                    request: Request {
                        generation,
                        video_id,
                        categories,
                    },
                }),
            })
            .collect();
        out.extend(self.view_change());
        out
    }

    fn view_change(&mut self) -> Option<Output> {
        let view = self
            .engine
            .as_ref()
            .map(|engine| View::of(&engine.snapshot()))
            .unwrap_or_default();
        if self.shown.as_ref() == Some(&view) {
            return None;
        }
        self.shown = Some(view.clone());
        Some(Output::View(view))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::protocol::request_content;
    use crate::sponsorblock::SPONSORBLOCK_HOST;

    const T0: u64 = 1_000_000;
    const ID: &str = "dQw4w9WgXcQ";

    fn device(user: &str, device: &str) -> CallDevice {
        CallDevice {
            user_id: user.into(),
            device_id: device.into(),
        }
    }

    fn started() -> Event {
        Event::CallStarted {
            room: "!r:x".into(),
            own_user: "@me:x".into(),
            own_device: "ME".into(),
            devices: vec![device("@me:x", "ME"), device("@al:x", "AL")],
        }
    }

    fn handle(plugin: &mut WatchPlugin, event: Event, now: u64) -> Vec<Output> {
        plugin.handle(event, now, |_| 0).expect("handled")
    }

    fn views(out: &[Output]) -> Vec<&View> {
        out.iter()
            .filter_map(|o| match o {
                Output::View(view) => Some(view),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_call_starts_the_ticks_and_asks_the_others_for_their_video() {
        let mut plugin = WatchPlugin::default();
        let out = handle(&mut plugin, started(), T0);
        assert_eq!(out[0], Output::SetPage);
        assert_eq!(out[1], Output::SetTicks(Some(TICK_MS)));
        let Some(Output::Send { content, to }) = out.get(2) else {
            panic!("expected the request: {out:?}");
        };
        let content: Value = serde_json::from_str(content).unwrap();
        assert_eq!(content, request_content("!r:x"));
        assert_eq!(to, &[device("@al:x", "AL")]);
        assert_eq!(views(&out), [&View::default()]);
    }

    #[test]
    fn starting_needs_a_call_and_a_link() {
        let mut plugin = WatchPlugin::default();
        assert_eq!(
            plugin.handle(Event::Start(ID.into()), T0, |_| 0),
            Err(NO_CALL.into())
        );
        handle(&mut plugin, started(), T0);
        assert_eq!(
            plugin.handle(Event::Start("https://example.org".into()), T0, |_| 0),
            Err(NOT_A_LINK.into())
        );
        let out = handle(
            &mut plugin,
            Event::Start(format!("https://youtu.be/{ID}?t=30")),
            T0,
        );
        assert!(out.iter().any(|o| matches!(o, Output::Send { .. })));
        assert!(out.contains(&Output::Player(PlayerCommand::Load {
            video_id: ID.into(),
            start: 30.0
        })));
        let view = views(&out)[0];
        assert_eq!(view.video.as_ref().unwrap().video_id, ID);
        assert_eq!(view.video.as_ref().unwrap().changed_by, "@me:x");
        assert!(!view.closed);
    }

    #[test]
    fn a_page_that_connects_gets_the_video_with_its_origin_known() {
        let mut plugin = WatchPlugin::default();
        handle(&mut plugin, started(), T0);
        handle(&mut plugin, Event::Start(ID.into()), T0);
        let out = handle(
            &mut plugin,
            Event::PageConnected("http://127.0.0.1:5".into()),
            T0 + 100,
        );
        assert_eq!(plugin.origin(), "http://127.0.0.1:5");
        assert!(out.iter().any(|o| matches!(
            o,
            Output::Player(PlayerCommand::Load { video_id, .. }) if video_id == ID
        )));
    }

    #[test]
    fn the_view_is_sent_only_when_it_changed() {
        let mut plugin = WatchPlugin::default();
        handle(&mut plugin, started(), T0);
        handle(&mut plugin, Event::Start(ID.into()), T0);
        assert!(views(&handle(&mut plugin, Event::Tick, T0 + 500)).is_empty());
        let out = handle(&mut plugin, Event::CloseForMe, T0 + 600);
        assert!(views(&out)[0].closed);
    }

    #[test]
    fn a_state_of_somebody_in_the_call_loads_the_video() {
        let mut plugin = WatchPlugin::default();
        handle(&mut plugin, started(), T0);
        let mut other = WatchPlugin::default();
        handle(
            &mut other,
            Event::CallStarted {
                room: "!r:x".into(),
                own_user: "@al:x".into(),
                own_device: "AL".into(),
                devices: vec![device("@me:x", "ME"), device("@al:x", "AL")],
            },
            T0,
        );
        let out = handle(&mut other, Event::Start(ID.into()), T0);
        let Some(Output::Send { content, .. }) =
            out.iter().find(|o| matches!(o, Output::Send { .. }))
        else {
            panic!("no state sent");
        };
        let message = |event_type: &str, content: &str| Event::CallMessage {
            event_type: event_type.into(),
            sender: "@al:x".into(),
            content: content.into(),
        };
        // Another type or another room is not ours.
        assert!(handle(&mut plugin, message("app.other", content), T0).is_empty());
        let out = handle(&mut plugin, message(WATCH_EVENT, content), T0 + 1000);
        assert!(out.iter().any(|o| matches!(
            o,
            Output::Player(PlayerCommand::Load { video_id, .. }) if video_id == ID
        )));
        assert_eq!(views(&out)[0].video.as_ref().unwrap().changed_by, "@al:x");
    }

    #[test]
    fn sponsorblock_segments_are_fetched_and_their_answer_used() {
        let mut plugin = WatchPlugin::default();
        handle(
            &mut plugin,
            Event::Prefs(WatchPrefs {
                sponsorblock: true,
                ..WatchPrefs::default()
            }),
            T0,
        );
        handle(&mut plugin, started(), T0);
        let out = handle(&mut plugin, Event::Start(ID.into()), T0);
        let Some(Output::Fetch { url, request }) =
            out.iter().find(|o| matches!(o, Output::Fetch { .. }))
        else {
            panic!("no fetch: {out:?}");
        };
        assert!(url.starts_with(&format!("https://{SPONSORBLOCK_HOST}/api/skipSegments/")));
        plugin.request_sent(7, request.clone());
        let body = format!(
            r#"[{{"videoID":"{ID}","segments":[{{"segment":[10,20],"category":"sponsor","UUID":"u1","actionType":"skip"}}]}}]"#
        );
        let out = handle(
            &mut plugin,
            Event::HttpResponse {
                id: 7,
                result: Ok((200, body)),
            },
            T0,
        );
        assert!(out.is_empty());
        assert!(plugin.requests.is_empty());
    }

    #[test]
    fn the_end_of_the_call_stops_ticks_unloads_and_clears_the_view() {
        let mut plugin = WatchPlugin::default();
        handle(&mut plugin, started(), T0);
        handle(&mut plugin, Event::Start(ID.into()), T0);
        let out = handle(&mut plugin, Event::CallEnded, T0 + 1000);
        assert_eq!(out[0], Output::SetTicks(None));
        assert_eq!(out[1], Output::Player(PlayerCommand::Unload));
        assert_eq!(views(&out), [&View::default()]);
        // Nothing happens without a call.
        assert!(handle(&mut plugin, Event::Tick, T0 + 2000).is_empty());
    }
}
