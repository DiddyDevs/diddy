//! One browser tab owns the library, like the Matrix stores in start.js.
use crate::AudioFailure;
use anyhow::Result;
use std::path::Path;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch,js_name=diddyStoreAudio)]
    fn store(key: &str, name: &str, data: &[u8]) -> Result<(), JsValue>;
    #[wasm_bindgen(catch,js_name=diddyReadAudio)]
    fn load(key: &str) -> Result<Option<Vec<u8>>, JsValue>;
    #[wasm_bindgen(catch,js_name=diddyAudioName)]
    fn file_name(key: &str) -> Result<Option<String>, JsValue>;
    #[wasm_bindgen(catch,js_name=diddyRemoveAudio)]
    fn delete(key: &str) -> Result<(), JsValue>;
}
pub fn write(path: &Path, name: &str, data: &[u8]) -> Result<()> {
    store(&path.to_string_lossy(), name, data).map_err(|_| AudioFailure::NoSpace.into())
}
pub fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    load(&path.to_string_lossy()).map_err(|_| AudioFailure::Unreadable.into())
}
pub fn name(path: &Path) -> Option<String> {
    file_name(&path.to_string_lossy()).ok().flatten()
}
pub fn remove(path: &Path) -> Result<()> {
    delete(&path.to_string_lossy()).map_err(|_| AudioFailure::PreviousSoundStays.into())
}
