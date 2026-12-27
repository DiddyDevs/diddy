//! Downloaded files on their way to the media store.
//!
//! The store writes one file after the other and brings each safely to the disk before the next.
//! A picture is shown as soon as its bytes are there, so its file is written behind that
//! ([`crate::media::MediaStore`]). Until then it is found here, or it would be downloaded again.
//! What becomes of a file is decided here, and `spec.rs` checks it in every order.

use std::collections::VecDeque;
use std::sync::Arc;

use matrix_sdk::media::MediaRequestParameters;
use matrix_sdk_base::media::UniqueKey as _;

#[derive(Clone, Debug)]
pub(crate) struct File {
    /// The name the store has for it.
    key: String,
    pub(crate) request: MediaRequestParameters,
    pub(crate) bytes: Arc<Vec<u8>>,
}

impl File {
    pub(crate) fn new(request: &MediaRequestParameters, bytes: Arc<Vec<u8>>) -> Self {
        Self {
            key: request.unique_key(),
            request: request.clone(),
            bytes,
        }
    }
}

/// What becomes of a file that was offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    /// Nobody writes at the moment: whoever offered it starts with it.
    Write,
    /// It is written after the others.
    Queued,
    /// Too much waits already: offer it again when there is room.
    Full,
    /// It is not needed: it waits already, or the session is over.
    Refused,
}

/// The files of one session that are not written yet. The first one is being written.
#[derive(Clone, Debug)]
pub(crate) struct Writes {
    files: VecDeque<File>,
    /// So many bytes wait at most, unless a single file is larger.
    limit: usize,
    /// The session is over: nothing goes into its store any more.
    closed: bool,
}

impl Writes {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            files: VecDeque::new(),
            limit,
            closed: false,
        }
    }

    pub(crate) fn find(&self, request: &MediaRequestParameters) -> Option<Arc<Vec<u8>>> {
        let key = request.unique_key();
        let mut files = self.files.iter();
        let file = files.find(|file| file.key == key)?;
        Some(file.bytes.clone())
    }

    pub(crate) fn has_room(&self, file: &File) -> bool {
        let waiting: usize = self.files.iter().map(|file| file.bytes.len()).sum();
        self.files.is_empty() || waiting + file.bytes.len() <= self.limit
    }

    pub(crate) fn offer(&mut self, file: &File) -> Offer {
        let known = self.files.iter().any(|waiting| waiting.key == file.key);
        if known || self.closed {
            return Offer::Refused;
        }
        if !self.has_room(file) {
            return Offer::Full;
        }
        self.files.push_back(file.clone());
        if self.files.len() == 1 {
            Offer::Write
        } else {
            Offer::Queued
        }
    }

    /// The first file is in the store, or could not be written. Returns the next one to write;
    /// with `None` the writer is done.
    pub(crate) fn written(&mut self) -> Option<File> {
        self.files.pop_front();
        self.files.front().cloned()
    }

    /// Whether nothing is being written.
    pub(crate) fn is_idle(&self) -> bool {
        self.files.is_empty()
    }

    /// The session ends. Only the file being written still ends up in the store.
    pub(crate) fn close(&mut self) {
        self.closed = true;
        self.files.truncate(1);
    }
}

#[cfg(test)]
mod spec;
