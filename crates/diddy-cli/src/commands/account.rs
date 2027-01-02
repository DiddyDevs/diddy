//! Signing in, the accounts and how the own one shows.

use diddy_core::presence::Presence;
use diddy_core::profile::ProfileUpdate;
use diddy_core::{
    DeviceVerification, LoginRequest, OAuthLoginRequest, SessionState, SsoLoginRequest, SyncState,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::Nothing;
use crate::command::Context;
use crate::failure::{Code, Failure, Outcome};

pub async fn status(context: Context, _: Nothing) -> Outcome {
    let engine = &context.engine;
    // Somebody may ask right after the start.
    let signed_in = match context.core().await {
        Ok(_) => true,
        Err(failure) if failure.code == Code::NotSignedIn => false,
        Err(failure) => return Err(failure),
    };
    let core = engine.any_core(context.account.as_deref()).await?;
    let state = engine.state(&core.account_id());
    let (user_id, device_id) = match state.session {
        Some(SessionState::LoggedIn { user_id, device_id }) => (Some(user_id), Some(device_id)),
        _ => (None, None),
    };
    let sync = state.sync.map(|sync| match sync {
        SyncState::Idle => "idle".to_owned(),
        SyncState::Running => "running".to_owned(),
        SyncState::Offline => "offline".to_owned(),
        SyncState::Error(error) => format!("error: {error}"),
    });
    let verified = state
        .encryption
        .map(|status| status.device == DeviceVerification::Verified);
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "desktop_app_running": engine.owner.is_desktop(),
        "signed_in": signed_in,
        "user_id": user_id,
        "device_id": device_id,
        "sync": sync,
        "device_verified": verified,
    }))
}

pub async fn list(context: Context, _: Nothing) -> Outcome {
    let core = context.engine.any_core(None).await?;
    let default = core.account_id();
    let accounts = core.connection_profiles().await?;
    let accounts: Vec<_> = accounts
        .into_iter()
        .map(|account| {
            json!({
                "id": account.id,
                "user_id": account.user_id,
                "server": account.server,
                "signed_in": account.signed_in,
                "default": account.id == default,
            })
        })
        .collect();
    Ok(accounts.into())
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Availability {
    Online,
    Idle,
    DoNotDisturb,
    Invisible,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetPresence {
    /// How the account shows. While only the command line runs, others see it as offline whatever this says
    pub presence: Availability,
    /// The status message; without one it is removed
    pub message: Option<String>,
}

pub async fn presence(context: Context, input: SetPresence) -> Outcome {
    let presence = match input.presence {
        Availability::Online => Presence::Online,
        Availability::Idle => Presence::Idle,
        Availability::DoNotDisturb => Presence::DoNotDisturb,
        Availability::Invisible => Presence::Invisible,
    };
    let core = context.core().await?;
    core.set_presence(presence, input.message).await?;
    Ok(json!({}))
}

pub async fn profile(context: Context, _: Nothing) -> Outcome {
    let profile = context.core().await?.load_own_profile().await?;
    Ok(json!({
        "user_id": profile.user_id,
        "display_name": profile.display_name,
        "avatar_url": profile.avatar_url,
        "diddy": profile.diddy.map(|diddy| diddy.to_json()),
    }))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetProfile {
    /// The name others see; an empty one removes it
    pub display_name: Option<String>,
    /// The text about the user on their Diddy profile
    pub bio: Option<String>,
    /// The pronouns on the Diddy profile
    pub pronouns: Option<String>,
}

pub async fn set_profile(context: Context, input: SetProfile) -> Outcome {
    let core = context.core().await?;
    let mut update = ProfileUpdate {
        display_name: input.display_name,
        ..ProfileUpdate::default()
    };
    if input.bio.is_some() || input.pronouns.is_some() {
        let before = core.load_own_profile().await?.diddy.unwrap_or_default();
        let mut diddy = before.clone();
        if let Some(bio) = &input.bio {
            diddy.set_bio(bio);
        }
        if let Some(pronouns) = &input.pronouns {
            diddy.set_pronouns(pronouns);
        }
        update.diddy = Some(diddy);
        update.diddy_before = Some(before);
    }
    core.update_own_profile(update).await?;
    profile(context, Nothing {}).await
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Server {
    /// The homeserver: `matrix.org` or `https://matrix.example.org`
    pub server: String,
}

pub async fn login_options(context: Context, input: Server) -> Outcome {
    let core = context.engine.any_core(None).await?;
    let options = core.login_options(input.server).await?;
    Ok(json!({
        "browser": options.oauth || options.sso,
        "password": options.password,
    }))
}

/// Where the next sign-in goes: the default account if nobody is signed in there, else a new one.
async fn free_account(context: &Context, server: &str) -> Outcome<diddy_core::Core> {
    match context.core().await {
        Err(failure) if failure.code == Code::NotSignedIn => {
            context.engine.any_core(context.account.as_deref()).await
        }
        Err(failure) => Err(failure),
        Ok(core) => {
            let added = core.add_account(server.to_owned()).await?;
            context.engine.owner.open(added.id).await
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Password {
    /// The homeserver
    pub server: String,
    /// The user name or Matrix ID
    pub user: String,
    /// The password
    pub password: String,
}

pub async fn login_password(context: Context, input: Password) -> Outcome {
    let core = free_account(&context, &input.server).await?;
    core.login(LoginRequest {
        homeserver: input.server,
        username: input.user,
        password: input.password,
    })
    .await?;
    signed_in(&context, &core).await
}

pub async fn login_browser(context: Context, input: Server) -> Outcome {
    let core = free_account(&context, &input.server).await?;
    let account = core.account_id();
    let options = core.login_options(input.server.clone()).await?;
    let url = if options.oauth {
        let request = OAuthLoginRequest {
            homeserver: input.server,
            create_account: false,
        };
        core.oauth_begin(request).await?.map(|begun| begun.url)
    } else if options.sso {
        let request = SsoLoginRequest {
            homeserver: input.server,
            provider: None,
        };
        core.sso_begin(request).await?.map(|begun| begun.url)
    } else {
        return Err(Failure::invalid(
            "This homeserver has no sign-in with the browser. Use --user and a password.",
        ));
    };
    let url = url.ok_or_else(|| Failure::new(Code::Interrupted, "The sign-in was cancelled."))?;
    Ok(json!({ "url": url, "account": account, "sso": !options.oauth }))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Wait {
    /// The account from `login.browser`
    pub account: String,
    /// What `login.browser` said
    pub sso: bool,
}

pub async fn login_wait(context: Context, input: Wait) -> Outcome {
    let core = context.engine.any_core(Some(&input.account)).await?;
    let done = if input.sso {
        core.sso_complete().await?
    } else {
        core.oauth_complete().await?
    };
    if !done {
        return Err(Failure::new(
            Code::Interrupted,
            "The sign-in was cancelled.",
        ));
    }
    signed_in(&context, &core).await
}

async fn signed_in(context: &Context, core: &diddy_core::Core) -> Outcome {
    let account = core.account_id();
    context.engine.core(Some(&account)).await?;
    Ok(json!({ "account": account, "user_id": context.engine.user_id(&account) }))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Recover {
    /// The recovery key or passphrase of the account
    pub key: String,
}

pub async fn recover(context: Context, input: Recover) -> Outcome {
    context.core().await?.recover(input.key).await?;
    Ok(json!({}))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Logout {
    /// Only remove the session here, if the homeserver cannot be reached any more
    #[serde(default)]
    pub locally: bool,
}

pub async fn logout(context: Context, input: Logout) -> Outcome<Value> {
    let core = context.core().await?;
    if input.locally {
        core.logout_locally().await?;
    } else {
        core.logout().await?;
    }
    Ok(json!({}))
}
