#!/bin/sh
# 04-matrix: read-only queries behind docs/research/usage-review/04-matrix.{md,json}
# No database, no Olorin write verb, no network. Every grep is bounded.
set -u
OLORIN=${OLORIN:-$HOME/Projects/olorin}
T3=${T3:-$HOME/Projects/t3code}

echo "== 1. Olorin doc inventory (line counts) =="
wc -l "$OLORIN"/README.md "$OLORIN"/DESIGN.md "$OLORIN"/docs/architecture.md \
      "$OLORIN"/docs/spec/olorin.md "$OLORIN"/docs/phase-*-contract.md \
      "$OLORIN"/integrations/pi/README.md "$OLORIN"/integrations/skills/olorin/SKILL.md

echo "== 2. Olorin leaf-command arithmetic (families and counts) =="
grep -oE '^## [a-z]+ \([0-9]+\)' "$OLORIN"/integrations/skills/olorin/references/commands.md

echo "== 3. T3 orchestration tool names documented =="
grep -oE '^### `[a-z0-9_]+`' "$T3"/docs/orchestration-v2/orchestrator-mcp-server.md

echo "== 4a. T3 toolkit tool names registered with Tool.make =="
grep -rhoE 'Tool\.make\("[a-z0-9_]+"' "$T3"/apps/server/src/mcp/toolkits \
  | sed 's/Tool.make("//;s/"//' | sort -u | tr '\n' ' '; echo

echo "== 4b. T3 toolkit names with the t3_ prefix (other registration helper) =="
grep -rhoE '"t3_[a-z0-9_]+"' "$T3"/apps/server/src/mcp/toolkits | sort -u | tr '\n' ' '; echo

echo "== 5. 'claimed' in the T3 MCP tree (expect only completionDelivery state) =="
grep -rn '"claimed"' "$T3"/apps/server/src/mcp --include=*.ts | head -3

echo "== 6. dependency edges between T3 threads (expect 0 hits) =="
grep -rn "dependsOn\|depends_on" "$T3"/docs/orchestration-v2/*.md | head -3 || echo "0 hits"

echo "== 7. Olorin search verb (expect 0 hits) =="
grep -n "search" "$OLORIN"/integrations/skills/olorin/references/commands.md || echo "0 hits"

echo "== 8. T3 linked-environment and worktree tool names =="
grep -rhoE '"t3_(environment|worktree)_[a-z0-9_]+"' \
  "$T3"/apps/server/src/mcp/toolkits/environment "$T3"/apps/server/src/mcp/toolkits/worktree \
  | sort -u | tr '\n' ' '; echo

echo "== 9. Olorin release under study =="
olor --version
date -u +%Y-%m-%dT%H:%M:%SZ
