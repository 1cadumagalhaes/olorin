//! Phase 7 (`v0.4`) — strict `.olorin/config.toml` declaration contract.
//!
//! Every case is filesystem-only and runs in its own throwaway sandbox: the
//! loader opens no database, spawns no process and writes nothing beyond the
//! declaration file itself. The `olor config …` cases at the end run the real
//! binary with a **poisoned `--db-path`** (an existing directory), which is the
//! "configuration is SQLite-independent" proof: a path SQLite could never open
//! cannot affect a read-only configuration command.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::Value;
use sha2::{Digest, Sha256};

use olorin::config::{self, LoadedConfig};
use olorin::error::{ErrorCode, OlorError};

// ---------------------------------------------------------------------------
// Sandbox
// ---------------------------------------------------------------------------

static SANDBOX_COUNTER: AtomicU32 = AtomicU32::new(0);

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let unique = SANDBOX_COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "olorin-config-{label}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("sandbox root");
        Self { root }
    }

    fn path(&self) -> &Path {
        &self.root
    }

    fn text(&self, path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    fn config_path(&self) -> PathBuf {
        self.root.join(config::CONFIG_FILE_RELATIVE)
    }

    fn write(&self, text: &str) {
        let path = self.config_path();
        fs::create_dir_all(path.parent().expect("config parent")).expect("config directory");
        fs::write(&path, text.as_bytes()).expect("config write");
    }

    fn load(&self) -> Result<Option<LoadedConfig>, OlorError> {
        LoadedConfig::load(&self.root)
    }

    /// Load a configuration that must be accepted.
    fn accept(&self, text: &str) -> LoadedConfig {
        self.write(text);
        self.load()
            .expect("configuration loads")
            .expect("configuration is present")
    }

    /// Load a configuration that must be rejected.
    fn reject(&self, text: &str) -> OlorError {
        self.write(text);
        self.load().expect_err("configuration is rejected")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

fn detail<'a>(error: &'a OlorError, key: &str) -> Option<&'a str> {
    error.details().get(key).and_then(Value::as_str)
}

/// A malformed configuration is always a `usage` failure (exit 2) that names
/// the offending field and, where the schema distinguishes it, the reason.
fn assert_usage(error: &OlorError, expected_field: &str, expected_reason: &str) {
    assert_eq!(
        error.code(),
        ErrorCode::Usage,
        "unexpected error: {error:?}"
    );
    assert_eq!(
        detail(error, "field"),
        Some(expected_field),
        "unexpected field for: {error:?}"
    );
    assert_eq!(
        detail(error, "reason"),
        Some(expected_reason),
        "unexpected reason for: {error:?}"
    );
}

fn replaced(text: &str, from: &str, to: &str) -> String {
    assert!(text.contains(from), "mutation anchor {from:?} missing");
    text.replacen(from, to, 1)
}

fn inserted_after(text: &str, anchor: &str, addition: &str) -> String {
    assert!(text.contains(anchor), "mutation anchor {anchor:?} missing");
    text.replacen(anchor, &format!("{anchor}{addition}"), 1)
}

/// Minimal TOML string literal for an arbitrary value.
fn toml_string(value: &str) -> String {
    let mut out = String::from("\"");
    for character in value.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            character if (character as u32) < 0x20 || character == '\u{7f}' => {
                out.push_str(&format!("\\u{:04X}", character as u32));
            }
            character => out.push(character),
        }
    }
    out.push('"');
    out
}

fn single_verifier(body: &str) -> String {
    format!("config_version = 1\n\n[verifiers.probe]\n{body}")
}

fn cwd_config(value: &str) -> String {
    format!(
        "config_version = 1\n\n[verifiers.probe]\nargv = [\"probe\"]\ncwd = {}\n",
        toml_string(value)
    )
}

fn scope_config(value: &str) -> String {
    format!(
        "config_version = 1\n\n[verifiers.probe]\nargv = [\"probe\"]\ninput_scope = [{}]\n",
        toml_string(value)
    )
}

/// Every regular file below `root`, as `/`-relative paths, sorted.
fn files_under(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory).expect("read dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push(
                    path.strip_prefix(root)
                        .expect("relative path")
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    found.sort();
    found
}

/// No state database and no declaration file may appear inside the sandbox.
fn assert_no_storage(sandbox: &Sandbox) {
    let files = files_under(sandbox.path());
    assert!(
        !files.iter().any(|file| file.contains(".sqlite3")),
        "no SQLite file may be created: {files:?}"
    );
    assert!(
        !files.iter().any(|file| file.starts_with(".olorin/")),
        "no declaration file may be created: {files:?}"
    );
    assert!(
        !sandbox.path().join("state-home").join("olorin").exists(),
        "no <state_root>/olorin directory may be created"
    );
}

/// The declared verifier set and its digests never depend on file layout.
fn capture_json(loaded: &LoadedConfig, template: Option<&str>) -> Value {
    let (_, capture) = loaded
        .task_policy_capture(template, Default::default())
        .expect("capture resolves")
        .expect("template selected");
    serde_json::json!({
        "graph": capture.resolved_graph,
        "policy": capture.resolved_policy,
    })
}

// ---------------------------------------------------------------------------
// The fixture: one complete, valid declaration file.
// ---------------------------------------------------------------------------

const BASE: &str = r#"config_version = 1

[workflow]
default = "standard"

[roles.reviewer]
kind = "human"
description = "release reviewer"

[workflows.standard]
summary = "implement then verify"

[[workflows.standard.stages]]
key = "implement"
title = "Implement the change"
required = true

[[workflows.standard.stages]]
key = "verify"
title = "Verify the change"
required = true

[[workflows.standard.dependencies]]
stage = "verify"
depends_on = "implement"

[workflows.standard.policy]
require_exploration_complete = ["test"]
allow_import = ["test"]
allow_agent_assertion = ["lint"]
reuse = { test = "unchanged_inputs" }

[workflows.standard.policy.required_verifiers]
verify = ["test", "lint"]

[workflows.standard.policy.minimum_class]
test = "bounded_check"

[workflows.standard.policy.review]
mode = "opt_in"
role = "reviewer"
stage_key = "verify"

[[workflows.spike.stages]]
key = "probe"
title = "Probe the change"
required = false

[verifiers.test]
revision = 1
argv = ["cargo", "test", "--locked"]
cwd = "."
env_allowlist = ["PATH", "CARGO_HOME"]
timeout_ms = 600000
max_output_bytes = 2097152
protocol = "cargo_json"
verification_class = "bounded_check"
require_complete = true
input_scope = ["src", "tests"]
success_exit_codes = [0]
stable_identity = true
baseline_policy = "no_new_findings"

[verifiers.lint]
revision = 1
argv = ["cargo", "clippy", "--all-targets", "--", "-D", "warnings"]
cwd = "."
timeout_ms = 120000
protocol = "raw_exit"
require_complete = false
input_scope = ["src"]
success_exit_codes = [0, 1]

[verifiers.unused]
argv = ["true"]

[[waivers.allowed]]
verifier = "lint"
stage = "verify"
scope = "src/lib.rs"
require_expiry = true
max_duration_ms = 86400000
"#;

// ---------------------------------------------------------------------------
// Absence and result shapes
// ---------------------------------------------------------------------------

#[test]
fn absent_configuration_is_ad_hoc_and_writes_nothing() {
    let sandbox = Sandbox::new("absent");
    assert!(sandbox.load().expect("load succeeds").is_none());
    assert_eq!(files_under(sandbox.path()), Vec::<String>::new());

    let validate = serde_json::to_value(config::absent_validate_result(sandbox.path()))
        .expect("validate result serializes");
    assert_eq!(
        validate,
        serde_json::json!({
            "configured": false,
            "path": sandbox.config_path().to_string_lossy(),
            "config_version": 1,
            "workflow_count": 0,
            "verifier_count": 0,
            "warnings": [],
        })
    );

    let effective = serde_json::to_value(config::absent_effective_result())
        .expect("effective result serializes");
    assert_eq!(
        effective,
        serde_json::json!({
            "configured": false,
            "config_version": 1,
            "source": "none",
            "mode": "ad_hoc",
        })
    );
}

#[test]
fn valid_configuration_loads_and_creates_nothing_else() {
    let sandbox = Sandbox::new("valid");
    let loaded = sandbox.accept(BASE);
    assert_eq!(loaded.config.config_version, 1);
    assert_eq!(loaded.config.workflows.len(), 2);
    assert_eq!(loaded.config.verifiers.len(), 3);
    assert_eq!(loaded.config.roles.len(), 1);
    assert_eq!(loaded.config.waivers.allowed.len(), 1);
    assert_eq!(loaded.digest, sha256(BASE.as_bytes()));
    assert_eq!(loaded.raw_bytes, BASE.as_bytes());
    assert_eq!(loaded.path, sandbox.config_path());
    // The loader never creates storage, telemetry or artifact state.
    assert_eq!(
        files_under(sandbox.path()),
        vec![".olorin/config.toml".to_owned()]
    );
}

// ---------------------------------------------------------------------------
// Unknown keys, at every depth, including vector elements
// ---------------------------------------------------------------------------

#[test]
fn unknown_keys_report_stable_field_paths_at_every_depth() {
    let sandbox = Sandbox::new("unknown-keys");
    let cases: Vec<(String, &str)> = vec![
        (
            inserted_after(BASE, "config_version = 1\n", "temperature = 21\n"),
            "temperature",
        ),
        (
            inserted_after(BASE, "[workflow]\n", "extra = 1\n"),
            "workflow.extra",
        ),
        (
            inserted_after(BASE, "[roles.reviewer]\n", "extra = 1\n"),
            "roles.reviewer.extra",
        ),
        (
            inserted_after(BASE, "[workflows.standard]\n", "extra = 1\n"),
            "workflows.standard.extra",
        ),
        (
            inserted_after(BASE, "[workflows.standard.policy]\n", "extra = 1\n"),
            "workflows.standard.policy.extra",
        ),
        (
            inserted_after(BASE, "[workflows.standard.policy.review]\n", "extra = 1\n"),
            "workflows.standard.policy.review.extra",
        ),
        (
            inserted_after(BASE, "key = \"implement\"\n", "bogus = 1\n"),
            "workflows.standard.stages[0].bogus",
        ),
        (
            inserted_after(BASE, "[[workflows.standard.dependencies]]\n", "bogus = 1\n"),
            "workflows.standard.dependencies[0].bogus",
        ),
        (
            inserted_after(BASE, "[verifiers.test]\n", "max_ouput_bytes = 1\n"),
            "verifiers.test.max_ouput_bytes",
        ),
        (
            inserted_after(BASE, "scope = \"src/lib.rs\"\n", "bogus = 1\n"),
            "waivers.allowed[0].bogus",
        ),
        // `waivers` itself, declared before the rule array.
        (
            replaced(
                BASE,
                "[[waivers.allowed]]",
                "[waivers]\nextra = 1\n\n[[waivers.allowed]]",
            ),
            "waivers.extra",
        ),
    ];
    for (text, expected_field) in cases {
        let error = sandbox.reject(&text);
        assert_usage(&error, expected_field, "unknown_key");
        assert_eq!(
            detail(&error, "path"),
            Some(sandbox.config_path().to_string_lossy().as_ref()),
            "every failure names the declaration file"
        );
        assert!(
            error.message().contains("unknown configuration key"),
            "message should explain the rejection: {}",
            error.message()
        );
    }
}

#[test]
fn unknown_key_in_a_verifier_is_not_silently_defaulted() {
    let sandbox = Sandbox::new("unknown-default");
    // A near-miss of a real key must fail instead of falling back to the default.
    let error = sandbox.reject(&replaced(BASE, "timeout_ms = 120000", "timeout = 120000"));
    assert_usage(&error, "verifiers.lint.timeout", "unknown_key");
}

// ---------------------------------------------------------------------------
// Version and reference integrity
// ---------------------------------------------------------------------------

#[test]
fn unsupported_config_version_is_rejected() {
    let sandbox = Sandbox::new("version");
    for version in ["2", "7", "0"] {
        let error = sandbox.reject(&replaced(
            BASE,
            "config_version = 1",
            &format!("config_version = {version}"),
        ));
        assert_usage(&error, "config_version", "unsupported_config_version");
        assert_eq!(
            error.details().get("config_version"),
            Some(&serde_json::json!(version.parse::<i64>().expect("integer")))
        );
    }
    // A missing version is version 1 by declaration, never an error.
    let defaulted = sandbox.accept(&replaced(BASE, "config_version = 1\n", ""));
    assert_eq!(defaulted.config.config_version, 1);
}

#[test]
fn config_version_must_be_an_integer() {
    let sandbox = Sandbox::new("version-type");
    let error = sandbox.reject(&replaced(
        BASE,
        "config_version = 1",
        "config_version = \"1\"",
    ));
    assert_usage(&error, "config_version", "invalid_value");
}

#[test]
fn invalid_references_are_rejected() {
    let sandbox = Sandbox::new("references");
    let cases: Vec<(String, &str, &str)> = vec![
        (
            replaced(BASE, "default = \"standard\"", "default = \"missing\""),
            "workflow.default",
            "unknown_template",
        ),
        (
            replaced(
                BASE,
                "verify = [\"test\", \"lint\"]",
                "verify = [\"test\", \"ghost\"]",
            ),
            "workflows.standard.policy.required_verifiers.verify",
            "unknown_verifier_reference",
        ),
        (
            replaced(BASE, "verify = [\"test\", \"lint\"]", "ghost = [\"test\"]"),
            "workflows.standard.policy.required_verifiers.ghost",
            "unknown_stage_reference",
        ),
        (
            replaced(
                BASE,
                "verify = [\"test\", \"lint\"]",
                "verify = [\"test\", \"test\"]",
            ),
            "workflows.standard.policy.required_verifiers.verify",
            "duplicate_reference",
        ),
        (
            replaced(BASE, "verify = [\"test\", \"lint\"]", "verify = []"),
            "workflows.standard.policy.required_verifiers.verify",
            "empty_policy",
        ),
        (
            replaced(
                BASE,
                "test = \"bounded_check\"",
                "ghost = \"bounded_check\"",
            ),
            "workflows.standard.policy.minimum_class.ghost",
            "unknown_verifier_reference",
        ),
        (
            replaced(BASE, "role = \"reviewer\"", "role = \"ghost\""),
            "workflows.standard.policy.review.role",
            "unknown_role_reference",
        ),
        (
            replaced(BASE, "stage_key = \"verify\"", "stage_key = \"ghost\""),
            "workflows.standard.policy.review.stage_key",
            "unknown_stage_reference",
        ),
        (
            replaced(BASE, "verifier = \"lint\"", "verifier = \"ghost\""),
            "waivers.allowed[0].verifier",
            "unknown_verifier_reference",
        ),
        (
            replaced(
                BASE,
                "stage = \"verify\"\nscope = \"src/lib.rs\"",
                "stage = \"ghost\"\nscope = \"src/lib.rs\"",
            ),
            "waivers.allowed[0].stage",
            "unknown_stage_reference",
        ),
        (
            replaced(
                BASE,
                "require_exploration_complete = [\"test\"]",
                "require_exploration_complete = [\"lint\"]",
            ),
            "workflows.standard.policy.require_exploration_complete.lint",
            "contradictory_policy",
        ),
        (
            inserted_after(BASE, "require_expiry = true\n", "allow_permanent = true\n"),
            "waivers.allowed[0]",
            "contradictory_policy",
        ),
        (
            format!(
                "{BASE}\n[[waivers.allowed]]\nverifier = \"lint\"\nstage = \"verify\"\nscope = \"src/lib.rs\"\nrequire_expiry = true\nmax_duration_ms = 86400000\n"
            ),
            "waivers.allowed[1]",
            "duplicate_reference",
        ),
    ];
    for (text, expected_field, expected_reason) in cases {
        let error = sandbox.reject(&text);
        assert_usage(&error, expected_field, expected_reason);
    }
}

#[test]
fn every_malformed_reference_names_the_declaring_workflow() {
    let sandbox = Sandbox::new("references-scoped");
    let text = format!(
        "{BASE}\n[[workflows.broken.stages]]\nkey = \"probe\"\ntitle = \"Probe\"\nrequired = true\n\n[workflows.broken.policy.required_verifiers]\nghost = [\"test\"]\n"
    );
    let error = sandbox.reject(&text);
    assert_usage(
        &error,
        "workflows.broken.policy.required_verifiers.ghost",
        "unknown_stage_reference",
    );
}

// ---------------------------------------------------------------------------
// DAG validation: the one shared validator, before any storage exists
// ---------------------------------------------------------------------------

#[test]
fn dag_violations_are_rejected_by_the_shared_validator() {
    let sandbox = Sandbox::new("dag");

    // A cycle closed by the declared edges.
    let cycle = sandbox.reject(&format!(
        "{BASE}\n[[workflows.standard.dependencies]]\nstage = \"implement\"\ndepends_on = \"verify\"\n"
    ));
    assert_eq!(cycle.code(), ErrorCode::InvalidTransition);
    assert_eq!(detail(&cycle, "reason"), Some("dependency_cycle"));

    // Self dependency.
    let itself = sandbox.reject(&replaced(
        BASE,
        "depends_on = \"implement\"",
        "depends_on = \"verify\"",
    ));
    assert_eq!(itself.code(), ErrorCode::Usage);
    assert_eq!(detail(&itself, "reason"), Some("self_dependency"));

    // Edge pointing at an undeclared stage.
    let unknown = sandbox.reject(&replaced(
        BASE,
        "depends_on = \"implement\"",
        "depends_on = \"ghost\"",
    ));
    assert_eq!(unknown.code(), ErrorCode::Usage);
    assert_eq!(
        detail(&unknown, "field"),
        Some("workflows.standard.depends_on")
    );

    // The same edge declared twice (node list plus edge list).
    let duplicate = sandbox.reject(&inserted_after(
        BASE,
        "title = \"Verify the change\"\n",
        "depends_on = [\"implement\"]\n",
    ));
    assert_eq!(duplicate.code(), ErrorCode::Conflict);
    assert_eq!(detail(&duplicate, "reason"), Some("duplicate_dependency"));

    // Duplicate stage keys.
    let duplicated_key = sandbox.reject(&replaced(BASE, "key = \"verify\"", "key = \"implement\""));
    assert_eq!(duplicated_key.code(), ErrorCode::Usage);
    assert_eq!(
        detail(&duplicated_key, "field"),
        Some("workflows.standard.key")
    );

    // Rejections never create storage beside the declaration file.
    assert_eq!(
        files_under(sandbox.path()),
        vec![".olorin/config.toml".to_owned()]
    );
}

// ---------------------------------------------------------------------------
// Portable lexical path validation
// ---------------------------------------------------------------------------

#[test]
fn paths_must_be_portable_and_repository_relative() {
    let sandbox = Sandbox::new("paths");
    let rejected = [
        "",
        "/etc/passwd",
        "..",
        "../outside",
        "a/../b",
        "./a",
        "a/",
        "a//b",
        "C:/windows",
        "a\\b",
        "\\\\server\\share",
        "a\u{0}b",
        "src/\u{1}",
    ];
    for value in rejected {
        let cwd_error = sandbox.reject(&cwd_config(value));
        assert_usage(&cwd_error, "verifiers.probe.cwd", "invalid_path");
        let scope_error = sandbox.reject(&scope_config(value));
        assert_usage(&scope_error, "verifiers.probe.input_scope", "invalid_path");
    }
    let accepted = [".", "src", "src/lib.rs", "docs/research"];
    for value in accepted {
        let loaded = sandbox.accept(&cwd_config(value));
        assert_eq!(loaded.config.verifiers["probe"].cwd, value);
        let loaded = sandbox.accept(&scope_config(value));
        assert_eq!(loaded.config.verifiers["probe"].input_scope, vec![value]);
    }
}

#[test]
fn the_root_scope_must_stand_alone() {
    let sandbox = Sandbox::new("scope-root");
    let error = sandbox.reject(&single_verifier(
        "argv = [\"probe\"]\ninput_scope = [\".\", \"src\"]\n",
    ));
    assert_usage(
        &error,
        "verifiers.probe.input_scope",
        "contradictory_policy",
    );
}

// ---------------------------------------------------------------------------
// Bounds, argv and the explicit shell opt-in
// ---------------------------------------------------------------------------

#[test]
fn verifier_bounds_and_argv_rules_are_enforced() {
    let sandbox = Sandbox::new("bounds");
    let cases: Vec<(String, &str, &str)> = vec![
        (
            single_verifier("argv = [\"probe\"]\nrevision = 0\n"),
            "verifiers.probe.revision",
            "out_of_bounds",
        ),
        (
            single_verifier("argv = [\"probe\"]\ntimeout_ms = 0\n"),
            "verifiers.probe.timeout_ms",
            "out_of_bounds",
        ),
        (
            single_verifier("argv = [\"probe\"]\ntimeout_ms = 3600001\n"),
            "verifiers.probe.timeout_ms",
            "out_of_bounds",
        ),
        (
            single_verifier("argv = [\"probe\"]\nmax_output_bytes = 0\n"),
            "verifiers.probe.max_output_bytes",
            "out_of_bounds",
        ),
        (
            single_verifier("argv = [\"probe\"]\nmax_output_bytes = 16777217\n"),
            "verifiers.probe.max_output_bytes",
            "out_of_bounds",
        ),
        (
            single_verifier("argv = []\n"),
            "verifiers.probe.argv",
            "invalid_value",
        ),
        (
            single_verifier("argv = [\"\"]\n"),
            "verifiers.probe.argv",
            "invalid_value",
        ),
        (
            single_verifier("argv = [\"a\\u0001b\"]\n"),
            "verifiers.probe.argv",
            "invalid_value",
        ),
        (
            single_verifier("argv = [\"probe\"]\nversion_argv = []\n"),
            "verifiers.probe.version_argv",
            "invalid_value",
        ),
        (
            single_verifier("argv = [\"probe\"]\nenv_allowlist = [\"PATH=/usr/bin\"]\n"),
            "verifiers.probe.env_allowlist",
            "invalid_value",
        ),
        (
            single_verifier("argv = [\"probe\"]\nenv_allowlist = [\"PATH\", \"PATH\"]\n"),
            "verifiers.probe.env_allowlist",
            "duplicate_reference",
        ),
        (
            single_verifier("argv = [\"probe\"]\nsuccess_exit_codes = []\n"),
            "verifiers.probe.success_exit_codes",
            "empty_policy",
        ),
        (
            single_verifier("argv = [\"probe\"]\nsuccess_exit_codes = [0, 0]\n"),
            "verifiers.probe.success_exit_codes",
            "duplicate_reference",
        ),
        (
            single_verifier("argv = [\"probe\"]\ninput_scope = []\n"),
            "verifiers.probe.input_scope",
            "empty_policy",
        ),
        (
            single_verifier("argv = [\"probe\"]\nallow_shell = true\n"),
            "verifiers.probe.argv",
            "invalid_value",
        ),
        (
            single_verifier("argv = [\"bash\", \"-c\", \"true\"]\nallow_shell = true\n"),
            "verifiers.probe.argv",
            "invalid_value",
        ),
    ];
    for (text, expected_field, expected_reason) in cases {
        let error = sandbox.reject(&text);
        assert_usage(&error, expected_field, expected_reason);
    }
    // The ceilings themselves are inclusive and therefore accepted.
    let boundary = sandbox.accept(&single_verifier(
        "argv = [\"probe\"]\ntimeout_ms = 3600000\nmax_output_bytes = 16777216\n",
    ));
    assert_eq!(boundary.config.verifiers["probe"].timeout_ms, 3_600_000);
    assert_eq!(
        boundary.config.verifiers["probe"].max_output_bytes,
        16_777_216
    );
}

#[test]
fn shell_opt_in_requires_a_recognized_form_and_is_disclosed() {
    let sandbox = Sandbox::new("shell");
    for argv in [
        "[\"sh\", \"-c\", \"cargo test\"]",
        "[\"/bin/sh\", \"-c\", \"cargo test\"]",
        "[\"cmd\", \"/c\", \"cargo test\"]",
        "[\"cmd.exe\", \"/c\", \"cargo test\"]",
    ] {
        let text = single_verifier(&format!("argv = {argv}\nallow_shell = true\n"));
        let loaded = sandbox.accept(&text);
        let result = serde_json::to_value(loaded.validate_result()).expect("serializes");
        assert_eq!(
            result["warnings"],
            serde_json::json!([
                "verifiers.probe.allow_shell is enabled: argv runs through a shell"
            ])
        );
    }
    // Opting out (the default) discloses nothing.
    let quiet = sandbox.accept(&single_verifier("argv = [\"cargo\", \"test\"]\n"));
    assert_eq!(
        serde_json::to_value(quiet.validate_result()).expect("serializes")["warnings"],
        serde_json::json!([])
    );
}

// ---------------------------------------------------------------------------
// Digests
// ---------------------------------------------------------------------------

#[test]
fn config_digest_is_exact_sha256_of_the_raw_bytes() {
    let sandbox = Sandbox::new("digest-raw");
    let loaded = sandbox.accept(BASE);
    assert_eq!(loaded.digest, sha256(BASE.as_bytes()));
    assert_eq!(loaded.digest.len(), 64);
    assert!(
        loaded
            .digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "digest must be lowercase hex: {}",
        loaded.digest
    );
    let result = serde_json::to_value(loaded.validate_result()).expect("serializes");
    assert_eq!(result["config_digest"], serde_json::json!(loaded.digest));
}

#[test]
fn byte_changes_change_the_raw_digest_but_not_the_definition_digests() {
    let sandbox = Sandbox::new("digest-bytes");
    let original = sandbox.accept(BASE);
    let variants = [
        format!("{BASE}\n# a trailing comment\n"),
        replaced(BASE, "config_version = 1", "config_version  =  1"),
        replaced(
            BASE,
            "[verifiers.unused]\nargv = [\"true\"]\n",
            "[verifiers.unused]\nargv = [\"true\"]\n# note\n",
        ),
    ];
    for variant in variants {
        let changed = sandbox.accept(&variant);
        assert_ne!(
            changed.digest, original.digest,
            "whitespace and comments are part of the raw digest"
        );
        for key in ["test", "lint"] {
            assert_eq!(
                config::verifier_definition_sha256(key, &changed.config.verifiers[key]),
                config::verifier_definition_sha256(key, &original.config.verifiers[key]),
                "the parsed definition of {key} is unchanged"
            );
            assert_eq!(
                config::verifier_input_scope_digest(&changed.config.verifiers[key]),
                config::verifier_input_scope_digest(&original.config.verifiers[key])
            );
        }
        assert_eq!(capture_json(&changed, None), capture_json(&original, None));
    }
}

#[test]
fn definition_digest_pins_the_canonical_json_pair() {
    let sandbox = Sandbox::new("digest-definition");
    let loaded = sandbox.accept(&single_verifier("argv = [\"probe\"]\n"));
    let verifier = &loaded.config.verifiers["probe"];
    // Canonical JSON of `(key, VerifierConfig)` with the frozen field order and
    // every default expanded; this literal is the wire contract.
    let canonical = concat!(
        "{\"key\":\"probe\",\"verifier\":{\"revision\":1,\"argv\":[\"probe\"],",
        "\"cwd\":\".\",\"env_allowlist\":[],\"timeout_ms\":120000,",
        "\"max_output_bytes\":1048576,\"protocol\":\"raw_exit\",",
        "\"verification_class\":\"command\",\"require_complete\":true,",
        "\"input_scope\":[\".\"],\"allow_shell\":false,\"version_argv\":null,",
        "\"success_exit_codes\":[0],\"stable_identity\":false,",
        "\"baseline_policy\":\"none\"}}"
    );
    assert_eq!(
        config::verifier_definition_sha256("probe", verifier),
        sha256(canonical.as_bytes())
    );
    assert_eq!(
        config::verifier_input_scope_digest(verifier),
        sha256(b"[\".\"]")
    );
}

#[test]
fn scope_digest_is_sorted_normalized_and_scope_only() {
    let sandbox = Sandbox::new("digest-scope");
    let original = sandbox.accept(BASE);
    let reordered = sandbox.accept(&replaced(
        BASE,
        "input_scope = [\"src\", \"tests\"]",
        "input_scope = [\"tests\", \"src\"]",
    ));
    let duplicated = sandbox.accept(&replaced(
        BASE,
        "input_scope = [\"src\", \"tests\"]",
        "input_scope = [\"src\", \"src\", \"tests\"]",
    ));
    for variant in [&reordered, &duplicated] {
        assert_eq!(
            config::normalized_input_scope(&variant.config.verifiers["test"]),
            vec!["src".to_owned(), "tests".to_owned()]
        );
        assert_eq!(
            config::verifier_input_scope_digest(&variant.config.verifiers["test"]),
            config::verifier_input_scope_digest(&original.config.verifiers["test"])
        );
        assert_ne!(variant.digest, original.digest);
    }
    // The definition digest is not scope-only: order is part of the definition.
    assert_ne!(
        config::verifier_definition_sha256("test", &reordered.config.verifiers["test"]),
        config::verifier_definition_sha256("test", &original.config.verifiers["test"])
    );
}

#[test]
fn waiver_rule_digest_pins_the_canonical_json_of_one_rule() {
    let sandbox = Sandbox::new("digest-waiver");
    let loaded = sandbox.accept(BASE);
    let rule = &loaded.config.waivers.allowed[0];
    let canonical = concat!(
        "{\"verifier\":\"lint\",\"stage\":\"verify\",\"scope\":\"src/lib.rs\",",
        "\"diagnostic\":null,\"require_expiry\":true,\"max_duration_ms\":86400000,",
        "\"allow_permanent\":false}"
    );
    assert_eq!(
        config::waiver_rule_digest(rule),
        sha256(canonical.as_bytes())
    );
    let longer = sandbox.accept(&replaced(
        BASE,
        "max_duration_ms = 86400000",
        "max_duration_ms = 172800000",
    ));
    assert_ne!(
        config::waiver_rule_digest(&longer.config.waivers.allowed[0]),
        config::waiver_rule_digest(rule)
    );
}

#[test]
fn declaration_order_does_not_change_resolution_or_digests() {
    let sandbox = Sandbox::new("digest-order");
    let stages =
        "[[workflows.flow.stages]]\nkey = \"verify\"\ntitle = \"Verify\"\nrequired = true\n";
    let test_verifier = "[verifiers.test]\nargv = [\"cargo\", \"test\"]\ninput_scope = [\"src\"]\n";
    let lint_verifier = "[verifiers.lint]\nargv = [\"cargo\", \"clippy\"]\n";
    let policy_in_order = concat!(
        "\n[workflows.flow.policy.required_verifiers]\nverify = [\"test\", \"lint\"]\n",
        "\n[workflows.flow.policy.minimum_class]\ntest = \"bounded_check\"\n"
    );
    let policy_swapped = concat!(
        "\n[workflows.flow.policy.minimum_class]\ntest = \"bounded_check\"\n",
        "\n[workflows.flow.policy.required_verifiers]\nverify = [\"test\", \"lint\"]\n"
    );
    let forward = sandbox.accept(&format!(
        "config_version = 1\n\n{stages}\n{test_verifier}\n{lint_verifier}{policy_in_order}"
    ));
    let reordered = sandbox.accept(&format!(
        "config_version = 1\n\n{stages}\n{lint_verifier}\n{test_verifier}{policy_swapped}"
    ));
    assert_ne!(
        forward.digest, reordered.digest,
        "the raw bytes differ, so the config digest differs"
    );
    for key in ["test", "lint"] {
        assert_eq!(
            config::verifier_definition_sha256(key, &forward.config.verifiers[key]),
            config::verifier_definition_sha256(key, &reordered.config.verifiers[key])
        );
        assert_eq!(
            config::verifier_input_scope_digest(&forward.config.verifiers[key]),
            config::verifier_input_scope_digest(&reordered.config.verifiers[key])
        );
    }
    assert_eq!(
        capture_json(&forward, Some("flow")),
        capture_json(&reordered, Some("flow")),
        "BTreeMap resolution is order-independent"
    );
}

// ---------------------------------------------------------------------------
// `config.effective`
// ---------------------------------------------------------------------------

#[test]
fn effective_template_resolution_is_explicit_then_default_then_ad_hoc() {
    let sandbox = Sandbox::new("effective");
    let loaded = sandbox.accept(BASE);

    let default = loaded.effective(None).expect("default resolves");
    assert_eq!(default.selected_template.as_deref(), Some("standard"));
    assert_eq!(default.mode, "template");

    let explicit = loaded.effective(Some("spike")).expect("explicit resolves");
    assert_eq!(explicit.selected_template.as_deref(), Some("spike"));
    assert_eq!(explicit.mode, "template");
    assert_eq!(
        explicit.stages,
        vec![config::EffectiveStage {
            key: "probe".to_owned(),
            required: false,
        }]
    );
    assert!(explicit.required_verifiers.is_empty());

    let error = loaded
        .effective(Some("ghost"))
        .expect_err("unknown template");
    assert_usage(&error, "template", "unknown_template");

    // No configured default and no `--template`: ad hoc, no template recorded.
    let ad_hoc = sandbox.accept("config_version = 1\n\n[[workflows.flow.stages]]\nkey = \"verify\"\ntitle = \"Verify\"\nrequired = true\n");
    let result = ad_hoc.effective(None).expect("ad hoc resolves");
    assert_eq!(result.mode, "ad_hoc");
    assert!(result.selected_template.is_none());
    assert!(result.stages.is_empty());
    let serialized = serde_json::to_value(&result).expect("serializes");
    assert!(serialized.get("selected_template").is_none());
}

#[test]
fn effective_result_shape_is_frozen() {
    let sandbox = Sandbox::new("effective-shape");
    let loaded = sandbox.accept(BASE);
    let result = loaded.effective(None).expect("default resolves");
    let serialized = serde_json::to_value(&result).expect("serializes");
    let mut keys: Vec<&str> = serialized
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "config_digest",
            "config_version",
            "configured",
            "minimum_class",
            "mode",
            "required_verifiers",
            "role_names",
            "selected_template",
            "source",
            "source_path",
            "stages",
        ]
    );
    assert_eq!(serialized["configured"], serde_json::json!(true));
    assert_eq!(serialized["config_version"], serde_json::json!(1));
    assert_eq!(serialized["source"], serde_json::json!("config"));
    assert_eq!(serialized["mode"], serde_json::json!("template"));
    assert_eq!(
        serialized["config_digest"],
        serde_json::json!(loaded.digest)
    );
    assert_eq!(
        serialized["source_path"],
        serde_json::json!(sandbox.config_path().to_string_lossy())
    );
    assert_eq!(
        serialized["selected_template"],
        serde_json::json!("standard")
    );
    assert_eq!(serialized["role_names"], serde_json::json!(["reviewer"]));
    assert_eq!(
        serialized["stages"],
        serde_json::json!([
            {"key": "implement", "required": true},
            {"key": "verify", "required": true},
        ])
    );
    assert_eq!(
        serialized["required_verifiers"],
        serde_json::json!({"verify": ["test", "lint"]})
    );
    assert_eq!(
        serialized["minimum_class"],
        serde_json::json!({"test": "bounded_check"})
    );
}

// ---------------------------------------------------------------------------
// Task policy capture
// ---------------------------------------------------------------------------

#[test]
fn capture_resolves_definitions_scopes_and_waiver_rules() {
    let sandbox = Sandbox::new("capture");
    let loaded = sandbox.accept(BASE);
    let (graph, capture) = loaded
        .task_policy_capture(None, Default::default())
        .expect("capture resolves")
        .expect("default template selected");

    assert_eq!(capture.config_digest, loaded.digest);
    assert_eq!(capture.selected_template, "standard");
    assert_eq!(capture.source_revision, None);
    assert_eq!(
        Path::new(&capture.source_path),
        sandbox.config_path().as_path()
    );
    assert_eq!(
        capture.resolved_graph,
        serde_json::to_value(&graph).expect("graph serializes")
    );

    let policy = &capture.resolved_policy;
    assert_eq!(policy["workflow"], serde_json::json!("standard"));
    assert_eq!(
        policy["stage_keys"],
        serde_json::json!(["implement", "verify"])
    );
    assert_eq!(
        policy["roles"]["reviewer"]["kind"],
        serde_json::json!("human")
    );
    assert_eq!(policy["pinned_baselines"], serde_json::json!({}));
    assert_eq!(
        policy["policy"]["required_verifiers"],
        serde_json::json!({"verify": ["test", "lint"]})
    );
    assert_eq!(
        policy["policy"]["review"],
        serde_json::json!({"mode": "opt_in", "role": "reviewer", "stage_key": "verify"})
    );

    let verifiers = policy["verifiers"].as_object().expect("verifier map");
    let mut keys: Vec<&str> = verifiers.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["lint", "test"]);
    for key in ["lint", "test"] {
        let entry = &verifiers[key];
        let definition = &loaded.config.verifiers[key];
        assert_eq!(entry["key"], serde_json::json!(key));
        assert_eq!(entry["revision"], serde_json::json!(definition.revision));
        assert_eq!(
            entry["definition_sha256"],
            serde_json::json!(config::verifier_definition_sha256(key, definition))
        );
        assert_eq!(
            entry["input_scope_digest"],
            serde_json::json!(config::verifier_input_scope_digest(definition))
        );
        assert_eq!(
            entry["config"],
            serde_json::to_value(definition).expect("definition serializes")
        );
    }

    let rules = policy["waiver_rules"].as_array().expect("waiver rules");
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0]["verifier"], serde_json::json!("lint"));
    assert_eq!(
        rules[0]["config_rule_digest"],
        serde_json::json!(config::waiver_rule_digest(
            &loaded.config.waivers.allowed[0]
        ))
    );
    assert_eq!(rules[0]["rule"]["scope"], serde_json::json!("src/lib.rs"));
}

#[test]
fn capture_excludes_verifiers_the_policy_does_not_reference() {
    let sandbox = Sandbox::new("capture-subset");
    let loaded = sandbox.accept(BASE);
    let (_, capture) = loaded
        .task_policy_capture(None, Default::default())
        .expect("capture resolves")
        .expect("default template selected");
    assert!(
        capture.resolved_policy["verifiers"].get("unused").is_none(),
        "only policy-referenced verifiers are pinned"
    );
    // A template without a policy pins no verifier and no waiver rule.
    let (_, spike) = loaded
        .task_policy_capture(Some("spike"), Default::default())
        .expect("capture resolves")
        .expect("explicit template selected");
    assert_eq!(spike.selected_template, "spike");
    assert_eq!(spike.resolved_policy["verifiers"], serde_json::json!({}));
    assert_eq!(spike.resolved_policy["waiver_rules"], serde_json::json!([]));
    assert_eq!(
        spike.resolved_policy["stage_keys"],
        serde_json::json!(["probe"])
    );
}

#[test]
fn capture_is_absent_without_a_selected_template() {
    let sandbox = Sandbox::new("capture-absent");
    let loaded = sandbox.accept("config_version = 1\n\n[[workflows.flow.stages]]\nkey = \"verify\"\ntitle = \"Verify\"\nrequired = true\n");
    assert!(
        loaded
            .task_policy_capture(None, Default::default())
            .expect("capture resolves")
            .is_none()
    );
    assert!(
        loaded
            .task_policy_capture(Some("flow"), Default::default())
            .expect("capture resolves")
            .is_some()
    );
    let error = loaded
        .task_policy_capture(Some("ghost"), Default::default())
        .expect_err("unknown template");
    assert_usage(&error, "template", "unknown_template");
}

#[test]
fn capture_is_deterministic_across_loads() {
    let sandbox = Sandbox::new("capture-determinism");
    sandbox.write(BASE);
    let mut digests = Vec::new();
    let mut captures = Vec::new();
    for _ in 0..3 {
        let loaded = sandbox.load().expect("loads").expect("present");
        digests.push(loaded.digest.clone());
        captures.push(capture_json(&loaded, None));
    }
    assert_eq!(digests[0], digests[1]);
    assert_eq!(digests[1], digests[2]);
    assert_eq!(captures[0], captures[1]);
    assert_eq!(captures[1], captures[2]);
    let serialized = serde_json::to_string(&captures[0]).expect("serializes");
    assert_eq!(
        serialized,
        serde_json::to_string(&captures[2]).expect("serializes"),
        "byte-identical snapshots for byte-identical declarations"
    );
}

// ---------------------------------------------------------------------------
// CLI surface: configuration reads never touch SQLite
// ---------------------------------------------------------------------------

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
    json: Option<Value>,
}

fn olor(sandbox: &Sandbox, args: &[&str]) -> Run {
    let state_home = sandbox.path().join("state-home");
    let home = sandbox.path().join("home");
    fs::create_dir_all(&state_home).expect("state home");
    fs::create_dir_all(&home).expect("home");
    let output = Command::new(env!("CARGO_BIN_EXE_olor"))
        .args(args)
        .current_dir(sandbox.path())
        .env("XDG_STATE_HOME", &state_home)
        .env("HOME", &home)
        .env("LOCALAPPDATA", &state_home)
        .env("APPDATA", &home)
        .env(
            "OLOR_TELEMETRY_LOG",
            sandbox.path().join("telemetry").join("events.jsonl"),
        )
        .env_remove("OLOR_ACTOR")
        .env_remove("OLOR_SESSION")
        .env_remove("OLOR_HARNESS")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_CEILING_DIRECTORIES")
        .output()
        .expect("run olor");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let json = serde_json::from_str(stdout.trim()).ok();
    Run {
        code: output.status.code().expect("exit code"),
        stdout,
        stderr,
        json,
    }
}

#[test]
fn config_validate_ignores_a_poisoned_db_path() {
    let sandbox = Sandbox::new("cli-poisoned");
    let loaded = sandbox.accept(BASE);
    let root = sandbox.text(sandbox.path());
    let poisoned = sandbox.path().join("state").join("poisoned.sqlite3");
    fs::create_dir_all(&poisoned).expect("poisoned db path is a directory");

    let run = olor(
        &sandbox,
        &[
            "--db-path",
            &sandbox.text(&poisoned),
            "config",
            "validate",
            "--path",
            &root,
        ],
    );
    assert_eq!(run.code, 0, "stdout: {} stderr: {}", run.stdout, run.stderr);
    assert_eq!(run.stderr, "");
    let json = run.json.expect("single JSON document");
    assert_eq!(json["schema_version"], serde_json::json!(1));
    assert_eq!(json["ok"], serde_json::json!(true));
    assert_eq!(json["command"], serde_json::json!("config.validate"));
    assert_eq!(json["result"]["configured"], serde_json::json!(true));
    assert_eq!(
        json["result"]["config_digest"],
        serde_json::json!(loaded.digest)
    );
    assert_eq!(json["result"]["workflow_count"], serde_json::json!(2));
    assert_eq!(json["result"]["verifier_count"], serde_json::json!(3));

    // Nothing was opened, created or migrated at the poisoned path, and no
    // state database appeared anywhere in the sandbox.
    assert!(poisoned.is_dir(), "the poisoned path stayed a directory");
    assert_eq!(
        fs::read_dir(&poisoned).expect("read dir").count(),
        0,
        "the poisoned path stayed empty"
    );
    // The declaration file is the only file inside `.olorin`, and no state
    // directory appears at all.
    assert_eq!(
        files_under(&sandbox.path().join(".olorin")),
        vec!["config.toml".to_owned()]
    );
    assert!(!sandbox.path().join("state-home").join("olorin").exists());
    assert!(
        !files_under(sandbox.path())
            .iter()
            .any(|file| file.contains(".sqlite3")),
        "no SQLite file is created by a configuration read"
    );
}

#[test]
fn config_effective_reports_ad_hoc_without_configuration() {
    let sandbox = Sandbox::new("cli-ad-hoc");
    let root = sandbox.text(sandbox.path());
    let run = olor(&sandbox, &["config", "effective", "--path", &root]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let json = run.json.expect("single JSON document");
    assert_eq!(json["ok"], serde_json::json!(true));
    assert_eq!(json["command"], serde_json::json!("config.effective"));
    assert_eq!(
        json["result"],
        serde_json::json!({
            "configured": false,
            "config_version": 1,
            "source": "none",
            "mode": "ad_hoc",
        })
    );
    assert_no_storage(&sandbox);
}

#[test]
fn config_validate_rejects_an_unknown_key_with_exit_two() {
    let sandbox = Sandbox::new("cli-unknown");
    sandbox.write(&inserted_after(
        BASE,
        "[verifiers.test]\n",
        "max_ouput_bytes = 1\n",
    ));
    let root = sandbox.text(sandbox.path());
    let run = olor(&sandbox, &["config", "validate", "--path", &root]);
    assert_eq!(run.code, 2, "stdout: {}", run.stdout);
    assert_eq!(run.stderr, "");
    let json = run.json.expect("single JSON document");
    assert_eq!(json["ok"], serde_json::json!(false));
    assert_eq!(json["error"]["code"], serde_json::json!("usage"));
    assert_eq!(
        json["error"]["details"]["field"],
        serde_json::json!("verifiers.test.max_ouput_bytes")
    );
    assert_eq!(
        json["error"]["details"]["reason"],
        serde_json::json!("unknown_key")
    );
}

#[test]
fn config_effective_requires_configuration_for_an_explicit_template() {
    let sandbox = Sandbox::new("cli-template");
    let root = sandbox.text(sandbox.path());
    let run = olor(
        &sandbox,
        &[
            "config",
            "effective",
            "--path",
            &root,
            "--template",
            "standard",
        ],
    );
    assert_eq!(run.code, 2, "stdout: {}", run.stdout);
    let json = run.json.expect("single JSON document");
    assert_eq!(json["error"]["code"], serde_json::json!("usage"));
    assert_eq!(
        json["error"]["details"]["field"],
        serde_json::json!("template")
    );
    assert_no_storage(&sandbox);
}
