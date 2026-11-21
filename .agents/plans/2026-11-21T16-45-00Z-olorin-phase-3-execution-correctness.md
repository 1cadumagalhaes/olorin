# Olorin Fase 3 — Execution correctness

## Objetivo e limites

Sobre a Fase 2 concluída em `main` (`251c007`; 202 testes), entregar a semântica completa de execução correta definida em `docs/spec/olorin.md` (§3, §4, §6, §7, §8) e congelada em `docs/phase-3-contract.md`:

- **Schema v3 aditivo** (`task_closures`, `stage_assignments`, `stage_supersessions`, `attempts`, `claims`) preservando integralmente tabelas, linhas e recibos v1 e v2.
- **Módulo puro `src/execution.rs`** (zero SQL/I/O) para elegibilidade sobre o DAG, derivação de `stale`, fencing, congelamento de definição ativa e regras de fechamento.
- **Claims, leases e tentativas imutáveis:** aquisição atômica exclusiva (inclusive com claim `stale` continuando a ocupar o stage até recuperação/liberação/transferência explícita), renovação explícita (recusada após expiração), fencing por `ClaimId` + `Generation`, snapshot da definição executada, atribuição e supersessão de stages, e guardas de segurança nos verbos da Fase 2.
- **Submissão, revisão e fechamento terminal:** `stage submit` (`succeeded`/`failed`/`blocked`, com atalhos atômicos `--self-accept` e `--complete-task`), `stage accept`/`reject` pelo aprovador efetivo, e `task complete`/`fail`/`cancel` irreversíveis com invalidação atômica de claims abertos.
- **CLI e testes reais:** comandos `olor`, corridas multiprocesso, expiração real de lease, fault injection e validação independente.

**Fora do escopo:** findings, evidências, referências externas, `worktree bind/unbind`, painel de workflow em `olor status` (`workflow.implemented` permanece `false`), saída human-readable, empacotamento e escolha de licença.

## Sequência de microcommits e orquestração

1. **Contrato & tipos compartilhados (Orquestrador)** + **Wave 1 em paralelo (DeepSeek V4.1 Flash 1017 via OpenCode Go)**:
   - Worker 1A: `src/execution.rs` (máquina de estados pura + testes unitários exaustivos).
   - Worker 1B: `src/storage/schema.rs`, `src/storage/codec.rs`, `src/storage/execution.rs`, `src/storage/mod.rs`, `tests/phase3_schema.rs`, atualização de `SCHEMA_VERSION` em `tests/phase2_work.rs`.
   - Microcommit 1: `feat(execution): add schema v3 and pure execution state machine`.
2. **Wave 2 em paralelo (DeepSeek V4.1 Flash 1017 via OpenCode Go)**:
   - Worker 2A: `src/storage/claim.rs`, guardas em `src/storage/{task,stage,dag}.rs`, enriquecimento de `TaskDetail`/`StageDetail` e `tests/phase3_claims.rs`.
   - Worker 2B: `src/storage/review.rs` (`submit`, `accept`, `reject`, `close_task`) e `tests/phase3_review_closure.rs`.
   - Microcommit 2: `feat(claims): add stage claims, leases, assignment, supersession, and execution guards`.
   - Microcommit 3: `feat(review): add attempt submission, review decisions, and terminal task closure`.
3. **Wave 3 (DeepSeek V4.1 Flash 1017 via OpenCode Go)**:
   - Worker 3: `src/cli/mod.rs` + `tests/phase3_cli.rs` (CLI completo, corridas multiprocesso, stale real, fluxo de task simples em 2 comandos, imutabilidade terminal).
   - Microcommit 4: `feat(cli): expose Phase 3 execution, review, and task closure commands`.
4. **Wave 4 — Validação independente em paralelo (Gemini 4 Hydrogen)**:
   - Validator 1: storage, migração v0/v1/v2→v3, constraints/índices (`EXPLAIN QUERY PLAN`), concorrência, fencing e fault injection.
   - Validator 2: CLI, contrato JSON/exit codes, elegibilidade, papéis, revisão, atalhos de task simples, imutabilidade terminal e invariantes da spec.
5. **Fechamento (Orquestrador)**: correção de achados confirmados, atualização de `README.md` e deste plano, `make check` verde.
