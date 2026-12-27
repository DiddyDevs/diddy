//! Blocking users: the account's ignore list, read from and written to the
//! server so a change made a moment ago is never lost (the SDK's own helpers
//! read the local copy, which only follows with the next sync).

use anyhow::{Context, Result, anyhow};
use matrix_sdk::Client;
use matrix_sdk::ruma::events::ignored_user_list::IgnoredUserListEventContent;
use matrix_sdk::ruma::{OwnedUserId, UserId};

use super::{Core, CoreFuture};
use crate::account_lists::fetch;
use crate::ignored_users::{
    IGNORED_USERS_TYPE, change_content, ignored_user_ids, parse_list, with_user, with_users,
    without_user,
};

impl Core {
    /// Matrix IDs on the account's ignore list, sorted (#76).
    pub fn ignored_users(&self) -> CoreFuture<Vec<String>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let list = fetch(&client, IGNORED_USERS_TYPE)
                .await
                .context(diddy_i18n::t!("Could not load the blocked users."))?;
            Ok(ignored_user_ids(&parse_list(&list)?))
        })
    }

    /// Adds the user to the ignore list: their messages and invites are
    /// hidden on every device.
    pub fn ignore_user(&self, user_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user = parse_user(&user_id)?;
            if client.user_id() == Some(user.as_ref()) {
                return Err(anyhow!(diddy_i18n::t!("You cannot block yourself.")));
            }
            core.change_ignored_users(&client, move |list| with_user(list, user.clone()))
                .await
        })
    }

    /// [`Core::ignore_user`] for several people, in one change of the list.
    pub fn ignore_users(&self, user_ids: Vec<String>) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let mut users = user_ids
                .iter()
                .map(|user_id| parse_user(user_id))
                .collect::<Result<Vec<_>>>()?;
            users.retain(|user| client.user_id() != Some(&**user));
            core.change_ignored_users(&client, move |list| with_users(list, &users))
                .await
        })
    }

    pub fn unignore_user(&self, user_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user = parse_user(&user_id)?;
            core.change_ignored_users(&client, move |list| without_user(list, &user))
                .await
        })
    }

    async fn change_ignored_users(
        &self,
        client: &Client,
        change: impl Fn(IgnoredUserListEventContent) -> Option<IgnoredUserListEventContent>
        + Send
        + Sync
        + 'static,
    ) -> Result<()> {
        self.change_account_list(client, IGNORED_USERS_TYPE, move |content| {
            change_content(content, &change)
        })
        .await
        .context(diddy_i18n::t!("Could not save the blocked users."))?;
        Ok(())
    }
}

fn parse_user(input: &str) -> Result<OwnedUserId> {
    UserId::parse(input.trim()).map_err(|_| {
        anyhow!(diddy_i18n::t!(
            "That is not a valid Matrix ID, e.g. @alice:example.org."
        ))
    })
}
