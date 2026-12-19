//! The lines that stand in for a message we cannot show as text: deleted,
//! undecryptable and unsupported messages, and locations. Wording, icons and
//! colours follow the previous client's fallback content. The rules (wording,
//! geo URI parsing) are pure functions with unit tests.

use diddy_core::EventContent;
use gpui::prelude::*;
use gpui::{AnyElement, ElementId, FontWeight, SharedString, div, px};

use crate::components::{h_flex, icon};
use crate::icons::Icon;
use crate::theme::{Theme, font_size};

pub const UNSUPPORTED: &str = "Unsupported message";
pub const BROKEN: &str = "Broken message";
pub const UNABLE_TO_DECRYPT: &str = "Unable to decrypt message";
pub const NOT_DECRYPTED_YET: &str = "This message is not decrypted yet";
pub const OPEN_LOCATION: &str = "Open Location";

/// Opacity of the fallback lines, the previous client's `opacity.P300`.
const FALLBACK_OPACITY: f32 = 0.75;

/// "This message has been deleted" with the reason after it, if any.
pub fn deleted_text(reason: Option<&str>) -> String {
    match reason {
        Some(reason) => format!("This message has been deleted. {reason}"),
        None => "This message has been deleted".to_owned(),
    }
}

/// What an undecryptable message says: whether its key may still arrive.
pub fn undecryptable_text(waiting_for_key: bool) -> &'static str {
    if waiting_for_key {
        NOT_DECRYPTED_YET
    } else {
        UNABLE_TO_DECRYPT
    }
}

/// Latitude and longitude of a `geo:` URI (RFC 5870), ignoring the altitude
/// and parameters. `None` if the coordinates are missing or out of range.
pub fn parse_geo_uri(uri: &str) -> Option<(f64, f64)> {
    let coordinates = uri.strip_prefix("geo:")?.split(';').next()?;
    let mut parts = coordinates.split(',');
    let latitude: f64 = parts.next()?.trim().parse().ok()?;
    let longitude: f64 = parts.next()?.trim().parse().ok()?;
    let in_range = (-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude);
    in_range.then_some((latitude, longitude))
}

/// The map page that "Open Location" goes to, centred on the point.
pub fn openstreetmap_url(latitude: f64, longitude: f64) -> String {
    format!(
        "https://www.openstreetmap.org/?mlat={latitude}&mlon={longitude}#map=16/{latitude}/{longitude}"
    )
}

/// The one-line fallback for deleted, undecryptable and unsupported messages.
/// `None` for content that has its own rendering.
pub fn fallback_line(content: &EventContent, theme: &Theme) -> Option<AnyElement> {
    let (text, icon_glyph, color) = match content {
        EventContent::Redacted { reason } => {
            (deleted_text(reason.as_deref()), Icon::Delete, theme.warning)
        }
        EventContent::UnableToDecrypt { waiting_for_key } => (
            undecryptable_text(*waiting_for_key).to_owned(),
            Icon::Lock,
            theme.warning,
        ),
        EventContent::Unsupported => (UNSUPPORTED.to_owned(), Icon::Warning, theme.danger),
        _ => return None,
    };
    Some(
        h_flex()
            .gap_1()
            .items_center()
            .italic()
            .text_color(color)
            .opacity(FALLBACK_OPACITY)
            .child(icon(icon_glyph, px(12.)).color(color))
            .child(div().child(SharedString::from(text)))
            .into_any_element(),
    )
}

/// A location: its coordinates and a button that opens them on a map. A URI
/// that does not parse shows as a broken message, as before.
pub fn location_content(geo_uri: &str, theme: &Theme) -> AnyElement {
    let Some((latitude, longitude)) = parse_geo_uri(geo_uri) else {
        return h_flex()
            .gap_1()
            .items_center()
            .italic()
            .text_color(theme.danger)
            .opacity(FALLBACK_OPACITY)
            .child(icon(Icon::Warning, px(12.)).color(theme.danger))
            .child(div().child(BROKEN))
            .into_any_element();
    };
    let url = openstreetmap_url(latitude, longitude);
    // The previous client's `MLocation`: the URI, then a small pill-shaped
    // primary chip, for live locations too.
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(4.))
        .child(div().child(SharedString::from(geo_uri.to_owned())))
        .child(
            h_flex()
                .id(ElementId::Name(SharedString::from(format!(
                    "open-location-{geo_uri}"
                ))))
                .h(px(24.))
                .pl(px(8.))
                .pr(px(10.))
                .gap(px(4.))
                .items_center()
                .rounded_full()
                .bg(theme.primary_container)
                .text_color(theme.primary_on_container)
                .text_size(px(font_size::CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(|el| el.bg(theme.primary_container.opacity(0.85)))
                .child(icon(Icon::External, px(12.)).color(theme.primary_on_container))
                .child(OPEN_LOCATION)
                .on_click(move |_, _, cx| cx.open_url(&url)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleted_messages_keep_their_reason() {
        assert_eq!(deleted_text(None), "This message has been deleted");
        assert_eq!(
            deleted_text(Some("spam")),
            "This message has been deleted. spam"
        );
    }

    #[test]
    fn undecryptable_wording_depends_on_the_key() {
        assert_eq!(
            undecryptable_text(true),
            "This message is not decrypted yet"
        );
        assert_eq!(undecryptable_text(false), "Unable to decrypt message");
    }

    #[test]
    fn geo_uris_yield_their_coordinates() {
        assert_eq!(parse_geo_uri("geo:48.2,11.5"), Some((48.2, 11.5)));
        assert_eq!(parse_geo_uri("geo:48.2,11.5,320;u=20"), Some((48.2, 11.5)));
        assert_eq!(parse_geo_uri("geo:-33.9,151.2"), Some((-33.9, 151.2)));
    }

    #[test]
    fn broken_geo_uris_yield_nothing() {
        assert_eq!(parse_geo_uri("48.2,11.5"), None);
        assert_eq!(parse_geo_uri("geo:48.2"), None);
        assert_eq!(parse_geo_uri("geo:north,east"), None);
        assert_eq!(parse_geo_uri("geo:91,0"), None);
        assert_eq!(parse_geo_uri("geo:0,181"), None);
    }

    #[test]
    fn the_map_link_centres_on_the_point() {
        assert_eq!(
            openstreetmap_url(48.2, 11.5),
            "https://www.openstreetmap.org/?mlat=48.2&mlon=11.5#map=16/48.2/11.5"
        );
    }
}
