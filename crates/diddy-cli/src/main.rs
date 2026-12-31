//! Diddy for computers without a desktop. The desktop app has the same commands.

use std::process::ExitCode;

fn main() -> ExitCode {
    diddy_cli::cli::main(diddy_cli::link::Flavor::Slim, std::env::args_os().collect())
}
