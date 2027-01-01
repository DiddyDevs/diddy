//! Messages for programs: the command line, agents and automations (`diddy-cli`).
//!
//! The UI reads a room through its live timeline, which moves when a room is opened, and sends
//! through the send queue, which answers before the server does. A program wants neither: it asks
//! for a page of the history, waits for what is new, and needs to know that a message went out and
//! under which ID. Nothing here touches what the UI shows.

mod feed;
mod history;
mod post;
mod send;

pub use feed::NewPost;
pub use history::{PostPage, ThreadPage, ThreadPost};
pub use post::{Post, PostFile, PostKind};
pub(crate) use send::last_in_thread;
pub use send::{Posting, PostingFile};
