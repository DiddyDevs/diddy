//! Rules of the file attachment card, as the previous client shows it: its
//! width and corner radius, and the size and wording of its download button.

/// The card is 400 px wide, or less in a narrow timeline.
pub const CARD_WIDTH: f32 = 400.;
/// Corner radius of the card.
pub const CARD_RADIUS: f32 = 12.;

/// A size with decimal units, as the previous client writes it: "0KB" for
/// nothing, at least kilobytes, one decimal ("1.2 MB").
pub fn bytes_to_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["Bytes", "KB", "MB", "GB", "TB"];
    if bytes == 0 {
        return "0KB".to_owned();
    }
    let index = ((bytes as f64).ln() / 1000f64.ln()).floor().max(1.0) as usize;
    let index = index.min(UNITS.len() - 1);
    format!(
        "{:.1} {}",
        bytes as f64 / 1000f64.powi(index as i32),
        UNITS[index]
    )
}

/// The label of the download button: "Download (1.2 MB)", or the retry
/// label after a failed save. A file of unknown size shows no size.
pub fn download_label(size: Option<u64>, failed: bool) -> String {
    let verb = if failed { "Retry Download" } else { "Download" };
    match size {
        Some(size) => format!("{verb} ({})", bytes_to_size(size)),
        None => verb.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_have_at_least_kilobytes_and_one_decimal() {
        assert_eq!(bytes_to_size(0), "0KB");
        assert_eq!(bytes_to_size(1), "0.0 KB");
        assert_eq!(bytes_to_size(999), "1.0 KB");
        assert_eq!(bytes_to_size(1_000), "1.0 KB");
        assert_eq!(bytes_to_size(1_200_000), "1.2 MB");
        assert_eq!(bytes_to_size(5_000_000_000), "5.0 GB");
    }

    #[test]
    fn download_button_says_the_size() {
        assert_eq!(download_label(Some(1_200_000), false), "Download (1.2 MB)");
        assert_eq!(
            download_label(Some(1_200_000), true),
            "Retry Download (1.2 MB)"
        );
        assert_eq!(download_label(None, false), "Download");
    }
}
