//! The Inbox's pages: Notifications (#172), Saved (#173) and Invites (#174),
//! as the previous client's `app/pages/client/inbox/`. The rules are in
//! [`crate::inbox_model`]; the views ask the core and draw the answers.

mod invites;
mod notifications;
mod saved;

pub use invites::InvitesView;
pub use notifications::NotificationsView;
pub use saved::SavedView;
