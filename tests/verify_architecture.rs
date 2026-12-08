//! Trust Model B boundary: `verify run` is the only path that spawns a
//! process, and read-only status/gate code never fingerprints, parses TOML or
//! touches the runner module.
//!
//! These assertions inspect the source tree, not runtime behaviour: the
//! boundary is a property of the module graph, so a future refactor that wires
//! the runner into `status` or `gate` must fail here even if its own tests pass.

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(relative: &str) -> String {
    let path = repo_root().join(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

/// Every source file below `src/`, as `(relative path, contents)`.
fn sources() -> Vec<(String, String)> {
    fn walk(root: &Path, directory: &Path, found: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(directory).expect("read src directory") {
            let entry = entry.expect("src entry");
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, found);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                let relative = path
                    .strip_prefix(root)
                    .expect("source under the crate root")
                    .to_string_lossy()
                    .replace('\\', "/");
                found.push((
                    relative,
                    std::fs::read_to_string(&path).expect("read source"),
                ));
            }
        }
    }
    let root = repo_root();
    let mut found = Vec::new();
    walk(&root, &root.join("src"), &mut found);
    found.sort_by(|left, right| left.0.cmp(&right.0));
    found
}

#[test]
fn status_and_gate_paths_never_link_the_runner_or_fingerprint() {
    for forbidden in ["src/status.rs", "src/storage/status.rs"] {
        let source = read(forbidden);
        for needle in [
            "verify::runner",
            "runner::",
            "verify::fingerprint",
            "fingerprint::",
        ] {
            assert!(
                !source.contains(needle),
                "{forbidden} must stay read-only: found `{needle}`"
            );
        }
        assert!(
            !source.contains("std::process::Command"),
            "{forbidden} must never spawn a subprocess"
        );
        assert!(
            !source.contains("toml::"),
            "{forbidden} must read persisted facts, never config TOML"
        );
    }
}

#[test]
fn only_the_verify_run_dispatch_reaches_runner_code() {
    let mut call_sites = Vec::new();
    for (path, source) in sources() {
        if path == "src/verify/runner.rs" {
            continue;
        }
        for (line_number, line) in source.lines().enumerate() {
            if line.contains("verify::runner::")
                || line.contains("runner::spawn")
                || line.contains("runner::prepare")
            {
                call_sites.push((path.clone(), line_number + 1, line.trim().to_owned()));
            }
        }
    }
    assert!(
        !call_sites.is_empty(),
        "the architecture test is vacuous: no runner call site was found"
    );
    for (path, line, text) in &call_sites {
        assert_eq!(
            path, "src/cli/mod.rs",
            "runner code leaked outside CLI dispatch: {path}:{line}: {text}"
        );
    }

    let cli = read("src/cli/mod.rs");
    let verify_run_start = cli
        .find("fn verify_run(")
        .expect("the explicit run handler exists");
    let next_handler = cli[verify_run_start + 1..]
        .find("\nfn ")
        .map(|offset| verify_run_start + 1 + offset)
        .unwrap_or(cli.len());
    let handler = &cli[verify_run_start..next_handler];
    for (path, line, text) in &call_sites {
        assert_eq!(path, "src/cli/mod.rs");
        let offset = cli
            .lines()
            .take(line.saturating_sub(1))
            .map(|line| line.len() + 1)
            .sum::<usize>();
        assert!(
            offset >= verify_run_start && offset < next_handler,
            "runner call outside fn verify_run: {path}:{line}: {text}"
        );
        assert!(
            handler.contains(text),
            "stale architecture test line: {text}"
        );
    }

    // The handler itself is reached from exactly one dispatch arm.
    assert_eq!(
        cli.matches("verify_run(args,").count(),
        1,
        "verify_run must have exactly one dispatch call site"
    );
    let dispatch = cli
        .find("VerifyCommand::Run(args) => verify_run(args,")
        .expect("the Verify::Run dispatch arm must call verify_run directly");
    let arm = &cli[dispatch..dispatch + 240];
    assert!(
        arm.contains("verify_run(args,"),
        "the Verify::Run arm must be the only entry into the runner handler"
    );
}

#[test]
fn verify_module_keeps_the_runner_private() {
    let module = read("src/verify/mod.rs");
    assert!(
        module.contains("mod runner;") || !module.contains("pub mod runner"),
        "runner must stay a private module of verify"
    );
    assert!(
        !module.contains("pub use runner"),
        "runner must not be re-exported from the crate"
    );
    let runner = read("src/verify/runner.rs");
    assert!(
        !runner.contains("pub fn spawn") && !runner.contains("pub struct Running"),
        "runner items must be pub(crate), never part of the public API"
    );
}
