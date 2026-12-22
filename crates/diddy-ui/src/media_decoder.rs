//! Keep inline decoding on a few reusable workers. Limiting concurrency on
//! the general executor still spreads large allocations across many threads,
//! each of which can keep its own free heap pages after a long scroll.

use async_channel::{Receiver, Sender, bounded};
use std::sync::LazyLock;

type Job = Box<dyn FnOnce() + Send>;

/// Each available worker offers a single job slot. Dropping the slot
/// without sending (the row scrolled away) immediately frees the worker.
pub struct Decoder(Sender<Job>);

static AVAILABLE: LazyLock<Receiver<Decoder>> = LazyLock::new(|| {
    workers(worker_count(
        std::thread::available_parallelism().map_or(1, usize::from),
    ))
});

/// Two workers, up to four where there are the cores for it: with two, a pair
/// of long GIFs held up every other picture on screen.
fn worker_count(cores: usize) -> usize {
    (cores / 2).clamp(2, 4)
}

fn workers(count: usize) -> Receiver<Decoder> {
    let (available, idle) = bounded(count);
    for _ in 0..count {
        let available = available.clone();
        let result = std::thread::Builder::new()
            .name("diddy-media".into())
            .spawn(move || {
                loop {
                    let (send, receive) = bounded(1);
                    if available.send_blocking(Decoder(send)).is_err() {
                        break;
                    }
                    if let Ok(job) = receive.recv_blocking() {
                        job();
                    }
                }
            });
        if let Err(err) = result {
            tracing::warn!(%err, "could not start media decoder");
        }
    }
    idle
}

impl Decoder {
    pub async fn acquire() -> Option<Self> {
        AVAILABLE.recv().await.ok()
    }

    pub async fn run<T: Send + 'static>(
        self,
        decode: impl FnOnce() -> Option<T> + Send + 'static,
    ) -> Option<T> {
        let (send, result) = bounded(1);
        self.0
            .try_send(Box::new(move || {
                let _ = send.try_send(decode());
            }))
            .ok()?;
        result.recv().await.ok().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_two_to_four_workers() {
        assert_eq!([1, 4, 6, 8, 64].map(worker_count), [2, 2, 3, 4, 4]);
    }

    #[test]
    fn cancelled_requests_release_the_slot_and_reuse_the_worker() {
        let idle = workers(1);
        let first = idle.recv_blocking().expect("first slot");
        assert!(idle.try_recv().is_err());
        drop(first);
        let id = || {
            let decoder = idle.recv_blocking().expect("available");
            let (send, result) = bounded(1);
            assert!(
                decoder
                    .0
                    .try_send(Box::new(move || {
                        send.try_send(std::thread::current().id()).expect("id");
                    }))
                    .is_ok()
            );
            result.recv_blocking().expect("result")
        };
        assert_eq!(id(), id());
    }
}
