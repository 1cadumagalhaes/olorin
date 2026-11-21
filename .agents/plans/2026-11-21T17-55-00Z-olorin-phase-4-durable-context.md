# Olorin Fase 4 — Durable context

## Objetivo e limites

Sobre a Fase 3 concluída e validada em `main` (`c04b78b`; 394 testes), entregar o contexto durável de repositório especificado em `docs/spec/olorin.md` (§2, §3, §5, §6, §7 #12/#13, §8) e congelado em `docs/phase-4-contract.md`:

- **Schema v4 aditivo** (`findings`, `evidence`, `external_refs`, `worktree_work_item_bindings`), preservando integralmente linhas e recibos v1, v2 e v3.
- **Findings por repositório (`finding add/update/list/show`):** persistem e continuam editáveis mesmo após o fechamento terminal da task de origem (Invariante #12), com concorrência otimista (`Finding.version`) e disposições explícitas (`open`/`resolved`/`dismissed`/`deferred`).
- **Evidências leves (`evidence add/list`):** ligadas a `attempt` ou `finding`, com `kind`, referência externa e/ou texto inline curto (máx. 4096 bytes), descrição e proveniência (`source`), sem atestação automática.
- **Referências externas (`ref add/list`):** ligadas a `work_item`, `task`, `stage`, `attempt` ou `finding`, sem sincronização remota.
- **Vínculo explícito de worktree (`worktree bind/unbind`):** associação 1-para-0..1 explícita por worktree registrado, nunca inferida em leitura ou claim.
- **`olor status` conciso e ciente do repositório:** resumo somente-leitura das tasks abertas, contagens reais de stages (`eligible`/`claimed`/`stale`/`submitted`/`blocked_by_dependencies`), work item vinculado e contagem de findings `open`, sem fabricar números quando o DB não existe ou o repo não está registrado.

**Fora do escopo:** empacotamento cross-platform, saída human-readable, escolha de licença, daemons, sincronização com APIs externas e retenção especulativa.

## Orquestração

1. **Contrato & tipos compartilhados (Orquestrador):** `docs/phase-4-contract.md`, `src/ids.rs`, `src/models.rs` + ajuste pré-DB de `task editors set` em `src/cli/mod.rs`.
2. **Wave 1 (DeepSeek V4.1 Flash 1017 — OpenCode Go):** Schema v4 aditivo (`0/1/2/3→4`), decoders em `src/storage/codec.rs`, `tests/phase4_schema.rs`.
3. **Wave 2 em paralelo 3× (DeepSeek V4.1 Flash 1017 — OpenCode Go, arquivos disjuntos):**
   - Worker 2A: `src/storage/finding.rs` + `tests/phase4_findings.rs`.
   - Worker 2B: `src/storage/context.rs` + `src/storage/work.rs` (`bound_worktree_ids`) + `tests/phase4_context.rs`.
   - Worker 2C: `src/storage/status.rs` + `src/status.rs` + `tests/phase4_status.rs` + atualização das asserções `workflow.implemented` em `tests/foundation_cli.rs` e `tests/phase3_cli.rs`.
4. **Wave 3 (DeepSeek V4.1 Flash 1017 — OpenCode Go):** CLI completo em `src/cli/mod.rs` + `tests/phase4_cli.rs`.
5. **Wave 4 em paralelo 2× (Gemini 4 Hydrogen):** validação independente de storage/schema/índices e de CLI/status/invariantes (15/15 invariantes do MVP).
6. **Fechamento (Orquestrador):** correção de qualquer achado (incluindo minor), `README.md`, este plano e `make check` verde.

## Execução e encerramento

Implementação entregue em `da49f89` (contrato congelado, `FindingId`/`EvidenceId`/`ExternalRefId`, DTOs/validadores, schema v4 aditivo com migrações `0/1/2/3→4`, decoders estritos e validação pré-DB de `task editors set`), `b04f176` (`src/storage/finding.rs`, `src/storage/context.rs`, `src/storage/work.rs`, `src/storage/status.rs`, `src/status.rs` e suítes `phase4_findings`/`phase4_context`/`phase4_status`) e `1a184e9` (superfície CLI completa em `src/cli/mod.rs` e testes E2E reais em `tests/phase4_cli.rs`), todos implementados por **DeepSeek V4.1 Flash 1017** (OpenCode Go) com Waves 2A/2B/2C em paralelo sobre arquivos disjuntos.

Duas validações independentes em paralelo no **Gemini 4 Hydrogen** no baseline `1a184e9`: ambas **PASS WITH MINOR FINDINGS** (0 bloqueadores; **15/15 invariantes do MVP** em `docs/spec/olorin.md` §7 aprovados; 18/18 verificações SQLite 3VL/CHECK rejeitadas; query plans indexados verificados; probes reais no binário `olor` sem mutação em leituras).

Todos os achados (1 importante + 4 menores + notas) foram corrigidos diretamente em `75860c2`:
1. Rejeição pré-DB em `src/cli/mod.rs` para `finding update --disposition dismissed|deferred --clear-reason` e `--disposition open --reason ...` (sem abrir/criar banco), com documentação clara no help e testes em `tests/phase4_cli.rs`.
2. `src/storage/work.rs` usa busca indexada por `work_item_id` em `describe_work_item` (`bound_worktrees_of`) e filtra `bound_worktrees` por `repository` quando fornecido em `list_work_items`.
3. `src/storage/finding.rs` passa `&description` validado para `CanonicalUpdate`.
4. `src/storage/status.rs` usa `codec::required_text` e `codec::integer` em `load_open_tasks` para reportar corrupção como `InvalidPersistedData`.
5. Doc comment de `src/storage/mod.rs` atualizado para schema v4 e teste explícito de deduplicação de work item sobreposto (repositório + binding de worktree) adicionado em `tests/phase4_status.rs`.

Gates finais após `75860c2`: `make check` (`fmt`, `clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`) verde com **431 testes passando, 0 falhando, 0 ignorados**. Sem push ou remoto; Fase 5 (hardening e empacotamento) ainda não iniciada.
