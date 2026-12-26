//! Plugins on disk: `<plugins dir>/<id>/plugin.json` and its `.wasm`, plus one
//! `state.json` that remembers which plugins are enabled and which permissions
//! the user granted.
//!
//! A plugin is exactly its manifest and its entry file. Installing copies just
//! those two, so a folder or archive cannot smuggle in symlinks, odd paths or
//! a few gigabytes of other files.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::manifest::{MANIFEST_FILE, MAX_MANIFEST_BYTES, Manifest, Permission, validate_id};
use crate::storage::{read_json, write_atomic};

/// A single wasm file larger than this is refused.
pub const MAX_WASM_BYTES: u64 = 32 * 1024 * 1024;

const STATE_FILE: &str = "state.json";
/// Per-plugin data (the key-value store) lives here and survives updates.
pub(crate) const DATA_DIR: &str = "data";

/// Where a candidate plugin was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Folder(PathBuf),
    Archive(PathBuf),
    #[cfg(target_family = "wasm")]
    Catalog,
}

/// A plugin that was read and validated but is not installed yet. The UI shows
/// its permissions and then asks to [`PluginStore::install`] it.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub manifest: Manifest,
    source: Source,
    /// Folder inside the archive that holds `plugin.json` ("" or "name/").
    archive_prefix: String,
    /// Set when a plugin with this id is already installed.
    pub replaces: Option<Manifest>,
}

impl Candidate {
    /// Permissions the installed version does not have yet. Empty for a new
    /// plugin, whose full list is shown instead.
    pub fn added_permissions(&self) -> Vec<Permission> {
        match &self.replaces {
            Some(old) => self
                .manifest
                .permissions
                .iter()
                .copied()
                .filter(|p| !old.permissions.contains(p))
                .collect(),
            None => Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct StateFile {
    #[serde(default)]
    plugins: BTreeMap<String, PluginState>,
    #[cfg(target_family = "wasm")]
    #[serde(default)]
    installed: BTreeMap<String, Manifest>,
}

/// What the user decided about one plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginState {
    pub enabled: bool,
    /// Permissions the user accepted at install time. A plugin only ever gets
    /// the intersection of this and what its manifest asks for.
    #[serde(deserialize_with = "known_permissions")]
    pub granted: Vec<Permission>,
    /// The user's values of the manifest's `settings`, by id, as they were set; read through
    /// `SettingSpec::value_of`, which falls back to the default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, serde_json::Value>,
}

/// The granted permissions this Diddy knows. One that was renamed or comes from a newer
/// version is dropped (not granted) instead of making the whole `state.json` unreadable,
/// which would forget every plugin's state.
fn known_permissions<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<Permission>, D::Error> {
    let names: Vec<serde_json::Value> = Deserialize::deserialize(deserializer)?;
    Ok(names
        .into_iter()
        .filter_map(|name| serde_json::from_value(name).ok())
        .collect())
}

#[derive(Clone, Debug)]
pub struct InstalledPlugin {
    pub manifest: Manifest,
    pub state: PluginState,
    /// Its folder: the code of an installed plugin and the data of any.
    pub dir: PathBuf,
    /// The component of a plugin that ships with Diddy; such a plugin has no
    /// code on disk and cannot be removed.
    pub builtin: Option<&'static [u8]>,
    /// Why it cannot run, for one that is installed but whose manifest cannot be used. It is
    /// listed with a [`Manifest::stand_in`], never enabled, and can be removed or updated.
    pub broken: Option<String>,
}

/// A plugin that ships with Diddy: always installed, granted what its
/// manifest asks for, on until the user switches it off.
#[derive(Clone, Debug)]
pub struct Builtin {
    pub manifest: Manifest,
    pub wasm: &'static [u8],
}

impl Builtin {
    pub fn new(manifest: &[u8], wasm: &'static [u8]) -> Result<Self> {
        let manifest = Manifest::parse(manifest).context("the manifest of a built-in plugin")?;
        Ok(Self { manifest, wasm })
    }
}

impl InstalledPlugin {
    /// What the plugin may actually do.
    pub fn effective_permissions(&self) -> Vec<Permission> {
        self.manifest
            .permissions
            .iter()
            .copied()
            .filter(|p| self.state.granted.contains(p))
            .collect()
    }

    /// It asks for permissions and nothing says that the user granted any: `state.json` was
    /// damaged, or the folder was put there by hand. It is off, and switching it on grants what
    /// its manifest lists; the caller shows that first, as for an install.
    pub fn needs_consent(&self) -> bool {
        self.builtin.is_none()
            && self.broken.is_none()
            && self.state.granted.is_empty()
            && !self.manifest.permissions.is_empty()
    }

    pub fn entry_path(&self) -> PathBuf {
        self.dir
            .join(self.manifest.entry.split('/').collect::<PathBuf>())
    }

    pub fn data_dir(&self) -> PathBuf {
        self.dir.join(DATA_DIR)
    }
}

/// The plugins folder, and the plugins that ship with Diddy.
#[derive(Clone, Debug)]
pub struct PluginStore {
    root: PathBuf,
    builtins: Vec<Builtin>,
}

/// The deployment owner reviews and lowers each component before serving
/// the image. Installation grants permissions to one specific manifest.
#[cfg(target_family = "wasm")]
pub fn catalog() -> Vec<Manifest> {
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name=diddyPluginCatalog)]
        fn available() -> String;
    }
    let entries: Vec<serde_json::Value> = serde_json::from_str(&available()).unwrap_or_default();
    entries
        .into_iter()
        .filter_map(|entry| Manifest::parse(entry.to_string().as_bytes()).ok())
        .filter(|m| !matches!(m.id.as_str(), "games" | "watch-together"))
        .collect()
}

impl PluginStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::with_builtins(root, Vec::new())
    }

    pub fn with_builtins(root: impl Into<PathBuf>, builtins: Vec<Builtin>) -> Self {
        Self {
            root: root.into(),
            builtins,
        }
    }

    fn is_builtin(&self, id: &str) -> bool {
        self.builtins.iter().any(|b| b.manifest.id == id)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn state_path(&self) -> PathBuf {
        self.root.join(STATE_FILE)
    }

    /// The saved state. An error means that the file is there and must not be
    /// replaced.
    fn load_state(&self) -> Result<StateFile> {
        Ok(read_json(&self.state_path())
            .context("could not read the plugin state")?
            .unwrap_or_default())
    }

    /// Why nothing is known about the plugins and nothing about them can be changed.
    pub fn state_problem(&self) -> Option<String> {
        self.load_state().err().map(|err| format!("{err:#}"))
    }

    fn save_state(&self, state: &StateFile) -> Result<()> {
        write_atomic(&self.state_path(), &serde_json::to_vec_pretty(state)?)
            .context("could not save the plugin state")
    }

    /// All installed plugins, sorted by id. A folder named like a plugin id that has a
    /// `plugin.json` of any kind is one: if that cannot be used, it is listed as broken under
    /// the folder's name, which is what updating and removing go by. Other folders are not
    /// plugins (those with only data, or the staging folders of an install).
    pub fn list(&self) -> Vec<InstalledPlugin> {
        let state = self.load_state().unwrap_or_else(|err| {
            tracing::warn!("{err:#}");
            StateFile::default()
        });
        // No folder yet: nothing installed, but the built-in plugins are there.
        let entries = fs::read_dir(&self.root).into_iter().flatten();
        let mut plugins: Vec<InstalledPlugin> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|entry| {
                let dir = entry.path();
                let id = entry.file_name().to_string_lossy().into_owned();
                // A built-in one's data folder, or a plugin of the same id from before it
                // shipped with Diddy: the built-in one wins.
                if self.is_builtin(&id) {
                    return None;
                }
                // Not followed: a link, even a dangling one, is listed as broken.
                if let Err(err) = validate_id(&id)
                    .map_err(anyhow::Error::from)
                    .and_then(|()| {
                        fs::symlink_metadata(dir.join(MANIFEST_FILE))?;
                        Ok(())
                    })
                {
                    tracing::warn!(folder = %id, "ignoring plugin folder: {err:#}");
                    return None;
                }
                let (manifest, broken) = read_installed_manifest(&dir, &id);
                let mut plugin = InstalledPlugin {
                    manifest,
                    state: state.plugins.get(&id).cloned().unwrap_or(PluginState {
                        enabled: false,
                        granted: Vec::new(),
                        settings: BTreeMap::new(),
                    }),
                    dir,
                    builtin: None,
                    broken,
                };
                // Only as listed: the saved choice stays, for an update that fixes it.
                if plugin.broken.is_some() || plugin.needs_consent() {
                    plugin.state.enabled = false;
                }
                Some(plugin)
            })
            .collect();
        #[cfg(target_family = "wasm")]
        {
            let catalog = catalog();
            for (id, manifest) in &state.installed {
                if manifest.id != *id || manifest.validate().is_err() || self.is_builtin(id) {
                    continue;
                }
                let Some(mut saved) = state.plugins.get(id).cloned() else {
                    continue;
                };
                let broken = (!catalog.contains(manifest)).then(|| "This plugin changed or is no longer available. Review it before installing again.".to_owned());
                if broken.is_some()
                    || !manifest
                        .permissions
                        .iter()
                        .all(|p| saved.granted.contains(p))
                {
                    saved.enabled = false;
                }
                plugins.push(InstalledPlugin {
                    manifest: manifest.clone(),
                    state: saved,
                    dir: self.root.join(id),
                    builtin: None,
                    broken,
                });
            }
        }
        plugins.extend(self.builtins.iter().map(|builtin| {
            let saved = state.plugins.get(&builtin.manifest.id);
            InstalledPlugin {
                state: PluginState {
                    enabled: saved.is_none_or(|s| s.enabled),
                    granted: builtin.manifest.permissions.clone(),
                    settings: saved.map(|s| s.settings.clone()).unwrap_or_default(),
                },
                dir: self.root.join(&builtin.manifest.id),
                builtin: Some(builtin.wasm),
                broken: None,
                manifest: builtin.manifest.clone(),
            }
        }));
        plugins.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        plugins
    }

    pub fn get(&self, id: &str) -> Option<InstalledPlugin> {
        self.list().into_iter().find(|p| p.manifest.id == id)
    }

    #[cfg(target_family = "wasm")]
    pub fn from_catalog(&self, id: &str) -> Result<Candidate> {
        let manifest = catalog()
            .into_iter()
            .find(|m| m.id == id)
            .context("Plugin unavailable")?;
        Ok(Candidate {
            manifest,
            source: Source::Catalog,
            archive_prefix: String::new(),
            replaces: self.get(id).map(|p| p.manifest),
        })
    }

    /// Reads and validates a plugin from a folder or a `.zip` without
    /// installing anything.
    pub fn inspect(&self, path: &Path) -> Result<Candidate> {
        let meta = fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
        let mut candidate = if meta.is_dir() {
            inspect_folder(path)?
        } else {
            inspect_archive(path)?
        };
        if self.is_builtin(&candidate.manifest.id) {
            bail!(
                "{} ships with Diddy and cannot be replaced",
                candidate.manifest.name
            );
        }
        candidate.replaces = self.get(&candidate.manifest.id).map(|p| p.manifest);
        Ok(candidate)
    }

    /// Installs a candidate and grants it the permissions its manifest lists;
    /// the caller shows them to the user first. A new plugin starts enabled.
    /// Updating keeps the plugin's data and its enabled state.
    pub fn install(&self, candidate: &Candidate) -> Result<InstalledPlugin> {
        let manifest = &candidate.manifest;
        validate_id(&manifest.id)?;
        if self.is_builtin(&manifest.id) {
            bail!("{} ships with Diddy and cannot be replaced", manifest.name);
        }
        #[cfg(target_family = "wasm")]
        if candidate.source == Source::Catalog {
            anyhow::ensure!(catalog().contains(manifest), "Plugin changed");
            let mut state = self.load_state()?;
            let previous = state.plugins.get(&manifest.id);
            let accepted = PluginState {
                enabled: previous.is_none_or(|s| s.enabled),
                granted: manifest.permissions.clone(),
                settings: previous.map(|s| s.settings.clone()).unwrap_or_default(),
            };
            state
                .installed
                .insert(manifest.id.clone(), manifest.clone());
            state.plugins.insert(manifest.id.clone(), accepted);
            self.save_state(&state)?;
            return self.get(&manifest.id).context("Installation failed");
        }
        fs::create_dir_all(&self.root)?;
        // Before anything is moved: without the state there is no install.
        let mut state = self.load_state()?;

        let staging = tempdir_in(&self.root)?;
        let result = (|| -> Result<()> {
            let manifest_bytes = serde_json::to_vec_pretty(manifest)?;
            let wasm = read_candidate_wasm(candidate)?;
            fs::write(staging.join(MANIFEST_FILE), manifest_bytes)?;
            let entry = staging.join(manifest.entry.split('/').collect::<PathBuf>());
            if let Some(parent) = entry.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(entry, wasm)?;
            Ok(())
        })();
        if let Err(err) = result {
            let _ = fs::remove_dir_all(&staging);
            return Err(err);
        }

        let previous = state.plugins.get(&manifest.id);
        // An update keeps what the user set.
        let plugin_state = PluginState {
            enabled: previous.is_none_or(|s| s.enabled),
            granted: manifest.permissions.clone(),
            settings: previous.map(|s| s.settings.clone()).unwrap_or_default(),
        };
        state
            .plugins
            .insert(manifest.id.clone(), plugin_state.clone());
        let target = self.root.join(&manifest.id);
        let placed = put_in_place(&self.root, &staging, &target, || self.save_state(&state));
        let _ = fs::remove_dir_all(&staging);
        placed?;
        Ok(InstalledPlugin {
            manifest: manifest.clone(),
            state: plugin_state,
            dir: target,
            builtin: None,
            broken: None,
        })
    }

    /// Switching a plugin on that [needs consent](InstalledPlugin::needs_consent) gives it.
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        let plugin = self
            .get(id)
            .with_context(|| format!("plugin {id} is not installed"))?;
        if enabled && let Some(problem) = &plugin.broken {
            bail!("{problem}");
        }
        let mut state = self.load_state()?;
        let entry = state
            .plugins
            .entry(id.to_owned())
            .or_insert_with(|| PluginState {
                enabled,
                granted: plugin.state.granted.clone(),
                settings: BTreeMap::new(),
            });
        entry.enabled = enabled;
        if enabled && plugin.needs_consent() {
            entry.granted = plugin.manifest.permissions;
        }
        self.save_state(&state)
    }

    /// Stores the user's value of the plugin's setting `key` (checked by the caller against
    /// the manifest).
    pub fn set_setting(&self, id: &str, key: &str, value: serde_json::Value) -> Result<()> {
        let plugin = self
            .get(id)
            .with_context(|| format!("plugin {id} is not installed"))?;
        // A broken one declares no settings, and its listed state is not the saved one.
        if let Some(problem) = &plugin.broken {
            bail!("{problem}");
        }
        let mut state = self.load_state()?;
        let entry = state
            .plugins
            .entry(id.to_owned())
            .or_insert_with(|| plugin.state.clone());
        entry.settings.insert(key.to_owned(), value);
        self.save_state(&state)
    }

    /// Removes the plugin, its state and its data.
    pub fn uninstall(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        if self.is_builtin(id) {
            bail!("this plugin ships with Diddy; switch it off instead");
        }
        let mut state = self.load_state()?;
        let dir = self.root.join(id);
        if dir.exists() {
            fs::remove_dir_all(&dir).context("could not remove the plugin folder")?;
        }
        #[cfg(target_family = "wasm")]
        {
            state.installed.remove(id);
            crate::storage::remove(&dir.join(DATA_DIR).join("storage.json"))?;
        }
        if state.plugins.remove(id).is_some() {
            self.save_state(&state)?;
        }
        Ok(())
    }
}

/// Moves the new version from `staging` to `target` and gives it the data of
/// the one that is there. `finish` is the last step. If any step fails, the
/// installed version is back with its data: the user keeps what worked.
fn put_in_place(
    root: &Path,
    staging: &Path,
    target: &Path,
    finish: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let aside = tempdir_in(root)?;
    let old = aside.join("old");
    let updating = target.exists();
    if updating && let Err(err) = fs::rename(target, &old) {
        let _ = fs::remove_dir(&aside);
        return Err(err).context("could not move the old version out of the way");
    }
    let (old_data, new_data) = (old.join(DATA_DIR), staging.join(DATA_DIR));
    // The new version may bring a `data` folder of its own: only what was moved goes back.
    let mut moved = false;
    let placed = (|| {
        if old_data.is_dir() {
            fs::rename(&old_data, &new_data).context("could not keep the plugin's data")?;
            moved = true;
        }
        fs::rename(staging, target).context("could not move the plugin into place")?;
        finish()
    })();
    if placed.is_err() {
        if moved {
            let data = if new_data.is_dir() {
                new_data
            } else {
                target.join(DATA_DIR)
            };
            fs::rename(data, &old_data).context("could not give back the plugin's data")?;
        }
        if target.exists() {
            fs::remove_dir_all(target).context("could not remove the new version")?;
        }
        if updating {
            fs::rename(&old, target).context("could not put the old version back")?;
        }
    }
    // Only after an update there is something in it: the old version.
    let _ = fs::remove_dir_all(&aside);
    placed
}

fn tempdir_in(root: &Path) -> Result<PathBuf> {
    /// Another install of this process may still use the folder before.
    static NEXT: AtomicU32 = AtomicU32::new(0);
    // A leading dot keeps staging folders out of `list` (not valid plugin ids).
    for _ in 0..100 {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!(".staging-{}-{number}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                // Left over from a crashed install.
                let _ = fs::remove_dir_all(&path);
            }
            Err(err) => return Err(err.into()),
        }
    }
    bail!("could not create a staging folder")
}

/// The manifest of the plugin installed as `id`, checked as strictly as at install, or a
/// stand-in for it and why.
fn read_installed_manifest(dir: &Path, id: &str) -> (Manifest, Option<String>) {
    let mut bytes = Vec::new();
    let parsed = read_limited(&dir.join(MANIFEST_FILE), MAX_MANIFEST_BYTES).and_then(|read| {
        bytes = read;
        let manifest = Manifest::parse(&bytes)?;
        if manifest.id != id {
            bail!(
                "the folder is named {id} but the plugin id is {}",
                manifest.id
            );
        }
        Ok(manifest)
    });
    match parsed {
        Ok(manifest) => (manifest, None),
        Err(err) => {
            tracing::warn!(plugin = %id, "broken plugin: {err:#}");
            (Manifest::stand_in(id, &bytes), Some(format!("{err:#}")))
        }
    }
}

/// Reads a regular file (not a symlink) of at most `limit` bytes.
fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta =
        fs::symlink_metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    if !meta.is_file() {
        bail!("{} is not a regular file", path.display());
    }
    if meta.len() > limit {
        bail!("{} is larger than {limit} bytes", path.display());
    }
    Ok(fs::read(path)?)
}

fn inspect_folder(dir: &Path) -> Result<Candidate> {
    let manifest = Manifest::parse(&read_limited(&dir.join(MANIFEST_FILE), MAX_MANIFEST_BYTES)?)?;
    let entry = dir.join(manifest.entry.split('/').collect::<PathBuf>());
    let meta = fs::symlink_metadata(&entry)
        .with_context(|| format!("the entry file {} is missing", manifest.entry))?;
    if !meta.is_file() {
        bail!("the entry {} is not a regular file", manifest.entry);
    }
    if meta.len() > MAX_WASM_BYTES {
        bail!("the entry file is larger than {MAX_WASM_BYTES} bytes");
    }
    Ok(Candidate {
        manifest,
        source: Source::Folder(dir.to_path_buf()),
        archive_prefix: String::new(),
        replaces: None,
    })
}

/// Finds `plugin.json` at the archive root or inside the single top-level
/// folder most zip tools create, returning the folder prefix.
fn find_manifest_in_archive(names: &[String]) -> Option<String> {
    if names.iter().any(|n| n == MANIFEST_FILE) {
        return Some(String::new());
    }
    let mut found = None;
    for name in names {
        if let Some(prefix) = name.strip_suffix(MANIFEST_FILE)
            && prefix.ends_with('/')
            && prefix.matches('/').count() == 1
        {
            if found.is_some() {
                // Two plugins in one archive: ambiguous.
                return None;
            }
            found = Some(prefix.to_owned());
        }
    }
    found
}

fn inspect_archive(path: &Path) -> Result<Candidate> {
    let file = fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut archive = zip::ZipArchive::new(file).context("not a valid zip archive")?;
    let names: Vec<String> = archive
        .file_names()
        .filter_map(Result::ok)
        .map(|name| name.into_owned())
        .collect();
    let prefix = find_manifest_in_archive(&names)
        .with_context(|| format!("the archive has no single {MANIFEST_FILE}"))?;
    let manifest_bytes = read_archive_entry(
        &mut archive,
        &format!("{prefix}{MANIFEST_FILE}"),
        MAX_MANIFEST_BYTES,
    )?;
    let manifest = Manifest::parse(&manifest_bytes)?;
    let entry_name = format!("{prefix}{}", manifest.entry);
    let entry = archive
        .by_name(&entry_name)
        .with_context(|| format!("the entry file {} is missing", manifest.entry))?;
    if !entry.is_file() {
        bail!("the entry {} is not a regular file", manifest.entry);
    }
    if entry.size() > MAX_WASM_BYTES {
        bail!("the entry file is larger than {MAX_WASM_BYTES} bytes");
    }
    Ok(Candidate {
        manifest,
        source: Source::Archive(path.to_path_buf()),
        archive_prefix: prefix,
        replaces: None,
    })
}

/// Reads one named archive entry, trusting the real decompressed length
/// instead of the size the archive claims.
fn read_archive_entry(
    archive: &mut zip::ZipArchive<fs::File>,
    name: &str,
    limit: u64,
) -> Result<Vec<u8>> {
    let entry = archive
        .by_name(name)
        .with_context(|| format!("{name} is missing from the archive"))?;
    if !entry.is_file() {
        bail!("{name} is not a regular file");
    }
    let mut bytes = Vec::new();
    entry.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        bail!("{name} is larger than {limit} bytes");
    }
    Ok(bytes)
}

fn read_candidate_wasm(candidate: &Candidate) -> Result<Vec<u8>> {
    let entry = &candidate.manifest.entry;
    match &candidate.source {
        #[cfg(target_family = "wasm")]
        Source::Catalog => bail!("Catalog components are loaded in the browser"),
        Source::Folder(dir) => read_limited(
            &dir.join(entry.split('/').collect::<PathBuf>()),
            MAX_WASM_BYTES,
        ),
        Source::Archive(path) => {
            let file = fs::File::open(path)?;
            let mut archive = zip::ZipArchive::new(file)?;
            read_archive_entry(
                &mut archive,
                &format!("{}{entry}", candidate.archive_prefix),
                MAX_WASM_BYTES,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    const WASM: &[u8] = b"\0asm\x01\0\0\0";

    fn manifest_json(id: &str, permissions: &str) -> String {
        format!(
            r#"{{"id":"{id}","name":"Test {id}","version":"1.0.0","author":"Ada","entry":"{id}.wasm","permissions":[{permissions}]}}"#
        )
    }

    fn write_folder(parent: &Path, id: &str, permissions: &str) -> PathBuf {
        let dir = parent.join(format!("src-{id}"));
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(dir.join(MANIFEST_FILE), manifest_json(id, permissions)).expect("manifest");
        fs::write(dir.join(format!("{id}.wasm")), WASM).expect("wasm");
        dir
    }

    #[test]
    fn a_state_file_that_cannot_be_used_is_not_lost() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("plugins");
        let builtin = Builtin::new(manifest_json("clock", "").as_bytes(), WASM).expect("builtin");
        let store = PluginStore::with_builtins(&root, vec![builtin]);
        fs::create_dir_all(&root).expect("mkdir");

        fs::write(root.join(STATE_FILE), "not json").expect("write");
        store.set_enabled("clock", false).expect("off");
        assert_eq!(
            fs::read_to_string(root.join("state.json.unreadable")).expect("copy"),
            "not json"
        );

        fs::remove_file(root.join(STATE_FILE)).expect("remove");
        fs::create_dir(root.join(STATE_FILE)).expect("directory");
        assert!(store.set_enabled("clock", false).is_err());
        assert_eq!(store.list().len(), 1);
        assert!(store.state_problem().is_some());
    }

    #[test]
    fn a_plugin_whose_permissions_were_lost_gets_them_back_when_switched_on() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("plugins");
        let store = PluginStore::new(&root);
        for (id, permissions) in [("hello", r#""storage""#), ("plain", "")] {
            let source = write_folder(tmp.path(), id, permissions);
            store
                .install(&store.inspect(&source).expect("inspect"))
                .expect("install");
        }
        let consent = || {
            let listed = store.list();
            listed.iter().map(|p| p.needs_consent()).collect::<Vec<_>>()
        };
        assert_eq!(consent(), [false, false]);
        // Switched off is not forgotten.
        store.set_enabled("hello", false).expect("off");
        assert_eq!(consent(), [false, false]);

        for lost in [
            "not json",
            // What switching it on left behind before it granted anything.
            r#"{"plugins":{"hello":{"enabled":true,"granted":[]}}}"#,
        ] {
            fs::write(root.join(STATE_FILE), lost).expect("write");
            assert_eq!(consent(), [true, false], "{lost}");
            assert!(!store.get("hello").expect("installed").state.enabled);

            // Neither of these is a consent.
            store
                .set_setting("hello", "on", serde_json::json!(true))
                .expect("set");
            store.set_enabled("hello", false).expect("off");
            assert_eq!(consent(), [true, false], "{lost}");

            store.set_enabled("hello", true).expect("on");
            let hello = store.get("hello").expect("installed");
            assert!(hello.state.enabled && !hello.needs_consent());
            assert_eq!(hello.effective_permissions(), [Permission::Storage]);
        }
        assert_eq!(store.state_problem(), None);
    }

    #[test]
    fn a_builtin_plugin_is_listed_on_switches_off_and_stays() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let builtin =
            Builtin::new(manifest_json("clock", r#""storage""#).as_bytes(), WASM).expect("builtin");
        let store = PluginStore::with_builtins(tmp.path().join("plugins"), vec![builtin]);
        let listed = store.list();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].state.enabled);
        assert_eq!(listed[0].effective_permissions(), [Permission::Storage]);
        assert_eq!(listed[0].builtin, Some(WASM));

        store.set_enabled("clock", false).expect("switch off");
        assert!(!store.list()[0].state.enabled);
        assert!(store.uninstall("clock").is_err());
        assert_eq!(store.list().len(), 1);

        // Nothing replaces it, and its data folder is no plugin.
        let src = write_folder(tmp.path(), "clock", "");
        assert!(store.inspect(&src).is_err());
        fs::create_dir_all(tmp.path().join("plugins/clock/data")).expect("data");
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn settings_are_kept_for_builtins_and_across_updates() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("plugins");
        let builtin = Builtin::new(manifest_json("clock", "").as_bytes(), WASM).expect("builtin");
        let store = PluginStore::with_builtins(&root, vec![builtin.clone()]);
        store
            .set_setting("clock", "volume", serde_json::json!(40))
            .expect("set");
        store.set_enabled("clock", false).expect("off");
        let reloaded = PluginStore::with_builtins(&root, vec![builtin]);
        let state = &reloaded.list()[0].state;
        assert!(!state.enabled);
        assert_eq!(state.settings["volume"], serde_json::json!(40));

        let source = write_folder(tmp.path(), "hello", "");
        store
            .install(&store.inspect(&source).expect("inspect"))
            .expect("install");
        store
            .set_setting("hello", "on", serde_json::json!(true))
            .expect("set");
        store
            .install(&store.inspect(&source).expect("inspect"))
            .expect("update");
        assert_eq!(
            store.get("hello").expect("installed").state.settings["on"],
            serde_json::json!(true)
        );
        assert!(
            store
                .set_setting("ghost", "on", serde_json::json!(true))
                .is_err()
        );
    }

    fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut writer = zip::ZipWriter::new(fs::File::create(path).expect("create zip"));
        for (name, bytes) in files {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .expect("start");
            writer.write_all(bytes).expect("write");
        }
        writer.finish().expect("finish");
    }

    #[test]
    fn install_from_folder_lists_and_grants_manifest_permissions() {
        let tmp = tempfile::tempdir().expect("tmp");
        let store = PluginStore::new(tmp.path().join("plugins"));
        let source = write_folder(tmp.path(), "hello", r#""commands","storage""#);

        let candidate = store.inspect(&source).expect("inspect");
        assert_eq!(candidate.manifest.id, "hello");
        assert!(candidate.replaces.is_none());
        let installed = store.install(&candidate).expect("install");
        assert!(installed.state.enabled);
        assert_eq!(
            installed.effective_permissions(),
            [Permission::Commands, Permission::Storage]
        );
        assert!(installed.entry_path().is_file());

        let listed = store.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].manifest.name, "Test hello");
    }

    #[test]
    fn install_from_zip_root_and_nested_folder() {
        let tmp = tempfile::tempdir().expect("tmp");
        let store = PluginStore::new(tmp.path().join("plugins"));

        let flat = tmp.path().join("flat.zip");
        write_zip(
            &flat,
            &[
                (MANIFEST_FILE, manifest_json("flat", "").as_bytes()),
                ("flat.wasm", WASM),
            ],
        );
        store
            .install(&store.inspect(&flat).expect("inspect"))
            .expect("install");

        let nested = tmp.path().join("nested.zip");
        write_zip(
            &nested,
            &[
                (
                    "nested-1.0/plugin.json",
                    manifest_json("nested", "").as_bytes(),
                ),
                ("nested-1.0/nested.wasm", WASM),
                ("nested-1.0/README.md", b"ignored"),
            ],
        );
        let installed = store
            .install(&store.inspect(&nested).expect("inspect"))
            .expect("install");

        let ids: Vec<_> = store.list().into_iter().map(|p| p.manifest.id).collect();
        assert_eq!(ids, ["flat", "nested"]);
        // Only the manifest and the entry are copied.
        let mut files: Vec<_> = fs::read_dir(&installed.dir)
            .expect("read_dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert_eq!(files, ["nested.wasm", "plugin.json"]);
    }

    #[test]
    fn archive_with_two_plugins_or_none_is_rejected() {
        let tmp = tempfile::tempdir().expect("tmp");
        let store = PluginStore::new(tmp.path().join("plugins"));
        let two = tmp.path().join("two.zip");
        write_zip(
            &two,
            &[
                ("a/plugin.json", manifest_json("a", "").as_bytes()),
                ("a/a.wasm", WASM),
                ("b/plugin.json", manifest_json("b", "").as_bytes()),
                ("b/b.wasm", WASM),
            ],
        );
        assert!(store.inspect(&two).is_err());
        let none = tmp.path().join("none.zip");
        write_zip(&none, &[("readme.txt", b"hi")]);
        assert!(store.inspect(&none).is_err());
        let not_zip = tmp.path().join("x.zip");
        fs::write(&not_zip, "nope").expect("write");
        assert!(store.inspect(&not_zip).is_err());
    }

    #[test]
    fn an_installed_plugin_with_another_plugins_call_events_is_listed_as_broken() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("plugins");
        let store = PluginStore::new(&root);
        for id in ["hello", "other"] {
            let source = write_folder(tmp.path(), id, r#""call""#);
            store
                .install(&store.inspect(&source).expect("inspect"))
                .expect("install");
        }
        // As a version before the rule installed it.
        let manifest = manifest_json("hello", r#""call""#).replace(
            r#""permissions""#,
            r#""call-events":["io.element.call.encryption_keys"],"permissions""#,
        );
        fs::write(root.join("hello").join(MANIFEST_FILE), manifest).expect("write");

        let listed = store.list();
        assert_eq!(listed.len(), 2);
        let broken = &listed[0];
        assert_eq!(broken.manifest.id, "hello");
        assert!(broken.manifest.call_events.is_empty());
        assert!(!broken.state.enabled);
        let problem = broken.broken.as_deref().expect("says why");
        assert!(problem.contains("app.diddy.plugin.hello"), "{problem}");
        assert!(listed[1].state.enabled && listed[1].broken.is_none());
        assert!(store.set_enabled("hello", true).is_err());

        // An update that fixes it brings it back as the user had it, and it can be removed.
        let fixed = write_folder(tmp.path(), "hello", r#""call""#);
        store
            .install(&store.inspect(&fixed).expect("inspect"))
            .expect("update");
        assert!(store.get("hello").expect("installed").state.enabled);
        store.uninstall("hello").expect("uninstall");
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn missing_entry_and_invalid_manifest_are_rejected() {
        let tmp = tempfile::tempdir().expect("tmp");
        let store = PluginStore::new(tmp.path().join("plugins"));
        let source = write_folder(tmp.path(), "hello", "");
        fs::remove_file(source.join("hello.wasm")).expect("rm");
        assert!(store.inspect(&source).is_err());

        let bad = tmp.path().join("bad");
        fs::create_dir_all(&bad).expect("mkdir");
        fs::write(bad.join(MANIFEST_FILE), r#"{"id":"../x"}"#).expect("write");
        assert!(store.inspect(&bad).is_err());
        assert!(store.inspect(&tmp.path().join("missing")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_entry_is_rejected() {
        let tmp = tempfile::tempdir().expect("tmp");
        let store = PluginStore::new(tmp.path().join("plugins"));
        let source = write_folder(tmp.path(), "hello", "");
        fs::remove_file(source.join("hello.wasm")).expect("rm");
        let outside = tmp.path().join("outside.wasm");
        fs::write(&outside, WASM).expect("write");
        std::os::unix::fs::symlink(&outside, source.join("hello.wasm")).expect("symlink");
        assert!(store.inspect(&source).is_err());
    }

    #[test]
    fn enable_disable_and_uninstall_persist() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("plugins");
        let store = PluginStore::new(&root);
        let source = write_folder(tmp.path(), "hello", r#""storage""#);
        store
            .install(&store.inspect(&source).expect("inspect"))
            .expect("install");

        store.set_enabled("hello", false).expect("disable");
        // A fresh store object reads the persisted state.
        let reloaded = PluginStore::new(&root);
        assert!(!reloaded.get("hello").expect("installed").state.enabled);
        reloaded.set_enabled("hello", true).expect("enable");
        assert!(
            PluginStore::new(&root)
                .get("hello")
                .expect("installed")
                .state
                .enabled
        );

        assert!(store.set_enabled("ghost", true).is_err());

        store.uninstall("hello").expect("uninstall");
        assert!(store.list().is_empty());
        assert!(!root.join("hello").exists());
        assert!(store.get("hello").is_none());
        // Idempotent.
        store.uninstall("hello").expect("uninstall again");
        assert!(store.uninstall("../escape").is_err());
    }

    #[test]
    fn update_keeps_data_and_enabled_state_and_reports_new_permissions() {
        let tmp = tempfile::tempdir().expect("tmp");
        let store = PluginStore::new(tmp.path().join("plugins"));
        let v1 = write_folder(tmp.path(), "hello", r#""storage""#);
        let installed = store
            .install(&store.inspect(&v1).expect("inspect"))
            .expect("install");
        fs::create_dir_all(installed.data_dir()).expect("data dir");
        fs::write(installed.data_dir().join("storage.json"), "{}").expect("data");
        store.set_enabled("hello", false).expect("disable");

        fs::write(
            v1.join(MANIFEST_FILE),
            manifest_json("hello", r#""storage","send-messages""#),
        )
        .expect("manifest v2");
        let candidate = store.inspect(&v1).expect("inspect v2");
        assert!(candidate.replaces.is_some());
        assert_eq!(candidate.added_permissions(), [Permission::SendMessages]);
        let updated = store.install(&candidate).expect("update");
        assert!(!updated.state.enabled, "an update does not re-enable");
        assert_eq!(updated.state.granted.len(), 2);
        assert!(updated.data_dir().join("storage.json").is_file());
    }

    /// Replaces the installed manifest of `id`, as a newer Diddy would see it.
    fn spoil(root: &Path, id: &str, manifest: &str) {
        fs::write(root.join(id).join(MANIFEST_FILE), manifest).expect("write");
    }

    /// Windows does not delete or move files that are open. The update deleted
    /// the old version and its data first and then found out.
    #[test]
    fn a_failed_update_leaves_the_old_version_and_its_data() {
        let root = tempfile::tempdir().expect("tempdir");
        let root = root.path();
        let target = root.join("poll");
        fs::create_dir_all(target.join(DATA_DIR)).expect("mkdir");
        fs::write(target.join("version"), "old").expect("version");
        fs::write(target.join(DATA_DIR).join("votes"), "12").expect("data");
        let new_version = || {
            let staging = tempdir_in(root).expect("staging");
            fs::write(staging.join("version"), "new").expect("version");
            staging
        };
        let read = |file: &str| fs::read_to_string(target.join(file)).expect(file);
        let votes = format!("{DATA_DIR}/votes");
        let left_behind = || fs::read_dir(root).expect("root").count() - 1;

        // The last step fails.
        let staging = new_version();
        put_in_place(root, &staging, &target, || bail!("disk full")).expect_err("the save failed");
        assert_eq!((read("version"), read(&votes)), ("old".into(), "12".into()));
        assert_eq!(left_behind(), 0);

        // The new version cannot be moved.
        let missing = root.join("missing");
        put_in_place(root, &missing, &target, || Ok(())).expect_err("nothing to move");
        assert_eq!((read("version"), read(&votes)), ("old".into(), "12".into()));
        assert_eq!(left_behind(), 0);

        // The new version brings a folder where the data belongs.
        let staging = new_version();
        fs::create_dir(staging.join(DATA_DIR)).expect("mkdir");
        fs::write(staging.join(DATA_DIR).join("plugin.wasm"), "").expect("entry");
        put_in_place(root, &staging, &target, || Ok(())).expect_err("two data folders");
        assert_eq!((read("version"), read(&votes)), ("old".into(), "12".into()));
        fs::remove_dir_all(&staging).expect("as install does");
        assert_eq!(left_behind(), 0);

        let staging = new_version();
        put_in_place(root, &staging, &target, || Ok(())).expect("update");
        assert_eq!((read("version"), read(&votes)), ("new".into(), "12".into()));
        assert_eq!(left_behind(), 0);

        // A first install that fails leaves nothing.
        let first = root.join("dice");
        let staging = new_version();
        put_in_place(root, &staging, &first, || bail!("disk full")).expect_err("the save failed");
        assert!(!first.exists());
        assert_eq!(left_behind(), 0);
    }

    #[test]
    fn a_plugin_with_an_unusable_manifest_is_listed_as_broken() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("plugins");
        let store = PluginStore::new(&root);
        let source = write_folder(tmp.path(), "hello", r#""storage""#);
        store
            .install(&store.inspect(&source).expect("inspect"))
            .expect("install");
        let fine = manifest_json("hello", r#""storage""#);
        let huge = format!("{fine}{}", " ".repeat(MAX_MANIFEST_BYTES as usize));
        for (manifest, reason, name) in [
            (
                fine.replace(r#""entry""#, r#""api_version":2,"entry""#),
                "API version 2",
                "Test hello",
            ),
            (
                fine.replace("storage", "filesystem"),
                "filesystem",
                "Test hello",
            ),
            ("not json".to_owned(), "plugin.json is invalid", "hello"),
            (huge, "larger than", "hello"),
            (
                manifest_json("else", ""),
                "the folder is named hello but the plugin id is else",
                "Test else",
            ),
        ] {
            spoil(&root, "hello", &manifest);
            let listed = store.list();
            assert_eq!(listed.len(), 1, "{reason}");
            let broken = &listed[0];
            assert_eq!(broken.manifest.id, "hello");
            assert_eq!(broken.manifest.name, name);
            let problem = broken.broken.as_deref().expect("says why");
            assert!(problem.contains(reason), "{problem}");
            assert!(!broken.state.enabled);
            assert!(broken.effective_permissions().is_empty());
            assert!(store.set_enabled("hello", true).is_err());
        }
        store.uninstall("hello").expect("uninstall");
        assert!(store.list().is_empty());
        assert!(!root.join("hello").exists());
    }

    #[test]
    fn a_manifest_that_is_no_file_is_listed_as_broken() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("plugins");
        fs::create_dir_all(root.join("folder").join(MANIFEST_FILE)).expect("mkdir");
        let listed = PluginStore::new(&root).list();
        assert_eq!(listed.len(), 1);
        let problem = listed[0].broken.as_deref().expect("says why");
        assert!(problem.contains("not a regular file"), "{problem}");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_manifest_is_listed_as_broken_and_not_followed() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("plugins");
        let store = PluginStore::new(&root);
        let outside = tmp.path().join("outside.json");
        fs::write(&outside, manifest_json("hello", "")).expect("write");
        fs::create_dir_all(root.join("hello")).expect("mkdir");
        std::os::unix::fs::symlink(&outside, root.join("hello").join(MANIFEST_FILE))
            .expect("symlink");
        let listed = store.list();
        assert_eq!(listed.len(), 1);
        // Nothing of what the link points at is read.
        assert_eq!(listed[0].manifest.name, "hello");
        assert!(listed[0].broken.is_some());
        store.uninstall("hello").expect("uninstall");
        assert!(outside.is_file());
        assert!(store.list().is_empty());
    }

    #[test]
    fn folders_without_a_manifest_or_a_plugin_name_are_not_plugins() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("plugins");
        fs::create_dir_all(root.join("leftover").join(DATA_DIR)).expect("data");
        for name in ["Not An Id", ".staging-1-0"] {
            fs::create_dir_all(root.join(name)).expect("mkdir");
            fs::write(root.join(name).join(MANIFEST_FILE), "not json").expect("manifest");
        }
        assert!(PluginStore::new(&root).list().is_empty());
    }

    #[test]
    fn updating_a_broken_plugin_repairs_it_and_keeps_what_the_user_had() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("plugins");
        let store = PluginStore::new(&root);
        let source = write_folder(tmp.path(), "hello", r#""storage""#);
        for enabled in [true, false] {
            let installed = store
                .install(&store.inspect(&source).expect("inspect"))
                .expect("install");
            fs::create_dir_all(installed.data_dir()).expect("data dir");
            fs::write(installed.data_dir().join("storage.json"), "{}").expect("data");
            store.set_enabled("hello", enabled).expect("switch");
            store
                .set_setting("hello", "volume", serde_json::json!(40))
                .expect("set");
            spoil(&root, "hello", "not json");
            assert!(
                store
                    .set_setting("hello", "volume", serde_json::json!(1))
                    .is_err()
            );

            let candidate = store.inspect(&source).expect("inspect");
            assert!(candidate.replaces.is_some());
            assert_eq!(candidate.added_permissions(), [Permission::Storage]);
            store.install(&candidate).expect("update");
            let repaired = store.get("hello").expect("installed");
            assert_eq!(repaired.broken, None);
            assert_eq!(repaired.state.enabled, enabled);
            assert_eq!(repaired.state.settings["volume"], serde_json::json!(40));
            assert!(repaired.data_dir().join("storage.json").is_file());
        }
    }

    #[test]
    fn unknown_granted_permissions_are_dropped_not_fatal() {
        let state: PluginState =
            serde_json::from_str(r#"{"enabled":true,"granted":["call","watch-together","page"]}"#)
                .expect("state");
        assert_eq!(state.granted, [Permission::Call, Permission::Page]);
    }

    #[test]
    fn effective_permissions_are_the_intersection_of_grant_and_manifest() {
        let tmp = tempfile::tempdir().expect("tmp");
        let manifest =
            Manifest::parse(manifest_json("hello", r#""storage","commands""#).as_bytes())
                .expect("manifest");
        let plugin = InstalledPlugin {
            builtin: None,
            broken: None,
            manifest,
            state: PluginState {
                enabled: true,
                granted: vec![Permission::Storage, Permission::UserId],
                settings: BTreeMap::new(),
            },
            dir: tmp.path().to_path_buf(),
        };
        assert_eq!(plugin.effective_permissions(), [Permission::Storage]);
    }
}
