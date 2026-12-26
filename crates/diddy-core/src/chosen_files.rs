//! Files the user chose in a dialog: read to be sent or taken over, or
//! written to save something.
//!
//! A page gets the contents of a file and never its place on the disk. The
//! browser client keeps the contents here under a path that exists nowhere
//! else, so everything that takes the path of a chosen file works there too.
//! What it writes is a download, and the path only gives the name.

#[cfg(not(target_family = "wasm"))]
use std::{io, path::Path};

/// What is known of a chosen file before it is read.
#[derive(Clone, Copy, Debug)]
pub struct ChosenFile {
    pub len: u64,
    /// Not a folder.
    pub is_file: bool,
}

#[cfg(not(target_family = "wasm"))]
pub fn metadata(path: &Path) -> io::Result<ChosenFile> {
    let metadata = std::fs::metadata(path)?;
    Ok(ChosenFile {
        len: metadata.len(),
        is_file: metadata.is_file(),
    })
}

#[cfg(not(target_family = "wasm"))]
pub use std::fs::read;

#[cfg(not(target_family = "wasm"))]
pub fn open(path: &Path) -> io::Result<impl io::Read + use<>> {
    std::fs::File::open(path)
}

#[cfg(not(target_family = "wasm"))]
pub use crate::private_file::write;

#[cfg(target_family = "wasm")]
pub use browser::{choose, hold, metadata, open, read, take, write};

#[cfg(target_family = "wasm")]
mod browser {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::io::{self, ErrorKind};
    use std::path::{Path, PathBuf};

    use wasm_bindgen_futures::JsFuture;
    use web_sys::js_sys::{Array, Promise, Uint8Array};
    use web_sys::wasm_bindgen::{JsCast as _, JsValue};
    use web_sys::{Blob, Document, File, FileList, HtmlAnchorElement, HtmlInputElement, Url};

    use super::ChosenFile;

    /// Larger files are not read: the page has 4 GB of memory at most, and a
    /// file is in it several times while it is encrypted and sent.
    const MAX_BYTES: u64 = 512 * 1024 * 1024;

    struct Held {
        len: u64,
        bytes: Result<Vec<u8>, ErrorKind>,
    }

    thread_local! {
        /// The files of the last dialog.
        static FILES: RefCell<HashMap<PathBuf, Held>> = RefCell::default();
    }

    /// Lets the user choose files. `None` if they chose none.
    ///
    /// The dialog opens at once and not when the future is first polled:
    /// browsers allow it only as the answer to a click.
    pub fn choose(several: bool) -> impl Future<Output = anyhow::Result<Option<Vec<PathBuf>>>> {
        let dialog = open_dialog(several);
        async move {
            let failed = |error: JsValue| anyhow::anyhow!("{error:?}");
            let (input, answered) = dialog.map_err(failed)?;
            let answered = JsFuture::from(answered).await;
            input.remove();
            answered.map_err(failed)?;
            let Some(files) = input.files().filter(|files| files.length() > 0) else {
                return Ok(None);
            };
            Ok(Some(hold(&files).await))
        }
    }

    /// Reads files that a page was given, and answers the paths to find them
    /// under here. The browser may empty the list as soon as this returns.
    pub fn hold(files: &FileList) -> impl Future<Output = Vec<PathBuf>> + use<> {
        thread_local! { static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
        let batch = NEXT.with(|next| next.replace(next.get().wrapping_add(1)));
        let files: Vec<File> = (0..files.length())
            .filter_map(|index| files.get(index))
            .collect();
        async move {
            let mut held = HashMap::new();
            let mut paths = Vec::new();
            for (index, file) in files.iter().enumerate() {
                // Two files of one name are possible, from two folders of a search.
                let path = Path::new("/chosen")
                    .join(batch.to_string())
                    .join(index.to_string())
                    .join(file.name().replace('/', "_"));
                held.insert(path.clone(), read_in(file).await);
                paths.push(path);
            }
            FILES.set(held);
            paths
        }
    }

    /// The dialog, and what is fulfilled when it closes.
    fn open_dialog(several: bool) -> Result<(HtmlInputElement, Promise), JsValue> {
        let document = document()?;
        let input: HtmlInputElement = document.create_element("input")?.dyn_into()?;
        input.set_type("file");
        input.set_multiple(several);
        input.set_hidden(true);
        // Safari does not answer for an input outside the page.
        document.body().ok_or("no body")?.append_child(&input)?;
        let mut listening = Ok(());
        let answered = Promise::new(&mut |resolve, _| {
            listening = ["change", "cancel"]
                .iter()
                .try_for_each(|event| input.add_event_listener_with_callback(event, &resolve));
        });
        listening?;
        input.click();
        Ok((input, answered))
    }

    fn document() -> Result<Document, JsValue> {
        web_sys::window()
            .and_then(|window| window.document())
            .ok_or_else(|| "no document".into())
    }

    async fn read_in(file: &File) -> Held {
        // A whole number below 2^53.
        let len = file.size() as u64;
        let bytes = if len > MAX_BYTES {
            Err(ErrorKind::FileTooLarge)
        } else {
            match JsFuture::from(file.array_buffer()).await {
                Ok(buffer) => Ok(Uint8Array::new(&buffer).to_vec()),
                // A folder is only told from a file by this.
                Err(_) => Err(ErrorKind::PermissionDenied),
            }
        };
        Held { len, bytes }
    }

    fn with<T>(path: &Path, read: impl FnOnce(&mut Held) -> T) -> io::Result<T> {
        FILES.with_borrow_mut(|files| {
            files
                .get_mut(path)
                .map(read)
                .ok_or_else(|| ErrorKind::NotFound.into())
        })
    }

    pub fn metadata(path: &Path) -> io::Result<ChosenFile> {
        with(path, |held| ChosenFile {
            len: held.len,
            is_file: true,
        })
    }

    pub fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        Ok(with(path.as_ref(), |held| held.bytes.clone())??)
    }

    pub fn open(path: &Path) -> io::Result<io::Cursor<Vec<u8>>> {
        read(path).map(io::Cursor::new)
    }

    /// The contents, which are not kept here any longer.
    pub fn take(path: &Path) -> io::Result<Vec<u8>> {
        let taken = |held: &mut Held| std::mem::replace(&mut held.bytes, Err(ErrorKind::NotFound));
        Ok(with(path, taken)??)
    }

    /// Downloads `contents` under the name of `path`.
    pub fn write(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        download(&name, contents.as_ref()).map_err(|error| io::Error::other(format!("{error:?}")))
    }

    fn download(name: &str, contents: &[u8]) -> Result<(), JsValue> {
        let blob = Blob::new_with_u8_array_sequence(&Array::of1(&Uint8Array::from(contents)))?;
        let url = Url::create_object_url_with_blob(&blob)?;
        let link: HtmlAnchorElement = document()?.create_element("a")?.dyn_into()?;
        link.set_href(&url);
        link.set_download(name);
        link.click();
        // The click has started the download, which keeps the contents.
        Url::revoke_object_url(&url)
    }
}

#[cfg(target_family = "wasm")]
pub mod background {
    use std::{io, path::Path};
    use web_sys::{js_sys::Uint8Array, wasm_bindgen::prelude::*};
    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name=diddyKeepBackground,catch)]
        fn keep_file(path: &str, bytes: &[u8]) -> Result<web_sys::js_sys::Promise, JsValue>;
        #[wasm_bindgen(js_name=diddyReadBackground,catch)]
        async fn read_file(path: &str) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(js_name=diddyForgetBackground)]
        pub fn forget();
    }
    pub async fn keep(path: &Path, stamp: u128) -> io::Result<String> {
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let key = format!("browser-{stamp}-{}", name.to_string_lossy());
        let bytes = super::take(path)?;
        let failed = |_| io::Error::other("Cannot save the background in browser storage");
        let saved = keep_file(&key, &bytes).map_err(failed)?;
        wasm_bindgen_futures::JsFuture::from(saved)
            .await
            .map_err(failed)?;
        Ok(key)
    }
    pub async fn read(path: &str) -> io::Result<Vec<u8>> {
        let data = read_file(path)
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::NotFound))?;
        Ok(Uint8Array::new(&data).to_vec())
    }
}
