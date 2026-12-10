//! Settings → Calls & Audio: calls, push to talk, the app's sounds, talking
//! to an agent and watch together.

use diddy_audio::AppSound;
use diddy_core::settings::{AgentMute, InputMode};
use gpui::prelude::*;
use gpui::{AnyElement, Context, PathPromptOptions, SharedString, Window, div, px};

use diddy_core::planned::issue;

use super::SettingsView;
use super::kit::{
    self, Tone, button, card, disabled_button, hint, not_applied, pill, row, section, segmented,
    switch, switch_row,
};
use crate::audio::Audio;
use crate::components::{h_flex, icon};
use crate::icons::Icon;
use crate::settings as prefs;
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
        title: "New message",
        description: "A message that notifies you.",
    },
    SoundRow {
        sound: AppSound::Mention,
        title: "Mention",
        description: "A message that mentions you.",
    },
    SoundRow {
        sound: AppSound::Invitation,
        title: "Invitation",
        description: "You are invited to a room.",
    },
];

const CALLS: [SoundRow; 8] = [
    SoundRow {
        sound: AppSound::CallRinging,
        title: "Incoming call",
        description: "Rings while someone calls you.",
    },
    SoundRow {
        sound: AppSound::CallRingback,
        title: "Outgoing call",
        description: "Rings while you call someone, until they answer or decline.",
    },
    SoundRow {
        sound: AppSound::CallJoin,
        title: "You join",
        description: "You enter a call.",
    },
    SoundRow {
        sound: AppSound::ParticipantJoin,
        title: "Someone joins",
        description: "Another person joins your call.",
    },
    SoundRow {
        sound: AppSound::ParticipantLeave,
        title: "Someone leaves",
        description: "Another person leaves your call.",
    },
    SoundRow {
        sound: AppSound::CallLeave,
        title: "You leave",
        description: "You leave the call.",
    },
    SoundRow {
        sound: AppSound::CallDeclined,
        title: "Call declined",
        description: "The person you call declines.",
    },
    SoundRow {
        sound: AppSound::ConnectionLost,
        title: "Connection lost",
        description: "Your call loses its connection.",
    },
];

const CONTROLS: [SoundRow; 11] = [
    SoundRow {
        sound: AppSound::Mute,
        title: "Microphone off",
        description: "You mute yourself.",
    },
    SoundRow {
        sound: AppSound::Unmute,
        title: "Microphone on",
        description: "You unmute yourself.",
    },
    SoundRow {
        sound: AppSound::Deafen,
        title: "Headphones off",
        description: "You deafen yourself.",
    },
    SoundRow {
        sound: AppSound::Undeafen,
        title: "Headphones on",
        description: "You undeafen yourself.",
    },
    SoundRow {
        sound: AppSound::CameraOn,
        title: "Camera on",
        description: "You turn the camera on.",
    },
    SoundRow {
        sound: AppSound::CameraOff,
        title: "Camera off",
        description: "You turn the camera off.",
    },
    SoundRow {
        sound: AppSound::ScreenShareOn,
        title: "Stream starts",
        description: "You start sharing your screen.",
    },
    SoundRow {
        sound: AppSound::ScreenShareOff,
        title: "Stream ends",
        description: "You stop sharing your screen.",
    },
    SoundRow {
        sound: AppSound::PushToTalkOn,
        title: "Push to talk opens",
        description: "A soft click when holding the push-to-talk key opens your microphone.",
    },
    SoundRow {
        sound: AppSound::PushToTalkOff,
        title: "Push to talk closes",
        description: "A soft click when letting go closes your microphone again.",
    },
    SoundRow {
        sound: AppSound::MicrophoneChanged,
        title: "Microphone changed",
        description: "You pick another microphone.",
    },
];

/// Delays of "Release delay", in ms.
const DELAYS: [u16; 5] = [0, 100, 200, 300, 500];

/// What a key recording sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyTarget {
    PushToTalk,
    AgentVoice,
}

impl SettingsView {
    pub(super) fn calls_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let s = prefs::current(cx);

        // Nothing to put back until volumes of people can be set.
        let reset_volumes = disabled_button(cx, "reset-volumes", "Reset volumes", Tone::Secondary);
        let calls = card(
                cx,
                vec![
                    switch_row(
                        cx,
                        "noise-suppression",
                        "Noise suppression",
                        Some("Removes background noise such as keyboard, fan and room noise from your microphone."),
                        s.noise_suppression,
                        |v, _, cx| prefs::edit(cx, |s| s.noise_suppression = v),
                    ),
                    switch_row(
                        cx,
                        "voice-processing",
                        "Voice processing",
                        Some("Echo cancellation, noise suppression and auto gain, for calls on speakers instead of headphones."),
                        s.voice_processing,
                        |v, _, cx| prefs::edit(cx, |s| s.voice_processing = v),
                    ),
                    switch_row(
                        cx,
                        "auto-mic-volume",
                        "Automatic mic volume",
                        Some("Raises a quiet microphone to a normal speaking level."),
                        s.automatic_mic_volume,
                        |v, _, cx| prefs::edit(cx, |s| s.automatic_mic_volume = v),
                    ),
                    self.devices.clone().into_any_element(),
                    row(
                        cx,
                        "Volumes of people",
                        Some(
                            format!(
                                "Setting the volume of one person in a call is not implemented yet (#{}).",
                                issue::CALL_VOLUMES
                            )
                            .into(),
                        ),
                        Some(reset_volumes.into_any_element()),
                    ),
                ],
        );
        let calls = section(
            "Calls",
            vec![
                calls,
                not_applied(
                    cx,
                    "Calls always use echo cancellation and noise suppression. The three switches above are",
                ),
            ],
        );

        // Push to talk.
        let ptt = s.input_mode == InputMode::PushToTalk;
        let mode = segmented(
            cx,
            "input-mode",
            &["Voice activity", "Push to talk"],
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
            "Input mode",
            Some(if ptt {
                // The microphone must not look closed while it is open.
                SharedString::from(format!(
                    "Push to talk is not implemented yet (#{}): your microphone stays open in calls.",
                    issue::PUSH_TO_TALK
                ))
            } else {
                "Your microphone is open while it is on (voice activity).".into()
            }),
            Some(mode),
        )];
        if ptt {
            let recording = self.recording == Some(HotkeyTarget::PushToTalk);
            let key = hotkey_button(
                cx,
                "ptt-key",
                &s.push_to_talk_key,
                recording,
                HotkeyTarget::PushToTalk,
                cx.weak_entity(),
            );
            ptt_rows.push(row(
                cx,
                "Push-to-talk key",
                Some(
                    if recording {
                        "Press the key or combination now (Escape cancels)."
                    } else {
                        "The key is saved for when push to talk works."
                    }
                    .into(),
                ),
                Some(key),
            ));
            let delay_labels: Vec<String> = DELAYS
                .iter()
                .map(|d| {
                    if *d == 0 {
                        "None".to_owned()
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
                "Release delay",
                Some("How long the microphone stays open after you let go, so the end of a word is not cut off.".into()),
                Some(segmented(cx, "release-delay", &labels, nearest, |index, _, cx| {
                    prefs::edit(cx, |s| s.push_to_talk_release_ms = DELAYS[index])
                })),
            ));
        }
        let push_to_talk = section(
            "Push to talk",
            vec![
                card(cx, ptt_rows),
                hint(
                    cx,
                    format!(
                        "Push to talk is not implemented yet (#{}).",
                        issue::PUSH_TO_TALK
                    ),
                ),
            ],
        );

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
        let volume = section(
            "Sounds",
            vec![
                card(cx, vec![volume_row(cx, prefs::current(cx).sound_volume)]),
                hint(
                    cx,
                    format!(
                        "The push to talk sounds play once push to talk works (#{}).",
                        issue::PUSH_TO_TALK
                    ),
                ),
            ],
        );
        let sounds_messages = sounds(self, "Sounds: Messages", "sound-messages", &MESSAGES, cx);
        let sounds_calls = sounds(self, "Sounds: Calls", "sound-calls", &CALLS, cx);
        let sounds_controls = sounds(
            self,
            "Sounds: Your controls",
            "sound-controls",
            &CONTROLS,
            cx,
        );

        // Talking to an agent.
        let mut agent_rows = vec![switch_row(
            cx,
            "agent-detect",
            "Detect dictation hotkey",
            Some(
                "While you hold the hotkey of your dictation tool, you are shown as talking to an agent.",
            ),
            s.agent_voice_detect,
            |v, _, cx| prefs::edit(cx, |s| s.agent_voice_detect = v),
        )];
        if s.agent_voice_detect {
            let recording = self.recording == Some(HotkeyTarget::AgentVoice);
            agent_rows.push(row(
                cx,
                "Hotkey",
                Some(
                    if recording {
                        "Press the key now (Escape cancels)."
                    } else {
                        "Works with any dictation tool (OpenWhispr, Wispr Flow, ...): set the same key here."
                    }
                    .into(),
                ),
                Some(hotkey_button(
                    cx,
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
                "Also in the background",
                Some("Reserves the key for Diddy system-wide. Other apps, such as a dictation tool using the same key, then no longer get it; use a key of its own, or leave this off."),
                s.agent_voice_background,
                |v, _, cx| prefs::edit(cx, |s| s.agent_voice_background = v),
            ));
            agent_rows.push(row(
                cx,
                "Hotkey works like",
                None,
                Some(segmented(
                    cx,
                    "agent-mode",
                    &["Hold", "Press to start / stop"],
                    usize::from(s.agent_voice_toggle),
                    |index, _, cx| prefs::edit(cx, |s| s.agent_voice_toggle = index == 1),
                )),
            ));
            let mute_hint = match s.agent_voice_mute {
                AgentMute::Off => "The call stays as it is while you talk to the agent.",
                AgentMute::Mute => {
                    "Mutes your microphone while you talk to the agent and unmutes you afterwards."
                }
                AgentMute::FullMute => {
                    "Mutes your microphone and the sound of the call while you talk to the agent, and restores both afterwards."
                }
            };
            agent_rows.push(row(
                cx,
                "Mute in the call meanwhile",
                Some(mute_hint.into()),
                Some(segmented(
                    cx,
                    "agent-mute",
                    &["Off", "Mute", "Full mute"],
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
                "Show the others in the call",
                Some("The others in your call see that you talk to an agent."),
                s.agent_voice_show_others,
                |v, _, cx| prefs::edit(cx, |s| s.agent_voice_show_others = v),
            ));
        }
        let agent = section(
            "Talking to an agent",
            vec![
                card(cx, agent_rows),
                hint(
                    cx,
                    format!(
                        "Not implemented yet (#{}): calls do not react to the hotkey.",
                        issue::AGENT_WATCH
                    ),
                ),
            ],
        );

        let watch = section(
            "Watch together",
            vec![
                card(
                    cx,
                    vec![switch_row(
                        cx,
                        "sponsorblock",
                        "Skip segments with SponsorBlock",
                        Some(
                            "Community data from SponsorBlock (sponsor.ajay.app, by Ajay Ramachandran and contributors, CC BY-NC-SA 4.0). When you skip, the video jumps for everybody in the call.",
                        ),
                        s.watch_together_sponsorblock,
                        |v, _, cx| prefs::edit(cx, |s| s.watch_together_sponsorblock = v),
                    )],
                ),
                hint(
                    cx,
                    format!(
                        "Watching videos together in a call is not implemented yet (#{}).",
                        issue::WATCH_TOGETHER
                    ),
                ),
            ],
        );
        vec![
            calls,
            push_to_talk,
            soundboard,
            volume,
            sounds_messages,
            sounds_calls,
            sounds_controls,
            agent,
            watch,
        ]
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
            self.recording = None;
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
        });
        self.recording = None;
        cx.notify();
        true
    }
}

/// The button that shows a hotkey and records a new one when clicked.
fn hotkey_button(
    cx: &gpui::App,
    id: &'static str,
    key: &str,
    recording: bool,
    target: HotkeyTarget,
    view: gpui::WeakEntity<SettingsView>,
) -> AnyElement {
    let label = if recording {
        "Press a key...".to_owned()
    } else if key.is_empty() {
        "Not set".to_owned()
    } else {
        format_hotkey(key)
    };
    button(
        cx,
        id,
        label,
        if recording {
            Tone::Primary
        } else {
            Tone::Secondary
        },
        move |_, _, cx| {
            view.update(cx, |this, cx| {
                this.recording = if this.recording == Some(target) {
                    None
                } else {
                    Some(target)
                };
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
fn volume_row(cx: &gpui::App, volume: u8) -> AnyElement {
    let step = |key: &'static str, glyph: Icon, next: u8| {
        kit::icon_square(cx, key, glyph)
            .when(next == volume, |el| el.opacity(0.4))
            .on_click(move |_, _, cx| prefs::edit(cx, |s| s.sound_volume = next))
    };
    let controls = h_flex()
        .gap(px(6.))
        .child(step(
            "sound-quieter",
            Icon::Minus,
            volume.saturating_sub(10),
        ))
        .child(
            div()
                .w(px(40.))
                .text_center()
                .text_size(kit::fs(12.))
                .child(format!("{volume}%")),
        )
        .child(step(
            "sound-louder",
            Icon::Plus,
            volume.saturating_add(10).min(100),
        ));
    row(
        cx,
        "Sound volume",
        Some("App sounds and the soundboard, as you hear them.".into()),
        Some(controls.into_any_element()),
    )
}

/// A row's description: the error of the last replacement, else the sound's
/// description with the own file's name ("… Own sound: ding.mp3").
fn sound_description(description: &str, custom: Option<String>, error: Option<&str>) -> String {
    match (error, custom) {
        (Some(error), _) => error.to_owned(),
        (None, Some(name)) => format!("{description} Own sound: {name}"),
        (None, None) => description.to_owned(),
    }
}

impl SettingsView {
    /// Asks for an audio file and plays it in place of `sound` from now on.
    fn replace_sound(&mut self, sound: AppSound, cx: &mut Context<Self>) {
        let Some(custom) = cx
            .try_global::<Audio>()
            .map(|audio| audio.custom_sounds.clone())
        else {
            return;
        };
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Replace".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { custom.set(sound, &path) })
                .await;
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
                self.sound_errors.insert(sound, format!("{error:#}").into());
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
    let hover = cx.theme().ghost_hover;
    let play = div()
        .id((id.0, id.1 + 1000))
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .hover(move |el| el.bg(hover))
        .child(icon(Icon::Play, px(14.)))
        .on_click(move |_, _, cx| {
            if let Some(audio) = cx.try_global::<Audio>() {
                audio.player.audition(app_sound);
            }
        });
    let replace = pill(
        cx,
        (id.0, id.1 + 2000),
        "Replace",
        Tone::Secondary,
        on_replace,
    );
    let reset = has_custom.then(|| pill(cx, (id.0, id.1 + 3000), "Reset", Tone::Quiet, on_reset));
    row(
        cx,
        sound.title,
        Some(description.into()),
        Some(
            h_flex()
                .gap(px(8.))
                .child(play)
                .child(replace)
                .children(reset)
                .child(div().w(px(4.)))
                .child(switch(cx, id, enabled, move |value, _, cx| {
                    prefs::edit(cx, |s| s.set_sound_enabled(app_sound.id(), value))
                }))
                .into_any_element(),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
