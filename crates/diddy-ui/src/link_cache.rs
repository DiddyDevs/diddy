//! Link cards and their pictures, loaded once per link.
//!
//! The core keeps the answers too; this keeps the state per link so a render
//! pass never asks twice, and redraws the views that wait when something arrives.
//! A link that gave nothing (or an error) stays empty for the session; a
//! picture that did not come is asked for again ([`picture_retry`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use diddy_core::{LinkCard, PreviewImage, link_preview::Consent};
use gpui::{App, EntityId, Global, RenderImage};

use crate::media_budget::{self, Key};
use crate::picture_retry;
use crate::picture_retry_model::Outcome;
use crate::preview_shrink;
use crate::recency::Recency;
use crate::state::AppState;
use crate::waiting::{self, Waiting};

/// Cards kept in memory at once.
const MAX_CARDS: usize = 300;
/// Cards kept when nobody looks at Diddy: more than fit on a screen.
const KEPT_UNWATCHED: usize = 24;
/// Failed picture keys remembered per session before older ones may retry.
const MAX_FAILED_PICTURES: usize = 64;

/// A decoded, downscaled card picture and its pixel dimensions.
#[derive(Clone)]
pub struct Picture {
    pub image: Arc<RenderImage>,
    pub size: (u32, u32),
}

enum Slot {
    Loading,
    Ready(Picture),
    /// No picture we can read.
    Failed,
}

#[derive(Default)]
struct LinkUi {
    /// Completed cards, bounded by `MAX_CARDS` via `card_order`.
    cards: HashMap<(String, bool), Option<Arc<LinkCard>>>,
    card_order: Recency<(String, bool)>,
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
    fn cached_card(&mut self, key: &(String, bool)) -> Option<CardState> {
        let card = self.cards.get(key)?;
        // Every redraw hits this path, including for links with no preview.
        self.card_order.touch(key);
        Some(match card {
            Some(card) => CardState::Ready(card.clone()),
            None => CardState::Empty,
        })
    }

    fn finish_card(&mut self, key: (String, bool), card: Option<Arc<LinkCard>>, limit: usize) {
        self.cards_loading.remove(&key);
        self.card_order.insert(key.clone());
        self.cards.insert(key, card);
        self.trim_cards(limit);
    }

    /// Keeps the cards drawn last.
    fn trim_cards(&mut self, limit: usize) {
        for oldest in self.card_order.evict(limit, |_| false) {
            self.cards.remove(&oldest);
        }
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
    let store = crate::settings::store(cx).read(cx);
    let embeds = store.settings().embeds;
    if !embeds.permits(url) {
        return CardState::Empty;
    }
    let consent = Consent::new(embeds, &store.preview_consent);
    let key = (url.to_owned(), encrypted);
    let ui = cx.default_global::<LinkUi>();
    if let Some(state) = ui.cached_card(&key) {
        return state;
    }
    ui.cards_waiting.wait(key.clone(), view);
    if ui.cards_loading.contains(&key) {
        return CardState::Loading;
    }
    ui.cards_loading.insert(key.clone());
    let request = AppState::global(cx).read(cx).core().link_card(
        url.to_owned(),
        timestamp_ms,
        encrypted,
        consent.clone(),
    );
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
            if consent.current() {
                ui.finish_card(key, card, MAX_CARDS);
            } else {
                ui.cards_loading.remove(&key);
            }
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
    let store = crate::settings::store(cx).read(cx);
    let consent = Consent::new(store.settings().embeds, &store.preview_consent);
    if let PreviewImage::Http(url) = image
        && !consent.permits(url)
    {
        return None;
    }
    let budget_key = Key::LinkPicture(image.clone());
    media_budget::draw(&budget_key, view, cx);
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
    if !picture_retry::may_load(&budget_key, view, cx) {
        return None;
    }
    let ui = cx.default_global::<LinkUi>();
    ui.pictures.insert(image.clone(), Slot::Loading);
    ui.pictures_waiting.wait(image.clone(), view);
    let request = AppState::global(cx)
        .read(cx)
        .core()
        .fetch_link_image(image.clone(), consent);
    let key = image.clone();
    cx.spawn(async move |cx| {
        let result = request.await;
        // One that did not come is remembered also off screen, or scrolling
        // would ask for it each time.
        if result.is_ok()
            && cx.update(|cx| {
                if !media_budget::scrolled_past(&budget_key, view, cx) {
                    return false;
                }
                picture_retry::unloaded(&budget_key, cx);
                let ui = cx.default_global::<LinkUi>();
                ui.pictures.remove(&key);
                ui.pictures_waiting.arrived(&key);
                true
            })
        {
            return;
        }
        let decoded = match result {
            Ok(bytes) => {
                let frame = crate::media_decoder::still(bytes, preview_shrink::side(), cx).await;
                Some(frame.map(|frame| {
                    let size = frame.buffer().dimensions();
                    Picture {
                        image: Arc::new(RenderImage::new(vec![frame])),
                        size,
                    }
                }))
            }
            Err(err) => {
                tracing::debug!("loading a card picture failed: {err:#}");
                None
            }
        };
        cx.update(|cx| {
            let outcome = Outcome::of(decoded);
            picture_retry::loaded(&budget_key, &outcome, cx);
            let ui = cx.default_global::<LinkUi>();
            let redraw = ui.pictures_waiting.arrived(&key);
            match outcome {
                Outcome::Ready(picture) => {
                    let image = picture.image.clone();
                    ui.pictures.insert(key, Slot::Ready(picture));
                    media_budget::ready(budget_key, vec![image], 0, cx);
                }
                Outcome::Broken => ui.record_failed_picture(key),
                Outcome::Missing => {
                    ui.pictures.remove(&key);
                }
            }
            waiting::redraw(redraw, cx);
        });
    })
    .detach();
    None
}

/// Whether `image` came and is no picture we can read.
pub fn is_unreadable(image: &PreviewImage, cx: &App) -> bool {
    cx.try_global::<LinkUi>()
        .is_some_and(|ui| matches!(ui.pictures.get(image), Some(Slot::Failed)))
}

pub(crate) fn evict_picture(key: &PreviewImage, cx: &mut App) {
    cx.default_global::<LinkUi>().pictures.remove(key);
}

/// Drops the cards that are not on screen, as good as: those that are would be fetched from the
/// internet again, and the messages around them would jump.
pub(crate) fn release_unseen(cx: &mut App) {
    if cx.has_global::<LinkUi>() {
        cx.global_mut::<LinkUi>().trim_cards(KEPT_UNWATCHED);
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redraws_reuse_the_recency_key_even_for_empty_cards() {
        let mut ui = LinkUi::default();
        let key = ("https://example.org/".to_owned(), false);
        ui.finish_card(key.clone(), None, MAX_CARDS);
        let original = ui.card_order.oldest_first()[0].0.as_ptr();
        for _ in 0..3 {
            assert!(matches!(ui.cached_card(&key), Some(CardState::Empty)));
            assert_eq!(ui.card_order.oldest_first()[0].0.as_ptr(), original);
        }
    }

    #[test]
    fn loading_burst_never_breaks_card_bound() {
        let mut ui = LinkUi::default();
        let total = MAX_CARDS + 50;
        for i in 0..total {
            ui.cards_loading
                .insert((format!("https://example.org/{i}"), false));
        }
        for i in 0..total {
            ui.finish_card((format!("https://example.org/{i}"), false), None, MAX_CARDS);
        }
        assert!(ui.cards_loading.is_empty());
        assert_eq!(ui.cards.len(), MAX_CARDS);
        assert_eq!(ui.card_order.len(), MAX_CARDS);
    }
}
