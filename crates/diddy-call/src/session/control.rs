// Shared by the native and WebRTC session actors.
/// Where [`CallEvent`]s go.
pub type EventSink = async_channel::Sender<CallEvent>;

/// The slot of the room-wide call. MSC4143 slot ids are lowercase and the SDK
/// refuses anything else; in the pre-2026 format it sends this slot as Element
/// Call's `m.call#ROOM` by itself.
pub(crate) const SLOT_ID: &str = "m.call#room";
const APPLICATION: &str = "m.call";

#[derive(Clone, Debug, Default)]
pub struct JoinOptions {
    /// Join in the pre-2026 Element Call format (membership as room state):
    /// only visible to Element Call builds that predate MSC4143's rewrite.
    pub legacy_format: bool,
    /// The room is a one-to-one chat: the call rings instead of notifying, and
    /// ends when it is declined, unanswered or the other person leaves.
    pub direct: bool,
    /// We are starting the call, so tell the room (MSC4075). Off when joining
    /// or answering one. The SDK stays quiet anyway if somebody is already in.
    pub announce: bool,
    /// We join with video: what we start is a video call, and the camera is opened while the
    /// call connects. Nothing of it is sent until [`CallHandle::set_camera`] turns it on, which
    /// whoever sets this does once joined.
    pub video: bool,
    /// Device names from [`list_audio_devices`]; `None` is the system default.
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// Persistent ID from [`list_camera_devices`]. Cameras start off.
    pub camera_device: Option<String>,
    /// The switches the call starts with, set before the microphone is
    /// published, so nothing is sent or played that should not be.
    pub audio: CallAudio,
    /// What runs on the microphone (echo cancellation, noise suppression,
    /// automatic gain).
    pub voice: VoiceSettings,
    /// How loud people play for us, by user ID and whether it is the sound of
    /// their screen share; at full volume who is not in it.
    pub volumes: HashMap<(String, bool), f32>,
    /// How loud the call plays on this device, 0 to 1.
    pub volume: f32,
    /// Send what the computer plays along with a screen share.
    pub share_system_sound: bool,
    /// Exchange media keys only with devices cross-signed by their owner, and
    /// only while this one is (MSC4153). Off: with every device of the call's
    /// members, as Element Web and Element Call do.
    pub verified_devices_only: bool,
}

enum Command {
    AgentAudio(CallAudio),
    SetMuted(bool),
    SetDeafened(bool),
    SetVoice(VoiceSettings),
    SetVolumes(HashMap<(String, bool), f32>),
    /// The whole call, for us.
    SetCallVolume(f32),
    /// A member's voice (`screen_share` false) or screen share volume, for us.
    SetVolume {
        member: String,
        screen_share: bool,
        volume: f32,
    },
    ScreenShare {
        source: Option<ShareSource>,
        smooth: bool,
        reply: oneshot::Sender<Result<()>>,
    },
    StopScreenShare,
    ShareSystemSound(bool),
    /// Receive `member`'s screen share, or stop receiving it.
    WatchShare {
        member: String,
        watch: bool,
    },
    InputDevice {
        id: Option<String>,
        reply: oneshot::Sender<Result<()>>,
    },
    OutputDevice {
        id: Option<String>,
        reply: oneshot::Sender<Result<()>>,
    },
    Camera {
        on: bool,
        reply: oneshot::Sender<Result<()>>,
    },
    CameraDevice {
        id: Option<String>,
        reply: oneshot::Sender<Result<()>>,
    },
    PlayClip {
        samples: Vec<f32>,
        local_gain: f32,
        reply: oneshot::Sender<Result<ClipPlaying>>,
    },
    StopClip,
    /// Raise (`true`) or lower our hand.
    Hand {
        raised: bool,
        reply: oneshot::Sender<Result<()>>,
    },
    React {
        emoji: String,
        reply: oneshot::Sender<Result<()>>,
    },
    Leave(oneshot::Sender<()>),
}

/// Control of a running call. Cheap to clone.
#[derive(Clone)]
pub struct CallHandle {
    room_id: String,
    commands: async_channel::Sender<Command>,
}

impl CallHandle {
    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    /// False once the call has ended for any reason.
    pub fn is_running(&self) -> bool {
        !self.commands.is_closed()
    }

    pub fn agent_audio(&self, mask: CallAudio) -> Result<()> {
        self.send(Command::AgentAudio(mask))
    }

    pub fn set_muted(&self, muted: bool) -> Result<()> {
        self.send(Command::SetMuted(muted))
    }

    /// Deafening silences everybody locally.
    pub fn set_deafened(&self, deafened: bool) -> Result<()> {
        self.send(Command::SetDeafened(deafened))
    }

    /// Switches the microphone processing while the call runs.
    pub fn set_voice_settings(&self, voice: VoiceSettings) -> Result<()> {
        self.send(Command::SetVoice(voice))
    }

    /// Replaces [`JoinOptions::volumes`].
    pub fn set_volumes(&self, volumes: HashMap<(String, bool), f32>) -> Result<()> {
        self.send(Command::SetVolumes(volumes))
    }

    /// Plays the whole call at `volume` (0 to 1) on this device only.
    pub fn set_volume(&self, volume: f32) -> Result<()> {
        self.send(Command::SetCallVolume(volume))
    }

    /// Plays `member`'s voice, or with `screen_share` their screen share, at
    /// `volume` (0 to 1) on this device only, whatever is set for the person.
    /// Nothing is sent.
    pub fn set_participant_volume(
        &self,
        member: String,
        screen_share: bool,
        volume: f32,
    ) -> Result<()> {
        self.send(Command::SetVolume {
            member,
            screen_share,
            volume,
        })
    }

    /// Shares `source`, or the default screen (on Wayland: the one picked in
    /// the desktop portal).
    /// Shares `source`, with twice the frames if the motion is to be `smooth`.
    pub async fn start_screen_share(
        &self,
        source: Option<ShareSource>,
        smooth: bool,
    ) -> Result<()> {
        self.request(|reply| Command::ScreenShare {
            source,
            smooth,
            reply,
        })
        .await
    }

    pub fn stop_screen_share(&self) -> Result<()> {
        self.send(Command::StopScreenShare)
    }

    /// Whether a screen share sends the system sound too, now and for the
    /// next share of this call.
    pub fn set_share_system_sound(&self, on: bool) -> Result<()> {
        self.send(Command::ShareSystemSound(on))
    }

    /// Starts or stops watching `member`'s screen share. Until we watch it, it
    /// is neither downloaded nor played. The choice holds while that share
    /// runs.
    pub fn watch_screen_share(&self, member: String, watch: bool) -> Result<()> {
        self.send(Command::WatchShare { member, watch })
    }

    pub async fn set_input_device(&self, id: Option<String>) -> Result<()> {
        self.request(|reply| Command::InputDevice { id, reply })
            .await
    }

    pub async fn set_output_device(&self, id: Option<String>) -> Result<()> {
        self.request(|reply| Command::OutputDevice { id, reply })
            .await
    }

    pub async fn set_camera(&self, on: bool) -> Result<()> {
        #[cfg(feature = "livekit")]
        if on {
            // The permission dialog must not block other call commands.
            camera::request_permission().await?;
        }
        self.request(|reply| Command::Camera { on, reply }).await
    }

    pub async fn set_camera_device(&self, id: Option<String>) -> Result<()> {
        self.request(|reply| Command::CameraDevice { id, reply })
            .await
    }

    /// Plays a soundboard clip into the call, mixed into the microphone,
    /// and to us on the call's speakers.
    pub async fn play_clip(&self, clip: ClipAudio) -> Result<ClipPlaying> {
        let samples =
            soundboard::prepare_clip(&clip.samples, clip.channels, clip.sample_rate, clip.volume);
        let local_gain = f32::from(clip.local_volume.min(100)) / 100.0;
        self.request(|reply| Command::PlayClip {
            samples,
            local_gain,
            reply,
        })
        .await
    }

    /// Ends the soundboard clip that is playing, for everybody.
    pub fn stop_clip(&self) -> Result<()> {
        self.send(Command::StopClip)
    }

    /// Raises or lowers our hand. The roster shows it once the SDK took it.
    pub async fn set_hand_raised(&self, raised: bool) -> Result<()> {
        self.request(|reply| Command::Hand { raised, reply }).await
    }

    /// Reacts with `emoji`. Our tile shows it once it comes back from the room.
    pub async fn send_reaction(&self, emoji: String) -> Result<()> {
        self.request(|reply| Command::React { emoji, reply }).await
    }

    /// Leaves and waits until the membership is gone from the room.
    pub async fn leave(&self) {
        let (done, wait) = oneshot::channel();
        if self.commands.send(Command::Leave(done)).await.is_ok() {
            let _ = wait.await;
        }
    }

    fn send(&self, command: Command) -> Result<()> {
        self.commands
            .try_send(command)
            .map_err(|_| anyhow::Error::new(CallFailure::CallEnded))
    }

    async fn request<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<T>>) -> Command,
    ) -> Result<T> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(command(reply))
            .await
            .map_err(|_| anyhow::Error::new(CallFailure::CallEnded))?;
        response
            .await
            .map_err(|_| anyhow::Error::new(CallFailure::CallEnded))?
    }
}

fn connecting_view(room_id: &str, direct: bool, audio: CallAudio) -> CallSessionView {
    CallSessionView {
        room_id: room_id.to_owned(),
        direct,
        status: crate::view::CallStatus::Connecting,
        muted: audio.muted,
        deafened: audio.deafened,
        camera_on: false,
        screen_sharing: false,
        system_sound: SystemSoundState::Off,
        watching: HashSet::new(),
        encrypted: true,
        participants: Vec::new(),
        video: Vec::new(),
        notice: None,
        mic_problem: None,
        missing_keys: 0,
        unverified_device: false,
        ping_ms: None,
    }
}

/// MSC4143 counts nobody as in the call until a slot is open, so open it when
/// we are the first. Starting a call needs the power level to write
/// `m.rtc.slot` state, which only admins have by default.
#[cfg_attr(target_family = "wasm", allow(clippy::arc_with_non_send_sync))]
async fn ensure_slot(room: &matrix_sdk::Room, format: MembershipFormat) -> Result<()> {
    if format != MembershipFormat::Msc {
        return Ok(());
    }
    let client =
        matrix_rtc_call::RtcClient::new(Arc::new(SdkMatrixBackend::new(room.client().clone())));
    let rtc_room = client
        .room(room.room_id().to_string(), RoomOptions { format })
        .await
        .map_err(|err| CallFailure::RoomStateUnreadable(err.to_string()))?;
    rtc_room.seeded().await;
    let result = if slot_needs_opening(rtc_room.slot_state(SLOT_ID).await.as_ref()) {
        let encrypted = room
            .latest_encryption_state()
            .await
            .is_ok_and(|state| state.is_encrypted());
        let encryption = encrypted.then(|| SlotEncryption {
            encryption_type: "m.per_member".to_owned(),
            extra: Default::default(),
        });
        rtc_room
            .open_slot(SLOT_ID, APPLICATION, encryption)
            .await
            .map_err(|err| {
                debug!("opening the call slot failed: {err}");
                anyhow::Error::new(CallFailure::Denied(CallBlock::Start))
            })
    } else {
        Ok(())
    };
    // Detach this temporary view of the room; the call opens its own.
    rtc_room.close().await;
    result
}

/// Whether the slot has to be opened before joining. The SDK reports a slot
/// nobody ever opened as `Closed`, not as unknown, so only an open one can be
/// left alone.
fn slot_needs_opening(state: Option<&SlotState>) -> bool {
    !state.is_some_and(|state| state.open().is_some())
}

// Keep requested audio separate so an intervening push-to-talk release or
// manual mute survives the end of dictation.
fn effective_audio(requested: &LocalFlags, mask: CallAudio) -> LocalFlags {
    LocalFlags {
        muted: requested.muted || mask.muted,
        deafened: requested.deafened || mask.deafened,
    }
}
