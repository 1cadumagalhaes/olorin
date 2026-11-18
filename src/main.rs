use std::process::ExitCode;

fn main() -> ExitCode {
    olorin::run_cli(std::env::args_os().collect())
}
