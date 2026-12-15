//! Link cards and their pictures, loaded once per link.
//!
//! The core keeps the answers too; this keeps the state per link so a render
//! pass never asks twice, and refreshes the windows when something arrives.
//! A link that gave nothing (or an error) stays empty for the session.

use std::collections::HashMap;
use std::sync::Arc;

use diddy_core::link_preview::image_dimensions;
use diddy_core::{LinkCard, PreviewImage};
use gpui::{App, Global, Image};

use crate::images::decodable_format;
use crate::state::AppState;

/// Cards and pictures kept at once.
const MAX_KEPT: usize = 300;

enum Card {
    Loading,
    /// `None`: nothing worth a card, or loading failed.
    Ready(Option<Arc<LinkCard>>),
}

/// A decoded card picture and its size in pixels.
#[derive(Clone)]
pub struct Picture {
    pub image: Arc<Image>,
    pub size: (u32, u32),
}

enum Slot {
    Loading,
    Ready(Picture),
    Failed,
}

#[derive(Default)]
struct LinkUi {
    cards: HashMap<(String, bool), Card>,
    pictures: HashMap<PreviewImage, Slot>,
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
    if ui.cards.len() >= MAX_KEPT {
        ui.cards.retain(|_, card| matches!(card, Card::Loading));
    }
    ui.cards.insert(key.clone(), Card::Loading);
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
        Some(Slot::Ready(picture)) => return Some(picture.clone()),
        Some(Slot::Loading | Slot::Failed) => return None,
        None => {}
    }
    if ui.pictures.len() >= MAX_KEPT {
        ui.pictures
            .extract_if(|_, picture| matches!(picture, Slot::Ready(_)))
            .collect::<Vec<_>>()
            .into_iter()
            .for_each(|(_, picture)| {
                if let Slot::Ready(picture) = picture {
                    picture.image.remove_asset(cx);
                }
            });
    }
    cx.default_global::<LinkUi>()
        .pictures
        .insert(image.clone(), Slot::Loading);
    let request = AppState::global(cx)
        .read(cx)
        .core()
        .fetch_link_image(image.clone());
    let key = image.clone();
    cx.spawn(async move |cx| {
        let picture = match request.await {
            Ok(bytes) => match (decodable_format(&bytes), image_dimensions(&bytes)) {
                (Some(format), Some(size)) => Slot::Ready(Picture {
                    image: Arc::new(Image::from_bytes(format, bytes.to_vec())),
                    size,
                }),
                _ => Slot::Failed,
            },
            Err(err) => {
                tracing::debug!("loading a card picture failed: {err:#}");
                Slot::Failed
            }
        };
        cx.update(|cx| {
            cx.default_global::<LinkUi>().pictures.insert(key, picture);
            cx.refresh_windows();
        });
    })
    .detach();
    None
}
