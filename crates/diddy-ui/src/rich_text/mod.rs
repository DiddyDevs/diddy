//! Safe, structured rendering for Matrix-formatted message bodies.

mod code;
mod flow;
mod inline;
mod parse;
mod render;

pub use flow::MentionContext;
pub use parse::{Block, Document, InlineRun, LinkTarget, Mention, RunStyle, from_html, from_plain};
pub use render::{EDITED_NOTE, RichText, rich_text_element, rich_text_element_in, text_with_note};
