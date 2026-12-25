//! Where Cargo builds for the commands of xtask that start it: in the directory `CARGO_TARGET_DIR`
//! names, which several checkouts may share, or else in `target` of the checkout.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

/// The target directory for the checkout at `root`, as an absolute path.
pub fn find(root: &Path) -> Result<PathBuf> {
    let current = std::env::current_dir().context("there is no current directory")?;
    Ok(choose(std::env::var_os("CARGO_TARGET_DIR"), &current, root))
}

/// Whether `target` is the checkout's own directory, which no other checkout builds in.
pub fn is_own(target: &Path, root: &Path) -> bool {
    target == root.join("target")
}

/// A relative `variable` starts at the `current` directory, as Cargo has it.
fn choose(variable: Option<OsString>, current: &Path, root: &Path) -> PathBuf {
    match variable {
        Some(named) if !named.is_empty() => current.join(named),
        _ => root.join("target"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_variable_names_the_directory_if_it_says_anything() {
        let (current, root) = (Path::new("/current"), Path::new("/checkout"));
        let choose = |variable: Option<&str>| choose(variable.map(Into::into), current, root);
        assert_eq!(choose(None), root.join("target"));
        assert_eq!(choose(Some("")), root.join("target"));
        assert_eq!(choose(Some("built")), current.join("built"));
        assert_eq!(choose(Some("/shared")), Path::new("/shared"));
        assert!(is_own(&choose(None), root));
        assert!(!is_own(&choose(Some("/shared")), root));
    }
}
