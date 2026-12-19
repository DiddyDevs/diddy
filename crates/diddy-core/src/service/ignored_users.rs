//! Blocking users: the account's ignore list, read from and written to the
//! server so a change made a moment ago is never lost (the SDK's own helpers
//! read the local copy, which only follows with the next sync).

use anyhow::{Context, Result, anyhow};
use matrix_sdk::Client;
use matrix_sdk::ruma::events::ignored_user_list::IgnoredUserListEventContent;
use matrix_sdk::ruma::{OwnedUserId, UserId};

use super::{Core, CoreFuture};
use crate::ignored_users::{ignored_user_ids, with_user, without_user};

impl Core {
    /// Matrix IDs on the account's ignore list, sorted (#76).
    pub fn ignored_users(&self) -> CoreFuture<Vec<String>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            Ok(ignored_user_ids(&fetch_list(&client).await?))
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
                return Err(anyhow!("You cannot block yourself."));
            }
            if let Some(list) = with_user(fetch_list(&client).await?, user) {
                save_list(&client, list).await?;
            }
            Ok(())
        })
    }

    pub fn unignore_user(&self, user_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user = parse_user(&user_id)?;
            if let Some(list) = without_user(fetch_list(&client).await?, &user) {
                save_list(&client, list).await?;
            }
            Ok(())
        })
    }
}

fn parse_user(input: &str) -> Result<OwnedUserId> {
    UserId::parse(input.trim())
        .map_err(|_| anyhow!("That is not a valid Matrix ID, e.g. @alice:example.org."))
}

async fn fetch_list(client: &Client) -> Result<IgnoredUserListEventContent> {
    let raw = client
        .account()
        .fetch_account_data_static::<IgnoredUserListEventContent>()
        .await
        .context("Could not load the blocked users.")?;
    Ok(match raw {
        Some(raw) => raw
            .deserialize()
            .context("The list of blocked users is not readable.")?,
        None => IgnoredUserListEventContent::default(),
    })
}

async fn save_list(client: &Client, list: IgnoredUserListEventContent) -> Result<()> {
    client
        .account()
        .set_account_data(list)
        .await
        .context("Could not save the blocked users.")?;
    Ok(())
}
