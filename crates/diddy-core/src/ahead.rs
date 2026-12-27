//! Work that is done before anybody asks for its result, because it can be foreseen that somebody
//! will: looking at a picture while it waits to be sent.
//!
//! Such works take turns, so that many of them do not take the whole computer. Whoever needs the
//! result does not queue, though: work whose turn has not come is theirs to do, and the turn
//! passes. Work that has begun is waited for. So nobody waits longer than without all this, and
//! nothing is done twice.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::{Semaphore, oneshot};

/// One piece of work, for the one who may need its result. Dropped if nobody does any more: then
/// it is not begun.
#[derive(Debug)]
pub(crate) struct Ahead<T> {
    /// Set by whichever comes first, the turn or the one who needs the result.
    taken: Arc<AtomicBool>,
    done: oneshot::Receiver<T>,
}

/// The same piece of work in the queue.
pub(crate) struct Turn<T> {
    taken: Arc<AtomicBool>,
    done: oneshot::Sender<T>,
}

pub(crate) fn ahead<T>() -> (Turn<T>, Ahead<T>) {
    let taken = Arc::new(AtomicBool::new(false));
    let (sender, receiver) = oneshot::channel();
    let turn = Turn {
        taken: taken.clone(),
        done: sender,
    };
    let ahead = Ahead {
        taken,
        done: receiver,
    };
    (turn, ahead)
}

impl<T> Turn<T> {
    /// The turn has come. Where to put the result, or `None` if there is nothing to do any more.
    fn begin(self) -> Option<oneshot::Sender<T>> {
        let needed = !self.done.is_closed() && !self.taken.swap(true, Ordering::AcqRel);
        needed.then_some(self.done)
    }
}

impl<T> Ahead<T> {
    /// The result, once it is there. `None` if the work had not begun or came to nothing: it is
    /// for the caller to do.
    pub(crate) async fn result(self) -> Option<T> {
        if !self.taken.swap(true, Ordering::AcqRel) {
            return None;
        }
        self.done.await.ok()
    }
}

/// Does the work when one of the `places` is free, if it is still needed then. `None` is work that
/// came to nothing.
pub(crate) async fn in_turn<T, Working>(
    places: &Semaphore,
    turn: Turn<T>,
    work: impl FnOnce() -> Working,
) where
    Working: Future<Output = Option<T>>,
{
    let Ok(_place) = places.acquire().await else {
        return;
    };
    let Some(done) = turn.begin() else {
        return;
    };
    if let Some(result) = work().await {
        // An error means that nobody needs it any more.
        let _ = done.send(result);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tokio::sync::Notify;

    use super::*;

    /// Lets every task that can go on do so.
    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    /// What happens to one piece of work.
    #[derive(Clone, Copy, Debug)]
    enum Event {
        /// Its turn comes.
        Turn,
        Done,
        Failed,
        /// The result is needed.
        Needed,
        /// Nobody needs it any more.
        Dropped,
    }

    #[tokio::test]
    async fn work_is_done_once_by_whoever_comes_first() {
        use Event::{Done, Dropped, Failed, Needed, Turn};

        // Every order: whether the queue does the work, and what the one who needs the result
        // gets (`Some(None)`: has to do it).
        let orders: [(&[Event], bool, Option<Option<u8>>); 10] = [
            (&[Turn, Done, Needed], true, Some(Some(7))),
            (&[Turn, Needed, Done], true, Some(Some(7))),
            (&[Needed, Turn], false, Some(None)),
            (&[Turn, Failed, Needed], true, Some(None)),
            (&[Turn, Needed, Failed], true, Some(None)),
            (&[Dropped, Turn], false, None),
            (&[Turn, Dropped, Done], true, None),
            (&[Turn, Done, Dropped], true, None),
            (&[Turn, Dropped, Failed], true, None),
            (&[Turn, Failed, Dropped], true, None),
        ];
        for (order, queue_works, gets) in orders {
            let (turn, ahead) = ahead::<u8>();
            let (mut turn, mut ahead) = (Some(turn), Some(ahead));
            let (mut working, mut waiting) = (None, None);
            let mut begun = false;
            for event in order {
                match event {
                    Turn => {
                        working = turn.take().expect("one turn").begin();
                        begun = working.is_some();
                    }
                    Done => {
                        let _ = working.take().expect("begun").send(7);
                    }
                    Failed => drop(working.take()),
                    Needed => {
                        let ahead = ahead.take().expect("still there");
                        waiting = Some(tokio::spawn(ahead.result()));
                    }
                    Dropped => drop(ahead.take()),
                }
                settle().await;
            }
            let got = match waiting {
                Some(waiting) => Some(waiting.await.expect("no panic")),
                None => None,
            };
            assert_eq!((begun, got), (queue_works, gets), "{order:?}");
        }
    }

    #[tokio::test]
    async fn turns_are_taken_two_at_a_time_and_pass_what_is_not_needed() {
        const WORKS: usize = 5;
        let places = Arc::new(Semaphore::new(2));
        let begun = Arc::new(Mutex::new(Vec::new()));
        let gates: Arc<Vec<Notify>> = Arc::new((0..WORKS).map(|_| Notify::new()).collect());
        let mut works = Vec::new();
        for work in 0..WORKS {
            let (turn, ahead) = ahead();
            let (places, begun, gates) = (places.clone(), begun.clone(), gates.clone());
            tokio::spawn(async move {
                let working = || async {
                    begun.lock().unwrap().push(work);
                    gates[work].notified().await;
                    Some(work)
                };
                in_turn(&places, turn, working).await;
            });
            works.push(Some(ahead));
        }
        settle().await;
        assert_eq!(*begun.lock().unwrap(), [0, 1]);

        // One is dropped and one needed before its turn.
        works[2] = None;
        assert_eq!(works[3].take().unwrap().result().await, None);
        gates[1].notify_one();
        settle().await;
        assert_eq!(*begun.lock().unwrap(), [0, 1, 4]);
        assert_eq!(works[1].take().unwrap().result().await, Some(1));

        // One that has begun is waited for.
        let first = tokio::spawn(works[0].take().unwrap().result());
        settle().await;
        assert!(!first.is_finished());
        gates[0].notify_one();
        assert_eq!(first.await.unwrap(), Some(0));
    }
}
