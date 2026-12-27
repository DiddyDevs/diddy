//! Downloads the pictures of messages a few at a time, in the order of
//! [`crate::picture_queue_model`].

use anyhow::Result;
use async_channel::{Receiver, Sender, bounded};
use diddy_core::CoreFuture;
use futures_util::future::{Either, select};
use gpui::{App, AsyncApp, EntityId, Global};
use web_time::Duration;

use crate::media_budget::{self, Key};
use crate::picture_queue_model::{Queue, Wanted};

/// A download that takes longer lets the next one start: a server that does not
/// answer, or a big file, holds up nobody.
const SLOW: Duration = Duration::from_secs(2);

/// When a picture is downloaded.
pub enum Turn {
    AtOnce,
    /// When it is called, if it is still wanted then.
    Called {
        key: Key,
        view: Option<EntityId>,
        call: Receiver<()>,
    },
}

struct Asked {
    key: Key,
    view: Option<EntityId>,
    call: Sender<()>,
}

#[derive(Default)]
struct Downloads(Queue<Asked>);

impl Global for Downloads {}

/// Gets in line with `key`, which `view` shows or will show soon.
pub fn ask(key: Key, view: Option<EntityId>, cx: &mut App) -> Turn {
    let (sender, call) = bounded(1);
    let asked = Asked {
        key: key.clone(),
        view,
        call: sender,
    };
    cx.default_global::<Downloads>().0.ask(asked);
    // Once the frame has asked for all of its pictures.
    cx.defer(call_next);
    Turn::Called { key, view, call }
}

/// Calls those that there are places for. Other pictures may have come on
/// screen since the last time.
pub fn call_next(cx: &mut App) {
    let mut queue = std::mem::take(&mut cx.default_global::<Downloads>().0);
    while let Some(asked) = queue.next(|asked| media_budget::wanted(&asked.key, asked.view, cx)) {
        if asked.call.try_send(()).is_err() {
            queue.give_back();
        }
    }
    cx.default_global::<Downloads>().0 = queue;
}

fn give_back(cx: &mut App) {
    cx.default_global::<Downloads>().0.give_back();
    call_next(cx);
}

impl Turn {
    /// Downloads with `start` when it is time. `None` if nobody wants the
    /// picture any more by then.
    pub async fn download<T: 'static>(
        self,
        start: impl FnOnce(&mut App) -> CoreFuture<T>,
        cx: &AsyncApp,
    ) -> Option<Result<T>> {
        let Self::Called { key, view, call } = self else {
            return Some(cx.update(start).await);
        };
        call.recv().await.ok();
        let download = cx.update(|cx| {
            if media_budget::wanted(&key, view, cx) == Wanted::Not {
                give_back(cx);
                return None;
            }
            Some(start(cx))
        })?;
        let slow = std::pin::pin!(cx.background_executor().timer(SLOW));
        match select(download, slow).await {
            Either::Left((result, _)) => {
                cx.update(give_back);
                Some(result)
            }
            Either::Right((_, download)) => {
                cx.update(give_back);
                Some(download.await)
            }
        }
    }
}
