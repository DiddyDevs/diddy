//! What a voice room starts with besides its type, as the previous client
//! creates one (`create-room/utils.ts`): an open call.

use matrix_sdk::ruma::events::AnyInitialStateEvent;
use matrix_sdk::ruma::serde::Raw;
use serde_json::json;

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
    fn a_voice_room_starts_with_an_open_call() {
        let state: Value = call_state().unwrap().deserialize_as_unchecked().unwrap();
        assert_eq!(state["type"], "org.matrix.msc3401.call");
        assert_eq!(state["state_key"], "");
    }
}
