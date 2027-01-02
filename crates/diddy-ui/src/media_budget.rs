//! One account of every decoded picture: timeline previews, moving pictures,
//! avatars, emoji, banners, profile decorations and link pictures. The caches
//! of those keep what they need to find a picture again; the pixels are held
//! and counted here, in the bytes they really take, and [`Ledger`] decides
//! which go.
//!
//! - What is on screen stays, whatever it takes: evicting visible pictures
//!   makes them reload each other for ever.
//! - Past a budget the pictures drawn longest ago make way. It is [`MAX_BYTES`]
//!   on a 1× screen and grows with the pixels of a preview on sharper ones, up
//!   to [`MAX_SCALED_BYTES`].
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
/// The most the budget grows to on a sharper screen: a 2× photo takes four times the bytes, and
/// keeping 50 of them would take 96 MB.
const MAX_SCALED_BYTES: usize = 64 * 1024 * 1024;
const MAX_SMALL_BYTES: usize = 8 * 1024 * 1024;
/// An avatar of 128 × 128 pixels.
const SMALL_BYTES: usize = 64 * 1024;
/// Not every view says what it shows ([`begin`]): a picture drawn this
/// recently counts as visible.
const DRAWN_NOW: Duration = Duration::from_secs(2);
const KEEP_TEXTURE: Duration = Duration::from_secs(5);
const KEEP_PIXELS: Duration = Duration::from_secs(60);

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

/// The budget for the large pictures where previews are at most `side` pixels long
/// ([`crate::preview_shrink::side`]).
fn budget(side: u32) -> usize {
    let at_1x = crate::media_model::IMAGE_MAX.0 as u64;
    let scaled = MAX_BYTES as u64 * u64::from(side).pow(2) / at_1x.pow(2);
    scaled.clamp(MAX_BYTES as u64, MAX_SCALED_BYTES as u64) as usize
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
    small_bytes: usize,
    /// What the large pictures may take ([`Self::fit`]).
    max_bytes: usize,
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
            small_bytes: 0,
            max_bytes: MAX_BYTES,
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

    /// Previews are decoded to at most `side` pixels from here on.
    fn fit(&mut self, side: u32) {
        self.max_bytes = budget(side);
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

    fn deadline(&self, now: Duration, pending: Option<Duration>) -> Option<Duration> {
        let next = self.next_sweep(now).map(|wait| now + wait)?;
        Some(pending.map_or(next, |old| old.min(next)))
    }

    /// When [`Self::sweep`] next has something to do; `None` if nothing ages.
    fn next_sweep(&self, now: Duration) -> Option<Duration> {
        self.entries
            .iter()
            .filter(|(key, _)| !self.shown(key))
            .filter_map(|(_, entry)| {
                let over = if entry.small() {
                    self.small_bytes > MAX_SMALL_BYTES
                } else {
                    self.bytes > self.max_bytes
                };
                if over {
                    return Some((entry.drawn + DRAWN_NOW).saturating_sub(now));
                }
                if entry.small() {
                    return None;
                }
                let keep = if self.hidden {
                    Duration::ZERO
                } else if entry.texture {
                    KEEP_TEXTURE
                } else {
                    KEEP_PIXELS
                };
                Some((entry.seen + keep).saturating_sub(now))
            })
            .min()
    }
}

struct Media {
    ledger: Ledger<Key, EntityId>,
    images: HashMap<Key, Vec<Arc<RenderImage>>>,
    started: Instant,
    sweeper: Option<(Duration, Task<()>)>,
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

/// Each list render replaces just that view's visible keys, including
/// pending requests. Wait for layout to visit its rows before trimming.
pub fn begin<V: 'static>(cx: &mut Context<V>) {
    let view = cx.entity_id();
    let media = cx.default_global::<Media>();
    let now = media.now();
    let first = !media.ledger.visible.contains_key(&view);
    media.ledger.clear_view(&view, now);
    media.ledger.visible.entry(view).or_default();
    let sweeping = media
        .sweeper
        .as_ref()
        .is_some_and(|(due, _)| *due <= now + KEEP_TEXTURE);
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
    media.ledger.fit(crate::preview_shrink::side());
    media.ledger.insert(key.clone(), bytes, now);
    let replaced = media.images.insert(key, images);
    drop_images(replaced, cx);
    trim(cx);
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
    let now = media.now();
    let pending = media.sweeper.as_ref().map(|(due, _)| *due);
    let Some(due) = media.ledger.deadline(now, pending) else {
        media.sweeper = None;
        return;
    };
    if pending == Some(due) {
        return;
    }
    // Together with what is due soon after.
    let wait = due.saturating_sub(now) + Duration::from_secs(1);
    let timer = cx.spawn(async move |cx| {
        cx.background_executor().timer(wait).await;
        cx.update(|cx| {
            // Not from inside its own drop.
            if let Some((_, done)) = cx.default_global::<Media>().sweeper.take() {
                done.detach();
            }
            sweep(cx);
        });
    });
    cx.default_global::<Media>().sweeper = Some((due, timer));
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
    fn a_sharper_screen_gets_more_room_up_to_a_ceiling() {
        assert_eq!(budget(400), MAX_BYTES);
        assert_eq!(budget(500), MAX_BYTES / 16 * 25);
        assert_eq!(budget(800), MAX_SCALED_BYTES);
        assert_eq!(budget(1200), MAX_SCALED_BYTES);
    }

    #[test]
    fn a_2x_screen_still_keeps_dozens_of_photos() {
        // 4:3 photos as `preview_shrink` makes them at 1× and 2×.
        let kept = |side: u32| {
            let mut ledger = Ledger::<usize, usize>::default();
            ledger.fit(side);
            let photo = (side * (side * 3 / 4) * 4) as usize;
            for key in 0..100 {
                ledger.insert(key, photo, NOW);
            }
            ledger.trim(later(5));
            ledger.entries.len()
        };
        assert_eq!((kept(400), kept(800)), (52, 34));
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
    fn a_burst_of_avatars_gets_trimmed_after_the_grace_period() {
        let mut ledger = Ledger::<_, usize>::default();
        for i in 0..=MAX_SMALL_BYTES / SMALL_BYTES {
            ledger.insert(i, SMALL_BYTES, NOW);
        }
        assert!(ledger.trim(NOW).is_empty());
        assert_eq!(ledger.next_sweep(NOW), Some(DRAWN_NOW));
        assert_eq!(ledger.sweep(NOW + DRAWN_NOW).len(), 1);
        assert_eq!(ledger.next_sweep(NOW + DRAWN_NOW), None);
    }

    #[test]
    fn a_newly_idle_texture_preempts_a_pending_pixel_sweep() {
        let mut ledger = Ledger::<_, usize>::default();
        ledger.insert("first", PHOTO, NOW);
        let t1 = NOW + KEEP_TEXTURE;
        ledger.sweep(t1);
        let pending = ledger.next_sweep(t1).map(|d| t1 + d);
        let t2 = t1 + KEEP_TEXTURE;
        ledger.insert("other", PHOTO, t2);
        assert_eq!(ledger.deadline(t2, pending), Some(t2 + KEEP_TEXTURE));
    }

    #[test]
    fn a_picture_out_of_sight_loses_its_texture_first_and_then_its_pixels() {
        let mut ledger = Ledger::<_, usize>::default();
        ledger.insert("photo", PHOTO, NOW);
        assert_eq!(ledger.next_sweep(NOW), Some(KEEP_TEXTURE));
        assert_eq!(
            ledger.sweep(NOW + KEEP_TEXTURE - Duration::from_secs(1)),
            []
        );
        assert_eq!(ledger.sweep(NOW + KEEP_TEXTURE), [Freed::Texture("photo")]);
        assert_eq!(
            ledger.sweep(NOW + KEEP_TEXTURE + Duration::from_secs(1)),
            []
        );
        // Seen again: everything starts over.
        let again = NOW + KEEP_TEXTURE * 2;
        ledger.draw(&"photo", None, again);
        assert_eq!(ledger.next_sweep(again), Some(KEEP_TEXTURE));
        let tex_gone = again + KEEP_TEXTURE;
        assert_eq!(ledger.sweep(tex_gone), [Freed::Texture("photo")]);
        let pix_gone = again + KEEP_PIXELS;
        assert_eq!(ledger.next_sweep(tex_gone), Some(pix_gone - tex_gone));
        assert_eq!(ledger.sweep(pix_gone), [Freed::Pixels("photo")]);
        assert_eq!((ledger.bytes, ledger.next_sweep(pix_gone)), (0, None));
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
