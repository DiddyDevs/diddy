//! Whether the system has put the app into the background, where a phone pauses the camera.
//! Nowhere else is the app ever away.

use std::sync::LazyLock;
use std::time::Duration;

use tokio::sync::watch;

static AWAY: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::channel(false).0);

#[cfg(target_os = "ios")]
pub fn set_away(away: bool) {
    AWAY.send_if_modified(|value| std::mem::replace(value, away) != away);
}

pub(crate) fn follow() -> watch::Receiver<bool> {
    AWAY.subscribe()
}

/// `next` within `limit` of the time the app is here: while it is away there is no limit, and
/// coming back starts it anew. `next` goes on through both.
pub(crate) async fn wait<T>(
    next: impl Future<Output = T>,
    mut away: watch::Receiver<bool>,
    limit: Duration,
) -> Result<T, tokio::time::error::Elapsed> {
    tokio::pin!(next);
    loop {
        let paused = *away.borrow_and_update();
        tokio::select! {
            biased;
            Ok(()) = away.changed() => continue,
            result = tokio::time::timeout(limit, &mut next), if !paused => return result,
        }
    }
}

/// Makes the attempt while the app is here, and once more if it failed and the app was away
/// meanwhile: the system interrupts what was starting then.
pub(crate) async fn retried<T, E, F>(
    mut away: watch::Receiver<bool>,
    mut attempt: impl FnMut() -> F,
) -> Result<T, E>
where
    F: Future<Output = Result<T, E>>,
{
    loop {
        // An error means that nobody can ever say "away" any more.
        let _ = away.wait_for(|away| !away).await;
        let result = attempt().await;
        if result.is_ok() || !away.has_changed().unwrap_or(false) {
            return result;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use tokio::time::{Instant, sleep};

    use super::*;

    const LIMIT: Duration = Duration::from_secs(5);

    #[tokio::test(start_paused = true)]
    async fn what_is_awaited_goes_on_until_the_app_returns() {
        let (tx, rx) = watch::channel(true);
        let task = tokio::spawn(wait(std::future::ready(42), rx, LIMIT));
        sleep(LIMIT * 2).await;
        assert!(!task.is_finished());
        tx.send_replace(false);
        assert_eq!(task.await.expect("task").expect("in time"), 42);
    }

    #[tokio::test(start_paused = true)]
    async fn coming_back_starts_the_limit_anew() {
        let (tx, rx) = watch::channel(false);
        let start = Instant::now();
        let task = tokio::spawn(wait(std::future::pending::<()>(), rx, LIMIT));
        sleep(LIMIT / 2).await;
        tx.send_replace(true);
        sleep(LIMIT * 3).await;
        assert!(!task.is_finished());
        tx.send_replace(false);
        assert!(task.await.expect("task").is_err());
        assert!(start.elapsed() >= LIMIT * 4 + LIMIT / 2);
    }

    #[tokio::test]
    async fn an_attempt_the_background_interrupted_is_made_again_on_return() {
        let (tx, rx) = watch::channel(true);
        let attempts = Cell::new(0);
        let made = retried(rx, || {
            let attempt = attempts.get() + 1;
            attempts.set(attempt);
            let tx = &tx;
            async move {
                if attempt == 1 {
                    // Away and back while it ran.
                    tx.send_replace(true);
                    tx.send_replace(false);
                    return Err("interrupted");
                }
                Ok(attempt)
            }
        });
        tokio::pin!(made);
        // Nothing is tried while the app is away.
        tokio::select! {
            biased;
            _ = &mut made => panic!("tried while away"),
            () = tokio::task::yield_now() => {}
        }
        assert_eq!(attempts.get(), 0);
        tx.send_replace(false);
        assert_eq!(made.await, Ok(2));
    }

    #[tokio::test]
    async fn an_attempt_that_fails_by_itself_is_not_repeated() {
        let (_tx, rx) = watch::channel(false);
        let attempts = Cell::new(0);
        let made = retried(rx, || {
            attempts.set(attempts.get() + 1);
            std::future::ready(Err::<(), _>("no camera"))
        });
        assert_eq!(made.await, Err("no camera"));
        assert_eq!(attempts.get(), 1);
    }
}
