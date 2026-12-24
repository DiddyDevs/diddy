//! Language files of this device (#82): "Translate Diddy" in Settings →
//! Appearance exports a template and loads translated files, which are kept in
//! `languages/<code>.json` of the profile root for every account. The
//! catalogue, the file format and the language on screen are `diddy_i18n`'s.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use diddy_i18n::file::{self, LocaleFile, MAX_FILE_BYTES};
use diddy_i18n::{ENGLISH, Language};
use tracing::warn;

use crate::service::{Core, CoreFuture};

/// How many problems of a rejected file are named.
const PROBLEMS_SHOWN: usize = 5;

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

/// Loads the language files kept in `dir` into the catalogue. Broken ones are
/// skipped with a warning. Call once at start, before the language is picked.
pub fn load_stored(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let loaded = std::fs::read_to_string(&path)
            .map_err(anyhow::Error::from)
            .and_then(|text| read_file(&text, &file_name(&path)));
        match loaded {
            Ok(file) => diddy_i18n::add_language(file),
            Err(err) => warn!(path = %path.display(), "skipping a language file: {err:#}"),
        }
    }
}

impl Core {
    /// Loads the language files this device keeps, see [`load_stored`].
    pub fn load_language_files(&self) {
        load_stored(&self.languages_dir());
    }

    /// Writes a template with every interface text for translators (#82): the
    /// language on screen, its missing texts in English.
    pub fn export_translation_template(&self, path: PathBuf) -> CoreFuture<()> {
        let text = template(&diddy_i18n::active_language());
        self.run(async move {
            crate::tasks::fs::write(&path, text)
                .await
                .with_context(|| format!("Could not save {}", path.display()))
        })
    }

    /// Loads a translated language file, keeps a copy for the next start and
    /// returns the language (#82). The caller picks it.
    pub fn load_language_file(&self, path: PathBuf) -> CoreFuture<Language> {
        let dir = self.languages_dir();
        self.run(async move {
            let name = file_name(&path);
            let size = crate::tasks::fs::metadata(&path)
                .await
                .with_context(|| format!("Could not open {name}"))?
                .len();
            if size > MAX_FILE_BYTES {
                bail!("{name} is too big for a language file (at most 2 MB).");
            }
            let text = crate::tasks::fs::read_to_string(&path)
                .await
                .with_context(|| format!("Could not read {name}"))?;
            let file = read_file(&text, &name)?;
            let code = file.meta.code.clone();
            crate::tasks::fs::create_dir_all(&dir).await?;
            crate::tasks::fs::write(stored_path(&dir, &code), file::write(&file))
                .await
                .context("Could not keep a copy of the language file")?;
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
            match crate::tasks::fs::remove_file(&path).await {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err).context("Could not remove the language file"),
            }
            diddy_i18n::remove_language(&code);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn stored_files_are_loaded_and_broken_ones_skipped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("tlh.json"),
            GERMAN.replace("\"de\"", "\"tlh\""),
        )
        .unwrap();
        std::fs::write(dir.path().join("broken.json"), "{").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "x").unwrap();
        load_stored(dir.path());
        assert!(
            diddy_i18n::languages()
                .iter()
                .any(|l| l.code == "tlh" && l.own_file)
        );
        assert!(diddy_i18n::remove_language("tlh"));
    }
}
