//! After each render of a list of messages, loads the pictures of the rows
//! that come on screen next ([`crate::read_ahead_model`]), so that scrolling
//! meets pictures and not placeholders.

use diddy_core::{EventContent, ItemKind, MediaKind, MediaPreview, TimelineFilter, TimelineItem};
use gpui::{App, Context, EntityId, ListState};

use super::media_message::held_back;
use crate::animations::Reel;
use crate::media_budget::{self, Key};
use crate::media_cache;
use crate::picture_queue;
use crate::preview_shrink;
use crate::read_ahead_model::{Way, row_height};
use crate::viewer_gallery_model::picture_key;

/// A list of messages as it was drawn.
pub(super) struct Rows<'a> {
    pub items: &'a [TimelineItem],
    pub filter: &'a TimelineFilter,
    pub list: &'a ListState,
    pub way: &'a mut Way,
}

/// Call in each render of the view, after [`media_budget::begin`].
pub(super) fn after_render<V: 'static>(rows: fn(&mut V) -> Rows<'_>, cx: &mut Context<V>) {
    let view = cx.weak_entity();
    // Once the list was laid out.
    cx.defer(move |cx| {
        view.update(cx, |this, cx| {
            let id = cx.entity_id();
            read_ahead(rows(this), id, cx)
        })
        .ok();
    });
}

fn read_ahead(rows: Rows<'_>, view: EntityId, cx: &mut App) {
    let Rows {
        items,
        filter,
        list,
        way,
    } = rows;
    let screen = f32::from(list.viewport_bounds().size.height);
    let top = list.logical_scroll_top();
    way.drawn((top.item_ix, f32::from(top.offset_in_item)), items.len());
    let (on_screen, space) = if top.item_ix < items.len() {
        let below =
            (top.item_ix..items.len()).find(|row| list.item_is_below_viewport(*row) != Some(false));
        (top.item_ix..below.unwrap_or(items.len()), screen)
    } else {
        // At its end the list does not tell where the screen begins. What is on
        // it is left out below.
        (items.len()..items.len(), 2. * screen)
    };
    let next: Vec<(Key, &MediaPreview)> = way
        .next(on_screen, space, |row| row_height(&items[row], filter))
        .into_iter()
        .filter_map(|row| picture_of(&items[row], filter, cx))
        .collect();
    let keys = next.iter().map(|(key, _)| key.clone()).collect();
    let load = media_budget::read_ahead(view, keys, preview_shrink::side(), cx);
    // The nearest last: the newest request goes first.
    for (key, preview) in next.iter().rev() {
        // A moving picture would play from here on.
        if matches!(key, Key::Preview(_)) && load.contains(key) {
            media_cache::read_ahead(preview, view, cx);
        }
    }
    // What came on screen goes first now.
    picture_queue::call_next(cx);
}

/// The picture that `item` loads by itself once it is on screen, unless it is
/// already.
fn picture_of<'a>(
    item: &'a TimelineItem,
    filter: &TimelineFilter,
    cx: &mut App,
) -> Option<(Key, &'a MediaPreview)> {
    let ItemKind::Event(event) = &item.kind else {
        return None;
    };
    let EventContent::Media(media) = &event.content else {
        return None;
    };
    let is_picture = matches!(
        media.kind,
        MediaKind::Image | MediaKind::Sticker | MediaKind::Video
    );
    if !is_picture || media.upload.is_some() || !filter.shows(event) {
        return None;
    }
    let preview = media.preview.as_ref()?;
    let key = picture_key(event, media);
    let hidden = media.spoiler.is_some() && !media_cache::is_revealed(&key, cx);
    if hidden || held_back(&key, media, cx) {
        return None;
    }
    let source = (preview.source.clone(), preview.format);
    let key = if media.animated && media.kind != MediaKind::Video {
        Key::Film(Reel::Media(source))
    } else {
        Key::Preview(source)
    };
    (!media_budget::is_shown(&key, cx)).then_some((key, preview))
}
