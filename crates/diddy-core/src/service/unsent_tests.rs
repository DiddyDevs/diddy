//! An answer or an edit to a message that is not loaded, while the server is down.

use matrix_sdk::test_utils::wiremock::{Mock, ResponseTemplate, matchers::path_regex};

use super::test_homeserver::{Homeserver, sign_in};
use super::*;
use crate::tasks::time::timeout;

const ROOM: &str = "!room:x.org";
/// Long enough for what is asked twice, too short for what the SDK does by itself.
const SOON: Duration = Duration::from_secs(20);

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_sent_says_so_soon() {
    let (homeserver, server, _dir, core, events) = Homeserver::start(ROOM).await;
    sign_in(&homeserver, &core, &server, &events).await;
    core.open_room(ROOM.to_owned()).await.unwrap();
    Mock::given(path_regex("/event/"))
        .respond_with(ResponseTemplate::new(502))
        .with_priority(1)
        .mount(&server)
        .await;

    let old = "$old".to_owned();
    let answer = core.send_reply(ROOM.to_owned(), None, old.clone(), "Yes".to_owned().into());
    let edit = core.edit_message(ROOM.to_owned(), None, old, "No".to_owned().into());
    let (answer, edit) = futures_util::join!(timeout(SOON, answer), timeout(SOON, edit));
    assert!(answer.expect("the answer waits").is_err());
    assert!(edit.expect("the edit waits").is_err());
}
