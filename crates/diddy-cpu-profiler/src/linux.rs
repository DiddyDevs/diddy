#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fmt::Write as _;
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

/// Processor time of a thread between two samples of it. The kernel looks at its timers once per
/// tick, so there are at most as many as the kernel has ticks (`CONFIG_HZ`).
const INTERVAL_US: u64 = 1000;

/// How often to look for threads that are new.
const LOOK_EVERY: Duration = Duration::from_millis(50);

/// Words of the buffer: 512 MiB of addresses, of which only what is written takes memory.
const CAPACITY: usize = 64 << 20;

/// Callers noted per sample. GPUI's elements nest, each with several frames.
const MAX_DEPTH: usize = 768;

/// Time, thread, its name in two words, the word at the stack pointer, the number of addresses.
const HEADER: usize = 6;

/// How much of a stack is read at once. Never across a page, whose neighbour may not be there.
const CHUNK: usize = 1024;
const PAGE: usize = 4096;

/// Further apart than this, two frames are not of one stack.
const MAX_FRAME: usize = 4 << 20;

static BUFFER: OnceLock<&'static [AtomicU64]> = OnceLock::new();
static NEXT: AtomicUsize = AtomicUsize::new(0);
static DROPPED: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);

struct Running {
    since_us: u64,
    /// The processor time in ns each thread had used before.
    threads: BTreeMap<i32, u64>,
    timers: BTreeMap<i32, Timer>,
}

/// Sends `SIGPROF` to one thread for every [`INTERVAL_US`] it computes. One timer for the whole
/// process would not do: the threads of a software renderer block signals, and the kernel gives
/// theirs to another thread, mostly the main one, which did not compute at all.
struct Timer(libc::timer_t);

// SAFETY: the kernel's number of a timer, which any thread of the process may use.
unsafe impl Send for Timer {}

impl Timer {
    fn new(thread: i32) -> io::Result<Self> {
        // How Linux writes "the processor time of this thread" as a clock
        // (`MAKE_THREAD_CPUCLOCK` with `CPUCLOCK_SCHED`).
        let clock = (!thread << 3) | 4 | 2;
        let every = libc::timespec {
            tv_sec: 0,
            tv_nsec: (INTERVAL_US * 1000) as libc::c_long,
        };
        let times = libc::itimerspec {
            it_interval: every,
            it_value: every,
        };
        // SAFETY: a zeroed `sigevent` is valid. Both calls read and write only these values.
        unsafe {
            let mut event: libc::sigevent = std::mem::zeroed();
            event.sigev_notify = libc::SIGEV_THREAD_ID;
            event.sigev_signo = libc::SIGPROF;
            event.sigev_notify_thread_id = thread;
            let mut timer = std::mem::zeroed();
            if libc::timer_create(clock, &raw mut event, &raw mut timer) != 0 {
                return Err(io::Error::last_os_error());
            }
            let timer = Self(timer);
            match libc::timer_settime(timer.0, 0, &raw const times, std::ptr::null_mut()) {
                0 => Ok(timer),
                _ => Err(io::Error::last_os_error()),
            }
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        // SAFETY: `new` made it, and nothing uses it after this.
        unsafe { libc::timer_delete(self.0) };
    }
}

impl Running {
    /// Gives a timer to every thread that has none, and forgets those of threads that ended.
    fn look_for_threads(&mut self) {
        let threads = threads();
        self.timers.retain(|thread, _| threads.contains(thread));
        for thread in threads {
            if !self.timers.contains_key(&thread)
                && let Ok(timer) = Timer::new(thread)
            {
                self.timers.insert(thread, timer);
            }
        }
    }
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

/// What a profile holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub samples: usize,
    /// Samples there was no room for.
    pub dropped: usize,
    pub duration: Duration,
}

/// Microseconds on the clock the samples are stamped with.
pub fn monotonic_us() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: writes the time into `now`. Also allowed in a signal handler.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut now) };
    now.tv_sec as u64 * 1_000_000 + now.tv_nsec as u64 / 1000
}

/// Starts sampling every thread of the process.
pub fn start() -> io::Result<()> {
    let mut running = lock();
    if running.is_some() {
        return Err(io::Error::other("a profile is being taken already"));
    }
    BUFFER.get_or_init(|| {
        // Comes zeroed from the system, so no page of it is touched yet.
        let words = vec![0_u64; CAPACITY].leak();
        // SAFETY: an `AtomicU64` lies in memory like a `u64`, and nothing else has this slice,
        // which lives for as long as the process.
        unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), words.len()) }
    });
    NEXT.store(0, Ordering::SeqCst);
    DROPPED.store(0, Ordering::SeqCst);
    // SAFETY: a zeroed `sigaction` is valid, and `on_sample` has the signature that `SA_SIGINFO`
    // asks for and calls only what is allowed in a signal handler.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_sample as *const () as usize;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
        libc::sigemptyset(&raw mut action.sa_mask);
        if libc::sigaction(libc::SIGPROF, &raw const action, std::ptr::null_mut()) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let mut new = Running {
        since_us: monotonic_us(),
        threads: thread_times(),
        timers: BTreeMap::new(),
    };
    ACTIVE.store(true, Ordering::SeqCst);
    new.look_for_threads();
    let since = new.since_us;
    *running = Some(new);
    let looking = std::thread::Builder::new().name("diddy-profiler".into());
    looking.spawn(move || {
        loop {
            std::thread::sleep(LOOK_EVERY);
            match lock().as_mut() {
                Some(running) if running.since_us == since => running.look_for_threads(),
                _ => return,
            }
        }
    })?;
    Ok(())
}

/// Stops sampling and writes what was noted to `path`.
pub fn stop(path: &Path) -> io::Result<Summary> {
    let mut running = lock();
    let Some(Running {
        since_us,
        threads,
        timers,
    }) = running.take()
    else {
        return Err(io::Error::other("no profile is being taken"));
    };
    drop(timers);
    ACTIVE.store(false, Ordering::SeqCst);
    let duration = Duration::from_micros(monotonic_us() - since_us);
    // Handlers that had begun.
    std::thread::sleep(Duration::from_millis(20));

    let mut text = format!(
        "diddy-cpu-profile 1\npid {}\ninterval_us {INTERVAL_US}\nsince_us {since_us}\n\
         duration_us {}\n",
        std::process::id(),
        duration.as_micros()
    );
    for (thread, time) in thread_times() {
        let used = time.saturating_sub(threads.get(&thread).copied().unwrap_or(0));
        let name = std::fs::read_to_string(format!("/proc/self/task/{thread}/comm"));
        let name = name.unwrap_or_default();
        let _ = writeln!(text, "thread {thread} {} {}", used / 1000, name.trim_end());
    }
    for line in std::fs::read_to_string("/proc/self/maps")?.lines() {
        // Only what can be run.
        if line
            .split(' ')
            .nth(1)
            .is_some_and(|mode| mode.contains('x'))
        {
            let _ = writeln!(text, "map {line}");
        }
    }
    let words = BUFFER.get().copied().unwrap_or_default();
    let used = NEXT.load(Ordering::SeqCst).min(words.len());
    let samples = write_samples(&words[..used], &mut text);
    std::fs::write(path, text)?;
    Ok(Summary {
        samples,
        dropped: DROPPED.load(Ordering::SeqCst),
        duration,
    })
}

fn lock() -> std::sync::MutexGuard<'static, Option<Running>> {
    RUNNING.lock().unwrap_or_else(|err| err.into_inner())
}

/// One line per sample: time, thread, its name in hex, the word at the stack pointer, addresses
/// from the innermost out.
fn write_samples(words: &[AtomicU64], text: &mut String) -> usize {
    let word = |at: usize| words[at].load(Ordering::Relaxed);
    let (mut at, mut samples) = (0, 0);
    while at + HEADER <= words.len() {
        let depth = word(at + 5) as usize;
        if depth == 0 || at + HEADER + depth > words.len() {
            break;
        }
        let _ = write!(
            text,
            "sample {} {} {:016x}{:016x} {:x}",
            word(at),
            word(at + 1),
            word(at + 2).to_be(),
            word(at + 3).to_be(),
            word(at + 4)
        );
        for caller in at + HEADER..at + HEADER + depth {
            let _ = write!(text, " {:x}", word(caller));
        }
        text.push('\n');
        at += HEADER + depth;
        samples += 1;
    }
    samples
}

fn threads() -> Vec<i32> {
    let tasks = std::fs::read_dir("/proc/self/task");
    let tasks = tasks.into_iter().flatten().flatten();
    tasks
        .filter_map(|task| task.file_name().to_str()?.parse().ok())
        .collect()
}

/// The processor time in ns of every thread so far.
fn thread_times() -> BTreeMap<i32, u64> {
    threads()
        .into_iter()
        .filter_map(|thread| {
            let times = std::fs::read_to_string(format!("/proc/self/task/{thread}/schedstat"));
            Some((thread, times.ok()?.split(' ').next()?.parse().ok()?))
        })
        .collect()
}

/// Runs on the interrupted thread, anywhere in its code: no allocation, no lock, and `errno` stays.
extern "C" fn on_sample(_: libc::c_int, _: *mut libc::siginfo_t, context: *mut c_void) {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: the kernel hands a handler with `SA_SIGINFO` a valid `ucontext_t`. `errno` is the
    // thread's own. `prctl` writes the 16 bytes that a thread name has at most.
    let (ip, mut frame, sp, name) = unsafe {
        let errno = *libc::__errno_location();
        let (ip, frame, sp) = registers(&*context.cast::<libc::ucontext_t>());
        let mut name = [0_u64; 2];
        libc::prctl(libc::PR_GET_NAME, name.as_mut_ptr());
        *libc::__errno_location() = errno;
        (ip, frame, sp, name)
    };
    let mut stack = Stack::new();
    let mut callers = [0_u64; MAX_DEPTH];
    callers[0] = ip;
    let mut depth = 1;
    let at_sp = stack.word(sp).unwrap_or(0);
    while depth < MAX_DEPTH {
        let (Some(next), Some(caller)) = (stack.word(frame), stack.word(frame + 8)) else {
            break;
        };
        if caller == 0 {
            break;
        }
        callers[depth] = caller;
        depth += 1;
        // Stacks grow down, so the caller's frame is further up.
        let next = next as usize;
        if next <= frame || next - frame > MAX_FRAME {
            break;
        }
        frame = next;
    }
    let Some(words) = BUFFER.get() else { return };
    let size = HEADER + depth;
    let Ok(at) = NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
        (next + size <= words.len()).then_some(next + size)
    }) else {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    };
    // SAFETY: only asks for the thread's number.
    let thread = unsafe { libc::syscall(libc::SYS_gettid) } as u64;
    let header = [
        monotonic_us(),
        thread,
        name[0],
        name[1],
        at_sp,
        depth as u64,
    ];
    for (word, value) in words[at..]
        .iter()
        .zip(header.iter().chain(&callers[..depth]))
    {
        word.store(*value, Ordering::Relaxed);
    }
}

/// Where the thread was, its frame pointer and its stack pointer.
fn registers(context: &libc::ucontext_t) -> (u64, usize, usize) {
    #[cfg(target_arch = "x86_64")]
    {
        let registers = &context.uc_mcontext.gregs;
        (
            registers[libc::REG_RIP as usize] as u64,
            registers[libc::REG_RBP as usize] as usize,
            registers[libc::REG_RSP as usize] as usize,
        )
    }
    #[cfg(target_arch = "aarch64")]
    {
        let machine = &context.uc_mcontext;
        (machine.pc, machine.regs[29] as usize, machine.sp as usize)
    }
}

/// Reads the stack through the kernel: code without frame pointers leaves anything in the register,
/// and an address that is not there must be an error, not a crash.
struct Stack {
    chunk: [u64; CHUNK / 8],
    from: usize,
    len: usize,
}

impl Stack {
    fn new() -> Self {
        Self {
            chunk: [0; CHUNK / 8],
            from: 0,
            len: 0,
        }
    }

    fn word(&mut self, address: usize) -> Option<u64> {
        if address < PAGE || !address.is_multiple_of(8) {
            return None;
        }
        if !(self.from..self.from + self.len).contains(&address) {
            self.read(address);
        }
        let inside = address.checked_sub(self.from)?;
        (inside < self.len).then(|| self.chunk[inside / 8])
    }

    fn read(&mut self, address: usize) {
        self.from = address;
        let len = CHUNK.min(PAGE - address % PAGE);
        let here = libc::iovec {
            iov_base: self.chunk.as_mut_ptr().cast(),
            iov_len: len,
        };
        let there = libc::iovec {
            iov_base: address as *mut c_void,
            iov_len: len,
        };
        // SAFETY: a plain system call that writes at most `len` bytes into `chunk` and answers with
        // an error if `address` is not mapped. `errno` is put back for the interrupted code.
        let read = unsafe {
            let errno = *libc::__errno_location();
            let read =
                libc::process_vm_readv(libc::getpid(), &raw const here, 1, &raw const there, 1, 0);
            *libc::__errno_location() = errno;
            read
        };
        self.len = usize::try_from(read).unwrap_or(0) / 8 * 8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_thread_is_sampled_with_its_name() {
        let path = std::env::temp_dir().join(format!("diddy-profile-{}", std::process::id()));
        assert!(stop(&path).is_err());
        start().expect("starts");
        assert!(start().is_err());
        let busy = std::thread::Builder::new().name("busy-thread".into());
        let busy = busy.spawn(|| {
            let begun = std::time::Instant::now();
            let mut sum = 0_u64;
            while begun.elapsed() < Duration::from_millis(300) {
                sum = std::hint::black_box(sum.wrapping_add(1));
            }
        });
        busy.expect("spawns").join().expect("ends");
        let summary = stop(&path).expect("stops");
        let text = std::fs::read_to_string(&path).expect("is written");
        std::fs::remove_file(&path).expect("is removed");
        assert!(summary.samples > 10, "{summary:?}");
        assert_eq!(summary.dropped, 0);
        let name: String = b"busy-thread".iter().map(|b| format!("{b:02x}")).collect();
        let samples = text.lines().filter(|line| line.starts_with("sample "));
        assert!(samples.clone().any(|line| line.contains(&name)));
        assert_eq!(samples.count(), summary.samples);
        assert!(text.lines().any(|line| line.starts_with("map ")));
    }

    #[test]
    fn an_address_that_is_not_there_is_no_crash() {
        let mut stack = Stack::new();
        assert_eq!(stack.word(0), None);
        assert_eq!(stack.word(PAGE), None);
        assert_eq!(stack.word(usize::MAX - 7), None);
        let value = [7_u64, 8];
        assert_eq!(stack.word(value.as_ptr() as usize), Some(7));
        assert_eq!(stack.word(value.as_ptr() as usize + 8), Some(8));
        assert_eq!(stack.word(value.as_ptr() as usize + 1), None);
    }
}
