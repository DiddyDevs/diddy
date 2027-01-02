//! A bounded number of requests at a time, and who of those waiting is next.
//!
//! A semaphore serves in the order of arrival. Behind a list or a room that is
//! scrolled or left faster than it loads, that is the wrong one: what is on
//! screen now was asked for last.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::StreamExt as _;
use tokio::sync::oneshot;

/// Which of those waiting gets the next free slot.
#[derive(Clone, Copy)]
pub(crate) enum Order {
    /// Who asked last, as their row is the most likely to still be on screen.
    /// The others are served when no newer one waits.
    NewestFirst,
    Arrival,
}

/// When something was asked for. What waits more than once for it keeps its
/// place: taking a new one each time, it would pass for newer than what was
/// asked for in the meantime.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Place(u64);

impl Place {
    /// Older than all that are taken: for what is tried again and must not hold
    /// up what is asked for the first time.
    pub(crate) const OLDEST: Self = Self(0);

    /// A newer place than all taken so far.
    pub(crate) fn take() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Lets a bounded number of requests run at a time, the others wait in [`Order`].
/// A clone shares the slots.
#[derive(Clone)]
pub(crate) struct Slots(Arc<Mutex<Queue>>);

struct Queue {
    order: Order,
    free: usize,
    /// By their places, the oldest first. Empty while a slot is free.
    waiting: VecDeque<(Place, oneshot::Sender<Slot>)>,
}

/// One of the [`Slots`]; dropping it passes it on.
pub(crate) struct Slot(Option<Arc<Mutex<Queue>>>);

impl Slots {
    pub(crate) fn new(limit: usize, order: Order) -> Self {
        Self(Arc::new(Mutex::new(Queue {
            order,
            free: limit,
            waiting: VecDeque::new(),
        })))
    }

    /// Waits for a slot. Dropping the future gives up the place.
    pub(crate) async fn acquire(&self) -> Result<Slot, oneshot::error::RecvError> {
        self.acquire_at(Place::take()).await
    }

    /// [`Self::acquire`] for what was asked for earlier.
    pub(crate) async fn acquire_at(&self, place: Place) -> Result<Slot, oneshot::error::RecvError> {
        let turn = {
            let mut queue = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if queue.free > 0 {
                queue.free -= 1;
                return Ok(Slot(Some(self.0.clone())));
            }
            let (sender, turn) = oneshot::channel();
            let at = queue.waiting.partition_point(|(other, _)| *other <= place);
            queue.waiting.insert(at, (place, sender));
            turn
        };
        turn.await
    }

    /// Does `work` for each of `items`, in a slot each. All wait at once: if
    /// some only joined when others are done, older requests would get the slots
    /// in between.
    pub(crate) async fn for_each<T, F: Future<Output = ()>>(
        self,
        mut items: Vec<(Place, T)>,
        work: impl Fn(T) -> F,
    ) {
        let (slots, work) = (&self, &work);
        // Backwards, so that the newest get the slots that are free now.
        items.sort_by_key(|(place, _)| *place);
        futures_util::stream::iter(items.into_iter().rev())
            .for_each_concurrent(None::<usize>, |(place, item)| async move {
                let Ok(_slot) = slots.acquire_at(place).await else {
                    return;
                };
                // Boxed, so that the many that wait take little memory.
                Box::pin(work(item)).await;
            })
            .await;
    }

    #[cfg(test)]
    pub(crate) fn available_permits(&self) -> usize {
        self.0.lock().unwrap().free
    }

    #[cfg(test)]
    pub(crate) fn try_acquire_many(&self, count: u32) -> Option<Vec<Slot>> {
        let mut queue = self.0.lock().unwrap();
        queue.free = queue.free.checked_sub(count as usize)?;
        Some((0..count).map(|_| Slot(Some(self.0.clone()))).collect())
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let Some(shared) = self.0.take() else {
            return;
        };
        loop {
            let next = {
                let mut queue = shared.lock().unwrap_or_else(PoisonError::into_inner);
                let next = match queue.order {
                    Order::NewestFirst => queue.waiting.pop_back(),
                    Order::Arrival => queue.waiting.pop_front(),
                };
                if next.is_none() {
                    queue.free += 1;
                }
                next
            };
            let Some((_, next)) = next else {
                return;
            };
            // A slot sent to a waiter that is dropped before taking it passes
            // itself on.
            match next.send(Slot(Some(shared.clone()))) {
                Ok(()) => return,
                // It gave up before; this one goes to the next.
                Err(mut unsent) => unsent.0 = None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::pin::pin;

    use futures_util::FutureExt as _;

    use super::*;

    /// The slot, if `waiter` has its turn. The first call puts it in the queue.
    fn turn<F>(waiter: &mut F) -> Option<Slot>
    where
        F: Future<Output = Result<Slot, oneshot::error::RecvError>> + Unpin,
    {
        waiter.now_or_never().map(Result::unwrap)
    }

    /// Each asked for after the one before it.
    fn asked_for(ids: impl IntoIterator<Item = u32>) -> Vec<(Place, u32)> {
        ids.into_iter().map(|id| (Place::take(), id)).collect()
    }

    /// Every order of eight times asking, finishing and giving up.
    #[test]
    fn rows_are_served_newest_first_and_all_of_them() {
        const LIMIT: usize = 2;
        const STEPS: u32 = 8;
        for mut script in 0..4_u32.pow(STEPS) {
            let slots = Slots::new(LIMIT, Order::NewestFirst);
            let mut held = Vec::new();
            // Oldest first.
            let mut waiting = Vec::new();
            for _ in 0..STEPS {
                match script % 4 {
                    0 => {
                        let mut row = Box::pin(slots.acquire());
                        match turn(&mut row) {
                            Some(slot) => held.push(slot),
                            None => waiting.push(row),
                        }
                    }
                    1 => {
                        let finished = held.pop().map(drop).is_some();
                        if finished && let Some(mut newest) = waiting.pop() {
                            held.push(turn(&mut newest).expect("the newest is next"));
                        }
                    }
                    2 if !waiting.is_empty() => drop(waiting.remove(0)),
                    3 => drop(waiting.pop()),
                    _ => {}
                }
                script /= 4;
                assert!(waiting.iter_mut().all(|row| turn(row).is_none()));
                assert_eq!(held.len() + slots.available_permits(), LIMIT);
                assert!(waiting.is_empty() || held.len() == LIMIT);
            }
            while let Some(done) = held.pop() {
                drop(done);
                if let Some(mut newest) = waiting.pop() {
                    held.push(turn(&mut newest).expect("the newest is next"));
                }
            }
            assert!(waiting.is_empty());
            assert_eq!(slots.available_permits(), LIMIT);
        }
    }

    #[test]
    fn refreshes_are_served_in_arrival_order() {
        let slots = Slots::new(1, Order::Arrival);
        let held = slots.try_acquire_many(1).unwrap();
        let mut first = pin!(slots.acquire());
        let mut second = pin!(slots.acquire());
        assert!(turn(&mut first).is_none());
        assert!(turn(&mut second).is_none());
        drop(held);
        assert!(turn(&mut second).is_none());
        drop(turn(&mut first).expect("the first is next"));
        assert!(turn(&mut second).is_some());
    }

    #[test]
    fn a_slot_handed_to_a_request_that_is_gone_passes_on() {
        let slots = Slots::new(1, Order::NewestFirst);
        let held = slots.try_acquire_many(1).unwrap();
        let mut older = pin!(slots.acquire());
        let mut newer = Box::pin(slots.acquire());
        assert!(turn(&mut older).is_none());
        assert!(turn(&mut newer).is_none());
        drop(held);
        // It had its turn but never looked.
        drop(newer);
        drop(turn(&mut older).expect("the slot is not lost"));
        assert_eq!(slots.available_permits(), 1);
    }

    #[test]
    fn a_request_keeps_its_place_from_one_queue_to_the_next() {
        let (first, second) = (
            Slots::new(1, Order::NewestFirst),
            Slots::new(1, Order::NewestFirst),
        );
        let busy = second.try_acquire_many(1).unwrap();
        let (older, newer) = (Place::take(), Place::take());
        let mut done = pin!(second.acquire_at(newer));
        assert!(turn(&mut done).is_none());
        // It was held up in the first queue and comes to the second one last.
        drop(turn(&mut pin!(first.acquire_at(older))).unwrap());
        let mut late = pin!(second.acquire_at(older));
        assert!(turn(&mut late).is_none());
        drop(busy);
        assert!(turn(&mut late).is_none());
        drop(turn(&mut done).expect("the newer one is next"));
        assert!(turn(&mut late).is_some());
    }

    #[tokio::test]
    async fn a_list_asked_for_later_is_done_before_the_rest_of_an_earlier_one() {
        let slots = Slots::new(2, Order::NewestFirst);
        let busy = slots.try_acquire_many(2).unwrap();
        let done = RefCell::new(Vec::new());
        let work = |id: u32| {
            let done = &done;
            async move {
                // Gives the others the time to take the slot of one that is done.
                tokio::task::yield_now().await;
                done.borrow_mut().push(id);
            }
        };
        let left = slots.clone().for_each(asked_for(1..=6), work);
        let open = slots.clone().for_each(asked_for(7..=12), work);
        let mut both = pin!(futures_util::future::join(left, open));
        assert!((&mut both).now_or_never().is_none());
        drop(busy);
        both.await;
        let done = done.borrow();
        let (first, rest) = done.split_at(6);
        assert!(first.iter().all(|id| *id > 6), "{first:?}, then {rest:?}");
        assert_eq!(rest.len(), 6);
        assert_eq!(slots.available_permits(), 2);
    }

    #[test]
    fn the_newest_of_a_list_take_the_free_slots() {
        let slots = Slots::new(2, Order::NewestFirst);
        let started = RefCell::new(Vec::new());
        let all = slots.for_each(asked_for(1..=4), |id| {
            started.borrow_mut().push(id);
            std::future::pending()
        });
        assert!(all.now_or_never().is_none());
        assert_eq!(*started.borrow(), [4, 3]);
    }

    #[tokio::test]
    async fn what_is_tried_again_waits_behind_what_is_new() {
        let slots = Slots::new(1, Order::NewestFirst);
        let busy = slots.try_acquire_many(1).unwrap();
        let done = RefCell::new(Vec::new());
        let work = |id: u32| {
            done.borrow_mut().push(id);
            std::future::ready(())
        };
        // As on opening a room: both in one list, the failed ones last.
        let mut opened = asked_for([2, 3]);
        opened.push((Place::OLDEST, 1));
        let opened = slots.clone().for_each(opened, work);
        // As on a new connection: a list of their own while others still wait.
        let again = slots.clone().for_each(vec![(Place::OLDEST, 0)], work);
        let mut both = pin!(futures_util::future::join(opened, again));
        assert!((&mut both).now_or_never().is_none());
        drop(busy);
        both.await;
        assert_eq!(done.borrow()[..2], [3, 2]);
        assert_eq!(done.borrow().len(), 4);
    }
}
