//! The room's memberships on their way to the running call, see [`crate::membership_hold`].

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use matrix_rtc_core::EventIn;
use matrix_rtc_matrix_sdk::{
    MembershipFilter, refilter_memberships, remove_membership_filter, set_membership_filter,
};
use tracing::info;

use crate::membership_hold::{self, MembershipHold, Slot};

/// Holds the memberships of one call while it exists.
pub struct Memberships(Arc<Filter>);

struct Filter {
    room_id: String,
    started: Instant,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    hold: MembershipHold<EventIn>,
    /// The members whose media arrives.
    sending: BTreeSet<String>,
}

impl Memberships {
    /// For the call about to be joined in `room_id`. There is one call at a time.
    pub fn install(room_id: &str) -> Self {
        let filter = Arc::new(Filter {
            room_id: room_id.to_owned(),
            started: Instant::now(),
            inner: Mutex::default(),
        });
        set_membership_filter(filter.clone());
        Self(filter)
    }

    pub fn set_sending(&self, sending: BTreeSet<String>) {
        let mut inner = self.0.inner.lock().unwrap_or_else(PoisonError::into_inner);
        // Who starts to send changes nothing until a membership lapses.
        let fewer = !inner.sending.is_subset(&sending);
        inner.sending = sending;
        drop(inner);
        if fewer {
            refilter_memberships(&self.0.room_id);
        }
    }
}

impl Drop for Memberships {
    fn drop(&mut self) {
        let filter: Arc<dyn MembershipFilter> = self.0.clone();
        remove_membership_filter(&filter);
    }
}

impl MembershipFilter for Filter {
    fn filter(&self, room_id: &str, events: Vec<EventIn>) -> (Vec<EventIn>, Option<Duration>) {
        if room_id != self.room_id {
            return (events, None);
        }
        let now = self.started.elapsed();
        let state = events
            .into_iter()
            .map(|event| Slot {
                state_key: event.state_key.clone().unwrap_or_default(),
                member: membership_hold::member_of(&event.sender, &event.content),
                event,
            })
            .collect::<Vec<_>>();
        let present = state.iter().filter(|slot| slot.member.is_some()).count();
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Inner { hold, sending } = &mut *inner;
        let (mut events, ask_again) = hold.view(state, sending, now);
        if ask_again.is_some() {
            info!(room = %room_id, present, "a membership is gone, but its media still arrives: holding it");
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64);
        for event in &mut events {
            let member = membership_hold::member_of(&event.sender, &event.content);
            if member.is_some_and(|member| sending.contains(&member)) {
                membership_hold::outlast_our_clock(
                    &mut event.content,
                    event.origin_server_ts,
                    now_ms,
                );
            }
        }
        (events, ask_again.map(|at| at.saturating_sub(now)))
    }
}
