//! Custom emoji of the image packs in the `:` menu, like the previous
//! client's: the user's pack, the room's packs and the enabled global packs,
//! searched together with the standard emoji. The rules are plain functions.

use diddy_core::{Mention, StickerPack};

use crate::emoji::{EmojiMatch, Rank, history_key};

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

/// One entry of the `:` menu.
#[derive(Clone, Copy, Debug)]
pub(super) enum Hit<'a> {
    Custom(&'a CustomEmoji),
    Standard(EmojiMatch),
}

/// What the `:` menu offers for `query`, the best first, at most `limit`:
/// the custom emoji called just that, the standard ones with that shortcode,
/// those of `used` (the history, the most used first) that match by the start
/// of a word, the other custom ones and standard ones that do, and last those
/// that only contain it.
pub(super) fn merge<'a>(
    query: &str,
    custom: &'a [CustomEmoji],
    standard: Vec<EmojiMatch>,
    used: &[String],
    limit: usize,
) -> Vec<Hit<'a>> {
    let query = query.to_lowercase();
    let used_at = |key: &str| used.iter().position(|used| used == key);
    // The group, and the place in the history where that sorts the group.
    let mut hits: Vec<((u8, usize), Hit<'a>)> = Vec::new();
    for emoji in custom {
        let shortcode = emoji.shortcode.to_lowercase();
        let place = if shortcode == query {
            (1, 0)
        } else if shortcode.starts_with(&query) {
            used_at(&emoji.mxc_uri).map_or((4, 0), |at| (3, at))
        } else if shortcode.contains(&query) {
            (6, 0)
        } else {
            continue;
        };
        hits.push((place, Hit::Custom(emoji)));
    }
    for hit in standard {
        let place = match hit.rank {
            Rank::Shortcode | Rank::FurtherShortcode => (2, 0),
            Rank::Inside => (7, 0),
            _ => history_key(hit.emoji.as_str())
                .and_then(used_at)
                .map_or((5, 0), |at| (3, at)),
        };
        hits.push((place, Hit::Standard(hit)));
    }
    // Stable: within a group the order they came in stays.
    hits.sort_by_key(|(place, _)| *place);
    hits.into_iter().take(limit).map(|(_, hit)| hit).collect()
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

    fn custom(shortcodes: &[&str]) -> Vec<CustomEmoji> {
        shortcodes
            .iter()
            .map(|code| CustomEmoji {
                shortcode: (*code).into(),
                mxc_uri: format!("mxc://a/{code}"),
                pack: "P".into(),
            })
            .collect()
    }

    /// The menu for `query`, as shortcodes of custom emoji and standard ones.
    fn menu(query: &str, packs: &[&str], used: &[&str], limit: usize) -> Vec<String> {
        let custom = custom(packs);
        let standard = crate::emoji::search(query, 200);
        let used: Vec<String> = used.iter().map(|key| (*key).to_owned()).collect();
        merge(query, &custom, standard, &used, limit)
            .into_iter()
            .map(|hit| match hit {
                Hit::Custom(emoji) => emoji.label(),
                Hit::Standard(hit) => hit.emoji.as_str().to_owned(),
            })
            .collect()
    }

    #[test]
    fn the_standard_emoji_of_a_shortcode_comes_before_pictures_that_start_with_it() {
        let hits = menu("fire", &["campfire", "fire_dance"], &[], 30);
        assert_eq!(hits[0], "🔥");
        let at = |wanted: &str| hits.iter().position(|hit| hit == wanted).unwrap();
        assert!(at(":fire_dance:") < at(":campfire:"));
    }

    #[test]
    fn a_picture_called_just_that_comes_first() {
        let hits = menu("fire", &["fire"], &["🔥"], 30);
        assert_eq!(hits[..2], [":fire:", "🔥"]);
    }

    #[test]
    fn many_pictures_do_not_hide_the_standard_emoji() {
        let codes: Vec<String> = (0..40).map(|at| format!("x_fire_{at}")).collect();
        let codes: Vec<&str> = codes.iter().map(String::as_str).collect();
        let hits = menu("fire", &codes, &[], 30);
        assert_eq!(hits.len(), 30);
        assert_eq!(hits[0], "🔥");
    }

    #[test]
    fn what_was_used_comes_after_the_exact_ones_in_the_order_of_the_history() {
        let packs = ["smirk_cat", "smile_dog"];
        let used = ["mxc://a/smile_dog", "😅"];
        let hits = menu("smile", &packs, &used, 30);
        // 😄 has the shortcode `:smile:`.
        assert_eq!(hits[..3], ["😄", ":smile_dog:", "😅"]);
        assert_eq!(menu("smile", &packs, &used, 2), ["😄", ":smile_dog:"]);
        // One that only holds the query stays at the end, however often used.
        let hits = menu("irk", &packs, &["😼"], 30);
        assert_eq!(hits, [":smirk_cat:", "😏", "😼"]);
        assert!(menu("zzzz", &packs, &used, 30).is_empty());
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
