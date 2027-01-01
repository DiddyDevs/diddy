//! Verifying somebody else: whether they are verified, asking them to, and
//! taking it back.

use anyhow::{Context, Result, anyhow, bail};
use matrix_sdk::encryption::identities::RequestVerificationError;
use matrix_sdk::encryption::verification::VerificationRequest;
use matrix_sdk::ruma::events::room::member::MembershipState;
use matrix_sdk::ruma::{OwnedUserId, UserId};
use matrix_sdk::{Client, Room};
use matrix_sdk_base::crypto::{OlmError, SessionRecipientCollectionError};

use super::{our_methods, status_snapshot};
use crate::encryption::{PersonTrust, PersonVerification, ask_person, person_trust};
use crate::service::{Core, CoreFuture};

impl Core {
    /// Whether `user_id`, somebody else, is verified and can be asked to be.
    /// Reads their keys from the server.
    pub fn person_verification(&self, user_id: String) -> CoreFuture<PersonVerification> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user = other_user(&client, &user_id)?;
            person_verification_of(&client, &user).await
        })
    }

    /// Asks somebody else to verify, in the direct chat with them. Nobody is
    /// invited and no chat is made for it.
    pub fn request_person_verification(&self, user_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user = other_user(&client, &user_id)?;
            if !status_snapshot(&client).await.can_verify_people() {
                bail!(diddy_i18n::t!(
                    "Verify this session first. Only a verified session can vouch for somebody else."
                ));
            }
            let request = send_person_request(&client, &user).await?;
            core.track_request(request);
            Ok(())
        })
    }

    /// Takes back that somebody was verified, once their identity does not
    /// match any more: their messages are not marked for that from then on.
    pub fn withdraw_person_verification(&self, user_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let user = other_user(&client, &user_id)?;
            withdraw_person(&client, &user).await
        })
    }
}

/// `user_id` as somebody else than the account itself.
fn other_user(client: &Client, user_id: &str) -> Result<OwnedUserId> {
    let user = UserId::parse(user_id)?;
    if client.user_id() == Some(&*user) {
        bail!("that is the account itself");
    }
    Ok(user)
}

async fn person_verification_of(client: &Client, user: &UserId) -> Result<PersonVerification> {
    let identity = client
        .encryption()
        .request_user_identity(user)
        .await
        .map_err(crate::tasks::error)?;
    let trust = identity.map_or(PersonTrust::NoIdentity, |identity| {
        person_trust(
            true,
            identity.is_verified(),
            identity.has_verification_violation(),
        )
    });
    let status = status_snapshot(client).await;
    let chat = verification_chat(client, user).await?;
    Ok(PersonVerification {
        trust,
        ask: ask_person(&status, chat.is_some()),
    })
}

/// The direct chat a request to `user` goes to: the one the SDK sends it in,
/// and only with them in it. Without one, or with one they left or have not
/// joined, the SDK would make a chat or invite them, which nobody asked for.
async fn verification_chat(client: &Client, user: &UserId) -> Result<Option<Room>> {
    let Some(room) = client.get_dm_room(user) else {
        return Ok(None);
    };
    let member = room.get_member(user).await.map_err(crate::tasks::error)?;
    let joined = member.is_some_and(|member| *member.membership() == MembershipState::Join);
    Ok(joined.then_some(room))
}

async fn send_person_request(client: &Client, user: &UserId) -> Result<VerificationRequest> {
    let identity = client
        .encryption()
        .request_user_identity(user)
        .await
        .map_err(crate::tasks::error)?
        .context(diddy_i18n::t!(
            "This person has no encryption identity to verify."
        ))?;
    // The last thing before the SDK sends.
    if verification_chat(client, user).await?.is_none() {
        bail!(diddy_i18n::t!(
            "Start a chat with them first. They have to join it."
        ));
    }
    identity
        .request_verification_with_methods(our_methods())
        .await
        .map_err(request_refused)
}

async fn withdraw_person(client: &Client, user: &UserId) -> Result<()> {
    let identity = client
        .encryption()
        .request_user_identity(user)
        .await
        .map_err(crate::tasks::error)?;
    if let Some(identity) = identity
        && identity.has_verification_violation()
    {
        identity
            .withdraw_verification()
            .await
            .map_err(crate::tasks::error)?;
    }
    Ok(())
}

/// Why a request to somebody could not be sent. It is a message like any other,
/// so "Only verified devices" holds it back from somebody whose identity
/// changed.
fn request_refused(err: RequestVerificationError) -> anyhow::Error {
    let held_back = matches!(
        &err,
        RequestVerificationError::Sdk(matrix_sdk::Error::OlmError(cause))
            if matches!(
                **cause,
                OlmError::SessionRecipientCollectionError(
                    SessionRecipientCollectionError::VerifiedUserChangedIdentity(_)
                )
            )
    );
    if held_back {
        anyhow!(diddy_i18n::t!(
            "“Only verified devices” holds the request back. Remove the old verification first, then verify again."
        ))
    } else {
        crate::tasks::error(err)
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::config::SyncSettings;
    use matrix_sdk::test_utils::wiremock::matchers::{method, path_regex};
    use matrix_sdk::test_utils::wiremock::{Mock, ResponseTemplate};
    use serde_json::json;

    use super::*;
    use crate::trust::server_tests::{ROOM, Talk, sync_room};

    const ALICE: &str = "@alice:example.org";

    /// Alice, who has an identity, as Bob's client in [`Talk`] knows her.
    async fn alice_with_an_identity(talk: &Talk) -> Client {
        let phone = talk.device_of_alice("PHONE").await;
        phone
            .encryption()
            .bootstrap_cross_signing(None)
            .await
            .unwrap();
        talk.bob_asks_for_her_keys().await;
        phone
    }

    /// Makes the room of [`Talk`] Bob's direct chat with Alice.
    async fn direct_chat_with_alice(talk: &Talk) {
        let _guard = talk
            .server
            .mock_sync()
            .ok_json(json!({
                "next_batch": "direct",
                "account_data": { "events": [{
                    "type": "m.direct",
                    "content": { (ALICE): [ROOM] },
                }] },
            }))
            .mount_as_scoped()
            .await;
        talk.bob.sync_once(SyncSettings::default()).await.unwrap();
    }

    /// Counts what leaves Bob: messages, and what would invite somebody.
    async fn expect_sent(talk: &Talk, messages: u64) {
        Mock::given(method("PUT"))
            .and(path_regex(r"/rooms/[^/]+/send/"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "event_id": "$request:example.org" })),
            )
            .expect(messages)
            .mount(talk.server.server())
            .await;
        Mock::given(method("POST"))
            .and(path_regex(r"/(createRoom|invite)$"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "room_id": ROOM })))
            .expect(0)
            .mount(talk.server.server())
            .await;
    }

    #[tokio::test]
    async fn a_request_to_a_person_goes_to_the_direct_chat() {
        let talk = Talk::new().await;
        let _phone = alice_with_an_identity(&talk).await;
        direct_chat_with_alice(&talk).await;
        expect_sent(&talk, 1).await;

        let alice = <&UserId>::try_from(ALICE).unwrap();
        let request = send_person_request(&talk.bob, alice).await.unwrap();
        assert_eq!(request.room_id().map(|room| room.as_str()), Some(ROOM));
        talk.server.server().verify().await;
    }

    #[tokio::test]
    async fn without_a_direct_chat_nothing_is_sent_and_nobody_invited() {
        let talk = Talk::new().await;
        let _phone = alice_with_an_identity(&talk).await;
        expect_sent(&talk, 0).await;

        let alice = <&UserId>::try_from(ALICE).unwrap();
        assert!(verification_chat(&talk.bob, alice).await.unwrap().is_none());
        let err = send_person_request(&talk.bob, alice).await.err().unwrap();
        assert!(format!("{err:#}").starts_with("Start a chat with them first."));
        talk.server.server().verify().await;
    }

    #[tokio::test]
    async fn somebody_who_left_the_chat_is_not_invited_back() {
        let talk = Talk::new().await;
        let _phone = alice_with_an_identity(&talk).await;
        direct_chat_with_alice(&talk).await;
        expect_sent(&talk, 0).await;
        let member = |user: &str, membership: &str| {
            json!({
                "type": "m.room.member",
                "state_key": user,
                "sender": user,
                "event_id": format!("${membership}-of-{}", &user[1..]),
                "room_id": ROOM,
                "origin_server_ts": 10,
                "content": { "membership": membership },
            })
        };
        let left = member(ALICE, "leave");
        Mock::given(path_regex("/rooms/.*/members"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "chunk": [left.clone(), member("@bob:example.org", "join")],
            })))
            .with_priority(1)
            .mount(talk.server.server())
            .await;
        sync_room(&talk.server, &talk.bob, "left", &[left]).await;

        let alice = <&UserId>::try_from(ALICE).unwrap();
        assert!(talk.bob.get_dm_room(alice).is_some(), "still a direct chat");
        assert!(send_person_request(&talk.bob, alice).await.is_err());
        talk.server.server().verify().await;
    }

    #[tokio::test]
    async fn a_changed_identity_shows_until_the_verification_is_removed() {
        let talk = Talk::new().await;
        let _phone = alice_with_an_identity(&talk).await;
        let alice = <&UserId>::try_from(ALICE).unwrap();
        let trust = async || {
            person_verification_of(&talk.bob, alice)
                .await
                .unwrap()
                .trust
        };
        assert_eq!(trust().await, PersonTrust::Unverified);
        let identity = talk.bob.encryption().get_user_identity(alice).await;
        identity.unwrap().unwrap().verify().await.unwrap();
        talk.bob_asks_for_her_keys().await;
        assert_eq!(trust().await, PersonTrust::Verified);
        // Withdrawing is only for a verification that broke.
        withdraw_person(&talk.bob, alice).await.unwrap();
        assert_eq!(trust().await, PersonTrust::Verified);

        let stranger = talk.device_of_alice("STRANGER").await;
        stranger
            .encryption()
            .bootstrap_cross_signing(None)
            .await
            .unwrap();
        talk.bob_asks_for_her_keys().await;
        assert_eq!(trust().await, PersonTrust::Changed);
        withdraw_person(&talk.bob, alice).await.unwrap();
        assert_eq!(trust().await, PersonTrust::Unverified);
    }

    #[test]
    fn a_request_held_back_by_only_verified_devices_says_so() {
        let held_back = OlmError::SessionRecipientCollectionError(
            SessionRecipientCollectionError::VerifiedUserChangedIdentity(Vec::new()),
        );
        let err = request_refused(RequestVerificationError::Sdk(matrix_sdk::Error::OlmError(
            Box::new(held_back),
        )));
        assert!(format!("{err:#}").contains("holds the request back"));
        let other = request_refused(RequestVerificationError::Sdk(
            matrix_sdk::Error::ConcurrentRequestFailed,
        ));
        assert!(!format!("{other:#}").contains("holds the request back"));
    }
}
