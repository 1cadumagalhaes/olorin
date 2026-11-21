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
