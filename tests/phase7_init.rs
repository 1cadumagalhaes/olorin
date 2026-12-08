//! S1 initialization commands are static and never open SQLite or execute project code.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "olorin-phase7-init-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create sandbox");
        Self(path)
    }

    fn db_path(&self) -> PathBuf {
        self.0.join("poisoned-not-a-database.sqlite3")
    }

    fn run(&self, args: &[&str]) -> (i32, Value) {
        let output = Command::new(env!("CARGO_BIN_EXE_olor"))
            .arg("--db-path")
            .arg(self.db_path())
            .args(args)
            .env("HOME", self.0.join("home"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("OLOR_TELEMETRY", "0")
            .output()
            .expect("run olor");
        assert!(
            output.stderr.is_empty(),
            "unexpected stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let document: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            panic!(
                "stdout is not JSON: {}",
                String::from_utf8_lossy(&output.stdout)
            )
        });
        (output.status.code().unwrap_or(-1), document)
    }

    fn root_arg(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn config_reads_are_sqlite_independent_and_reject_malformed_files() {
    let sandbox = Sandbox::new("config");
    let root = sandbox.root_arg();
    let (code, validate) = sandbox.run(&["config", "validate", "--path", &root]);
    assert_eq!(code, 0, "{validate}");
    assert_eq!(validate["result"]["configured"], false);
    let (code, effective) = sandbox.run(&["config", "effective", "--path", &root]);
    assert_eq!(code, 0, "{effective}");
    assert_eq!(effective["result"]["source"], "none");
    assert!(!sandbox.db_path().exists());

    let config_path = sandbox.0.join(".olorin/config.toml");
    fs::create_dir_all(config_path.parent().unwrap()).expect("config parent");
    fs::write(
        &config_path,
        "[verifiers.test]\nargv = ['cargo', 'test']\nmax_ouput_bytes = 1\n",
    )
    .expect("malformed config");
    let (code, invalid) = sandbox.run(&["config", "validate", "--path", &root]);
    assert_eq!(code, 2, "{invalid}");
    assert_eq!(invalid["error"]["code"], "usage");
    assert_eq!(
        invalid["error"]["details"]["field"],
        "verifiers.test.max_ouput_bytes"
    );
    assert!(
        !sandbox.db_path().exists(),
        "invalid config opened the poisoned database"
    );
}

#[test]
fn init_plan_parses_allowlisted_files_as_data_without_running_or_opening_storage() {
    let sandbox = Sandbox::new("static");
    let root = sandbox.root_arg();
    fs::write(
        sandbox.0.join("Cargo.toml"),
        "[package]\nname = 'static-only'\nversion = '0.1.0'\nbuild = 'build.rs'\n",
    )
    .expect("write Cargo.toml");
    let marker = sandbox.0.join("build-script-ran");
    fs::write(
        sandbox.0.join("build.rs"),
        format!(
            "fn main() {{ std::fs::write({:?}, \"ran\").unwrap(); }}",
            marker
        ),
    )
    .expect("write build.rs");
    fs::write(
        sandbox.0.join("Makefile"),
        format!(
            "all:\n\ttouch {}\n",
            sandbox.0.join("makefile-ran").display()
        ),
    )
    .expect("write Makefile");

    let (code, document) = sandbox.run(&["init", "--plan", "--path", &root]);
    assert_eq!(code, 0, "{document}");
    assert_eq!(document["command"], "init.plan");
    assert_eq!(
        document["result"]["source_files"],
        serde_json::json!(["Cargo.toml", "Makefile"])
    );
    assert_eq!(
        document["result"]["candidate_config"],
        "config_version = 1\n"
    );
    assert_eq!(document["result"]["proposals"][0]["action"], "create");
    assert!(
        !marker.exists(),
        "init --plan executed a Cargo build script"
    );
    assert!(
        !sandbox.0.join("makefile-ran").exists(),
        "init --plan executed Makefile content"
    );
    assert!(
        !sandbox.db_path().exists(),
        "init --plan opened or created the poisoned database"
    );
    assert!(
        !sandbox.0.join(".olorin").exists(),
        "init --plan created the configuration directory"
    );
}

#[test]
fn init_apply_requires_confirmation_then_writes_only_a_valid_atomic_config() {
    let sandbox = Sandbox::new("apply");
    let root = sandbox.root_arg();
    let (code, document) = sandbox.run(&["init", "--apply", "--path", &root]);
    assert_eq!(code, 2, "{document}");
    assert_eq!(document["error"]["code"], "usage");
    assert!(
        !sandbox.0.join(".olorin").exists(),
        "unconfirmed apply wrote a file"
    );

    let (code, document) = sandbox.run(&["init", "--apply", "--confirm", "--path", &root]);
    assert_eq!(code, 0, "{document}");
    let config_path = sandbox.0.join(".olorin/config.toml");
    let bytes = fs::read(&config_path).expect("config created");
    assert_eq!(bytes, b"config_version = 1\n");
    assert_eq!(document["command"], "init.apply");
    assert_eq!(document["result"]["applied"], true);
    assert_eq!(
        document["result"]["config_digest"],
        olorin::config::sha256_hex(&bytes)
    );
    assert!(
        !sandbox.db_path().exists(),
        "init --apply touched the poisoned database"
    );
    assert!(
        olorin::config::LoadedConfig::load(&sandbox.0)
            .expect("configuration reads")
            .is_some()
    );
}

#[test]
fn init_refuses_existing_config_unless_force_is_explicit() {
    let sandbox = Sandbox::new("force");
    let root = sandbox.root_arg();
    let config_path = sandbox.0.join(".olorin/config.toml");
    fs::create_dir_all(config_path.parent().unwrap()).expect("config parent");
    fs::write(&config_path, "config_version = 1\n# preserve me\n").expect("existing config");

    let (code, document) = sandbox.run(&["init", "--apply", "--confirm", "--path", &root]);
    assert_eq!(code, 4, "{document}");
    assert_eq!(document["error"]["code"], "conflict");
    assert_eq!(
        fs::read_to_string(&config_path).unwrap(),
        "config_version = 1\n# preserve me\n"
    );

    let (code, document) =
        sandbox.run(&["init", "--apply", "--confirm", "--force", "--path", &root]);
    assert_eq!(code, 0, "{document}");
    assert_eq!(
        fs::read_to_string(&config_path).unwrap(),
        "config_version = 1\n"
    );
}
