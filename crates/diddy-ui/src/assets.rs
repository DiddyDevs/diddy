use std::borrow::Cow;

use anyhow::Result;
use gpui::{AssetSource, SharedString};

/// Monochrome mark, drawn with `currentColor`.
pub const LOGO_MARK: &str = "brand/diddy-mark.svg";
pub const APP_ICON: &str = "brand/diddy-pink-rounded.svg";
pub const SPINNER: &str = "icons/spinner.svg";
pub const BELL_OFF: &str = "icons/bell-off.svg";

const FILES: &[(&str, &[u8])] = &[
    (
        LOGO_MARK,
        include_bytes!("../../../assets/icons/diddy-mark.svg"),
    ),
    (
        APP_ICON,
        include_bytes!("../../../assets/icons/diddy-pink-rounded.svg"),
    ),
    (SPINNER, include_bytes!("../../../assets/icons/spinner.svg")),
    (
        BELL_OFF,
        include_bytes!("../../../assets/icons/bell-off.svg"),
    ),
];

/// Everything is compiled in, so the binary runs without an assets folder.
pub struct DiddyAssets;

impl AssetSource for DiddyAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, data)| Cow::Borrowed(*data)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(FILES
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assets_are_svgs() {
        for (path, _) in FILES {
            let data = DiddyAssets.load(path).unwrap().expect(path);
            assert!(data.starts_with(b"<svg"), "{path}");
        }
        assert_eq!(DiddyAssets.list("brand/").unwrap().len(), 2);
        assert!(DiddyAssets.load("missing.svg").unwrap().is_none());
    }
}
