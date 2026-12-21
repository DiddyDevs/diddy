//! Renders the pages of a PDF to pictures for the viewer (#271), with
//! `hayro`: a rasterizer in Rust without unsafe code or a native library, so
//! the same code works on Linux, macOS and Windows and nothing has to be
//! packaged next to the app. It runs on the CPU, so callers do it on a
//! background thread.

use std::sync::Arc;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};

/// Why a PDF cannot be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfError {
    /// It is encrypted and needs a password.
    Protected,
    /// It could not be read as a PDF.
    Invalid,
    /// It has no pages.
    Empty,
    /// The page asked for is not in it.
    NoSuchPage,
}

impl PdfError {
    /// What the viewer says.
    pub fn message(self) -> &'static str {
        match self {
            Self::Protected => {
                diddy_i18n::t!(
                    "This PDF is protected with a password and cannot be opened here. Download it to open it elsewhere."
                )
            }
            Self::Invalid => {
                diddy_i18n::t!("This file could not be read as a PDF. Download it instead.")
            }
            Self::Empty => diddy_i18n::t!("This PDF has no pages."),
            Self::NoSuchPage => diddy_i18n::t!("This page is not in the PDF."),
        }
    }
}

impl From<LoadPdfError> for PdfError {
    fn from(error: LoadPdfError) -> Self {
        match error {
            LoadPdfError::Decryption(_) => Self::Protected,
            LoadPdfError::Invalid => Self::Invalid,
        }
    }
}

/// What the viewer needs to know before it shows a page: every page's size
/// in points (a point is 1/72 inch), which also gives the page count.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfInfo {
    pub page_sizes: Vec<(f32, f32)>,
}

/// A parsed PDF kept open while the viewer is on screen, so turning pages or
/// zooming does not re-parse the whole document every time.
pub struct PdfDocument {
    pdf: Pdf,
    info: PdfInfo,
}

impl PdfDocument {
    pub fn open(bytes: Arc<Vec<u8>>) -> Result<Self, PdfError> {
        let pdf = Pdf::new(bytes)?;
        let page_sizes: Vec<_> = pdf
            .pages()
            .iter()
            .map(|page| page.render_dimensions())
            .collect();
        if page_sizes.is_empty() {
            return Err(PdfError::Empty);
        }
        Ok(Self {
            pdf,
            info: PdfInfo { page_sizes },
        })
    }

    pub fn info(&self) -> &PdfInfo {
        &self.info
    }

    pub fn render_page(&self, index: usize, scale: f32) -> Result<RenderedPage, PdfError> {
        let page = self.pdf.pages().get(index).ok_or(PdfError::NoSuchPage)?;
        let pixmap = render(
            page,
            &RenderCache::new(),
            &InterpreterSettings::default(),
            &RenderSettings::default(),
            &PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: WHITE,
            },
        );
        let mut bgra = pixmap.data_as_u8_slice().to_vec();
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Ok(RenderedPage {
            width: u32::from(pixmap.width()),
            height: u32::from(pixmap.height()),
            bgra,
        })
    }
}

#[cfg(test)]
pub fn open(bytes: &Arc<Vec<u8>>) -> Result<PdfInfo, PdfError> {
    Ok(PdfDocument::open(bytes.clone())?.info)
}

/// A rendered page, in the byte order GPUI paints (BGRA, opaque).
pub struct RenderedPage {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Page `index` (from 0) at `scale` pixels per point, on a white background.
#[cfg(test)]
pub fn render_page(
    bytes: &Arc<Vec<u8>>,
    index: usize,
    scale: f32,
) -> Result<RenderedPage, PdfError> {
    PdfDocument::open(bytes.clone())?.render_page(index, scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PDF with one page per `(width, height)`, each a black square in its
    /// lower left corner, with the cross-reference table written out.
    fn pdf_with_pages(pages: &[(u32, u32)]) -> Arc<Vec<u8>> {
        let mut objects: Vec<String> = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            format!(
                "<< /Type /Pages /Kids [{}] /Count {} >>",
                (0..pages.len())
                    .map(|i| format!("{} 0 R", 3 + 2 * i))
                    .collect::<Vec<_>>()
                    .join(" "),
                pages.len()
            ),
        ];
        for (i, (w, h)) in pages.iter().enumerate() {
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Contents {} 0 R >>",
                4 + 2 * i
            ));
            let content = "0 0 0 rg 0 0 50 50 re f";
            objects.push(format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ));
        }
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for offset in offsets {
            out.extend(format!("{offset:010} 00000 n \n").bytes());
        }
        out.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .bytes(),
        );
        Arc::new(out)
    }

    #[test]
    fn the_page_count_and_sizes_come_from_the_file() {
        let info = open(&pdf_with_pages(&[(200, 100), (300, 400)])).unwrap();
        assert_eq!(info.page_sizes, vec![(200., 100.), (300., 400.)]);
    }

    #[test]
    fn a_page_renders_black_where_it_is_drawn_on_white() {
        let bytes = pdf_with_pages(&[(100, 100)]);
        let page = render_page(&bytes, 0, 2.).unwrap();
        assert_eq!((page.width, page.height), (200, 200));
        assert_eq!(page.bgra.len(), 200 * 200 * 4);
        let pixel = |x: usize, y: usize| &page.bgra[(y * 200 + x) * 4..][..4];
        // The square is at the lower left of the page, which is the bottom
        // of the picture; the top right is the white background.
        assert_eq!(pixel(10, 190), [0, 0, 0, 255]);
        assert_eq!(pixel(190, 10), [255, 255, 255, 255]);
    }

    #[test]
    fn unreadable_files_and_missing_pages_are_told_apart() {
        assert_eq!(
            open(&Arc::new(b"not a pdf".to_vec())).unwrap_err(),
            PdfError::Invalid
        );
        let bytes = pdf_with_pages(&[(100, 100)]);
        assert_eq!(render_page(&bytes, 1, 1.).err(), Some(PdfError::NoSuchPage));
        assert!(PdfError::Protected.message().contains("password"));
    }
}
