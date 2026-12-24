//! Reading the directory: at startup by the server, during the image build by `--compress`.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Context as _;

use crate::rules::{self, Encoding};

/// Below this a compressed copy saves less than it costs.
const WORTH_COMPRESSING: usize = 1024;

/// Every file below `root` with the URL path it has, without the encoded variants. Links to
/// files are followed, links to directories are not, as they could lead in circles.
pub fn list(root: &Path) -> anyhow::Result<Vec<(String, PathBuf)>> {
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
            let url = format!("{prefix}/{name}");
            if entry.file_type().with_context(cannot_read)?.is_dir() {
                directories.push((url, path));
            } else if path.is_file() && !rules::is_encoded_variant(&name) {
                found.push((url, path));
            }
        }
    }
    Ok(found)
}

/// Where the variant of `path` in `encoding` lies: `name.br`, `name.gz`.
pub fn variant(path: &Path, encoding: Encoding) -> Option<PathBuf> {
    let mut name = path.as_os_str().to_owned();
    name.push(encoding.suffix()?);
    Some(name.into())
}

/// Writes `.br` and `.gz` next to every file worth it.
pub fn compress(root: &Path) -> anyhow::Result<()> {
    for (url, path) in list(root)? {
        if !rules::compressible(&url) {
            continue;
        }
        let data = fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
        if data.len() <= WORTH_COMPRESSING {
            continue;
        }
        for (encoding, compressed) in [
            (Encoding::Brotli, brotli(&data)?),
            (Encoding::Gzip, gzip(&data)?),
        ] {
            let Some(target) = variant(&path, encoding) else {
                continue;
            };
            if compressed.len() < data.len() {
                fs::write(&target, compressed)
                    .with_context(|| format!("cannot write {}", target.display()))?;
            }
        }
    }
    Ok(())
}

fn brotli(data: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    let params = brotli::enc::BrotliEncoderParams {
        quality: 11,
        ..Default::default()
    };
    brotli::BrotliCompress(&mut &data[..], &mut out, &params)?;
    Ok(out)
}

fn gzip(data: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(data)?;
    Ok(encoder.finish()?)
}
