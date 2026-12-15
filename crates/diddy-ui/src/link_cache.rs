//! Link cards and their pictures, loaded once per link.
//!
//! The core keeps the answers too; this keeps the state per link so a render
//! pass never asks twice, and refreshes the windows when something arrives.
//! A link that gave nothing (or an error) stays empty for the session.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use diddy_core::{LinkCard, PreviewImage};
use gpui::{App, AppContext as _, Global, RenderImage};

use crate::preview_shrink;
use crate::state::AppState;

/// Cards kept in memory at once.
const MAX_CARDS: usize = 300;
/// Decoded link-card pictures kept at once (entries and BGRA bytes).
const MAX_PICTURE_ENTRIES: usize = 64;
const MAX_PICTURE_BYTES: usize = 16 * 1024 * 1024;

enum Card {
    Loading,
    /// `None`: nothing worth a card, or loading failed.
    Ready(Option<Arc<LinkCard>>),
}

/// A decoded, downscaled card picture and its pixel dimensions.
#[derive(Clone)]
pub struct Picture {
    pub image: Arc<RenderImage>,
    pub size: (u32, u32),
}

enum Slot {
    Loading,
    Ready { picture: Picture, bytes: usize },
    Failed,
}

#[derive(Default)]
struct LinkUi {
    cards: HashMap<(String, bool), Card>,
    card_order: VecDeque<(String, bool)>,
    pictures: HashMap<PreviewImage, Slot>,
    picture_order: VecDeque<PreviewImage>,
    picture_bytes: usize,
}

impl LinkUi {
    fn touch_picture(&mut self, key: &PreviewImage) {
        if let Some(pos) = self.picture_order.iter().position(|k| k == key) {
            self.picture_order.remove(pos);
        }
        self.picture_order.push_back(key.clone());
    }

    fn evict_pictures(&mut self, incoming_bytes: usize) -> Vec<Arc<RenderImage>> {
        let mut evicted = Vec::new();
        while self.pictures.len() >= MAX_PICTURE_ENTRIES
            || self.picture_bytes.saturating_add(incoming_bytes) > MAX_PICTURE_BYTES
        {
            let Some(victim) = self.picture_order.pop_front() else {
                break;
            };
            match self.pictures.get(&victim) {
                Some(Slot::Loading) => {
                    // Keep in-flight entries; stop if nothing else can leave.
                    self.picture_order.push_back(victim);
                    if !self
                        .pictures
                        .values()
                        .any(|slot| !matches!(slot, Slot::Loading))
                    {
                        break;
                    }
                }
                Some(_) => {
                    if let Some(Slot::Ready { picture, bytes }) = self.pictures.remove(&victim) {
                        self.picture_bytes = self.picture_bytes.saturating_sub(bytes);
                        evicted.push(picture.image);
                    }
                }
                None => {}
            }
        }
        evicted
    }
}

impl Global for LinkUi {}

/// What the card of a link looks like right now.
pub enum CardState {
    Loading,
    Empty,
    Ready(Arc<LinkCard>),
}

/// The card of `url`, started loading on the first call.
pub fn card(url: &str, timestamp_ms: u64, encrypted: bool, cx: &mut App) -> CardState {
    let key = (url.to_owned(), encrypted);
    let ui = cx.default_global::<LinkUi>();
    match ui.cards.get(&key) {
        Some(Card::Ready(Some(card))) => return CardState::Ready(card.clone()),
        Some(Card::Ready(None)) => return CardState::Empty,
        Some(Card::Loading) => return CardState::Loading,
        None => {}
    }
    while ui.cards.len() >= MAX_CARDS {
        let Some(oldest) = ui.card_order.pop_front() else {
            break;
        };
        if matches!(ui.cards.get(&oldest), Some(Card::Ready(_))) {
            ui.cards.remove(&oldest);
        }
    }
    ui.cards.insert(key.clone(), Card::Loading);
    ui.card_order.push_back(key.clone());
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
            cx.default_global::<LinkUi>()
                .cards
                .insert(key, Card::Ready(card));
            cx.refresh_windows();
        });
    })
    .detach();
    CardState::Loading
}

/// The picture of a card, or `None` while it loads or if it failed.
pub fn picture(image: &PreviewImage, cx: &mut App) -> Option<Picture> {
    let ui = cx.default_global::<LinkUi>();
    match ui.pictures.get(image) {
        Some(Slot::Ready { picture, .. }) => {
            let picture = picture.clone();
            ui.touch_picture(image);
            return Some(picture);
        }
        Some(Slot::Loading | Slot::Failed) => return None,
        None => {}
    }
    let evicted = ui.evict_pictures(0);
    ui.pictures.insert(image.clone(), Slot::Loading);
    ui.picture_order.push_back(image.clone());
    for old in evicted {
        cx.drop_image(old, None);
    }
    let request = AppState::global(cx)
        .read(cx)
        .core()
        .fetch_link_image(image.clone());
    let key = image.clone();
    cx.spawn(async move |cx| {
        let slot = match request.await {
            Ok(bytes) => {
                let decoded = cx
                    .background_spawn(async move { preview_shrink::decode(&bytes) })
                    .await;
                match decoded {
                    Some(frame) => {
                        let size = frame.buffer().dimensions();
                        let decoded_bytes = (size.0 as usize)
                            .saturating_mul(size.1 as usize)
                            .saturating_mul(4);
                        Slot::Ready {
                            picture: Picture {
                                image: Arc::new(RenderImage::new(vec![frame])),
                                size,
                            },
                            bytes: decoded_bytes,
                        }
                    }
                    None => Slot::Failed,
                }
            }
            Err(err) => {
                tracing::debug!("loading a card picture failed: {err:#}");
                Slot::Failed
            }
        };
        cx.update(|cx| {
            let incoming = match &slot {
                Slot::Ready { bytes, .. } => *bytes,
                _ => 0,
            };
            let evicted = {
                let ui = cx.default_global::<LinkUi>();
                let evicted = ui.evict_pictures(incoming);
                if let Some(Slot::Ready { bytes, .. }) = ui.pictures.insert(key.clone(), slot) {
                    ui.picture_bytes = ui.picture_bytes.saturating_sub(bytes);
                }
                ui.picture_bytes = ui.picture_bytes.saturating_add(incoming);
                ui.touch_picture(&key);
                evicted
            };
            for old in evicted {
                cx.drop_image(old, None);
            }
            cx.refresh_windows();
        });
    })
    .detach();
    None
}
