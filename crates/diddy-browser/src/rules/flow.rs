//! What the page does when: clicks, answers of the server and updates of the
//! open room, which arrive in any order. [`Flow::on`] takes one event and says
//! what has to be done about it; the GPUI and SDK glue does nothing else. The
//! rules it keeps are in `flow/spec.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use diddy_i18n::t;

use super::keys::outgoing;
use super::login::{self, Problem, Request};
use super::recovery;

#[cfg(test)]
mod spec;

/// A typed secret, kept out of every log.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(pub String);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("…")
    }
}

/// Which page is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Asking whether this tab may run, and restoring the session.
    Starting,
    /// Another tab holds the session's stores.
    Blocked,
    SignedOut {
        /// Why one is here, if not by choice.
        notice: Option<String>,
        problem: Option<Problem>,
    },
    SigningIn {
        server: String,
    },
    SignedIn(Session),
    /// The stored session cannot be opened.
    Broken(String),
    /// Forgetting the session; the page loads anew when that is done.
    Leaving,
}

/// What there is to a signed-in session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    pub open: Option<Open>,
    /// Text typed but not sent, for each room.
    pub drafts: BTreeMap<String, String>,
    /// The end of the open room is on screen and the tab in front.
    pub looking: bool,
    /// Older messages may be unreadable until the recovery key is entered.
    pub needs_recovery: bool,
    pub recovery: Option<RecoveryForm>,
    /// "Sign out?" is being asked.
    pub confirming: bool,
}

/// The room on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Open {
    pub room: String,
    /// Tells this opening of a room from every other, so that what was asked
    /// for an earlier one is not taken for it.
    pub ticket: u64,
    /// The first messages are not there yet.
    pub loading: bool,
    /// Older messages are being fetched.
    pub paging: bool,
    /// The last fetch failed: only scrolling tries again.
    pub paging_failed: bool,
    pub reached_start: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecoveryForm {
    pub busy: bool,
    pub problem: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// This tab may run. `stored`: there is a session to restore. `ended`:
    /// the last one was closed by the server.
    Unlocked {
        stored: bool,
        ended: bool,
    },
    /// Another tab has the session.
    Refused,
    /// "Retry" on the other-tab page.
    Retry,
    Restored,
    RestoreFailed(String),
    LoginSubmitted {
        server: String,
        username: String,
        password: Secret,
    },
    LoginEdited,
    LoggedIn,
    LoginFailed(String),
    /// A room was chosen.
    Open(String),
    /// Back to the list.
    Close,
    /// The rooms there are now.
    Rooms(BTreeSet<String>),
    /// Messages of an opened room arrived.
    Timeline {
        ticket: u64,
    },
    /// The top of the loaded messages is in view; `scrolled` if by hand.
    PageWanted {
        scrolled: bool,
    },
    PageDone {
        ticket: u64,
        reached_start: bool,
        failed: bool,
    },
    Typed(String),
    /// Enter, with what the composer holds.
    Send(String),
    /// The message could not even be queued.
    SendRejected {
        room: String,
        text: String,
    },
    Looking(bool),
    NeedsRecovery(bool),
    RecoveryOpened,
    RecoveryClosed,
    RecoverySubmitted(Secret),
    Recovered(Result<(), String>),
    SignOutClicked,
    SignOutCancelled,
    SignOutConfirmed,
    /// The server no longer knows the session.
    SessionEnded,
    /// "Sign out" on the page of a session that cannot be opened.
    Forget,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    /// Ask for the tab's lock and look for a stored session.
    Unlock,
    Restore,
    Login {
        homeserver: String,
        username: String,
        password: Secret,
    },
    OpenRoom {
        room: String,
        ticket: u64,
    },
    /// Stop the tasks of the opened room.
    CloseRoom {
        ticket: u64,
    },
    Paginate {
        ticket: u64,
    },
    Send {
        ticket: u64,
        room: String,
        text: String,
    },
    MarkRead {
        ticket: u64,
    },
    /// Put this into the composer.
    Compose(String),
    Recover(Secret),
    /// Forget the session and load the page anew. `logout`: tell the server.
    /// `ended`: say there that the session ended.
    Leave {
        logout: bool,
        ended: bool,
    },
}

#[derive(Clone, Debug)]
pub struct Flow {
    pub phase: Phase,
    /// Rooms opened so far.
    opened: u64,
}

impl Flow {
    pub fn start() -> (Self, Vec<Effect>) {
        let flow = Self {
            phase: Phase::Starting,
            opened: 0,
        };
        (flow, vec![Effect::Unlock])
    }

    pub fn session(&self) -> Option<&Session> {
        match &self.phase {
            Phase::SignedIn(session) => Some(session),
            _ => None,
        }
    }

    pub fn open(&self) -> Option<&Open> {
        self.session()?.open.as_ref()
    }

    pub fn on(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        match (&mut self.phase, event) {
            (Phase::Starting, Event::Unlocked { stored: true, .. }) => {
                effects.push(Effect::Restore);
            }
            (Phase::Starting, Event::Unlocked { ended, .. }) => {
                self.phase = Phase::SignedOut {
                    notice: ended.then(|| t!("Your session has ended. Sign in again.").to_owned()),
                    problem: None,
                };
            }
            (Phase::Starting, Event::Refused) => self.phase = Phase::Blocked,
            (Phase::Blocked, Event::Retry) => {
                self.phase = Phase::Starting;
                effects.push(Effect::Unlock);
            }
            (Phase::Starting, Event::Restored) | (Phase::SigningIn { .. }, Event::LoggedIn) => {
                self.phase = Phase::SignedIn(Session::default());
            }
            (Phase::Starting, Event::RestoreFailed(why)) => self.phase = Phase::Broken(why),
            (
                Phase::SignedOut { problem, .. },
                Event::LoginSubmitted {
                    server,
                    username,
                    password,
                },
            ) => match login::request(&server, &username, &password.0) {
                Ok(Request {
                    homeserver,
                    username,
                    password,
                }) => {
                    self.phase = Phase::SigningIn {
                        server: homeserver.clone(),
                    };
                    effects.push(Effect::Login {
                        homeserver,
                        username,
                        password: Secret(password),
                    });
                }
                Err(wrong) => *problem = Some(wrong),
            },
            (Phase::SignedOut { problem, .. }, Event::LoginEdited) => *problem = None,
            (Phase::SigningIn { server }, Event::LoginFailed(error)) => {
                let problem = login::problem(&error, server);
                self.phase = Phase::SignedOut {
                    notice: None,
                    problem: Some(problem),
                };
            }
            (Phase::Starting | Phase::SignedIn(_), Event::SessionEnded) => {
                self.leave(false, true, &mut effects);
            }
            (Phase::SignedIn(session), Event::SignOutConfirmed) if session.confirming => {
                self.leave(true, false, &mut effects);
            }
            (Phase::Broken(_), Event::Forget) => self.leave(true, false, &mut effects),
            (Phase::SignedIn(session), event) => {
                session.on(event, &mut self.opened, &mut effects);
            }
            // Late answers and clicks on a page that is gone.
            _ => {}
        }
        effects
    }

    fn leave(&mut self, logout: bool, ended: bool, effects: &mut Vec<Effect>) {
        if let Some(open) = self.open() {
            effects.push(Effect::CloseRoom {
                ticket: open.ticket,
            });
        }
        self.phase = Phase::Leaving;
        effects.push(Effect::Leave { logout, ended });
    }
}

impl Session {
    fn on(&mut self, event: Event, opened: &mut u64, effects: &mut Vec<Effect>) {
        match event {
            Event::Open(room) => self.open_room(room, opened, effects),
            Event::Close => self.close(effects),
            Event::Rooms(rooms) => {
                if self
                    .open
                    .as_ref()
                    .is_some_and(|open| !rooms.contains(&open.room))
                {
                    self.close(effects);
                }
            }
            Event::Timeline { ticket } => {
                if let Some(open) = self.opened_as(ticket) {
                    open.loading = false;
                    self.mark_read(effects);
                }
            }
            Event::PageWanted { scrolled } => {
                if let Some(open) = &mut self.open
                    && !open.loading
                    && !open.paging
                    && !open.reached_start
                    && (scrolled || !open.paging_failed)
                {
                    open.paging = true;
                    open.paging_failed = false;
                    effects.push(Effect::Paginate {
                        ticket: open.ticket,
                    });
                }
            }
            Event::PageDone {
                ticket,
                reached_start,
                failed,
            } => {
                if let Some(open) = self.opened_as(ticket) {
                    open.paging = false;
                    open.paging_failed = failed;
                    open.reached_start = reached_start;
                }
            }
            Event::Typed(text) => {
                if let Some(open) = &self.open {
                    if text.is_empty() {
                        self.drafts.remove(&open.room);
                    } else {
                        self.drafts.insert(open.room.clone(), text);
                    }
                }
            }
            Event::Send(text) => {
                // While loading there is no timeline to send with yet.
                if let Some(open) = &self.open
                    && !open.loading
                    && let Some(text) = outgoing(&text)
                {
                    self.drafts.remove(&open.room);
                    effects.push(Effect::Send {
                        ticket: open.ticket,
                        room: open.room.clone(),
                        text,
                    });
                    effects.push(Effect::Compose(String::new()));
                }
            }
            Event::SendRejected { room, text } => {
                if !self.drafts.contains_key(&room) {
                    if self.open.as_ref().is_some_and(|open| open.room == room) {
                        effects.push(Effect::Compose(text.clone()));
                    }
                    self.drafts.insert(room, text);
                }
            }
            Event::Looking(looking) => {
                let looked = std::mem::replace(&mut self.looking, looking);
                if looking && !looked {
                    self.mark_read(effects);
                }
            }
            Event::NeedsRecovery(needed) => {
                self.needs_recovery = needed;
                // Verified from another device while the form is open.
                if !needed && !self.recovery.as_ref().is_some_and(|form| form.busy) {
                    self.recovery = None;
                }
            }
            Event::RecoveryOpened => {
                if self.needs_recovery && self.recovery.is_none() {
                    self.recovery = Some(RecoveryForm::default());
                }
            }
            Event::RecoveryClosed => {
                if !self.recovery.as_ref().is_some_and(|form| form.busy) {
                    self.recovery = None;
                }
            }
            Event::RecoverySubmitted(typed) => {
                if let Some(form) = &mut self.recovery
                    && !form.busy
                {
                    match recovery::input(&typed.0) {
                        Some(key) => {
                            form.busy = true;
                            form.problem = None;
                            effects.push(Effect::Recover(Secret(key)));
                        }
                        None => {
                            form.problem =
                                Some(t!("Enter your recovery key or passphrase.").to_owned());
                        }
                    }
                }
            }
            Event::Recovered(result) => match result {
                Ok(()) => {
                    self.needs_recovery = false;
                    self.recovery = None;
                }
                Err(why) => {
                    if let Some(form) = &mut self.recovery {
                        form.busy = false;
                        form.problem = Some(why);
                    }
                }
            },
            Event::SignOutClicked => self.confirming = true,
            Event::SignOutCancelled => self.confirming = false,
            _ => {}
        }
    }

    fn opened_as(&mut self, ticket: u64) -> Option<&mut Open> {
        self.open.as_mut().filter(|open| open.ticket == ticket)
    }

    fn open_room(&mut self, room: String, opened: &mut u64, effects: &mut Vec<Effect>) {
        if self.open.as_ref().is_some_and(|open| open.room == room) {
            return;
        }
        self.close(effects);
        *opened += 1;
        effects.push(Effect::OpenRoom {
            room: room.clone(),
            ticket: *opened,
        });
        effects.push(Effect::Compose(
            self.drafts.get(&room).cloned().unwrap_or_default(),
        ));
        self.open = Some(Open {
            room,
            ticket: *opened,
            loading: true,
            paging: false,
            paging_failed: false,
            reached_start: false,
        });
    }

    fn close(&mut self, effects: &mut Vec<Effect>) {
        if let Some(open) = self.open.take() {
            effects.push(Effect::CloseRoom {
                ticket: open.ticket,
            });
        }
    }

    /// Only what somebody sees counts as read.
    fn mark_read(&self, effects: &mut Vec<Effect>) {
        if let Some(open) = &self.open
            && self.looking
            && !open.loading
        {
            effects.push(Effect::MarkRead {
                ticket: open.ticket,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed_in() -> Flow {
        let (mut flow, _) = Flow::start();
        flow.on(Event::Unlocked {
            stored: true,
            ended: false,
        });
        flow.on(Event::Restored);
        flow
    }

    fn submit(server: &str) -> Event {
        Event::LoginSubmitted {
            server: server.into(),
            username: "alex".into(),
            password: Secret("pw".into()),
        }
    }

    #[test]
    fn a_form_with_a_gap_is_not_sent() {
        let (mut flow, _) = Flow::start();
        flow.on(Event::Unlocked {
            stored: false,
            ended: true,
        });
        assert!(flow.on(submit(" ")).is_empty());
        let Phase::SignedOut { notice, problem } = &flow.phase else {
            panic!("{:?}", flow.phase);
        };
        assert!(notice.is_some() && problem.is_some());
        assert_eq!(flow.on(submit("example.org")).len(), 1);
        assert!(matches!(flow.phase, Phase::SigningIn { .. }));
        // A second click while signing in does nothing.
        assert!(flow.on(submit("example.org")).is_empty());
    }

    #[test]
    fn a_failed_page_waits_for_the_user() {
        let mut flow = signed_in();
        flow.on(Event::Open("!a".into()));
        let ticket = flow.open().map_or(0, |open| open.ticket);
        flow.on(Event::Timeline { ticket });
        let page = Event::PageWanted { scrolled: false };
        assert_eq!(flow.on(page.clone()), [Effect::Paginate { ticket }]);
        flow.on(Event::PageDone {
            ticket,
            reached_start: false,
            failed: true,
        });
        assert!(flow.on(page).is_empty());
        assert_eq!(flow.on(Event::PageWanted { scrolled: true }).len(), 1);
    }

    #[test]
    fn a_secret_is_not_printed() {
        assert_eq!(format!("{:?}", Secret("pw".into())), "…");
    }
}
