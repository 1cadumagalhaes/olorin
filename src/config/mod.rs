//! Strict, deterministic `.olorin/config.toml` declaration loading.
//!
//! `.olorin/config.toml` is the sole declaration source for workflows, roles,
//! verifiers and waiver rules. Loading is deliberately pure: it reads exactly
//! one file at `<root>/.olorin/config.toml`, never opens SQLite, never spawns a
//! process and never writes anything except the single file `init --apply`
//! asks for. Digests bind exact file bytes; the resolved material captured by
//! [`LoadedConfig::task_policy_capture`] is assembled before a task write
//! begins.
//!
//! Three rules keep the contract frozen:
//!
//! * every object rejects unknown fields (`deny_unknown_fields`), and a strict
//!   TOML key walk runs first so unknown keys report a stable `details.field`
//!   path such as `verifiers.test.max_output_bytes`;
//! * every map/set is a `BTreeMap`/`BTreeSet`, so validation, resolution and
//!   digests are order-independent;
//! * a field's declaration order is its canonical JSON order — never reorder
//!   the fields of [`VerifierConfig`] or [`AllowedWaiverRule`], because
//!   `definition_sha256` and `config_rule_digest` are computed over it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::OlorError;
use crate::models::{StageGraphEdgeSpec, StageGraphNodeSpec, StageGraphSpec};

/// Repository-relative path of the declaration file, always read as a file.
pub const CONFIG_FILE_RELATIVE: &str = ".olorin/config.toml";
/// The only supported declaration version.
pub const CONFIG_VERSION: u32 = 1;
/// Hard, non-overridable floor of `verifiers.*.timeout_ms`.
pub const MIN_TIMEOUT_MS: u64 = 1;
/// Hard, non-overridable ceiling of `verifiers.*.timeout_ms`.
pub const MAX_TIMEOUT_MS: u64 = 3_600_000;
/// Hard, non-overridable floor of `verifiers.*.max_output_bytes`.
pub const MIN_OUTPUT_BYTES: u64 = 1;
/// Hard, non-overridable ceiling of `verifiers.*.max_output_bytes`.
pub const MAX_OUTPUT_BYTES: u64 = 16_777_216;

fn default_config_version() -> u32 {
    CONFIG_VERSION
}
fn default_human() -> RoleKind {
    RoleKind::Human
}
fn default_revision() -> u32 {
    1
}
fn default_cwd() -> String {
    ".".into()
}
fn default_timeout_ms() -> u64 {
    120_000
}
fn default_output_bytes() -> u64 {
    1_048_576
}
fn default_class() -> VerificationClass {
    VerificationClass::Command
}
fn default_true() -> bool {
    true
}
fn default_input_scope() -> Vec<String> {
    vec![".".into()]
}
fn default_success_codes() -> Vec<i32> {
    vec![0]
}
fn default_baseline_policy() -> BaselinePolicy {
    BaselinePolicy::None
}

/// Parsed `.olorin/config.toml`, exactly as declared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    #[serde(default = "default_config_version")]
    pub config_version: u32,
    #[serde(default)]
    pub workflow: WorkflowDefaults,
    #[serde(default)]
    pub roles: BTreeMap<String, RoleConfig>,
    #[serde(default)]
    pub workflows: BTreeMap<String, WorkflowConfig>,
    #[serde(default)]
    pub verifiers: BTreeMap<String, VerifierConfig>,
    #[serde(default)]
    pub waivers: WaiverConfig,
}

impl Default for ConfigFile {
    fn default() -> Self {
        Self {
            config_version: CONFIG_VERSION,
            workflow: WorkflowDefaults::default(),
            roles: BTreeMap::new(),
            workflows: BTreeMap::new(),
            verifiers: BTreeMap::new(),
            waivers: WaiverConfig::default(),
        }
    }
}

/// Global workflow selection defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowDefaults {
    #[serde(default)]
    pub default: Option<String>,
}

/// Declared role kind. Only human roles exist; agents act through attribution.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleKind {
    #[default]
    Human,
}

/// One declared role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleConfig {
    #[serde(default = "default_human")]
    pub kind: RoleKind,
    #[serde(default)]
    pub description: Option<String>,
}

/// One named workflow template: a stage graph plus its acceptance policy.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowConfig {
    #[serde(default)]
    pub stages: Vec<StageGraphNodeSpec>,
    #[serde(default)]
    pub dependencies: Vec<StageGraphEdgeSpec>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub policy: WorkflowPolicy,
}

impl WorkflowConfig {
    /// Graph payload handed to the one shared DAG validator.
    pub fn stage_graph(&self) -> StageGraphSpec {
        StageGraphSpec {
            stages: self.stages.clone(),
            dependencies: self.dependencies.clone(),
        }
    }
}

/// Typed acceptance policy of one workflow template.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowPolicy {
    #[serde(default)]
    pub required_verifiers: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub minimum_class: BTreeMap<String, VerificationClass>,
    #[serde(default)]
    pub require_exploration_complete: BTreeSet<String>,
    #[serde(default)]
    pub allow_import: BTreeSet<String>,
    #[serde(default)]
    pub allow_agent_assertion: BTreeSet<String>,
    #[serde(default)]
    pub allow_empty_scan: BTreeSet<String>,
    #[serde(default)]
    pub reuse: BTreeMap<String, ReusePolicy>,
    #[serde(default)]
    pub review: Option<ReviewRequirement>,
}

/// Optional review requirement of one workflow template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewRequirement {
    pub mode: String,
    pub role: String,
    #[serde(default)]
    pub stage_key: Option<String>,
}

/// Typed verification class, ranked by strength only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationClass {
    Command,
    TraceMatch,
    BoundedCheck,
    ExhaustiveModel,
    InductiveProof,
}

impl VerificationClass {
    /// Whether this observation class satisfies a policy minimum.
    pub const fn satisfies(self, minimum: Self) -> bool {
        self.rank() >= minimum.rank()
    }

    /// Strict rank used for `run.rank() >= policy_min.rank()` only.
    pub const fn rank(self) -> u8 {
        match self {
            Self::Command => 0,
            Self::TraceMatch => 1,
            Self::BoundedCheck => 2,
            Self::ExhaustiveModel => 3,
            Self::InductiveProof => 4,
        }
    }
}

/// Observation reuse policy of one verifier.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReusePolicy {
    #[default]
    None,
    UnchangedInputs,
}

/// Report protocol a verifier emits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifierProtocol {
    #[default]
    RawExit,
    #[serde(rename = "sarif_21")]
    Sarif21,
    CargoJson,
    GoTestJson,
    JunitXml,
    CustomJson,
}

/// Baseline delta policy of one verifier.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaselinePolicy {
    #[default]
    None,
    NoNewFindings,
}

/// One declared verifier.
///
/// Field order is the canonical JSON field order used by
/// [`verifier_definition_sha256`]; do not reorder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifierConfig {
    #[serde(default = "default_revision")]
    pub revision: u32,
    pub argv: Vec<String>,
    #[serde(default = "default_cwd")]
    pub cwd: String,
    #[serde(default)]
    pub env_allowlist: Vec<String>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_output_bytes")]
    pub max_output_bytes: u64,
    #[serde(default)]
    pub protocol: VerifierProtocol,
    #[serde(default = "default_class")]
    pub verification_class: VerificationClass,
    #[serde(default = "default_true")]
    pub require_complete: bool,
    #[serde(default = "default_input_scope")]
    pub input_scope: Vec<String>,
    #[serde(default)]
    pub allow_shell: bool,
    #[serde(default)]
    pub version_argv: Option<Vec<String>>,
    #[serde(default = "default_success_codes")]
    pub success_exit_codes: Vec<i32>,
    #[serde(default)]
    pub stable_identity: bool,
    #[serde(default = "default_baseline_policy")]
    pub baseline_policy: BaselinePolicy,
}

/// Waiver *rules*; runtime grants and revocations live only in SQLite.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaiverConfig {
    #[serde(default)]
    pub allowed: Vec<AllowedWaiverRule>,
}

/// One allowed waiver rule.
///
/// Field order is the canonical JSON field order used by
/// [`waiver_rule_digest`]; do not reorder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllowedWaiverRule {
    pub verifier: String,
    #[serde(default)]
    pub stage: Option<String>,
    /// Exact `scope_key`; absent means any scope.
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub diagnostic: Option<String>,
    #[serde(default = "default_true")]
    pub require_expiry: bool,
    #[serde(default)]
    pub max_duration_ms: Option<u64>,
    #[serde(default)]
    pub allow_permanent: bool,
}

/// A successfully loaded declaration file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    /// Caller-supplied path of the loaded file (`<root>/.olorin/config.toml`).
    pub path: PathBuf,
    /// Exact bytes the digest binds.
    pub raw_bytes: Vec<u8>,
    /// `lowercase_hex(SHA256(raw_bytes))`.
    pub digest: String,
    /// Parsed and semantically validated declaration.
    pub config: ConfigFile,
}

/// `config.validate` result shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ValidateResult {
    pub configured: bool,
    pub path: PathBuf,
    pub config_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_digest: Option<String>,
    pub workflow_count: usize,
    pub verifier_count: usize,
    pub warnings: Vec<String>,
}

/// One stage of the selected template, in declaration order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EffectiveStage {
    pub key: String,
    pub required: bool,
}

/// `config.effective` result shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EffectiveResult {
    pub configured: bool,
    pub config_version: u32,
    pub source: String,
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_template: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub role_names: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<EffectiveStage>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub required_verifiers: BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub minimum_class: BTreeMap<String, VerificationClass>,
}

impl LoadedConfig {
    /// Read and validate `<root>/.olorin/config.toml`.
    ///
    /// `Ok(None)` means "no declaration file": zero-config repositories stay ad
    /// hoc. Any present-but-invalid file is a hard `usage` failure — never a
    /// silent fallback — with `details.field` and, for parser failures, the
    /// line/column of the offending byte.
    pub fn load(root: &Path) -> Result<Option<Self>, OlorError> {
        let path = root.join(CONFIG_FILE_RELATIVE);
        let raw_bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(
                    OlorError::usage(format!("cannot read configuration: {error}"))
                        .with_detail("field", serde_json::json!("path"))
                        .with_detail("reason", serde_json::json!("unreadable_config"))
                        .with_detail("path", serde_json::json!(path)),
                );
            }
        };
        let text = std::str::from_utf8(&raw_bytes).map_err(|error| {
            with_path(
                config_error(
                    "configuration must be UTF-8",
                    "",
                    None,
                    None,
                    Some("invalid_utf8"),
                )
                .with_detail("offset", serde_json::json!(error.valid_up_to())),
                &path,
            )
        })?;
        let value: toml::Value = toml::from_str(text)
            .map_err(|error| with_path(parse_error(&error, text, "invalid_toml"), &path))?;
        check_config_version(&value).map_err(|error| with_path(error, &path))?;
        // Strict key walk first: unknown keys keep a stable field path instead
        // of a serde message. `deny_unknown_fields` stays as the second line of
        // defense for anything not enumerated here.
        validate_keys(&value).map_err(|error| with_path(error, &path))?;
        let config: ConfigFile = toml::from_str(text)
            .map_err(|error| with_path(parse_error(&error, text, "invalid_toml"), &path))?;
        config.validate().map_err(|error| with_path(error, &path))?;
        let digest = sha256_hex(&raw_bytes);
        Ok(Some(Self {
            path,
            raw_bytes,
            digest,
            config,
        }))
    }

    /// `config.validate` projection of a loaded file.
    pub fn validate_result(&self) -> ValidateResult {
        let mut warnings = Vec::new();
        for (key, verifier) in &self.config.verifiers {
            if verifier.allow_shell {
                warnings.push(format!(
                    "verifiers.{key}.allow_shell is enabled: argv runs through a shell"
                ));
            }
        }
        ValidateResult {
            configured: true,
            path: self.path.clone(),
            config_version: self.config.config_version,
            config_digest: Some(self.digest.clone()),
            workflow_count: self.config.workflows.len(),
            verifier_count: self.config.verifiers.len(),
            warnings,
        }
    }

    /// `config.effective` projection for an explicit `--template` or the
    /// configured `[workflow].default`.
    pub fn effective(&self, template: Option<&str>) -> Result<EffectiveResult, OlorError> {
        let selected = self.selected_workflow(template)?;
        let mode = if selected.is_some() {
            "template"
        } else {
            "ad_hoc"
        };
        let (required_verifiers, minimum_class, stages) = selected.as_ref().map_or_else(
            || (BTreeMap::new(), BTreeMap::new(), Vec::new()),
            |(_, workflow)| {
                (
                    workflow.policy.required_verifiers.clone(),
                    workflow.policy.minimum_class.clone(),
                    workflow
                        .stages
                        .iter()
                        .map(|stage| EffectiveStage {
                            key: stage.key.clone(),
                            required: stage.required,
                        })
                        .collect(),
                )
            },
        );
        Ok(EffectiveResult {
            configured: true,
            config_version: self.config.config_version,
            source: "config".into(),
            mode: mode.into(),
            config_digest: Some(self.digest.clone()),
            source_path: Some(self.path.clone()),
            selected_template: selected.map(|(name, _)| name),
            role_names: self.config.roles.keys().cloned().collect(),
            stages,
            required_verifiers,
            minimum_class,
        })
    }

    /// Resolve the selected template into the immutable snapshot material a
    /// task write persists: the complete graph plus the resolved acceptance
    /// policy, verifier definitions (revision and digests) and applicable
    /// waiver rules.
    ///
    /// `Ok(None)` means "no template selected": the task stays ad hoc and no
    /// snapshot row is written.
    pub fn task_policy_capture(
        &self,
        template: Option<&str>,
        pinned_baselines: BTreeMap<String, i64>,
    ) -> Result<Option<(StageGraphSpec, crate::models::TaskPolicySnapshotCapture)>, OlorError> {
        let Some((name, workflow)) = self.selected_workflow(template)? else {
            return Ok(None);
        };
        let graph = workflow.stage_graph();
        let resolved_verifiers = self.resolve_verifiers(&name, workflow)?;
        let waiver_rules = self.resolve_waiver_rules(&resolved_verifiers);
        let resolved_policy = serde_json::json!({
            "workflow": name,
            "policy": workflow.policy,
            "roles": self.config.roles,
            "verifiers": resolved_verifiers,
            "waiver_rules": waiver_rules,
            "pinned_baselines": pinned_baselines,
            "stage_keys": graph.stages.iter().map(|stage| stage.key.clone()).collect::<Vec<_>>(),
        });
        let resolved_graph = serde_json::to_value(&graph).map_err(serialization_error)?;
        let capture = crate::models::TaskPolicySnapshotCapture {
            config_digest: self.digest.clone(),
            source_path: self.path.to_string_lossy().into_owned(),
            source_revision: None,
            selected_template: name,
            resolved_graph,
            resolved_policy,
        };
        Ok(Some((graph, capture)))
    }

    /// The `(verifier_key, definition_sha256, input_scope_digest)` triples a
    /// snapshot pins baselines for. A template-less config pins nothing.
    pub fn verifier_pin_keys(
        &self,
        template: Option<&str>,
    ) -> Result<Vec<(String, String, String)>, OlorError> {
        let Some((name, workflow)) = self.selected_workflow(template)? else {
            return Ok(Vec::new());
        };
        let verifiers = self.resolve_verifiers(&name, workflow)?;
        Ok(verifiers
            .into_iter()
            .map(|(key, verifier)| {
                let definition = verifier["definition_sha256"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let scope = verifier["input_scope_digest"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                (key, definition, scope)
            })
            .collect())
    }

    /// Selected workflow plus its declared name, if a template is selected:
    /// explicit `--template` wins over `[workflow].default`, else ad hoc.
    fn selected_workflow(
        &self,
        template: Option<&str>,
    ) -> Result<Option<(String, &WorkflowConfig)>, OlorError> {
        if let Some(name) = template {
            return Ok(Some((name.to_owned(), self.workflow(name)?)));
        }
        let Some(name) = self.config.workflow.default.as_deref() else {
            return Ok(None);
        };
        let workflow = self.config.workflows.get(name).ok_or_else(|| {
            config_error(
                "default workflow does not exist",
                "workflow.default",
                None,
                None,
                Some("unknown_template"),
            )
            .with_detail("template", serde_json::json!(name))
        })?;
        Ok(Some((name.to_owned(), workflow)))
    }

    /// Resolve one explicitly requested template.
    fn workflow(&self, name: &str) -> Result<&WorkflowConfig, OlorError> {
        self.config.workflows.get(name).ok_or_else(|| {
            config_error(
                "selected workflow does not exist",
                "template",
                None,
                None,
                Some("unknown_template"),
            )
            .with_detail("template", serde_json::json!(name))
        })
    }

    /// Resolve every verifier the selected workflow's policy references, in
    /// sorted key order, with its definition and scope digests.
    fn resolve_verifiers(
        &self,
        workflow_name: &str,
        workflow: &WorkflowConfig,
    ) -> Result<BTreeMap<String, serde_json::Value>, OlorError> {
        let policy = &workflow.policy;
        let mut keys: BTreeSet<&str> = BTreeSet::new();
        keys.extend(
            policy
                .required_verifiers
                .values()
                .flatten()
                .map(String::as_str),
        );
        keys.extend(policy.minimum_class.keys().map(String::as_str));
        keys.extend(policy.reuse.keys().map(String::as_str));
        keys.extend(
            policy
                .require_exploration_complete
                .iter()
                .map(String::as_str),
        );
        keys.extend(policy.allow_import.iter().map(String::as_str));
        keys.extend(policy.allow_agent_assertion.iter().map(String::as_str));
        keys.extend(policy.allow_empty_scan.iter().map(String::as_str));
        let mut resolved = BTreeMap::new();
        for key in keys {
            let verifier = self.config.verifiers.get(key).ok_or_else(|| {
                config_error(
                    "workflow references an unknown verifier",
                    &format!("workflows.{workflow_name}.policy"),
                    None,
                    None,
                    Some("unknown_verifier_reference"),
                )
                .with_detail("verifier", serde_json::json!(key))
            })?;
            resolved.insert(
                key.to_owned(),
                serde_json::json!({
                    "key": key,
                    "revision": verifier.revision,
                    "definition_sha256": verifier_definition_sha256(key, verifier),
                    "input_scope_digest": verifier_input_scope_digest(verifier),
                    "config": verifier,
                }),
            );
        }
        Ok(resolved)
    }

    /// Waiver rules applicable to the resolved verifiers, sorted by rule digest
    /// so the snapshot never depends on declaration order.
    fn resolve_waiver_rules(
        &self,
        resolved_verifiers: &BTreeMap<String, serde_json::Value>,
    ) -> Vec<serde_json::Value> {
        let mut rules: Vec<&AllowedWaiverRule> = self
            .config
            .waivers
            .allowed
            .iter()
            .filter(|rule| resolved_verifiers.contains_key(&rule.verifier))
            .collect();
        rules.sort_by_key(|rule| waiver_rule_digest(rule));
        rules
            .into_iter()
            .map(|rule| {
                serde_json::json!({
                    "verifier": rule.verifier,
                    "config_rule_digest": waiver_rule_digest(rule),
                    "rule": rule,
                })
            })
            .collect()
    }
}

impl ConfigFile {
    /// Deterministic semantic validation. No database, no filesystem, no
    /// subprocess: the same bytes always produce the same first failure.
    pub fn validate(&self) -> Result<(), OlorError> {
        if self.config_version != CONFIG_VERSION {
            return Err(unsupported_version(i64::from(self.config_version)));
        }
        for (key, role) in &self.roles {
            validate_name(key, &format!("roles.{key}"))?;
            if let Some(description) = &role.description {
                validate_text(description, &format!("roles.{key}.description"))?;
            }
        }
        for (key, verifier) in &self.verifiers {
            validate_name(key, &format!("verifiers.{key}"))?;
            validate_verifier(key, verifier)?;
        }
        for (key, workflow) in &self.workflows {
            validate_name(key, &format!("workflows.{key}"))?;
            if let Some(summary) = &workflow.summary {
                validate_text(summary, &format!("workflows.{key}.summary"))?;
            }
            // One shared DAG validator, reused verbatim: config never grows a
            // second implementation of graph legality. Its `details.field` is a
            // bare graph field, so it is scoped to the declaring workflow here.
            crate::storage::validate_stage_graph_spec(&workflow.stage_graph())
                .map_err(|error| scoped_graph_error(error, key))?;
            validate_workflow_policy(key, workflow, self)?;
            validate_review_details(key, workflow, self)?;
        }
        if let Some(default) = &self.workflow.default {
            validate_name(default, "workflow.default")?;
            if !self.workflows.contains_key(default) {
                return Err(config_error(
                    "default workflow does not exist",
                    "workflow.default",
                    None,
                    None,
                    Some("unknown_template"),
                )
                .with_detail("template", serde_json::json!(default)));
            }
        }
        validate_waivers(&self.waivers, &self.verifiers, &self.workflows)
    }
}

/// Scope a stage-graph validator failure to the workflow that declared it, so
/// `details.field` stays a stable configuration path.
fn scoped_graph_error(error: OlorError, workflow: &str) -> OlorError {
    let field = error
        .details()
        .get("field")
        .and_then(serde_json::Value::as_str)
        .map(|field| format!("workflows.{workflow}.{field}"));
    match field {
        Some(field) => error.with_detail("field", serde_json::json!(field)),
        None => error,
    }
}

/// Identity of a waiver rule: the tuple a grant can never repeat.
type WaiverRuleIdentity<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>);

/// `[waivers.allowed]` rules must resolve and must never contradict themselves.
fn validate_waivers(
    waivers: &WaiverConfig,
    verifiers: &BTreeMap<String, VerifierConfig>,
    workflows: &BTreeMap<String, WorkflowConfig>,
) -> Result<(), OlorError> {
    let stage_keys: BTreeSet<&str> = workflows
        .values()
        .flat_map(|workflow| workflow.stages.iter().map(|stage| stage.key.as_str()))
        .collect();
    let mut seen: BTreeSet<WaiverRuleIdentity<'_>> = BTreeSet::new();
    for (index, rule) in waivers.allowed.iter().enumerate() {
        let field = format!("waivers.allowed[{index}]");
        if !verifiers.contains_key(&rule.verifier) {
            return Err(config_error(
                "waiver references an unknown verifier",
                &format!("{field}.verifier"),
                None,
                None,
                Some("unknown_verifier_reference"),
            )
            .with_detail("verifier", serde_json::json!(rule.verifier)));
        }
        if let Some(stage) = &rule.stage {
            validate_name(stage, &format!("{field}.stage"))?;
            if !stage_keys.contains(stage.as_str()) {
                return Err(config_error(
                    "waiver references an unknown stage key",
                    &format!("{field}.stage"),
                    None,
                    None,
                    Some("unknown_stage_reference"),
                )
                .with_detail("stage", serde_json::json!(stage)));
            }
        }
        if let Some(scope) = &rule.scope {
            validate_name(scope, &format!("{field}.scope"))?;
        }
        if let Some(diagnostic) = &rule.diagnostic {
            validate_name(diagnostic, &format!("{field}.diagnostic"))?;
        }
        if rule.max_duration_ms == Some(0) {
            return Err(config_error(
                "max_duration_ms must be positive",
                &format!("{field}.max_duration_ms"),
                None,
                None,
                Some("out_of_bounds"),
            ));
        }
        if rule.allow_permanent && rule.require_expiry {
            return Err(config_error(
                "permanent waivers conflict with required expiry",
                &field,
                None,
                None,
                Some("contradictory_policy"),
            ));
        }
        let identity = (
            rule.verifier.as_str(),
            rule.stage.as_deref(),
            rule.scope.as_deref(),
            rule.diagnostic.as_deref(),
        );
        if !seen.insert(identity) {
            return Err(config_error(
                "duplicate waiver rule",
                &field,
                None,
                None,
                Some("duplicate_reference"),
            ));
        }
    }
    Ok(())
}

/// Policy references must resolve, must not repeat, and must not contradict
/// each other or the verifier definitions they point at.
fn validate_workflow_policy(
    name: &str,
    workflow: &WorkflowConfig,
    config: &ConfigFile,
) -> Result<(), OlorError> {
    let stage_keys: BTreeSet<&str> = workflow
        .stages
        .iter()
        .map(|stage| stage.key.as_str())
        .collect();
    let policy = &workflow.policy;
    for (stage, verifiers) in &policy.required_verifiers {
        let field = format!("workflows.{name}.policy.required_verifiers.{stage}");
        if !stage_keys.contains(stage.as_str()) {
            return Err(config_error(
                "policy references an unknown stage key",
                &field,
                None,
                None,
                Some("unknown_stage_reference"),
            )
            .with_detail("stage", serde_json::json!(stage)));
        }
        if verifiers.is_empty() {
            return Err(config_error(
                "policy requires an empty verifier list",
                &field,
                None,
                None,
                Some("empty_policy"),
            ));
        }
        let mut seen = BTreeSet::new();
        for verifier in verifiers {
            if !config.verifiers.contains_key(verifier) {
                return Err(config_error(
                    "policy references an unknown verifier",
                    &field,
                    None,
                    None,
                    Some("unknown_verifier_reference"),
                )
                .with_detail("verifier", serde_json::json!(verifier)));
            }
            if !seen.insert(verifier) {
                return Err(config_error(
                    "policy repeats a verifier reference",
                    &field,
                    None,
                    None,
                    Some("duplicate_reference"),
                )
                .with_detail("verifier", serde_json::json!(verifier)));
            }
        }
    }
    let mut references: Vec<(&str, &str)> = Vec::new();
    references.extend(
        policy
            .minimum_class
            .keys()
            .map(|key| (key.as_str(), "minimum_class")),
    );
    references.extend(policy.reuse.keys().map(|key| (key.as_str(), "reuse")));
    for (verifier, field_name) in references {
        if !config.verifiers.contains_key(verifier) {
            return Err(config_error(
                "policy references an unknown verifier",
                &format!("workflows.{name}.policy.{field_name}.{verifier}"),
                None,
                None,
                Some("unknown_verifier_reference"),
            )
            .with_detail("verifier", serde_json::json!(verifier)));
        }
    }
    for set_name in [
        "require_exploration_complete",
        "allow_import",
        "allow_agent_assertion",
        "allow_empty_scan",
    ] {
        let entries = match set_name {
            "require_exploration_complete" => &policy.require_exploration_complete,
            "allow_import" => &policy.allow_import,
            "allow_agent_assertion" => &policy.allow_agent_assertion,
            _ => &policy.allow_empty_scan,
        };
        for verifier in entries {
            let verifier_config = config.verifiers.get(verifier).ok_or_else(|| {
                config_error(
                    "policy references an unknown verifier",
                    &format!("workflows.{name}.policy.{set_name}.{verifier}"),
                    None,
                    None,
                    Some("unknown_verifier_reference"),
                )
                .with_detail("verifier", serde_json::json!(verifier))
            })?;
            if set_name == "require_exploration_complete" && !verifier_config.require_complete {
                return Err(config_error(
                    "exploration completeness cannot be required of a verifier that never claims completeness",
                    &format!("workflows.{name}.policy.{set_name}.{verifier}"),
                    None,
                    None,
                    Some("contradictory_policy"),
                )
                .with_detail("verifier", serde_json::json!(verifier)));
            }
        }
    }
    Ok(())
}

/// Review references resolve to declared roles and stages of this workflow.
fn validate_review_details(
    name: &str,
    workflow: &WorkflowConfig,
    config: &ConfigFile,
) -> Result<(), OlorError> {
    let Some(review) = &workflow.policy.review else {
        return Ok(());
    };
    let field = format!("workflows.{name}.policy.review");
    validate_name(&review.mode, &format!("{field}.mode"))?;
    validate_name(&review.role, &format!("{field}.role"))?;
    if !config.roles.contains_key(&review.role) {
        return Err(config_error(
            "review references an unknown role",
            &format!("{field}.role"),
            None,
            None,
            Some("unknown_role_reference"),
        )
        .with_detail("role", serde_json::json!(review.role)));
    }
    if let Some(stage) = &review.stage_key {
        validate_name(stage, &format!("{field}.stage_key"))?;
        if !workflow.stages.iter().any(|node| &node.key == stage) {
            return Err(config_error(
                "review references an unknown stage key",
                &format!("{field}.stage_key"),
                None,
                None,
                Some("unknown_stage_reference"),
            )
            .with_detail("stage", serde_json::json!(stage)));
        }
    }
    Ok(())
}

fn validate_verifier(key: &str, verifier: &VerifierConfig) -> Result<(), OlorError> {
    let prefix = format!("verifiers.{key}");
    if verifier.revision == 0 {
        return Err(config_error(
            "revision must be positive",
            &format!("{prefix}.revision"),
            None,
            None,
            Some("out_of_bounds"),
        ));
    }
    validate_argv(&verifier.argv, &format!("{prefix}.argv"))?;
    validate_relative_path(&verifier.cwd, &format!("{prefix}.cwd"))?;
    let mut env_names = BTreeSet::new();
    for name in &verifier.env_allowlist {
        if name.is_empty()
            || !name
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_')
        {
            return Err(config_error(
                "environment allowlist entries must be variable names",
                &format!("{prefix}.env_allowlist"),
                None,
                None,
                Some("invalid_value"),
            ));
        }
        if !env_names.insert(name) {
            return Err(config_error(
                "environment allowlist repeats a variable name",
                &format!("{prefix}.env_allowlist"),
                None,
                None,
                Some("duplicate_reference"),
            ));
        }
    }
    if !(MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS).contains(&verifier.timeout_ms) {
        return Err(config_error(
            "timeout_ms is outside the supported range",
            &format!("{prefix}.timeout_ms"),
            None,
            None,
            Some("out_of_bounds"),
        )
        .with_detail("range", serde_json::json!([MIN_TIMEOUT_MS, MAX_TIMEOUT_MS])));
    }
    if !(MIN_OUTPUT_BYTES..=MAX_OUTPUT_BYTES).contains(&verifier.max_output_bytes) {
        return Err(config_error(
            "max_output_bytes is outside the supported range",
            &format!("{prefix}.max_output_bytes"),
            None,
            None,
            Some("out_of_bounds"),
        )
        .with_detail(
            "range",
            serde_json::json!([MIN_OUTPUT_BYTES, MAX_OUTPUT_BYTES]),
        ));
    }
    if verifier.input_scope.is_empty() {
        return Err(config_error(
            "input_scope must declare at least one path",
            &format!("{prefix}.input_scope"),
            None,
            None,
            Some("empty_policy"),
        ));
    }
    for path in &verifier.input_scope {
        validate_relative_path(path, &format!("{prefix}.input_scope"))?;
    }
    if verifier.input_scope.len() > 1 && verifier.input_scope.iter().any(|path| path == ".") {
        return Err(config_error(
            "the repository root scope must be the only input_scope entry",
            &format!("{prefix}.input_scope"),
            None,
            None,
            Some("contradictory_policy"),
        ));
    }
    let mut exit_codes = BTreeSet::new();
    if verifier.success_exit_codes.is_empty() {
        return Err(config_error(
            "success_exit_codes must not be empty",
            &format!("{prefix}.success_exit_codes"),
            None,
            None,
            Some("empty_policy"),
        ));
    }
    for code in &verifier.success_exit_codes {
        if !exit_codes.insert(code) {
            return Err(config_error(
                "success_exit_codes repeats an exit code",
                &format!("{prefix}.success_exit_codes"),
                None,
                None,
                Some("duplicate_reference"),
            ));
        }
    }
    if verifier.allow_shell && !recognized_shell(&verifier.argv) {
        return Err(config_error(
            "allow_shell requires a recognized sh -c or cmd /c argv form",
            &format!("{prefix}.argv"),
            None,
            None,
            Some("invalid_value"),
        ));
    }
    if let Some(argv) = &verifier.version_argv {
        validate_argv(argv, &format!("{prefix}.version_argv"))?;
    }
    Ok(())
}

/// argv is always an array of non-empty strings without control characters.
fn validate_argv(argv: &[String], field: &str) -> Result<(), OlorError> {
    if argv.is_empty()
        || argv
            .iter()
            .any(|argument| argument.is_empty() || argument.chars().any(char::is_control))
    {
        return Err(config_error(
            "argv must contain nonempty strings without control characters",
            field,
            None,
            None,
            Some("invalid_value"),
        ));
    }
    Ok(())
}

/// The only shell forms `allow_shell` accepts; execution stays argv-array.
fn recognized_shell(argv: &[String]) -> bool {
    argv.len() >= 3
        && ((matches!(argv[0].as_str(), "sh" | "/bin/sh") && argv[1] == "-c")
            || (matches!(argv[0].as_str(), "cmd" | "cmd.exe") && argv[1] == "/c"))
}

/// Portable, repository-relative lexical path validation.
///
/// Rejects empty and control/NUL characters, any backslash, a leading `/`, a
/// drive root, and any absolute, `.` or `..` component. `.` is accepted only as
/// a whole root scope. Symlink containment is rechecked right before execution,
/// never here.
fn validate_relative_path(value: &str, field: &str) -> Result<(), OlorError> {
    let invalid = || {
        config_error(
            "path must be portable and repository-relative",
            field,
            None,
            None,
            Some("invalid_path"),
        )
        .with_detail("value", serde_json::json!(value))
    };
    if value.is_empty() || value.chars().any(char::is_control) || value.contains('\\') {
        return Err(invalid());
    }
    if value.starts_with('/') {
        return Err(invalid());
    }
    let bytes = value.as_bytes();
    if bytes.len() > 1 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(invalid());
    }
    if value == "." {
        return Ok(());
    }
    if value
        .split('/')
        .any(|component| component.is_empty() || component == "." || component == "..")
    {
        return Err(invalid());
    }
    Ok(())
}

fn validate_name(value: &str, field: &str) -> Result<(), OlorError> {
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err(config_error(
            "value must be nonempty and contain no control characters",
            field,
            None,
            None,
            Some("invalid_value"),
        ));
    }
    Ok(())
}

fn validate_text(value: &str, field: &str) -> Result<(), OlorError> {
    if value.chars().any(char::is_control) {
        return Err(config_error(
            "value contains a control character",
            field,
            None,
            None,
            Some("invalid_value"),
        ));
    }
    Ok(())
}

/// Step 2 of the validation order: version before any deeper parsing.
fn check_config_version(value: &toml::Value) -> Result<(), OlorError> {
    let Some(table) = value.as_table() else {
        return Err(config_error(
            "configuration root must be a table",
            "",
            None,
            None,
            Some("invalid_value"),
        ));
    };
    let Some(version) = table.get("config_version") else {
        return Ok(());
    };
    let version = version.as_integer().ok_or_else(|| {
        config_error(
            "config_version must be an integer",
            "config_version",
            None,
            None,
            Some("invalid_value"),
        )
    })?;
    if version != i64::from(CONFIG_VERSION) {
        return Err(unsupported_version(version));
    }
    Ok(())
}

fn unsupported_version(version: i64) -> OlorError {
    config_error(
        "unsupported configuration version",
        "config_version",
        None,
        None,
        Some("unsupported_config_version"),
    )
    .with_detail("config_version", serde_json::json!(version))
    .with_detail(
        "supported_config_version",
        serde_json::json!(CONFIG_VERSION),
    )
}

/// Strict TOML key walk against the declared schema, at every depth, including
/// vector elements (stage nodes, graph edges and waiver rules).
fn validate_keys(value: &toml::Value) -> Result<(), OlorError> {
    let Some(root) = value.as_table() else {
        return Err(config_error(
            "configuration root must be a table",
            "",
            None,
            None,
            Some("invalid_value"),
        ));
    };
    check_keys(
        root,
        "",
        &[
            "config_version",
            "workflow",
            "roles",
            "workflows",
            "verifiers",
            "waivers",
        ],
    )?;
    if let Some(table) = root.get("workflow").and_then(toml::Value::as_table) {
        check_keys(table, "workflow", &["default"])?;
    }
    if let Some(roles) = root.get("roles").and_then(toml::Value::as_table) {
        for (name, role) in roles {
            if let Some(table) = role.as_table() {
                check_keys(table, &format!("roles.{name}"), &["kind", "description"])?;
            }
        }
    }
    if let Some(workflows) = root.get("workflows").and_then(toml::Value::as_table) {
        for (name, workflow) in workflows {
            let base = format!("workflows.{name}");
            if let Some(table) = workflow.as_table() {
                check_keys(
                    table,
                    &base,
                    &["stages", "dependencies", "summary", "policy"],
                )?;
                if let Some(policy) = table.get("policy").and_then(toml::Value::as_table) {
                    check_keys(
                        policy,
                        &format!("{base}.policy"),
                        &[
                            "required_verifiers",
                            "minimum_class",
                            "require_exploration_complete",
                            "allow_import",
                            "allow_agent_assertion",
                            "allow_empty_scan",
                            "reuse",
                            "review",
                        ],
                    )?;
                    if let Some(review) = policy.get("review").and_then(toml::Value::as_table) {
                        check_keys(
                            review,
                            &format!("{base}.policy.review"),
                            &["mode", "role", "stage_key"],
                        )?;
                    }
                }
            }
            if let Some(nodes) = workflow.get("stages").and_then(toml::Value::as_array) {
                for (index, node) in nodes.iter().enumerate() {
                    if let Some(table) = node.as_table() {
                        check_keys(
                            table,
                            &format!("{base}.stages[{index}]"),
                            &[
                                "key",
                                "title",
                                "description",
                                "required",
                                "assignee",
                                "approver",
                                "depends_on",
                            ],
                        )?;
                    }
                }
            }
            if let Some(edges) = workflow.get("dependencies").and_then(toml::Value::as_array) {
                for (index, edge) in edges.iter().enumerate() {
                    if let Some(table) = edge.as_table() {
                        check_keys(
                            table,
                            &format!("{base}.dependencies[{index}]"),
                            &["stage", "depends_on"],
                        )?;
                    }
                }
            }
        }
    }
    if let Some(verifiers) = root.get("verifiers").and_then(toml::Value::as_table) {
        for (name, verifier) in verifiers {
            if let Some(table) = verifier.as_table() {
                check_keys(
                    table,
                    &format!("verifiers.{name}"),
                    &[
                        "revision",
                        "argv",
                        "cwd",
                        "env_allowlist",
                        "timeout_ms",
                        "max_output_bytes",
                        "protocol",
                        "verification_class",
                        "require_complete",
                        "input_scope",
                        "allow_shell",
                        "version_argv",
                        "success_exit_codes",
                        "stable_identity",
                        "baseline_policy",
                    ],
                )?;
            }
        }
    }
    if let Some(waivers) = root.get("waivers").and_then(toml::Value::as_table) {
        check_keys(waivers, "waivers", &["allowed"])?;
        if let Some(rules) = waivers.get("allowed").and_then(toml::Value::as_array) {
            for (index, rule) in rules.iter().enumerate() {
                if let Some(table) = rule.as_table() {
                    check_keys(
                        table,
                        &format!("waivers.allowed[{index}]"),
                        &[
                            "verifier",
                            "stage",
                            "scope",
                            "diagnostic",
                            "require_expiry",
                            "max_duration_ms",
                            "allow_permanent",
                        ],
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn check_keys(
    table: &toml::map::Map<String, toml::Value>,
    prefix: &str,
    allowed: &[&str],
) -> Result<(), OlorError> {
    if let Some(key) = table.keys().find(|key| !allowed.contains(&key.as_str())) {
        let field = if prefix.is_empty() {
            key.to_string()
        } else {
            format!("{prefix}.{key}")
        };
        return Err(config_error(
            "unknown configuration key",
            &field,
            None,
            None,
            Some("unknown_key"),
        ));
    }
    Ok(())
}

fn parse_error(error: &toml::de::Error, text: &str, reason: &str) -> OlorError {
    let position = error
        .span()
        .and_then(|range| line_column(text, range.start));
    match position {
        Some((line, column)) => config_error(
            &format!("cannot parse configuration: {error}"),
            "",
            Some(line),
            Some(column),
            Some(reason),
        ),
        None => config_error(
            &format!("cannot parse configuration: {error}"),
            "",
            None,
            None,
            Some(reason),
        ),
    }
}

/// One-based line/column of a byte offset, never splitting a UTF-8 character.
fn line_column(text: &str, byte: usize) -> Option<(usize, usize)> {
    let prefix = text.get(..byte)?;
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let column = prefix
        .rsplit('\n')
        .next()
        .map_or(1, |line| line.chars().count() + 1);
    Some((line, column))
}

fn config_error(
    message: &str,
    field: &str,
    line: Option<usize>,
    column: Option<usize>,
    reason: Option<&str>,
) -> OlorError {
    let mut error = OlorError::usage(format!("invalid Olorin configuration: {message}"));
    if !field.is_empty() {
        error = error.with_detail("field", serde_json::json!(field));
    }
    if let Some(reason) = reason {
        error = error.with_detail("reason", serde_json::json!(reason));
    }
    if let Some(line) = line {
        error = error.with_detail("line", serde_json::json!(line));
    }
    if let Some(column) = column {
        error = error.with_detail("column", serde_json::json!(column));
    }
    error
}

/// Attach the declaration file path to every configuration failure.
fn with_path(mut error: OlorError, path: &Path) -> OlorError {
    if error.details().get("path").is_none() {
        error = error.with_detail("path", serde_json::json!(path));
    }
    error
}

fn serialization_error(error: serde_json::Error) -> OlorError {
    OlorError::internal(format!("cannot serialize resolved configuration: {error}"))
}

/// Lowercase hexadecimal SHA-256 of exactly these bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Canonical JSON pair `(verifier_key, VerifierConfig)`, fixed field order.
#[derive(Serialize)]
struct VerifierDefinitionRef<'a> {
    key: &'a str,
    verifier: &'a VerifierConfig,
}

/// `definition_sha256` over the canonical JSON pair `(key, VerifierConfig)`.
///
/// Serialization of these plain structs cannot fail: no maps, no floats and no
/// non-string keys, so the digest is stable across runs and platforms.
pub fn verifier_definition_sha256(key: &str, verifier: &VerifierConfig) -> String {
    let canonical = serde_json::to_vec(&VerifierDefinitionRef { key, verifier })
        .expect("verifier definition is serializable");
    sha256_hex(&canonical)
}

/// Sorted, de-duplicated `input_scope` used for scope identity.
pub fn normalized_input_scope(verifier: &VerifierConfig) -> Vec<String> {
    let unique: BTreeSet<&String> = verifier.input_scope.iter().collect();
    unique.into_iter().cloned().collect()
}

/// `input_scope_digest`: scope only, independent of the verifier definition.
pub fn verifier_input_scope_digest(verifier: &VerifierConfig) -> String {
    let canonical =
        serde_json::to_vec(&normalized_input_scope(verifier)).expect("input scope is serializable");
    sha256_hex(&canonical)
}

/// `config_rule_digest` over the canonical JSON of one waiver rule.
pub fn waiver_rule_digest(rule: &AllowedWaiverRule) -> String {
    let canonical = serde_json::to_vec(rule).expect("waiver rule is serializable");
    sha256_hex(&canonical)
}

/// `config.validate` shape for a repository with no declaration file.
pub fn absent_validate_result(root: &Path) -> ValidateResult {
    ValidateResult {
        configured: false,
        path: root.join(CONFIG_FILE_RELATIVE),
        config_version: CONFIG_VERSION,
        config_digest: None,
        workflow_count: 0,
        verifier_count: 0,
        warnings: Vec::new(),
    }
}

/// `config.effective` shape for a repository with no declaration file: ad hoc,
/// no digest, no template.
pub fn absent_effective_result() -> EffectiveResult {
    EffectiveResult {
        configured: false,
        config_version: CONFIG_VERSION,
        source: "none".into(),
        mode: "ad_hoc".into(),
        config_digest: None,
        source_path: None,
        selected_template: None,
        role_names: Vec::new(),
        stages: Vec::new(),
        required_verifiers: BTreeMap::new(),
        minimum_class: BTreeMap::new(),
    }
}

/// Create an atomic, same-directory replacement of the declaration file.
///
/// Only `init --apply` calls this, and only after the candidate validated, so a
/// rejected candidate never writes anything. No other Olorin state is created.
pub fn atomic_write_config(path: &Path, bytes: &[u8]) -> Result<(), OlorError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| {
        OlorError::storage(format!("cannot create configuration directory: {error}"))
            .with_detail("path", serde_json::json!(parent))
    })?;
    let temporary = parent.join(format!(".config.toml.{}.tmp", std::process::id()));
    let result = (|| {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|error| {
                OlorError::storage(format!(
                    "cannot create configuration temporary file: {error}"
                ))
                .with_detail("path", serde_json::json!(temporary))
            })?;
        file.write_all(bytes).map_err(|error| {
            OlorError::storage(format!("cannot write configuration: {error}"))
                .with_detail("path", serde_json::json!(temporary))
        })?;
        file.sync_all().map_err(|error| {
            OlorError::storage(format!("cannot sync configuration: {error}"))
                .with_detail("path", serde_json::json!(temporary))
        })?;
        drop(file);
        fs::rename(&temporary, path).map_err(|error| {
            OlorError::storage(format!("cannot atomically replace configuration: {error}"))
                .with_detail("path", serde_json::json!(path))
        })?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
