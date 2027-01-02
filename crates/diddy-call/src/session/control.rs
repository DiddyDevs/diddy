// Shared by the native and WebRTC session actors.
/// The answer to a command that the call has, if it got it.
async fn answered(sent: Result<()>, response: oneshot::Receiver<Result<()>>) -> Result<()> {
    sent?;
    response
        .await
        .map_err(|_| anyhow::Error::new(CallFailure::CallEnded))?
}

/// Asks the system for the camera where it has to be asked. A browser does that itself, once
/// the camera is opened.
pub async fn camera_permission() -> Result<()> {
    #[cfg(feature = "livekit")]
    camera::request_permission().await?;
    Ok(())
}

/// Where [`CallEvent`]s go.
pub type EventSink = async_channel::Sender<CallEvent>;

#[derive(Clone, Debug, Default)]
pub struct JoinOptions {
    /// Join in the pre-2026 Element Call format (membership as room state):
    /// only visible to Element Call builds that predate MSC4143's rewrite.
    pub legacy_format: bool,
    /// The room is a one-to-one chat: the call rings instead of notifying, and
    /// ends when it is declined, unanswered or the other person leaves.
    pub direct: bool,
    /// We are starting the call, so tell the room (MSC4075). Off when joining
    /// or answering one. Nothing is said anyway if somebody is already in.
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

    /// Shares `source` or the default screen (chosen in the portal on Wayland).
    /// A smooth share sends twice as many frames.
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
        if on {
            // The permission dialog must not block other call commands.
            camera_permission().await?;
        }
        self.turn_camera(on).await
    }

    /// [`Self::set_camera`] without asking for the camera. The call has the command when
    /// this returns, before whatever is said next; the future is its answer.
    pub fn turn_camera(&self, on: bool) -> impl Future<Output = Result<()>> + use<> {
        let (reply, response) = oneshot::channel();
        answered(self.send(Command::Camera { on, reply }), response)
    }

    /// As [`Self::turn_camera`], the call has the command when this returns. The answer comes
    /// once the camera sends, which takes as long as the app is away.
    pub fn set_camera_device(
        &self,
        id: Option<String>,
    ) -> impl Future<Output = Result<()>> + use<> {
        let (reply, response) = oneshot::channel();
        answered(self.send(Command::CameraDevice { id, reply }), response)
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

    /// Raises or lowers our hand. The roster shows it at once.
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
        talking_muted: false,
        mic_problem: None,
        missing_keys: 0,
        unverified_device: false,
        ping_ms: None,
    }
}

// Keep requested audio separate so an intervening push-to-talk release or
// manual mute survives the end of dictation.
fn effective_audio(requested: &LocalFlags, mask: CallAudio) -> LocalFlags {
    LocalFlags {
        muted: requested.muted || mask.muted,
        deafened: requested.deafened || mask.deafened,
    }
}
