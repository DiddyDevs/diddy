//! What the text system keeps of the lines it has laid out: a part of `vendor/gpui_renderer_wgpu`.
//! That crate is not part of the workspace, so its own tests do not run.
#![cfg(target_os = "linux")]

#[path = "../../../vendor/gpui_renderer_wgpu/src/recent.rs"]
mod recent;

use recent::Recent;

type Texts = Recent<&'static str, u32>;

fn get(texts: &mut Texts, hash: u64, key: &str) -> Option<u32> {
    texts.get(hash, |known| *known == key).copied()
}

#[test]
fn a_key_with_the_hash_of_another_is_not_taken_for_it() {
    let mut texts = Texts::new(10);
    texts.insert(1, "a", 1, 1);
    assert_eq!(get(&mut texts, 1, "a"), Some(1));
    assert_eq!(get(&mut texts, 1, "b"), None);
    texts.insert(1, "b", 2, 1);
    assert_eq!(get(&mut texts, 1, "b"), Some(2));
    assert_eq!(get(&mut texts, 1, "a"), None);
}

#[test]
fn what_is_used_stays_and_what_is_not_goes() {
    let mut texts = Texts::new(10);
    texts.insert(0, "used", 0, 1);
    texts.insert(1, "unused", 0, 1);
    for hash in 2..100 {
        texts.insert(hash, "other", 0, 1);
        assert_eq!(get(&mut texts, 0, "used"), Some(0), "after {hash}");
    }
    assert_eq!(get(&mut texts, 1, "unused"), None);
    // The last ones are there, but no more than fit.
    let kept = (2..100).filter(|hash| get(&mut texts, *hash, "other").is_some());
    let kept = kept.count();
    assert!((9..20).contains(&kept), "{kept}");
}

#[test]
fn the_size_counts_and_not_the_number() {
    let mut texts = Texts::new(10);
    texts.insert(1, "too large", 1, 11);
    assert_eq!(get(&mut texts, 1, "too large"), None);
    // Again and again the same is not more.
    for value in 0..100 {
        texts.insert(2, "small", value, 4);
        texts.insert(3, "also small", value, 4);
    }
    assert_eq!(get(&mut texts, 2, "small"), Some(99));
    texts.insert(4, "large", 1, 10);
    texts.insert(5, "large too", 1, 10);
    assert_eq!(get(&mut texts, 2, "small"), None);
    assert_eq!(get(&mut texts, 4, "large"), Some(1));
}

#[test]
fn nothing_is_left_after_clearing() {
    let mut texts = Texts::new(2);
    for (hash, key) in ["a", "b", "c"].into_iter().enumerate() {
        texts.insert(hash as u64, key, 1, 1);
    }
    texts.clear();
    for (hash, key) in ["a", "b", "c"].into_iter().enumerate() {
        assert_eq!(get(&mut texts, hash as u64, key), None);
    }
    texts.insert(1, "b", 2, 2);
    assert_eq!(get(&mut texts, 1, "b"), Some(2));
}
