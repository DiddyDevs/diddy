//! Hands what the viewer shows to the system of a phone: its share sheet and its photo library.
//! The file lies in a directory of its own until the system is done with it.

use std::path::PathBuf;
use std::time::Duration;

use diddy_core::{MediaContent, MediaKind};
use gpui::{App, AppContext as _, Bounds, Context, Pixels, SharedString, Task};

use super::ImageViewer;
use crate::media_model::shared_file_name;
use crate::native::{self, Haptic, Refused, Sharing};
use crate::state::AppState;

/// How long the viewer says that something worked, or that it did not.
const SAID: Duration = Duration::from_millis(2500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Goal {
    Share,
    Photos,
}

#[derive(Default)]
pub(super) struct HandOver {
    /// What is under way. Dropped with the viewer.
    pub task: Option<(Goal, Task<()>)>,
    /// What came of it.
    pub said: Option<SharedString>,
    quiet: Option<Task<()>>,
}

pub(super) fn sharing(cx: &App) -> Option<Sharing> {
    cx.try_global::<Sharing>().copied()
}

impl ImageViewer {
    /// Loads the file and passes it on, from the button at `from`.
    pub(super) fn hand_over(&mut self, goal: Goal, from: Bounds<Pixels>, cx: &mut Context<Self>) {
        let Some(sharing) = sharing(cx) else {
            return;
        };
        if self.phone.hand_over.task.is_some() {
            return;
        }
        let video = self.media.kind == MediaKind::Video;
        let file = fetch(&self.media, cx);
        let task = cx.spawn(async move |this, cx| {
            let result = match file.await {
                Ok((directory, path)) => {
                    let handed = match goal {
                        Goal::Share => (sharing.share)(&path, from),
                        Goal::Photos => (sharing.save_to_photos)(&path, video),
                    };
                    let result = handed.await;
                    cx.background_spawn(async move { drop(directory) }).await;
                    result
                }
                Err(error) => Err(Refused::Failed(format!("{error:#}"))),
            };
            this.update(cx, |this, cx| {
                this.phone.hand_over.task = None;
                if goal == Goal::Photos {
                    let kind = match result {
                        Ok(()) => Haptic::Success,
                        Err(_) => Haptic::Failure,
                    };
                    native::haptic(kind, cx);
                }
                if let Some(said) = outcome(goal, &result) {
                    this.say(said, cx);
                }
                cx.notify();
            })
            .ok();
        });
        self.phone.hand_over.task = Some((goal, task));
        cx.notify();
    }

    fn say(&mut self, said: String, cx: &mut Context<Self>) {
        self.phone.hand_over.said = Some(said.into());
        self.phone.hand_over.quiet = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAID).await;
            this.update(cx, |this, cx| {
                this.phone.hand_over.said = None;
                cx.notify();
            })
            .ok();
        }));
    }
}

/// The file on disk, in a directory that goes when it is dropped.
fn fetch(
    media: &MediaContent,
    cx: &App,
) -> impl Future<Output = anyhow::Result<(tempfile::TempDir, PathBuf)>> + use<> {
    let core = AppState::global(cx).read(cx).core().clone();
    let source = media.source.clone();
    let name = shared_file_name(&media.filename, media.mimetype.as_deref(), media.kind);
    async move {
        let directory = tempfile::Builder::new().prefix("diddy-share").tempdir()?;
        let path = directory.path().join(name);
        core.save_media(&source, path.clone()).await?;
        Ok((directory, path))
    }
}

/// What the viewer says afterwards. The share sheet tells itself what it did.
fn outcome(goal: Goal, result: &Result<(), Refused>) -> Option<String> {
    match (goal, result) {
        (Goal::Share, Ok(())) => None,
        (Goal::Photos, Ok(())) => Some(diddy_i18n::t!("Saved to Photos").to_owned()),
        (_, Err(Refused::NotAllowed)) => {
            Some(diddy_i18n::t!("Allow Diddy to add photos in the Settings app.").to_owned())
        }
        (_, Err(Refused::Failed(error))) => Some(match goal {
            Goal::Share => diddy_i18n::t!("Could not share: {{error}}", error = error),
            Goal::Photos => diddy_i18n::t!("Could not save: {{error}}", error = error),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_nobody_sees_otherwise_is_said() {
        assert_eq!(outcome(Goal::Share, &Ok(())), None);
        assert_eq!(
            outcome(Goal::Photos, &Ok(())).as_deref(),
            Some("Saved to Photos")
        );
        let failed = Err(Refused::Failed("no space".into()));
        assert_eq!(
            outcome(Goal::Share, &failed).as_deref(),
            Some("Could not share: no space")
        );
        assert_eq!(
            outcome(Goal::Photos, &failed).as_deref(),
            Some("Could not save: no space")
        );
        assert!(
            outcome(Goal::Photos, &Err(Refused::NotAllowed))
                .is_some_and(|said| said.contains("Settings"))
        );
    }
}
