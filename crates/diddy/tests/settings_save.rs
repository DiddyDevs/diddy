//! End-to-end GPUI tests for debounced off-thread settings persistence,
//! error surfacing, retry recovery and quit flushes.
#![cfg(target_os = "linux")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use diddy_core::settings_file::{SettingsFile, SettingsProblem};
use diddy_ui::settings;
use gpui::AsyncApp;

/// Runs a headless GPUI app on Linux until the test body calls `cx.quit()`.
fn run_headless(body: impl FnOnce(&mut gpui::App) + 'static) {
    gpui_platform::headless().run(body);
}

/// Polls `done` every 10 ms up to `timeout` on the GPUI background timer.
async fn wait_until(cx: &AsyncApp, timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        cx.background_executor()
            .timer(Duration::from_millis(10))
            .await;
    }
}

#[test]
fn rapid_slider_edits_debounce_off_thread_and_persist_final_value() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let check_path = path.clone();

    run_headless(move |cx| {
        settings::init(path.clone(), cx);
        diddy_ui::theme::init(cx);

        // Simulate 50 rapid slider moves (e.g. dragging volume/opacity).
        for step in 1..=50u8 {
            settings::edit(cx, |s| s.sound_volume = step * 2);
        }
        // In-memory state updates immediately while disk is untouched synchronously.
        assert_eq!(settings::get(cx).sound_volume, 100);
        assert!(
            !path.exists(),
            "debounced edit must not write synchronously on the UI thread"
        );

        cx.spawn(async move |cx| {
            let written = wait_until(cx, Duration::from_secs(3), || path.exists()).await;
            assert!(written, "debounced background write did not reach disk");
            cx.update(|cx| {
                assert_eq!(settings::problem(cx), None);
                cx.quit();
            });
        })
        .detach();
    });

    let (_, restarted) = SettingsFile::open(check_path);
    assert_eq!(restarted.sound_volume, 100);
}

#[test]
fn quit_immediately_after_edit_flushes_newest_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let check_path = path.clone();

    run_headless(move |cx| {
        settings::init(path.clone(), cx);
        diddy_ui::theme::init(cx);

        for step in 1..=25u8 {
            settings::edit(cx, |s| s.sound_volume = step * 3);
        }
        assert_eq!(settings::get(cx).sound_volume, 75);
        assert!(!path.exists());

        // Quit immediately on the first event-loop tick, well before the
        // 250 ms debounce window expires.
        cx.defer(|cx| cx.quit());
    });

    assert!(
        check_path.exists(),
        "on_app_quit must flush pending edits before exit"
    );
    let (_, restarted) = SettingsFile::open(check_path);
    assert_eq!(restarted.sound_volume, 75);
}

#[test]
fn failed_background_save_surfaces_not_saved_and_retry_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let check_path = path.clone();

    run_headless(move |cx| {
        settings::init(path.clone(), cx);
        diddy_ui::theme::init(cx);
        // Place a directory at the target path *after* open so the file starts
        // healthy and subsequent background saves fail reliably.
        std::fs::create_dir_all(path.join("blocker")).unwrap();

        let notifications = Arc::new(AtomicUsize::new(0));
        let count = notifications.clone();
        cx.observe(&settings::store(cx), move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
        })
        .detach();

        settings::edit(cx, |s| s.sound_volume = 42);
        let after_edit = notifications.load(Ordering::SeqCst);

        cx.spawn(async move |cx| {
            let saw_error = wait_until(cx, Duration::from_secs(3), || {
                cx.update(|cx| settings::problem(cx) == Some(SettingsProblem::NotSaved))
            })
            .await;
            assert!(
                saw_error,
                "background write failure must surface SettingsProblem::NotSaved"
            );
            assert!(
                notifications.load(Ordering::SeqCst) > after_edit,
                "SettingsStore must notify observers when problem state changes"
            );

            // Dismiss hides the warning; a subsequent failed edit brings it back.
            cx.update(|cx| {
                settings::dismiss_problem(cx);
                assert_eq!(settings::problem(cx), None);
                settings::edit(cx, |s| s.sound_volume = 64);
            });
            let saw_again = wait_until(cx, Duration::from_secs(3), || {
                cx.update(|cx| settings::problem(cx) == Some(SettingsProblem::NotSaved))
            })
            .await;
            assert!(
                saw_again,
                "a later failed background write must re-surface NotSaved"
            );

            // Make path writable and retry: must clear NotSaved and write immediately.
            std::fs::remove_dir_all(&path).unwrap();
            let before_retry = notifications.load(Ordering::SeqCst);
            cx.update(settings::retry);
            let cleared = wait_until(cx, Duration::from_secs(3), || {
                cx.update(|cx| settings::problem(cx).is_none())
            })
            .await;
            assert!(cleared, "retry must clear NotSaved once disk is writable");
            assert!(
                notifications.load(Ordering::SeqCst) > before_retry,
                "SettingsStore must notify observers when NotSaved clears"
            );
            cx.update(|cx| cx.quit());
        })
        .detach();
    });

    let (_, restarted) = SettingsFile::open(check_path);
    assert_eq!(restarted.sound_volume, 64);
}
