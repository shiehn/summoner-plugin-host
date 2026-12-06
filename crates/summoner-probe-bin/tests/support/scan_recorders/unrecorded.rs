use std::path::Path;
use std::process::{Command, Output};

pub(super) fn run(
    command: &mut Command,
    _bundle: &Path,
    _home: &Path,
    _allowed: &[&str],
) -> Output {
    command.output().unwrap()
}
