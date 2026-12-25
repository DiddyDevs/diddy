//! The list of languages, in a process of its own: making it reads every bundled file, which the
//! tests in `src` expect not to have happened yet.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use diddy_i18n::{add_language, file, languages, remove_language};

/// The files are loaded in the background while the settings ask for the
/// list. A list made at that moment lacked the new file and was kept.
#[test]
fn a_file_added_while_the_list_is_made_is_in_it() {
    let file = file::parse(
        r#"{
            "_meta": {"code": "qlr", "name": "Test", "englishName": "Test", "authors": []},
            "texts": {}
        }"#,
    )
    .unwrap();
    let done = AtomicBool::new(false);
    let missing = std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    languages();
                }
            });
        }
        let missing = (0..100).find(|_| {
            remove_language("qlr");
            std::thread::sleep(Duration::from_micros(200));
            add_language(file.clone());
            // The other threads finish the lists they had begun.
            std::thread::sleep(Duration::from_millis(5));
            !languages().iter().any(|language| language.code == "qlr")
        });
        done.store(true, Ordering::Relaxed);
        missing
    });
    assert_eq!(missing, None);
}
