# Olorin Fase 5 — Hardening and usable release

## Objetivo e limites

Sobre as Fases 1–4 concluídas em `main` (`dd1388b`; 431 testes; 15/15 invariantes do MVP verificados), concluir o endurecimento e os entregáveis de release utilizável definidos em `docs/spec/olorin.md` (§7, §8, §9, §11):

- **Suporte cross-platform de diretórios e empacotamento (`src/paths.rs`, `Cargo.toml`, `Makefile`, `.github/workflows/ci.yml`):**
  - Resolução de banco padrão explícita e testável para Linux (`$XDG_STATE_HOME` / `$HOME/.local/state`), macOS (`$XDG_STATE_HOME` / `$HOME/Library/Application Support`) e Windows (`%LOCALAPPDATA%` / `%APPDATA%`), sempre respeitando `--db-path` primeiro e rejeitando caminhos relativos/vazios sem adivinhar.
  - Perfil `[profile.release]`, alvos `release`/`install` no `Makefile` e matriz CI cross-platform (Linux, macOS, Windows). `publish = false` permanece mantido até a escolha formal da licença pelo usuário (AGPL-3.0-only proposta).
- **Cobertura exaustiva de idempotência e fault injection (`tests/phase5_hardening.rs`):**
  - Matriz completa de replay idêntico byte-a-byte, conflito por mutação de payload e conflito cross-operation cobrindo todos os verbos de escrita das Fases 1–4.
  - Injeção de falhas no meio da transação via triggers SQLite `RAISE(ABORT, ...)` (zero backdoors em produção) provando rollback total em mutações compostas (`task create --simple --claim`, `stage transfer`, `stage submit --self-accept --complete-task`, `task fail`/`cancel`, `stage supersede`, escrita do recibo `idempotency_keys` e migração `3→4`).
- **Testes baseados em propriedades determinísticos (`tests/phase5_properties.rs`):**
  - Gerador determinístico com seed (zero dependências externas novas) testando 500 DAGs aleatórios + fuzzing multiator da máquina de estados completa contra SQLite real, verificando todos os invariantes e `PRAGMA foreign_key_check` a cada passo.
- **Cenários end-to-end single/multiagente (`tests/phase5_scenarios.rs`):**
  - Binário `olor` real em cenários completos: task simples com finding durável, feature multiagente multi-repositório (crash/stale/recover, transfer/fencing, rejeição, supersessão, evidências, refs, fechamento, status) e contenção de 8 processos concorrentes mistos com `PRAGMA integrity_check` e `PRAGMA foreign_key_check`.
- **Documentação de release (`docs/state-machine.md`, `docs/cli-examples.md`, `docs/installation.md`, `README.md`):**
  - Referência completa da máquina de estados, receitas CLI copiáveis e verificadas contra o binário real e guia de instalação/upgrade cross-platform.

## Orquestração

1. **Cross-platform paths & packaging (Orquestrador):** `src/paths.rs`, integração em `src/cli/mod.rs`, `Cargo.toml`, `Makefile`, `.github/workflows/ci.yml` → Microcommit 1.
2. **Wave 1 em paralelo 3× (DeepSeek V4.1 Flash 1017 — OpenCode Go, arquivos novos 100% disjuntos):**
   - Worker 1A: `tests/phase5_hardening.rs` (matriz completa de idempotência + fault injection).
   - Worker 1B: `tests/phase5_properties.rs` (property-based DAG + state-machine fuzzer contra SQLite real).
   - Worker 1C: `tests/phase5_scenarios.rs` + `docs/state-machine.md` + `docs/cli-examples.md` + `docs/installation.md`.
3. **Wave 2 em paralelo 2× (Gemini 4 Hydrogen):**
   - Validator 1: auditoria de `src/paths.rs`, packaging/CI, fault injection (sem testes vacuosos) e property tests.
   - Validator 2: auditoria de cenários multiagente, precisão dos guias de documentação executando comandos reais contra `./target/release/olor`, e parecer final de prontidão de release MVP.
4. **Fechamento (Orquestrador):** correção de todos os achados (inclusive minor), atualização de `README.md` e deste plano, `make check` + `cargo build --release` verdes.

## Validação e fechamento (MVP completo)

- **Microcommits da Fase 5:**
  - `3b5f6be` — `feat(packaging): add cross-platform state paths, release profile, and CI`
  - `510d127` — `test(hardening): add idempotency matrix, fault-injection, property, and E2E stress tests`
  - `b652129` — `docs(release): add state-machine, CLI examples, installation guides, and update README`
  - Correção integral de todos os achados (Blocker, Important e Minor) das duas revisões independentes Gemini 4 Hydrogen:
    - **Review 1 (Packaging, Paths, Hardening & Property Tests):**
      - Blocker 1: guardas `#[cfg(unix)]` nos testes/helpers Unix-only de `tests/discovery_git.rs` e `tests/foundation_storage.rs`.
      - Blocker 2: limpeza de `LOCALAPPDATA`/`APPDATA` em `ISOLATED_ENV` e resolução esperada por OS (Linux, macOS `Application Support`, Windows `LOCALAPPDATA`/`APPDATA`) em `tests/foundation_cli.rs`.
      - Important 1: `--locked` adicionado a `clippy`, `test` e `build --release` em `.github/workflows/ci.yml`.
      - Important 2: dispositivo nulo cross-platform (`NUL` no Windows, `/dev/null` em Unix) para `GIT_CONFIG_GLOBAL`/`GIT_CONFIG_SYSTEM` em todos os helpers de teste.
      - Minor 1 & 3: validação estrita de UNC `\\server\share`, rejeição de `--db-path ""` como `usage` e testes adicionais (drive-relative, root-relative, UNC incompleto, `OsString` não-UTF-8 em Unix) em `src/paths.rs`.
      - Minor 2: remoção de ramo inalcançável em `verify_versions` e assertion explícita `totals.unbinds >= 1` em `tests/phase5_properties.rs`.
    - **Review 2 (Scenarios, Docs Live-Check & MVP Readiness):**
      - Live-check das 7 receitas de `docs/cli-examples.md` contra `./target/release/olor`: **7/7 aprovadas**.
      - Auditoria dos invariantes do MVP (`docs/spec/olorin.md` §7): **15/15 satisfeitos**.
      - Important 1: `stage_pending_review` corrigido para exit `4` (`conflict`) e verbos corretos em `docs/state-machine.md`.
      - Important 2: `not_a_git_repository` corrigido de erro exit `6` para estado reportado (`context.state = "unavailable"`, exit `0`; `repo register` → `usage` / exit `2`) em `docs/state-machine.md` e `docs/installation.md`.
      - Minor 1–3: precisão dos limites de versão, `details` de conflito de idempotência (sem campo `reason`), remoção da contradição "applied no-op" (`docs/state-machine.md`, `src/cli/mod.rs`), e lista completa de `details.reason`.
      - Minor 4: endurecimento das assertions de contenção do Cenário 3 em `tests/phase5_scenarios.rs` (`CLEAN_EXIT_CODES = [0, 4, 5]`, `edit_winners <= 1`, `assign.exit == 0`).
- **Verificação final:** `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace` (**456 testes passando, 0 falhas, 0 ignorados**), `cargo build --locked --workspace --release` e portões de pureza 100% verdes.
- **Pendência explícita:** escolha formal da licença (`AGPL-3.0-only` proposta na spec); `publish = false` mantido em `Cargo.toml` e nenhum arquivo `LICENSE` criado até decisão explícita do usuário.
