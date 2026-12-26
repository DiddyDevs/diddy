//! `cargo xtask test`: runs every test of the workspace, as `cargo test --workspace --locked
//! --profile ci` does, but several test programs at a time.
//!
//! Cargo runs them one after the other. Each has threads for its own tests, but most end with one
//! long test that keeps a single core busy while the next program waits. Here a few programs run
//! at once. The programs, their working directories and the documentation tests are Cargo's.

use std::{
    env,
    io::{BufRead as _, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::Instant,
};

use anyhow::{Context, Result, ensure};
use serde_json::Value;

/// They re-export a crate of the same name, and rustdoc cannot tell the two apart. Naming them
/// ignores the `doctest = false` of their manifests, so they have to be left out.
const NO_DOCUMENTATION_TESTS: [&str; 2] = ["matrix-sdk", "matrix-sdk-ui"];

/// These take longest, so they go first: whatever starts last is what the run waits for. The second
/// one plays on the real clock and mostly sleeps.
const LONGEST: [&str; 2] = ["diddy-core lib diddy_core", "diddy-plugins test games"];

/// A test program that Cargo built.
#[derive(Debug, PartialEq, Eq)]
struct Program {
    name: String,
    executable: PathBuf,
    /// Where Cargo runs it: the directory of its package.
    directory: PathBuf,
}

pub fn run(root: &Path) -> Result<()> {
    let mut jobs = vec![("documentation tests".to_owned(), documentation_tests(root))];
    let mut programs = build(root)?;
    programs.sort_by_key(|program| place(&program.name));
    for program in programs {
        let mut command = Command::new(&program.executable);
        command
            .current_dir(&program.directory)
            .env("CARGO", cargo())
            .env("CARGO_MANIFEST_DIR", &program.directory);
        jobs.push((program.name, command));
    }
    let total = jobs.len();
    ensure!(total > 1, "The workspace has no tests.");
    // Each program has a thread per core for its tests. One more for the one that sleeps.
    let workers = std::thread::available_parallelism().map_or(1, |cores| cores.get() / 2 + 1);
    let jobs = Mutex::new(jobs.into_iter());
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let job = jobs.lock().expect("no worker panics").next();
                    let Some((name, command)) = job else {
                        break;
                    };
                    if !run_one(&name, command) {
                        failed.lock().expect("no worker panics").push(name);
                    }
                }
            });
        }
    });
    let failed = failed.into_inner().expect("no worker panics");
    ensure!(failed.is_empty(), "Failed: {}.", failed.join(", "));
    println!("All {total} test programs passed.");
    Ok(())
}

/// Where a program stands in the order they start in. Those with the same place keep Cargo's.
fn place(name: &str) -> usize {
    let longest = LONGEST.iter().position(|long| *long == name);
    longest.unwrap_or(LONGEST.len())
}

/// Runs one job and prints what it said in one piece, so that programs do not mix.
fn run_one(name: &str, mut command: Command) -> bool {
    let start = Instant::now();
    let output = command.stdin(Stdio::null()).output();
    let seconds = start.elapsed().as_secs_f32();
    match output {
        Ok(output) => {
            println!(
                "\n     Ran {name} in {seconds:.1}s: {}\n{}{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            output.status.success()
        }
        Err(error) => {
            println!("\n     Cannot run {name}: {error}");
            false
        }
    }
}

fn cargo() -> std::ffi::OsString {
    env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

fn cargo_test(root: &Path) -> Command {
    let mut command = Command::new(cargo());
    command
        .args(["test", "--workspace", "--locked", "--profile", "ci"])
        .current_dir(root);
    // `cargo run` describes this program there. The build script of `ring` looks at it, and
    // everything that uses TLS would be built again.
    for (name, _) in env::vars_os() {
        let text = name.to_string_lossy();
        if text.starts_with("CARGO_PKG_") || text.starts_with("CARGO_MANIFEST_") {
            command.env_remove(&name);
        }
    }
    command
}

fn documentation_tests(root: &Path) -> Command {
    let mut command = cargo_test(root);
    command.arg("--doc");
    for package in NO_DOCUMENTATION_TESTS {
        command.args(["--exclude", package]);
    }
    command
}

/// Builds the test programs of the workspace.
fn build(root: &Path) -> Result<Vec<Program>> {
    let mut cargo = cargo_test(root)
        .args(["--no-run", "--message-format", "json-render-diagnostics"])
        .stdout(Stdio::piped())
        .spawn()
        .context("cannot run cargo")?;
    let messages = BufReader::new(cargo.stdout.take().context("cargo has no output")?);
    let mut programs = Vec::new();
    for line in messages.lines() {
        programs.extend(program(&line?));
    }
    ensure!(cargo.wait()?.success(), "the tests do not build");
    Ok(programs)
}

/// The test program that a message of Cargo announces. Programs it builds for tests to run, such
/// as `xtask` itself, are none.
fn program(message: &str) -> Option<Program> {
    let message: Value = serde_json::from_str(message).ok()?;
    if message["profile"]["test"] != true {
        return None;
    }
    let directory = Path::new(message["manifest_path"].as_str()?).parent()?;
    let package = directory.file_name()?.to_str()?;
    let target = &message["target"];
    Some(Program {
        name: format!(
            "{package} {} {}",
            target["kind"][0].as_str()?,
            target["name"].as_str()?
        ),
        executable: message["executable"].as_str()?.into(),
        directory: directory.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(test: bool, executable: &str) -> String {
        format!(
            r#"{{"reason":"compiler-artifact","manifest_path":"/d/crates/diddy-core/Cargo.toml",
            "target":{{"kind":["test"],"name":"german"}},"profile":{{"test":{test}}},
            "executable":{executable}}}"#
        )
    }

    #[test]
    fn the_longest_programs_start_first() {
        let mut names = ["a lib a", LONGEST[1], "b lib b", LONGEST[0]];
        names.sort_by_key(|name| place(name));
        assert_eq!(names, [LONGEST[0], LONGEST[1], "a lib a", "b lib b"]);
    }

    #[test]
    fn runs_test_programs_where_cargo_does() {
        assert_eq!(
            program(&message(true, r#""/d/target/german-1a""#)),
            Some(Program {
                name: "diddy-core test german".into(),
                executable: "/d/target/german-1a".into(),
                directory: "/d/crates/diddy-core".into(),
            })
        );
    }

    #[test]
    fn libraries_programs_and_other_messages_are_no_tests() {
        for message in [
            message(false, r#""/d/target/diddy""#),
            message(true, "null"),
            r#"{"reason":"build-finished","success":true}"#.into(),
            "warning: not JSON".into(),
        ] {
            assert_eq!(program(&message), None, "{message}");
        }
    }
}
