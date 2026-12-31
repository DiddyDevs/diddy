//! `cargo xtask plant-bugs [<name>]`: checks the specs (crates/diddy-spec) by planting bugs in the
//! code they check. A spec that passes may simply be too weak; one that notices these is not.
//!
//! The bugs lie next to each spec as `bugs.toml`:
//!
//! ```toml
//! [[bug]]
//! name = "stale-timer-closes"         # unique in the workspace
//! file = "push_to_talk_model.rs"      # below the crate's src
//! find = "self.pending != Some(generation)"
//! plant = "false"                     # an expression that takes its place
//! rule = "letting go keeps it open for the whole delay"
//! ```
//!
//! All of them go into one copy of the sources (target/planted-sources), each as an `if` that asks an
//! environment variable whether it is its turn, so one build is enough for all. Then the specs
//! run once without a bug, which has to pass, and once with each, which has to break `rule`.
//!
//! The copy is each checkout's own, in its `target`. It is built where Cargo builds for the
//! checkout (`CARGO_TARGET_DIR`, or else `target`), next to the workspace's own build. Checkouts
//! that share that directory take turns, and what they build there takes its space only once.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufRead as _, BufReader, Read as _, Seek as _, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::SystemTime,
};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;

use crate::{files, target_dir};

const VARIABLE: &str = "DIDDY_PLANTED_BUG";
const LIST: &str = "bugs.toml";
/// Our crates that vendored crates are built with. The copy leaves them their version and their
/// age, so that Cargo takes what the workspace's build made of them: it would compile them again
/// otherwise, and with them every vendored crate above, up to the whole Matrix SDK.
pub const SHARED: &[&str] = &["diddy-to-device"];
/// Of our crates in the copy.
const VERSION: &str = "0.0.0-planted";
/// In the target directory: names the checkout that planted there last, and is locked by the one
/// that does now.
const TURN: &str = "planted.lock";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Bug {
    pub name: String,
    pub file: String,
    pub find: String,
    pub plant: String,
    pub rule: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    bug: Vec<Bug>,
}

/// The bugs of one spec.
#[derive(Clone, Debug)]
pub struct Bed {
    package: String,
    /// The spec's tests start with this.
    tests: String,
    bugs: Vec<Bug>,
}

/// Whether a change to `file` can change which planted bugs the specs find: a spec, its list, the
/// module it checks, a file that gets a bug, or what searches. A spec may also call code further
/// away. What that does to it shows when main runs them all.
pub fn concerns(beds: &[Bed], file: &str) -> bool {
    let file = Path::new(file);
    let is_spec = matches!(
        file.file_name().and_then(|name| name.to_str()),
        Some("spec.rs" | LIST)
    );
    is_spec
        || file.starts_with("crates/diddy-spec")
        || beds.iter().any(|bed| {
            let sources = Path::new("crates").join(&bed.package).join("src");
            let module = bed.tests.trim_end_matches("::spec::").replace("::", "/");
            file.starts_with(sources.join(&module))
                || file == sources.join(module + ".rs")
                || bed.bugs.iter().any(|bug| file == sources.join(&bug.file))
        })
}

pub fn run(root: &Path, only: Option<&str>) -> Result<()> {
    let all = beds(root)?;
    let beds = chosen(&all, only)?;
    // Older copies in target/planted have no record of which files we own.
    let copy = root.join("target/planted-sources");
    copy_with_bugs(root, &copy, &all)?;
    // Both build in the same directory, for the dependencies. With the same version Cargo would
    // take our crates in the copy for the ones in the workspace and mix up what it built of them.
    let target = target_dir::find(root)?;
    files::set_version(&copy, VERSION, false)?;
    // Held until the test programs have run: the next checkout overwrites them.
    let _turn = take_turn(root, &copy, &target)?;
    let binaries = build(&copy, &target)?;
    let binary = |bed: &Bed| {
        let binary = binaries.get(&bed.package);
        binary.with_context(|| format!("{} has no unit tests", bed.package))
    };

    let mut jobs = Vec::new();
    for bed in &beds {
        jobs.push((bed, binary(bed)?, None));
        for bug in &bed.bugs {
            jobs.push((bed, binary(bed)?, Some(bug)));
        }
    }
    let total = jobs.len() - beds.len();
    let jobs = Mutex::new(jobs.into_iter());
    let results = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let job = jobs.lock().expect("no worker panics").next();
                    let Some((bed, binary, bug)) = job else {
                        break;
                    };
                    let result = try_out(bed, binary, bug);
                    println!(
                        "{}",
                        result
                            .as_ref()
                            .map_or_else(|error| format!("✗ {error:#}"), Clone::clone)
                    );
                    results.lock().expect("no worker panics").push(result);
                }
            });
        }
    });
    let results = results.into_inner().expect("no worker panics");
    let failed = results.iter().filter(|result| result.is_err()).count();
    ensure!(
        failed == 0,
        "{failed} of the runs above did not end as they should."
    );
    println!("All {total} planted bugs were found.");
    Ok(())
}

/// Waits until no other checkout plants in `target`. If the last one there was another, Cargo has
/// to build our crates again: it goes by the time of the files, and those in this `copy` may be
/// older than what it built from the other.
fn take_turn(root: &Path, copy: &Path, target: &Path) -> Result<File> {
    fs::create_dir_all(target)?;
    let mut turn = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(target.join(TURN))
        .with_context(|| format!("cannot open {TURN} in {}", target.display()))?;
    turn.lock().context("cannot lock the planted build")?;
    let mut last = Vec::new();
    turn.read_to_end(&mut last)?;
    let root = root.as_os_str().as_encoded_bytes();
    if last != root {
        // Before the name is written: should this be interrupted, the next run does it again.
        renew(copy, Path::new(""), SystemTime::now())?;
        turn.set_len(0)?;
        turn.rewind()?;
        turn.write_all(root)?;
    }
    Ok(turn)
}

/// Gives the files of the copy in `directory` (relative) and below the time `now`, except for those
/// that keep the original's (see [`same_age`]).
fn renew(copy: &Path, directory: &Path, now: SystemTime) -> Result<()> {
    for entry in fs::read_dir(copy.join(directory))? {
        let entry = entry?;
        let (path, kind) = (entry.path(), entry.file_type()?);
        let relative = directory.join(entry.file_name());
        if is_shared(&relative) {
            continue;
        }
        if kind.is_dir() {
            renew(copy, &relative, now)?;
        } else if kind.is_file() {
            File::options()
                .write(true)
                .open(&path)
                .and_then(|file| file.set_modified(now))
                .with_context(|| format!("cannot set the time of {}", path.display()))?;
        }
    }
    Ok(())
}

/// Runs the specs of `bed`, with `bug` if there is one.
fn try_out(bed: &Bed, binary: &Path, bug: Option<&Bug>) -> Result<String> {
    if let Some(bug) = bug
        && breaks_its_rule(bed, binary, bug)?
    {
        return Ok(format!("✓ {}: {}", bug.name, bug.rule));
    }
    // Without a bug every spec has to pass. A bug that got here broke other rules or none, and
    // this names them.
    let output = Command::new(binary)
        .arg(&bed.tests)
        .env(VARIABLE, bug.map_or("", |bug| &bug.name))
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot run {}", binary.display()))?;
    let text = String::from_utf8_lossy(&output.stdout);
    match bug {
        None => {
            ensure!(
                output.status.success(),
                "{} fails without a bug:\n{text}",
                bed.tests
            );
            ensure!(
                !text.contains("running 0 tests"),
                "{} has no tests",
                bed.tests
            );
            Ok(format!("✓ {} passes without a bug", bed.tests))
        }
        Some(bug) => {
            let broken = broken_rules(&text);
            ensure!(
                broken.contains(&bug.rule.as_str()),
                "{}: “{}” did not notice, broken: {broken:?}",
                bug.name,
                bug.rule
            );
            Ok(format!("✓ {}: {}", bug.name, broken.join("; ")))
        }
    }
}

/// Whether the specs of `bed` break the rule of `bug`. The first time they do is enough: the other
/// specs next to it, which may still have a hundred thousand steps to go, are stopped.
fn breaks_its_rule(bed: &Bed, binary: &Path, bug: &Bug) -> Result<bool> {
    let mut specs = Command::new(binary)
        // Or the rules come when every spec has ended.
        .args([&bed.tests, "--nocapture"])
        .env(VARIABLE, &bug.name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot run {}", binary.display()))?;
    let output = BufReader::new(specs.stderr.take().context("the specs have no output")?);
    let broken = output
        .lines()
        .map_while(Result::ok)
        .any(|line| broken_rules(&line).contains(&bug.rule.as_str()));
    // Fails when they have ended by themselves.
    let _ = specs.kill();
    specs.wait()?;
    Ok(broken)
}

/// The rules a failed spec names (`Violation`'s `Display` in crates/diddy-spec).
fn broken_rules(output: &str) -> Vec<&str> {
    let mut rules: Vec<_> = output
        .lines()
        .filter_map(|line| line.strip_prefix("✗ "))
        .collect();
    rules.sort_unstable();
    rules.dedup();
    rules
}

/// Every `bugs.toml` of the workspace.
pub fn beds(root: &Path) -> Result<Vec<Bed>> {
    let mut beds = Vec::new();
    for package in fs::read_dir(root.join("crates"))? {
        for file in lists(&package?.path().join("src"))? {
            let list: List = toml::from_str(&fs::read_to_string(&file)?)
                .with_context(|| file.display().to_string())?;
            beds.push(bed(file.strip_prefix(root)?, list.bug)?);
        }
    }
    beds.sort_by(|a, b| a.tests.cmp(&b.tests));
    let mut names: Vec<_> = beds
        .iter()
        .flat_map(|bed| &bed.bugs)
        .map(|bug| &bug.name)
        .collect();
    names.sort_unstable();
    if let Some(twice) = names.windows(2).find(|pair| pair[0] == pair[1]) {
        bail!("Two planted bugs are called {}.", twice[0]);
    }
    Ok(beds)
}

/// The `bugs.toml`s in `directory` and below.
fn lists(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    if !directory.is_dir() {
        return Ok(found);
    }
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(lists(&path)?);
        } else if path.ends_with(LIST) {
            found.push(path);
        }
    }
    Ok(found)
}

/// `crates/<package>/src/<module>/bugs.toml` belongs to the tests in `<module>::spec`.
fn bed(file: &Path, bugs: Vec<Bug>) -> Result<Bed> {
    let parts: Vec<_> = file.iter().filter_map(|part| part.to_str()).collect();
    let ["crates", package, "src", modules @ .., _] = parts.as_slice() else {
        bail!("{} is not next to a spec", file.display());
    };
    Ok(Bed {
        package: (*package).to_owned(),
        tests: format!("{}::spec::", modules.join("::")),
        bugs,
    })
}

/// The bugs to try out: those of every list, or the one called `only`.
fn chosen(beds: &[Bed], only: Option<&str>) -> Result<Vec<Bed>> {
    let mut beds = beds.to_vec();
    if let Some(only) = only {
        for bed in &mut beds {
            bed.bugs.retain(|bug| bug.name == only);
        }
        beds.retain(|bed| !bed.bugs.is_empty());
        ensure!(!beds.is_empty(), "No {LIST} has a bug called {only}.");
    }
    Ok(beds)
}

/// The bugs by the file they go into.
pub fn by_file(beds: &[Bed]) -> BTreeMap<PathBuf, Vec<&Bug>> {
    let mut files: BTreeMap<PathBuf, Vec<&Bug>> = BTreeMap::new();
    for bed in beds {
        for bug in &bed.bugs {
            let file = Path::new("crates")
                .join(&bed.package)
                .join("src")
                .join(&bug.file);
            files.entry(file).or_default().push(bug);
        }
    }
    files
}

/// `source` with every bug in it, each asleep until its name is in the environment.
pub fn plant(source: &str, bugs: &[&Bug]) -> Result<String> {
    // Several bugs may take the place of the same text.
    let mut places: BTreeMap<usize, (&str, Vec<&Bug>)> = BTreeMap::new();
    for bug in bugs {
        let mut found = source.match_indices(&bug.find);
        let (Some((start, find)), None) = (found.next(), found.next()) else {
            bail!("{}: its `find` has to be there exactly once", bug.name);
        };
        let place = places.entry(start).or_insert((find, Vec::new()));
        ensure!(place.0 == find, "{} overlaps {}", bug.name, place.1[0].name);
        place.1.push(bug);
    }
    let mut planted = String::new();
    let mut copied = 0;
    for (start, (find, bugs)) in places {
        ensure!(
            start >= copied,
            "{} overlaps the bug before it",
            bugs[0].name
        );
        planted.push_str(&source[copied..start]);
        planted.push('(');
        for Bug { name, plant, .. } in bugs {
            planted.push_str(&format!(
                "if ::std::env::var_os({VARIABLE:?}).is_some_and(|bug| bug == {name:?}) {{ {plant} }} else "
            ));
        }
        planted.push_str(&format!("{{ {find} }})"));
        copied = start + find.len();
    }
    planted.push_str(&source[copied..]);
    Ok(planted)
}

/// The files Git knows of or would add, relative to `root`.
fn sources(root: &Path) -> Result<BTreeSet<PathBuf>> {
    let output = Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(root)
        .output()
        .context("cannot run git")?;
    ensure!(output.status.success(), "git ls-files failed");
    let files = String::from_utf8(output.stdout)?;
    Ok(files
        .split('\0')
        .map(PathBuf::from)
        .filter(|file| root.join(file).is_file())
        .collect())
}

/// Copies the workspace and puts the bugs of `beds` into the copy, which have to be all of them,
/// also to try out one: they sleep, and Cargo builds nothing again for the next one.
fn copy_with_bugs(root: &Path, copy: &Path, beds: &[Bed]) -> Result<()> {
    let files = by_file(beds);
    copy_sources(root, copy, |file| files.contains_key(file))?;
    for (file, bugs) in &files {
        let source = fs::read_to_string(root.join(file))
            .with_context(|| format!("cannot read {}", file.display()))?;
        let planted = plant(&source, bugs).with_context(|| file.display().to_string())?;
        write_if_changed(&copy.join(file), planted.as_bytes())?;
    }
    Ok(())
}

/// Copies the workspace without the files that are `planted`. What is the same already stays
/// untouched, so that Cargo builds again only what changed.
fn copy_sources(root: &Path, copy: &Path, planted: impl Fn(&Path) -> bool) -> Result<()> {
    let version = files::workspace_version(&fs::read_to_string(root.join("Cargo.toml"))?)?;
    let selected = sources(root)?;
    let inventory = copy.with_extension("json");
    match fs::read(&inventory) {
        Ok(bytes) => {
            let previous = serde_json::from_slice::<BTreeSet<PathBuf>>(&bytes)?;
            remove_stale(copy, previous.difference(&selected))?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    // Record even a partial copy if a later read or write fails.
    write_if_changed(&inventory, &serde_json::to_vec(&selected)?)?;
    for file in selected {
        // Those get their bugs, and are written once with them.
        if !planted(&file) {
            let mut content = fs::read(root.join(&file))?;
            if is_shared(&file) && file.starts_with("crates") && file.ends_with("Cargo.toml") {
                let manifest = String::from_utf8(content)?;
                content = files::with_own_version(&manifest, &version)
                    .with_context(|| file.display().to_string())?
                    .into_bytes();
            }
            write_if_changed(&copy.join(&file), &content)?;
        }
        if is_shared(&file) {
            same_age(&root.join(&file), &copy.join(&file))?;
        }
    }
    Ok(())
}

/// Gives the copy of a file the modification time of the original. Cargo takes the vendored crates
/// of the copy for those of the workspace, which are built already, unless a file of theirs is
/// newer than that build: then it compiles them again, and everything above them, such as the whole
/// Matrix SDK. The same goes for those of ours in [`SHARED`]; the others have another version in the
/// copy and are built in any case.
fn same_age(original: &Path, copy: &Path) -> Result<()> {
    let modified = fs::metadata(original)?.modified()?;
    if fs::metadata(copy)?.modified()? != modified {
        File::options()
            .write(true)
            .open(copy)
            .and_then(|file| file.set_modified(modified))
            .with_context(|| format!("cannot set the time of {}", copy.display()))?;
    }
    Ok(())
}

/// Whether the workspace's build and the copy's share what Cargo makes of `file`: a file of a
/// vendored crate, or of one in [`SHARED`].
fn is_shared(file: &Path) -> bool {
    file.starts_with("vendor")
        || SHARED
            .iter()
            .any(|name| file.starts_with(Path::new("crates").join(name)))
}

/// Remove only files we copied. Empty directories can still match workspace globs
/// (vendor/*), or stand in the way of a file that takes their place.
fn remove_stale<'a>(copy: &Path, stale: impl Iterator<Item = &'a PathBuf>) -> Result<()> {
    for file in stale {
        ensure!(
            file.components()
                .all(|part| matches!(part, std::path::Component::Normal(_))),
            "invalid source path: {}",
            file.display()
        );
        let path = copy.join(file);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        for directory in path.ancestors().skip(1).take_while(|dir| *dir != copy) {
            match fs::remove_dir(directory) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) if error.kind() == std::io::ErrorKind::DirectoryNotEmpty => break,
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(())
}

fn write_if_changed(file: &Path, content: &[u8]) -> Result<()> {
    if fs::read(file).is_ok_and(|old| old == content) {
        return Ok(());
    }
    fs::create_dir_all(file.parent().context("a file has a directory")?)?;
    fs::write(file, content).with_context(|| format!("cannot write {}", file.display()))
}

/// Builds the unit tests of the copy and returns their executables by package. The whole
/// workspace, so that the dependencies have the features they were already built with.
fn build(copy: &Path, target: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command
        .args(["test", "--workspace", "--lib", "--no-run", "--locked"])
        // A program without a library that has specs of its own.
        .args(["--bin", "diddy-ios"])
        .args(["--profile", "ci", "--message-format", "json"])
        .env("CARGO_TARGET_DIR", target)
        .current_dir(copy)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    // `cargo run` describes this program there. The build script of `ring` looks at it, and
    // everything that uses TLS would be built again.
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if text.starts_with("CARGO_PKG_") || text.starts_with("CARGO_MANIFEST_") {
            command.env_remove(&name);
        }
    }
    let mut cargo = command.spawn().context("cannot run cargo")?;
    let messages = BufReader::new(cargo.stdout.take().context("cargo has no output")?);
    let mut binaries = BTreeMap::new();
    for line in messages.lines() {
        let Ok(message) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        // Warnings are about the planted code: nobody reads it.
        if message["message"]["level"] == "error" {
            eprintln!(
                "{}",
                message["message"]["rendered"].as_str().unwrap_or_default()
            );
        }
        if let (Some(name), Some(executable)) = (
            message["target"]["name"].as_str(),
            message["executable"].as_str(),
        ) {
            // The library `diddy_core` of the package `diddy-core`.
            binaries.insert(name.replace('_', "-"), PathBuf::from(executable));
        }
    }
    ensure!(
        cargo.wait()?.success(),
        "the sources with the planted bugs do not build"
    );
    Ok(binaries)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::*;

    fn bug(name: &str, find: &str, plant: &str) -> Bug {
        Bug {
            name: name.into(),
            file: "lib.rs".into(),
            find: find.into(),
            plant: plant.into(),
            rule: "a rule".into(),
        }
    }

    fn root() -> &'static Path {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent();
        crates.and_then(Path::parent).expect("the workspace")
    }

    #[test]
    fn bugs_sleep_until_they_are_named() {
        let (a, b, c) = (
            bug("a", "x < 3", "true"),
            bug("b", "x < 3", "false"),
            bug("c", "f()", "()"),
        );
        let planted = plant("if x < 3 { f(); }", &[&a, &b, &c]).unwrap();
        let asks = |name: &str| {
            format!(
                r#"if ::std::env::var_os("DIDDY_PLANTED_BUG").is_some_and(|bug| bug == "{name}")"#
            )
        };
        assert_eq!(
            planted,
            format!(
                "if ({} {{ true }} else {} {{ false }} else {{ x < 3 }}) {{ ({} {{ () }} else {{ f() }}); }}",
                asks("a"),
                asks("b"),
                asks("c")
            )
        );
    }

    #[test]
    fn a_bug_needs_one_place_of_its_own() {
        for (source, bugs) in [
            ("nothing", vec![bug("a", "x", "y")]),
            ("x x", vec![bug("a", "x", "y")]),
            ("xyz", vec![bug("a", "xy", "1"), bug("b", "yz", "2")]),
            ("xyz", vec![bug("a", "xy", "1"), bug("b", "xyz", "2")]),
        ] {
            assert!(
                plant(source, &bugs.iter().collect::<Vec<_>>()).is_err(),
                "{source}"
            );
        }
    }

    #[test]
    fn one_bug_is_tried_out_in_a_copy_with_every_file() {
        let root = std::env::temp_dir().join(format!("diddy-one-bug-{}", std::process::id()));
        let write = |file: &str, content: &str| {
            write_if_changed(&root.join(file), content.as_bytes()).unwrap();
        };
        write("Cargo.toml", "[workspace.package]\nversion = \"1.0.0\"\n");
        write("crates/a/src/lib.rs", "mod life;\nmod other;\n");
        write("crates/a/src/life.rs", "x < 3");
        write("crates/a/src/other.rs", "y < 3");
        write("crates/a/src/plain.rs", "z");
        let git = Command::new("git").arg("init").current_dir(&root).output();
        assert!(git.unwrap().status.success());

        let list = |module: &str, name: &str, find: &str| {
            let bug = Bug {
                file: format!("{module}.rs"),
                ..bug(name, find, "true")
            };
            let file = format!("crates/a/src/{module}/bugs.toml");
            bed(Path::new(&file), vec![bug]).unwrap()
        };
        let all = [list("life", "a", "x < 3"), list("other", "b", "y < 3")];
        let one = chosen(&all, Some("b")).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].bugs[0].name, "b");
        assert_eq!(chosen(&all, None).unwrap().len(), 2);
        assert!(chosen(&all, Some("c")).is_err());

        let copy = root.join("target/planted-sources");
        copy_with_bugs(&root, &copy, &all).unwrap();
        let read = |file: &str| fs::read_to_string(copy.join("crates/a/src").join(file)).unwrap();
        assert!(read("life.rs").contains(r#""a""#));
        assert!(read("other.rs").contains(r#""b""#));
        assert_eq!(read("plain.rs"), "z");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reused_copy_follows_git_selection_and_file_replacements() {
        let root = std::env::temp_dir().join(format!("diddy-stale-{}", std::process::id()));
        let copy = root.join("target/planted-sources");
        let write = |file: &str, content: &str| {
            write_if_changed(&root.join(file), content.as_bytes()).unwrap();
        };
        write("Cargo.toml", "[workspace.package]\nversion = \"1.0.0\"\n");
        write(".gitignore", "/target\n");
        write("assets/icon", "icon");
        write("crates/local.rs", "local");
        write("vendor/gone/Cargo.toml", "");
        write("vendor/gone/src/lib.rs", "");
        write("assets/item", "file");
        assert!(
            Command::new("git")
                .arg("init")
                .current_dir(&root)
                .output()
                .unwrap()
                .status
                .success()
        );
        let sync = || copy_with_bugs(&root, &copy, &[]).unwrap();
        sync();
        for file in [
            "assets/icon",
            "crates/local.rs",
            "assets/item",
            "vendor/gone/src/lib.rs",
        ] {
            assert!(copy.join(file).is_file());
        }
        let manifest = copy.join("Cargo.toml");
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(946_684_800);
        File::options()
            .write(true)
            .open(&manifest)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let cache = copy.join("assets/cache");
        write_if_changed(&cache, b"keep").unwrap();

        fs::remove_file(root.join("assets/icon")).unwrap();
        fs::remove_dir_all(root.join("vendor/gone")).unwrap();
        write(".gitignore", "/target\n/crates/local.rs\n");
        sync();
        assert!(!copy.join("assets/icon").exists());
        assert!(!copy.join("vendor/gone").exists());
        assert!(root.join("crates/local.rs").is_file());
        assert!(!copy.join("crates/local.rs").exists());

        fs::remove_file(root.join("assets/item")).unwrap();
        write("assets/item/child", "child");
        sync();
        assert_eq!(fs::read(copy.join("assets/item/child")).unwrap(), b"child");
        fs::remove_dir_all(root.join("assets/item")).unwrap();
        write("assets/item", "again");
        sync();
        assert_eq!(fs::read(copy.join("assets/item")).unwrap(), b"again");
        assert_eq!(fs::read(cache).unwrap(), b"keep");
        assert_eq!(fs::metadata(manifest).unwrap().modified().unwrap(), old);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_tests_of_a_list_are_the_spec_next_to_it() {
        let bed = bed(
            Path::new("crates/diddy-ui/src/views/call/bugs.toml"),
            Vec::new(),
        )
        .unwrap();
        assert_eq!(
            (bed.package.as_str(), bed.tests.as_str()),
            ("diddy-ui", "views::call::spec::")
        );
        assert!(super::bed(Path::new("crates/xtask/bugs.toml"), Vec::new()).is_err());
    }

    #[test]
    fn what_can_change_the_bugs_that_are_found() {
        let list = Path::new("crates/diddy-ui/src/views/call/bugs.toml");
        let beds = [bed(list, vec![bug("a", "x", "y")]).unwrap()];
        for file in [
            "crates/diddy-ui/src/views/call/bugs.toml",
            "crates/diddy-ui/src/views/call/words.rs",
            "crates/diddy-ui/src/views/call.rs",
            // Gets the bug.
            "crates/diddy-ui/src/lib.rs",
            "crates/diddy-spec/src/search.rs",
            // A new one, or one that is gone.
            "crates/diddy-new/src/model/spec.rs",
        ] {
            assert!(concerns(&beds, file), "{file}");
        }
        for file in [
            "crates/diddy-ui/src/views/call_bar.rs",
            "crates/diddy-core/src/lib.rs",
            "assets/icons/call.svg",
        ] {
            assert!(!concerns(&beds, file), "{file}");
        }
    }

    #[test]
    fn our_crates_are_built_again_when_another_checkout_planted_last() {
        let directory = std::env::temp_dir().join(format!("diddy-turns-{}", std::process::id()));
        let (copy, target) = (directory.join("copy"), directory.join("target"));
        let (ours, vendored) = (copy.join("crates/a/lib.rs"), copy.join("vendor/b/lib.rs"));
        let shared = copy.join("crates").join(SHARED[0]).join("lib.rs");
        for file in [&ours, &vendored, &shared] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "").unwrap();
        }
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        // Whether the turn of `root` makes our crates look new. The vendored ones never do, nor
        // what they need of ours.
        let renews = |root: &str| {
            for file in [&ours, &vendored, &shared] {
                let file = File::options().write(true).open(file).unwrap();
                file.set_modified(old).unwrap();
            }
            take_turn(Path::new(root), &copy, &target).unwrap();
            let modified = |file: &Path| fs::metadata(file).unwrap().modified().unwrap();
            assert_eq!([modified(&vendored), modified(&shared)], [old; 2]);
            modified(&ours) != old
        };
        assert!(renews("/first"));
        assert!(!renews("/first"));
        assert!(renews("/b"));
        assert!(renews("/first"));
        fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn reads_the_broken_rules() {
        let output = "ok\n✗ b\n    □ b\n✗ a\n    1. x\n✗ b\n";
        assert_eq!(broken_rules(output), ["a", "b"]);
    }

    /// The dependency tables of a manifest, for every platform.
    fn dependencies(manifest: &Path, kinds: &[&str]) -> Vec<(String, toml::Value)> {
        let text = fs::read_to_string(manifest).unwrap();
        let manifest: toml::Table = toml::from_str(&text).unwrap();
        let targets = manifest.get("target").and_then(toml::Value::as_table);
        let targets = targets.into_iter().flat_map(toml::Table::values);
        std::iter::once(&manifest)
            .chain(targets.filter_map(toml::Value::as_table))
            .flat_map(|table| kinds.iter().filter_map(|kind| table.get(*kind)?.as_table()))
            .flatten()
            .map(|(name, entry)| (name.clone(), entry.clone()))
            .collect()
    }

    /// Keeps [`SHARED`] honest.
    #[test]
    fn shared_names_what_the_vendored_crates_need_of_ours() {
        let built = ["dependencies", "build-dependencies"];
        for vendored in fs::read_dir(root().join("vendor")).unwrap() {
            let manifest = vendored.unwrap().path().join("Cargo.toml");
            if !manifest.is_file() {
                continue;
            }
            for (_, entry) in dependencies(&manifest, &[built[0], built[1], "dev-dependencies"]) {
                let path = entry.get("path").and_then(toml::Value::as_str);
                if let Some(name) = path.and_then(|path| path.strip_prefix("../../crates/")) {
                    assert!(SHARED.contains(&name), "{name} is missing in SHARED");
                }
            }
        }
        for shared in SHARED {
            let manifest = root().join("crates").join(shared).join("Cargo.toml");
            for (name, _) in dependencies(&manifest, &built) {
                assert!(
                    !root().join("crates").join(&name).is_dir() || SHARED.contains(&name.as_str()),
                    "{shared} needs {name}, which is missing in SHARED"
                );
            }
        }
        for file in by_file(&beds(root()).unwrap()).keys() {
            assert!(!is_shared(file), "a bug is planted into {}", file.display());
        }
        assert!(is_shared(Path::new("crates/diddy-to-device/src/lib.rs")));
        assert!(is_shared(Path::new("vendor/ruma-html/src/lib.rs")));
        assert!(!is_shared(Path::new("crates/diddy-ui/src/lib.rs")));
    }

    /// Or Cargo builds the vendored crates again, and everything that depends on them.
    #[test]
    fn a_copied_file_is_as_old_as_the_original() {
        let directory = std::env::temp_dir().join(format!("diddy-same-age-{}", std::process::id()));
        let (original, copy) = (directory.join("original.rs"), directory.join("copy.rs"));
        write_if_changed(&original, b"a").unwrap();
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(946_684_800);
        let file = File::options().write(true).open(&original).unwrap();
        file.set_modified(old).unwrap();
        drop(file);
        write_if_changed(&copy, b"a").unwrap();
        same_age(&original, &copy).unwrap();
        assert_eq!(fs::metadata(&copy).unwrap().modified().unwrap(), old);
        fs::remove_dir_all(directory).unwrap();
    }

    /// Without building: a changed source file must not leave a bug without its place.
    #[test]
    fn every_bug_of_the_workspace_can_be_planted() {
        let beds = beds(root()).unwrap();
        assert!(!beds.is_empty());
        for (file, bugs) in by_file(&beds) {
            // Git may check out Windows line ends.
            let source = fs::read_to_string(root().join(&file))
                .unwrap()
                .replace("\r\n", "\n");
            plant(&source, &bugs).unwrap_or_else(|error| panic!("{}: {error:#}", file.display()));
        }
    }
}
