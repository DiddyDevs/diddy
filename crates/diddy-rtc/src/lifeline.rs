//! Our own membership, and the delayed leave that takes it out of the room when we no longer can
//! (PROTOCOL.md 1.7 and 2.2).
//!
//! The homeserver holds a leave event that it sends 30 seconds after we last reported. It is there
//! before our membership is, so a crash at any moment leaves nobody behind in the call. Its fate
//! is never guessed while the server can be asked: a restart that finds it gone says whether we
//! are still in the call.
//!
//! The machine speaks of a join and a leave; the session makes events of them. It relies on every
//! request being answered at some point, if only by a timeout of the driver, except when leaving.

use std::time::Duration;

use crate::members::{Format, Member};
use crate::port::{Failure, Now, Reply};

/// How long after our last report the homeserver sends our leave.
pub const LEAVE_AFTER: Duration = Duration::from_secs(30);
pub const RESTART_EVERY: Duration = Duration::from_secs(5);
/// Leaving is over after this long, whatever the server says.
pub const LEAVE_WITHIN: Duration = Duration::from_secs(45);
/// Changes to the content of our membership within this time become one event.
pub const MERGE: Duration = Duration::from_secs(2);

const MINUTE: Duration = Duration::from_secs(60);
/// How long a sticky event can last at most.
const STICKY_LIFE: Duration = Duration::from_secs(60 * 60);
const STICKY_REFRESH: Duration = Duration::from_secs(45 * 60);
const STATE_LIFE: Duration = Duration::from_secs(4 * 60 * 60);
const STATE_REFRESH: Duration = Duration::from_secs(60 * 60);
/// Without a delayed leave only the end of its life removes a membership.
const SHORT_LIFE: Duration = MINUTE.saturating_mul(5);
const SHORT_REFRESH: Duration = MINUTE.saturating_mul(2);
/// If the room does not show our membership after this long, it is sent again: it may have been
/// removed before we heard of it.
const SHOWN_WITHIN: Duration = Duration::from_secs(15);
/// Joining again after our membership vanished, at most this often.
const REJOIN_EVERY: Duration = Duration::from_secs(5);

/// Names a request of the lifeline until it is answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ask(pub u32);

/// Something to ask of the homeserver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifelineStep {
    /// [`Request::Schedule`](crate::port::Request::Schedule) with our leave event.
    Schedule {
        after: Duration,
    },
    /// Send our membership as it is to be now.
    Join {
        /// `created_ts` of the pre-2026 format; none on the first event of a join.
        created_at_ms: Option<u64>,
        /// `expires` of the pre-2026 format, which counts from the time above, or how long the
        /// event sticks.
        lasts: Duration,
    },
    Restart {
        delay_id: String,
    },
    SendNow {
        delay_id: String,
    },
    Cancel {
        delay_id: String,
    },
    /// Send our leave event. It has to stick for as long as a membership can, an hour.
    Leave,
}

#[derive(Clone, Debug)]
pub struct Lifeline {
    format: Format,
    asked: u32,
    wake: Option<Duration>,

    /// The longest delay that the server is known to take; none if it has no delayed events.
    delay: Option<Duration>,
    armed: Option<Armed>,
    /// Delayed leaves that another one replaced. They have to be gone before we join again.
    replaced: Vec<Armed>,
    /// Schedule, restart, send and cancel go one at a time, beside the events.
    delay_request: Option<(Ask, DelayRequest, Now)>,
    delay_at: Duration,
    schedule_failures: u32,
    cancel_failures: u32,
    /// When to replace the delayed leave by one that newcomers of the room can read.
    renew_at: Option<Duration>,

    event_request: Option<(Ask, EventRequest)>,
    event_at: Duration,
    event_failures: u32,
    wanted: Option<Wanted>,
    refresh_at: Option<Duration>,
    joined_at: Option<Duration>,
    /// Our membership may be in the room.
    in_room: bool,
    event_id: Option<String>,
    created_at_ms: Option<u64>,
    /// When the stickiness of what we sent ends.
    sticks_until_ms: u64,
    /// The membership of this device that the room shows.
    visible: Option<String>,
    /// Those of earlier joins, which the room may still show.
    earlier: Vec<String>,
    /// The room has shown the membership of this join.
    seen: bool,
    seen_by: Option<Duration>,

    refused: bool,
    leave_by: Option<Duration>,
    over: bool,
}

/// A leave that the homeserver holds.
#[derive(Clone, Debug)]
struct Armed {
    id: String,
    delay: Duration,
    /// When we asked for the last time that is known to have worked: it is not sent before this
    /// and the delay are over.
    since: Now,
    /// If nothing stops it, it was sent by then.
    sent_by: Duration,
    restart_at: Duration,
    /// Sending it was tried.
    tried: bool,
}

impl Armed {
    /// Whether it may have been sent. A computer that slept notices by the wall clock only.
    fn is_overdue(&self, now: Now) -> bool {
        now.running >= self.since.running + self.delay
            || now.wall_ms >= self.since.wall_ms.saturating_add(millis(self.delay))
    }

    fn restart_every(&self) -> Duration {
        RESTART_EVERY.min(self.delay / 2)
    }
}

/// Our membership is to be sent.
#[derive(Clone, Copy, Debug)]
struct Wanted {
    /// The delayed leave has to be there after this moment, or we could announce ourselves again
    /// with nothing to take it back.
    since: Duration,
    at: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DelayRequest {
    Schedule(Duration),
    Restart,
    SendNow,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EventRequest {
    Join { short: bool, since: Duration },
    Leave,
}

impl Lifeline {
    /// Starts to join; [`Lifeline::time`] says what to do first.
    pub fn new(format: Format, now: Now) -> Self {
        Self {
            format,
            asked: 0,
            wake: Some(now.running),
            delay: Some(LEAVE_AFTER),
            armed: None,
            replaced: Vec::new(),
            delay_request: None,
            delay_at: now.running,
            schedule_failures: 0,
            cancel_failures: 0,
            renew_at: None,
            event_request: None,
            event_at: now.running,
            event_failures: 0,
            wanted: Some(Wanted {
                since: now.running,
                at: now.running,
            }),
            refresh_at: None,
            joined_at: None,
            in_room: false,
            event_id: None,
            created_at_ms: None,
            sticks_until_ms: 0,
            visible: None,
            earlier: Vec::new(),
            seen: false,
            seen_by: None,
            refused: false,
            leave_by: None,
            over: false,
        }
    }

    /// The event of our membership, once the server took it.
    pub fn event_id(&self) -> Option<&str> {
        self.event_id.as_deref()
    }

    /// The room does not let us into the call. What is left of us is being removed.
    pub fn is_refused(&self) -> bool {
        self.refused
    }

    /// We have left, or tried for long enough.
    pub fn is_over(&self) -> bool {
        self.over
    }

    pub fn next_change(&self) -> Option<Duration> {
        self.wake
    }

    /// Time has passed, see [`Lifeline::next_change`].
    pub fn time(&mut self, now: Now) -> Vec<(Ask, LifelineStep)> {
        self.go(now)
    }

    /// What our membership says changed, such as our camera or our media server.
    pub fn changed(&mut self, now: Now) -> Vec<(Ask, LifelineStep)> {
        // The first event is made when it is sent, and says what is right then.
        if self.leave_by.is_none() && self.in_room {
            self.want(now.running, now.running + MERGE);
        }
        self.go(now)
    }

    /// Somebody joined the room who cannot read an encrypted leave from before that.
    pub fn renew(&mut self, now: Now) -> Vec<(Ask, LifelineStep)> {
        if self.armed.is_some() && self.leave_by.is_none() {
            self.renew_at.get_or_insert(now.running + MERGE);
        }
        self.go(now)
    }

    /// The membership with our member id that the room shows now, if any.
    pub fn room(&mut self, ours: Option<&Member>, now: Now) -> Vec<(Ask, LifelineStep)> {
        self.visible = ours.map(|member| member.event_id.clone());
        match ours {
            Some(member) if self.in_room && !self.earlier.contains(&member.event_id) => {
                self.seen = true;
                self.seen_by = None;
                if self.format == Format::State {
                    self.created_at_ms = Some(member.joined_at_ms);
                }
            }
            Some(member) if !self.in_room && self.leave_by.is_none() => {
                // Left over from a crash: in the old format all joins have the same id.
                self.earlier = vec![member.event_id.clone()];
            }
            Some(_) => {}
            None if self.seen && self.leave_by.is_none() => self.join_again(now),
            None => {}
        }
        self.go(now)
    }

    /// Leaves the call, at whatever point joining is.
    pub fn leave(&mut self, now: Now) -> Vec<(Ask, LifelineStep)> {
        self.start_leaving(now);
        self.go(now)
    }

    pub fn answer(
        &mut self,
        ask: Ask,
        result: Result<Reply, Failure>,
        now: Now,
    ) -> Vec<(Ask, LifelineStep)> {
        if let Some((_, request, sent)) = self.delay_request.take_if(|(it, ..)| *it == ask) {
            match request {
                DelayRequest::Schedule(delay) => self.scheduled(delay, result, sent, now),
                DelayRequest::Restart => self.restarted(result, sent, now),
                DelayRequest::SendNow => self.sent_now(&result),
                DelayRequest::Cancel => self.cancelled(&result, now),
            }
        } else if let Some((_, request)) = self.event_request.take_if(|(it, _)| *it == ask) {
            match request {
                EventRequest::Join { short, since } => self.joined(result, short, since, now),
                EventRequest::Leave => self.left(result.err(), now),
            }
        }
        self.go(now)
    }

    fn want(&mut self, since: Duration, at: Duration) {
        let wanted = self.wanted.get_or_insert(Wanted { since, at });
        wanted.at = wanted.at.min(at);
        if let Some(armed) = &mut self.armed {
            armed.restart_at = armed.restart_at.min(wanted.at);
        }
    }

    /// Our membership is gone although we did not leave. The new one starts from nothing.
    fn join_again(&mut self, now: Now) {
        self.earlier = self.visible.iter().chain(&self.event_id).cloned().collect();
        self.seen = false;
        self.seen_by = None;
        self.created_at_ms = None;
        self.refresh_at = None;
        let earliest = self.joined_at.map_or(now.running, |at| at + REJOIN_EVERY);
        self.want(now.running, earliest.max(now.running));
    }

    fn start_leaving(&mut self, now: Now) {
        if self.leave_by.is_some() {
            return;
        }
        self.leave_by = Some(now.running + LEAVE_WITHIN);
        self.wanted = None;
        self.refresh_at = None;
        self.seen_by = None;
        self.renew_at = None;
        self.delay_at = now.running;
        self.event_at = now.running;
        // Nothing depends on these any more, so leaving does not wait for them.
        self.delay_request.take_if(|(_, request, _)| {
            matches!(request, DelayRequest::Restart | DelayRequest::Cancel)
        });
    }

    fn scheduled(&mut self, delay: Duration, result: Result<Reply, Failure>, sent: Now, now: Now) {
        let failure = match result {
            Ok(Reply::Scheduled { delay_id }) => {
                self.schedule_failures = 0;
                self.renew_at = None;
                let new = Armed {
                    id: delay_id,
                    delay,
                    since: sent,
                    sent_by: now.running + delay,
                    restart_at: sent.running + RESTART_EVERY.min(delay / 2),
                    tried: false,
                };
                self.replaced.extend(self.armed.replace(new));
                return;
            }
            Ok(_) => Failure::Refused("not an answer to this".to_owned()),
            Err(failure) => failure,
        };
        match failure {
            Failure::TooLong { most } => {
                let shorter = most.filter(|most| *most < delay).unwrap_or(delay / 2);
                self.delay = Some(shorter).filter(|delay| *delay > RESTART_EVERY);
            }
            Failure::Limited(_) | Failure::Unreachable(_) => {
                self.schedule_failures += 1;
                self.delay_at = now.running + pause(self.schedule_failures, Some(&failure));
            }
            // The one we have keeps working.
            _ if self.armed.is_some() => self.renew_at = None,
            _ => self.delay = None,
        }
    }

    fn restarted(&mut self, result: Result<Reply, Failure>, sent: Now, now: Now) {
        let Some(armed) = &mut self.armed else {
            return;
        };
        let overdue = armed.is_overdue(now);
        armed.sent_by = now.running + armed.delay;
        match result {
            Ok(_) => armed.since = sent,
            Err(Failure::Gone) => {
                self.armed = None;
                // Before its time it was lost, and we are still in the call. Afterwards it was
                // sent, and we are not.
                if overdue && self.in_room {
                    self.join_again(now);
                }
            }
            Err(failure @ (Failure::Limited(_) | Failure::Unreachable(_))) => {
                let next = now.running + armed.restart_every();
                armed.restart_at = match failure {
                    Failure::Limited(_) => next.max(now.running + pause(1, Some(&failure))),
                    _ => next,
                };
                if overdue {
                    self.replaced.extend(self.armed.take());
                    if self.in_room {
                        self.join_again(now);
                    }
                }
            }
            Err(_) => {
                self.delay = None;
                self.replaced.extend(self.armed.take());
                if self.in_room {
                    self.want(now.running, now.running);
                }
            }
        }
    }

    fn sent_now(&mut self, result: &Result<Reply, Failure>) {
        match result {
            Ok(_) => {
                self.armed = None;
                self.in_room = false;
            }
            Err(Failure::Gone) => self.armed = None,
            // The leave event itself goes next, and then this one is cancelled.
            Err(_) => {}
        }
    }

    fn cancelled(&mut self, result: &Result<Reply, Failure>, now: Now) {
        if self.replaced.is_empty() {
            return;
        }
        match result {
            Ok(_) => {
                self.replaced.remove(0);
                self.cancel_failures = 0;
            }
            Err(Failure::Gone) => {
                let gone = self.replaced.remove(0);
                self.cancel_failures = 0;
                if gone.is_overdue(now) {
                    self.was_removed(now);
                }
            }
            Err(Failure::Limited(_) | Failure::Unreachable(_)) => {
                self.cancel_failures += 1;
                let wait = pause(self.cancel_failures, result.as_ref().err());
                self.delay_at = now.running + wait;
            }
            Err(_) if self.leave_by.is_some() => {
                self.replaced.remove(0);
            }
            Err(_) => self.delay_at = now.running + RESTART_EVERY,
        }
    }

    /// A delayed leave that we had replaced was sent all the same.
    fn was_removed(&mut self, now: Now) {
        if self.in_room && self.leave_by.is_none() {
            self.join_again(now);
        }
    }

    fn joined(&mut self, result: Result<Reply, Failure>, short: bool, since: Duration, now: Now) {
        match result {
            Ok(reply) => {
                self.event_failures = 0;
                if let Reply::Sent { event_id } = reply {
                    self.seen |= self.visible.as_ref() == Some(&event_id);
                    self.event_id = Some(event_id);
                }
                if self.format == Format::State {
                    self.created_at_ms.get_or_insert(now.wall_ms);
                }
                let after = match self.format {
                    _ if short => SHORT_REFRESH,
                    Format::Sticky => STICKY_REFRESH,
                    Format::State => STATE_REFRESH,
                };
                self.refresh_at = Some(now.running + after);
                self.seen_by = (!self.seen).then_some(now.running + SHOWN_WITHIN);
                // Some servers drop a delayed state event when its state changes.
                if let Some(armed) = &mut self.armed {
                    armed.restart_at = now.running;
                }
            }
            Err(failure @ (Failure::Limited(_) | Failure::Unreachable(_))) => {
                self.event_failures += 1;
                self.event_at = now.running + pause(self.event_failures, Some(&failure));
                if self.leave_by.is_none() {
                    self.wanted = Some(Wanted {
                        since,
                        at: self.event_at,
                    });
                }
            }
            Err(_) => {
                // An earlier event may be there, or one whose answer was lost.
                self.in_room = self.event_id.is_some() || self.event_failures > 0;
                self.refused = true;
                self.start_leaving(now);
            }
        }
    }

    fn left(&mut self, failure: Option<Failure>, now: Now) {
        match failure {
            Some(failure @ (Failure::Limited(_) | Failure::Unreachable(_))) => {
                self.event_failures += 1;
                self.event_at = now.running + pause(self.event_failures, Some(&failure));
            }
            // If the room does not take it from us, there is nothing more to try.
            _ => self.in_room = false,
        }
    }

    /// Does what is due, and notes when to look again.
    fn go(&mut self, now: Now) -> Vec<(Ask, LifelineStep)> {
        let mut steps = Vec::new();
        self.wake = None;
        if self.over {
            return steps;
        }
        if self.leave_by.is_some() {
            self.go_leaving(now, &mut steps);
        } else {
            self.go_staying(now, &mut steps);
        }
        steps
    }

    fn go_staying(&mut self, now: Now, steps: &mut Vec<(Ask, LifelineStep)>) {
        // Whatever could not be cancelled was sent by now.
        let before = self.replaced.len();
        self.replaced.retain(|old| now.running < old.sent_by);
        if self.replaced.len() < before {
            self.cancel_failures = 0;
            self.was_removed(now);
        }
        for index in 0..self.replaced.len() {
            self.wake_at(self.replaced[index].sent_by);
        }
        if let Some(at) = self.seen_by.into_iter().chain(self.refresh_at).min()
            && self.is_due(at, now)
        {
            self.seen_by = None;
            self.refresh_at = None;
            self.want(now.running, now.running);
        }
        if self.delay_request.is_none()
            && let Some(request) = self.next_delay_request(now)
        {
            self.ask_delay(request, now, steps);
        }
        if let Some(wanted) = self.wanted
            && self.event_request.is_none()
            && self.may_join(wanted, now)
            && self.is_due(wanted.at.max(self.event_at), now)
        {
            self.join(wanted, now, steps);
        }
    }

    fn next_delay_request(&mut self, now: Now) -> Option<DelayRequest> {
        if let Some(at) = self.armed.as_ref().map(|armed| armed.restart_at)
            && self.is_due(at, now)
        {
            return Some(DelayRequest::Restart);
        }
        if !self.replaced.is_empty() {
            let due = self.is_due(self.delay_at, now);
            return due.then_some(DelayRequest::Cancel);
        }
        let delay = self.delay?;
        let at = match (&self.armed, self.renew_at) {
            (None, _) => self.delay_at,
            (Some(_), Some(at)) => at.max(self.delay_at),
            (Some(_), None) => return None,
        };
        let due = self.is_due(at, now);
        due.then_some(DelayRequest::Schedule(delay))
    }

    /// Whether something will take our membership back if we no longer can, or nothing ever will.
    fn may_join(&self, wanted: Wanted, now: Now) -> bool {
        let guarded = match &self.armed {
            Some(armed) => armed.since.running >= wanted.since && !armed.is_overdue(now),
            None => self.delay.is_none() || self.schedule_failures > 0,
        };
        // A leave from before would take the new membership out of the room.
        guarded && self.replaced.is_empty()
    }

    fn join(&mut self, wanted: Wanted, now: Now, steps: &mut Vec<(Ask, LifelineStep)>) {
        let short = self.armed.is_none();
        let lasts = match self.format {
            Format::Sticky => {
                // Of two events the one that sticks longer counts, not the later one.
                let left = self.sticks_until_ms.saturating_sub(now.wall_ms);
                let left = Duration::from_millis(left) + Duration::from_secs(1);
                let life = if short {
                    SHORT_LIFE.max(left)
                } else {
                    STICKY_LIFE
                };
                life.min(STICKY_LIFE)
            }
            Format::State => {
                let life = if short { SHORT_LIFE } else { STATE_LIFE };
                let created = self.created_at_ms.unwrap_or(now.wall_ms);
                life + Duration::from_millis(now.wall_ms.saturating_sub(created))
            }
        };
        self.sticks_until_ms = now.wall_ms.saturating_add(millis(lasts));
        self.wanted = None;
        self.seen_by = None;
        self.refresh_at = None;
        self.in_room = true;
        self.joined_at = Some(now.running);
        let step = LifelineStep::Join {
            created_at_ms: self.created_at_ms,
            lasts,
        };
        let since = wanted.since;
        self.ask_event(EventRequest::Join { short, since }, step, steps);
    }

    fn go_leaving(&mut self, now: Now, steps: &mut Vec<(Ask, LifelineStep)>) {
        if let Some(at) = self.leave_by
            && self.is_due(at, now)
        {
            self.over = true;
            self.wake = None;
            return;
        }
        // While a join is under way, a leave could overtake it.
        if self.in_room && self.event_request.is_none() {
            let request = self.delay_request.as_ref().map(|(_, request, _)| *request);
            if request.is_none() && self.armed.as_ref().is_some_and(|armed| !armed.tried) {
                self.ask_delay(DelayRequest::SendNow, now, steps);
            } else if request != Some(DelayRequest::SendNow) && self.is_due(self.event_at, now) {
                self.ask_event(EventRequest::Leave, LifelineStep::Leave, steps);
            }
        }
        if !self.in_room {
            self.replaced.extend(self.armed.take());
        }
        if self.delay_request.is_none()
            && !self.replaced.is_empty()
            && self.is_due(self.delay_at, now)
        {
            self.ask_delay(DelayRequest::Cancel, now, steps);
        }
        if !self.in_room && self.delay_request.is_none() && self.replaced.is_empty() {
            self.over = true;
            self.wake = None;
        }
    }

    fn ask_delay(&mut self, request: DelayRequest, now: Now, steps: &mut Vec<(Ask, LifelineStep)>) {
        let step = match request {
            DelayRequest::Schedule(after) => LifelineStep::Schedule { after },
            DelayRequest::Restart | DelayRequest::SendNow => {
                let Some(armed) = &mut self.armed else {
                    return;
                };
                armed.restart_at = now.running + armed.restart_every();
                armed.tried = request == DelayRequest::SendNow;
                let delay_id = armed.id.clone();
                if armed.tried {
                    LifelineStep::SendNow { delay_id }
                } else {
                    LifelineStep::Restart { delay_id }
                }
            }
            DelayRequest::Cancel => {
                let Some(old) = self.replaced.first() else {
                    return;
                };
                let delay_id = old.id.clone();
                LifelineStep::Cancel { delay_id }
            }
        };
        let ask = self.next_ask();
        self.delay_request = Some((ask, request, now));
        steps.push((ask, step));
    }

    fn ask_event(
        &mut self,
        request: EventRequest,
        step: LifelineStep,
        steps: &mut Vec<(Ask, LifelineStep)>,
    ) {
        let ask = self.next_ask();
        self.event_request = Some((ask, request));
        steps.push((ask, step));
    }

    fn next_ask(&mut self) -> Ask {
        self.asked += 1;
        Ask(self.asked)
    }

    fn is_due(&mut self, at: Duration, now: Now) -> bool {
        let due = at <= now.running;
        if !due {
            self.wake_at(at);
        }
        due
    }

    fn wake_at(&mut self, at: Duration) {
        self.wake = Some(self.wake.map_or(at, |wake| wake.min(at)));
    }
}

/// How long to wait before the next try, after this many failures in a row.
pub(crate) fn pause(failures: u32, why: Option<&Failure>) -> Duration {
    const LONGEST: Duration = Duration::from_secs(30);
    const LONGEST_ASKED: Duration = Duration::from_secs(10 * 60);
    let doubled = 1 << failures.saturating_sub(1).min(5);
    let pause = Duration::from_secs(doubled).min(LONGEST);
    match why {
        Some(Failure::Limited(Some(asked))) => pause.max((*asked).min(LONGEST_ASKED)),
        _ => pause,
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod spec;
#[cfg(test)]
mod tests;
