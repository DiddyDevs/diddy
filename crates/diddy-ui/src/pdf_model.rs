//! The rules of the PDF viewer behind "Open File" (#271): which files it
//! opens, the zoom steps, the page that is shown, and how big a page is
//! rendered. Plain functions, so they are tested without a PDF or a window;
//! `views/pdf_viewer.rs` only draws them.

/// The most the viewer opens: a bigger file is saved instead. The whole file
/// is held in memory while it is open.
pub const MAX_PDF_BYTES: u64 = 50 * 1024 * 1024;

/// The longest side of a rendered page, in pixels. A page is a picture of
/// this size in memory (4 bytes a pixel), so zooming stops being sharper
/// beyond it instead of using more.
pub const MAX_PAGE_SIDE: f32 = 4096.;

/// Zoom steps, relative to a page that fills the width of the panel.
pub const ZOOM_STEPS: [f32; 8] = [0.5, 0.75, 1., 1.25, 1.5, 2., 3., 4.];
pub const ZOOM_DEFAULT: f32 = 1.;

/// Whether "Open File" opens the file as a PDF: its type, or a `.pdf` name
/// that was sent without one.
pub fn is_pdf(mimetype: Option<&str>, filename: &str) -> bool {
    let kind = mimetype
        .and_then(|mimetype| mimetype.split(';').next())
        .map(|kind| kind.trim().to_ascii_lowercase());
    if kind
        .as_deref()
        .is_some_and(|kind| kind == "application/pdf" || kind == "application/x-pdf")
    {
        return true;
    }
    filename
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("pdf"))
}

/// Why a file is too big for the viewer, if it is, going by the size the
/// sender declared.
pub fn pdf_too_big(size: Option<u64>) -> bool {
    size.is_some_and(|size| size > MAX_PDF_BYTES)
}

/// The next zoom step up; the largest stays.
pub fn zoom_in(zoom: f32) -> f32 {
    ZOOM_STEPS
        .into_iter()
        .find(|step| *step > zoom + 0.001)
        .unwrap_or(ZOOM_STEPS[ZOOM_STEPS.len() - 1])
}

/// The next zoom step down; the smallest stays.
pub fn zoom_out(zoom: f32) -> f32 {
    ZOOM_STEPS
        .into_iter()
        .rev()
        .find(|step| *step < zoom - 0.001)
        .unwrap_or(ZOOM_STEPS[0])
}

/// The label of the zoom button: "150%".
pub fn zoom_label(zoom: f32) -> String {
    format!("{}%", (zoom * 100.).round())
}

/// The page counter, "3/12" as in the previous client (`page` counts from
/// 0). A click on it opens "Jump To Page".
pub fn page_label(page: usize, count: usize) -> String {
    format!("{}/{}", page + 1, count.max(1))
}

/// The page "Jump To Page" goes to for what was typed (counting from 1),
/// kept inside the document like the previous client: below 1 is the first
/// page, beyond the end the last. Read like JavaScript's `parseInt`: leading
/// spaces, a sign and the digits up to the first other character ("7.5" is
/// page 7). `None` when no number was typed. The result counts from 0.
pub fn jump_target(input: &str, count: usize) -> Option<usize> {
    let input = input.trim_start();
    let (negative, rest) = match input.as_bytes().first() {
        Some(b'-') => (true, &input[1..]),
        Some(b'+') => (false, &input[1..]),
        _ => (false, input),
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let last = count.saturating_sub(1);
    if negative {
        return Some(0);
    }
    // Too many digits for a `usize` is still beyond the end.
    let number = rest[..digits].parse::<usize>().unwrap_or(usize::MAX);
    Some(number.saturating_sub(1).min(last))
}

/// The page `delta` pages from `page`, kept inside the document.
pub fn step_page(page: usize, count: usize, delta: isize) -> usize {
    let last = count.saturating_sub(1);
    page.saturating_add_signed(delta).min(last)
}

/// What a page is rendered at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageScale {
    /// Pixels per PDF point of the rendered picture.
    pub scale: f32,
    /// The picture's size in pixels.
    pub width: u32,
    pub height: u32,
}

/// How a page of `page_width` by `page_height` points is rendered so that it
/// fills `fit_width` logical pixels at zoom 1, on a display that has
/// `device_scale` pixels per logical pixel. Never beyond [`MAX_PAGE_SIDE`].
pub fn page_scale(
    page_width: f32,
    page_height: f32,
    fit_width: f32,
    zoom: f32,
    device_scale: f32,
) -> PageScale {
    let page_width = page_width.max(1.);
    let page_height = page_height.max(1.);
    let wanted = fit_width.max(1.) / page_width * zoom * device_scale.max(1.);
    let longest = page_width.max(page_height);
    let scale = wanted.min(MAX_PAGE_SIDE / longest).max(0.01);
    PageScale {
        scale,
        width: ((page_width * scale).round() as u32).max(1),
        height: ((page_height * scale).round() as u32).max(1),
    }
}

/// The size a rendered picture is drawn at, in logical pixels.
pub fn drawn_size(picture: (u32, u32), device_scale: f32) -> (f32, f32) {
    let device_scale = device_scale.max(1.);
    (
        picture.0 as f32 / device_scale,
        picture.1 as f32 / device_scale,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdfs_are_recognised_by_type_or_name() {
        assert!(is_pdf(Some("application/pdf"), "report"));
        assert!(is_pdf(Some("Application/PDF; charset=binary"), "report"));
        assert!(is_pdf(Some("application/x-pdf"), "report"));
        assert!(is_pdf(None, "Report.PDF"));
        assert!(is_pdf(Some("application/octet-stream"), "scan.pdf"));
        assert!(!is_pdf(Some("text/plain"), "notes.txt"));
        assert!(!is_pdf(None, "pdf"));
        assert!(!is_pdf(None, "report.pdf.exe"));
    }

    #[test]
    fn a_big_declared_size_is_refused_before_the_download() {
        assert!(!pdf_too_big(None));
        assert!(!pdf_too_big(Some(MAX_PDF_BYTES)));
        assert!(pdf_too_big(Some(MAX_PDF_BYTES + 1)));
    }

    #[test]
    fn zoom_moves_one_step_and_stops_at_the_ends() {
        assert_eq!(zoom_in(1.), 1.25);
        assert_eq!(zoom_out(1.), 0.75);
        assert_eq!(zoom_in(4.), 4.);
        assert_eq!(zoom_out(0.5), 0.5);
        // A value between steps goes to the neighbour in that direction.
        assert_eq!(zoom_in(1.1), 1.25);
        assert_eq!(zoom_out(1.1), 1.);
        let mut zoom = ZOOM_DEFAULT;
        for _ in 0..20 {
            zoom = zoom_in(zoom);
        }
        assert_eq!(zoom, 4.);
        for _ in 0..20 {
            zoom = zoom_out(zoom);
        }
        assert_eq!(zoom, 0.5);
    }

    #[test]
    fn the_labels_count_from_one() {
        assert_eq!(zoom_label(1.25), "125%");
        assert_eq!(zoom_label(0.5), "50%");
        assert_eq!(page_label(0, 12), "1/12");
        assert_eq!(page_label(11, 12), "12/12");
        assert_eq!(page_label(0, 0), "1/1");
    }

    #[test]
    fn jumping_is_kept_inside_the_document() {
        assert_eq!(jump_target("3", 12), Some(2));
        assert_eq!(jump_target("1", 12), Some(0));
        assert_eq!(jump_target("12", 12), Some(11));
        // Out of range is clamped like the previous client.
        assert_eq!(jump_target("0", 12), Some(0));
        assert_eq!(jump_target("-4", 12), Some(0));
        assert_eq!(jump_target("40", 12), Some(11));
        assert_eq!(jump_target("99999999999999999999999", 12), Some(11));
        assert_eq!(jump_target("5", 0), Some(0));
    }

    #[test]
    fn jumping_reads_the_number_like_parse_int() {
        assert_eq!(jump_target("  7", 12), Some(6));
        assert_eq!(jump_target("+7", 12), Some(6));
        assert_eq!(jump_target("7.5", 12), Some(6));
        assert_eq!(jump_target("7 pages", 12), Some(6));
        assert_eq!(jump_target("", 12), None);
        assert_eq!(jump_target("   ", 12), None);
        assert_eq!(jump_target("seven", 12), None);
        assert_eq!(jump_target("-", 12), None);
        assert_eq!(jump_target("x7", 12), None);
    }

    #[test]
    fn paging_stays_inside_the_document() {
        assert_eq!(step_page(0, 5, -1), 0);
        assert_eq!(step_page(0, 5, 1), 1);
        assert_eq!(step_page(4, 5, 1), 4);
        assert_eq!(step_page(2, 5, 10), 4);
        assert_eq!(step_page(2, 5, -10), 0);
        assert_eq!(step_page(0, 0, 1), 0);
    }

    #[test]
    fn a_page_fills_the_width_and_zoom_scales_it() {
        // A4 in points, 800 logical pixels wide, a plain display.
        let fit = page_scale(595., 842., 800., 1., 1.);
        assert_eq!((fit.width, fit.height), (800, 1132));
        let zoomed = page_scale(595., 842., 800., 1.5, 1.);
        assert_eq!(zoomed.width, 1200);
        // A sharper display gets more pixels for the same drawn size.
        let sharp = page_scale(595., 842., 800., 1., 2.);
        assert_eq!(sharp.width, 1600);
        assert_eq!(drawn_size((sharp.width, sharp.height), 2.), (800., 1132.));
    }

    #[test]
    fn a_page_is_never_rendered_beyond_the_size_limit() {
        let huge = page_scale(595., 842., 3000., 4., 2.);
        assert!(huge.width as f32 <= MAX_PAGE_SIDE && huge.height as f32 <= MAX_PAGE_SIDE);
        assert_eq!(huge.height, MAX_PAGE_SIDE as u32);
        // A very long narrow page is limited by its length.
        let long = page_scale(100., 20_000., 800., 1., 1.);
        assert_eq!(long.height, MAX_PAGE_SIDE as u32);
        // Nonsense sizes still give a picture.
        let broken = page_scale(0., 0., 0., 0., 0.);
        assert!(broken.width >= 1 && broken.height >= 1);
    }
}
