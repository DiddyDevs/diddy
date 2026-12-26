//! Language files of this device (#82): "Translate Diddy" in Settings →
//! Appearance exports a template and loads translated files, which are kept in
//! `languages/<code>.json` of the profile root for every account. Those that
//! cannot be used any more are listed there with the reason (#893). The
//! catalogue, the file format and the language on screen are `diddy_i18n`'s.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::{Context as _, Result, anyhow, bail};
use diddy_i18n::file::{self, LocaleFile, MAX_FILE_BYTES};
use diddy_i18n::{ENGLISH, Language};
use tracing::warn;

use crate::service::{Core, CoreFuture};

/// How many problems of a rejected file are named.
const PROBLEMS_SHOWN: usize = 5;

/// A stored language file that cannot be used. It stays where it is until the
/// user removes it or loads a good file for the language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrokenFile {
    /// Its name in the languages directory, which is what removing goes by.
    pub file: OsString,
    /// The language's name where the file still says it, else the file's.
    pub title: String,
    pub reason: String,
}

/// The stored files that could not be used at start and are still there; the
/// others are in `diddy_i18n`.
static BROKEN: Mutex<Vec<BrokenFile>> = Mutex::new(Vec::new());
/// Held while a stored file is written or removed: a click on "Remove" must not
/// delete the good file that took the place of the broken one just before.
static CHANGING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn broken() -> MutexGuard<'static, Vec<BrokenFile>> {
    BROKEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The stored language files that cannot be used, by file name.
pub fn broken_files() -> Vec<BrokenFile> {
    broken().clone()
}

/// The template for the language `code`: every text, translated where that
/// language has it. English's template names English; the translator puts
/// their language in `_meta`.
pub fn template(code: &str) -> String {
    let translation = (code != ENGLISH)
        .then(|| diddy_i18n::language_file(code))
        .flatten();
    let meta = translation.as_ref().map_or_else(
        || diddy_i18n::source().meta.clone(),
        |file| file.meta.clone(),
    );
    file::write(&file::template(
        &meta,
        translation.as_ref(),
        diddy_i18n::source(),
    ))
}

/// Reads and checks a language file someone picked; `name` is its file name
/// for messages.
pub fn read_file(text: &str, name: &str) -> Result<LocaleFile> {
    let file = file::load(text, diddy_i18n::source()).map_err(|problems| {
        anyhow!(
            "{name} is not a usable language file:\n{}",
            file::describe(&problems, PROBLEMS_SHOWN)
        )
    })?;
    if file.meta.code == ENGLISH {
        bail!(
            "{name} is English, which is built in. Put the code of your language in \
             \"_meta\" → \"code\", like \"de\" or \"pt-BR\"."
        );
    }
    Ok(file)
}

fn stored_path(dir: &Path, code: &str) -> PathBuf {
    dir.join(format!("{code}.json"))
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn too_big(name: &str) -> anyhow::Error {
    anyhow!("{name} is too big for a language file (at most 2 MB).")
}

/// Whether two paths in the languages directory are one file. Where the system
/// ignores the case of names, `pt-br` was written over `pt-BR.json`, which kept
/// its name.
fn same_file(a: &Path, b: &Path) -> bool {
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    a == b
        || (a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
            && real(a).is_some_and(|a| Some(a) == real(b)))
}

#[cfg(target_family = "wasm")]
fn read_text(path: &Path, name: &str) -> Result<String> {
    let text = crate::browser_storage::read_to_string(path)?;
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err(too_big(name));
    }
    Ok(text)
}

#[cfg(not(target_family = "wasm"))]
fn read_text(path: &Path, name: &str) -> Result<String> {
    let unreadable = || format!("Could not read {name}");
    let metadata = std::fs::metadata(path).with_context(unreadable)?;
    // Reading a pipe would hold up the start.
    if !metadata.is_file() {
        bail!("{name} is not a file.");
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(too_big(name));
    }
    std::fs::read_to_string(path).with_context(unreadable)
}

/// Reads the stored file at `path`, checked as strictly as when it was loaded.
/// It has to be named after its language: a second file of that language could
/// win over `<code>.json`, and would come back after that was removed.
fn read_stored(path: &Path) -> Result<LocaleFile, BrokenFile> {
    let name = file_name(path);
    let mut text = String::new();
    let file = read_text(path, &name).and_then(|read| {
        text = read;
        let file = read_file(&text, &name)?;
        let code = &file.meta.code;
        if !same_file(path, &path.with_file_name(format!("{code}.json"))) {
            bail!("{name} is for the language \"{code}\", so it has to be named {code}.json.");
        }
        Ok(file)
    });
    file.map_err(|err| BrokenFile {
        file: path.file_name().unwrap_or_default().to_owned(),
        title: file::name_in(&text).unwrap_or(name),
        reason: format!("{err:#}"),
    })
}

/// Loads the language files kept in `dir` into the catalogue and returns the
/// broken ones, by file name. Call once at start, before the language is
/// picked.
pub fn load_stored(dir: &Path) -> Vec<BrokenFile> {
    #[cfg(target_family = "wasm")]
    let paths = crate::browser_storage::files(dir).unwrap_or_default();
    #[cfg(not(target_family = "wasm"))]
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            // No file was ever loaded.
            if !matches!(err.kind(), ErrorKind::NotFound | ErrorKind::Unsupported) {
                warn!(path = %dir.display(), "could not read the language files: {err}");
            }
            return Vec::new();
        }
    };
    let mut broken = Vec::new();
    #[cfg(not(target_family = "wasm"))]
    let paths = entries
        .flatten()
        .filter(|entry| !entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path());
    for path in paths {
        // Hidden files are those of the system or an editor (`._de.json`).
        if path.extension().is_none_or(|ext| ext != "json") || file_name(&path).starts_with('.') {
            continue;
        }
        match read_stored(&path) {
            Ok(file) => diddy_i18n::add_language(file),
            Err(file) => {
                warn!(path = %path.display(), "broken language file: {}", file.reason);
                broken.push(file);
            }
        }
    }
    broken.sort_by(|a, b| a.file.cmp(&b.file));
    broken
}

async fn remove_stored(path: &Path) -> Result<()> {
    match crate::tasks::fs::remove_file(path).await {
        Err(err) if err.kind() != ErrorKind::NotFound => {
            Err(err).context("Could not remove the language file")
        }
        _ => Ok(()),
    }
}

impl Core {
    /// Loads the language files this device keeps, see [`load_stored`].
    pub fn load_language_files(&self) {
        *broken() = load_stored(&self.languages_dir());
    }

    /// Writes a template with every interface text for translators (#82): the
    /// language on screen, its missing texts in English.
    pub fn export_translation_template(&self, path: PathBuf) -> CoreFuture<()> {
        let text = template(&diddy_i18n::active_language());
        self.run(async move {
            let failed = format!("Could not save {}", path.display());
            crate::tasks::task::spawn_blocking(move || crate::chosen_files::write(&path, text))
                .await
                .map_err(crate::tasks::error)?
                .context(failed)
        })
    }

    /// Loads a translated language file, keeps a copy for the next start and
    /// returns the language (#82). The caller picks it.
    pub fn load_language_file(&self, path: PathBuf) -> CoreFuture<Language> {
        let dir = self.languages_dir();
        self.run(async move {
            let name = file_name(&path);
            #[cfg(target_family = "wasm")]
            let text = {
                let data = crate::chosen_files::take(&path)?;
                if data.len() as u64 > MAX_FILE_BYTES {
                    return Err(too_big(&name));
                }
                String::from_utf8(data)?
            };
            #[cfg(not(target_family = "wasm"))]
            let text = {
                let size = crate::tasks::fs::metadata(&path)
                    .await
                    .with_context(|| format!("Could not open {name}"))?
                    .len();
                if size > MAX_FILE_BYTES {
                    return Err(too_big(&name));
                }
                crate::tasks::fs::read_to_string(&path)
                    .await
                    .with_context(|| format!("Could not read {name}"))?
            };
            let file = read_file(&text, &name)?;
            let code = file.meta.code.clone();
            // The copy is indented, so it can be bigger than the file.
            let copy = file::write(&file);
            if copy.len() as u64 > MAX_FILE_BYTES {
                return Err(too_big(&name));
            }
            let stored = stored_path(&dir, &code);
            let _changing = CHANGING.lock().await;
            crate::tasks::fs::create_dir_all(&dir).await?;
            crate::tasks::fs::write(&stored, copy)
                .await
                .context("Could not keep a copy of the language file")?;
            broken().retain(|broken| !same_file(&dir.join(&broken.file), &stored));
            diddy_i18n::add_language(file);
            diddy_i18n::languages()
                .into_iter()
                .find(|language| language.code == code)
                .context("the language file was not added")
        })
    }

    /// Removes the language file this device loaded for `code`; a language
    /// that ships with Diddy stays.
    pub fn remove_language_file(&self, code: String) -> CoreFuture<()> {
        let path = stored_path(&self.languages_dir(), &code);
        self.run(async move {
            let _changing = CHANGING.lock().await;
            remove_stored(&path).await?;
            diddy_i18n::remove_language(&code);
            Ok(())
        })
    }

    /// Removes a file of [`broken_files`]. Once a good file has taken its
    /// place it is not listed any more, and stays.
    pub fn remove_broken_language_file(&self, file: OsString) -> CoreFuture<()> {
        let path = self.languages_dir().join(&file);
        self.run(async move {
            let _changing = CHANGING.lock().await;
            if broken().iter().any(|broken| broken.file == file) {
                remove_stored(&path).await?;
                broken().retain(|broken| broken.file != file);
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppPaths;

    /// Core commands run on the core's own runtime; `remove_stored` needs one.
    fn block_on<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Runtime::new().unwrap().block_on(future)
    }

    const GERMAN: &str = r#"{
        "_meta": {"code": "de", "name": "Deutsch", "englishName": "German", "authors": []},
        "texts": {"No such text": "Kein solcher Text"}
    }"#;

    #[test]
    fn the_english_template_lists_every_text() {
        let template = file::parse(&template(ENGLISH)).unwrap();
        assert_eq!(template.meta, diddy_i18n::source().meta);
        assert_eq!(template.entries, diddy_i18n::source().entries);
    }

    #[test]
    fn files_are_checked_and_stale_texts_dropped() {
        let file = read_file(GERMAN, "de.json").unwrap();
        assert_eq!(file.meta.code, "de");
        assert!(file.entries.is_empty());
        let err = read_file("{}", "x.json").unwrap_err().to_string();
        assert!(
            err.starts_with("x.json is not a usable language file:\n_meta"),
            "{err}"
        );
        let english = GERMAN.replace("\"de\"", "\"en\"");
        assert!(
            read_file(&english, "en.json")
                .unwrap_err()
                .to_string()
                .contains("built in")
        );
    }

    /// A good file for the language `code`, which no other test uses.
    fn language(code: &str) -> String {
        GERMAN.replace("\"de\"", &format!("\"{code}\""))
    }

    fn is_loaded(code: &str) -> bool {
        diddy_i18n::languages()
            .iter()
            .any(|language| language.code == code && language.own_file)
    }

    fn names(broken: &[BrokenFile]) -> Vec<&str> {
        broken.iter().filter_map(|b| b.file.to_str()).collect()
    }

    #[test]
    fn stored_files_are_loaded_and_broken_ones_returned() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("tlh.json"), language("tlh")).unwrap();
        std::fs::write(dir.path().join("broken.json"), "{").unwrap();
        // None of these is a language file.
        std::fs::write(dir.path().join("notes.txt"), "x").unwrap();
        std::fs::write(dir.path().join("._tlh.json"), "x").unwrap();
        std::fs::create_dir(dir.path().join("folder.json")).unwrap();
        assert_eq!(names(&load_stored(dir.path())), ["broken.json"]);
        assert!(is_loaded("tlh"));
        assert!(diddy_i18n::remove_language("tlh"));
        assert!(load_stored(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn a_broken_file_says_what_is_wrong_and_which_language_it_was() {
        let good = language("qaa");
        // As if the text had got a placeholder after the file was loaded.
        let outdated = good.replace("No such text", "Loaded {{name}}.");
        let big = format!("{good}{}", " ".repeat(MAX_FILE_BYTES as usize));
        for (name, contents, title, reason) in [
            ("qaa.json", b"\xff".as_slice(), "qaa.json", "Could not read"),
            ("qaa.json", big.as_bytes(), "qaa.json", "too big"),
            ("qaa.json", b"{", "qaa.json", "not valid JSON"),
            ("qaa.json", b"", "qaa.json", "not valid JSON"),
            ("qaa.json", b"{}", "qaa.json", "\"_meta\" is missing"),
            (
                "qaa.json",
                outdated.as_bytes(),
                "Deutsch",
                "The placeholder {{name}} is missing",
            ),
            ("en.json", language("en").as_bytes(), "Deutsch", "built in"),
            (
                "mine.json",
                good.as_bytes(),
                "Deutsch",
                "it has to be named qaa.json",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join(name), contents).unwrap();
            let broken = load_stored(dir.path());
            assert_eq!(names(&broken), [name], "{reason}");
            assert_eq!(broken[0].title, title, "{reason}");
            let said = &broken[0].reason;
            assert!(said.contains(name) && said.contains(reason), "{said}");
        }
        assert!(!is_loaded("qaa"));
    }

    #[test]
    fn only_the_file_named_after_the_language_is_loaded() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["qab.json", "qab (1).json", "a.json"] {
            std::fs::write(dir.path().join(name), language("qab")).unwrap();
        }
        assert_eq!(names(&load_stored(dir.path())), ["a.json", "qab (1).json"]);
        assert!(diddy_i18n::remove_language("qab"));
    }

    #[test]
    fn another_spelling_of_the_name_counts_where_the_system_ignores_case() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("qac-BR.json"), language("qac-br")).unwrap();
        let ignores_case = dir.path().join("qac-br.json").exists();
        assert_eq!(load_stored(dir.path()).is_empty(), ignores_case);
        assert_eq!(is_loaded("qac-br"), ignores_case);
        diddy_i18n::remove_language("qac-br");
    }

    // One test, as the list of broken files is the whole process's.
    #[test]
    fn a_broken_file_is_listed_until_it_is_replaced_or_removed() {
        let root = tempfile::tempdir().unwrap();
        let (core, _events) = Core::new(AppPaths::in_dir(root.path())).unwrap();
        let dir = core.languages_dir();
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["qad.json", "qae.json"] {
            std::fs::write(dir.join(name), "{").unwrap();
        }
        std::fs::write(dir.join("qaf.json"), language("qaf")).unwrap();
        let listed = || broken_files().into_iter().map(|b| b.file);
        core.load_language_files();
        assert!(listed().eq(["qad.json", "qae.json"]));

        // A file that is no better leaves everything as it was.
        let picked = root.path().join("my translation.json");
        std::fs::write(&picked, "{").unwrap();
        assert!(block_on(core.load_language_file(picked.clone())).is_err());
        assert!(listed().eq(["qad.json", "qae.json"]));

        std::fs::write(&picked, language("qad")).unwrap();
        let loaded = block_on(core.load_language_file(picked.clone())).unwrap();
        assert_eq!(loaded.code, "qad");
        assert!(listed().eq(["qae.json"]));
        // A click that comes too late does not remove the good file, and a
        // name that is not listed removes nothing.
        for late in ["qad.json", "qaf.json", "../my translation.json"] {
            block_on(core.remove_broken_language_file(late.into())).unwrap();
        }
        assert!(picked.is_file() && is_loaded("qad"));

        block_on(core.remove_broken_language_file("qae.json".into())).unwrap();
        assert!(listed().next().is_none());
        let mut left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["qad.json", "qaf.json"]);

        // The next start finds the good files and nothing broken.
        core.load_language_files();
        assert!(listed().next().is_none());
        for code in ["qad", "qaf"] {
            block_on(core.remove_language_file(code.into())).unwrap();
            assert!(!is_loaded(code));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_link_is_broken_and_only_the_link_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("qag.json");
        std::os::unix::fs::symlink(dir.path().join("gone.txt"), &link).unwrap();
        assert_eq!(names(&load_stored(dir.path())), ["qag.json"]);

        std::fs::write(dir.path().join("gone.txt"), "{").unwrap();
        assert_eq!(names(&load_stored(dir.path())), ["qag.json"]);
        block_on(remove_stored(&link)).unwrap();
        assert!(!link.is_symlink() && dir.path().join("gone.txt").is_file());
    }
}
