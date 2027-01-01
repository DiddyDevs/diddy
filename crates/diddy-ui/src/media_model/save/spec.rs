//! Saving a file, in every order of clicks on "Download" and "Cancel", answers of the dialog,
//! progress and ends of the download.

use diddy_spec::{Model, Rule, check};

use super::*;

/// The card of one file.
struct Card;

/// One save under way, kept without the code under test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Save {
    /// The place was chosen.
    downloading: bool,
    /// "Cancel" was pressed on it.
    cancelled: bool,
}

#[derive(Clone, Debug)]
struct State {
    shown: Option<SaveState>,
    saves: Vec<Save>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Download,
    Choose(usize),
    Dismiss(usize),
    /// The ticker looks at the download.
    Progress(Option<u8>),
    Cancel,
    /// The save is over: whether the file was written.
    End(usize, bool),
}

impl Model for Card {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            shown: None,
            saves: Vec::new(),
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = vec![Action::Cancel];
        // A second one beside the first is enough to show that there can be two.
        if s.saves.len() < 2 {
            actions.push(Action::Download);
        }
        if s.saves.iter().any(|save| save.downloading) {
            actions.extend([Action::Progress(None), Action::Progress(Some(50))]);
        }
        for (index, save) in s.saves.iter().enumerate() {
            if save.downloading {
                actions.extend([Action::End(index, true), Action::End(index, false)]);
            } else {
                actions.extend([Action::Choose(index), Action::Dismiss(index)]);
            }
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Choose(_) | Action::End(..))
    }

    // As `media_cache` does with each of these.
    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Download => {
                if SaveState::may_start(s.shown.as_ref()) {
                    s.shown = Some(SaveState::Choosing);
                    s.saves.push(Save {
                        downloading: false,
                        cancelled: false,
                    });
                }
            }
            Action::Choose(index) => {
                s.saves[index].downloading = true;
                s.shown = Some(SaveState::Saving(None));
            }
            Action::Dismiss(index) => {
                s.saves.remove(index);
                s.shown = None;
            }
            Action::Progress(percent) => {
                if let Some(next) = s.shown.as_ref().and_then(|shown| shown.progressed(percent)) {
                    s.shown = Some(next);
                }
            }
            Action::Cancel => {
                if let Some(next) = s.shown.as_ref().and_then(SaveState::cancelled) {
                    s.shown = Some(next);
                    if let Some(save) = s.saves.iter_mut().rfind(|save| save.downloading) {
                        save.cancelled = true;
                    }
                }
            }
            Action::End(index, written) => {
                s.saves.remove(index);
                let result = if written {
                    Ok(PathBuf::new())
                } else {
                    Err(String::new())
                };
                s.shown = s.shown.as_ref().and_then(|shown| shown.ended(result));
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a file is saved once at a time",
                "□ (|saves| ≤ 1)",
                |_, s: &State| s.saves.len() <= 1,
            ),
            Rule::step(
                "a cancelled save never shows as failed",
                "□ (end(i, ✗) ∧ cancelled(i) ⇒ ¬failed′)",
                |_, before: &State, action: &Action, after: &State| match *action {
                    Action::End(index, false) if before.saves[index].cancelled => {
                        !matches!(after.shown, Some(SaveState::Failed(_)))
                    }
                    _ => true,
                },
            ),
            Rule::step(
                "a failure nobody asked for shows",
                "□ (end(i, ✗) ∧ ¬cancelled(i) ⇒ failed′)",
                |_, before: &State, action: &Action, after: &State| match *action {
                    Action::End(index, false) if !before.saves[index].cancelled => {
                        matches!(after.shown, Some(SaveState::Failed(_)))
                    }
                    _ => true,
                },
            ),
            Rule::step(
                "a written file shows as saved",
                "□ (end(i, ✓) ⇒ saved′)",
                |_, _: &State, action: &Action, after: &State| {
                    !matches!(action, Action::End(_, true))
                        || matches!(after.shown, Some(SaveState::Saved(_)))
                },
            ),
            Rule::settled(
                "nothing is left saving",
                "◇□ ¬saving",
                |_, s: &State| !s.shown.as_ref().is_some_and(SaveState::is_saving),
            ),
            Rule::possible(
                "a download is cancelled",
                "∃◇ ∃i: cancelled(i)",
                |_, s: &State| s.saves.iter().any(|save| save.cancelled),
            ),
        ]
    }
}

#[test]
fn a_save_ends_as_its_download_and_cancel_say() {
    check(&Card);
}
