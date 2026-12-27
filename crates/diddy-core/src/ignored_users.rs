//! The account's ignore list (`m.ignored_user_list`), shown as "Blocked
//! Users" in Settings > Account. The commands are in
//! `service/ignored_users.rs`.

use anyhow::{Context as _, Result};
use matrix_sdk::ruma::OwnedUserId;
use matrix_sdk::ruma::events::ignored_user_list::{IgnoredUser, IgnoredUserListEventContent};
use serde_json::Value;

pub const IGNORED_USERS_TYPE: &str = "m.ignored_user_list";

/// Reads the account data (`Null` when there is none).
pub fn parse_list(content: &Value) -> Result<IgnoredUserListEventContent> {
    if content.is_null() {
        return Ok(IgnoredUserListEventContent::default());
    }
    serde_json::from_value(content.clone())
        .context(diddy_i18n::t!("The list of blocked users is not readable."))
}

/// The account data after `change`, or `None` if that changes nothing. Fields
/// we do not know stay.
pub fn change_content(
    content: &Value,
    change: impl Fn(IgnoredUserListEventContent) -> Option<IgnoredUserListEventContent>,
) -> Result<Option<Value>> {
    let Some(list) = change(parse_list(content)?) else {
        return Ok(None);
    };
    let mut fields = content.as_object().cloned().unwrap_or_default();
    if let Value::Object(changed) = serde_json::to_value(list)? {
        fields.extend(changed);
    }
    Ok(Some(Value::Object(fields)))
}

/// The listed Matrix IDs, sorted so the list does not jump around.
pub fn ignored_user_ids(list: &IgnoredUserListEventContent) -> Vec<String> {
    let mut ids: Vec<String> = list.ignored_users.keys().map(|id| id.to_string()).collect();
    ids.sort();
    ids
}

/// The list with `user` added, or `None` if it is already there and nothing
/// needs to be sent. Other entries, and their fields, stay as they are.
pub fn with_user(
    mut list: IgnoredUserListEventContent,
    user: OwnedUserId,
) -> Option<IgnoredUserListEventContent> {
    if list.ignored_users.contains_key(&user) {
        return None;
    }
    list.ignored_users.insert(user, IgnoredUser::new());
    Some(list)
}

/// [`with_user`] for several: `None` if all of them are there.
pub fn with_users(
    mut list: IgnoredUserListEventContent,
    users: &[OwnedUserId],
) -> Option<IgnoredUserListEventContent> {
    let before = list.ignored_users.len();
    for user in users {
        let entry = list.ignored_users.entry(user.clone());
        entry.or_insert(IgnoredUser::new());
    }
    (list.ignored_users.len() > before).then_some(list)
}

/// The list without `user`, or `None` if it was not on it.
pub fn without_user(
    mut list: IgnoredUserListEventContent,
    user: &OwnedUserId,
) -> Option<IgnoredUserListEventContent> {
    list.ignored_users.remove(user).map(|_| list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::ruma::owned_user_id;
    use serde_json::json;

    #[test]
    fn the_account_data_keeps_fields_we_do_not_know() {
        let block = |list| with_user(list, owned_user_id!("@bob:x"));
        let first = change_content(&Value::Null, block).unwrap().unwrap();
        assert_eq!(first, json!({ "ignored_users": { "@bob:x": {} } }));
        assert_eq!(change_content(&first, block).unwrap(), None);
        let content = json!({ "ignored_users": { "@eve:x": {} }, "future": 1 });
        assert_eq!(
            change_content(&content, block).unwrap().unwrap(),
            json!({ "ignored_users": { "@bob:x": {}, "@eve:x": {} }, "future": 1 })
        );
        // Never written over.
        assert!(change_content(&json!({ "ignored_users": 4 }), block).is_err());
    }

    #[test]
    fn several_are_blocked_in_one_change() {
        let bob = owned_user_id!("@bob:x");
        let eve = owned_user_id!("@eve:x");
        let mal = owned_user_id!("@mal:x");
        let list = with_user(IgnoredUserListEventContent::default(), bob.clone()).unwrap();
        // Bob is there already, and somebody may have sent two invites.
        let users = [eve.clone(), bob.clone(), mal, eve];
        let all = with_users(list, &users).unwrap();
        assert_eq!(ignored_user_ids(&all), ["@bob:x", "@eve:x", "@mal:x"]);
        // Nothing to send.
        assert!(with_users(all.clone(), &users).is_none());
        assert!(with_users(all, &[]).is_none());
    }

    #[test]
    fn blocking_and_unblocking_touch_only_that_user() {
        let list = IgnoredUserListEventContent::default();
        let bob = owned_user_id!("@bob:example.org");
        let alice = owned_user_id!("@alice:example.org");
        let list = with_user(list, bob.clone()).unwrap();
        let list = with_user(list, alice.clone()).unwrap();
        assert_eq!(
            ignored_user_ids(&list),
            ["@alice:example.org", "@bob:example.org"]
        );
        // Already blocked: nothing to send.
        assert!(with_user(list.clone(), bob.clone()).is_none());
        let list = without_user(list, &bob).unwrap();
        assert_eq!(ignored_user_ids(&list), ["@alice:example.org"]);
        // Not blocked: nothing to send.
        assert!(without_user(list, &bob).is_none());
    }
}
