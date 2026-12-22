//! Link cards and their pictures, loaded once per link.
//!
//! The core keeps the answers too; this keeps the state per link so a render
//! pass never asks twice, and redraws the views that wait when something arrives.
//! A link that gave nothing (or an error) stays empty for the session.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use diddy_core::{LinkCard, PreviewImage};
use gpui::{App, AppContext as _, EntityId, Global, RenderImage};

use crate::media_budget::{self, Key};
use crate::preview_shrink;
use crate::state::AppState;
use crate::waiting::{self, Waiting};

/// Cards kept in memory at once.
const MAX_CARDS: usize = 300;
/// Failed picture keys remembered per session before older ones may retry.
const MAX_FAILED_PICTURES: usize = 256;

/// A decoded, downscaled card picture and its pixel dimensions.
#[derive(Clone)]
pub struct Picture {
    pub image: Arc<RenderImage>,
    pub size: (u32, u32),
}

enum Slot {
    Loading,
    Ready(Picture),
    Failed,
}

#[derive(Default)]
struct LinkUi {
    /// Completed cards, bounded by `MAX_CARDS` via `card_order`.
    cards: HashMap<(String, bool), Option<Arc<LinkCard>>>,
    card_order: VecDeque<(String, bool)>,
    /// Card requests currently in flight; kept out of `card_order` so eviction
    /// never orphans an in-flight entry from the bound.
    cards_loading: HashSet<(String, bool)>,
    /// Decoded pictures are bounded and visibility-protected by `media_budget`.
    pictures: HashMap<PreviewImage, Slot>,
    failed_pictures: VecDeque<PreviewImage>,
    /// The views to redraw once a card or a picture arrives.
    cards_waiting: Waiting<(String, bool)>,
    pictures_waiting: Waiting<PreviewImage>,
}

impl LinkUi {
    fn touch_card(&mut self, key: &(String, bool)) {
        if let Some(pos) = self.card_order.iter().position(|k| k == key) {
            self.card_order.remove(pos);
        }
        self.card_order.push_back(key.clone());
    }

    fn finish_card(&mut self, key: (String, bool), card: Option<Arc<LinkCard>>) {
        self.cards_loading.remove(&key);
        if self.cards.contains_key(&key) {
            self.cards.insert(key.clone(), card);
            self.touch_card(&key);
            return;
        }
        while self.cards.len() >= MAX_CARDS {
            let Some(oldest) = self.card_order.pop_front() else {
                break;
            };
            self.cards.remove(&oldest);
        }
        self.cards.insert(key.clone(), card);
        self.card_order.push_back(key);
    }

    fn record_failed_picture(&mut self, key: PreviewImage) {
        while self.failed_pictures.len() >= MAX_FAILED_PICTURES {
            let Some(oldest) = self.failed_pictures.pop_front() else {
                break;
            };
            if matches!(self.pictures.get(&oldest), Some(Slot::Failed)) {
                self.pictures.remove(&oldest);
            }
        }
        self.pictures.insert(key.clone(), Slot::Failed);
        self.failed_pictures.push_back(key);
    }
}

impl Global for LinkUi {}

/// What the card of a link looks like right now.
pub enum CardState {
    Loading,
    Empty,
    Ready(Arc<LinkCard>),
}

/// The card of `url`, started loading on the first call; `view` is redrawn
/// once it is there.
pub fn card(
    url: &str,
    timestamp_ms: u64,
    encrypted: bool,
    view: Option<EntityId>,
    cx: &mut App,
) -> CardState {
    let key = (url.to_owned(), encrypted);
    let ui = cx.default_global::<LinkUi>();
    if let Some(card) = ui.cards.get(&key) {
        let state = match card {
            Some(card) => CardState::Ready(card.clone()),
            None => CardState::Empty,
        };
        ui.touch_card(&key);
        return state;
    }
    ui.cards_waiting.wait(key.clone(), view);
    if ui.cards_loading.contains(&key) {
        return CardState::Loading;
    }
    ui.cards_loading.insert(key.clone());
    let request =
        AppState::global(cx)
            .read(cx)
            .core()
            .link_card(url.to_owned(), timestamp_ms, encrypted);
    cx.spawn(async move |cx| {
        let card = match request.await {
            Ok(card) => card,
            Err(err) => {
                tracing::debug!("loading the card of {} failed: {err:#}", key.0);
                None
            }
        };
        cx.update(|cx| {
            let ui = cx.default_global::<LinkUi>();
            let redraw = ui.cards_waiting.arrived(&key);
            ui.finish_card(key, card);
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
    CardState::Loading
}

/// The picture of a card, or `None` while it loads or if it failed.
///
/// `view` registers the picture with [`media_budget`] so visible cards never
/// evict each other and are trimmed once scrolled out of view.
pub fn picture(image: &PreviewImage, view: Option<EntityId>, cx: &mut App) -> Option<Picture> {
    media_budget::draw(Key::LinkPicture(image.clone()), view, cx);
    let ui = cx.default_global::<LinkUi>();
    match ui.pictures.get(image) {
        Some(Slot::Ready(picture)) => return Some(picture.clone()),
        Some(Slot::Failed) => return None,
        Some(Slot::Loading) => {
            ui.pictures_waiting.wait(image.clone(), view);
            return None;
        }
        None => {}
    }
    ui.pictures.insert(image.clone(), Slot::Loading);
    ui.pictures_waiting.wait(image.clone(), view);
    let request = AppState::global(cx)
        .read(cx)
        .core()
        .fetch_link_image(image.clone());
    let key = image.clone();
    cx.spawn(async move |cx| {
        let result = request.await;
        if cx.update(|cx| {
            if !media_budget::scrolled_past(&Key::LinkPicture(key.clone()), view, cx) {
                return false;
            }
            let ui = cx.default_global::<LinkUi>();
            ui.pictures.remove(&key);
            ui.pictures_waiting.arrived(&key);
            true
        }) {
            return;
        }
        let decoded = match result {
            Ok(bytes) => cx
                .background_spawn(async move { preview_shrink::decode(&bytes) })
                .await
                .map(|frame| {
                    let size = frame.buffer().dimensions();
                    let decoded_bytes = (size.0 as usize)
                        .saturating_mul(size.1 as usize)
                        .saturating_mul(4);
                    (
                        Picture {
                            image: Arc::new(RenderImage::new(vec![frame])),
                            size,
                        },
                        decoded_bytes,
                    )
                }),
            Err(err) => {
                tracing::debug!("loading a card picture failed: {err:#}");
                None
            }
        };
        cx.update(|cx| {
            let redraw = cx.default_global::<LinkUi>().pictures_waiting.arrived(&key);
            match decoded {
                Some((picture, bytes)) => {
                    let replaced = cx
                        .default_global::<LinkUi>()
                        .pictures
                        .insert(key.clone(), Slot::Ready(picture));
                    if let Some(Slot::Ready(old)) = replaced {
                        cx.drop_image(old.image, None);
                    }
                    media_budget::ready(Key::LinkPicture(key), bytes, cx);
                }
                None => {
                    cx.default_global::<LinkUi>().record_failed_picture(key);
                }
            }
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
    None
}

pub(crate) fn evict_picture(key: &PreviewImage, cx: &mut App) {
    let removed = cx.default_global::<LinkUi>().pictures.remove(key);
    if let Some(Slot::Ready(picture)) = removed {
        cx.drop_image(picture.image, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loading_burst_never_breaks_card_bound() {
        let mut ui = LinkUi::default();
        let total = MAX_CARDS + 50;
        for i in 0..total {
            ui.cards_loading
                .insert((format!("https://example.org/{i}"), false));
        }
        for i in 0..total {
            ui.finish_card((format!("https://example.org/{i}"), false), None);
        }
        assert!(ui.cards_loading.is_empty());
        assert_eq!(ui.cards.len(), MAX_CARDS);
        assert_eq!(ui.card_order.len(), MAX_CARDS);
    }
}
