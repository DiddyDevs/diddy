//! Tells the user that something they asked for did not happen, where the
//! place they asked from is gone by then or has no room for a message (a menu,
//! a button in the timeline).

use diddy_core::moderation::ModerationAction;
use gpui::App;

use crate::state::AppState;

/// One notice for all of them: the latest failure is the one just asked for.
const KEY: &str = "action-failed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FailedAction {
    Pin,
    Unpin,
    EndPoll,
    OpenChat,
    JoinOldRoom,
    /// A button on the card of a bot, which sends a command.
    CardCommand,
    /// The buttons in the row of somebody who asks to join.
    LetIn,
    TurnDown,
    CopyPicture,
    /// "Download" of a picture, whose message has no line for a save that failed.
    SaveFile,
    /// Taking a reaction back.
    React,
}

impl FailedAction {
    pub fn pinning(pin: bool) -> Self {
        if pin { Self::Pin } else { Self::Unpin }
    }

    pub fn answering(answer: ModerationAction) -> Self {
        if answer == ModerationAction::Invite {
            Self::LetIn
        } else {
            Self::TurnDown
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Pin => diddy_i18n::t!("Could not pin the message"),
            Self::Unpin => diddy_i18n::t!("Could not unpin the message"),
            Self::EndPoll => diddy_i18n::t!("Could not end the poll"),
            Self::OpenChat => diddy_i18n::t!("Could not open the chat"),
            Self::JoinOldRoom => diddy_i18n::t!("Could not join the old room"),
            Self::CardCommand => diddy_i18n::t!("Could not send the command"),
            Self::LetIn => diddy_i18n::t!("Could not let them in"),
            Self::TurnDown => diddy_i18n::t!("Could not turn down the request"),
            Self::CopyPicture => diddy_i18n::t!("Could not copy the picture"),
            Self::SaveFile => diddy_i18n::t!("Could not save the file"),
            Self::React => diddy_i18n::t!("Could not change your reaction"),
        }
    }

    /// Shows the failure in a card and logs it. The title says what failed,
    /// so the card only adds the reason, as short as it is to be had.
    pub fn tell(self, error: &anyhow::Error, cx: &mut App) {
        tracing::warn!("{self:?} failed: {error:#}");
        let body =
            diddy_core::server_words(error).unwrap_or_else(|| error.root_cause().to_string());
        AppState::global(cx).update(cx, |state, cx| {
            state.show_notice(KEY, self.title().to_owned(), body, cx);
        });
    }
}
