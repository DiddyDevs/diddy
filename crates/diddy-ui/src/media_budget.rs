//! One account of every decoded picture: timeline previews, moving pictures,
//! avatars, emoji, banners, profile decorations and link pictures. The caches
//! of those keep what they need to find a picture again; the pixels are held
//! and counted here, in the bytes they really take, and [`Ledger`] decides
//! which go.
//!
//! - What is on screen stays, whatever it takes: evicting visible pictures
//!   makes them reload each other for ever.
//! - Past the room there is on this screen ([`room_for`]) the pictures drawn
//!   longest ago make way.
//! - Pictures up to [`SMALL_BYTES`] (avatars, emoji) have a shelf of their own,
//!   [`MAX_SMALL_BYTES`]: they sit in lists that do not draw again for hours,
//!   so a long scroll past photos must not push them out.
//! - A picture out of sight for [`KEEP_TEXTURE`] loses its texture, which is
//!   uploaded again from the pixels when it comes back, and after
//!   [`KEEP_PIXELS`] the pixels too. The files are still on disk then.
//! - While the window is hidden only the pictures it shows and the small ones
//!   stay.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::Arc;
use web_time::{Duration, Instant};

use diddy_core::{FetchFormat, MediaSourceRef, PreviewImage};
use gpui::{App, Context, EntityId, Global, RenderImage, Task};

use crate::animations::Reel;

/// Room for some 50 photos on a 1× screen: those of the last few rooms, so that going back to one
/// shows them at once instead of reading and decoding them again.
const MAX_BYTES: usize = 24 * 1024 * 1024;
/// The most on a sharper screen, where the same photos have more pixels: as many of them at 2×.
const MOST_BYTES: usize = 4 * MAX_BYTES;
/// The system ends an app of a phone that takes too much.
const MOST_BYTES_ON_PHONE: usize = 2 * MAX_BYTES;
const MAX_SMALL_BYTES: usize = 8 * 1024 * 1024;
/// An avatar of 128 × 128 pixels.
const SMALL_BYTES: usize = 64 * 1024;
/// Not every view says what it shows ([`begin`]): a picture drawn this
/// recently counts as visible.
const DRAWN_NOW: Duration = Duration::from_secs(2);
const KEEP_TEXTURE: Duration = Duration::from_secs(10);
const KEEP_PIXELS: Duration = Duration::from_secs(5 * 60);

/// The room for pictures that are decoded to at most `side` pixels a side
/// ([`crate::preview_shrink::side`]).
fn room_for(side: u32, phone: bool) -> usize {
    let at_1x = u64::from(crate::preview_shrink::side_at(1.));
    let room = MAX_BYTES as u64 * u64::from(side).pow(2) / at_1x.pow(2);
    let most = if phone {
        MOST_BYTES_ON_PHONE
    } else {
        MOST_BYTES
    };
    usize::try_from(room)
        .unwrap_or(usize::MAX)
        .clamp(MAX_BYTES, most)
}

pub type Source = (MediaSourceRef, FetchFormat);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Preview(Source),
    /// A picture that may move: the frame shown, the file and the decoder.
    Film(Reel),
    LinkPicture(PreviewImage),
    Thumbnail(crate::images::Key),
    /// A picture of a profile frame or effect, all its frames.
    Layer(MediaSourceRef),
    /// A video being played. Its player holds and counts its frames; here only
    /// who shows it is known ([`is_shown`]).
    Video(MediaSourceRef),
}

#[derive(Clone, Debug)]
struct Entry {
    bytes: usize,
    /// Orders the draws; the lowest was drawn longest ago.
    seq: u64,
    drawn: Duration,
    /// When it was last on screen, as far as is known.
    seen: Duration,
    /// Drawn since its textures were last freed.
    texture: bool,
}

impl Entry {
    fn small(&self) -> bool {
        self.bytes <= SMALL_BYTES
    }
}

/// What to free.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Freed<K> {
    /// The copy on the GPU; the pixels stay.
    Texture(K),
    Pixels(K),
}

/// The rules of the account. Times are measured from any fixed start.
#[derive(Clone, Debug)]
struct Ledger<K, V> {
    entries: HashMap<K, Entry>,
    bytes: usize,
    /// How many `bytes` there may be, see [`room_for`].
    max_bytes: usize,
    small_bytes: usize,
    seq: u64,
    /// What each view that tells ([`begin`]) shows, requested pictures too.
    visible: HashMap<V, HashSet<K>>,
    hidden: bool,
}

impl<K, V> Default for Ledger<K, V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            bytes: 0,
            max_bytes: MAX_BYTES,
            small_bytes: 0,
            seq: 0,
            visible: HashMap::new(),
            hidden: false,
        }
    }
}

impl<K: Clone + Eq + Hash, V: Eq + Hash> Ledger<K, V> {
    fn draw(&mut self, key: &K, view: Option<V>, now: Duration) {
        self.seq += 1;
        if let Some(entry) = self.entries.get_mut(key) {
            entry.seq = self.seq;
            entry.drawn = now;
            entry.seen = now;
            entry.texture = true;
        }
        if let Some(keys) = view.and_then(|v| self.visible.get_mut(&v)) {
            keys.insert(key.clone());
        }
    }

    /// `key` was decoded to `bytes`, now or again.
    fn insert(&mut self, key: K, bytes: usize, now: Duration) {
        self.remove(&key);
        self.seq += 1;
        let entry = Entry {
            bytes,
            seq: self.seq,
            drawn: now,
            seen: now,
            texture: true,
        };
        *self.shelf(entry.small()) += bytes;
        self.entries.insert(key, entry);
    }

    fn shelf(&mut self, small: bool) -> &mut usize {
        if small {
            &mut self.small_bytes
        } else {
            &mut self.bytes
        }
    }

    fn remove(&mut self, key: &K) -> bool {
        let Some(entry) = self.entries.remove(key) else {
            return false;
        };
        *self.shelf(entry.small()) -= entry.bytes;
        true
    }

    /// The picture `from` is called `to` from now on, in every view that shows
    /// it. `false`, and nothing changes, if there is no such picture or `to` has
    /// one of its own.
    fn rename(&mut self, from: &K, to: &K) -> bool {
        if self.entries.contains_key(to) {
            return false;
        }
        let Some(entry) = self.entries.remove(from) else {
            return false;
        };
        self.entries.insert(to.clone(), entry);
        for keys in self.visible.values_mut() {
            if keys.remove(from) {
                keys.insert(to.clone());
            }
        }
        true
    }

    /// `view` shows nothing for now. Its pictures age from here on, however long
    /// ago they were drawn: a view at rest does not draw again.
    fn clear_view(&mut self, view: &V, now: Duration) {
        let Some(keys) = self.visible.get_mut(view) else {
            return;
        };
        for shown in keys.drain() {
            if let Some(entry) = self.entries.get_mut(&shown) {
                entry.seen = now;
            }
        }
    }

    /// Some view that tells says it shows `key`.
    fn shown(&self, key: &K) -> bool {
        self.visible.values().any(|keys| keys.contains(key))
    }

    fn in_use(&self, key: &K, entry: &Entry, now: Duration) -> bool {
        self.shown(key) || (!self.hidden && now.saturating_sub(entry.drawn) < DRAWN_NOW)
    }

    fn scrolled_past(&self, key: &K, view: Option<V>) -> bool {
        view.is_some_and(|id| self.visible.contains_key(&id)) && !self.shown(key)
    }

    fn over_budget(&self) -> bool {
        self.bytes > self.max_bytes || self.small_bytes > MAX_SMALL_BYTES
    }

    fn by_kind(&self, kind: impl Fn(&K) -> &'static str) -> Vec<Usage> {
        let mut kinds: Vec<Usage> = Vec::new();
        for (key, entry) in &self.entries {
            let kind = kind(key);
            let known = kinds.iter().position(|usage| usage.kind == kind);
            let at = known.unwrap_or_else(|| {
                kinds.push(Usage {
                    kind,
                    entries: 0,
                    bytes: 0,
                });
                kinds.len() - 1
            });
            let usage = &mut kinds[at];
            usage.entries += 1;
            usage.bytes += entry.bytes;
        }
        kinds
    }

    fn texture_bytes(&self) -> usize {
        let with_texture = self.entries.values().filter(|entry| entry.texture);
        with_texture.map(|entry| entry.bytes).sum()
    }

    /// Takes out what has to go for the budget, the longest unseen first.
    fn trim(&mut self, now: Duration) -> Vec<K> {
        let mut freed = Vec::new();
        for (small, limit) in [(false, self.max_bytes), (true, MAX_SMALL_BYTES)] {
            if *self.shelf(small) <= limit {
                continue;
            }
            let mut idle: Vec<(u64, K)> = self
                .entries
                .iter()
                .filter(|(key, entry)| entry.small() == small && !self.in_use(key, entry, now))
                .map(|(key, entry)| (entry.seq, key.clone()))
                .collect();
            idle.sort_unstable_by_key(|(seq, _)| *seq);
            for (_, key) in idle {
                if *self.shelf(small) <= limit {
                    break;
                }
                self.remove(&key);
                freed.push(key);
            }
        }
        freed
    }

    /// Frees what has been out of sight for too long.
    fn sweep(&mut self, now: Duration) -> Vec<Freed<K>> {
        let mut freed = Vec::new();
        let large: Vec<K> = self
            .entries
            .iter()
            .filter(|(_, entry)| !entry.small())
            .map(|(key, _)| key.clone())
            .collect();
        for key in large {
            let entry = &self.entries[&key];
            let idle = now.saturating_sub(entry.seen);
            let too_old = idle >= KEEP_PIXELS;
            if self.shown(&key) {
                continue;
            }
            if self.hidden || too_old {
                self.remove(&key);
                freed.push(Freed::Pixels(key));
            } else if idle >= KEEP_TEXTURE && entry.texture {
                self.entries.get_mut(&key).expect("just found").texture = false;
                freed.push(Freed::Texture(key));
            }
        }
        freed.extend(self.trim(now).into_iter().map(Freed::Pixels));
        freed
    }

    /// When [`Self::sweep`] next has something to do; `None` if nothing ages.
    fn next_sweep(&self, now: Duration) -> Option<Duration> {
        self.entries
            .iter()
            .filter(|(key, entry)| !entry.small() && !self.shown(key))
            .map(|(_, entry)| {
                let keep = if self.hidden {
                    Duration::ZERO
                } else if entry.texture {
                    KEEP_TEXTURE
                } else {
                    KEEP_PIXELS
                };
                (entry.seen + keep).saturating_sub(now)
            })
            .min()
    }
}

struct Media {
    ledger: Ledger<Key, EntityId>,
    images: HashMap<Key, Vec<Arc<RenderImage>>>,
    started: Instant,
    sweeper: Option<Task<()>>,
}

impl Default for Media {
    fn default() -> Self {
        Self {
            ledger: Ledger::default(),
            images: HashMap::new(),
            started: Instant::now(),
            sweeper: None,
        }
    }
}

impl Media {
    fn now(&self) -> Duration {
        self.started.elapsed()
    }
}

impl Global for Media {}

/// What one kind of picture takes, for the memory figures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    pub kind: &'static str,
    pub entries: usize,
    pub bytes: usize,
}

/// Every decoded picture in memory, by kind. The textures of the ones on
/// screen take as much again on the GPU.
pub fn usage(cx: &mut App) -> Vec<Usage> {
    let ledger = &cx.default_global::<Media>().ledger;
    let mut kinds = ledger.by_kind(Key::kind);
    kinds.push(crate::media_cache::blur_usage(cx));
    kinds.push(crate::originals::usage(cx));
    kinds
}

/// The pictures that also have a texture, which takes as much again.
pub fn texture_bytes(cx: &mut App) -> usize {
    cx.default_global::<Media>().ledger.texture_bytes()
}

impl Key {
    fn kind(&self) -> &'static str {
        match self {
            Self::Preview(_) => "previews",
            Self::Film(_) => "moving pictures",
            Self::LinkPicture(_) => "link pictures",
            Self::Thumbnail(_) => "avatars and emoji",
            Self::Layer(_) => "profile decorations",
            Self::Video(_) => "videos",
        }
    }
}

/// Keeps as many pictures as there is room for on the screen that they are
/// decoded for now.
pub fn fit_screen(cx: &mut App) {
    let phone = cfg!(target_os = "ios") || crate::state::on_phone(cx);
    let room = room_for(crate::preview_shrink::side(), phone);
    cx.default_global::<Media>().ledger.max_bytes = room;
}

/// Each list render replaces just that view's visible keys, including
/// pending requests. Wait for layout to visit its rows before trimming.
pub fn begin<V: 'static>(cx: &mut Context<V>) {
    let view = cx.entity_id();
    let media = cx.default_global::<Media>();
    let now = media.now();
    let first = !media.ledger.visible.contains_key(&view);
    media.ledger.clear_view(&view, now);
    media.ledger.visible.entry(view).or_default();
    let sweeping = media.sweeper.is_some();
    let over = media.ledger.over_budget();
    if over {
        cx.defer(trim);
    } else if !sweeping {
        cx.defer(schedule);
    }
    if first {
        cx.on_release(move |_, cx| {
            let media = cx.default_global::<Media>();
            let now = media.now();
            media.ledger.clear_view(&view, now);
            media.ledger.visible.remove(&view);
            trim(cx);
        })
        .detach();
    }
}

pub fn draw(key: &Key, view: Option<EntityId>, cx: &mut App) {
    let media = cx.default_global::<Media>();
    let now = media.now();
    media.ledger.draw(key, view, now);
}

/// Whether a view that tells ([`begin`]) shows `key`.
pub fn is_shown(key: &Key, cx: &mut App) -> bool {
    cx.default_global::<Media>().ledger.shown(key)
}

/// A request may have spent its entire lifetime off screen by the time
/// the download and a decoder are ready. Other views can still need it.
pub fn scrolled_past(key: &Key, view: Option<EntityId>, cx: &mut App) -> bool {
    cx.default_global::<Media>().ledger.scrolled_past(key, view)
}

/// `images` are what `key` was decoded to; they take `extra` bytes besides
/// their pixels, for what their cache has to keep.
pub fn ready(key: Key, images: Vec<Arc<RenderImage>>, extra: usize, cx: &mut App) {
    let bytes = images.iter().map(|image| pixel_bytes(image)).sum::<usize>() + extra;
    let media = cx.default_global::<Media>();
    let now = media.now();
    media.ledger.insert(key.clone(), bytes, now);
    let replaced = media.images.insert(key, images);
    drop_images(replaced, cx);
    trim(cx);
}

/// What `from` was decoded to is called `to` from now on. Whether there is
/// such a picture and `to` had none: its cache has to rename it as well then.
pub(crate) fn renamed(from: &Key, to: &Key, cx: &mut App) -> bool {
    let media = cx.default_global::<Media>();
    if !media.ledger.rename(from, to) {
        return false;
    }
    if let Some(images) = media.images.remove(from) {
        media.images.insert(to.clone(), images);
    }
    true
}

/// The next frame of the moving picture `key`, as big as the one before.
pub fn turned(key: &Key, image: &Arc<RenderImage>, cx: &mut App) {
    let media = cx.default_global::<Media>();
    if !media.ledger.entries.contains_key(key) {
        return;
    }
    let old = media.images.insert(key.clone(), vec![image.clone()]);
    drop_images(old, cx);
}

/// The bytes of all frames of `image`.
pub fn pixel_bytes(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .filter_map(|ix| image.as_bytes(ix))
        .map(<[u8]>::len)
        .sum()
}

/// The timeline entity survives a room switch and may not render again
/// (e.g. on the welcome page): nothing of the old room is visible any more.
/// Its pictures stay for a while if there is room for them, for when it is
/// opened again.
pub fn leave_room<V: 'static>(cx: &mut Context<V>) {
    let view = cx.entity_id();
    let media = cx.default_global::<Media>();
    let now = media.now();
    media.ledger.clear_view(&view, now);
    trim(cx);
}

/// Whether a window shows anything: while none does, only what it will show
/// first stays.
pub fn set_hidden(hidden: bool, cx: &mut App) {
    cx.default_global::<Media>().ledger.hidden = hidden;
    sweep(cx);
}

/// Frees the textures of all pictures that the last frame did not draw.
pub fn free_textures(cx: &mut App) {
    let media = cx.default_global::<Media>();
    for entry in media.ledger.entries.values_mut() {
        entry.texture = false;
    }
    let images: Vec<_> = media.images.values().flatten().cloned().collect();
    drop_images(Some(images), cx);
}

/// Pictures decoded for a coarser screen go; whoever draws them asks again.
pub fn decode_again(cx: &mut App) {
    let media = cx.default_global::<Media>();
    let for_screen = |key: &Key| {
        matches!(
            key,
            Key::Preview(_) | Key::Film(Reel::Media(_)) | Key::LinkPicture(_)
        )
    };
    let coarse: Vec<Key> = media
        .images
        .keys()
        .filter(|key| for_screen(key))
        .cloned()
        .collect();
    for key in &coarse {
        media.ledger.remove(key);
    }
    release(coarse.into_iter().map(Freed::Pixels).collect(), cx);
    cx.refresh_windows();
}

/// Nobody looks ([`crate::unwatched`]): the pictures that are not on screen
/// go, except the small ones. Without a window it stays that way until the
/// next one opens.
pub(crate) fn release_unseen(cx: &mut App) {
    let hidden = std::mem::replace(&mut cx.default_global::<Media>().ledger.hidden, true);
    sweep(cx);
    if !cx.windows().is_empty() {
        cx.default_global::<Media>().ledger.hidden = hidden;
    }
}

fn trim(cx: &mut App) {
    let media = cx.default_global::<Media>();
    let now = media.now();
    let freed = media.ledger.trim(now);
    release(freed.into_iter().map(Freed::Pixels).collect(), cx);
    schedule(cx);
}

fn sweep(cx: &mut App) {
    let media = cx.default_global::<Media>();
    media.sweeper = None;
    let now = media.now();
    let freed = media.ledger.sweep(now);
    release(freed, cx);
    schedule(cx);
}

/// Sweeps when the next picture is due; no timer runs when none ages.
fn schedule(cx: &mut App) {
    let media = cx.default_global::<Media>();
    if media.sweeper.is_some() {
        return;
    }
    let now = media.now();
    let Some(wait) = media.ledger.next_sweep(now) else {
        return;
    };
    // Together with what is due soon after.
    let wait = wait + Duration::from_secs(1);
    let timer = cx.spawn(async move |cx| {
        cx.background_executor().timer(wait).await;
        cx.update(|cx| {
            // Not from inside its own drop.
            if let Some(done) = cx.default_global::<Media>().sweeper.take() {
                done.detach();
            }
            sweep(cx);
        });
    });
    cx.default_global::<Media>().sweeper = Some(timer);
}

fn drop_images(images: Option<Vec<Arc<RenderImage>>>, cx: &mut App) {
    for image in images.into_iter().flatten() {
        cx.drop_image(image, None);
    }
}

fn release(freed: Vec<Freed<Key>>, cx: &mut App) {
    for freed in freed {
        let key = match freed {
            Freed::Texture(key) => {
                let images = cx.default_global::<Media>().images.get(&key).cloned();
                drop_images(images, cx);
                continue;
            }
            Freed::Pixels(key) => key,
        };
        let images = cx.default_global::<Media>().images.remove(&key);
        match &key {
            Key::Preview(source) => crate::media_cache::evict_preview(source, cx),
            Key::Film(reel) => crate::animations::evict(reel, cx),
            Key::LinkPicture(image) => crate::link_cache::evict_picture(image, cx),
            Key::Thumbnail(key) => crate::images::evict(key, cx),
            Key::Layer(source) => crate::media_cache::evict_layer(source, cx),
            Key::Video(_) => {}
        }
        drop_images(images, cx);
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Duration = Duration::from_secs(1000);
    const PHOTO: usize = 800 * 600 * 4;

    fn later(seconds: u64) -> Duration {
        NOW + Duration::from_secs(seconds)
    }

    #[test]
    fn scrolling_a_long_mixed_history_only_keeps_a_working_set() {
        let mut ledger = Ledger::<usize, usize>::default();
        for row in 0..400 {
            let now = later(row as u64);
            ledger.visible.entry(0).or_default().clear();
            ledger.draw(&row, Some(0), now);
            ledger.insert(row, if row % 3 == 0 { MAX_BYTES } else { PHOTO }, now);
            assert!(!ledger.trim(now).contains(&row));
        }
        let now = later(500);
        ledger.trim(now);
        assert!(ledger.bytes <= MAX_BYTES && ledger.entries.len() < 20);
    }

    #[test]
    fn a_sharper_screen_keeps_as_many_photos() {
        const MB: usize = 1024 * 1024;
        for (side, computer, phone) in [
            (400, 24 * MB, 24 * MB),
            (500, 75 * MB / 2, 75 * MB / 2),
            (600, 54 * MB, 48 * MB),
            (800, 96 * MB, 48 * MB),
            // Never less than on a 1× screen, never more than the most.
            (100, 24 * MB, 24 * MB),
            (4000, 96 * MB, 48 * MB),
        ] {
            assert_eq!(room_for(side, false), computer, "{side}");
            assert_eq!(room_for(side, true), phone, "{side} on a phone");
        }
    }

    #[test]
    fn photos_two_screens_up_are_still_there_on_a_sharp_screen() {
        let kept = |side: usize| {
            let mut ledger = Ledger::<usize, usize> {
                max_bytes: room_for(side as u32, false),
                ..Default::default()
            };
            let photo = side * side * 3 / 4 * 4;
            for row in 0..200 {
                ledger.insert(row, photo, later(row as u64));
            }
            ledger.trim(later(300));
            ledger.entries.len()
        };
        assert_eq!((kept(400), kept(800)), (52, 52));
    }

    #[test]
    fn visible_rows_in_two_views_survive_late_downloads_and_scroll_away() {
        let mut ledger = Ledger::default();
        for view in 0..2 {
            ledger.visible.entry(view).or_default();
            ledger.draw(&view, Some(view), NOW);
            ledger.insert(view, MAX_BYTES, NOW);
        }
        ledger.insert(2, PHOTO, NOW);
        assert_eq!(ledger.trim(later(5)), [2]);
        ledger.visible.remove(&1);
        assert_eq!(ledger.trim(later(5)), [1]);
        assert_eq!(ledger.bytes, MAX_BYTES);
    }

    #[test]
    fn skip_queued_decodes_only_after_every_view_has_scrolled_past() {
        let mut ledger = Ledger::default();
        for view in [1, 2] {
            ledger.visible.entry(view).or_default();
            ledger.draw(&"gif", Some(view), NOW);
        }
        ledger.visible.get_mut(&1).unwrap().clear();
        assert!(!ledger.scrolled_past(&"gif", Some(1)));
        ledger.visible.remove(&2);
        assert!(ledger.scrolled_past(&"gif", Some(1)));
        assert!(!ledger.scrolled_past(&"gif", None));
        assert!(!ledger.scrolled_past(&"gif", Some(3)));
    }

    #[test]
    fn photos_do_not_push_out_the_avatars_of_a_list_that_does_not_draw() {
        let mut ledger = Ledger::<usize, usize>::default();
        for avatar in 0..100 {
            ledger.insert(avatar, 96 * 96 * 4, NOW);
        }
        for photo in 1000..1100 {
            ledger.insert(photo, PHOTO, later(60));
        }
        let freed = ledger.trim(later(120));
        assert!(freed.iter().all(|key| *key >= 1000));
        assert_eq!(freed.len(), 100 - MAX_BYTES / PHOTO);
        assert!(
            ledger
                .sweep(later(100_000))
                .iter()
                .all(|freed| match freed {
                    Freed::Texture(key) | Freed::Pixels(key) => *key >= 1000,
                })
        );
    }

    #[test]
    fn avatars_make_way_for_each_other() {
        let mut ledger = Ledger::<usize, usize>::default();
        let count = MAX_SMALL_BYTES / SMALL_BYTES;
        for avatar in 0..=count {
            ledger.insert(avatar, SMALL_BYTES, NOW);
        }
        ledger.draw(&0, None, NOW);
        assert_eq!(ledger.trim(later(5)), [1]);
    }

    #[test]
    fn an_avatar_that_stands_in_for_another_size_stays_until_that_is_there() {
        let mut ledger = Ledger::<usize, usize>::default();
        let (card, small, big) = (1, 0, 1000);
        ledger.insert(small, SMALL_BYTES, NOW);
        ledger.visible.entry(card).or_default();
        // The big one is asked for, the small one drawn.
        for key in [big, small] {
            ledger.draw(&key, Some(card), NOW);
        }
        for other in 1..=MAX_SMALL_BYTES / SMALL_BYTES {
            ledger.insert(other, SMALL_BYTES, later(1));
        }
        assert_eq!(ledger.trim(later(60)), [1]);
        // It arrives: the card draws just that.
        ledger.insert(big, SMALL_BYTES, later(60));
        ledger.clear_view(&card, later(60));
        ledger.draw(&big, Some(card), later(60));
        assert_eq!(ledger.trim(later(120)), [small]);
    }

    #[test]
    fn a_picture_out_of_sight_loses_its_texture_first_and_then_its_pixels() {
        let mut ledger = Ledger::<_, usize>::default();
        ledger.insert("photo", PHOTO, NOW);
        assert_eq!(ledger.next_sweep(NOW), Some(KEEP_TEXTURE));
        assert_eq!(ledger.sweep(later(9)), []);
        assert_eq!(ledger.sweep(later(10)), [Freed::Texture("photo")]);
        assert_eq!(ledger.sweep(later(11)), []);
        // Seen again: everything starts over.
        ledger.draw(&"photo", None, later(20));
        assert_eq!(ledger.next_sweep(later(20)), Some(KEEP_TEXTURE));
        assert_eq!(ledger.sweep(later(30)), [Freed::Texture("photo")]);
        assert_eq!(ledger.next_sweep(later(30)), Some(later(320) - later(30)));
        assert_eq!(ledger.sweep(later(320)), [Freed::Pixels("photo")]);
        assert_eq!((ledger.bytes, ledger.next_sweep(later(320))), (0, None));
    }

    #[test]
    fn a_hidden_window_keeps_what_it_shows_and_the_avatars() {
        let mut ledger = Ledger::default();
        ledger.visible.entry(1).or_default();
        ledger.draw(&"shown", Some(1), NOW);
        for (key, bytes) in [("shown", PHOTO), ("other room", PHOTO), ("avatar", 1000)] {
            ledger.insert(key, bytes, NOW);
        }
        ledger.hidden = true;
        assert_eq!(ledger.sweep(NOW), [Freed::Pixels("other room")]);
        // The window was closed, not just hidden.
        ledger.visible.clear();
        assert_eq!(ledger.sweep(NOW), [Freed::Pixels("shown")]);
        assert_eq!(ledger.small_bytes, 1000);
    }

    #[test]
    fn a_picture_with_a_new_name_is_kept_as_it_was() {
        for bytes in [PHOTO, 1000] {
            let mut ledger = Ledger::default();
            for view in [1, 2, 3] {
                ledger.visible.entry(view).or_default();
            }
            // Two views show it, the third shows another one.
            for (key, view) in [("local", 1), ("local", 2), ("other", 3)] {
                ledger.draw(&key, Some(view), NOW);
            }
            ledger.insert("local", bytes, NOW);
            ledger.insert("other", bytes, NOW);
            let before = (ledger.bytes, ledger.small_bytes, ledger.seq);
            assert!(ledger.rename(&"local", &"uploaded"));
            assert_eq!((ledger.bytes, ledger.small_bytes, ledger.seq), before);
            assert!(ledger.shown(&"uploaded") && !ledger.shown(&"local"));
            assert_eq!(ledger.visible[&3], HashSet::from(["other"]));
            // It is as old as before: gone from both views, it ages from then on.
            ledger.clear_view(&1, later(5));
            assert!(ledger.shown(&"uploaded"));
            ledger.clear_view(&2, later(5));
            let swept = ledger.sweep(later(5) + KEEP_PIXELS);
            assert_eq!(swept.is_empty(), bytes <= SMALL_BYTES);
            assert_eq!(ledger.entries.contains_key("uploaded"), swept.is_empty());
        }
    }

    #[test]
    fn only_a_picture_that_is_there_gets_a_new_name_and_only_a_free_one() {
        for (from, to, renamed) in [
            ("a", "c", true),
            ("a", "b", false),
            ("a", "a", false),
            ("missing", "c", false),
        ] {
            let mut ledger = Ledger::<_, usize>::default();
            ledger.insert("a", PHOTO, NOW);
            ledger.insert("b", 1000, NOW);
            assert_eq!(ledger.rename(&from, &to), renamed, "{from} to {to}");
            assert_eq!((ledger.bytes, ledger.small_bytes), (PHOTO, 1000));
            assert_eq!(ledger.entries.len(), 2);
            assert_eq!(ledger.entries.contains_key("a"), !renamed);
        }
    }

    #[test]
    fn usage_is_told_by_kind() {
        let mut ledger = Ledger::<_, usize>::default();
        for (key, bytes) in [(1, PHOTO), (2, PHOTO), (10, 5)] {
            ledger.insert(key, bytes, NOW);
        }
        let mut usage = ledger.by_kind(|key| if *key < 10 { "photos" } else { "avatars" });
        usage.sort_by_key(|usage| usage.kind);
        let told: Vec<_> = usage.iter().map(|u| (u.kind, u.entries, u.bytes)).collect();
        assert_eq!(told, [("avatars", 1, 5), ("photos", 2, 2 * PHOTO)]);
        assert_eq!(ledger.texture_bytes(), 2 * PHOTO + 5);
        ledger.sweep(NOW + KEEP_TEXTURE);
        assert_eq!(ledger.texture_bytes(), 5, "avatars keep theirs");
    }

    #[test]
    fn a_picture_decoded_again_counts_once() {
        let mut ledger = Ledger::<_, usize>::default();
        ledger.insert("a", PHOTO, NOW);
        ledger.insert("a", 1000, NOW);
        assert_eq!((ledger.bytes, ledger.small_bytes), (0, 1000));
    }
}
