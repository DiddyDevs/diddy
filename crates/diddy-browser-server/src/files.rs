//! Reading the directory: at startup by the server, during the image build by `--compress`.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context as _;

use crate::rules;

/// Below this a compressed copy saves less than it costs.
const WORTH_COMPRESSING: usize = 1024;

/// A file of the client.
pub struct Found {
    /// The URL path it has, without the `.br` of a compressed one.
    pub url: String,
    pub path: PathBuf,
    /// Whether `path` holds it compressed with Brotli.
    pub brotli: bool,
}

/// Every file below `root`. Links to files are followed, links to directories are not, as they
/// could lead in circles.
pub fn list(root: &Path) -> anyhow::Result<Vec<Found>> {
    let mut found = Vec::new();
    let mut directories = vec![(String::new(), root.to_path_buf())];
    while let Some((prefix, directory)) = directories.pop() {
        let cannot_read = || format!("cannot read {}", directory.display());
        for entry in fs::read_dir(&directory).with_context(cannot_read)? {
            let entry = entry.with_context(cannot_read)?;
            let path = entry.path();
            let Ok(name) = entry.file_name().into_string() else {
                tracing::warn!("{} has no URL, its name is not UTF-8", path.display());
                continue;
            };
            if entry.file_type().with_context(cannot_read)?.is_dir() {
                directories.push((format!("{prefix}/{name}"), path));
            } else if path.is_file() {
                let original = rules::compressed_name(&name);
                // Built again without `--compress`: the compressed one is the older.
                if original.is_some_and(|original| directory.join(original).is_file()) {
                    continue;
                }
                found.push(Found {
                    url: format!("{prefix}/{}", original.unwrap_or(&name)),
                    path,
                    brotli: original.is_some(),
                });
            }
        }
    }
    Ok(found)
}

/// Replaces every file worth it with its `.br`.
pub fn compress(root: &Path) -> anyhow::Result<()> {
    for Found { url, path, brotli } in list(root)? {
        if brotli || !rules::compressible(&url) {
            continue;
        }
        let data = read(&path)?;
        let mut target = path.clone().into_os_string();
        target.push(".br");
        let target = PathBuf::from(target);
        let compressed = (data.len() > WORTH_COMPRESSING)
            .then(|| compressed(&data))
            .transpose()?
            .filter(|compressed| compressed.len() < data.len());
        let obsolete = if let Some(compressed) = compressed {
            fs::write(&target, compressed)
                .with_context(|| format!("cannot write {}", target.display()))?;
            path
        } else {
            target
        };
        if let Err(error) = fs::remove_file(&obsolete)
            && error.kind() != ErrorKind::NotFound
        {
            return Err(error).with_context(|| format!("cannot remove {}", obsolete.display()));
        }
    }
    Ok(())
}

pub fn read(path: &Path) -> anyhow::Result<Vec<u8>> {
    fs::read(path).with_context(|| format!("cannot read {}", path.display()))
}

fn compressed(data: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    let params = brotli::enc::BrotliEncoderParams {
        quality: 11,
        ..Default::default()
    };
    brotli::BrotliCompress(&mut &data[..], &mut out, &params)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_kept_once_and_a_rebuilt_one_wins() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("app.js");
        let copy = dir.path().join("app.js.br");
        let listed = || {
            let found = list(dir.path()).unwrap();
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].url, "/app.js");
            found[0].brotli
        };

        fs::write(&script, vec![b' '; 4096]).unwrap();
        assert!(!listed());
        compress(dir.path()).unwrap();
        assert!(!script.exists() && copy.exists());
        assert!(listed());
        // Nothing left to do.
        compress(dir.path()).unwrap();
        assert!(!script.exists() && copy.exists());

        fs::write(&script, "short").unwrap();
        assert!(!listed());
        compress(dir.path()).unwrap();
        assert!(script.exists() && !copy.exists());
    }
}
