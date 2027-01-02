//! A camera that takes its time to start must not hold up the rest of the call.

use std::time::Duration;

use tokio::time::timeout;

use super::*;

/// A call without a connection, devices or a camera.
fn actor() -> (Actor, async_channel::Receiver<MicCommand>) {
    let (events, _) = async_channel::unbounded();
    let (frames_tx, _) = async_channel::bounded(1);
    let (mic_commands, sent) = async_channel::unbounded();
    let (_muted_talk_tx, muted_talk) = async_channel::unbounded();
    let actor = Actor {
        room_id: "!r:example.org".into(),
        direct: false,
        call: None,
        events,
        local_member: String::new(),
        agent: CallAudio::default(),
        local: LocalFlags::default(),
        notice: None,
        key_notice: None,
        speaking: HashSet::new(),
        lingering: model::Lingering::default(),
        muted_talk,
        reminder: Reminder::default(),
        reactions: Reactions::default(),
        encrypted: true,
        keyed: HashSet::new(),
        refused: HashMap::new(),
        verified_only: false,
        unverified_device: false,
        ping_ms: None,
        ping: None,
        processing: Processing::new(VoiceSettings::default()),
        #[cfg(target_os = "ios")]
        route_revision: 0,
        input_device: None,
        output_device: None,
        frames_tx,
        mic_commands,
        mic_pump: tokio::spawn(async {}),
        capture: None,
        mic_failure: None,
        mic_access: MicAccess::Open,
        mic_watchdog: Watchdog::new(Instant::now()),
        playback: None,
        speaker_watchdog: Watchdog::new(Instant::now()),
        volume: 1.,
        volumes: HashMap::new(),
        people_volumes: HashMap::new(),
        shares: ShareWatch::default(),
        share_requests: HashMap::new(),
        remote: HashMap::new(),
        video: HashMap::new(),
        video_changed: Arc::default(),
        screen: None,
        share_system_sound: false,
        system_sound: None,
        system_sound_error: None,
        camera_device: None,
        early_camera: EarlyCamera::default(),
        camera: None,
        camera_start: None,
        camera_notice: None,
        screen_notice: None,
    };
    (actor, sent)
}

/// The actor takes one command at a time: one that does not return holds up all the others.
async fn command(actor: &mut Actor, command: Command) {
    timeout(Duration::from_secs(1), actor.command(command))
        .await
        .expect("the call takes the next command");
}

/// A start that waits for its first picture, and what tells that it was given up.
fn suspended(purpose: Purpose, replies: Vec<Reply>) -> (CameraStart, oneshot::Sender<()>) {
    let (given_up, held) = oneshot::channel();
    let start = CameraStart {
        starting: camera_track::Starting::without_a_picture(held),
        purpose,
        replies,
    };
    (start, given_up)
}

#[tokio::test]
async fn turning_the_camera_on_does_not_wait_for_it() {
    let (mut actor, _sent) = actor();
    let (mut given_up, held) = oneshot::channel();
    actor.early_camera = EarlyCamera::of(None, camera_track::Opening::never(held));
    let (reply, mut first) = oneshot::channel();
    command(&mut actor, Command::Camera { on: true, reply }).await;
    let (reply, mut second) = oneshot::channel();
    command(&mut actor, Command::Camera { on: true, reply }).await;
    command(&mut actor, Command::SetMuted(true)).await;
    assert!(actor.local.muted);
    assert!(first.try_recv().is_err() && second.try_recv().is_err());

    let (reply, off) = oneshot::channel();
    command(&mut actor, Command::Camera { on: false, reply }).await;
    off.await.expect("answered").expect("off");
    // Called off, not failed.
    first.await.expect("answered").expect("no error");
    second.await.expect("answered").expect("no error");
    assert!(actor.camera_start.is_none());
    timeout(Duration::from_secs(1), given_up.closed())
        .await
        .expect("the camera is let go of");
}

#[tokio::test]
async fn one_can_leave_while_the_first_picture_is_awaited() {
    let (mut actor, _sent) = actor();
    let (reply, on) = oneshot::channel();
    let (start, mut given_up) = suspended(Purpose::On, vec![reply]);
    actor.camera_start = Some(start);
    command(&mut actor, Command::SetMuted(true)).await;
    let (done, left) = oneshot::channel();
    timeout(Duration::from_secs(1), actor.finish(Some(done)))
        .await
        .expect("left");
    left.await.expect("told");
    assert!(on.await.is_err());
    timeout(Duration::from_secs(1), given_up.closed())
        .await
        .expect("the camera is let go of");
}

#[tokio::test]
async fn another_camera_can_be_picked_while_one_is_starting() {
    let (mut actor, _sent) = actor();
    actor.camera_device = Some("a".into());
    let (reply, mut first) = oneshot::channel();
    let (start, given_up) = suspended(
        Purpose::Switch {
            from: Some("worked".into()),
        },
        vec![reply],
    );
    actor.camera_start = Some(start);
    let (reply, mut second) = oneshot::channel();
    let id = Some("b".to_owned());
    command(&mut actor, Command::CameraDevice { id, reply }).await;
    assert!(given_up.is_closed(), "the first one is let go of");
    assert!(first.try_recv().is_err() && second.try_recv().is_err());
    let start = actor.camera_start.as_ref().expect("the other one starts");
    assert_eq!(start.replies.len(), 2);
    assert!(
        matches!(&start.purpose, Purpose::Switch { from } if from.as_deref() == Some("worked"))
    );
}

#[tokio::test]
async fn a_switch_that_fails_goes_back_and_says_when_that_fails_too() {
    let (mut actor, _sent) = actor();
    actor.camera_device = Some("new".into());
    let (reply, asked) = oneshot::channel();
    let (start, _given_up) = suspended(
        Purpose::Switch {
            from: Some("old".into()),
        },
        vec![reply],
    );
    actor.camera_start = Some(start);
    actor
        .camera_started(Err(CallFailure::CameraStart.into()))
        .await;
    let error = asked.await.expect("answered").expect_err("failed");
    assert_eq!(
        error.downcast_ref::<CallFailure>(),
        Some(&CallFailure::CameraStart)
    );
    assert_eq!(actor.camera_device.as_deref(), Some("old"));
    assert!(matches!(
        actor.camera_start.as_ref().map(|start| &start.purpose),
        Some(Purpose::Restore)
    ));
    actor
        .camera_started(Err(CallFailure::CameraStart.into()))
        .await;
    assert_eq!(
        actor.camera_notice,
        Some(CallNotice::PreviousCameraNotRestarted)
    );
    assert!(actor.camera_start.is_none());
}
