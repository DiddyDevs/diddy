//! Settings → Calls & Audio: calls, push to talk, the app's sounds and talking
//! to an agent. Watch together's settings are the plugin's (Settings → Plugins).

use diddy_audio::AppSound;
use diddy_core::call_volumes::CallVolumes;
use diddy_core::settings::{AgentMute, InputMode, NoiseSuppressionLevel};
use gpui::prelude::*;
use gpui::{AnyElement, Context, PathPromptOptions, SharedString, Window, div, px};

use super::SettingsView;
use super::cells::{self, Cell, Cells};
use super::kit::{self, Tone, button, card, hint, row, section, segmented, switch, switch_row};
use super::layout::Setting;
use super::rows::{Look, Row, switch_cell};
use crate::audio::Audio;
use crate::components::{IconButton, h_flex, icon};
use crate::icons::Icon;
use crate::settings as prefs;
use crate::soundboard_hotkeys_model::hotkey_from_press;
use crate::theme::ActiveTheme as _;

/// A sound of the settings list with its title and description.
struct SoundRow {
    sound: AppSound,
    title: &'static str,
    description: &'static str,
}

const MESSAGES: [SoundRow; 3] = [
    SoundRow {
        sound: AppSound::Message,
        title: diddy_i18n::t_mark!("New message"),
        description: diddy_i18n::t_mark!("A message that notifies you."),
    },
    SoundRow {
        sound: AppSound::Mention,
        title: diddy_i18n::t_mark!("Mention"),
        description: diddy_i18n::t_mark!("A message that mentions you."),
    },
    SoundRow {
        sound: AppSound::Invitation,
        title: diddy_i18n::t_mark!("Invitation"),
        description: diddy_i18n::t_mark!("You are invited to a room."),
    },
];

const CALLS: [SoundRow; 8] = [
    SoundRow {
        sound: AppSound::CallRinging,
        title: diddy_i18n::t_mark!("Incoming call"),
        description: diddy_i18n::t_mark!("Rings while someone calls you."),
    },
    SoundRow {
        sound: AppSound::CallRingback,
        title: diddy_i18n::t_mark!("Outgoing call"),
        description: diddy_i18n::t_mark!(
            "Rings while you call someone, until they answer or decline."
        ),
    },
    SoundRow {
        sound: AppSound::CallJoin,
        title: diddy_i18n::t_mark!("You join"),
        description: diddy_i18n::t_mark!("You enter a call."),
    },
    SoundRow {
        sound: AppSound::ParticipantJoin,
        title: diddy_i18n::t_mark!("Someone joins"),
        description: diddy_i18n::t_mark!("Another person joins your call."),
    },
    SoundRow {
        sound: AppSound::ParticipantLeave,
        title: diddy_i18n::t_mark!("Someone leaves"),
        description: diddy_i18n::t_mark!("Another person leaves your call."),
    },
    SoundRow {
        sound: AppSound::CallLeave,
        title: diddy_i18n::t_mark!("You leave"),
        description: diddy_i18n::t_mark!("You leave the call."),
    },
    SoundRow {
        sound: AppSound::CallDeclined,
        title: diddy_i18n::t_mark!("Call declined"),
        description: diddy_i18n::t_mark!("The person you call declines."),
    },
    SoundRow {
        sound: AppSound::ConnectionLost,
        title: diddy_i18n::t_mark!("Connection lost"),
        description: diddy_i18n::t_mark!("Your call loses its connection."),
    },
];

const CONTROLS: [SoundRow; 11] = [
    SoundRow {
        sound: AppSound::Mute,
        title: diddy_i18n::t_mark!("Microphone off"),
        description: diddy_i18n::t_mark!("You mute yourself."),
    },
    SoundRow {
        sound: AppSound::Unmute,
        title: diddy_i18n::t_mark!("Microphone on"),
        description: diddy_i18n::t_mark!("You unmute yourself."),
    },
    SoundRow {
        sound: AppSound::Deafen,
        title: diddy_i18n::t_mark!("Headphones off"),
        description: diddy_i18n::t_mark!("You deafen yourself."),
    },
    SoundRow {
        sound: AppSound::Undeafen,
        title: diddy_i18n::t_mark!("Headphones on"),
        description: diddy_i18n::t_mark!("You undeafen yourself."),
    },
    SoundRow {
        sound: AppSound::CameraOn,
        title: diddy_i18n::t_mark!("Camera on"),
        description: diddy_i18n::t_mark!("You turn the camera on."),
    },
    SoundRow {
        sound: AppSound::CameraOff,
        title: diddy_i18n::t_mark!("Camera off"),
        description: diddy_i18n::t_mark!("You turn the camera off."),
    },
    SoundRow {
        sound: AppSound::ScreenShareOn,
        title: diddy_i18n::t_mark!("Stream starts"),
        description: diddy_i18n::t_mark!("You start sharing your screen."),
    },
    SoundRow {
        sound: AppSound::ScreenShareOff,
        title: diddy_i18n::t_mark!("Stream ends"),
        description: diddy_i18n::t_mark!("You stop sharing your screen."),
    },
    SoundRow {
        sound: AppSound::PushToTalkOn,
        title: diddy_i18n::t_mark!("Push to talk opens"),
        description: diddy_i18n::t_mark!(
            "A soft click when holding the push-to-talk key opens your microphone."
        ),
    },
    SoundRow {
        sound: AppSound::PushToTalkOff,
        title: diddy_i18n::t_mark!("Push to talk closes"),
        description: diddy_i18n::t_mark!(
            "A soft click when letting go closes your microphone again."
        ),
    },
    SoundRow {
        sound: AppSound::MicrophoneChanged,
        title: diddy_i18n::t_mark!("Microphone changed"),
        description: diddy_i18n::t_mark!("You pick another microphone."),
    },
];

/// The description of the calls switch; `forced` by the same switch for
/// messages, which also drops keys from unverified devices.
pub fn calls_verified_description(on: bool, forced: bool) -> String {
    if !forced {
        return verified_only_description(on).to_owned();
    }
    diddy_i18n::t!(
        "Always on while messages go only to verified devices (Settings → Chat). {{description}}",
        description = verified_only_description(true)
    )
}

/// What "Only verified devices" does, depending on whether it is `on`.
pub fn verified_only_description(on: bool) -> &'static str {
    if on {
        diddy_i18n::t!(
            "Call keys are exchanged only with devices their owner verified, and only while this device is verified. People on other devices, and everybody while this device is not verified, cannot hear or see you, nor you them; the call says whose key was refused. Applies to the next call you join."
        )
    } else {
        diddy_i18n::t!(
            "Off: like Element, call keys are exchanged with every device of the people in the call, verified or not, so calls with an old or freshly signed-in device work. Still refused: people you verified whose identity changed since. Applies to the next call you join."
        )
    }
}

/// Delays of "Release delay", in ms.
const DELAYS: [u16; 5] = [0, 100, 200, 300, 500];

/// What a key recording sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyTarget {
    PushToTalk,
    AgentVoice,
    /// The key of a soundboard clip.
    Clip(crate::audio::ClipId),
}

impl SettingsView {
    pub(super) fn calls_row(&self, setting: Setting, cx: &mut Context<Self>) -> Option<Row> {
        let s = prefs::current(cx);
        let row = Row::new(setting.title());
        Some(match setting {
            Setting::NoiseSuppression => row
                .note(diddy_i18n::t!(
                    "Removes background noise such as keyboard, fan and room noise from your microphone."
                ))
                .switch("noise-suppression", s.noise_suppression, |v, _, cx| {
                    prefs::edit(cx, |s| s.noise_suppression = v)
                }),
            Setting::VoiceProcessing => row
                .note(diddy_i18n::t!(
                    "Echo cancellation, noise suppression and auto gain, for calls on speakers instead of headphones."
                ))
                .switch("voice-processing", s.voice_processing, |v, _, cx| {
                    prefs::edit(cx, |s| s.voice_processing = v)
                }),
            Setting::NoiseStrength => row
                .note(diddy_i18n::t!(
                    "Strong also removes keyboard clicks, music and loud room noise, but can make your voice sound less natural."
                ))
                .choice(
                    "noise-suppression-level",
                    Look::Segments,
                    [diddy_i18n::t!("Standard"), diddy_i18n::t!("Strong")],
                    Some(usize::from(
                        s.noise_suppression_level == NoiseSuppressionLevel::Strong,
                    )),
                    |index, _, cx| {
                        prefs::edit(cx, |s| {
                            s.noise_suppression_level = if index == 1 {
                                NoiseSuppressionLevel::Strong
                            } else {
                                NoiseSuppressionLevel::Standard
                            }
                        })
                    },
                ),
            Setting::EchoCancellation => row
                .note(diddy_i18n::t!(
                    "Stops others from hearing their own voice back when you use speakers instead of headphones."
                ))
                .switch("echo-cancellation", s.echo_cancellation, |v, _, cx| {
                    prefs::edit(cx, |s| s.echo_cancellation = v)
                }),
            Setting::AutoMicVolume => row
                .note(diddy_i18n::t!(
                    "Raises a quiet microphone to a normal speaking level."
                ))
                .switch("auto-mic-volume", s.automatic_mic_volume, |v, _, cx| {
                    prefs::edit(cx, |s| s.automatic_mic_volume = v)
                }),
            Setting::CallTrust => {
                let forced = self
                    .state
                    .read(cx)
                    .core()
                    .message_verified_devices_only_in_force();
                let on = s.call_verified_devices_only || forced;
                row.note(calls_verified_description(on, forced)).switch_unless(
                    forced,
                    "call-verified-devices-only",
                    on,
                    |v, _, cx| prefs::edit(cx, |s| s.call_verified_devices_only = v),
                )
            }
            Setting::Device(kind) => {
                let options = self.devices.read(cx).options(kind, cx);
                let picker = self.devices.clone();
                let ids: Vec<_> = options.choices.iter().map(|(id, _)| id.clone()).collect();
                row.choice(
                    "call-device",
                    Look::Menu,
                    options.choices.into_iter().map(|(_, label)| label),
                    options.selected,
                    move |index, _, cx| {
                        if let Some(id) = ids.get(index).cloned() {
                            picker.update(cx, |picker, cx| picker.select(kind, id, cx));
                        }
                    },
                )
                .error(options.error.map(Into::into))
            }
            Setting::CallVolumes => {
                let row = row.note(diddy_i18n::t!(
                    "Right-click a person in a call to set how loud they are for you, in later calls too."
                ));
                if s.call_volumes.is_empty() {
                    return Some(row);
                }
                let reset = diddy_i18n::t!("Reset volumes");
                row.button("reset-call-volumes", reset, Tone::Secondary, |_, _, cx| {
                    prefs::edit(cx, |s| s.call_volumes = CallVolumes::default())
                })
                .action(reset)
            }
            Setting::SoundVolume => row
                .note(diddy_i18n::t!(
                    "App sounds and the soundboard, as you hear them."
                ))
                .own(volume_control(s.sound_volume)),
            _ => return None,
        })
    }

    /// The volume of the app's sounds on a phone.
    pub(super) fn volume_cell(&self, window: &mut Window, cx: &mut Context<Self>) -> Cell {
        let end = |glyph| Some(icon(glyph, px(20.)).into_any_element());
        let volume = f32::from(prefs::get(cx).sound_volume);
        Cell::own(
            "sound-volume",
            cells::slider(
                cx,
                window,
                "sound-volume-slider",
                volume,
                (0., 100., 5.),
                end(Icon::VolumeMute),
                end(Icon::VolumeHigh),
                None,
                |value, _, cx| prefs::edit(cx, |s| s.sound_volume = value as u8),
            ),
        )
    }

    /// What a phone shows of a sound in the list: its own file, or that it is off.
    pub(super) fn sound_value(&self, sound: AppSound, cx: &gpui::App) -> SharedString {
        let custom = cx
            .try_global::<Audio>()
            .and_then(|audio| audio.custom_sounds.name(sound));
        if !prefs::get(cx).sound_enabled(sound.id()) {
            diddy_i18n::t!("Off").into()
        } else {
            custom.map_or_else(|| diddy_i18n::t!("Standard").into(), Into::into)
        }
    }

    /// One sound on a phone: whether it plays, how it sounds, and an own file for it.
    pub(super) fn sound_cells(&self, sound: AppSound, cx: &mut Context<Self>) -> Vec<Cells> {
        let theme = cx.theme().clone();
        let custom = cx
            .try_global::<Audio>()
            .and_then(|audio| audio.custom_sounds.name(sound));
        let description = MESSAGES
            .iter()
            .chain(&CALLS)
            .chain(&CONTROLS)
            .find(|row| row.sound == sound)
            .map_or("", |row| row.description);
        let play = Cells::new()
            .cell(switch_cell(
                "sound-enabled",
                diddy_i18n::t!("Play this sound"),
                prefs::get(cx).sound_enabled(sound.id()),
                false,
                move |on, _, cx| prefs::edit(cx, |s| s.set_sound_enabled(sound.id(), on)),
            ))
            .cell(
                Cell::new("sound-play", diddy_i18n::t!("Listen"))
                    .color(theme.primary)
                    .on_press(move |_, _, cx| {
                        if let Some(audio) = cx.try_global::<Audio>() {
                            audio.player.audition(sound);
                        }
                    }),
            )
            .note(diddy_i18n::text(description));
        let mut own = Cells::titled(diddy_i18n::t!("Tone")).cell(
            Cell::new("sound-replace", diddy_i18n::t!("Choose an own sound…"))
                .color(theme.primary)
                .detail(custom.clone().map(Into::into))
                .on_press(cx.listener(move |this, _, _, cx| this.replace_sound(sound, cx))),
        );
        if custom.is_some() {
            own = own.cell(
                Cell::new("sound-reset", diddy_i18n::t!("Use the standard sound"))
                    .color(theme.primary)
                    .on_press(cx.listener(move |this, _, _, cx| this.reset_sound(sound, cx))),
            );
        }
        vec![play, own.error(self.sound_errors.get(&sound).cloned())]
    }

    pub(super) fn calls_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let s = prefs::current(cx);

        let rows = self.desktop_rows(
            &[
                Setting::NoiseSuppression,
                Setting::VoiceProcessing,
                Setting::NoiseStrength,
                Setting::EchoCancellation,
                Setting::AutoMicVolume,
            ],
            window,
            cx,
        );
        let calls = section(diddy_i18n::t!("Calls"), vec![card(cx, rows)]);
        let volumes = self.desktop_rows(&[Setting::CallVolumes], window, cx);
        let device_rows = std::iter::once(self.devices.clone().into_any_element()).chain(volumes);
        let devices = section(
            diddy_i18n::t!("Microphone, speakers & camera"),
            vec![card(cx, device_rows.collect())],
        );
        let encryption = self.desktop_rows(&[Setting::CallTrust], window, cx);
        let encryption = section(diddy_i18n::t!("Encryption"), vec![card(cx, encryption)]);

        // Push to talk.
        let ptt = s.input_mode == InputMode::PushToTalk;
        let mode = segmented(
            "input-mode",
            diddy_i18n::t!("Input mode"),
            &[
                diddy_i18n::t!("Voice activity"),
                diddy_i18n::t!("Push to talk"),
            ],
            usize::from(ptt),
            |index, _, cx| {
                prefs::edit(cx, |s| {
                    s.input_mode = if index == 1 {
                        InputMode::PushToTalk
                    } else {
                        InputMode::VoiceActivity
                    }
                })
            },
        );
        let mut ptt_rows = vec![row(
            cx,
            diddy_i18n::t!("Input mode"),
            Some(if ptt && s.push_to_talk_key.is_empty() {
                // The microphone must not look closed while it is open.
                diddy_i18n::t!(
                    "Choose a key below: until then your microphone stays open in calls."
                )
                .into()
            } else if ptt {
                diddy_i18n::t!("Your microphone is open only while you hold the push-to-talk key.")
                    .into()
            } else {
                diddy_i18n::t!("Your microphone is open while it is on (voice activity).").into()
            }),
            Some(mode),
        )];
        if ptt {
            let recording = self.recording == Some(HotkeyTarget::PushToTalk);
            let key = hotkey_button(
                "ptt-key",
                &s.push_to_talk_key,
                recording,
                HotkeyTarget::PushToTalk,
                cx.weak_entity(),
            );
            ptt_rows.push(row(
                cx,
                diddy_i18n::t!("Push-to-talk key"),
                Some(
                    if recording {
                        diddy_i18n::t!("Press the key or combination now (Escape cancels).")
                    } else if cfg!(target_os = "linux") {
                        diddy_i18n::t!(
                            "Also works while Diddy is in the background, except under Wayland."
                        )
                    } else {
                        diddy_i18n::t!("Also works while Diddy is in the background.")
                    }
                    .into(),
                ),
                Some(key),
            ));
            let delay_labels: Vec<String> = DELAYS
                .iter()
                .map(|d| {
                    if *d == 0 {
                        diddy_i18n::t!("None").to_owned()
                    } else {
                        format!("{d} ms")
                    }
                })
                .collect();
            let labels: Vec<&str> = delay_labels.iter().map(String::as_str).collect();
            let nearest = DELAYS
                .iter()
                .enumerate()
                .min_by_key(|(_, d)| d.abs_diff(s.push_to_talk_release_ms))
                .map_or(0, |(index, _)| index);
            ptt_rows.push(row(
                cx,
                diddy_i18n::t!("Release delay"),
                Some(diddy_i18n::t!("How long the microphone stays open after you let go, so the end of a word is not cut off.").into()),
                Some(segmented(
                    "release-delay",
                    diddy_i18n::t!("Release delay"),
                    &labels,
                    nearest,
                    |index, _, cx| prefs::edit(cx, |s| s.push_to_talk_release_ms = DELAYS[index]),
                )),
            ));
        }
        let push_to_talk = section(diddy_i18n::t!("Push to talk"), vec![card(cx, ptt_rows)]);

        // The app's sounds.
        let sounds = |this: &Self,
                      title: &'static str,
                      id: &'static str,
                      rows: &[SoundRow],
                      cx: &mut Context<Self>| {
            let s = prefs::current(cx);
            let custom = cx
                .try_global::<Audio>()
                .map(|audio| audio.custom_sounds.clone());
            let rows = rows
                .iter()
                .enumerate()
                .map(|(index, sound)| {
                    let sound_id = sound.sound.id();
                    let description = sound_description(
                        sound.description,
                        custom.as_ref().and_then(|custom| custom.name(sound.sound)),
                        this.sound_errors
                            .get(&sound.sound)
                            .map(|error| error.as_ref()),
                    );
                    let has_custom = custom
                        .as_ref()
                        .is_some_and(|custom| custom.name(sound.sound).is_some());
                    sound_row(
                        cx,
                        (id, index),
                        sound,
                        description,
                        has_custom,
                        s.sound_enabled(sound_id),
                    )
                })
                .collect();
            section(title, vec![card(cx, rows)])
        };
        let soundboard = self.soundboard_section(cx);
        let volume = self.desktop_rows(&[Setting::SoundVolume], window, cx);
        let volume = section(diddy_i18n::t!("Sounds"), vec![card(cx, volume)]);
        let sounds_messages = sounds(
            self,
            diddy_i18n::t!("Sounds: Messages"),
            "sound-messages",
            &MESSAGES,
            cx,
        );
        let sounds_calls = sounds(
            self,
            diddy_i18n::t!("Sounds: Calls"),
            "sound-calls",
            &CALLS,
            cx,
        );
        let sounds_controls = sounds(
            self,
            diddy_i18n::t!("Sounds: Your controls"),
            "sound-controls",
            &CONTROLS,
            cx,
        );

        // Talking to an agent.
        if self.recording == Some(HotkeyTarget::AgentVoice)
            && !(s.agent_voice_enabled && s.agent_voice_detect)
        {
            self.set_recording(None, cx);
        }
        let mut agent_rows = vec![switch_row(
            cx,
            "agent-enabled",
            diddy_i18n::t!("Enable Talking to an agent"),
            Some(diddy_i18n::t!(
                "Show when you’re dictating during a call. Choose whether to mute your microphone and share your status."
            )),
            s.agent_voice_enabled,
            |v, _, cx| prefs::edit(cx, |s| s.agent_voice_enabled = v),
        )];
        if s.agent_voice_enabled {
            agent_rows.push(switch_row(
                cx,
                "agent-detect",
                diddy_i18n::t!("Detect dictation hotkey"),
                Some(diddy_i18n::t!(
                    "You can also use diddy --agent-voice start, stop or toggle during a call."
                )),
                s.agent_voice_detect,
                |v, _, cx| prefs::edit(cx, |s| s.agent_voice_detect = v),
            ));
        }
        if s.agent_voice_enabled && s.agent_voice_detect {
            let recording = self.recording == Some(HotkeyTarget::AgentVoice);
            agent_rows.push(row(
                cx,
                diddy_i18n::t!("Hotkey"),
                Some(
                    if recording {
                        diddy_i18n::t!("Press the key now (Escape cancels).")
                    } else {
                        diddy_i18n::t!("Works with any dictation tool (OpenWhispr, Wispr Flow, ...): set the same key here.")
                    }
                    .into(),
                ),
                Some(hotkey_button(
                    "agent-key",
                    &s.agent_voice_hotkey,
                    recording,
                    HotkeyTarget::AgentVoice,
                    cx.weak_entity(),
                )),
            ));
            agent_rows.push(switch_row(
                cx,
                "agent-background",
                diddy_i18n::t!("Also in the background"),
                Some(diddy_i18n::t!("Reserves the key for Diddy system-wide. Other apps, such as a dictation tool using the same key, then no longer get it; use a key of its own, or leave this off.")),
                s.agent_voice_background,
                |v, _, cx| prefs::edit(cx, |s| s.agent_voice_background = v),
            ));
            agent_rows.push(row(
                cx,
                diddy_i18n::t!("Hotkey works like"),
                None,
                Some(segmented(
                    "agent-mode",
                    diddy_i18n::t!("Hotkey works like"),
                    &[
                        diddy_i18n::t!("Hold"),
                        diddy_i18n::t!("Press to start / stop"),
                    ],
                    usize::from(s.agent_voice_toggle),
                    |index, _, cx| prefs::edit(cx, |s| s.agent_voice_toggle = index == 1),
                )),
            ));
            if crate::agent_voice::clashes(&s) {
                agent_rows.push(hint(cx, diddy_i18n::t!("This key is used by push to talk. Choose another key to enable dictation detection.")));
            }
        }
        if s.agent_voice_enabled {
            let mute_hint = match s.agent_voice_mute {
                AgentMute::Off => {
                    diddy_i18n::t!("The call stays as it is while you talk to the agent.")
                }
                AgentMute::Mute => {
                    diddy_i18n::t!(
                        "Mutes your microphone while you talk to the agent and unmutes you afterwards."
                    )
                }
                AgentMute::FullMute => {
                    diddy_i18n::t!(
                        "Mutes your microphone and the sound of the call while you talk to the agent, and restores both afterwards."
                    )
                }
            };
            agent_rows.push(row(
                cx,
                diddy_i18n::t!("Mute in the call meanwhile"),
                Some(mute_hint.into()),
                Some(segmented(
                    "agent-mute",
                    diddy_i18n::t!("Mute in the call meanwhile"),
                    &[
                        diddy_i18n::t!("Off"),
                        diddy_i18n::t!("Mute"),
                        diddy_i18n::t!("Full mute"),
                    ],
                    match s.agent_voice_mute {
                        AgentMute::Off => 0,
                        AgentMute::Mute => 1,
                        AgentMute::FullMute => 2,
                    },
                    |index, _, cx| {
                        prefs::edit(cx, |s| {
                            s.agent_voice_mute =
                                [AgentMute::Off, AgentMute::Mute, AgentMute::FullMute][index]
                        })
                    },
                )),
            ));
            agent_rows.push(switch_row(
                cx,
                "agent-show",
                diddy_i18n::t!("Share my status with others in the call"),
                Some(diddy_i18n::t!(
                    "Send your dictation status to other participants’ devices."
                )),
                s.agent_voice_show_others,
                |v, _, cx| prefs::edit(cx, |s| s.agent_voice_show_others = v),
            ));
        }
        let agent = section(
            diddy_i18n::t!("Talking to an agent"),
            vec![card(cx, agent_rows)],
        );

        // Both are about keys, which a phone does not have.
        let keys = crate::native::native(cx).is_none();
        let mut sections = vec![devices];
        sections.extend(keys.then_some(push_to_talk));
        sections.extend([
            calls,
            soundboard,
            volume,
            sounds_messages,
            sounds_calls,
            sounds_controls,
        ]);
        sections.extend(keys.then_some(agent));
        sections.push(encryption);
        sections
    }

    /// Takes the next key press as the hotkey being recorded. Returns whether
    /// the event was used.
    pub(super) fn record_hotkey(
        &mut self,
        key: &str,
        modifiers: &gpui::Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self.recording else {
            return false;
        };
        if key == "escape" {
            self.set_recording(None, cx);
            cx.notify();
            return true;
        }
        // A modifier alone is not a key yet.
        if matches!(
            key,
            "shift" | "control" | "alt" | "platform" | "function" | ""
        ) {
            return true;
        }
        if let HotkeyTarget::Clip(id) = target {
            // Keys the app needs stay unset; the press is swallowed all the same.
            if let Some(hotkey) = hotkey_from_press(key, modifiers) {
                self.set_clip_hotkey(id, Some(hotkey.to_setting()), cx);
                self.set_recording(None, cx);
            }
            cx.notify();
            return true;
        }
        let mut parts = Vec::new();
        if modifiers.control {
            parts.push("ctrl");
        }
        if modifiers.alt {
            parts.push("alt");
        }
        if modifiers.shift {
            parts.push("shift");
        }
        if modifiers.platform {
            parts.push(if cfg!(target_os = "macos") {
                "cmd"
            } else {
                "super"
            });
        }
        parts.push(key);
        let hotkey = parts.join("+");
        prefs::edit(cx, |s| match target {
            HotkeyTarget::PushToTalk => s.push_to_talk_key = hotkey,
            HotkeyTarget::AgentVoice => s.agent_voice_hotkey = hotkey,
            HotkeyTarget::Clip(_) => {}
        });
        self.set_recording(None, cx);
        cx.notify();
        true
    }

    /// Starts or ends the recording of a key. While one is recorded, no
    /// soundboard key plays.
    pub(super) fn set_recording(&mut self, target: Option<HotkeyTarget>, cx: &mut Context<Self>) {
        self.recording = target;
        crate::soundboard_hotkeys::set_recording(target.is_some(), cx);
        crate::agent_voice::recording(target.is_some(), cx);
    }

    /// Ends a recording when the window closes.
    pub fn stop_recording(&mut self, cx: &mut Context<Self>) {
        self.set_recording(None, cx);
    }
}

/// The button that shows a hotkey and records a new one when clicked.
fn hotkey_button(
    id: &'static str,
    key: &str,
    recording: bool,
    target: HotkeyTarget,
    view: gpui::WeakEntity<SettingsView>,
) -> AnyElement {
    let label = if recording {
        diddy_i18n::t!("Press a key...").to_owned()
    } else if key.is_empty() {
        diddy_i18n::t!("Not set").to_owned()
    } else {
        format_hotkey(key)
    };
    button(
        id,
        label,
        if recording {
            Tone::Primary
        } else {
            Tone::Secondary
        },
        move |_, _, cx| {
            view.update(cx, |this, cx| {
                let next = if this.recording == Some(target) {
                    None
                } else {
                    Some(target)
                };
                this.set_recording(next, cx);
                cx.notify();
            })
            .ok();
        },
    )
    .into_any_element()
}

/// `ctrl+shift+space` as `Ctrl + Shift + Space`.
pub fn format_hotkey(key: &str) -> String {
    key.split('+')
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

/// How loud the app sounds and the soundboard are to us.
fn volume_control(volume: u8) -> gpui::Div {
    let step = |key: &'static str, glyph: Icon, label: &'static str, next: u8| {
        IconButton::new(key, glyph, label)
            .disabled(next == volume)
            .on_click(move |_, _, cx| prefs::edit(cx, |s| s.sound_volume = next))
    };
    h_flex()
        .gap(px(4.))
        .child(step(
            "sound-quieter",
            Icon::Minus,
            diddy_i18n::t!("Quieter"),
            volume.saturating_sub(10),
        ))
        .child(
            div()
                .min_w(kit::fs(44.))
                .text_center()
                .text_size(kit::fs(13.))
                .child(format!("{volume}%")),
        )
        .child(step(
            "sound-louder",
            Icon::Plus,
            diddy_i18n::t!("Louder"),
            volume.saturating_add(10).min(100),
        ))
}

/// A row's description: the error of the last replacement, else the sound's
/// description with the own file's name ("… Own sound: ding.mp3").
fn sound_description(description: &str, custom: Option<String>, error: Option<&str>) -> String {
    match (error, custom) {
        (Some(error), _) => error.to_owned(),
        (None, Some(name)) => diddy_i18n::t!(
            "{{description}} Own sound: {{name}}",
            description = diddy_i18n::text(description),
            name = name
        ),
        (None, None) => diddy_i18n::text(description).to_owned(),
    }
}

/// What a row says about an own file that was fine when it was chosen.
fn unusable_sound(name: &str, error: &str) -> String {
    diddy_i18n::t!(
        "{{name}} can no longer be played, so you hear the built-in sound. {{error}}",
        name = name,
        error = error
    )
}

impl SettingsView {
    /// Looks whether the own sounds still play and says so where one does not:
    /// playing falls back to the built-in sound without a word.
    pub(super) fn check_own_sounds(&mut self, cx: &mut Context<Self>) {
        let Some(custom) = cx
            .try_global::<Audio>()
            .map(|audio| audio.custom_sounds.clone())
        else {
            return;
        };
        let names = custom.clone();
        let check = cx.background_spawn(async move { custom.unusable() });
        cx.spawn(async move |this, cx| {
            let unusable = check.await;
            let _ = this.update(cx, |this, cx| {
                for (sound, failure) in unusable {
                    // Reset meanwhile.
                    let Some(name) = names.name(sound) else {
                        continue;
                    };
                    this.sound_errors.entry(sound).or_insert_with(|| {
                        unusable_sound(&name, &crate::audio::failure_text(&failure)).into()
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for an audio file and plays it in place of `sound` from now on.
    fn replace_sound(&mut self, sound: AppSound, cx: &mut Context<Self>) {
        let Some(custom) = cx
            .try_global::<Audio>()
            .map(|audio| audio.custom_sounds.clone())
        else {
            return;
        };
        let paths = crate::choose_files(
            cx,
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(diddy_i18n::t!("Replace").into()),
            },
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    #[cfg(target_family = "wasm")]
                    {
                        custom.set_chosen(sound, &path, diddy_core::chosen_files::take(&path)?)
                    }
                    #[cfg(not(target_family = "wasm"))]
                    {
                        custom.set(sound, &path)
                    }
                })
                .await;
            if result.is_ok() {
                cx.update(|cx| crate::phone_alerts::sound_changed(sound, cx));
            }
            let _ = this.update(cx, |this, cx| this.sound_changed(sound, result, true, cx));
        })
        .detach();
    }

    /// Goes back to the built-in sound.
    fn reset_sound(&mut self, sound: AppSound, cx: &mut Context<Self>) {
        let Some(custom) = cx
            .try_global::<Audio>()
            .map(|audio| audio.custom_sounds.clone())
        else {
            return;
        };
        let task = cx.background_spawn(async move { custom.reset(sound) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if result.is_ok() {
                cx.update(|cx| crate::phone_alerts::sound_changed(sound, cx));
            }
            let _ = this.update(cx, |this, cx| this.sound_changed(sound, result, false, cx));
        })
        .detach();
    }

    fn sound_changed(
        &mut self,
        sound: AppSound,
        result: anyhow::Result<()>,
        play: bool,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(()) => {
                self.sound_errors.remove(&sound);
                if let Some(audio) = cx.try_global::<Audio>() {
                    audio.player.reload(sound);
                    if play {
                        audio.player.audition(sound);
                    }
                }
            }
            Err(error) => {
                self.sound_errors
                    .insert(sound, crate::audio::error_text(&error).into());
            }
        }
        cx.notify();
    }
}

/// A row of one sound: play, Replace, Reset while it has an own file, a switch.
fn sound_row(
    cx: &mut Context<SettingsView>,
    id: (&'static str, usize),
    sound: &SoundRow,
    description: String,
    has_custom: bool,
    enabled: bool,
) -> AnyElement {
    let app_sound = sound.sound;
    let on_replace = cx.listener(move |this, _, _, cx| this.replace_sound(app_sound, cx));
    let on_reset = cx.listener(move |this, _, _, cx| this.reset_sound(app_sound, cx));
    let play = IconButton::new((id.0, id.1 + 1000), Icon::Play, diddy_i18n::t!("Play")).on_click(
        move |_, _, cx| {
            if let Some(audio) = cx.try_global::<Audio>() {
                audio.player.audition(app_sound);
            }
        },
    );
    let replace = button(
        (id.0, id.1 + 2000),
        diddy_i18n::t!("Replace"),
        Tone::Secondary,
        on_replace,
    );
    let reset = has_custom.then(|| {
        button(
            (id.0, id.1 + 3000),
            diddy_i18n::t!("Reset"),
            Tone::Quiet,
            on_reset,
        )
    });
    row(
        cx,
        diddy_i18n::text(sound.title),
        Some(description.into()),
        Some(
            h_flex()
                .gap(px(8.))
                .child(play)
                .child(replace)
                .children(reset)
                .child(div().w(px(4.)))
                .child(switch(
                    id,
                    diddy_i18n::text(sound.title),
                    enabled,
                    move |value, _, cx| {
                        prefs::edit(cx, |s| s.set_sound_enabled(app_sound.id(), value))
                    },
                ))
                .into_any_element(),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_switch_says_what_each_position_means() {
        assert!(verified_only_description(true).contains("only with devices their owner verified"));
        assert!(verified_only_description(false).contains("verified or not"));
        assert!(verified_only_description(false).contains("identity changed"));
        assert!(calls_verified_description(true, true).starts_with("Always on while"));
        assert_eq!(
            calls_verified_description(false, false),
            verified_only_description(false)
        );
        for on in [true, false] {
            assert!(verified_only_description(on).ends_with("Applies to the next call you join."));
        }
    }

    #[test]
    fn german_settings_keep_english_search_and_translate_own_sounds() {
        // The language setting is process-wide. Other UI tests expect English.
        const CHILD: &str = "DIDDY_TEST_GERMAN_SETTINGS";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("german_settings_keep_english_search_and_translate_own_sounds")
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        assert_eq!(diddy_i18n::select("de"), "de");
        let titles = ["appearance", "erscheinungsbild"].map(|term| {
            super::super::layout::find(term, &Default::default())
                .into_iter()
                .any(|hit| hit.title == "Erscheinungsbild")
        });
        let sound = sound_description("You enter a call.", Some("ding.wav".into()), None);
        assert_eq!(
            (titles, sound.as_str()),
            (
                [true, true],
                "Du trittst einem Anruf bei. Eigener Ton: ding.wav"
            )
        );
    }

    #[test]
    fn descriptions_name_the_own_sound_or_the_error() {
        assert_eq!(
            sound_description("New message.", None, None),
            "New message."
        );
        assert_eq!(
            sound_description("New message.", Some("ding.mp3".into()), None),
            "New message. Own sound: ding.mp3"
        );
        assert_eq!(
            sound_description(
                "New message.",
                Some("ding.mp3".into()),
                Some("This file cannot be used.")
            ),
            "This file cannot be used."
        );
        assert_eq!(
            unusable_sound("ding.mp3", "The file could not be read."),
            "ding.mp3 can no longer be played, so you hear the built-in sound. \
             The file could not be read."
        );
    }
}
