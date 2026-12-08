//! Shared S2 sandbox: real Git repo, declaration file, isolated DB/artifacts,
//! and a thin wrapper around the real `olor` binary.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

static NEXT: AtomicU64 = AtomicU64::new(0);

pub struct Fixture {
    pub root: PathBuf,
    pub repo: PathBuf,
    pub db: PathBuf,
    pub artifacts: PathBuf,
    pub config: String,
}

impl Fixture {
    pub fn new(label: &str, config: &str) -> Self {
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("olorin-s2-{label}-{}-{unique}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        let artifacts = root.join("artifacts");
        fs::create_dir_all(&repo).expect("repo dir");
        fs::create_dir_all(&artifacts).expect("artifact dir");
        let db = root.join("state.sqlite3");
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "test@example.com"]);
        git(&repo, &["config", "user.name", "Test"]);
        fs::write(repo.join("src.txt"), "one\n").expect("fixture file");
        git(&repo, &["add", "src.txt"]);
        git(&repo, &["commit", "-q", "-m", "initial"]);
        let fixture = Self {
            root,
            repo,
            db,
            artifacts,
            config: config.to_owned(),
        };
        fixture.write_config(config);
        fixture
    }

    pub fn write_config(&self, text: &str) {
        let path = self.repo.join(".olorin/config.toml");
        fs::create_dir_all(path.parent().expect("config parent")).expect("config dir");
        fs::write(path, text).expect("config write");
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.run_with_env(args, &[])
    }

    pub fn run_with_env(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_olor"));
        command
            .current_dir(&self.repo)
            .arg("--db-path")
            .arg(&self.db)
            .args(args)
            .env("OLOR_ARTIFACT_DIR", &self.artifacts)
            .env("OLOR_TELEMETRY", "0")
            .env("OLOR_SESSION", "s2-session")
            .env("OLOR_HARNESS", "s2-harness");
        for (key, value) in extra_env {
            command.env(key, value);
        }
        command.output().expect("olor binary runs")
    }

    pub fn remove_config(&self) {
        let _ = fs::remove_dir_all(self.repo.join(".olorin"));
    }

    pub fn json(&self, args: &[&str]) -> Value {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "command failed: {args:?}\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).expect("single JSON document")
    }

    pub fn json_failure(&self, args: &[&str]) -> (i32, Value) {
        let output = self.run(args);
        let code = output.status.code().expect("exit code");
        let value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            panic!(
                "expected a JSON error document: stdout={} stderr={}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (code, value)
    }

    pub fn register(&self) -> Value {
        self.json(&[
            "repo",
            "register",
            "--path",
            self.repo.to_str().expect("utf8"),
            "--idempotency-key",
            "register-s2",
            "--actor",
            "owner",
        ])
    }

    pub fn write_report(&self, name: &str, text: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, text).expect("report write");
        path
    }

    pub fn import(&self, report: &Path, format: &str, extra: &[&str], key: &str) -> Value {
        let report = report.to_str().expect("utf8");
        let mut args = vec![
            "verify",
            "import",
            "scan",
            "--format",
            format,
            "--report",
            report,
            "--idempotency-key",
            key,
            "--actor",
            "owner",
        ];
        args.extend_from_slice(extra);
        self.json(&args)
    }

    pub fn make_task(&self, template: &str) -> Value {
        let registered = self.register();
        let repository_id = registered["result"]["repository"]["id"]
            .as_str()
            .expect("repository id")
            .to_owned();
        let work = self.json(&[
            "work",
            "create",
            "--title",
            "S2 work",
            "--repository",
            &repository_id,
            "--idempotency-key",
            "work-s2",
            "--actor",
            "owner",
        ]);
        let work_id = work["result"]["work_item"]["id"]
            .as_str()
            .expect("work id")
            .to_owned();
        self.json(&[
            "task",
            "create",
            "--work",
            &work_id,
            "--title",
            "S2 task",
            "--template",
            template,
            "--idempotency-key",
            "task-s2",
            "--actor",
            "owner",
        ])
    }

    pub fn claim(&self, stage: &str) -> Value {
        self.json(&[
            "stage",
            "claim",
            stage,
            "--idempotency-key",
            &format!("claim-{stage}"),
            "--actor",
            "owner",
        ])
    }

    pub fn evidence(&self, attempt: &str) -> Value {
        self.json(&[
            "evidence",
            "add",
            "--attempt",
            attempt,
            "--kind",
            "test",
            "--inline",
            "observed",
            "--idempotency-key",
            &format!("evidence-{attempt}"),
            "--actor",
            "owner",
        ])
    }

    pub fn submit(
        &self,
        stage: &str,
        claim: &str,
        generation: i64,
        extra: &[&str],
        key: &str,
    ) -> (i32, Value) {
        let generation = generation.to_string();
        let mut args = vec![
            "stage",
            "submit",
            stage,
            "--claim-id",
            claim,
            "--generation",
            &generation,
            "--outcome",
            "succeeded",
            "--idempotency-key",
            key,
            "--actor",
            "owner",
        ];
        args.extend_from_slice(extra);
        let output = self.run(&args);
        let code = output.status.code().expect("exit code");
        let value = serde_json::from_slice(&output.stdout).expect("json");
        (code, value)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub fn git(directory: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(directory)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub fn artifact_root(fixture: &Fixture) -> PathBuf {
    fixture.artifacts.clone()
}

/// A tiny valid SARIF 2.1.0 document from `(rule, path, line)` triples.
pub fn sarif(results: &[(&str, &str, u32)]) -> String {
    let results: Vec<Value> = results
        .iter()
        .map(|(rule, path, line)| {
            serde_json::json!({
                "ruleId": rule,
                "level": "error",
                "message": { "text": "finding" },
                "locations": [{
                    "physicalLocation": {
                        "artifactLocation": { "uri": path },
                        "region": { "startLine": line }
                    }
                }]
            })
        })
        .collect();
    serde_json::json!({
        "version": "2.1.0",
        "runs": [{
            "tool": { "driver": { "name": "scan", "version": "1.0", "rules": [{"id": "R"}] } },
            "invocations": [{ "executionSuccessful": true }],
            "results": results
        }]
    })
    .to_string()
}

pub const CONFIG_NO_BASELINE: &str = r#"config_version = 1

[workflow]
default = "standard"

[workflows.standard]
[[workflows.standard.stages]]
key = "verify"
title = "Verify"
required = true

[workflows.standard.policy]
allow_import = ["scan"]
allow_agent_assertion = ["scan"]
allow_empty_scan = ["scan"]

[workflows.standard.policy.required_verifiers]
verify = ["scan"]

[verifiers.scan]
argv = ["scan"]
protocol = "sarif_21"
input_scope = ["."]

[[waivers.allowed]]
verifier = "scan"
scope = "repo"
require_expiry = false
allow_permanent = true
"#;

pub const CONFIG_BASELINE: &str = r#"config_version = 1

[workflow]
default = "standard"

[workflows.standard]
[[workflows.standard.stages]]
key = "verify"
title = "Verify"
required = true

[workflows.standard.policy]
allow_import = ["scan"]
allow_agent_assertion = ["scan"]
allow_empty_scan = ["scan"]

[workflows.standard.policy.required_verifiers]
verify = ["scan"]

[verifiers.scan]
argv = ["scan"]
protocol = "sarif_21"
input_scope = ["."]
baseline_policy = "no_new_findings"

[[waivers.allowed]]
verifier = "scan"
scope = "repo"
require_expiry = false
allow_permanent = true
"#;
