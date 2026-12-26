//! The soundboard clip that plays into the call, whoever started it: a click in
//! the call or the clip's key. There is one at a time, and the same click or key
//! stops it.

use anyhow::Result;
use gpui::{App, AppContext as _, BorrowAppContext as _, Global, Task};

use crate::audio::{Audio, ClipId, clip_audio};
use crate::settings;
use crate::state::AppState;

/// Observed by whoever shows the clips.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct NowPlaying {
    /// A clip is being handed to the call.
    starting: bool,
    clip: Option<ClipId>,
}

impl Global for NowPlaying {}

/// What a click on a clip or its key does.
#[derive(Debug, PartialEq, Eq)]
enum Press {
    Play,
    Stop,
    /// Another one is on its way already.
    Nothing,
}

impl NowPlaying {
    pub(crate) fn clip(&self) -> Option<ClipId> {
        self.clip
    }

    fn press(&self, id: ClipId) -> Press {
        if self.clip == Some(id) {
            Press::Stop
        } else if self.starting {
            Press::Nothing
        } else {
            // While another clip plays the call says why this one does not.
            Press::Play
        }
    }

    /// The call took the clip or refused it.
    fn started(&mut self, id: ClipId, plays: bool) {
        self.starting = false;
        if plays {
            self.clip = Some(id);
        }
    }

    fn ended(&mut self, id: ClipId) {
        if self.clip == Some(id) {
            self.clip = None;
        }
    }
}

pub(crate) fn init(cx: &mut App) {
    cx.set_global(NowPlaying::default());
}

/// Plays `id` into the call and to us, or stops it if it plays already. Fails
/// with a message fit for the user.
pub(crate) fn toggle(id: ClipId, cx: &mut App) -> Task<Result<()>> {
    let core = AppState::global(cx).read(cx).core().clone();
    match cx.global::<NowPlaying>().press(id) {
        Press::Nothing => return Task::ready(Ok(())),
        Press::Stop => {
            let stop = core.stop_soundboard_clip();
            return cx.spawn(async move |_| stop.await);
        }
        Press::Play => {}
    }
    cx.update_global::<NowPlaying, _>(|playing, _| playing.starting = true);
    let library = cx.global::<Audio>().soundboard.clone();
    let volume = settings::get(cx).sound_volume;
    let decoded = cx.background_spawn(async move { clip_audio(&library, id, volume) });
    cx.spawn(async move |cx| {
        let started = match decoded.await {
            Ok(clip) => core.play_soundboard_clip(clip).await,
            Err(error) => Err(error),
        };
        cx.update_global::<NowPlaying, _>(|playing, _| playing.started(id, started.is_ok()));
        let end = started?;
        cx.spawn(async move |cx| {
            // It only waits: there is nothing that could go wrong.
            let _ = end.await;
            cx.update_global::<NowPlaying, _>(|playing, _| playing.ended(id));
        })
        .detach();
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clips() -> [ClipId; 2] {
        [ClipId::new_v4(), ClipId::new_v4()]
    }

    #[test]
    fn the_same_click_or_key_stops_the_clip() {
        let [horn, drum] = clips();
        let mut playing = NowPlaying::default();
        assert_eq!(playing.press(horn), Press::Play);
        playing.starting = true;
        assert_eq!(playing.press(horn), Press::Nothing);
        playing.started(horn, true);
        assert_eq!(playing.press(horn), Press::Stop);
        assert_eq!(playing.press(drum), Press::Play);
        // Stopped or over.
        playing.ended(horn);
        assert_eq!(playing.press(horn), Press::Play);
    }

    #[test]
    fn a_refused_clip_leaves_the_one_that_plays() {
        let [horn, drum] = clips();
        let mut playing = NowPlaying::default();
        playing.started(horn, true);
        playing.starting = true;
        playing.started(drum, false);
        assert_eq!(playing.press(horn), Press::Stop);
        // The end of an older clip is not the end of this one.
        playing.ended(drum);
        assert_eq!(playing.clip(), Some(horn));
    }
}
