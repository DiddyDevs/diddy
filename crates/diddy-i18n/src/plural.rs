//! CLDR plural categories of whole numbers, for the languages a translation is
//! likely to come in. Unknown languages use English rules ("one" for 1).

/// A CLDR plural category, as named in language files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    Zero,
    One,
    Two,
    Few,
    Many,
    Other,
}

impl Category {
    pub const ALL: [Category; 6] = [
        Category::Zero,
        Category::One,
        Category::Two,
        Category::Few,
        Category::Many,
        Category::Other,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Category::Zero => "zero",
            Category::One => "one",
            Category::Two => "two",
            Category::Few => "few",
            Category::Many => "many",
            Category::Other => "other",
        }
    }

    pub fn from_name(name: &str) -> Option<Category> {
        Category::ALL.into_iter().find(|c| c.name() == name)
    }
}

/// The language part of a code: `pt` of `pt-BR`.
pub fn base_language(code: &str) -> &str {
    code.split(['-', '_']).next().unwrap_or(code)
}

/// The category of `n` in the language `code`.
pub fn category(code: &str, n: u64) -> Category {
    use Category::*;
    let (n10, n100) = (n % 10, n % 100);
    let slavic = |other_for_many: bool| {
        if n10 == 1 && n100 != 11 {
            One
        } else if (2..=4).contains(&n10) && !(12..=14).contains(&n100) {
            Few
        } else if other_for_many {
            Other
        } else {
            Many
        }
    };
    match base_language(code).to_ascii_lowercase().as_str() {
        "ja" | "zh" | "ko" | "th" | "vi" | "id" | "ms" | "lo" | "my" | "km" => Other,
        "pt" if code
            .split(['-', '_'])
            .nth(1)
            .is_some_and(|region| region.eq_ignore_ascii_case("PT"))
            && n == 0 =>
        {
            Other
        }
        "fr" | "pt" | "hi" | "bn" | "fa" | "hy" | "kab" | "gu" | "kn" | "zu" | "am" => {
            if n <= 1 {
                One
            } else {
                Other
            }
        }
        "ru" | "uk" | "be" => slavic(false),
        "hr" | "sr" | "bs" | "sh" => slavic(true),
        "pl" => match n {
            1 => One,
            _ if (2..=4).contains(&n10) && !(12..=14).contains(&n100) => Few,
            _ => Many,
        },
        "cs" | "sk" => match n {
            1 => One,
            2..=4 => Few,
            _ => Other,
        },
        "lt" => {
            if n10 == 1 && !(11..=19).contains(&n100) {
                One
            } else if (2..=9).contains(&n10) && !(11..=19).contains(&n100) {
                Few
            } else {
                Other
            }
        }
        "lv" => {
            if n10 == 0 || (11..=19).contains(&n100) {
                Zero
            } else if n10 == 1 && n100 != 11 {
                One
            } else {
                Other
            }
        }
        "ro" => match n {
            1 => One,
            _ if n == 0 || (1..=19).contains(&n100) => Few,
            _ => Other,
        },
        "sl" => match n100 {
            1 => One,
            2 => Two,
            3 | 4 => Few,
            _ => Other,
        },
        "he" => match n {
            1 => One,
            2 => Two,
            _ => Other,
        },
        "ar" => match n {
            0 => Zero,
            1 => One,
            2 => Two,
            _ if (3..=10).contains(&n100) => Few,
            _ if (11..=99).contains(&n100) => Many,
            _ => Other,
        },
        "ga" => match n {
            1 => One,
            2 => Two,
            3..=6 => Few,
            7..=10 => Many,
            _ => Other,
        },
        "cy" => match n {
            0 => Zero,
            1 => One,
            2 => Two,
            3 => Few,
            6 => Many,
            _ => Other,
        },
        _ => {
            if n == 1 {
                One
            } else {
                Other
            }
        }
    }
}

/// The categories whole numbers fall into in `code`, in CLDR order: the forms
/// a translation of a plural text needs.
pub fn categories(code: &str) -> Vec<Category> {
    // Every category shows up below 200 for the rules above.
    let mut seen: Vec<Category> = (0..200).map(|n| category(code, n)).collect();
    seen.push(Category::Other);
    seen.sort();
    seen.dedup();
    seen
}

#[cfg(test)]
mod tests {
    use super::Category::*;
    use super::*;

    #[test]
    fn european_portuguese_uses_the_plural_for_zero() {
        for code in ["pt-PT", "pt_pt", "PT-pt"] {
            assert_eq!(category(code, 0), Other);
            assert_eq!(category(code, 1), One);
        }
        for code in ["pt", "pt-BR"] {
            assert_eq!(category(code, 0), One);
        }
    }

    #[test]
    fn english_and_german_have_one_and_other() {
        for code in ["en", "de", "de-AT", "nl", "xx"] {
            assert_eq!(category(code, 1), One, "{code}");
            assert_eq!(category(code, 0), Other, "{code}");
            assert_eq!(category(code, 21), Other, "{code}");
            assert_eq!(categories(code), [One, Other], "{code}");
        }
    }

    #[test]
    fn french_counts_zero_as_one() {
        assert_eq!(category("fr", 0), One);
        assert_eq!(category("fr", 1), One);
        assert_eq!(category("fr", 2), Other);
        assert_eq!(category("pt-BR", 0), One);
    }

    #[test]
    fn slavic_languages_have_few_and_many() {
        assert_eq!(category("ru", 1), One);
        assert_eq!(category("ru", 21), One);
        assert_eq!(category("ru", 11), Many);
        assert_eq!(category("ru", 3), Few);
        assert_eq!(category("ru", 13), Many);
        assert_eq!(category("ru", 25), Many);
        assert_eq!(categories("ru"), [One, Few, Many, Other]);
        assert_eq!(category("pl", 21), Many);
        assert_eq!(category("pl", 22), Few);
        assert_eq!(category("cs", 3), Few);
        assert_eq!(category("cs", 5), Other);
        assert_eq!(category("hr", 5), Other);
    }

    #[test]
    fn arabic_has_every_category() {
        assert_eq!(categories("ar"), Category::ALL);
        assert_eq!(category("ar", 103), Few);
        assert_eq!(category("ar", 111), Many);
        assert_eq!(category("ar", 100), Other);
    }

    #[test]
    fn languages_without_plurals_have_other_only() {
        assert_eq!(categories("ja"), [Other]);
        assert_eq!(category("zh-TW", 1), Other);
    }

    #[test]
    fn names_round_trip() {
        for category in Category::ALL {
            assert_eq!(Category::from_name(category.name()), Some(category));
        }
        assert_eq!(Category::from_name("plural"), None);
    }
}
