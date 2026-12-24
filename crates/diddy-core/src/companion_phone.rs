//! The other side of "Phone as camera & mic" (#90, [`crate::companion`]): this device is the
//! phone. It shows the question of the user's computer, joins its call as a second device that
//! plays no sound, sends camera and microphone once the computer has confirmed the join, follows
//! the computer's buttons and leaves when the computer says so or is gone.
//!
//! Plain data and clocks handed in, as over there; `companion_phone_service` does the rest.

use std::collections::VecDeque;

use serde_json::{Value, json};
use web_time::{Duration, Instant};

use crate::companion::{ANSWER_WITHIN, CompanionMedia, Outgoing, STATE};

/// How far the clocks of two devices may be apart.
const CLOCK_SLACK: Duration = Duration::from_secs(30);
/// How long a joined phone waits for `confirmed`, and how often it asks meanwhile.
const CONFIRM_WITHIN: Duration = Duration::from_secs(20);
const ASK_AGAIN: Duration = Duration::from_secs(3);
/// The computer counts a phone as lost that says nothing for 70 seconds.
const BEAT: Duration = Duration::from_secs(20);
/// How long the computer may take to show up in the call, and to come back.
const COMPUTER_APPEARS_WITHIN: Duration = Duration::from_secs(60);
const COMPUTER_BACK_WITHIN: Duration = Duration::from_secs(10);
/// How long the call takes at most to switch the camera on, which it shows only then.
const FOLLOWS_WITHIN: Duration = Duration::from_secs(5);
/// Requests called off that are remembered, as an `end` can overtake its request.
const REMEMBERED: usize = 32;

/// The computer's question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputerRequest {
    pub id: String,
    pub room_id: String,
    pub room_name: String,
    /// The computer that asks.
    pub computer: String,
    pub wanted: CompanionMedia,
    /// Milliseconds since the Unix epoch, by the computer's clock.
    sent_at: Option<u64>,
    /// It answers a join with `confirmed`. Older ones do not.
    confirms_join: bool,
}

fn text(content: &Value, key: &str, longest: usize) -> Option<String> {
    let text = content[key].as_str()?.trim();
    (!text.is_empty() && text.chars().count() <= longest).then(|| text.to_owned())
}

/// The computer's request, or `None` when it is not one.
pub fn parse_request(content: &Value) -> Option<ComputerRequest> {
    if content["v"].as_u64() != Some(1) {
        return None;
    }
    let on = |key: &str| content[key].as_bool() == Some(true);
    let wanted = CompanionMedia {
        camera: on("camera"),
        microphone: on("microphone"),
        screen: on("screen"),
    };
    Some(ComputerRequest {
        id: text(content, "request_id", 64)?,
        room_id: text(content, "room_id", 255).filter(|id| id.starts_with('!'))?,
        room_name: text(content, "room_name", 200).unwrap_or_default(),
        computer: text(content, "device_id", 255)?,
        wanted: Some(wanted).filter(|wanted| wanted.any())?,
        sent_at: content["sent_at"].as_u64().filter(|at| *at > 0),
        confirms_join: on("confirms_join"),
    })
}

/// What the computer changes about a request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Control {
    pub request_id: String,
    microphone: Option<bool>,
    camera: Option<bool>,
    end: bool,
    confirmed: bool,
}

pub fn parse_control(content: &Value) -> Option<Control> {
    if content["v"].as_u64() != Some(1) {
        return None;
    }
    Some(Control {
        request_id: text(content, "request_id", 64)?,
        microphone: content["microphone"].as_bool(),
        camera: content["camera"].as_bool(),
        end: content["end"].as_bool() == Some(true),
        confirmed: content["confirmed"].as_bool() == Some(true),
    })
}

/// What is to be done, in this order.
#[derive(Clone, Debug, PartialEq)]
pub enum Task {
    Tell(Outgoing),
    /// Join this room's call without sound, microphone and camera, then say
    /// [`PhoneRole::joined`] or [`PhoneRole::call_ended`].
    Join {
        request_id: String,
        room_id: String,
    },
    Leave,
    Switch {
        microphone: Option<bool>,
        camera: Option<bool>,
    },
}

/// What the UI shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhoneRoleView {
    pub question: Option<ComputerRequest>,
    pub work: Option<WorkView>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkView {
    pub room_id: String,
    pub room_name: String,
    /// Joining, or waiting for the computer's go-ahead: nothing is sent yet.
    pub waiting: bool,
    pub sends: CompanionMedia,
}

#[derive(Clone, Debug)]
struct Question {
    request: ComputerRequest,
    until: Instant,
}

#[derive(Clone, Debug)]
struct Work {
    request: ComputerRequest,
    /// When the computer stops waiting; for one that does not confirm.
    until: Instant,
    /// What is to be on, with the switches that came before the start.
    wish: CompanionMedia,
    joined: Option<Instant>,
    started: bool,
    /// What the computer was told that the phone sends.
    sends: CompanionMedia,
    /// What the call really sends.
    real: CompanionMedia,
    /// When something was switched last: until the call has followed, `sends` says what will be.
    switched: Instant,
    background: bool,
    told: Option<Instant>,
    /// The computer was in the call at some point, and since when it is not.
    seen: bool,
    missing: Option<Instant>,
}

impl Work {
    fn waits(&self) -> bool {
        !self.started
    }

    /// What this phone says about itself.
    fn state(&mut self, own_device: &str, now: Instant) -> Task {
        self.told = Some(now);
        let mut content = state(&self.request.id, own_device, true, self.sends);
        content["background"] = json!(self.background);
        if self.waits() {
            content["awaiting_confirm"] = json!(true);
        }
        tell(&self.request.computer, content)
    }

    /// Notes what is to be on from now.
    fn switch(&mut self, microphone: Option<bool>, camera: Option<bool>, now: Instant) {
        self.wish.microphone = microphone.unwrap_or(self.wish.microphone);
        self.wish.camera = camera.unwrap_or(self.wish.camera);
        self.switched = now;
    }

    /// Tells the computer what the call sends, once it has followed the last switch or was not
    /// able to.
    fn follow(&mut self, own_device: &str, now: Instant) -> Vec<Task> {
        let followed = self.real == self.wish
            || now.saturating_duration_since(self.switched) >= FOLLOWS_WITHIN;
        if !self.started || !followed {
            return Vec::new();
        }
        // What did not come is not waited for with the next switch.
        self.wish = self.real;
        if self.sends == self.real {
            return Vec::new();
        }
        self.sends = self.real;
        vec![self.state(own_device, now)]
    }

    fn start(&mut self, own_device: &str, now: Instant) -> Vec<Task> {
        self.started = true;
        self.switched = now;
        self.sends = self.wish;
        vec![
            Task::Switch {
                microphone: self.wish.microphone.then_some(true),
                camera: self.wish.camera.then_some(true),
            },
            self.state(own_device, now),
        ]
    }
}

fn state(request_id: &str, own_device: &str, joined: bool, media: CompanionMedia) -> Value {
    json!({
        "v": 1,
        "request_id": request_id,
        "device_id": own_device,
        "joined": joined,
        "background": false,
        "camera": media.camera,
        "microphone": media.microphone,
        "screen": media.screen,
    })
}

fn tell(computer: &str, content: Value) -> Task {
    Task::Tell(Outgoing {
        event_type: STATE,
        devices: vec![computer.to_owned()],
        content,
    })
}

#[derive(Clone, Debug, Default)]
pub struct PhoneRole {
    own_device: String,
    question: Option<Question>,
    work: Option<Work>,
    called_off: VecDeque<String>,
}

impl PhoneRole {
    pub fn new(own_device: String) -> Self {
        Self {
            own_device,
            ..Self::default()
        }
    }

    pub fn view(&self) -> PhoneRoleView {
        PhoneRoleView {
            question: self.question.as_ref().map(|q| q.request.clone()),
            work: self.work.as_ref().map(|work| WorkView {
                room_id: work.request.room_id.clone(),
                room_name: work.request.room_name.clone(),
                waiting: work.waits(),
                sends: if work.waits() { work.wish } else { work.sends },
            }),
        }
    }

    /// The computer asks. `unix_ms` is this phone's clock: a request that a late sync brings may
    /// be long over.
    pub fn ask(&mut self, request: ComputerRequest, unix_ms: u64, now: Instant) {
        let known = self
            .work
            .as_ref()
            .is_some_and(|w| w.request.id == request.id);
        if known || self.called_off.contains(&request.id) || request.computer == self.own_device {
            return;
        }
        // An age in the future comes from a wrong clock and says nothing.
        let age = request
            .sent_at
            .and_then(|sent| unix_ms.checked_sub(sent))
            .map_or(Duration::ZERO, Duration::from_millis);
        let Some(left) = (ANSWER_WITHIN + CLOCK_SLACK).checked_sub(age) else {
            return;
        };
        if left.is_zero() {
            return;
        }
        self.question = Some(Question {
            request,
            until: now + left.min(ANSWER_WITHIN),
        });
    }

    #[must_use]
    pub fn control(&mut self, control: Control, now: Instant) -> Vec<Task> {
        if control.end {
            self.called_off.push_back(control.request_id.clone());
            if self.called_off.len() > REMEMBERED {
                self.called_off.pop_front();
            }
            self.question
                .take_if(|question| question.request.id == control.request_id);
        }
        let Some(work) = self
            .work
            .as_mut()
            .filter(|work| work.request.id == control.request_id)
        else {
            return Vec::new();
        };
        if control.end {
            return self.leave();
        }
        work.switch(control.microphone, control.camera, now);
        if work.started {
            if control.microphone.is_none() && control.camera.is_none() {
                return Vec::new();
            }
            return vec![Task::Switch {
                microphone: control.microphone,
                camera: control.camera,
            }];
        }
        if control.confirmed && work.joined.is_some() {
            return work.start(&self.own_device, now);
        }
        Vec::new()
    }

    /// "Join", with what the user lets the phone send.
    #[must_use]
    pub fn accept(&mut self, media: CompanionMedia, now: Instant) -> Vec<Task> {
        let Some(question) = self.question.take() else {
            return Vec::new();
        };
        if now >= question.until {
            return Vec::new();
        }
        let mut tasks = self.leave();
        tasks.push(Task::Join {
            request_id: question.request.id.clone(),
            room_id: question.request.room_id.clone(),
        });
        self.work = Some(Work {
            request: question.request,
            until: question.until,
            // Sharing a phone's screen is not supported here.
            wish: CompanionMedia {
                screen: false,
                ..media
            },
            joined: None,
            started: false,
            sends: CompanionMedia::default(),
            real: CompanionMedia::default(),
            switched: now,
            background: false,
            told: None,
            seen: false,
            missing: None,
        });
        tasks
    }

    /// "Not Now".
    #[must_use]
    pub fn decline(&mut self) -> Vec<Task> {
        let Some(question) = self.question.take() else {
            return Vec::new();
        };
        vec![self.goodbye(&question.request)]
    }

    fn goodbye(&self, request: &ComputerRequest) -> Task {
        let content = state(
            &request.id,
            &self.own_device,
            false,
            CompanionMedia::default(),
        );
        tell(&request.computer, content)
    }

    /// The phone is in the call `request_id` is about.
    #[must_use]
    pub fn joined(&mut self, request_id: &str, now: Instant) -> Vec<Task> {
        let Some(work) = self
            .work
            .as_mut()
            .filter(|work| work.request.id == request_id && work.joined.is_none())
        else {
            return Vec::new();
        };
        work.joined = Some(now);
        work.missing = Some(now);
        if work.request.confirms_join {
            vec![work.state(&self.own_device, now)]
        } else if now < work.until {
            work.start(&self.own_device, now)
        } else {
            self.leave()
        }
    }

    /// Ends the work: "Disconnect", or the computer's `end`.
    #[must_use]
    pub fn leave(&mut self) -> Vec<Task> {
        match self.work.take() {
            Some(work) => vec![self.goodbye(&work.request), Task::Leave],
            None => Vec::new(),
        }
    }

    /// The call of `request_id` could not be joined, or is over without us leaving it.
    #[must_use]
    pub fn call_ended(&mut self, request_id: &str) -> Vec<Task> {
        match self.work.take_if(|work| work.request.id == request_id) {
            Some(work) => vec![self.goodbye(&work.request)],
            None => Vec::new(),
        }
    }

    /// The request whose call this phone is in.
    pub fn in_call_for(&self) -> Option<&str> {
        let work = self.work.as_ref()?;
        work.joined.map(|_| work.request.id.as_str())
    }

    /// The device of the computer this phone works for.
    pub fn computer(&self) -> Option<&str> {
        self.work
            .as_ref()
            .map(|work| work.request.computer.as_str())
    }

    /// The phone's own buttons.
    #[must_use]
    pub fn switch(
        &mut self,
        microphone: Option<bool>,
        camera: Option<bool>,
        now: Instant,
    ) -> Vec<Task> {
        match &mut self.work {
            // Nothing may start before the computer has confirmed.
            Some(work) if work.started => {
                work.switch(microphone, camera, now);
                vec![Task::Switch { microphone, camera }]
            }
            _ => Vec::new(),
        }
    }

    /// What the call sends now, and whether the computer is in it.
    #[must_use]
    pub fn observe(&mut self, sends: CompanionMedia, computer: bool, now: Instant) -> Vec<Task> {
        let Some(work) = self.work.as_mut().filter(|work| work.joined.is_some()) else {
            return Vec::new();
        };
        if computer {
            work.seen = true;
            work.missing = None;
        } else if work.missing.is_none() {
            work.missing = Some(now);
        }
        work.real = sends;
        work.follow(&self.own_device, now)
    }

    /// Diddy went to the background, where the system pauses the camera, or came back.
    #[must_use]
    pub fn set_background(&mut self, background: bool, now: Instant) -> Vec<Task> {
        match &mut self.work {
            Some(work) if work.background != background => {
                work.background = background;
                if work.joined.is_some() {
                    vec![work.state(&self.own_device, now)]
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        }
    }

    #[must_use]
    pub fn tick(&mut self, now: Instant) -> Vec<Task> {
        self.question.take_if(|question| now >= question.until);
        let Some(work) = &mut self.work else {
            return Vec::new();
        };
        let Some(joined) = work.joined else {
            return Vec::new();
        };
        let missing_for = if work.seen {
            COMPUTER_BACK_WITHIN
        } else {
            COMPUTER_APPEARS_WITHIN
        };
        let gone = work
            .missing
            .is_some_and(|since| now.saturating_duration_since(since) >= missing_for);
        let unconfirmed = work.waits() && now.saturating_duration_since(joined) >= CONFIRM_WITHIN;
        if gone || unconfirmed {
            return self.leave();
        }
        let news = work.follow(&self.own_device, now);
        if !news.is_empty() {
            return news;
        }
        let every = if work.waits() { ASK_AGAIN } else { BEAT };
        if work
            .told
            .is_none_or(|told| now.saturating_duration_since(told) >= every)
        {
            return vec![work.state(&self.own_device, now)];
        }
        Vec::new()
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: CompanionMedia = CompanionMedia {
        camera: true,
        microphone: true,
        screen: false,
    };
    const SENT: u64 = 1_700_000_000_000;

    fn request(id: &str) -> Value {
        json!({
            "v": 1, "request_id": id, "room_id": "!r:example.org", "room_name": "Studio",
            "device_id": "PC", "camera": true, "microphone": true, "screen": false,
            "sent_at": SENT, "confirms_join": true,
        })
    }

    fn control(change: Value) -> Control {
        let mut content = json!({ "v": 1, "request_id": "r1" });
        for (key, value) in change.as_object().unwrap() {
            content[key] = value.clone();
        }
        parse_control(&content).unwrap()
    }

    fn asked(now: Instant) -> PhoneRole {
        let mut phone = PhoneRole::new("PHONE".into());
        phone.ask(parse_request(&request("r1")).unwrap(), SENT, now);
        phone
    }

    fn at_work(now: Instant) -> PhoneRole {
        let mut phone = asked(now);
        let _ = phone.accept(BOTH, now);
        let _ = phone.joined("r1", now);
        let _ = phone.control(control(json!({ "confirmed": true })), now);
        phone
    }

    fn told(tasks: &[Task]) -> Vec<&Value> {
        tasks
            .iter()
            .filter_map(|task| match task {
                Task::Tell(message) => Some(&message.content),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_request_needs_a_room_a_computer_and_something_to_send() {
        assert!(parse_request(&request("r1")).is_some());
        for (key, value) in [
            ("v", json!(2)),
            ("room_id", json!("#alias:example.org")),
            ("device_id", json!("")),
            ("request_id", json!("x".repeat(65))),
        ] {
            let mut bad = request("r1");
            bad[key] = value;
            assert_eq!(parse_request(&bad), None, "{key}");
        }
        let mut nothing = request("r1");
        nothing["camera"] = json!(false);
        nothing["microphone"] = json!(false);
        assert_eq!(parse_request(&nothing), None);
    }

    #[test]
    fn camera_and_microphone_start_only_once_the_computer_confirms() {
        let now = Instant::now();
        let mut phone = asked(now);
        assert_eq!(
            phone.accept(BOTH, now),
            [Task::Join {
                request_id: "r1".into(),
                room_id: "!r:example.org".into()
            }]
        );
        let tasks = phone.joined("r1", now);
        assert_eq!(told(&tasks)[0]["awaiting_confirm"], true);
        assert!(phone.switch(Some(true), None, now).is_empty());
        // The computer switched the camera off meanwhile.
        assert!(
            phone
                .control(control(json!({ "camera": false })), now)
                .is_empty()
        );
        let tasks = phone.control(control(json!({ "confirmed": true })), now);
        assert_eq!(
            tasks[0],
            Task::Switch {
                microphone: Some(true),
                camera: None
            }
        );
        assert_eq!(told(&tasks)[0]["microphone"], true);
        assert!(told(&tasks)[0]["awaiting_confirm"].is_null());
    }

    #[test]
    fn an_old_request_is_not_asked_about() {
        let now = Instant::now();
        let mut phone = PhoneRole::new("PHONE".into());
        let late = SENT + 151_000;
        phone.ask(parse_request(&request("r1")).unwrap(), late, now);
        assert_eq!(phone.view().question, None);
        // The computer's clock is ahead: that says nothing about the age.
        phone.ask(parse_request(&request("r1")).unwrap(), SENT - 600_000, now);
        assert!(phone.view().question.is_some());
        let _ = phone.tick(now + ANSWER_WITHIN);
        assert_eq!(phone.view().question, None);
    }

    #[test]
    fn an_end_that_overtakes_its_request_counts() {
        let now = Instant::now();
        let mut phone = PhoneRole::new("PHONE".into());
        let _ = phone.control(control(json!({ "end": true })), now);
        phone.ask(parse_request(&request("r1")).unwrap(), SENT, now);
        assert_eq!(phone.view().question, None);
    }

    #[test]
    fn a_phone_nobody_confirms_asks_again_and_then_leaves() {
        let now = Instant::now();
        let mut phone = asked(now);
        let _ = phone.accept(BOTH, now);
        let _ = phone.joined("r1", now);
        assert!(phone.tick(now + Duration::from_secs(2)).is_empty());
        let again = phone.tick(now + ASK_AGAIN);
        assert_eq!(told(&again)[0]["awaiting_confirm"], true);
        let tasks = phone.tick(now + CONFIRM_WITHIN);
        assert_eq!(told(&tasks)[0]["joined"], false);
        assert_eq!(tasks[1], Task::Leave);
    }

    #[test]
    fn a_working_phone_says_that_it_is_there_and_what_it_sends() {
        let now = Instant::now();
        let mut phone = at_work(now);
        assert!(phone.observe(BOTH, true, now).is_empty());
        assert_eq!(told(&phone.tick(now + BEAT)).len(), 1);
        let muted = CompanionMedia {
            microphone: false,
            ..BOTH
        };
        let _ = phone.switch(Some(false), None, now);
        let tasks = phone.observe(muted, true, now);
        assert_eq!(told(&tasks)[0]["microphone"], false);
        let tasks = phone.set_background(true, now);
        assert_eq!(told(&tasks)[0]["background"], true);
    }

    #[test]
    fn a_camera_that_is_still_starting_is_not_reported_as_off() {
        let now = Instant::now();
        let mut phone = at_work(now);
        let without = CompanionMedia {
            camera: false,
            ..BOTH
        };
        assert!(phone.observe(without, true, now).is_empty());
        // It never came: the computer has to know.
        let tasks = phone.tick(now + FOLLOWS_WITHIN);
        assert_eq!(told(&tasks)[0]["camera"], false);
        // From then on a switch shows at once again.
        let later = now + FOLLOWS_WITHIN;
        let _ = phone.control(control(json!({ "microphone": false })), later);
        let tasks = phone.observe(CompanionMedia::default(), true, later);
        assert_eq!(told(&tasks)[0]["microphone"], false);
        assert!(!phone.view().work.unwrap().sends.microphone);
    }

    #[test]
    fn the_phone_leaves_when_its_computer_is_gone() {
        let now = Instant::now();
        let mut phone = at_work(now);
        let _ = phone.observe(BOTH, true, now);
        let _ = phone.observe(BOTH, false, now);
        assert!(
            !phone
                .tick(now + Duration::from_secs(9))
                .contains(&Task::Leave)
        );
        // A short reconnect is no reason.
        let _ = phone.observe(BOTH, true, now + Duration::from_secs(9));
        assert!(
            !phone
                .tick(now + Duration::from_secs(15))
                .contains(&Task::Leave)
        );
        let _ = phone.observe(BOTH, false, now + Duration::from_secs(20));
        assert!(
            phone
                .tick(now + Duration::from_secs(30))
                .contains(&Task::Leave)
        );
    }

    #[test]
    fn what_the_phone_says_is_what_the_computer_reads() {
        let now = Instant::now();
        let mut phone = asked(now);
        let _ = phone.accept(BOTH, now);
        let tasks = phone.joined("r1", now);
        assert!(crate::companion::parse_state(told(&tasks)[0]).is_some());
    }
}
