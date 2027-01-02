//! Keep inline and viewer decoding on a few reusable workers. Limiting concurrency on
//! the general executor still spreads large allocations across many threads,
//! each of which can keep its own free heap pages after a long scroll.

use async_channel::{Receiver, Sender, bounded};
use gpui::{AppContext as _, AsyncApp};
use image::Frame;
use std::sync::{Arc, LazyLock};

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
                // The viewer may have moved on between dispatch and pickup.
                if !send.is_closed() {
                    let _ = send.try_send(decode());
                }
            }))
            .ok()?;
        result.recv().await.ok().flatten()
    }

    /// [`crate::preview_shrink::decode_with_size`] on this worker.
    pub async fn still(self, bytes: Arc<Vec<u8>>, side: u32) -> Option<(Frame, (u32, u32))> {
        self.run(move || crate::preview_shrink::decode_with_size(&bytes, side))
            .await
    }
}

/// [`crate::preview_shrink::decode`] off the UI thread, for the pictures that do not wait for a
/// worker.
pub async fn still(bytes: Arc<Vec<u8>>, side: u32, cx: &AsyncApp) -> Option<Frame> {
    cx.background_spawn(async move { crate::preview_shrink::decode(&bytes, side) })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_two_to_four_workers() {
        assert_eq!([1, 4, 6, 8, 64].map(worker_count), [2, 2, 3, 4, 4]);
    }

    #[test]
    fn a_waiting_viewer_receives_the_decoded_picture() {
        use futures_util::FutureExt as _;

        let (send, jobs) = bounded(1);
        let mut pending = Box::pin(Decoder(send).run(|| Some(42)));
        assert!(pending.as_mut().now_or_never().is_none());
        let job = jobs.try_recv().expect("dispatched");
        job();
        assert_eq!(pending.now_or_never(), Some(Some(42)));
    }

    #[test]
    fn leaving_before_pickup_skips_the_decode() {
        use futures_util::FutureExt as _;

        // Stand in for a worker so we control exactly when it picks up the job.
        let (send, jobs) = bounded(1);
        let (started, calls) = bounded(1);
        let pending = Decoder(send).run(move || started.try_send(()).ok());
        // Poll once to dispatch, then drop the pending result.
        assert!(pending.now_or_never().is_none());
        let job = jobs.try_recv().expect("dispatched");
        job();
        assert!(calls.try_recv().is_err());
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
