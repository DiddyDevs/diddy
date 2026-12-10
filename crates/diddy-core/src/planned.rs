//! Commands for features of the previous client whose backend is still open.
//!
//! The UI already calls these (issue #45: the look matches the previous
//! client, so every control it shows is wired). Until the linked issue lands
//! each command fails with [`not_implemented`]; replace the body, keep the
//! signature. Request and result types are final, so the UI does not change.
//!
//! All earlier stubs have real backends now. A new one looks like this:
//!
//! ```ignore
//! impl Core {
//!     /// Lists the user's polls (#N).
//!     pub fn polls(&self) -> CoreFuture<Vec<Poll>> {
//!         planned("Polls", issue::POLLS)
//!     }
//! }
//! ```

use anyhow::anyhow;

#[allow(unused_imports)]
use crate::service::{Core, CoreFuture};

/// Issue numbers of the open backends.
pub mod issue {}

/// The error every planned command returns. The text is shown to the user.
pub fn not_implemented(feature: &str, issue: u32) -> anyhow::Error {
    anyhow!("{feature} is not implemented yet (#{issue}).")
}

/// The body of a planned command.
#[allow(dead_code)]
fn planned<T: Send + 'static>(feature: &'static str, issue: u32) -> CoreFuture<T> {
    Box::pin(async move { Err(not_implemented(feature, issue)) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_the_feature_and_the_issue() {
        let err = not_implemented("Creating a space", 48);
        assert_eq!(
            err.to_string(),
            "Creating a space is not implemented yet (#48)."
        );
    }
}
