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
    /// A camera on asked for while the app is away; it waits for the return.
    camera_held: bool,
    /// Switches to "camera on" that have not come back: the user may still be asked for it.
    starting: u32,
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

    /// The camera switch to pass on now. While the app is away the system starts no camera:
    /// "on" is only remembered until it is back.
    fn order_camera(&mut self, camera: Option<bool>) -> Option<bool> {
        match camera {
            Some(true) if self.background => {
                self.camera_held = true;
                None
            }
            Some(true) => {
                self.camera_held = false;
                self.starting += 1;
                camera
            }
            Some(false) => {
                self.camera_held = false;
                camera
            }
            None => None,
        }
    }

    /// A camera that is wanted and still to come: after the user's answer, or once the app is
    /// back.
    fn camera_held(&self) -> bool {
        self.wish.camera && !self.real.camera && (self.background || self.starting > 0)
    }

    /// Tells the computer what the call sends, once it has followed the last switch or was not
    /// able to.
    fn follow(&mut self, own_device: &str, now: Instant) -> Vec<Task> {
        let mut real = self.real;
        // It is not given up, and the computer can still call it off.
        real.camera |= self.camera_held();
        let followed =
            real == self.wish || now.saturating_duration_since(self.switched) >= FOLLOWS_WITHIN;
        if !self.started || !followed {
            return Vec::new();
        }
        // What did not come is not waited for with the next switch.
        self.wish = real;
        if self.sends == real {
            return Vec::new();
        }
        self.sends = real;
        vec![self.state(own_device, now)]
    }

    fn start(&mut self, own_device: &str, now: Instant) -> Vec<Task> {
        self.started = true;
        self.switched = now;
        self.sends = self.wish;
        let camera = self.order_camera(self.wish.camera.then_some(true));
        vec![
            Task::Switch {
                microphone: self.wish.microphone.then_some(true),
                camera,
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
            let camera = work.order_camera(control.camera);
            if control.microphone.is_none() && camera.is_none() {
                return Vec::new();
            }
            return vec![Task::Switch {
                microphone: control.microphone,
                camera,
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
            camera_held: false,
            starting: 0,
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
                let camera = work.order_camera(camera);
                vec![Task::Switch { microphone, camera }]
            }
            _ => Vec::new(),
        }
    }

    /// Whether the camera of `request_id` may still be turned on: asked again once the user
    /// has answered, by when the computer may have called it off, or gone.
    pub fn wants_camera(&self, request_id: &str) -> bool {
        self.work.as_ref().is_some_and(|work| {
            work.request.id == request_id && work.started && work.wish.camera && !work.background
        })
    }

    /// A "camera on" of [`Task::Switch`] came back, `failed` if the camera did not come on.
    #[must_use]
    pub fn camera_done(&mut self, request_id: &str, failed: bool, now: Instant) -> Vec<Task> {
        let Some(work) = self
            .work
            .as_mut()
            .filter(|work| work.request.id == request_id)
        else {
            return Vec::new();
        };
        work.starting = work.starting.saturating_sub(1);
        // The call still has to show what came of it.
        work.switched = now;
        // Away, the system may be why: it is tried again on return.
        if !failed || work.starting > 0 || work.background {
            return Vec::new();
        }
        work.wish.camera = work.real.camera;
        work.follow(&self.own_device, now)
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

    /// Diddy went to the background, where the system pauses the camera, or came back, where a
    /// camera that is wanted and not on is started (again).
    #[must_use]
    pub fn set_background(&mut self, background: bool, now: Instant) -> Vec<Task> {
        match &mut self.work {
            Some(work) if work.background != background => {
                work.background = background;
                let mut tasks = Vec::new();
                if work.joined.is_some() {
                    tasks.push(work.state(&self.own_device, now));
                }
                if !background
                    && work.started
                    && work.wish.camera
                    && (work.camera_held || !work.real.camera)
                {
                    work.camera_held = false;
                    work.switched = now;
                    tasks.push(Task::Switch {
                        microphone: None,
                        camera: work.order_camera(Some(true)),
                    });
                }
                tasks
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
        let _ = phone.camera_done("r1", false, now);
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

    const CAMERA_ON: Task = Task::Switch {
        microphone: None,
        camera: Some(true),
    };

    const WITHOUT_CAMERA: CompanionMedia = CompanionMedia {
        camera: false,
        ..BOTH
    };

    /// At work with the microphone only.
    fn without_camera(now: Instant) -> PhoneRole {
        let mut phone = at_work(now);
        let _ = phone.observe(BOTH, true, now);
        let _ = phone.control(control(json!({ "camera": false })), now);
        let _ = phone.observe(WITHOUT_CAMERA, true, now);
        phone
    }

    #[test]
    fn a_camera_asked_for_in_the_background_starts_on_return() {
        let now = Instant::now();
        let mut phone = without_camera(now);
        let _ = phone.set_background(true, now);
        assert!(
            phone
                .control(control(json!({ "camera": true })), now)
                .is_empty()
        );
        // However long it takes, it is not reported as failed.
        let later = now + FOLLOWS_WITHIN * 10;
        let _ = phone.observe(WITHOUT_CAMERA, true, later);
        let tasks = phone.tick(later);
        assert!(told(&tasks).iter().all(|state| state["camera"] == true));
        assert!(!phone.wants_camera("r1"));
        assert!(phone.view().work.unwrap().sends.camera);
        let tasks = phone.set_background(false, later);
        assert!(tasks.contains(&CAMERA_ON));
        assert!(phone.wants_camera("r1"));
    }

    #[test]
    fn a_camera_called_off_in_the_background_stays_off() {
        let now = Instant::now();
        let mut phone = without_camera(now);
        let _ = phone.set_background(true, now);
        let _ = phone.control(control(json!({ "camera": true })), now);
        let tasks = phone.control(control(json!({ "camera": false })), now);
        assert_eq!(
            tasks,
            [Task::Switch {
                microphone: None,
                camera: Some(false)
            }]
        );
        let tasks = phone.set_background(false, now);
        assert!(!tasks.iter().any(|task| matches!(task, Task::Switch { .. })));
        assert!(!phone.wants_camera("r1"));
    }

    #[test]
    fn a_start_the_background_interrupted_is_tried_again() {
        let now = Instant::now();
        let mut phone = without_camera(now);
        assert_eq!(
            phone.control(control(json!({ "camera": true })), now).len(),
            1
        );
        let _ = phone.set_background(true, now);
        assert!(phone.camera_done("r1", true, now).is_empty());
        let _ = phone.tick(now + FOLLOWS_WITHIN);
        assert!(phone.set_background(false, now).contains(&CAMERA_ON));
    }

    #[test]
    fn the_camera_waits_for_the_users_answer_and_a_refusal_is_told_at_once() {
        let now = Instant::now();
        let mut phone = without_camera(now);
        let _ = phone.control(control(json!({ "camera": true })), now);
        let later = now + FOLLOWS_WITHIN * 3;
        let _ = phone.observe(WITHOUT_CAMERA, true, later);
        assert!(phone.wants_camera("r1"));
        assert!(phone.view().work.unwrap().sends.camera);
        let tasks = phone.camera_done("r1", true, later);
        assert_eq!(told(&tasks)[0]["camera"], false);
        assert!(!phone.wants_camera("r1"));
    }

    #[test]
    fn a_phone_that_has_left_wants_no_camera() {
        let now = Instant::now();
        let mut phone = without_camera(now);
        let _ = phone.control(control(json!({ "camera": true })), now);
        let _ = phone.leave();
        assert!(!phone.wants_camera("r1"));
        assert!(phone.camera_done("r1", false, now).is_empty());
    }
}
