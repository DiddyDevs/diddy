//! Custom emoji of the image packs in the `:` menu, like the previous
//! client's: the user's pack, the room's packs and the enabled global packs,
//! searched together with the standard emoji. The rules are plain functions.

use std::time::Duration;

use diddy_core::{Mention, StickerPack};
use gpui::{Context, Window};
use web_time::Instant;

use super::Workspace;
use super::autocomplete::Trigger;
use crate::emoji::CustomEmojiPicked;

/// How long the emoji offered for `:` are not read again. A change that is
/// noticed comes at once; this is for one that was missed.
const FRESH: Duration = Duration::from_secs(30);

/// One custom emoji.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CustomEmoji {
    /// Without the colons.
    pub shortcode: String,
    pub mxc_uri: String,
    pub pack: String,
}

impl CustomEmoji {
    /// `:party:`, as it stands in the text and in the plain body.
    pub fn label(&self) -> String {
        format!(":{}:", self.shortcode)
    }

    /// What the message sends for the label: the image as an emoticon.
    pub fn mention(&self) -> Mention {
        Mention {
            label: self.label(),
            target: self.mxc_uri.clone(),
        }
    }
}

pub(super) fn flatten(packs: &[StickerPack]) -> Vec<CustomEmoji> {
    let mut found: Vec<CustomEmoji> = Vec::new();
    for pack in packs {
        for image in &pack.emoticons {
            if found.iter().any(|known| known.shortcode == image.shortcode) {
                continue;
            }
            found.push(CustomEmoji {
                shortcode: image.shortcode.clone(),
                mxc_uri: image.mxc_uri.clone(),
                pack: pack.label().to_owned(),
            });
        }
    }
    found
}

/// The emoji whose shortcode contains `query`, shortcodes starting with it
/// first, at most `limit`.
pub(super) fn search<'a>(
    emoji: &'a [CustomEmoji],
    query: &str,
    limit: usize,
) -> Vec<&'a CustomEmoji> {
    let query = query.to_lowercase();
    let mut hits: Vec<(u8, &CustomEmoji)> = emoji
        .iter()
        .filter_map(|emoji| {
            let shortcode = emoji.shortcode.to_lowercase();
            if shortcode.starts_with(&query) {
                Some((0, emoji))
            } else if shortcode.contains(&query) {
                Some((1, emoji))
            } else {
                None
            }
        })
        .collect();
    hits.sort_by_key(|(rank, _)| *rank);
    hits.into_iter()
        .take(limit)
        .map(|(_, emoji)| emoji)
        .collect()
}

impl Workspace {
    /// Puts a custom emoji picked on the board into the message.
    pub(super) fn insert_custom_emoji(
        &mut self,
        picked: &CustomEmojiPicked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mention = Mention {
            label: format!(":{}:", picked.shortcode),
            target: picked.mxc_uri.clone(),
        };
        // One label names one image: the one chosen last.
        self.mentions.retain(|known| known.label != mention.label);
        let text = format!("{} ", mention.label);
        self.mentions.push(mention);
        self.composer
            .update(cx, |input, cx| input.insert(&text, window, cx));
    }

    /// Loads the packs of the selected room for `:`, unless that happened a
    /// moment ago. Those that are known are offered meanwhile.
    pub(super) fn load_custom_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(room_id) = self.state.read(cx).selected_room.clone() else {
            return;
        };
        if let Some((room, at)) = &self.custom_emoji_read
            && *room == room_id
            && at.elapsed() < FRESH
        {
            return;
        }
        let read = Some((room_id.clone(), Instant::now()));
        self.custom_emoji_read = read.clone();
        let request = self.state.read(cx).core().sticker_packs(Some(room_id));
        cx.spawn_in(window, async move |this, cx| {
            let packs = request.await;
            this.update_in(cx, |this, window, cx| {
                // Another room, or read again since.
                if this.custom_emoji_read != read {
                    return;
                }
                match packs.map(|packs| flatten(&packs)) {
                    Ok(emoji) if emoji == this.custom_emoji => {}
                    Ok(emoji) => {
                        this.custom_emoji = emoji;
                        this.update_autocomplete(window, cx);
                    }
                    // Asked again at the next `:`.
                    Err(_) => this.custom_emoji_read = None,
                }
            })
            .ok();
        })
        .detach();
    }

    /// The packs have changed: loads them now if a `:` is being typed, or at
    /// the next one.
    pub(super) fn reload_custom_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.custom_emoji_read = None;
        let query = self.composer_query(cx);
        if query.is_some_and(|query| query.trigger == Trigger::Emoji) {
            self.load_custom_emoji(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::StickerRef;

    fn image(shortcode: &str, mxc: &str) -> StickerRef {
        StickerRef {
            shortcode: shortcode.into(),
            body: shortcode.into(),
            mxc_uri: mxc.into(),
            info: Default::default(),
        }
    }

    fn pack(name: &str, emoticons: Vec<StickerRef>) -> StickerPack {
        StickerPack {
            name: name.into(),
            emoticons,
            ..StickerPack::default()
        }
    }

    #[test]
    fn packs_are_flattened_and_the_first_shortcode_wins() {
        let packs = [
            pack("Personal", vec![image("party", "mxc://a/1")]),
            pack(
                "Room",
                vec![image("party", "mxc://a/2"), image("parrot", "mxc://a/3")],
            ),
            pack("Stickers only", Vec::new()),
        ];
        let flat = flatten(&packs);
        assert_eq!(flat.len(), 2);
        assert_eq!(flat[0].mxc_uri, "mxc://a/1");
        assert_eq!(flat[1].shortcode, "parrot");
        assert_eq!(flat[1].pack, "Room");
    }

    #[test]
    fn search_prefers_prefixes_and_respects_the_limit() {
        let packs = [pack(
            "P",
            vec![
                image("sparty", "mxc://a/1"),
                image("party", "mxc://a/2"),
                image("parrot", "mxc://a/3"),
                image("cat", "mxc://a/4"),
            ],
        )];
        let flat = flatten(&packs);
        let hits: Vec<_> = search(&flat, "par", 10)
            .iter()
            .map(|emoji| emoji.shortcode.as_str())
            .collect();
        assert_eq!(hits, ["party", "parrot", "sparty"]);
        assert_eq!(search(&flat, "PAR", 1).len(), 1);
        assert!(search(&flat, "zzz", 10).is_empty());
    }

    #[test]
    fn the_label_and_the_mention_name_the_image() {
        let emoji = CustomEmoji {
            shortcode: "party".into(),
            mxc_uri: "mxc://a/1".into(),
            pack: "P".into(),
        };
        assert_eq!(emoji.label(), ":party:");
        assert_eq!(
            emoji.mention(),
            Mention {
                label: ":party:".into(),
                target: "mxc://a/1".into()
            }
        );
    }
}
