//! What makes a new room a voice room, as the previous client creates one
//! (`create-room/utils.ts`): its type is MSC3417's call room and it starts
//! with an open call.

use matrix_sdk::ruma::api::client::room::create_room::v3::CreationContent;
use matrix_sdk::ruma::assign;
use matrix_sdk::ruma::events::AnyInitialStateEvent;
use matrix_sdk::ruma::room::RoomType;
use matrix_sdk::ruma::serde::Raw;
use serde_json::json;

use crate::room_state::CALL_ROOM_TYPE;

pub(crate) fn creation_content() -> serde_json::Result<Raw<CreationContent>> {
    Raw::new(&assign!(CreationContent::new(), {
        room_type: Some(RoomType::from(CALL_ROOM_TYPE)),
    }))
}

pub(crate) fn call_state() -> serde_json::Result<Raw<AnyInitialStateEvent>> {
    Ok(Raw::new(&json!({
        "type": "org.matrix.msc3401.call",
        "state_key": "",
        "content": {},
    }))?
    .cast_unchecked())
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn a_voice_room_is_a_call_room_with_an_open_call() {
        let content: Value = creation_content()
            .unwrap()
            .deserialize_as_unchecked()
            .unwrap();
        assert_eq!(content["type"], "org.matrix.msc3417.call");
        let state: Value = call_state().unwrap().deserialize_as_unchecked().unwrap();
        assert_eq!(state["type"], "org.matrix.msc3401.call");
        assert_eq!(state["state_key"], "");
    }
}
