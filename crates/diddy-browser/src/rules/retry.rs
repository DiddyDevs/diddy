//! How long to wait before trying again, as `diddy_core` waits.

use std::time::Duration;

/// The wait doubles from 2 s with every failure in a row.
fn backoff(failures: u32, longest: u64) -> Duration {
    let secs = 2_u64.saturating_pow(failures.max(1));
    Duration::from_secs(secs.min(longest))
}

/// Before a room's queue of unsent messages is switched on again.
pub fn send(failures: u32) -> Duration {
    backoff(failures, 30)
}

/// Before a sync that failed is started again.
pub fn sync(failures: u32) -> Duration {
    backoff(failures, 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_doubles_up_to_the_limit() {
        let secs = [0, 1, 2, 5, 50, u32::MAX].map(|failures| send(failures).as_secs());
        assert_eq!(secs, [2, 2, 4, 30, 30, 30]);
        assert_eq!(sync(50).as_secs(), 60);
    }
}
