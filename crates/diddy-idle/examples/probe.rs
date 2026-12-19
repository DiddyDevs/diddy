//! Prints whether the user is idle for the given number of seconds, once a second.
//! `cargo run -p diddy-idle --example probe -- 20`

use std::time::Duration;

fn main() {
    let secs = std::env::args()
        .nth(1)
        .and_then(|arg| arg.parse().ok())
        .unwrap_or(10);
    let Some(idle) = diddy_idle::SystemIdle::new(Duration::from_secs(secs)) else {
        println!("no system idle source");
        return;
    };
    loop {
        println!("idle for {secs} s: {:?}", idle.is_idle());
        std::thread::sleep(Duration::from_secs(1));
    }
}
