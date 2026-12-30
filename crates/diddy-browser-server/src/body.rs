//! What the server sends: bytes in memory, or a Brotli file unpacked for the few clients that do
//! not take it. That goes piece by piece, as the client is 50 MB unpacked.

use std::io::{self, Cursor, Read as _};
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use http_body_util::{Either, Full};
use hyper::body::Frame;
use tokio::sync::OwnedSemaphorePermit;

pub type Body = Either<Full<Bytes>, Unpacked>;

/// Small enough to unpack between two other tasks.
const PIECE: usize = 64 * 1024;

pub struct Unpacked {
    reader: Box<brotli::Decompressor<Cursor<Bytes>>>,
    /// Given back when the answer is sent or its connection gone.
    _slot: OwnedSemaphorePermit,
}

impl Unpacked {
    pub fn new(brotli: Bytes, slot: OwnedSemaphorePermit) -> Self {
        Self {
            reader: Box::new(brotli::Decompressor::new(Cursor::new(brotli), 4096)),
            _slot: slot,
        }
    }
}

impl hyper::body::Body for Unpacked {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let mut piece = vec![0; PIECE];
        Poll::Ready(match self.reader.read(&mut piece) {
            Ok(0) => None,
            Ok(length) => {
                piece.truncate(length);
                Some(Ok(Frame::data(piece.into())))
            }
            Err(error) => Some(Err(error)),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use http_body_util::BodyExt as _;
    use tokio::sync::Semaphore;

    use super::*;

    fn compressed(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        // The best quality takes a minute in an unoptimised build.
        let params = brotli::enc::BrotliEncoderParams {
            quality: 1,
            ..Default::default()
        };
        brotli::BrotliCompress(&mut &data[..], &mut out, &params).unwrap();
        out
    }

    fn slot() -> OwnedSemaphorePermit {
        Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap()
    }

    #[tokio::test]
    async fn unpacks_in_pieces() {
        let data: Vec<u8> = (0..PIECE as u32).flat_map(u32::to_le_bytes).collect();
        let mut body = Unpacked::new(compressed(&data).into(), slot());
        let mut unpacked = Vec::new();
        while let Some(frame) = body.frame().await {
            let piece = frame.unwrap().into_data().unwrap();
            assert!(!piece.is_empty() && piece.len() <= PIECE);
            unpacked.extend_from_slice(&piece);
        }
        assert!(unpacked == data);
    }

    #[tokio::test]
    async fn a_broken_file_does_not_end_like_a_whole_one() {
        let mut broken = compressed(&[7; 4096]);
        broken.pop();
        assert!(
            Unpacked::new(broken.into(), slot())
                .collect()
                .await
                .is_err()
        );
    }
}
