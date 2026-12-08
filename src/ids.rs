//! Entity identifiers: compact, private-field newtypes over [`uuid::Uuid`].
//!
//! Contract (frozen, see `docs/implementation-contract.md`):
//!
//! * one distinct type per entity, so a `WorktreeId` can never be passed where
//!   a `RepositoryId` is expected;
//! * text/JSON form is `<prefix><canonical lowercase hyphenated uuid>`;
//! * SQLite form is a 16-byte BLOB;
//! * generation always produces a UUIDv7, parsing accepts any 128-bit UUID;
//! * UUID ordering is never treated as causal or execution order.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize, Serializer};

/// Failure to parse or decode an entity id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdFormatError {
    message: String,
}

impl IdFormatError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for IdFormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for IdFormatError {}

macro_rules! entity_id {
    ($(#[$meta:meta])* $name:ident, $prefix:literal, $entity:literal) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(uuid::Uuid);

        impl $name {
            /// Canonical text prefix, including the trailing underscore.
            pub const PREFIX: &'static str = $prefix;
            /// Human-readable entity name used in error details.
            pub const ENTITY: &'static str = $entity;

            /// Generate a fresh UUIDv7-backed id.
            pub fn generate() -> Self {
                Self(uuid::Uuid::now_v7())
            }

            /// Wrap an existing UUID. No prefix or version check is implied;
            /// callers that decode untrusted text must use [`Self::parse`].
            pub fn from_uuid(uuid: uuid::Uuid) -> Self {
                Self(uuid)
            }

            pub fn as_uuid(&self) -> uuid::Uuid {
                self.0
            }

            /// Encode as the 16-byte BLOB stored in SQLite.
            pub fn to_blob(&self) -> [u8; 16] {
                *self.0.as_bytes()
            }

            /// Decode the 16-byte BLOB form, rejecting any other length.
            pub fn from_blob(bytes: &[u8]) -> Result<Self, IdFormatError> {
                let array: [u8; 16] = bytes.try_into().map_err(|_| {
                    IdFormatError::new(format!(
                        "{} id blob must be exactly 16 bytes, found {}",
                        $entity,
                        bytes.len()
                    ))
                })?;
                Ok(Self(uuid::Uuid::from_bytes(array)))
            }

            /// Parse the canonical text form: prefix plus lowercase hyphenated UUID.
            pub fn parse(text: &str) -> Result<Self, IdFormatError> {
                let rest = text.strip_prefix($prefix).ok_or_else(|| {
                    IdFormatError::new(format!(
                        "{} id must start with `{}`",
                        $entity, $prefix
                    ))
                })?;
                let uuid = uuid::Uuid::parse_str(rest).map_err(|_| {
                    IdFormatError::new(format!("{} id has an invalid UUID payload", $entity))
                })?;
                if uuid.hyphenated().to_string() != rest {
                    return Err(IdFormatError::new(format!(
                        "{} id must use the canonical lowercase hyphenated UUID form",
                        $entity
                    )));
                }
                Ok(Self(uuid))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}{}", $prefix, self.0.hyphenated())
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(self, f)
            }
        }

        impl FromStr for $name {
            type Err = IdFormatError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                Self::parse(text)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Self, D::Error> {
                let text = <String as Deserialize>::deserialize(deserializer)?;
                $name::parse(&text).map_err(serde::de::Error::custom)
            }
        }
    };
}

entity_id!(
    /// Identity of a logical repository: one local Git storage instance
    /// (`git rev-parse --git-common-dir` of a known checkout).
    RepositoryId,
    "repo_",
    "repository"
);

entity_id!(
    /// Identity of one physical working checkout of a registered repository.
    WorktreeId,
    "wt_",
    "worktree"
);

entity_id!(
    /// Identity of a work item: an objective spanning tasks and repositories.
    WorkItemId,
    "work_",
    "work item"
);

entity_id!(
    /// Identity of a task inside one work item.
    TaskId,
    "task_",
    "task"
);

entity_id!(
    /// Identity of one stage in a task's dependency graph.
    StageId,
    "stage_",
    "stage"
);

entity_id!(
    /// Identity of one execution attempt of a stage.
    AttemptId,
    "att_",
    "attempt"
);

entity_id!(
    /// Identity of one exclusive execution claim on a stage.
    ClaimId,
    "claim_",
    "claim"
);

entity_id!(
    /// Identity of one repository-scoped durable finding.
    FindingId,
    "find_",
    "finding"
);

entity_id!(
    /// Identity of one lightweight evidence item attached to an attempt or finding.
    EvidenceId,
    "ev_",
    "evidence"
);

entity_id!(
    /// Identity of one external reference attached to an Olorin entity.
    ExternalRefId,
    "ref_",
    "external ref"
);

entity_id!(PolicySnapshotId, "psnap_", "policy snapshot");
entity_id!(VerificationRunId, "vrun_", "verification run");
entity_id!(VerificationWaiverId, "vwaiv_", "verification waiver");
entity_id!(VerificationBaselineId, "vbase_", "verification baseline");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ids_roundtrip_through_canonical_text() {
        let repository = RepositoryId::generate();
        let worktree = WorktreeId::generate();

        let repository_text = repository.to_string();
        let worktree_text = worktree.to_string();
        assert!(repository_text.starts_with("repo_"));
        assert!(worktree_text.starts_with("wt_"));
        assert_eq!(repository_text.len(), "repo_".len() + 36);
        assert_eq!(RepositoryId::parse(&repository_text), Ok(repository));
        assert_eq!(WorktreeId::parse(&worktree_text), Ok(worktree));
        assert_eq!(repository.as_uuid().get_version_num(), 7);
        assert_eq!(worktree.as_uuid().get_version_num(), 7);
    }

    #[test]
    fn generated_ids_are_unique() {
        let first = RepositoryId::generate();
        let second = RepositoryId::generate();
        assert_ne!(first, second);
    }

    #[test]
    fn parsing_enforces_prefix_and_canonical_uuid_form() {
        let uuid = uuid::Uuid::now_v7();
        let canonical = format!("repo_{}", uuid.hyphenated());

        assert!(RepositoryId::parse(&canonical).is_ok());
        // wrong entity prefix
        assert!(RepositoryId::parse(&format!("wt_{}", uuid.hyphenated())).is_err());
        // no prefix
        assert!(RepositoryId::parse(&uuid.hyphenated().to_string()).is_err());
        // uppercase is not the canonical form
        assert!(RepositoryId::parse(&canonical.to_uppercase().replace("REPO_", "repo_")).is_err());
        // trailing characters are not accepted
        assert!(RepositoryId::parse(&format!("{canonical}0")).is_err());
        assert!(RepositoryId::parse("repo_").is_err());
    }

    #[test]
    fn blobs_are_sixteen_bytes_and_roundtrip() {
        let repository = RepositoryId::generate();
        let blob = repository.to_blob();
        assert_eq!(blob.len(), 16);
        assert_eq!(RepositoryId::from_blob(&blob), Ok(repository));

        assert!(RepositoryId::from_blob(&blob[..15]).is_err());
        let mut longer = blob.to_vec();
        longer.push(0);
        assert!(RepositoryId::from_blob(&longer).is_err());
        assert!(RepositoryId::from_blob(&[]).is_err());
    }

    #[test]
    fn serde_uses_prefixed_text_and_rejects_invalid_payloads() {
        let repository = RepositoryId::generate();
        let json = serde_json::to_string(&repository).expect("serializes");
        assert_eq!(json, format!("\"{repository}\""));

        let decoded: RepositoryId = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(decoded, repository);

        let error = serde_json::from_str::<RepositoryId>("\"repo_not-a-uuid\"");
        assert!(error.is_err());
        let error = serde_json::from_str::<WorktreeId>(&json);
        assert!(error.is_err());
    }

    #[test]
    fn distinct_entity_types_keep_distinct_prefixes() {
        assert_ne!(RepositoryId::PREFIX, WorktreeId::PREFIX);
        assert_eq!(RepositoryId::ENTITY, "repository");
        assert_eq!(WorktreeId::ENTITY, "worktree");
    }

    #[test]
    fn phase_two_ids_have_their_own_prefixes_and_never_cross_parse() {
        let work_item = WorkItemId::generate();
        let task = TaskId::generate();
        let stage = StageId::generate();

        assert!(work_item.to_string().starts_with("work_"));
        assert!(task.to_string().starts_with("task_"));
        assert!(stage.to_string().starts_with("stage_"));
        assert_eq!(work_item.to_string().len(), "work_".len() + 36);
        assert_eq!(task.to_string().len(), "task_".len() + 36);
        assert_eq!(stage.to_string().len(), "stage_".len() + 36);

        assert_eq!(WorkItemId::parse(&work_item.to_string()), Ok(work_item));
        assert_eq!(TaskId::parse(&task.to_string()), Ok(task));
        assert_eq!(StageId::parse(&stage.to_string()), Ok(stage));

        // A task id is never a work item id, and vice versa.
        assert!(WorkItemId::parse(&task.to_string()).is_err());
        assert!(TaskId::parse(&stage.to_string()).is_err());
        assert!(StageId::parse(&work_item.to_string()).is_err());
        assert_eq!(
            TaskId::parse(&task.to_string()).map(|id| id.to_blob()),
            Ok(task.to_blob())
        );
    }

    #[test]
    fn phase_three_ids_have_distinct_prefixes_and_never_cross_parse() {
        let attempt = AttemptId::generate();
        let claim = ClaimId::generate();

        assert!(attempt.to_string().starts_with("att_"));
        assert!(claim.to_string().starts_with("claim_"));
        assert_eq!(attempt.to_string().len(), "att_".len() + 36);
        assert_eq!(claim.to_string().len(), "claim_".len() + 36);
        assert_eq!(AttemptId::parse(&attempt.to_string()), Ok(attempt));
        assert_eq!(ClaimId::parse(&claim.to_string()), Ok(claim));
        assert!(AttemptId::parse(&claim.to_string()).is_err());
        assert!(ClaimId::parse(&attempt.to_string()).is_err());
        assert_eq!(AttemptId::from_blob(&attempt.to_blob()), Ok(attempt));
        assert_eq!(ClaimId::from_blob(&claim.to_blob()), Ok(claim));
    }

    #[test]
    fn phase_four_ids_have_distinct_prefixes_and_never_cross_parse() {
        let finding = FindingId::generate();
        let evidence = EvidenceId::generate();
        let external_ref = ExternalRefId::generate();

        assert!(finding.to_string().starts_with("find_"));
        assert!(evidence.to_string().starts_with("ev_"));
        assert!(external_ref.to_string().starts_with("ref_"));
        assert_eq!(FindingId::parse(&finding.to_string()), Ok(finding));
        assert_eq!(EvidenceId::parse(&evidence.to_string()), Ok(evidence));
        assert_eq!(
            ExternalRefId::parse(&external_ref.to_string()),
            Ok(external_ref)
        );
        assert!(FindingId::parse(&evidence.to_string()).is_err());
        assert!(EvidenceId::parse(&external_ref.to_string()).is_err());
        assert!(ExternalRefId::parse(&finding.to_string()).is_err());
        assert_eq!(FindingId::from_blob(&finding.to_blob()), Ok(finding));
        assert_eq!(EvidenceId::from_blob(&evidence.to_blob()), Ok(evidence));
        assert_eq!(
            ExternalRefId::from_blob(&external_ref.to_blob()),
            Ok(external_ref)
        );
    }
}
