# Phase 6 contract — typed blockers and evidence metadata

Schema v6 is additive only. It adds side tables without `ALTER TABLE`, rewriting existing rows, or backfilling legacy data. Existing v5 blocked attempts remain unclassified; status reports them with null classification/action.

The following DDL is the frozen schema-v6 addition:

```sql
CREATE TABLE attempt_blockers (
    attempt_id BLOB NOT NULL PRIMARY KEY
        CHECK (typeof(attempt_id)='blob' AND length(attempt_id)=16)
        REFERENCES attempts(id) ON DELETE RESTRICT,
    class TEXT NOT NULL CHECK (class = 'external'),
    unblock_action TEXT NOT NULL CHECK (length(unblock_action) > 0),
    recorded_at_ms INTEGER NOT NULL,
    recorded_by_actor TEXT NOT NULL CHECK (length(recorded_by_actor) > 0),
    recorded_by_session TEXT,
    recorded_by_harness TEXT
) STRICT;

CREATE TABLE attempt_evidence_waivers (
    attempt_id BLOB NOT NULL PRIMARY KEY
        CHECK (typeof(attempt_id)='blob' AND length(attempt_id)=16)
        REFERENCES attempts(id) ON DELETE RESTRICT,
    reason TEXT NOT NULL CHECK (length(reason) > 0),
    waived_at_ms INTEGER NOT NULL,
    waived_by_actor TEXT NOT NULL CHECK (length(waived_by_actor) > 0),
    waived_by_session TEXT,
    waived_by_harness TEXT
) STRICT;

CREATE TABLE evidence_artifacts (
    evidence_id BLOB NOT NULL PRIMARY KEY
        CHECK (typeof(evidence_id)='blob' AND length(evidence_id)=16)
        REFERENCES evidence(id) ON DELETE RESTRICT,
    uri TEXT NOT NULL CHECK (length(uri) > 0),
    sha256 TEXT NOT NULL
        CHECK (length(sha256)=64 AND sha256=lower(sha256) AND sha256 NOT GLOB '*[^0-9a-f]*'),
    media_type TEXT CHECK (media_type IS NULL OR length(media_type) > 0),
    recorded_at_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX evidence_artifacts_sha256 ON evidence_artifacts (sha256);
```

`attempt_blockers.class` is constrained to `external`; `deprioritized` is represented by a deadline-backed stage deferral, and `failed` by `--outcome failed`. The blocker row is inserted atomically with its submitted attempt. The `attempt_evidence_waivers` and `evidence_artifacts` tables are now wired: waivers are recorded in the successful submit transaction, and artifact metadata is inserted atomically beside immutable evidence rows.
