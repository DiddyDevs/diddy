//! One account of every decoded picture: timeline previews, moving pictures,
//! avatars, emoji, banners, profile decorations and link pictures. The caches
//! of those keep what they need to find a picture again; the pixels are held
//! and counted here, in the bytes they really take, and [`Ledger`] decides
//! which go.
//!
//! - What is on screen stays, whatever it takes: evicting visible pictures
//!   makes them reload each other for ever.
//! - Past [`MAX_BYTES`] the pictures drawn longest ago make way.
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
use crate::picture_queue_model::Wanted;

/// Room for some 50 photos on a 1× screen: those of the last few rooms, so that going back to one
/// shows them at once instead of reading and decoding them again.
const MAX_BYTES: usize = 24 * 1024 * 1024;
const MAX_SMALL_BYTES: usize = 8 * 1024 * 1024;
/// An avatar of 128 × 128 pixels.
const SMALL_BYTES: usize = 64 * 1024;
/// Not every view says what it shows ([`begin`]): a picture drawn this
/// recently counts as visible.
const DRAWN_NOW: Duration = Duration::from_secs(2);
const KEEP_TEXTURE: Duration = Duration::from_secs(10);
const KEEP_PIXELS: Duration = Duration::from_secs(5 * 60);
/// How long a picture that has not come yet is still wanted once no view shows
/// it. A list draws the rows around the screen only until it has measured
/// them, so what they asked for is gone from the next render on.
const STILL_WANTED: Duration = Duration::from_secs(3);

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
    /// `None` once the view that tells shows it no more, and for one that came
    /// for a row off screen: those make way at once.
    drawn: Option<Duration>,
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
    small_bytes: usize,
    seq: u64,
    /// What each view that tells ([`begin`]) shows, requested pictures too.
    visible: HashMap<V, HashSet<K>>,
    /// What each of them shows next when it is scrolled on ([`read_ahead`]).
    near: HashMap<V, HashSet<K>>,
    /// When the pictures that have not come yet were last in [`Self::visible`].
    left: HashMap<K, Duration>,
    hidden: bool,
}

impl<K, V> Default for Ledger<K, V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            bytes: 0,
            small_bytes: 0,
            seq: 0,
            visible: HashMap::new(),
            near: HashMap::new(),
            left: HashMap::new(),
            hidden: false,
        }
    }
}

impl<K: Clone + Eq + Hash, V: Eq + Hash> Ledger<K, V> {
    fn draw(&mut self, key: &K, view: Option<V>, now: Duration) {
        self.seq += 1;
        if let Some(entry) = self.entries.get_mut(key) {
            entry.seq = self.seq;
            entry.drawn = Some(now);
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
        let off_screen = self.is_off_screen(&key);
        self.left.remove(&key);
        let entry = Entry {
            bytes,
            seq: self.seq,
            drawn: (!off_screen).then_some(now),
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
        self.left
            .retain(|_, left| now.saturating_sub(*left) < STILL_WANTED);
        let Some(keys) = self.visible.get_mut(view) else {
            return;
        };
        for shown in keys.drain() {
            if let Some(entry) = self.entries.get_mut(&shown) {
                entry.seen = now;
                entry.drawn = None;
            } else {
                self.left.insert(shown, now);
            }
        }
    }

    /// `view` is gone or shows another room: nobody waits any more for what it
    /// asked for.
    fn leave(&mut self, view: &V, now: Duration) {
        self.clear_view(view, now);
        self.left.clear();
        self.near.remove(view);
    }

    /// `view` shows `next` when it is scrolled on, the nearest first. As many as
    /// fit in next to what is on screen, each of up to `biggest` bytes, make way
    /// only after all others from now on. Returns the ones to load: each just
    /// once while it is near, or one that had to make way would come and go
    /// with every render.
    fn read_ahead(&mut self, view: V, mut next: Vec<K>, biggest: usize, now: Duration) -> Vec<K> {
        let on_screen: usize = self
            .entries
            .iter()
            .filter(|(key, entry)| !entry.small() && self.shown(key))
            .map(|(_, entry)| entry.bytes)
            .sum();
        next.truncate(MAX_BYTES.saturating_sub(on_screen) / biggest.max(1));
        for key in &next {
            if let Some(entry) = self.entries.get_mut(key) {
                entry.seen = now;
            }
        }
        let before = self.near.insert(view, next.iter().cloned().collect());
        let before = before.unwrap_or_default();
        next.retain(|key| !before.contains(key) && !self.entries.contains_key(key));
        next
    }

    fn is_near(&self, key: &K) -> bool {
        self.near.values().any(|keys| keys.contains(key))
    }

    /// Some view that tells says it shows `key`.
    fn shown(&self, key: &K) -> bool {
        self.visible.values().any(|keys| keys.contains(key))
    }

    /// Whether only rows off screen wait for `key`, as far as is known.
    fn is_off_screen(&self, key: &K) -> bool {
        (self.left.contains_key(key) || self.is_near(key)) && !self.shown(key)
    }

    fn in_use(&self, key: &K, entry: &Entry, now: Duration) -> bool {
        let recent = |drawn| now.saturating_sub(drawn) < DRAWN_NOW;
        self.shown(key) || (!self.hidden && entry.drawn.is_some_and(recent))
    }

    /// How much `key` is wanted, which `view` asked for.
    fn wanted(&self, key: &K, view: Option<V>) -> Wanted {
        let tells = view.is_some_and(|id| self.visible.contains_key(&id));
        if !tells || self.shown(key) {
            Wanted::Now
        } else if self.is_near(key) {
            Wanted::Soon
        } else {
            Wanted::Not
        }
    }

    fn scrolled_past(&self, key: &K, view: Option<V>, now: Duration) -> bool {
        let long_ago = |left: &Duration| now.saturating_sub(*left) >= STILL_WANTED;
        self.wanted(key, view) == Wanted::Not && self.left.get(key).is_none_or(long_ago)
    }

    fn over_budget(&self) -> bool {
        self.bytes > MAX_BYTES || self.small_bytes > MAX_SMALL_BYTES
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

    /// Takes out what has to go for the budget, the longest unseen first and
    /// what is about to be seen last.
    fn trim(&mut self, now: Duration) -> Vec<K> {
        let mut freed = Vec::new();
        for (small, limit) in [(false, MAX_BYTES), (true, MAX_SMALL_BYTES)] {
            if *self.shelf(small) <= limit {
                continue;
            }
            let mut idle: Vec<(bool, u64, K)> = self
                .entries
                .iter()
                .filter(|(key, entry)| entry.small() == small && !self.in_use(key, entry, now))
                .map(|(key, entry)| (self.is_near(key), entry.seq, key.clone()))
                .collect();
            idle.sort_unstable_by_key(|(near, seq, _)| (*near, *seq));
            for (_, _, key) in idle {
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
                // To be read ahead again.
                for near in self.near.values_mut() {
                    near.remove(&key);
                }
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
            media.ledger.leave(&view, now);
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

/// `view`, which tells ([`begin`]), shows `next` when it is scrolled on, the
/// nearest first. Returns those to load now, at most `side` pixels long.
pub fn read_ahead(view: EntityId, next: Vec<Key>, side: u32, cx: &mut App) -> Vec<Key> {
    let media = cx.default_global::<Media>();
    let now = media.now();
    let biggest = side as usize * side as usize * 4;
    media.ledger.read_ahead(view, next, biggest, now)
}

/// Whether a view that tells ([`begin`]) shows `key`.
pub fn is_shown(key: &Key, cx: &mut App) -> bool {
    cx.default_global::<Media>().ledger.shown(key)
}

/// How much `key`, which `view` asked for, is wanted by now. Whoever does not
/// tell what it shows wants it.
pub(crate) fn wanted(key: &Key, view: Option<EntityId>, cx: &mut App) -> Wanted {
    cx.default_global::<Media>().ledger.wanted(key, view)
}

/// A request may have spent its entire lifetime off screen by the time
/// the download and a decoder are ready. Other views can still need it, and
/// one that `view` asked for a moment ago is for a row next to the screen.
pub fn scrolled_past(key: &Key, view: Option<EntityId>, cx: &mut App) -> bool {
    let media = cx.default_global::<Media>();
    let now = media.now();
    media.ledger.scrolled_past(key, view, now)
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
    media.ledger.leave(&view, now);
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
        assert!(!ledger.scrolled_past(&"gif", Some(1), NOW));
        ledger.visible.remove(&2);
        assert!(ledger.scrolled_past(&"gif", Some(1), NOW));
        assert!(!ledger.scrolled_past(&"gif", None, NOW));
        assert!(!ledger.scrolled_past(&"gif", Some(3), NOW));
    }

    #[test]
    fn a_download_for_a_row_next_to_the_screen_is_kept() {
        let mut ledger = Ledger::default();
        ledger.visible.entry(1).or_default();
        ledger.draw(&"photo", Some(1), NOW);
        // The list rests, and then renders without the row, which it has measured.
        ledger.clear_view(&1, later(60));
        for (seconds, past) in [(60, false), (62, false), (63, true)] {
            let told = ledger.scrolled_past(&"photo", Some(1), later(seconds));
            assert_eq!(told, past, "after {seconds} s");
        }
        // Not for the room that was left.
        ledger.draw(&"photo", Some(1), later(70));
        ledger.leave(&1, later(70));
        assert!(ledger.scrolled_past(&"photo", Some(1), later(70)));
    }

    #[test]
    fn what_flew_by_does_not_pile_up() {
        let mut ledger = Ledger::default();
        ledger.visible.entry(1).or_default();
        for photo in 0..100 {
            ledger.clear_view(&1, NOW);
            ledger.draw(&photo, Some(1), NOW);
        }
        // All but the first come at once. Only the last one is on screen.
        for photo in (1..100).rev() {
            assert!(!ledger.scrolled_past(&photo, Some(1), NOW));
            ledger.insert(photo, PHOTO, NOW);
            assert!(!ledger.trim(NOW).contains(&99));
            assert!(ledger.bytes <= MAX_BYTES);
        }
        assert_eq!(ledger.left.len(), 1);
        ledger.clear_view(&1, later(3));
        assert!(ledger.left.is_empty());
    }

    #[test]
    fn pictures_are_read_ahead_once_and_only_as_many_as_fit() {
        let mut ledger = Ledger::default();
        ledger.visible.entry(1).or_default();
        ledger.draw(&0, Some(1), NOW);
        ledger.insert(0, PHOTO, NOW);
        let fit = MAX_BYTES / PHOTO - 1;
        let next: Vec<usize> = (1..100).collect();
        let load = ledger.read_ahead(1, next.clone(), PHOTO, NOW);
        assert_eq!(load, next[..fit]);
        for photo in &next[..fit] {
            assert!(!ledger.scrolled_past(photo, Some(1), NOW));
            ledger.insert(*photo, PHOTO, NOW);
        }
        assert_eq!(ledger.trim(NOW), []);
        assert!(ledger.scrolled_past(&99, Some(1), NOW));
        let wanted = |photo, view| ledger.wanted(&photo, view);
        assert_eq!(wanted(0, Some(1)), Wanted::Now);
        assert_eq!(wanted(1, Some(1)), Wanted::Soon);
        assert_eq!(wanted(99, Some(1)), Wanted::Not);
        // Nobody knows what these show.
        assert_eq!(wanted(99, Some(2)), Wanted::Now);
        assert_eq!(wanted(99, None), Wanted::Now);
        // What another view shows comes before them. They do not come again
        // with the next render, but once they were near again.
        ledger.insert(100, PHOTO, NOW);
        assert_eq!(ledger.trim(NOW), [1]);
        assert_eq!(ledger.read_ahead(1, next.clone(), PHOTO, NOW), []);
        assert_eq!(ledger.read_ahead(1, Vec::new(), PHOTO, NOW), []);
        assert_eq!(ledger.read_ahead(1, next.clone(), PHOTO, NOW), [1]);
        // Those that were freed because nobody scrolled on do too.
        ledger.sweep(NOW + KEEP_PIXELS);
        assert_eq!(ledger.entries.len(), 1);
        let load = ledger.read_ahead(1, next.clone(), PHOTO, NOW);
        assert_eq!(load, next[1..fit]);
        ledger.leave(&1, NOW);
        assert!(ledger.scrolled_past(&1, Some(1), NOW));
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
