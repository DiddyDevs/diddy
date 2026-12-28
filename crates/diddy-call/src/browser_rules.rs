//! What the page's half of a call (`crates/diddy-browser/web/calls.js`) reports, and what follows
//! from it. Without the browser, so that it is tested on any machine.

use std::collections::{BTreeMap, HashMap, HashSet};

use diddy_rtc::media::{Demand, StreamKind};
use diddy_rtc::port::{LinkEvent, LinkId};
use diddy_rtc::view::{Participant, Stream, Undecryptable};
use serde::Deserialize;
use web_time::{Duration, Instant};

use crate::failure::CallFailure;
use crate::rtc::receive::{Quality, first_demand, may_receive, quality};
use crate::rtc::roster::{self, Offer, Roster};
use crate::share_watch;
use crate::view::{MicProblem, SystemSoundState, VideoSource};

#[cfg(test)]
mod spec;

/// The pause after a soundboard clip, as in `crate::soundboard`.
const CLIP_COOLDOWN: Duration = Duration::from_secs(1);
/// More pixels than this take the page's thread too long to copy for every picture.
const LARGEST_PICTURE: (u32, u32) = (1920, 1200);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Microphone,
    Camera,
    ScreenShare,
    ScreenShareAudio,
}

impl From<Kind> for StreamKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Microphone => Self::Microphone,
            Kind::Camera => Self::Camera,
            Kind::ScreenShare => Self::ScreenShare,
            Kind::ScreenShareAudio => Self::ScreenShareAudio,
        }
    }
}

/// What does not decrypt, in livekit-client's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub enum Problem {
    MissingKey,
    InvalidKey,
}

/// A stream: its kind, the server's name for it, and whether it is muted and encrypted.
pub type Offered = (Kind, String, bool, bool);

/// Our own devices.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Own {
    /// The browser's name for what is wrong with the microphone.
    pub microphone: Option<String>,
    pub camera: bool,
    pub screen: bool,
    /// The sound of the screen share.
    pub sound: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Report {
    Connected {
        link: u32,
        identity: String,
        can_publish: bool,
    },
    /// Everybody else at a media server, by identity.
    Room {
        link: u32,
        people: Vec<(String, Vec<Offered>)>,
    },
    Reconnecting {
        link: u32,
    },
    Reconnected {
        link: u32,
    },
    Closed {
        link: u32,
        refused: bool,
        why: String,
    },
    /// Everybody there with whether they speak and how loud.
    Speaking {
        link: u32,
        everybody: Vec<(String, bool, f32)>,
    },
    Decrypting {
        link: u32,
        identity: String,
        problem: Option<Problem>,
    },
    /// The call is encrypted, and this browser cannot do that.
    CannotEncrypt {
        why: String,
    },
    Own(Own),
    /// Our camera ended by itself.
    CameraStopped,
}

/// Receive this stream like this, or not at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub link: LinkId,
    pub track: String,
    pub quality: Option<Quality>,
}

/// How much of whose streams we want.
type Demands = BTreeMap<(String, StreamKind), Demand>;

#[derive(Clone, Debug)]
struct Link {
    encrypted: bool,
    reported: Roster,
    asked: BTreeMap<String, Quality>,
}

/// The connections, who is there and what we want of them.
#[derive(Clone, Debug, Default)]
pub struct Links {
    links: BTreeMap<LinkId, Link>,
    /// Also of streams that are not there yet.
    demands: Demands,
}

impl Links {
    pub fn open(&mut self, link: LinkId, encrypted: bool) {
        let new = Link {
            encrypted,
            reported: Roster::new(),
            asked: BTreeMap::new(),
        };
        self.links.insert(link, new);
    }

    pub fn close(&mut self, link: LinkId) {
        self.links.remove(&link);
    }

    /// Of a connection that is no longer wanted nothing is passed on.
    pub fn report(&mut self, report: Report) -> Option<(LinkId, Vec<LinkEvent>, Vec<Ask>)> {
        let (link, event) = match report {
            Report::Connected {
                link,
                identity,
                can_publish,
            } => (
                link,
                LinkEvent::Connected {
                    identity,
                    can_publish,
                },
            ),
            Report::Reconnecting { link } => (link, LinkEvent::Reconnecting),
            Report::Reconnected { link } => (link, LinkEvent::Reconnected),
            Report::Closed { link, refused, why } => (link, LinkEvent::Closed { refused, why }),
            Report::Speaking { link, everybody } => {
                (link, LinkEvent::Speaking(roster::speaking(everybody)))
            }
            Report::Decrypting {
                link,
                identity,
                problem,
            } => {
                let problem = problem.map(|problem| match problem {
                    Problem::MissingKey => Undecryptable::MissingKey,
                    Problem::InvalidKey => Undecryptable::BadKey,
                });
                (link, LinkEvent::Decrypting { identity, problem })
            }
            Report::Room { link, people } => return self.room(LinkId(link), people),
            Report::CannotEncrypt { .. } | Report::Own(_) | Report::CameraStopped => return None,
        };
        let link = LinkId(link);
        self.links.contains_key(&link).then_some(())?;
        if matches!(event, LinkEvent::Closed { .. }) {
            self.close(link);
        }
        Some((link, vec![event], Vec::new()))
    }

    fn room(
        &mut self,
        id: LinkId,
        people: Vec<(String, Vec<Offered>)>,
    ) -> Option<(LinkId, Vec<LinkEvent>, Vec<Ask>)> {
        let link = self.links.get_mut(&id)?;
        let now: Roster = people
            .into_iter()
            .map(|(identity, streams)| {
                let offers = streams.into_iter().map(|(kind, track, muted, encrypted)| {
                    let offer = Offer {
                        track,
                        muted,
                        encrypted,
                    };
                    (kind.into(), offer)
                });
                let chosen = roster::choose(link.reported.get(&identity), offers.collect());
                (identity, chosen)
            })
            .collect();
        let events = roster::changes(&link.reported, &now);
        link.reported = now;
        let asks = link.ask(id, &self.demands);
        Some((id, events, asks))
    }

    pub fn set_demand(&mut self, identity: &str, kind: StreamKind, demand: Demand) -> Vec<Ask> {
        let of = (identity.to_owned(), kind);
        if self.demands.insert(of, demand) == Some(demand) {
            return Vec::new();
        }
        let demands = &self.demands;
        self.links
            .iter_mut()
            .flat_map(|(id, link)| link.ask(*id, demands))
            .collect()
    }
}

impl Link {
    /// What to ask for besides what was asked for already.
    fn ask(&mut self, id: LinkId, demands: &Demands) -> Vec<Ask> {
        let mut wanted = BTreeMap::new();
        for (identity, streams) in &self.reported {
            for (kind, offer) in streams {
                let demand = demands.get(&(identity.clone(), *kind)).copied();
                let demand = demand.unwrap_or_else(|| first_demand(*kind));
                if demand != Demand::Off && may_receive(self.encrypted, offer.encrypted) {
                    wanted.insert(offer.track.clone(), quality(*kind, demand));
                }
            }
        }
        let ask = |track: &String, quality| Ask {
            link: id,
            track: track.clone(),
            quality,
        };
        // Also of those that are gone: the same stream may come back when nobody wants it.
        let dropped = self.asked.keys().filter(|it| !wanted.contains_key(*it));
        let mut asks: Vec<_> = dropped.map(|track| ask(track, None)).collect();
        for (track, quality) in &wanted {
            if self.asked.get(track) != Some(quality) {
                asks.push(ask(track, Some(*quality)));
            }
        }
        self.asked = wanted;
        asks
    }
}

/// The videos of the others that there are to show, by member. A paused stream is one as well.
pub fn videos(
    participants: &[Participant],
    watched: impl Fn(&str) -> bool,
) -> HashSet<(String, VideoSource)> {
    let mut videos = HashSet::new();
    for participant in participants.iter().filter(|it| !it.is_local) {
        // It is not played.
        if participant.undecryptable == Some(Undecryptable::Cleartext) {
            continue;
        }
        for stream in &participant.streams {
            let source = match stream.kind {
                StreamKind::Camera => VideoSource::Camera,
                StreamKind::ScreenShare => VideoSource::ScreenShare,
                StreamKind::Microphone | StreamKind::ScreenShareAudio => continue,
            };
            if share_watch::receives(stream.kind, watched(&participant.member_id)) {
                videos.insert((participant.member_id.clone(), source));
            }
        }
    }
    videos
}

/// How loud the voice and the shared sound of each identity play. Those who are not in the call
/// have none: the page plays only who is listed.
pub fn levels(
    participants: &[Participant],
    identities: &HashMap<String, Vec<String>>,
    of_members: &HashMap<(String, bool), f32>,
    of_people: &HashMap<(String, bool), f32>,
    watched: impl Fn(&str) -> bool,
) -> BTreeMap<String, (f32, f32)> {
    let mut levels = BTreeMap::new();
    for participant in participants.iter().filter(|it| !it.is_local) {
        let member = &participant.member_id;
        let level = |share: bool| {
            let level = of_members
                .get(&(member.clone(), share))
                .or_else(|| of_people.get(&(participant.user_id.clone(), share)));
            level.copied().map_or(1., crate::pcm::clamp_volume)
        };
        let share = if watched(member) { level(true) } else { 0. };
        for identity in identities.get(member).into_iter().flatten() {
            levels.insert(identity.clone(), (level(false), share));
        }
    }
    levels
}

/// What we send, as the roster shows it.
pub fn own_streams(own: &Own, muted: bool) -> Vec<Stream> {
    let stream = |kind, muted| Stream { kind, muted };
    [
        Some(stream(StreamKind::Microphone, muted)),
        own.camera.then(|| stream(StreamKind::Camera, false)),
        own.screen.then(|| stream(StreamKind::ScreenShare, false)),
        own.sound
            .then(|| stream(StreamKind::ScreenShareAudio, false)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub fn system_sound(own: &Own, wanted: bool) -> SystemSoundState {
    if own.sound {
        SystemSoundState::Sharing
    } else if own.screen && wanted {
        SystemSoundState::Failed {
            why: "No shared audio track. Share again and select a tab or screen with audio \
                  enabled."
                .into(),
            failure: None,
        }
    } else {
        SystemSoundState::Off
    }
}

/// `error`: what the browser calls it.
pub fn mic_problem(error: &str) -> MicProblem {
    match error {
        "NotAllowedError" | "SecurityError" => MicProblem::Denied,
        "NotFoundError" | "OverconstrainedError" => MicProblem::Missing,
        _ => MicProblem::Busy,
    }
}

/// The browser's name for an error, which the page puts before its words.
fn name(error: &str) -> &str {
    error.split(':').next().unwrap_or_default()
}

pub fn camera_failure(error: &str) -> CallFailure {
    match name(error) {
        "NotFoundError" | "OverconstrainedError" => CallFailure::NoCamera,
        "Publish" => CallFailure::CameraPublish,
        _ => CallFailure::CameraStart,
    }
}

/// `None`: nothing was picked, which is no error. The browser does not tell that from being
/// forbidden to share anything.
pub fn share_failure(error: &str) -> Option<CallFailure> {
    match name(error) {
        "NotAllowedError" | "AbortError" => None,
        "Publish" => Some(CallFailure::PublishScreenShare),
        _ => Some(CallFailure::ScreenCaptureUnavailable),
    }
}

/// Why the page could not start its half of a call.
pub fn start_failure(error: &str) -> CallFailure {
    let why = match name(error) {
        "SecurityError" => "a browser only allows calls over HTTPS or on localhost",
        _ => "the browser could not start its media",
    };
    CallFailure::JoinFailed(why.to_owned())
}

pub fn cannot_encrypt() -> CallFailure {
    CallFailure::JoinFailed("it is encrypted, and this browser cannot encrypt calls".to_owned())
}

/// One clip at a time, with a pause after it.
#[derive(Debug, Default)]
pub struct Clips {
    playing: bool,
    last_end: Option<Instant>,
}

impl Clips {
    /// Why a clip may not start, if it may not.
    pub fn refusal(&self, empty: bool, deafened: bool, now: Instant) -> Option<CallFailure> {
        let cooling = self
            .last_end
            .is_some_and(|end| now.saturating_duration_since(end) < CLIP_COOLDOWN);
        if deafened {
            Some(CallFailure::SoundboardDeafened)
        } else if self.playing {
            Some(CallFailure::ClipPlaying)
        } else if cooling {
            Some(CallFailure::ClipCooldown)
        } else if empty {
            Some(CallFailure::ClipEmpty)
        } else {
            None
        }
    }

    pub fn started(&mut self) {
        self.playing = true;
    }

    pub fn ended(&mut self, now: Instant) {
        self.playing = false;
        self.last_end = Some(now);
    }
}

/// `size`, or one of the same shape that is cheap enough to copy.
pub fn affordable((width, height): (u32, u32)) -> (u32, u32) {
    let (long, short) = LARGEST_PICTURE;
    let scale = f64::min(
        f64::from(long) / f64::from(width.max(height).max(1)),
        f64::from(short) / f64::from(width.min(height).max(1)),
    );
    if scale >= 1. {
        return (width, height);
    }
    let side = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
    (side(width), side(height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use StreamKind::{Camera, Microphone, ScreenShare, ScreenShareAudio};

    const HERE: LinkId = LinkId(1);

    fn report(json: &str) -> Report {
        serde_json::from_str(json).unwrap_or_else(|error| panic!("{json}: {error}"))
    }

    /// As the page says it, see `links.js`.
    fn room(link: u32, streams: &str) -> Report {
        report(&format!(
            r#"{{"type":"room","link":{link},"people":[["mia",[{streams}]]]}}"#
        ))
    }

    fn ask(track: &str, demand: Option<Quality>) -> Ask {
        Ask {
            link: HERE,
            track: track.to_owned(),
            quality: demand,
        }
    }

    fn participant(member: &str, streams: &[StreamKind]) -> Participant {
        Participant {
            member_id: member.to_owned(),
            user_id: format!("@{member}:x"),
            device_id: None,
            is_local: false,
            connected: true,
            undecryptable: None,
            streams: streams
                .iter()
                .map(|kind| Stream {
                    kind: *kind,
                    muted: false,
                })
                .collect(),
            hand_raised_at_ms: None,
        }
    }

    #[test]
    fn the_page_is_understood() {
        assert_eq!(
            report(r#"{"type":"connected","link":1,"identity":"me","canPublish":true}"#),
            Report::Connected {
                link: 1,
                identity: "me".into(),
                can_publish: true
            }
        );
        assert_eq!(
            report(
                r#"{"type":"own","microphone":"NotAllowedError","camera":true,"screen":false,"sound":false}"#
            ),
            Report::Own(Own {
                microphone: Some("NotAllowedError".into()),
                camera: true,
                ..Own::default()
            })
        );
        assert_eq!(report(r#"{"type":"cameraStopped"}"#), Report::CameraStopped);
        assert_eq!(
            report(r#"{"type":"cannotEncrypt","link":1,"why":"no"}"#),
            Report::CannotEncrypt { why: "no".into() }
        );
    }

    #[test]
    fn reports_become_events_of_their_connection() {
        let mut links = Links::default();
        links.open(HERE, true);
        let mut event = |json: &str| {
            let (link, mut events, asks) = links.report(report(json)).expect("an event");
            assert_eq!((link, events.len(), asks.len()), (HERE, 1, 0));
            events.remove(0)
        };
        assert_eq!(
            event(r#"{"type":"reconnecting","link":1}"#),
            LinkEvent::Reconnecting
        );
        assert_eq!(
            event(
                r#"{"type":"speaking","link":1,"everybody":[["mia",true,0.5],["tom",false,0.1]]}"#
            ),
            LinkEvent::Speaking(vec![("mia".into(), 0.5)])
        );
        let decrypting = |problem| LinkEvent::Decrypting {
            identity: "mia".into(),
            problem,
        };
        assert_eq!(
            event(r#"{"type":"decrypting","link":1,"identity":"mia","problem":"InvalidKey"}"#),
            decrypting(Some(Undecryptable::BadKey))
        );
        assert_eq!(
            event(r#"{"type":"decrypting","link":1,"identity":"mia","problem":null}"#),
            decrypting(None)
        );
        assert_eq!(
            event(r#"{"type":"closed","link":1,"refused":true,"why":"no"}"#),
            LinkEvent::Closed {
                refused: true,
                why: "no".into()
            }
        );
        // It is over, and so is one that nobody opened.
        for link in [1, 2] {
            let late = format!(r#"{{"type":"reconnected","link":{link}}}"#);
            assert_eq!(links.report(report(&late)), None);
            assert_eq!(links.report(room(link, "")), None);
        }
    }

    #[test]
    fn a_voice_is_received_by_itself_and_a_picture_when_it_is_wanted() {
        let mut links = Links::default();
        links.open(HERE, true);
        let both = r#"["microphone","TR_1",false,true],["camera","TR_2",false,true]"#;
        let (_, events, asks) = links.report(room(1, both)).expect("a room");
        assert_eq!(events.len(), 3, "mia and her two streams: {events:?}");
        assert_eq!(
            asks,
            [
                ask("TR_1", Some(quality(Microphone, Demand::Full))),
                ask("TR_2", Some(quality(Camera, Demand::Paused))),
            ]
        );
        assert_eq!(
            links.report(room(1, both)),
            Some((HERE, vec![], vec![])),
            "nothing is new"
        );
        let size = Demand::Size {
            width: 480,
            height: 270,
        };
        assert_eq!(links.set_demand("mia", Camera, Demand::Paused), []);
        for demand in [size, Demand::Full, Demand::Paused] {
            assert_eq!(
                links.set_demand("mia", Camera, demand),
                [ask("TR_2", Some(quality(Camera, demand)))]
            );
            assert_eq!(links.set_demand("mia", Camera, demand), []);
        }
        assert_eq!(
            links.set_demand("mia", Camera, Demand::Off),
            [ask("TR_2", None)]
        );
    }

    #[test]
    fn a_stream_that_is_not_encrypted_is_reported_and_not_received() {
        let mut links = Links::default();
        links.open(HERE, true);
        let (_, events, asks) = links
            .report(room(1, r#"["microphone","TR_1",false,false]"#))
            .expect("a room");
        assert!(events.contains(&LinkEvent::Stream {
            identity: "mia".into(),
            kind: Microphone,
            muted: false,
            encrypted: false,
        }));
        assert_eq!(asks, []);
        assert_eq!(links.set_demand("mia", Microphone, Demand::Paused), []);
    }

    #[test]
    fn a_stream_that_went_is_not_received_when_it_comes_back_unwanted() {
        let mut links = Links::default();
        links.open(HERE, false);
        let camera = r#"["camera","TR_2",false,false]"#;
        links.set_demand("mia", Camera, Demand::Full);
        let wanted = ask("TR_2", Some(quality(Camera, Demand::Full)));
        let asks = |links: &mut Links, streams| links.report(room(1, streams)).expect("a room").2;
        assert_eq!(asks(&mut links, camera), [wanted]);
        assert_eq!(asks(&mut links, ""), [ask("TR_2", None)]);
        links.set_demand("mia", Camera, Demand::Off);
        assert_eq!(asks(&mut links, camera), []);
    }

    #[test]
    fn a_share_is_a_video_once_it_is_watched() {
        let mut mia = participant("mia", &[Microphone, Camera, ScreenShare, ScreenShareAudio]);
        let camera = ("mia".to_owned(), VideoSource::Camera);
        let share = ("mia".to_owned(), VideoSource::ScreenShare);
        let of = |who: &Participant, watched: bool| videos(std::slice::from_ref(who), |_| watched);
        assert_eq!(of(&mia, false), HashSet::from([camera.clone()]));
        assert_eq!(of(&mia, true), HashSet::from([camera, share]));
        mia.undecryptable = Some(Undecryptable::Cleartext);
        assert!(of(&mia, true).is_empty());
        mia.undecryptable = None;
        mia.is_local = true;
        assert!(of(&mia, true).is_empty(), "ours are not received");
    }

    #[test]
    fn a_member_has_a_volume_of_their_own_or_that_of_the_person() {
        let everybody = [participant("mia", &[]), participant("tom", &[])];
        let identities = HashMap::from([
            (
                "mia".to_owned(),
                vec!["mia 1".to_owned(), "mia 2".to_owned()],
            ),
            ("tom".to_owned(), vec!["tom 1".to_owned()]),
        ]);
        let people = HashMap::from([
            (("@mia:x".to_owned(), false), 0.5),
            (("@tom:x".to_owned(), true), 0.25),
        ]);
        let members = HashMap::from([(("mia".to_owned(), false), 7.)]);
        let levels =
            |of: &HashMap<_, _>| levels(&everybody, &identities, of, &people, |it| it == "tom");
        let expected = |mia| {
            BTreeMap::from([
                ("mia 1".to_owned(), (mia, 0.)),
                ("mia 2".to_owned(), (mia, 0.)),
                ("tom 1".to_owned(), (1., 0.25)),
            ])
        };
        assert_eq!(levels(&HashMap::new()), expected(0.5));
        assert_eq!(levels(&members), expected(1.));
    }

    #[test]
    fn our_own_streams_are_those_that_run() {
        let kinds = |own: &Own| -> Vec<_> {
            own_streams(own, true)
                .iter()
                .map(|it| (it.kind, it.muted))
                .collect()
        };
        assert_eq!(kinds(&Own::default()), [(Microphone, true)]);
        let own = Own {
            camera: true,
            screen: true,
            sound: true,
            ..Own::default()
        };
        assert_eq!(
            kinds(&own),
            [
                (Microphone, true),
                (Camera, false),
                (ScreenShare, false),
                (ScreenShareAudio, false)
            ]
        );
        assert_eq!(system_sound(&own, true), SystemSoundState::Sharing);
        let silent = Own {
            sound: false,
            ..own
        };
        assert_eq!(system_sound(&silent, false), SystemSoundState::Off);
        assert!(matches!(
            system_sound(&silent, true),
            SystemSoundState::Failed { .. }
        ));
        assert_eq!(system_sound(&Own::default(), true), SystemSoundState::Off);
    }

    #[test]
    fn the_browsers_errors_have_a_meaning() {
        assert_eq!(mic_problem("NotAllowedError"), MicProblem::Denied);
        assert_eq!(mic_problem("NotFoundError"), MicProblem::Missing);
        assert_eq!(mic_problem("NotReadableError"), MicProblem::Busy);
        assert_eq!(
            camera_failure("NotFoundError: Requested device not found"),
            CallFailure::NoCamera
        );
        assert_eq!(camera_failure("Publish: no"), CallFailure::CameraPublish);
        assert_eq!(camera_failure(""), CallFailure::CameraStart);
        assert_eq!(share_failure("NotAllowedError: Permission denied"), None);
        assert_eq!(
            share_failure("TypeError: not a function"),
            Some(CallFailure::ScreenCaptureUnavailable)
        );
        assert!(cannot_encrypt().to_string().contains("cannot encrypt"));
        assert!(
            start_failure("SecurityError: x")
                .to_string()
                .contains("HTTPS")
        );
    }

    #[test]
    fn clips_come_one_after_the_other() {
        let start = Instant::now();
        let mut clips = Clips::default();
        let refusal = |clips: &Clips, at| clips.refusal(false, false, at);
        assert_eq!(refusal(&clips, start), None);
        assert_eq!(
            clips.refusal(true, false, start),
            Some(CallFailure::ClipEmpty)
        );
        assert_eq!(
            clips.refusal(false, true, start),
            Some(CallFailure::SoundboardDeafened)
        );
        clips.started();
        assert_eq!(refusal(&clips, start), Some(CallFailure::ClipPlaying));
        clips.ended(start);
        assert_eq!(refusal(&clips, start), Some(CallFailure::ClipCooldown));
        assert_eq!(refusal(&clips, start + CLIP_COOLDOWN), None);
    }

    #[test]
    fn a_picture_is_never_too_large_to_copy() {
        assert_eq!(affordable((1280, 720)), (1280, 720));
        assert_eq!(affordable((2560, 1440)), (1920, 1080));
        assert_eq!(affordable((1440, 2560)), (1080, 1920));
        assert_eq!(affordable((1600, 1600)), (1200, 1200));
        assert_eq!(affordable((0, 0)), (0, 0));
    }
}
