//! Safe, structured rendering for Matrix-formatted message bodies.

mod code;
mod code_text;
mod flow;
mod inline;
mod parse;
mod render;
mod select;
mod selectable;

pub use flow::MentionContext;
pub use inline::EndRoom;
pub use parse::{Block, Document, InlineRun, LinkTarget, Mention, RunStyle, from_html, from_plain};
pub use render::{EDITED_NOTE, RichText, rich_text_element};
/// What a double click takes for a word, in a message field as in a message.
pub(crate) use select::word_range;
pub use selectable::{
    CONTEXT as SELECTION_CONTEXT, ClearSelection, CopySelection, SelectionHandle, active_text,
    bind_keys, clear_active, copy_active, forget_selection, paint_selection_listeners,
};
