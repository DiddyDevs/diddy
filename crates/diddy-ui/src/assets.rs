use std::borrow::Cow;

use anyhow::Result;
use gpui_kit::{AssetSource, SharedString};

/// Monochrome mark, drawn with `currentColor`.
pub const LOGO_MARK: &str = "brand/diddy-mark.svg";
pub const APP_ICON: &str = "brand/diddy-pink-rounded.svg";

const OWN: &[(&str, &[u8])] = &[
    (
        LOGO_MARK,
        include_bytes!("../../../assets/icons/diddy-mark.svg"),
    ),
    (
        APP_ICON,
        include_bytes!("../../../assets/icons/diddy-pink-rounded.svg"),
    ),
];

/// Diddy's own files, falling back to GPUI Kit's component icons.
pub struct DiddyAssets;

impl AssetSource for DiddyAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, data)) = OWN.iter().find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(data)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut list: Vec<SharedString> = OWN
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect();
        list.extend(gpui_kit::assets::Assets.list(path)?);
        Ok(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_assets_are_svgs() {
        for path in [LOGO_MARK, APP_ICON] {
            let data = DiddyAssets.load(path).unwrap().expect(path);
            assert!(data.starts_with(b"<svg"), "{path}");
        }
        assert_eq!(DiddyAssets.list("brand/").unwrap().len(), OWN.len());
    }
}
