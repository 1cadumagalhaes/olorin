//! S2 `verify import`: every adapter, caps, tamper and recorded-failure semantics.

#[path = "phase7_support/mod.rs"]
mod support;

use std::fs;

use serde_json::json;
use support::{CONFIG_BASELINE, Fixture, sarif};

#[test]
fn sarif_clean_and_failed_are_recorded_as_successful_writes() {
    let fixture = Fixture::new("import-sarif", CONFIG_BASELINE);
    fixture.register();
    let clean = fixture.write_report("clean.sarif", &sarif(&[]));
    let run = fixture.import(&clean, "sarif", &[], "import-clean");
    let run = &run["result"]["verification_run"];
    assert_eq!(run["outcome"], "passed");
    assert_eq!(run["eligibility"], "valid");
    assert_eq!(run["complete"], true);
    assert_eq!(run["errors"], 0);
    assert!(
        run["artifact"]["uri"]
            .as_str()
            .unwrap()
            .starts_with("artifact://sha256/")
    );
    assert_eq!(run["replayed"], false);

    let failed = fixture.write_report(
        "failed.sarif",
        &json!({
            "version": "2.1.0",
            "runs": [{
                "tool": {"driver": {"name": "scan"}},
                "invocations": [{"executionSuccessful": false}],
                "results": []
            }]
        })
        .to_string(),
    );
    let run = fixture.import(&failed, "sarif", &[], "import-failed");
    let run = &run["result"]["verification_run"];
    assert_eq!(run["outcome"], "failed");
    assert_eq!(run["eligibility"], "valid");
}

#[test]
fn truncated_and_duplicate_and_traversal_reports_never_pass() {
    let fixture = Fixture::new("import-bad", CONFIG_BASELINE);
    fixture.register();
    let truncated = fixture.write_report("truncated.sarif", "{\"version\":\"2.1.0\",\"runs\":[");
    let run = fixture.import(&truncated, "sarif", &[], "import-truncated");
    let run = &run["result"]["verification_run"];
    assert_eq!(run["outcome"], "execution_error");
    assert_eq!(run["complete"], false);
    assert_eq!(run["eligibility"], "ineligible");

    let duplicate = fixture.write_report(
        "duplicate.sarif",
        r#"{"version":"2.1.0","version":"2.1.0","runs":[]}"#,
    );
    let run = fixture.import(&duplicate, "sarif", &[], "import-duplicate");
    assert_eq!(run["result"]["verification_run"]["complete"], false);

    let traversal = fixture.write_report("traversal.sarif", &sarif(&[("R", "../outside.txt", 1)]));
    let run = fixture.import(&traversal, "sarif", &[], "import-traversal");
    assert_eq!(run["result"]["verification_run"]["complete"], false);
}

#[test]
fn empty_scan_is_refused_unless_declared() {
    let fixture = Fixture::new("import-empty", CONFIG_BASELINE);
    fixture.register();
    let empty = fixture.write_report("empty.sarif", &sarif(&[]));
    // CONFIG_BASELINE permits empty scans for `scan`.
    let run = fixture.import(&empty, "sarif", &[], "import-empty-allowed");
    assert_eq!(run["result"]["verification_run"]["outcome"], "passed");

    fixture.write_config(&CONFIG_BASELINE.replace("allow_empty_scan = [\"scan\"]\n", ""));
    let run = fixture.import(&empty, "sarif", &[], "import-empty-refused");
    let run = &run["result"]["verification_run"];
    assert_eq!(run["outcome"], "failed");
    assert_eq!(run["reason"], "empty_scan_not_permitted");
    assert_eq!(run["eligibility"], "ineligible");
}

#[test]
fn every_adapter_imports_a_well_formed_report() {
    let fixture = Fixture::new("import-adapters", CONFIG_BASELINE);
    fixture.register();

    let formats = [
        (
            "cargo-json",
            "cargo.ndjson",
            "{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"x\"},\"success\":true}\n\
             {\"reason\":\"build-finished\",\"success\":true}\n",
        ),
        (
            "go-test-json",
            "go.ndjson",
            "{\"Action\":\"run\",\"Package\":\"p\",\"Test\":\"T\"}\n\
             {\"Action\":\"pass\",\"Package\":\"p\",\"Test\":\"T\"}\n\
             {\"Action\":\"pass\",\"Package\":\"p\"}\n",
        ),
        (
            "junit",
            "junit.xml",
            "<?xml version=\"1.0\"?><testsuites tests=\"1\" failures=\"0\">\
             <testsuite name=\"s\" tests=\"1\"><testcase name=\"a\"/></testsuite></testsuites>",
        ),
        (
            "custom-json",
            "custom.json",
            r#"{"schema_version":1,"verification":{"outcome":"passed","complete":true}}"#,
        ),
    ];
    for (format, name, text) in formats {
        let protocol = match format {
            "junit" => "junit_xml".to_owned(),
            other => other.replace('-', "_"),
        };
        fixture.write_config(&CONFIG_BASELINE.replace(
            "protocol = \"sarif_21\"",
            &format!("protocol = \"{protocol}\""),
        ));
        let report = fixture.write_report(name, text);
        assert_eq!(
            fixture
                .import(&report, format, &[], &format!("import-{format}"))
                .get("ok"),
            Some(&json!(true)),
            "format {format}"
        );
    }
    fixture.write_config(
        &CONFIG_BASELINE.replace("protocol = \"sarif_21\"", "protocol = \"raw_exit\""),
    );
    let raw = fixture.json(&[
        "verify",
        "import",
        "scan",
        "--format",
        "exit",
        "--exit-code",
        "0",
        "--idempotency-key",
        "import-raw",
        "--actor",
        "owner",
    ]);
    assert_eq!(raw["result"]["verification_run"]["outcome"], "passed");
}

#[test]
fn oversized_report_is_rejected_before_parsing() {
    let fixture = Fixture::new("import-cap", CONFIG_BASELINE);
    fixture.register();
    let path = fixture.root.join("huge.sarif");
    let file = fs::File::create(&path).expect("huge file");
    file.set_len(50 * 1024 * 1024 + 1).expect("sparse length");
    let (code, document) = fixture.json_failure(&[
        "verify",
        "import",
        "scan",
        "--format",
        "sarif",
        "--report",
        path.to_str().unwrap(),
        "--idempotency-key",
        "import-huge",
        "--actor",
        "owner",
    ]);
    assert_eq!(code, 2);
    assert_eq!(document["error"]["details"]["reason"], "report_too_large");
}

#[test]
fn artifact_tamper_fails_baseline_with_exit_six() {
    let fixture = Fixture::new("import-tamper", CONFIG_BASELINE);
    fixture.register();
    let clean = fixture.write_report("clean.sarif", &sarif(&[]));
    let imported = fixture.import(&clean, "sarif", &[], "import-tamper");
    let run = &imported["result"]["verification_run"];
    let run_id = run["id"].as_str().unwrap().to_owned();
    let uri = run["artifact"]["uri"].as_str().unwrap();
    let sha = uri.rsplit('/').next().unwrap();
    let path = fixture.artifacts.join(&sha[..2]).join(sha);
    let mut bytes = fs::read(&path).expect("artifact bytes");
    bytes.push(b' ');
    fs::write(&path, bytes).expect("tampered artifact");

    let (code, document) = fixture.json_failure(&[
        "verify",
        "baseline",
        "set",
        "scan",
        "--run",
        &run_id,
        "--reason",
        "pin",
        "--idempotency-key",
        "baseline-tamper",
        "--actor",
        "owner",
    ]);
    assert_eq!(code, 6);
    assert_eq!(
        document["error"]["details"]["reason"],
        "artifact_digest_mismatch"
    );
}
