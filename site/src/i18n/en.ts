export interface GraphNodeCopy {
  id: string;
  label: string;
  state: string;
  kind: 'work' | 'ok' | 'claimed' | 'eligible' | 'blocked';
  summary: string;
}

export interface InspectorGuardRow {
  guard: string;
  check: string;
  result: string;
  status: 'pass' | 'fail' | 'skip';
}

export interface InspectorFactRow {
  table: string;
  key: string;
  effect: string;
  status: 'pass' | 'fail' | 'skip';
}

export interface InspectorOutcomeCopy {
  id: 'valid' | 'fenced';
  label: string;
  exitBadge: string;
  command: string;
  factsSummary: string;
  factsFoot: string;
  factsRows: InspectorFactRow[];
  guardsSummary: string;
  guardsFoot: string;
  guardsRows: InspectorGuardRow[];
  jsonSummary: string;
  jsonStdout: string;
  jsonFoot: string;
}

export const en = {
  locale: 'en' as const,
  skipToContent: 'Skip to content',
  meta: {
    homeTitle: 'Olorin, execution state for coding agents',
    homeDescription: 'A local SQLite ledger for work items, stage graphs, claims and reviews. Every command prints one JSON document with an exit code for the error class.',
    docsTitle: 'Documentation, Olorin',
    docsDescription: 'Install Olorin, upgrade from schema v5 to v6, scope and paginate reads, and parse the JSON contract and exit codes.',
    changelogTitle: 'Changelog, Olorin',
    changelogDescription: 'Release history, storage schema versions and upgrade notes for Olorin.',
  },
  nav: {
    ariaLabel: 'Primary navigation',
    docs: 'Docs',
    changelog: 'Changelog',
    llms: 'llms.txt',
    github: 'GitHub',
    locale: 'PT-BR',
    switchAria: 'Switch language to Brazilian Portuguese',
  },
  footer: {
    ariaLabel: 'Footer navigation',
    line: 'Olorin 0.3.0, AGPL-3.0-or-later.',
  },
  home: {
    hero: {
      title: ['Execution state', 'for coding agents'],
      lead: 'A local SQLite ledger for work items, stage graphs, claims and reviews. Every command prints one JSON document with an exit code for the error class.',
      cta: 'Read the docs',
      commandPrefix: '$',
      commandA: 'curl -fsSL https://cadumagalhaes.dev/olorin/install.sh | sh',
      commandJoin: '&&',
      commandB: 'olor status --path .',
      graphAriaLabel: 'Interactive spatial graph showing a work item and five stages with derived execution states',
      graphHint: 'Stage graph with derived states. Drag to orbit, click any node.',
      nodes: [
        { id: 'work', label: 'work_01a1', state: 'open', kind: 'work', summary: 'work_01a1: open work item linked to one registered repository.' },
        { id: 'contract', label: 'contract', state: 'accepted', kind: 'ok', summary: 'contract: accepted attempt, unblocks slice-a and slice-b.' },
        { id: 'slice-a', label: 'slice-a', state: 'claimed', kind: 'claimed', summary: 'slice-a: claimed by worker-a with generation 1 fence.' },
        { id: 'slice-b', label: 'slice-b', state: 'eligible', kind: 'eligible', summary: 'slice-b: eligible to claim, all predecessors accepted.' },
        { id: 'integrate', label: 'integrate', state: 'blocked', kind: 'blocked', summary: 'integrate: blocked_by_dependencies until slice-a and slice-b are accepted.' },
        { id: 'verify', label: 'verify', state: 'blocked', kind: 'blocked', summary: 'verify: blocked_by_dependencies until integrate is accepted.' },
      ] satisfies GraphNodeCopy[],
    },
    inspector: {
      heading: 'What Olorin does',
      lead: 'Follow one write through the ledger. Switch between an accepted write and a fenced worker.',
      tabsAria: 'Ledger responsibilities',
      modeAria: 'Write outcome',
      tabs: [
        {
          id: 'facts' as const,
          title: 'Records facts',
          body: 'Repositories, work items, stage graphs, leased claims, attempts, reviews, findings and evidence live in one local SQLite file.',
        },
        {
          id: 'transitions' as const,
          title: 'Validates transitions',
          body: 'Writes check entity versions, roles, graph cycles and claim generations in one transaction. A refused write leaves the ledger untouched.',
        },
        {
          id: 'json' as const,
          title: 'Reports JSON',
          body: 'Each command writes one JSON document to stdout with its payload under .result. Stderr stays empty and the exit code carries the error class.',
        },
      ],
      tableHeaders: {
        facts: ['Table', 'Row', 'Write effect'],
        transitions: ['Guard', 'Evaluated against ledger', 'Result'],
      },
      outcomes: [
        {
          id: 'valid',
          label: 'Valid write',
          exitBadge: 'exit 0',
          command: '$ olor stage submit stage_01a1... --claim-id claim_01a2... \\\n    --generation 2 --outcome succeeded \\\n    --no-evidence --reason "docs only" \\\n    --idempotency-key submit-2 --actor worker-b \\\n    --session sess-2 --harness cli',
          factsSummary: 'Valid write: rows written in olorin.sqlite3 (WAL)',
          factsFoot: 'COMMIT, exit 0',
          factsRows: [
            { table: 'claims', key: 'claim_01a2', effect: 'end_reason = submitted', status: 'pass' },
            { table: 'attempts', key: 'att_01a2', effect: 'lifecycle = submitted, review_state = pending_review', status: 'pass' },
            { table: 'idempotency_keys', key: 'submit-2', effect: 'stored receipt bytes for replay', status: 'pass' },
          ],
          guardsSummary: 'Valid write: checks inside BEGIN IMMEDIATE',
          guardsFoot: 'COMMIT, exit 0',
          guardsRows: [
            { guard: 'idempotency_key', check: 'submit-2 not replayed with different bytes', result: 'pass', status: 'pass' },
            { guard: 'task_open', check: 'task_01a1 status is open', result: 'pass', status: 'pass' },
            { guard: 'claim_fence', check: 'claim_01a2 matches active generation 2', result: 'pass', status: 'pass' },
            { guard: 'claim_holder', check: 'worker-b holds the claim and lease is live', result: 'pass', status: 'pass' },
          ],
          jsonSummary: 'Valid write: one JSON doc on stdout, 0 B stderr',
          jsonStdout: '{\n  "schema_version": 1,\n  "ok": true,\n  "command": "stage.submit",\n  "result": {\n    "attempt": {\n      "id": "att_01a2...",\n      "state": { "lifecycle": "submitted", "review": { "state": "pending_review" } }\n    }\n  }\n}',
          jsonFoot: 'stderr: 0 bytes, exit 0',
        },
        {
          id: 'fenced',
          label: 'Fenced claim',
          exitBadge: 'exit 4',
          command: '$ olor stage submit stage_01a1... --claim-id claim_01a1... \\\n    --generation 1 --outcome succeeded \\\n    --no-evidence --reason "docs only" \\\n    --idempotency-key submit-a-1 --actor worker-a \\\n    --session sess-1 --harness cli',
          factsSummary: 'Fenced claim: olorin.sqlite3 rolled back',
          factsFoot: 'ROLLBACK, exit 4',
          factsRows: [
            { table: 'claims', key: 'claim_01a2', effect: 'unchanged, generation 2 stays active', status: 'skip' },
            { table: 'attempts', key: 'att_01a2', effect: 'unchanged, active attempt preserved', status: 'skip' },
            { table: 'idempotency_keys', key: 'submit-a-1', effect: 'not written on refused transition', status: 'fail' },
          ],
          guardsSummary: 'Fenced claim: checks inside BEGIN IMMEDIATE',
          guardsFoot: 'ROLLBACK, exit 4',
          guardsRows: [
            { guard: 'idempotency_key', check: 'submit-a-1 not seen before', result: 'pass', status: 'pass' },
            { guard: 'task_open', check: 'task_01a1 status is open', result: 'pass', status: 'pass' },
            { guard: 'claim_fence', check: 'claim_01a1 gen 1 != active gen 2', result: 'claim_fenced', status: 'fail' },
            { guard: 'claim_holder', check: 'skipped after refusal', result: 'skipped', status: 'skip' },
          ],
          jsonSummary: 'Fenced claim: error JSON on stdout, 0 B stderr',
          jsonStdout: '{\n  "schema_version": 1,\n  "ok": false,\n  "command": "stage.submit",\n  "error": {\n    "code": "conflict",\n    "details": { "reason": "claim_fenced", "current_generation": 2 },\n    "next_actions": [{ "code": "reread-stage", "hint": "run olor stage show" }]\n  }\n}',
          jsonFoot: 'stderr: 0 bytes, exit 4',
        },
      ] satisfies InspectorOutcomeCopy[],
    },
    notList: {
      heading: 'What it is not',
      lead: 'Four boundaries that stay outside the binary.',
      items: [
        { lead: 'Not an agent runner.', body: 'Olorin never starts a process, calls a model, or picks the next step.' },
        { lead: 'Not a task tracker.', body: 'There is no web UI, no daemon, and no human-formatted output.' },
        { lead: 'Not access control.', body: 'Owner, editor and approver are recorded names, not authentication.' },
        { lead: 'Not a Git wrapper.', body: 'Olorin reads Git context and never writes inside your repository.' },
      ],
    },
    build: {
      heading: 'Install',
      lead: 'Prebuilt binaries for Linux and macOS (x86_64, aarch64) and Windows (x86_64), or build with Rust 1.100 and git.',
      docsCta: 'Docs',
      snippet: '# Install the prebuilt binary, SHA-256 verified, runs olor migrate\ncurl -fsSL https://cadumagalhaes.dev/olorin/install.sh | sh\nolor status --path .\n\n# Register a repository and create a claimed task\nexport OLOR_ACTOR=me OLOR_SESSION=sess-1 OLOR_HARNESS=cli\nolor repo register --path . --idempotency-key reg-1\nolor work create --title "Ship site" --repository repo_01a1... \\\n  --idempotency-key work-1\nolor task create --work work_01a1... --title "Add docs" \\\n  --simple --claim --idempotency-key task-1',
    },
  },
  docs: {
    title: 'Documentation',
    intro: 'Install the binary, upgrade an existing store, read scoped pages, and parse the JSON contract. Detailed CLI flags stay in the repository.',
    tocAria: 'On this page',
    toc: [
      { id: 'install', label: 'Install and paths' },
      { id: 'upgrade', label: 'Upgrade v5 to v6' },
      { id: 'scope', label: 'Scope and pagination' },
      { id: 'contract', label: 'JSON and exit codes' },
      { id: 'precedence', label: 'Stage precedence' },
      { id: 'telemetry', label: 'Local telemetry' },
      { id: 'references', label: 'References' },
    ],
    install: {
      heading: 'Install and default state paths',
      intro: 'Prebuilt binaries for Linux and macOS (x86_64, aarch64) and Windows (x86_64). The installer verifies SHA-256 and runs olor migrate. Source fallback: Rust 1.100 and git, not crates.io.',
      command: 'curl -fsSL https://cadumagalhaes.dev/olorin/install.sh | sh\nirm https://cadumagalhaes.dev/olorin/install.ps1 | iex\ncargo install --git https://github.com/1cadumagalhaes/olorin.git --locked\nolor migrate\nolor --version\nolor status --path .',
      pathIntro: 'Without --db-path, Olorin resolves <state_root>/olorin/olorin.sqlite3 from the first non-empty absolute path below. Relative environment values are ignored.',
      pathHeaders: ['Platform', 'First choice', 'Fallback'],
      pathRows: [
        ['Linux and Unix', '$XDG_STATE_HOME', '$HOME/.local/state'],
        ['macOS', '$XDG_STATE_HOME', '$HOME/Library/Application Support'],
        ['Windows', '%LOCALAPPDATA%', '%APPDATA%'],
      ],
      moreLabel: 'Full installation and troubleshooting table in docs/installation.md',
    },
    upgrade: {
      heading: 'Upgrading from 0.2.0 to 0.3.0',
      intro: 'Storage schema v6 (0.3.0) extends v5 (0.2.0) additively inside one BEGIN IMMEDIATE transaction: three side tables, no ALTER TABLE, no row rewritten. A v4 file from 0.1.0 goes straight to v6 in the same call.',
      command: 'olor migrate\n# {"schema_version":1,"ok":true,"command":"migrate","result":{"applied":true,"from":5,"to":6,"reason":null}}',
      bullets: [
        'The installer runs olor migrate automatically. After cargo install, run olor migrate yourself.',
        'Reads never migrate. Running olor status against a v5 file exits 6 with migration_required.',
        'The upgrade is one way. Copy the SQLite file first if you may need to run 0.2.0 again, because 0.2.0 refuses a v6 file with schema_too_new (exit 6).',
        'On a machine with no database yet, olor migrate exits 0 with storage_not_initialized and creates no file.',
      ],
    },
    scope: {
      heading: 'Read scope and pagination',
      intro: 'work list, task list and finding list default to the repository resolved read-only from --path (current directory by default). Every list payload includes scope ("repository" or "global") and repository_id.',
      command: 'olor task list                      # scope: "repository"\nolor task list --all-repositories   # scope: "global"\nolor task list --repository repo_01a1...\nolor task list --limit 50 --cursor <CURSOR>',
      bullets: [
        'Combining --repository and --all-repositories fails with usage (exit 2).',
        'Explicit entity filters (--work, --task, --stage) are not narrowed by the implicit repository scope.',
        '--limit defaults to 50 and accepts 1 to 200. Responses include next_cursor and has_more.',
        'Cursors are opaque and bound to their resolved scope. Replaying a cursor under another repository fails with usage (exit 2).',
        'Bounded nested lists report truncation explicitly: active_tasks_total and active_tasks_has_more on status, and tasks_total and tasks_has_more on work payloads.',
      ],
    },
    contract: {
      heading: 'JSON contract and exit codes',
      intro: 'Every invocation prints one JSON document to stdout and keeps stderr empty. Read .result on success (never .data) and .error.{code,message,details,next_actions} on failure.',
      command: '{"schema_version":1,"ok":true,"command":"task.show","result":{...}}\n{"schema_version":1,"ok":false,"command":"stage.submit","error":{"code":"conflict","message":"...","details":{"reason":"claim_fenced"},"next_actions":[{"code":"...","hint":"..."}]}}',
      headers: ['Exit', 'Error class', 'Meaning'],
      rows: [
        ['0', 'success', 'Command succeeded. status and repo inspect also exit 0 for unavailable context.'],
        ['2', 'usage', 'Invalid flag, value, id form, scope combination or cursor.'],
        ['3', 'not_found', 'Requested repository, work item, task, stage, attempt or finding does not exist.'],
        ['4', 'conflict, ambiguous', 'Stale expected version, fenced claim, active claim collision, idempotency key mismatch or ambiguous repo match.'],
        ['5', 'invalid_transition', 'Valid request refused by current state, unmet dependencies, deferral, role check or closed task.'],
        ['6', 'storage', 'Missing database on read, migration_required, schema_too_new, corrupt data or Git discovery failure.'],
        ['7', 'not_implemented', 'Operation reserved for a later milestone.'],
        ['8', 'internal', 'Unexpected invariant failure.'],
        ['10', 'work remains', 'olor gate only: inside a success envelope, it means runnable work remains. It is not an error class.'],
      ],
    },
    precedence: {
      heading: 'Derived stage state precedence',
      intro: 'Stages have no mutable state column. Olorin evaluates these rules top to bottom on every read and returns the first match. Hover or focus a row to isolate its rule.',
      rules: [
        { rank: '1', condition: 'The stage was superseded by another stage.', state: 'superseded', eligible: false },
        { rank: '2', condition: 'Any attempt of the stage was accepted.', state: 'accepted', eligible: false },
        { rank: '3', condition: 'The parent task is completed, failed or cancelled.', state: 'task_closed', eligible: false },
        { rank: '4a', condition: 'An open claim has a live lease.', state: 'claimed', eligible: false },
        { rank: '4b', condition: 'An open claim has an expired lease (never auto-released).', state: 'stale', eligible: false },
        { rank: '5', condition: 'A succeeded attempt waits for approver review.', state: 'submitted', eligible: false },
        { rank: '6', condition: 'An active task or stage deferral applies.', state: 'deferred', eligible: false },
        { rank: '7', condition: 'Any explicit predecessor stage is not accepted.', state: 'blocked_by_dependencies', eligible: false },
        { rank: '8', condition: 'The latest attempt was submitted with outcome blocked.', state: 'externally_blocked', eligible: false },
        { rank: '9', condition: 'All earlier rules failed to match.', state: 'eligible', eligible: true },
      ],
    },
    telemetry: {
      heading: 'Local telemetry',
      intro: 'Every invocation appends one JSON line to <state_root>/olorin-telemetry/events.jsonl. The binary has no network code, and records hold only frozen command ids, exit codes, error reasons, duration and optional actor metadata (never titles, paths or arguments).',
      command: 'OLOR_TELEMETRY=0 olor status --path .',
    },
    references: {
      heading: 'Canonical references in the repository',
      intro: 'Command flags and state-machine details live once in the repository so web pages do not drift.',
      llmsLabel: 'llms.txt',
      llmsNote: 'Machine entry point served at the root of this site and checked by make llms-check.',
      items: [
        { label: 'docs/state-machine.md', path: 'docs/state-machine.md', note: 'Version boundaries, claim fencing, roles and the full details.reason table.' },
        { label: 'docs/cli-examples.md', path: 'docs/cli-examples.md', note: 'Copy-pasteable workflows, graph authoring and idempotency replay.' },
        { label: 'integrations/skills/olorin/references/commands.md', path: 'integrations/skills/olorin/references/commands.md', note: 'All 51 leaf subcommands with exact flags and result fields.' },
        { label: 'docs/installation.md', path: 'docs/installation.md', note: 'Default state paths, upgrade procedure and troubleshooting table.' },
        { label: 'integrations/README.md', path: 'integrations/README.md', note: 'Always-on AGENTS.md snippet, skill setup and telemetry jq recipes.' },
        { label: 'integrations/skills/olorin/SKILL.md', path: 'integrations/skills/olorin/SKILL.md', note: 'Coordinator, worker and reviewer playbooks.' },
      ],
    },
  },
  changelog: {
    title: 'Changelog',
    intro: 'Behavior changes, storage schema versions and upgrade notes per release.',
    schemaPrefix: 'Schema',
    changesHeading: 'Behavior changes',
    upgradeHeading: 'Upgrade notes',
    docsLink: 'Upgrade guide in Docs',
    sourceLink: 'View CHANGELOG.md on GitHub',
  },
};

type Widen<T> = T extends string
  ? string
  : T extends boolean
    ? boolean
    : T extends readonly (infer U)[]
      ? Widen<U>[]
      : T extends object
        ? { [K in keyof T]: Widen<T[K]> }
        : T;

export type SiteCopy = Widen<typeof en>;
