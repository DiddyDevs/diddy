//! The messages between the recording extension and Diddy: `DDB1`, a byte for the kind, the
//! length in four bytes (the highest first) and the payload. The other half is
//! ios/DiddyBroadcast/BroadcastWire.swift, taken over from the previous client.

use serde::{Deserialize, Serialize};

use crate::share_quality::SHARE_FPS;

const MAGIC: &[u8; 4] = b"DDB1";
pub const HEADER: usize = 9;
/// A picture of a phone's screen stays far below this.
const MAX_PAYLOAD: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The extension is there.
    Hello = 1,
    /// A picture of the screen, as JPEG.
    Frame = 2,
    /// The recording is over.
    Bye = 3,
    /// How to record, from Diddy.
    Config = 4,
    /// The sound of the other apps, see [`super::sound`].
    Audio = 5,
}

impl Kind {
    fn of(byte: u8) -> Option<Self> {
        [
            Self::Hello,
            Self::Frame,
            Self::Bye,
            Self::Config,
            Self::Audio,
        ]
        .into_iter()
        .find(|kind| *kind as u8 == byte)
    }
}

pub fn encode(kind: Kind, payload: &[u8]) -> Vec<u8> {
    let length = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    let mut message = Vec::with_capacity(HEADER + payload.len());
    message.extend_from_slice(MAGIC);
    message.push(kind as u8);
    message.extend_from_slice(&length.to_be_bytes());
    message.extend_from_slice(payload);
    message
}

/// Kind and length of the payload.
fn header(bytes: &[u8]) -> Result<(Kind, usize), Broken> {
    let [m0, m1, m2, m3, kind, l0, l1, l2, l3] = *bytes else {
        return Err(Broken);
    };
    let length = u32::from_be_bytes([l0, l1, l2, l3]) as usize;
    match Kind::of(kind) {
        Some(kind) if [m0, m1, m2, m3] == *MAGIC && length <= MAX_PAYLOAD => Ok((kind, length)),
        _ => Err(Broken),
    }
}

pub fn is_hello(bytes: &[u8]) -> bool {
    header(bytes).is_ok_and(|(kind, _)| kind == Kind::Hello)
}

/// The stream does not keep to the format; nothing after it can be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken;

/// Puts the messages together again, wherever the connection has cut them.
#[derive(Default)]
pub struct Parser {
    buffer: Vec<u8>,
}

impl Parser {
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<(Kind, Vec<u8>)>, Broken> {
        self.buffer.extend_from_slice(bytes);
        let mut messages = Vec::new();
        let mut at = 0;
        while let Some(head) = self.buffer.get(at..at + HEADER) {
            let (kind, length) = header(head)?;
            let start = at + HEADER;
            let Some(payload) = self.buffer.get(start..start + length) else {
                break;
            };
            messages.push((kind, payload.to_vec()));
            at = start + length;
        }
        self.buffer.drain(..at);
        Ok(messages)
    }
}

/// How the extension records.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    /// The longer side of a picture in pixels.
    max_pixels: u32,
    fps: u32,
    /// Of the JPEGs, from 0.3 to 1.
    quality: f64,
    /// The sound of other apps too.
    audio: bool,
}

impl Config {
    /// The extension has about 50 MB of memory, so it gets no more to do than a share needs.
    pub fn of_a_share() -> Self {
        Self {
            max_pixels: 1920,
            fps: SHARE_FPS,
            quality: 0.75,
            audio: true,
        }
    }

    pub fn encoded(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_what_the_extension_reads() {
        assert_eq!(
            encode(Kind::Hello, b"{\"v\":2}"),
            b"DDB1\x01\x00\x00\x00\x07{\"v\":2}"
        );
        assert_eq!(
            String::from_utf8(Config::of_a_share().encoded()).unwrap(),
            r#"{"maxPixels":1920,"fps":15,"quality":0.75,"audio":true}"#
        );
    }

    #[test]
    fn messages_survive_being_cut_anywhere() {
        let picture = vec![0xAB; 70_000];
        let stream = [
            encode(Kind::Hello, b"{}"),
            encode(Kind::Frame, &picture),
            encode(Kind::Bye, b""),
        ]
        .concat();
        let whole = vec![
            (Kind::Hello, b"{}".to_vec()),
            (Kind::Frame, picture),
            (Kind::Bye, Vec::new()),
        ];
        assert_eq!(Parser::default().push(&stream), Ok(whole.clone()));
        for size in [1, 7, 4096, 65_536] {
            let mut parser = Parser::default();
            let pieces: Vec<_> = stream
                .chunks(size)
                .flat_map(|piece| parser.push(piece).unwrap())
                .collect();
            assert_eq!(pieces, whole, "{size}");
            assert!(parser.buffer.is_empty());
        }
    }

    #[test]
    fn what_is_not_the_format_is_refused() {
        for wrong in [
            b"GET / HTTP/1.1".as_slice(),
            b"DDB1\x09\x00\x00\x00\x00",
            b"DDB1\x02\xff\xff\xff\xff",
        ] {
            assert_eq!(Parser::default().push(wrong), Err(Broken));
        }
        assert!(!is_hello(&encode(Kind::Bye, b"")));
        assert!(is_hello(&encode(Kind::Hello, b"{}")[..HEADER]));
    }
}
