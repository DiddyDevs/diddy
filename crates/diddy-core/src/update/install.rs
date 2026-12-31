use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use reqwest::Client;
use sha2::{Digest, Sha256};
#[cfg(not(target_family = "wasm"))]
use tokio::{fs, io::AsyncWriteExt, process::Command};

use super::{CHECKSUMS, InstallStrategy, METADATA_TIMEOUT, RELEASES, UpdateAsset, http_client};

#[derive(Debug)]
pub enum UpdateOutcome {
    RestartAppImage(PathBuf),
    QuitForInstaller,
    DiskImageOpened,
}

#[cfg(not(target_family = "wasm"))]
pub(crate) async fn install(asset: UpdateAsset) -> Result<UpdateOutcome> {
    let client = http_client()?;
    let expected = fetch_checksum(&client, &asset).await?;
    let response = request_asset(&client, &asset, &asset.name, Duration::from_secs(30 * 60));
    if let InstallStrategy::AppImage(path) | InstallStrategy::ArmAppImage(path) = &asset.strategy {
        return replace_appimage(response, &asset, path, expected).await;
    }

    let staging = tempfile::Builder::new().prefix("diddy-update-").tempdir()?;
    let path = staging.path().join(&asset.name);
    download(response.await?, asset.size, &path, expected).await?;
    let outcome = match asset.strategy {
        InstallStrategy::WindowsInstaller | InstallStrategy::ArmWindowsInstaller => {
            launch_windows_installer(&path).await?;
            UpdateOutcome::QuitForInstaller
        }
        InstallStrategy::MacDiskImage => {
            let status = Command::new("/usr/bin/open").arg(&path).status().await?;
            ensure!(status.success(), "could not open the Diddy disk image");
            UpdateOutcome::DiskImageOpened
        }
        _ => bail!("no installer for this package"),
    };
    // The OS or installer may still need the file after Diddy exits.
    let _ = staging.keep();
    Ok(outcome)
}

#[cfg(not(target_family = "wasm"))]
async fn launch_windows_installer(path: &Path) -> Result<()> {
    // ShellExecute (via Start-Process) lets Inno Setup request UAC elevation.
    let system_root = std::env::var_os("SystemRoot").context("missing Windows system directory")?;
    let powershell =
        PathBuf::from(system_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut command = Command::new(powershell);
    #[cfg(target_os = "windows")]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let status = command
        .env("DIDDY_UPDATE_INSTALLER", path)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Process -FilePath $env:DIDDY_UPDATE_INSTALLER -ArgumentList '/SILENT' -ErrorAction Stop",
        ])
        .status()
        .await?;
    ensure!(status.success(), "could not start the Diddy installer");
    Ok(())
}

#[cfg(target_os = "linux")]
#[cfg(not(target_family = "wasm"))]
async fn replace_appimage(
    response: impl Future<Output = reqwest::Result<reqwest::Response>>,
    asset: &UpdateAsset,
    path: &Path,
    expected: [u8; 32],
) -> Result<UpdateOutcome> {
    use std::fs::Permissions;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    // Resolve the target so launching via a symlink preserves the symlink.
    let path = fs::canonicalize(path)
        .await
        .context("find the running AppImage")?;
    let parent = path.parent().context("missing AppImage directory")?;
    let original = fs::File::open(&path).await?.into_std().await;
    let metadata = original.metadata()?;
    ensure!(
        metadata.is_file(),
        "the AppImage path must be a regular file"
    );
    original
        .try_lock()
        .context("the AppImage is already being updated")?;

    let staging = tempfile::Builder::new()
        .prefix(".diddy-update-")
        .tempdir_in(parent)?;
    let staged = staging.path().join(&asset.name);
    download(response.await?, asset.size, &staged, expected).await?;
    fs::set_permissions(&staged, Permissions::from_mode(metadata.mode() & 0o777)).await?;

    let current = fs::symlink_metadata(&path).await?;
    ensure!(
        current.ino() == metadata.ino() && current.dev() == metadata.dev(),
        "the AppImage changed while downloading the update"
    );
    // Staging beside the original keeps the final rename on the same filesystem.
    fs::rename(staged, &path)
        .await
        .context("replace the AppImage")?;
    Ok(UpdateOutcome::RestartAppImage(path))
}

#[cfg(not(target_os = "linux"))]
#[cfg(not(target_family = "wasm"))]
async fn replace_appimage(
    _: impl Future<Output = reqwest::Result<reqwest::Response>>,
    _: &UpdateAsset,
    _: &Path,
    _: [u8; 32],
) -> Result<UpdateOutcome> {
    bail!("AppImage updates require Linux")
}

#[cfg(not(target_family = "wasm"))]
async fn request_asset(
    client: &Client,
    asset: &UpdateAsset,
    name: &str,
    timeout: Duration,
) -> reqwest::Result<reqwest::Response> {
    let response = client
        .get(format!("{RELEASES}/download/{}/{name}", asset.tag))
        .timeout(timeout)
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    // GitHub redirects release downloads to URLs with signed query strings.
    response
        .error_for_status()
        .map_err(reqwest::Error::without_url)
}

#[cfg(not(target_family = "wasm"))]
async fn fetch_checksum(client: &Client, asset: &UpdateAsset) -> Result<[u8; 32]> {
    let mut response = request_asset(client, asset, CHECKSUMS, METADATA_TIMEOUT).await?;
    let mut manifest = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            manifest.len() + chunk.len() <= 64 * 1024,
            "SHA256SUMS is too large"
        );
        manifest.extend_from_slice(&chunk);
    }
    checksum_for(std::str::from_utf8(&manifest)?, &asset.name)
}

fn checksum_for(manifest: &str, filename: &str) -> Result<[u8; 32]> {
    let mut checksum = None;
    for (hex, name) in manifest
        .lines()
        .filter_map(|line| line.split_once([' ', '\t']))
    {
        let name = name.trim_start_matches([' ', '\t']);
        if name.strip_prefix('*').unwrap_or(name) != filename {
            continue;
        }
        ensure!(checksum.is_none(), "duplicate checksum for {filename}");
        let mut bytes = [0; 32];
        hex::decode_to_slice(hex, &mut bytes)
            .with_context(|| format!("invalid checksum for {filename}"))?;
        checksum = Some(bytes);
    }
    checksum.with_context(|| format!("SHA256SUMS has no entry for {filename}"))
}

#[cfg(not(target_family = "wasm"))]
async fn download(
    mut response: reqwest::Response,
    size: u64,
    path: &Path,
    expected: [u8; 32],
) -> Result<()> {
    if let Some(length) = response.content_length() {
        ensure!(length == size, "unexpected update content length");
    }
    let mut remaining = size;
    let file = crate::private_file::options().create_new(true).open(path)?;
    let mut file = fs::File::from_std(file);
    let mut hasher = Sha256::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        remaining = remaining
            .checked_sub(chunk.len() as u64)
            .context("update exceeds its declared size")?;
        file.write_all(&chunk).await?;
        hasher.update(&chunk);
    }
    ensure!(remaining == 0, "incomplete update download");
    verify_checksum(hasher, expected)?;
    file.sync_all().await?;
    Ok(())
}

fn verify_checksum(hasher: Sha256, expected: [u8; 32]) -> Result<()> {
    ensure!(
        hasher.finalize()[..] == expected,
        "the update failed SHA-256 verification"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const ASSET: &str = "Diddy-1.10.0-x86_64.AppImage";

    #[test]
    fn matches_the_exact_name_in_a_sha256sum_manifest() {
        for marker in [" ", "*"] {
            let manifest = format!(
                "{ABC}  {ASSET}.old\r\n{} {marker}{ASSET}\r\n",
                ABC.to_uppercase()
            );
            let expected = checksum_for(&manifest, ASSET).unwrap();
            assert_eq!(hex::encode(expected), ABC);
        }
    }

    #[test]
    fn rejects_missing_invalid_and_duplicate_checksums() {
        for manifest in [
            format!("{ABC}  another-file"),
            format!("1234  {ASSET}"),
            format!("{}  {ASSET}", "z".repeat(64)),
            format!("{ABC}  {ASSET}\n{ABC} *{ASSET}"),
        ] {
            assert!(checksum_for(&manifest, ASSET).is_err());
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn streamed(chunks: Vec<&'static str>) -> reqwest::Response {
        let stream = futures_util::stream::iter(chunks.into_iter().map(Ok::<_, std::io::Error>));
        hyper::Response::new(reqwest::Body::wrap_stream(stream)).into()
    }

    #[cfg(not(target_family = "wasm"))]
    #[tokio::test]
    async fn checks_length_before_creation_and_before_each_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(ASSET);
        let expected = Sha256::digest(b"abc").into();
        let known = || reqwest::Response::from(hyper::Response::new("abc"));
        for size in [2, 4] {
            assert!(download(known(), size, &path, expected).await.is_err());
            assert!(!path.exists());
        }
        for response in [known(), streamed(vec!["a", "bc"])] {
            download(response, 3, &path, expected).await.unwrap();
            assert_eq!(fs::read(&path).await.unwrap(), b"abc");
            fs::remove_file(&path).await.unwrap();
        }
        let oversized = streamed(vec!["abcd"]);
        assert!(oversized.content_length().is_none());
        assert!(
            download(oversized, 3, &path, Sha256::digest(b"abcd").into())
                .await
                .is_err()
        );
        assert_eq!(fs::metadata(&path).await.unwrap().len(), 0);
        fs::remove_file(&path).await.unwrap();
        assert!(
            download(streamed(vec!["abc"]), 4, &path, expected)
                .await
                .is_err()
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn failed_download_removes_staging_and_keeps_original_appimage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(ASSET);
        fs::write(&path, b"original").await.unwrap();
        let asset = UpdateAsset {
            strategy: InstallStrategy::AppImage(path.clone()),
            tag: "v1.10.0".into(),
            name: ASSET.into(),
            size: 3,
        };
        for body in ["abcd", "ab", "bad"] {
            let response = async { Ok(streamed(vec![&body[..1], &body[1..]])) };
            let expected = Sha256::digest(if body == "bad" { "abc" } else { body }).into();
            assert!(
                replace_appimage(response, &asset, &path, expected)
                    .await
                    .is_err()
            );
            assert_eq!(fs::read(&path).await.unwrap(), b"original");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn detects_corrupted_downloads() {
        let expected = checksum_for(&format!("{ABC} *{ASSET}"), ASSET).unwrap();
        let mut chunks = Sha256::new();
        chunks.update(b"a");
        chunks.update(b"bc");
        assert!(verify_checksum(chunks, expected).is_ok());

        let mut corrupted = Sha256::new();
        corrupted.update(b"ab");
        assert!(verify_checksum(corrupted, expected).is_err());
    }
}

#[cfg(target_family = "wasm")]
pub(crate) async fn install(_: UpdateAsset) -> Result<UpdateOutcome> {
    anyhow::bail!("The web client updates on reload")
}
