//! playAndRecord has one route. An HFP input selects its output too,
//! and a speaker override always captures the built-in microphone.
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

    pub fn microphone(&mut self, uid: Option<String>, built_in: bool) {
        if uid.is_some() && !built_in {
            self.output = Output::Automatic;
        }
        self.input = uid;
    }

    pub fn speaker(&mut self, output: Output, built_in: Option<String>) {
        if matches!(output, Output::Speaker | Output::Receiver) {
            self.input = built_in;
        }
        self.output = output;
    }

    pub fn disconnected(&mut self, present: bool) {
        if !present {
            self.input = None;
        }
    }

    /// Control Center, the system output picker or an unplug can replace
    /// either half. Do not resurrect a displaced preference on the next call.
    pub fn observed(&mut self, input: Option<&str>, output: Output) {
        if self.restore {
            return;
        }
        if input.is_some() && self.input.as_deref() != input {
            self.input = None;
        }
        if output != self.output {
            self.output = Output::Automatic;
        }
    }

    pub fn suspended(&mut self) {
        self.restore = true;
    }

    pub fn applied(&mut self) {
        self.restore = false;
    }

    pub fn a2dp(&self) -> bool {
        self.output != Output::Receiver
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
    choice.microphone(Some("phone".into()), true);
    assert_eq!(choice.changing_input(), Change::Input);
    assert!(choice.a2dp());
    choice.speaker(Output::Receiver, Some("phone".into()));
    assert!(!choice.a2dp());
}

#[test]
fn a_control_center_change_replaces_a_request_but_background_playback_does_not() {
    let mut choice = Choice::default();
    choice.speaker(Output::Speaker, Some("phone".into()));
    choice.suspended();
    choice.observed(None, Output::Headphones);
    assert_eq!(choice.output, Output::Speaker);
    choice.applied();
    choice.observed(Some("hfp"), Output::Headphones);
    assert_eq!(choice, Choice::default());
}

#[test]
fn only_a_forced_loudspeaker_needs_clearing_on_a_mic_tap() {
    let mut choice = Choice::default();
    assert!(!choice.needs_preferences(Change::Resume));
    assert!(choice.needs_preferences(Change::Input));
    choice.speaker(Output::Speaker, Some("phone".into()));
    assert_eq!(choice.changing_input(), Change::Output);
    choice.suspended();
    assert!(choice.needs_preferences(Change::Resume));
    choice.applied();
    assert!(!choice.needs_preferences(Change::Resume));
}
