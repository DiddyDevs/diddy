//! `cargo xtask plugins [--check]`: builds the plugins that ship with Diddy into
//! `assets/plugins` (the app embeds them, so building the app needs no wasm toolchain), or with
//! `--check` fails when the committed files are not what the sources build (CI runs it).
//!
//! The build is reproducible: the same toolchain (`rust-toolchain.toml`) and the same sources
//! give the same bytes, wherever the checkout and the Cargo home are, because their paths are
//! remapped and the profile strips everything else that could differ.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};

/// A plugin that ships with Diddy: its crate, and the name of the files in `assets/plugins`.
struct Builtin {
    package: &'static str,
    /// What `cargo` names the component (the crate name with underscores).
    artifact: &'static str,
    name: &'static str,
}

const BUILTINS: [Builtin; 2] = [
    Builtin {
        package: "diddy-games-plugin",
        artifact: "diddy_games_plugin.wasm",
        name: "games",
    },
    Builtin {
        package: "diddy-watch-together-plugin",
        artifact: "diddy_watch_together_plugin.wasm",
        name: "watch-together",
    },
];

const TARGET: &str = "wasm32-wasip2";
const PROFILE: &str = "plugin";

pub fn run(root: &Path, check: bool) -> Result<()> {
    let target_dir = root.join("target").join("plugins");
    build(root, &target_dir)?;
    let assets = root.join("assets").join("plugins");
    let mut stale = Vec::new();
    for builtin in BUILTINS {
        let built = target_dir.join(TARGET).join(PROFILE).join(builtin.artifact);
        let wasm =
            fs::read(&built).with_context(|| format!("{} was not built", built.display()))?;
        let manifest_source = root
            .join("crates")
            .join(builtin.package)
            .join("plugin.json");
        let manifest = fs::read(&manifest_source)
            .with_context(|| format!("cannot read {}", manifest_source.display()))?;
        for (file, bytes) in [
            (format!("{}.wasm", builtin.name), wasm),
            (format!("{}.json", builtin.name), manifest),
        ] {
            let path = assets.join(&file);
            if check {
                if fs::read(&path).ok().as_deref() != Some(bytes.as_slice()) {
                    stale.push(path);
                }
            } else {
                fs::create_dir_all(&assets)?;
                fs::write(&path, bytes)?;
                println!("wrote {}", path.display());
            }
        }
    }
    if !stale.is_empty() {
        let list: Vec<String> = stale.iter().map(|p| p.display().to_string()).collect();
        bail!(
            "These files differ from what the sources build: {}. Run `cargo xtask plugins` \
             with the toolchain of rust-toolchain.toml and commit them.",
            list.join(", ")
        );
    }
    Ok(())
}

fn build(root: &Path, target_dir: &Path) -> Result<()> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let cargo_home = cargo_home()?;
    let (sysroot, commit) = toolchain(root)?;
    // `CARGO_ENCODED_RUSTFLAGS` separates flags with 0x1f, so paths with spaces survive. With
    // the `rust-src` component installed, rustc names the standard library's sources by their
    // place in the sysroot instead of `/rustc/<commit>`, as it does without (panic messages of
    // inlined code carry them): mapped back here.
    let flags = [
        format!("--remap-path-prefix={}=/diddy", root.display()),
        format!("--remap-path-prefix={}=/cargo", cargo_home.display()),
        format!(
            "--remap-path-prefix={}=/rustc/{commit}",
            sysroot.join("lib/rustlib/src/rust").display()
        ),
    ]
    .join("\u{1f}");
    let mut command = Command::new(cargo);
    command
        .current_dir(root)
        .args([
            "build",
            "--locked",
            "--target",
            TARGET,
            "--profile",
            PROFILE,
        ])
        .arg("--target-dir")
        .arg(target_dir)
        .env("CARGO_ENCODED_RUSTFLAGS", flags)
        // A compiler wrapper (sccache) must not change what is built.
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTFLAGS");
    for builtin in BUILTINS {
        command.args(["--package", builtin.package]);
    }
    let status = command.status().context("cannot run cargo")?;
    ensure!(
        status.success(),
        "building the plugins failed (is the {TARGET} target installed? \
         `rustup target add {TARGET}`)"
    );
    Ok(())
}

/// The sysroot and the commit of the rustc that builds in `root` (its `rust-toolchain.toml`).
fn toolchain(root: &Path) -> Result<(PathBuf, String)> {
    let rustc = |args: &[&str]| -> Result<String> {
        let output = Command::new("rustc")
            .current_dir(root)
            .args(args)
            .output()
            .context("cannot run rustc")?;
        ensure!(output.status.success(), "rustc {} failed", args.join(" "));
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    };
    let sysroot = PathBuf::from(rustc(&["--print", "sysroot"])?);
    let commit = rustc(&["-vV"])?
        .lines()
        .find_map(|line| line.strip_prefix("commit-hash: "))
        .context("rustc -vV names no commit")?
        .to_owned();
    Ok((sysroot, commit))
}

fn cargo_home() -> Result<PathBuf> {
    if let Some(home) = std::env::var_os("CARGO_HOME") {
        return Ok(PathBuf::from(home));
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .context("neither CARGO_HOME nor a home folder is set")?;
    Ok(PathBuf::from(home).join(".cargo"))
}
