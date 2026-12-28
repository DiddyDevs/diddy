//! Diddy patch: work that takes the graphics driver long, done for several things at once.

/// Makes one of the results.
#[cfg(not(target_family = "wasm"))]
pub(crate) type Job<'a, T> = &'a (dyn Fn() -> T + Sync);
#[cfg(target_family = "wasm")]
pub(crate) type Job<'a, T> = &'a dyn Fn() -> T;

/// The results of `jobs`, in their order, with a thread for each job if `threads`.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn run_all<T: Send>(threads: bool, jobs: &[Job<'_, T>]) -> Vec<T> {
    /// As much as the main thread has: drivers compile shaders on it.
    const STACK: usize = 8 << 20;

    if !threads {
        return jobs.iter().map(|job| job()).collect();
    }
    std::thread::scope(|scope| {
        let mut started = Vec::with_capacity(jobs.len());
        for &job in jobs {
            let thread = std::thread::Builder::new()
                .name("side-by-side".to_owned())
                .stack_size(STACK)
                .spawn_scoped(scope, job);
            started.push((job, thread));
        }
        started
            .into_iter()
            .map(|(job, thread)| match thread {
                Ok(thread) => thread
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                // The system gives no more threads.
                Err(_) => job(),
            })
            .collect()
    })
}

/// The browser has one thread.
#[cfg(target_family = "wasm")]
pub(crate) fn run_all<T>(_threads: bool, jobs: &[Job<'_, T>]) -> Vec<T> {
    jobs.iter().map(|job| job()).collect()
}
