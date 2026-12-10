//! Safe, structured rendering for Matrix-formatted message bodies.

mod parse;
mod render;

pub use parse::{Block, Document, InlineRun, LinkTarget, Mention, RunStyle, from_html, from_plain};
pub use render::{EDITED_NOTE, RichText, rich_text_element, text_with_note};
