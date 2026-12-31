//! `diddy` in a terminal: where this program is for others to start it, and the button in the
//! settings of the app that makes a terminal find it.
//!
//! A package of a Linux distribution puts it where every terminal looks. For the others there is a
//! link in `~/.local/bin`, and a line in the login file of the shell if it does not look there; on
//! Windows the folder of the program goes on the `PATH` of the user.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::failure::{Failure, Outcome};
use crate::link::own_program;

/// Whether a terminal finds `diddy`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Terminal {
    Ready,
    Missing,
    /// It is started in another way, and nothing can change that from here.
    Otherwise(&'static str),
    /// Something else has the name there.
    Taken(PathBuf),
}

/// The first `diddy` that `path`, the value of `PATH`, leads to. Relative folders do not count:
/// they mean something else in every folder.
fn found_on(path: Option<&OsStr>) -> Option<PathBuf> {
    let name = format!("diddy{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&name))
        .find(|file| file.is_file())
}

fn is_same(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// This program under the path that is still right after an update: what a terminal finds, if that
/// is this program (Nix keeps every version in a folder of its own, for one), else the program
/// itself.
pub fn lasting_program() -> Outcome<PathBuf> {
    let own = own_program()?;
    if !lasts(&own) {
        return Err(Failure::invalid(
            "macOS runs Diddy from a temporary place. Move it to the Applications folder and open \
             it from there first.",
        ));
    }
    let found = found_on(std::env::var_os("PATH").as_deref());
    Ok(found.filter(|found| is_same(found, &own)).unwrap_or(own))
}

/// macOS runs an app that was only downloaded from a random folder, which is gone afterwards.
fn lasts(program: &Path) -> bool {
    !program.iter().any(|part| part == "AppTranslocation")
}

/// How it is with the terminal now. Only looks at files, so it can be asked at any time.
pub fn look() -> Terminal {
    if std::env::var_os("FLATPAK_ID").is_some() {
        // The folders of the user are not the ones in the sandbox.
        return Terminal::Otherwise("flatpak run app.diddy.Diddy");
    }
    let Ok(own) = own_program() else {
        return Terminal::Missing;
    };
    if found_on(std::env::var_os("PATH").as_deref()).is_some_and(|found| is_same(&found, &own)) {
        return Terminal::Ready;
    }
    platform::look(&own)
}

/// Makes terminals find `diddy`, for the user of this process only. May take a few seconds.
pub fn set_up() -> Outcome<()> {
    match look() {
        Terminal::Ready => return Ok(()),
        Terminal::Otherwise(how) => {
            return Err(Failure::invalid(format!("Type `{how}` in a terminal.")));
        }
        Terminal::Taken(by) => {
            return Err(Failure::invalid(format!(
                "{} is something else. Move it away first.",
                by.display()
            )));
        }
        Terminal::Missing => {}
    }
    let own = own_program()?;
    if !lasts(&own) {
        // Says why.
        lasting_program()?;
    }
    platform::set_up(&own)
}

#[cfg(unix)]
mod platform {
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    /// How long the shell may take to say where it looks: some people's start files do a lot.
    const SHELL_TIMEOUT: Duration = Duration::from_secs(8);
    /// Around the answer of the shell, whose start files may print something themselves.
    const MARK: &str = "=diddy-path=";

    fn home() -> Option<PathBuf> {
        std::env::home_dir().filter(|home| home.is_absolute())
    }

    fn link_in(home: &Path) -> PathBuf {
        home.join(".local").join("bin").join("diddy")
    }

    pub fn look(own: &Path) -> Terminal {
        home().map_or(Terminal::Missing, |home| look_at(&link_in(&home), own))
    }

    pub(super) fn look_at(link: &Path, own: &Path) -> Terminal {
        if is_same(link, own) {
            return Terminal::Ready;
        }
        let ours = match std::fs::read_link(link) {
            // One to an older Diddy or to one that is gone, such as another AppImage.
            Ok(target) => {
                let name = target.file_name().unwrap_or_default().to_string_lossy();
                name.to_lowercase().starts_with("diddy") || !link.exists()
            }
            Err(_) => !link.exists(),
        };
        if ours {
            Terminal::Missing
        } else {
            Terminal::Taken(link.to_owned())
        }
    }

    pub fn set_up(own: &Path) -> Outcome<()> {
        let home = home().ok_or_else(|| Failure::invalid("There is no home folder."))?;
        let link = link_in(&home);
        make_link(&link, own)?;
        let folder = link.parent().unwrap_or(&home);
        let shell = std::env::var_os("SHELL").filter(|shell| Path::new(shell).is_absolute());
        let usual = if cfg!(target_os = "macos") {
            "/bin/zsh"
        } else {
            "/bin/sh"
        };
        let shell = shell.map_or_else(|| usual.into(), PathBuf::from);
        if looks_in(&shell, folder) {
            return Ok(());
        }
        add_to_login(&home, &shell)?;
        if looks_in(&shell, folder) {
            Ok(())
        } else {
            Err(Failure::invalid(format!(
                "The program is linked, but {} does not look in {}. Add that folder to its PATH.",
                shell.display(),
                folder.display()
            )))
        }
    }

    /// Puts the link there in one step, so that there is no moment without one.
    pub(super) fn make_link(link: &Path, own: &Path) -> Outcome<()> {
        if let Some(folder) = link.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let new = link.with_file_name(format!(".diddy-{}", std::process::id()));
        let _ = std::fs::remove_file(&new);
        std::os::unix::fs::symlink(own, &new)?;
        std::fs::rename(&new, link).inspect_err(|_| {
            let _ = std::fs::remove_file(&new);
        })?;
        Ok(())
    }

    /// Whether a login shell has `folder` on its `PATH`. The one of this process says little: an
    /// app is not started by a shell.
    fn looks_in(shell: &Path, folder: &Path) -> bool {
        // fish has it as a list, which it joins with blanks between quotes unless told otherwise.
        let ask = if name_of(shell) == "fish" {
            format!("echo {MARK}(string join : $PATH){MARK}")
        } else {
            format!("echo \"{MARK}$PATH{MARK}\"")
        };
        let Some(said) = output_of(Command::new(shell).args(["-l", "-c", &ask])) else {
            return false;
        };
        path_in(&said).is_some_and(|path| std::env::split_paths(path).any(|dir| dir == folder))
    }

    pub(super) fn path_in(said: &str) -> Option<&str> {
        let (_, rest) = said.split_once(MARK)?;
        rest.split_once(MARK).map(|(path, _)| path)
    }

    fn name_of(shell: &Path) -> &str {
        shell
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or_default()
    }

    /// What a program prints, unless it takes too long.
    fn output_of(command: &mut Command) -> Option<String> {
        use std::io::Read as _;
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut stdout = child.stdout.take()?;
        let (sender, said) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = stdout.read_to_end(&mut text);
            let _ = sender.send(String::from_utf8_lossy(&text).into_owned());
        });
        let deadline = Instant::now() + SHELL_TIMEOUT;
        let said = said.recv_timeout(SHELL_TIMEOUT).ok();
        while matches!(child.try_wait(), Ok(None)) {
            if said.is_none() || Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        said
    }

    /// The file a login shell reads that a line can go in, and the line.
    pub(super) fn login_line(
        home: &Path,
        shell: &Path,
        config: Option<PathBuf>,
    ) -> (PathBuf, &'static str) {
        const LINE: &str = "export PATH=\"$HOME/.local/bin:$PATH\"";
        let file = match name_of(shell) {
            "fish" => {
                let config = config.unwrap_or_else(|| home.join(".config"));
                let file = config.join("fish").join("conf.d").join("diddy.fish");
                return (file, "fish_add_path --global \"$HOME/.local/bin\"");
            }
            "zsh" => home.join(".zprofile"),
            "bash" => {
                // bash reads only the first of these. A new one before it would switch it off.
                let files =
                    [".bash_profile", ".bash_login", ".profile"].map(|name| home.join(name));
                let there = files.iter().find(|file| file.exists());
                there.unwrap_or(&files[2]).clone()
            }
            _ => home.join(".profile"),
        };
        (file, LINE)
    }

    fn add_to_login(home: &Path, shell: &Path) -> Outcome<()> {
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let (file, line) = login_line(home, shell, config.filter(|config| config.is_absolute()));
        add_line(&file, line)
    }

    /// Adds the line at the end of the file, once.
    pub(super) fn add_line(file: &Path, line: &str) -> Outcome<()> {
        let before = match std::fs::read(file) {
            Ok(before) => String::from_utf8_lossy(&before).into_owned(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(err.into()),
        };
        if before.lines().any(|there| there.trim() == line) {
            return Ok(());
        }
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let gap = if before.is_empty() || before.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        // Appended, not written anew: what is there stays as it is, links and all.
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)?;
        write!(
            file,
            "{gap}# Added by Diddy: the terminal finds the command `diddy`.\n{line}\n"
        )?;
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use windows_registry::{CURRENT_USER, Type};

    use super::*;

    const KEY: &str = "Environment";

    /// The folder with the program for the terminal, seen from the app or from that program itself
    /// (packaging/windows/diddy.iss).
    fn folder(own: &Path) -> Option<PathBuf> {
        let beside = own.parent()?;
        [beside.join("bin"), beside.to_owned()]
            .into_iter()
            .find(|dir| dir.ends_with("bin") && dir.join("diddy.exe").is_file())
    }

    fn user_path() -> String {
        let key = CURRENT_USER.open(KEY);
        key.and_then(|key| key.get_string("Path"))
            .unwrap_or_default()
    }

    pub fn look(own: &Path) -> Terminal {
        match folder(own) {
            Some(folder) if has_folder(&user_path(), &folder) => Terminal::Ready,
            _ => Terminal::Missing,
        }
    }

    pub fn set_up(own: &Path) -> Outcome<()> {
        let folder = folder(own).ok_or_else(|| {
            Failure::invalid("The program for the terminal is missing. Install Diddy again.")
        })?;
        let failed = |err: windows_registry::Result<()>| match err {
            Ok(()) => Ok(()),
            Err(err) => Err(Failure::from(anyhow::Error::new(err))),
        };
        let write = || {
            let key = CURRENT_USER.create(KEY)?;
            let kind = key.get_value("Path").map(|value| value.ty());
            // A value that cannot be read must not be replaced by one with only this folder.
            let before = match &kind {
                Ok(_) => key.get_string("Path")?,
                Err(_) => String::new(),
            };
            let after = with_folder(&before, &folder);
            // Most have parts such as %USERPROFILE% in them, which only this kind resolves.
            if matches!(kind, Ok(Type::String)) {
                key.set_string("Path", &after)
            } else {
                key.set_expand_string("Path", &after)
            }
        };
        failed(write())?;
        tell_others();
        Ok(())
    }

    /// Has the desktop read the environment again, for the terminals that are opened from now on.
    fn tell_others() {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
        };
        let what: Vec<u16> = "Environment\0".encode_utf16().collect();
        // SAFETY: the text ends with a zero and lives until the call returns, which waits for
        // everybody who reads it.
        #[allow(unsafe_code)]
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                WPARAM(0),
                LPARAM(what.as_ptr() as isize),
                SMTO_ABORTIFHUNG,
                2000,
                None,
            );
        }
    }
}

/// Whether a `PATH` of Windows has the folder, however it is written there.
#[cfg(any(windows, test))]
fn has_folder(path: &str, folder: &Path) -> bool {
    let plain = |dir: &str| {
        dir.trim()
            .trim_matches('"')
            .trim_end_matches('\\')
            .to_lowercase()
    };
    let folder = plain(&folder.to_string_lossy());
    path.split(';').any(|dir| plain(dir) == folder)
}

/// A `PATH` of Windows with the folder at its end.
#[cfg(any(windows, test))]
fn with_folder(path: &str, folder: &Path) -> String {
    if has_folder(path, folder) {
        return path.to_owned();
    }
    let before = path.trim_end_matches(';');
    let gap = if before.is_empty() { "" } else { ";" };
    format!("{before}{gap}{}", folder.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_goes_on_the_path_once() {
        let folder = Path::new(r"C:\Users\Ava\AppData\Local\Programs\Diddy\bin");
        let path = with_folder(r"%USERPROFILE%\go\bin;C:\Tools;", folder);
        assert_eq!(
            path,
            r"%USERPROFILE%\go\bin;C:\Tools;C:\Users\Ava\AppData\Local\Programs\Diddy\bin"
        );
        assert_eq!(with_folder(&path, folder), path);
        assert!(has_folder(&format!("{}\\", path.to_uppercase()), folder));
        assert_eq!(with_folder("", folder), folder.to_string_lossy());
    }

    #[test]
    fn a_temporary_place_does_not_last() {
        assert!(lasts(Path::new(
            "/Applications/Diddy.app/Contents/MacOS/diddy"
        )));
        assert!(!lasts(Path::new(
            "/private/var/folders/x/T/AppTranslocation/1-2/d/Diddy.app/Contents/MacOS/diddy"
        )));
    }

    #[cfg(unix)]
    mod unix {
        use super::super::platform::*;
        use super::*;

        fn file(dir: &Path, name: &str) -> PathBuf {
            let file = dir.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "x").unwrap();
            file
        }

        #[test]
        fn only_what_was_ours_is_replaced() {
            let dir = tempfile::tempdir().unwrap();
            let own = file(dir.path(), "new/Diddy-2.AppImage");
            let old = file(dir.path(), "old/Diddy-1.AppImage");
            let link = dir.path().join("home/.local/bin/diddy");
            assert_eq!(look_at(&link, &own), Terminal::Missing);
            make_link(&link, &old).unwrap();
            assert_eq!(look_at(&link, &old), Terminal::Ready);
            assert_eq!(look_at(&link, &own), Terminal::Missing);
            std::fs::remove_file(&old).unwrap();
            assert_eq!(look_at(&link, &own), Terminal::Missing);
            make_link(&link, &own).unwrap();
            assert_eq!(look_at(&link, &own), Terminal::Ready);
            // A program of somebody else, or a link to one.
            make_link(&link, &file(dir.path(), "tools/dd")).unwrap();
            assert_eq!(look_at(&link, &own), Terminal::Taken(link.clone()));
            std::fs::remove_file(&link).unwrap();
            std::fs::write(&link, "#!/bin/sh").unwrap();
            assert_eq!(look_at(&link, &own), Terminal::Taken(link));
        }

        #[test]
        fn a_new_login_file_switches_no_other_off() {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path();
            let bash = Path::new("/bin/bash");
            assert_eq!(login_line(home, bash, None).0, home.join(".profile"));
            file(home, ".profile");
            assert_eq!(login_line(home, bash, None).0, home.join(".profile"));
            file(home, ".bash_login");
            assert_eq!(login_line(home, bash, None).0, home.join(".bash_login"));
            file(home, ".bash_profile");
            assert_eq!(login_line(home, bash, None).0, home.join(".bash_profile"));
            let zsh = Path::new("/bin/zsh");
            assert_eq!(login_line(home, zsh, None).0, home.join(".zprofile"));
            let fish = login_line(home, Path::new("/usr/bin/fish"), Some("/etc/c".into()));
            assert_eq!(fish.0, Path::new("/etc/c/fish/conf.d/diddy.fish"));
        }

        #[test]
        fn a_line_is_added_once_and_nothing_is_lost() {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("deep/.profile");
            add_line(&file, "one").unwrap();
            std::fs::write(&file, "umask 022").unwrap();
            add_line(&file, "one").unwrap();
            add_line(&file, "one").unwrap();
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(text.starts_with("umask 022\n# Added by Diddy"), "{text}");
            assert_eq!(text.matches("\none\n").count(), 1);
        }

        #[test]
        fn the_shell_may_say_more_than_asked() {
            assert_eq!(
                path_in("Welcome!\n=diddy-path=/a:/b=diddy-path=\n"),
                Some("/a:/b")
            );
            assert_eq!(path_in("Welcome!"), None);
        }
    }
}
