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

## Execução e encerramento

Implementação entregue em `ead8a5e` (contrato congelado, tipos `AttemptId`/`ClaimId`/`LeaseDuration`/DTOs, máquina de estados pura `src/execution.rs`, schema v3 aditivo com migrações `0/1/2→3`, decoders e helpers indexados), `15e28c5` (`src/storage/claim.rs`, `src/storage/review.rs`, enriquecimento de `TaskDetail`/`StageDetail` e guardas de execução/terminalidade nos verbos da Fase 2) e `1e146b6` (superfície CLI completa em `src/cli/mod.rs` e testes reais multiprocesso em `tests/phase3_cli.rs`), todos implementados por **DeepSeek V4.1 Flash 1017** (OpenCode Go) com propriedade disjunta de arquivos nas Waves 1 e 2.

Duas validações independentes em paralelo no **Gemini 4 Hydrogen** no baseline `1e146b6`: ambas **PASS WITH MINOR FINDINGS** (0 bloqueadores; 14/14 invariantes aplicáveis da spec §7 aprovados; #12 Findings adiado para a Fase 4; 392 testes verdes + 5/5 repetições das corridas multiprocesso + probes reais no binário `olor`).

Achados corrigidos diretamente pela orquestração em `50864f5`:
1. Fechada brecha de lógica 3-valued no `CHECK` de `attempts` (`review_state IS NOT NULL` exigido quando `execution_outcome = 'succeeded'`) com teste de regressão em `tests/phase3_schema.rs`.
2. Autorização em `release_claim` movida antes de `require_task_open` e `require_claim_fenced` para que callers sem autoridade não descubram `task_status`, `current_claim_id`, `current_generation` nem `holder`.
3. Alinhada a ordem §8 (`expected_stage_version` antes de `stage_superseded`) em `assign_stage` e `set_stage_approver`.
4. Endurecido `src/storage/codec.rs` para rejeitar `interrupted` com campos de `submission` e strings vazias `Some("")` em campos opcionais de razão/nota.
5. Adicionados teste explícito de colisão/rollback `1→3` com objeto v3 em `tests/phase3_schema.rs` e cobertura CLI de todos os verbos restantes em task fechada + conflito de idempotência em `tests/phase3_cli.rs`.

Gates finais após `50864f5`: `make check` (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`) verde com **394 testes passando, 0 falhando, 0 ignorados**; pureza de `src/dag.rs`, `src/roles.rs` e `src/execution.rs` e ausência de SQL/processos em `src/cli/` confirmadas. Sem push ou remoto; Fase 4 ainda não iniciada.
