use super::*;
use diddy_core::link_preview::Embeds;
use diddy_spec::{Model, Rule, check};
use std::sync::Arc;

struct Playback;
#[derive(Clone, Debug, Default)]
struct State {
    clicked: bool,
    revoked: bool,
    left: bool,
    blocked: bool,
    playing: bool,
}
#[derive(Clone, Debug)]
enum Action {
    Click,
    Revoke,
    Leave,
    Block,
    Paint,
}
impl Model for Playback {
    type State = State;
    type Action = Action;
    fn start(&self) -> State {
        State::default()
    }
    fn actions(&self, _: &State) -> Vec<Action> {
        vec![
            Action::Click,
            Action::Revoke,
            Action::Leave,
            Action::Block,
            Action::Paint,
        ]
    }
    fn must_happen(&self, a: &Action) -> bool {
        matches!(a, Action::Paint)
    }
    fn apply(&self, s: &mut State, a: &Action) {
        match a {
            Action::Click => s.clicked = true,
            Action::Revoke => s.revoked = true,
            Action::Leave => s.left = true,
            Action::Block => s.blocked = true,
            Action::Paint => s.playing = s.clicked,
        }
        let owner = Arc::new(());
        let consent = Consent::new(
            Embeds {
                youtube: true,
                ..Default::default()
            },
            &owner,
        );
        if s.revoked {
            drop(owner)
        }
        s.playing &= allowed(
            &consent,
            "https://youtu.be/M7lc1UVf-VE",
            !s.left,
            !s.blocked,
        );
    }
    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::<Self>::always(
                "only a clicked video in the permitted room can play",
                "□ (playing ⇒ clicked ∧ sameRoom ∧ roomEnabled ∧ current)",
                |_, s| !s.playing || (s.clicked && !s.left && !s.blocked && !s.revoked),
            ),
            Rule::<Self>::possible("click can start playback", "◇ playing", |_, s| s.playing),
        ]
    }
}
#[test]
fn playback_in_every_order() {
    check(&Playback);
}

#[test]
fn web_consent_cannot_grant_a_player_and_old_clicks_stay_revoked() {
    let youtube = "https://youtu.be/M7lc1UVf-VE";
    let tiktok = "https://www.tiktok.com/@scout2015/video/6718335390845095173";
    for (yt, tt) in [(false, false), (true, false), (false, true), (true, true)] {
        let owner = Arc::new(());
        let embeds = Embeds {
            web: true,
            youtube: yt,
            tiktok: tt,
            ..Default::default()
        };
        let ticket = Consent::new(embeds, &owner);
        assert_eq!(allowed(&ticket, youtube, true, true), yt);
        assert_eq!(allowed(&ticket, tiktok, true, true), tt);
        drop(owner);
        let replacement = Arc::new(());
        let current = Consent::new(embeds, &replacement);
        for link in [youtube, tiktok] {
            assert!(!allowed(&ticket, link, true, true));
            assert!(!allowed(&current, link, false, true));
            assert!(!allowed(&current, link, true, false));
        }
    }
}
