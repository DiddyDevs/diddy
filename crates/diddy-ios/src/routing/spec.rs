use super::*;
use diddy_spec::{Model, Rule, check};

struct Routes;

#[derive(Clone, Copy, Debug)]
enum Action {
    Headset,
    HeadsetDual,
    Speaker,
    SpeakerDual,
    Receiver,
    AutomaticSpeaker,
    Disconnect,
    Automatic,
    RouteChanged,
    Background,
    Interrupted,
    Activated,
}

impl Model for Routes {
    type State = (Choice, Option<Action>);
    type Action = Action;

    fn start(&self) -> Self::State {
        (Choice::default(), None)
    }

    fn actions(&self, _: &Self::State) -> Vec<Action> {
        use Action::*;
        vec![
            Headset,
            HeadsetDual,
            Speaker,
            SpeakerDual,
            Receiver,
            AutomaticSpeaker,
            Disconnect,
            Automatic,
            RouteChanged,
            Background,
            Interrupted,
            Activated,
        ]
    }

    fn must_happen(&self, _: &Action) -> bool {
        false
    }

    fn apply(&self, (choice, last): &mut Self::State, action: &Action) {
        *last = Some(*action);
        match action {
            Action::RouteChanged => choice.observed(Some("phone"), Output::Headphones),
            Action::Background | Action::Interrupted => choice.suspended(),
            Action::Activated => choice.applied(),
            Action::Headset => choice.microphone(Some("hfp".into()), false, false),
            Action::HeadsetDual => choice.microphone(Some("hfp".into()), false, true),
            Action::Speaker => choice.speaker(Output::Speaker, Some("phone".into()), false),
            Action::SpeakerDual => choice.speaker(Output::Speaker, Some("phone".into()), true),
            Action::Receiver => choice.speaker(Output::Receiver, Some("phone".into()), false),
            Action::AutomaticSpeaker => {
                choice.speaker(Output::Automatic, Some("phone".into()), false)
            }
            Action::Disconnect => {
                choice.disconnected(choice.input.as_deref() != Some("hfp"));
            }
            Action::Automatic => choice.microphone(None, false, false),
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::step(
                "playback notifications preserve suspended call choices",
                "□ (restore ∧ route_change ⇒ choice′ = choice)",
                |_, (old, _): &Self::State, action, (new, _): &Self::State| {
                    !old.restore || !matches!(action, Action::RouteChanged) || old == new
                },
            ),
            Rule::always(
                "a suspended session restores preferences on activation",
                "□ (suspended ⇒ restore)",
                |_, (c, last): &Self::State| {
                    !matches!(last, Some(Action::Background | Action::Interrupted)) || c.restore
                },
            ),
            Rule::always(
                "stream restarts respect system changes",
                "□ (activated ⇒ ¬restore)",
                |_, (c, last): &Self::State| !matches!(last, Some(Action::Activated)) || !c.restore,
            ),
            Rule::always(
                "an external microphone releases the built-in output",
                "□ (hfp ∧ ¬dual ⇒ automatic_output)",
                |_, (c, _): &Self::State| {
                    c.input.as_deref() != Some("hfp") || c.dual || c.output == Output::Automatic
                },
            ),
            Rule::always(
                "a missing headset is forgotten",
                "□ (disconnect ⇒ ¬hfp)",
                |_, (c, last): &Self::State| {
                    !matches!(last, Some(Action::Disconnect)) || c.input.as_deref() != Some("hfp")
                },
            ),
            Rule::step(
                "a dual-capable choice keeps the headset microphone with the loudspeaker",
                "□ (dual_headset ∨ dual_speaker ⇒ dual)",
                |_, (old, _): &Self::State, action, (new, _): &Self::State| match action {
                    Action::HeadsetDual => old.output != Output::Speaker || new.dual,
                    Action::SpeakerDual => {
                        old.input.is_none() || old.input.as_deref() == Some("phone") || new.dual
                    }
                    _ => true,
                },
            ),
            Rule::always(
                "the dual route pairs a headset microphone with the loudspeaker",
                "□ (dual ⇒ hfp ∧ speaker)",
                |_, (c, _): &Self::State| {
                    !c.dual || (c.input.as_deref() == Some("hfp") && c.output == Output::Speaker)
                },
            ),
            Rule::always(
                "only the loudspeaker keeps a dual route",
                "□ (receiver ∨ automatic_output ⇒ ¬dual)",
                |_, (c, _): &Self::State| {
                    !matches!(c.output, Output::Receiver | Output::Automatic) || !c.dual
                },
            ),
        ]
    }
}

#[test]
fn the_last_choice_wins() {
    check(&Routes);
}
