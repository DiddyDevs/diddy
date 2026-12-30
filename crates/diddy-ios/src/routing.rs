//! playAndRecord has one route. An HFP input selects its output too,
//! and a speaker override always captures the built-in microphone. On
//! iOS 26.2 the dual route can keep an external microphone with the speaker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Output {
    #[default]
    Automatic,
    Speaker,
    Receiver,
    Headphones,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    /// Only reassert a preference when resuming from another session.
    /// A stream reopen after a Control Center change must leave it alone.
    pub restore: bool,
    pub input: Option<String>,
    pub output: Output,
    /// Use the dual-route category (iOS 26.2+) for a headset microphone and
    /// the built-in loudspeaker.
    pub dual: bool,
}

/// Only an output request or leaving a forced loudspeaker should clear
/// an override. Resetting it for every mic tap can undo the system picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Resume,
    Input,
    Output,
}

impl Choice {
    pub fn changing_input(&self) -> Change {
        if self.output == Output::Speaker {
            Change::Output
        } else {
            Change::Input
        }
    }

    pub fn needs_preferences(&self, change: Change) -> bool {
        change != Change::Resume || self.restore
    }

    pub fn microphone(&mut self, uid: Option<String>, built_in: bool, dual_route: bool) {
        if uid.is_some() && !built_in {
            if self.output == Output::Speaker && dual_route {
                self.dual = true;
            } else {
                self.output = Output::Automatic;
                self.dual = false;
            }
        } else {
            self.dual = false;
        }
        self.input = uid;
    }

    pub fn speaker(&mut self, output: Output, built_in: Option<String>, dual_route: bool) {
        let external = self.input.is_some() && self.input != built_in;
        let speaker = output == Output::Speaker;
        let keep = speaker && external && dual_route;
        if keep {
            self.dual = true;
        } else {
            self.dual = false;
            if speaker || output == Output::Receiver {
                self.input = built_in;
            }
        }
        self.output = output;
    }

    /// Returns whether a dual route was lost and needs an ordinary session.
    pub fn disconnected(&mut self, present: bool) -> bool {
        let was_dual = self.dual;
        if !present {
            self.input = None;
            self.dual = false;
        }
        was_dual && !self.dual
    }

    /// Control Center, the system output picker or an unplug can replace
    /// either half. Do not resurrect a displaced preference on the next call.
    pub fn observed(&mut self, input: Option<&str>, output: Output) {
        if self.restore {
            return;
        }
        if input.is_some() && self.input.as_deref() != input {
            self.input = None;
            self.dual = false;
        }
        if output != self.output {
            self.output = Output::Automatic;
            self.dual = false;
        }
    }

    pub fn suspended(&mut self) {
        self.restore = true;
    }

    pub fn applied(&mut self) {
        self.restore = false;
    }

    pub fn a2dp(&self) -> bool {
        !self.dual && self.output != Output::Receiver
    }

    /// A saved dual choice must keep playout mapped even while it is
    /// suspended or a failed restoration has not completed yet.
    pub fn needs_dual_mapping(&self) -> bool {
        self.dual
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Format {
    pub input: Option<String>,
    pub output: Option<String>,
    pub rate: f64,
    pub inputs: isize,
    pub outputs: isize,
}

impl Format {
    pub fn requires_reopen(self, last: &mut Option<Self>, reset: bool) -> bool {
        if !reset && last.as_ref() == Some(&self) {
            return false;
        }
        *last = Some(self);
        true
    }
}

#[cfg(test)]
mod spec;

#[test]
fn reset_and_same_port_format_changes_reopen_both_streams_once() {
    let mut last = None;
    let mut route = Format {
        input: Some("phone".into()),
        rate: 48000.,
        ..Format::default()
    };
    assert!(route.clone().requires_reopen(&mut last, false));
    assert!(!route.clone().requires_reopen(&mut last, false));
    assert!(route.clone().requires_reopen(&mut last, true));
    route.output = Some("headset".into());
    assert!(route.clone().requires_reopen(&mut last, false));
    route.rate = 24000.;
    assert!(route.clone().requires_reopen(&mut last, false));
    route.outputs = 1;
    assert!(route.clone().requires_reopen(&mut last, false));
    route.input = Some("headset".into());
    assert!(route.clone().requires_reopen(&mut last, false));
    assert!(!route.requires_reopen(&mut last, false));
}

#[test]
fn phone_mic_can_follow_headphones_but_receiver_excludes_a2dp() {
    let mut choice = Choice::default();
    choice.observed(Some("hfp"), Output::Headphones);
    choice.microphone(Some("phone".into()), true, false);
    assert_eq!(choice.changing_input(), Change::Input);
    assert!(choice.a2dp());
    choice.speaker(Output::Receiver, Some("phone".into()), false);
    assert!(!choice.a2dp());
}

#[test]
fn a_control_center_change_replaces_a_request_but_background_playback_does_not() {
    let mut choice = Choice::default();
    choice.speaker(Output::Speaker, Some("phone".into()), false);
    choice.suspended();
    choice.observed(None, Output::Headphones);
    assert_eq!(choice.output, Output::Speaker);
    choice.applied();
    choice.observed(Some("hfp"), Output::Headphones);
    assert_eq!(choice, Choice::default());
}

#[test]
fn dual_route_keeps_the_headset_microphone_with_the_loudspeaker() {
    let mut choice = Choice::default();
    choice.speaker(Output::Speaker, Some("phone".into()), true);
    choice.microphone(Some("hfp".into()), false, true);
    assert!(choice.dual);
    assert_eq!(choice.output, Output::Speaker);
    assert_eq!(choice.input.as_deref(), Some("hfp"));
    assert!(!choice.a2dp());

    let mut reverse = Choice::default();
    reverse.microphone(Some("hfp".into()), false, true);
    assert!(!reverse.dual);
    reverse.speaker(Output::Speaker, Some("phone".into()), true);
    assert!(reverse.dual);
    reverse.speaker(Output::Speaker, Some("phone".into()), false);
    assert!(!reverse.dual);
    assert_eq!(reverse.input.as_deref(), Some("phone"));
}

#[test]
fn a_dual_route_missing_the_headset_falls_back_on_resume() {
    let mut choice = Choice::default();
    choice.speaker(Output::Speaker, Some("phone".into()), true);
    choice.microphone(Some("hfp".into()), false, true);
    assert!(choice.dual);
    choice.suspended();
    assert!(choice.disconnected(false));
    assert!(!choice.dual);
    assert_eq!(choice.input, None);
    assert_eq!(choice.output, Output::Speaker);
}

#[test]
fn pending_dual_restore_keeps_its_mapping_required() {
    let mut choice = Choice::default();
    choice.speaker(Output::Speaker, Some("phone".into()), true);
    choice.microphone(Some("hfp".into()), false, true);
    choice.suspended();
    assert!(choice.restore);
    assert!(choice.needs_dual_mapping());
}

#[test]
fn only_a_forced_loudspeaker_needs_clearing_on_a_mic_tap() {
    let mut choice = Choice::default();
    assert!(!choice.needs_preferences(Change::Resume));
    assert!(choice.needs_preferences(Change::Input));
    choice.speaker(Output::Speaker, Some("phone".into()), false);
    assert_eq!(choice.changing_input(), Change::Output);
    choice.suspended();
    assert!(choice.needs_preferences(Change::Resume));
    choice.applied();
    assert!(!choice.needs_preferences(Change::Resume));
}
