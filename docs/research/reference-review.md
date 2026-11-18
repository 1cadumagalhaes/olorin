# Relatório de pesquisa — referências da spec do Olorin

> Relatório original do researcher DeepSeek v4.1 Flash 1017, preservado para proveniência. Recomendações não são decisões aprovadas. Há correções e restrições em `reference-assessment.md`; não implementar este relatório literalmente.

**Escopo do trabalho:** leitura de `docs/spec/olorin.md` (208 linhas, v0.1) e passagem comparativa por todas as 12 referências, com incursão profunda em 6 delas. Nada foi escrito no workspace; todo o material bruto (trees, arquivos, protos) ficou em `/tmp/olorin-research/`. Uso read-only de GitHub REST/raw + docs SQLite + API de terceiros para o tweet.

**Regra de leitura aplicada:** código e testes > docs > README. Cada afirmação substantiva abaixo traz revisão fixada e caminho. O que não consegui abrir está marcado.

---

## 0. Revisões fixadas (todas conferidas em 2026-11-18)

| # | Referência | Revisão | Data do commit | Licença | Natureza |
|---|---|---|---|---|---|
| 1 | `gastownhall/beads` | `a6b7cd76943765a05c5f26074b10e6a3f7b7db14` | 2026-11-17 | MIT ("Beads Contributors") | Go, 5.669 blobs |
| 2 | `gastownhall/gascity` | `5b7728de3436779e7e2a0e3230d6f0534517e4bd` | 2026-11-17 | MIT | Go, 9.986 blobs |
| 3 | `gastownhall/gastown` | `94cc82289d2ead275a62e1db4ef1d4ada4a1f98e` | 2026-11-12 | MIT | Go, 1.565 blobs |
| 4 | `Get-Concord-AI/concord-mcp` | `45efc0c2db79e9785c8af96ffff9632fcb030dc1` | 2026-11-17 | MIT | TS, 460 blobs |
| 5 | `strongdm/attractor` | `fb57a55ed97372a27ac90102f436947e29f48426` | 2026-03-17 | Apache-2.0 | **5 arquivos, zero código** |
| 6 | `motif-Labs/motif` | `da503b539552575b88de9d9fa30a30ebd751f890` | 2026-09-30 | Apache-2.0 + `NOTICE` | TS, 185 blobs |
| 7 | `nicolasmelo1/software-factory` | `a3dab53b32d0976c48ee7449b67b6efecf7ad404` | 2026-11-17 | MIT ("Nicolas Melo") | **Rust**, 505 blobs |
| 8 | `ThePrimeagen` tweet | `2121247828509069809` | 2026-11-13 14:24:27Z | — | fonte primária |
| 9 | `statelyai/xstate` | `8e53990c2f9318d2d649b8af1a3c96af970d9bf2` | 2026-11-16 | MIT | TS, `next` |
| 10 | `langchain-ai/langgraph` | `02f2c2e6c992ffccce9e9129781fdd04f015c6fa` | 2026-11-16 | MIT | Python |
| 11 | `temporalio/temporal` | `506d38141d6ebc663694d63b484aa020b31c415e` | 2026-11-18 | MIT | Go |
| 12 | `nicolasmelo1/amy` | `923afadbc96f70259f3a547c15d2fd4fbdaee170` | 2026-11-17 | MIT | TS, 2.306 blobs |

Nota de proveniência imediata: os módulos Go de beads e gastown ainda se declaram `github.com/steveyegge/...` enquanto o remoto canônico é `gastownhall/...` (verificado em `backend/conformance/claim.go` e `internal/cmd/wl_claim.go`). Agente que pesquisar por caminho de import pode cair em fork antigo.

---

## 1. Matriz por referência

| Ref | Veredito | O que adotar/adaptar | O que rejeitar | Evidência |
|---|---|---|---|---|
| **beads** | **ADAPTAR (altíssimo valor)** | CAS uniforme sobre token de linha; lease em tabela separada da linha de estado; erros de conflito tipados; suíte de conformidade com fixtures que cobrem cada braço da elegibilidade; reclaim com escopo *fail-closed* | Escopo de issue tracker, sync Linear, `reclaim → open`, o shim `ParseClaimConflict`, e a *justificativa* do `row_lock` (Dolt) | `internal/storage/issueops/claim.go`, `.../lease.go`, `backend/conformance/{claim,claimer_contract,row_version_contract,transaction_parity,reclaim_scope}.go`, `claim.go` (raiz) |
| **gascity** | **ADAPTAR (médio)** | "formula materializa em beads e o run se desacopla do arquivo/sessão" → snapshot de definição; elegibilidade derivada, nunca flag armazenada; um store único com escopo **explícito** | Orquestrador, sessões, pools, orders, event bus, packs, DSL de fórmula, daemon, patrol | `docs/getting-started/how-gas-city-works.md` (doc, mecanismo descrito com precisão) |
| **gastown** | **REJEITAR** (usar como contraexemplo) | Nada de mecanismo. Serve como evidência de três bugs reais de claim | Toda a taxonomia de papéis, Deacon/Witness/Refinery, convoys, daemon | `internal/cmd/wl_claim.go`, `internal/cmd/sling_idempotency.go` |
| **concord-mcp** | **ADAPTAR (alto valor no storage)** | `PRAGMA user_version` + migração atômica com o bump; FK off→on + `foreign_key_check` na tx; recusa de DB de schema futuro; realidade de read-only em WAL; ownership events com bracketing de versão; `UNIQUE(scope, idempotency_key)`; `CHECK (status IN …)` | Servidor MCP, mensageria, handoffs, dashboard, adapters de harness | `src/db/connection.ts`, `src/db/read-only.ts`, `src/db/schema.ts`, `src/db/repositories/ownership-events.ts`, `src/tools/claim-work.ts` |
| **attractor** | **ADAPTAR (docs-only)** | Modelo `Diagnostic` (rule/severity/message/node/edge/fix) com tabela de regras e "ERROR recusa"; validação estritamente *antes* de escrever; retornar **todos** os diagnósticos | DSL DOT, engine de execução, handlers, retries, goal gates, checkpoints, stylesheet, interviewer, HTTP mode | `attractor-spec.md` §3, §7 (spec NL, **sem código nem testes no repositório**) |
| **motif** | **REJEITAR** (escopo) com 1 princípio | "Only explicit source receipts qualify … Evidence is source-reported" | Memória, experience graph, daemon, MCP, UI, sync, learning/datasets, prune | `packages/core/src/outcome.ts`; o resto não avaliado (fora de escopo) |
| **software-factory** | **ADAPTAR (alto valor: disciplina de teste + Rust CLI)** | "O conjunto de rule ids é o contrato público"; exit codes hierárquicos com "highest condition wins"; doutrina mutation/falsifier; shape `Finding{rule,severity,location,key,message,expected,actual}` | Motor de política, catálogo L0–L6, ratchet, autoria de regras — e **não** virar checker dentro do Olorin | `src/finding.rs`, `catalog/L5/every-check-has-a-mutation-test.yaml`, `catalog/L5/every-property-has-a-falsifier.yaml` |
| **tweet Primeagen** | **PARCIAL — não verificado além da raiz** | Núcleo verificado: perda de controle entre "o que eu acho que deve ser feito" e o que o agente faz, resolvida **visualizando a máquina de estados que é o programa** | A leitura da spec ("inspectable nodes, explicit error paths, local intervention") **não está no texto recuperável** | texto integral da raiz via `api.fxtwitter.com`; thread ("moar posts below") não recuperável |
| **xstate** | **ADAPTAR (baixo custo, alto retorno)** | `can()` = dry-run do **mesmo** resolvedor de transição, com sink inerte | Statecharts, atores, hierarquia, efeitos, formatos de persistência, `durable/` | `packages/core/src/StateMachine.ts` (`getEmptyCanActor`, `_canTransition`), `State.ts` (`machineSnapshotCan`) |
| **langgraph** | **REJEITAR mecanismo**; 1 micro-adaptação | `CheckpointMetadata.source ∈ {input,loop,update,fork}` como "por que este estado existe" | Checkpoint/pending-writes replay — mecanismo que só existe porque os efeitos são persistidos em pedaços | `libs/checkpoint/langgraph/checkpoint/base/__init__.py` (`put`, `put_writes`, `CheckpointMetadata`) |
| **temporal** | **ADAPTAR (conceitual, altíssimo valor)** | `task_token` + `attempt` comparados campo a campo; renew/heartbeat devolve o *standing* do titular (inclui cancelamento); separação ID lógico × ID de execução | Histórico event-sourced, determinismo/replay, retries, workers, task queues, namespaces | `service/history/api/activity_util.go` (`IsActivityTaskNotFoundForToken`), `service/history/api/recordactivitytaskheartbeat/api.go`, `proto/internal/.../historyservice/v1/request_response.proto` |
| **amy** | **ADAPTAR (o mais próximo arquiteturalmente)** | `Plan` soma fechada com `why` obrigatório; fold `applyPlan`; `attempts` ≠ `looks`; `notATry` (reembolso); `gaveUp` porque "queue history is pruned and history is not"; `process-lock` (publish staged + tombstone + `sameLock` CAS); lease por *exclusive create*; operação declarada uma vez com taxonomia fechada de erros; teste de propriedade com falsificador nomeado e **relógio injetado** | `define-workflow`/DSL, mounts/plugins, harnesses, chat/desk, budget, calls/forks/lanes, daemon | `packages/core/src/work.ts`, `packages/core/src/process-lock.ts`, `packages/core/src/leases.ts`, `packages/core/src/operation.ts`, `plugins/prove/tests/lease.property.test.ts` |

---

## 2. Adaptações concretas (com evidência, aplicabilidade em Rust, custo)

### A1. Token de CAS uniforme + "conjunto de células protegidas" declarado e testado por tipo de mutação
**Evidência (código):** `beads/internal/storage/issueops/claim.go` faz o claim com `UPDATE … WHERE id = ? AND row_lock = ? AND status IN (…)` e o comentário explica a escolha: *"CASed on row_lock rather than re-checking assignee/status in SQL — row_lock is rewritten by every path that mutates status/assignee/started_at … without embedding a spelling-sensitive string comparison in SQL"*. A metade negativa está em `lease.go` (bloco `freshRowLock`): *"Paths that touch only orthogonal cells (is_blocked, compaction_level, dependency metadata, labels, rename) are safe to merge … and intentionally do NOT rewrite it"*, e essa resposta por tipo é fixada em `backend/conformance/row_version_contract.go` (tabela bump/hold).

**Adaptação:** o `version` do Olorin não é só a trava otimista do chamador — é **o** token de CAS das próprias operações. Toda mutação passa por um único helper:
```rust
fn cas_update(tx: &Transaction, id: &Id, expected: Version, changes: &Changes) -> Result<Version, Conflict>
// UPDATE stage SET …, version = version + 1 WHERE id = ? AND version = ?  → mudou != 1 ⇒ Conflict
```
O que **não** se copia é a justificativa do `row_lock` (Dolt faz merge célula a célula; SQLite serializa escritores). Copia-se a função, não o motivo.

**Rust / complexidade:** `version INTEGER NOT NULL` nas tabelas mutáveis; O(1) por escrita, busca por PK, sem índice novo.
**Custo:** baixo em código, **médio em disciplina** — exige uma tabela escrita "esta operação incrementa? sim/não" e um teste por operação. Sem isso, o Olorin reproduz exatamente a divergência documentada em `row_version_contract.go` (header: *"the reopen and label-only answers were documented one way … and coded the other"*).

### A2. Lease em tabela separada da linha de estado
**Evidência (código):** `beads/…/issueops/claim.go`: *"The lease itself is granted separately below, in the ephemeral leases table — claims commit (status/assignee are history-worthy) but lease grants and heartbeats do not (bd-lrgn1)"*. `DefaultLeaseTTL = 5 * time.Minute` em `lease.go`.

**Adaptação:** `stage` guarda `status`, `claim_id`; `stage_claims` guarda `claim_id, generation, holder, lease_expires_at, status, revoked_at`. `renew` escreve **só** em `stage_claims` ⇒ não invalida o `expected_version` de quem está lendo o estágio, não gera transição de auditoria, e não "minta versão" a cada heartbeat.

**Rust:** uma tabela extra, `UNIQUE(stage_id) WHERE status='active'` via índice parcial (`CREATE UNIQUE INDEX … WHERE status='active'`).
**Custo:** baixo. Ganho: resolve a ambiguidade 1 da seção 5 de forma estrutural em vez de por convenção.

### A3. Fencing por comparação campo-a-campo, e `renew` que devolve o *standing*
**Evidência (código):** `temporal/service/history/api/activity_util.go`:
```go
if token.GetScheduledEventId() != common.EmptyEventID && token.Attempt != ai.Attempt { return true }
```
e `recordactivitytaskheartbeat/api.go`: token obsoleto ⇒ `consts.ErrActivityTaskNotFound`; o sucesso devolve `CancelRequested`, `ActivityPaused`, `ActivityReset`.

**Adaptação:** `renew`/`submit` recebem `claim_id + generation`; a checagem é contra o estado atual, não contra um booleano `revoked`. E `renew` retorna *standing* — não só um prazo novo. Isso converte "cancelar tarefa invalida claims ativos" (spec §4.2) em superfície testável no instante seguinte, em vez de um efeito que o agente só descobre ao falhar.

**Rust:** `enum Standing { Active, Superseded{by: ClaimId}, Revoked{reason, at}, TaskTerminal{outcome} }`; O(1).
**Custo:** baixo.

### A4. `BEGIN IMMEDIATE` em toda mutação + decidir dentro da tx + desambiguar relendo
**Evidência (documentação oficial SQLite, `lang_transaction.html`):** *"If a write statement occurs while a read transaction is active, then the read transaction is upgraded … If some other database connection has already modified the database … the write statement will fail with SQLITE_BUSY."* Ou seja: o padrão ler→decidir→escrever em transação **DEFERRED** (o default de `rusqlite::Connection::transaction()`) não produz um conflito limpo — produz `SQLITE_BUSY` no upgrade. E `BEGIN IMMEDIATE` *"causes the database connection to start a new write immediately"*.
**Evidência (padrão):** beads faz pré-imagem dentro da tx, decide em Go (não em SQL), faz o UPDATE condicional e, com `rowsAffected == 0`, relê o estado na mesma tx para compor a recusa tipada.

**Rust:** `conn.transaction_with_behavior(TransactionBehavior::Immediate)?` como único construtor exposto; helper `fn decide(&Snapshot) -> Decision` puro, compartilhado com o dry-run (A6). Vale um teste de guarda contra `Transaction::new` no código de mutação.
**Custo:** baixo; o `busy_timeout` precisa cobrir também o `COMMIT`.

### A5. Plano fechado com `why` obrigatório, e histórico append-only por registro
**Evidência (código):** `amy/packages/core/src/work.ts` define
```ts
type Plan = {kind:"act";effects;why} | {kind:"advance";to;why;effects}
          | {kind:"wait";retryAfterMs;why;effects} | {kind:"settled";why}
```
`applyPlan` dobra estado + contadores + `history[{at,from,to,why}]`. Dois detalhes de alto valor: `attempts` conta só o que foi realmente tentado enquanto `looks` conta toda olhada; e `gaveUp` fica no registro *"because queue history is pruned and history is not"*.

**Adaptação:** as operações do Olorin viram `fn plan(op, &Snapshot) -> Result<Plan, Vec<Diagnostic>>` com
```rust
enum Plan { Advance { to: StageStatus, why: String }, Hold { why: String }, Terminal { outcome: TaskOutcome, why: String } }
```
`why` deixa de ser campo por operação (reject/fail/block) e passa a ser obrigatório em toda transição — mais uniforme para o agente e para a auditoria mínima. `history` é log de *decisões* (from/to/why/at), não event sourcing: não registra leituras nem cada micro-passo.
**Não** se adota `attempts`/`looks`: isso é política de runtime. Adota-se o par `notATry` (uma tentativa cobrada antes do efeito pode ser reembolsada) — relevante se o Olorin em algum momento contar tentativas por estágio.
**Custo:** baixo-médio (reescreve as operações em torno do plano); o ganho colateral é A6.

### A6. `--check` / dry-run reusando o mesmo resolvedor
**Evidência (código):** `xstate/packages/core/src/StateMachine.ts` monta um ator inerte (`transition: s => [s, []]`, `actionExecutor: () => {}`) só para *"dry-running transitions for `snapshot.can(...)`"*; o comentário em `State.ts` avisa que fora de um estado criado pela máquina `can()` *"will always return false"* — o modo de falha de um dry-run divergente.

**Adaptação:** `olor stage submit --check` abre **nenhuma** transação: roda `plan()` sobre um snapshot de leitura e imprime `Plan` + diagnósticos. Custo quase zero dado A5, e é a funcionalidade mais útil para um agente que precisa planejar uma sequência sem commitar especulativamente. Não está na spec (§6) — é superfície de produto nova (ver ambiguidade 5).

### A7. Diagnósticos múltiplos, com severidade e correção sugerida
**Evidência (doc com tabela precisa):** `attractor-spec.md` §7.1/§7.2 — `Diagnostic{rule, severity, message, node_id, edge, fix}` com `ERROR` recusando execução e uma **tabela de regras embutidas** (inclui `reachability`, `edge_target_exists`, `start_no_incoming`). `software-factory/src/finding.rs` acrescenta `expected`/`actual` e uma `key` estável.

**Adaptação:** `validate_graph(&Graph) -> Vec<Diagnostic>` com códigos estáveis (`olo.cycle`, `olo.self_dependency`, `olo.duplicate_edge`, `olo.dangling_dependency`, `olo.unreachable_stage`), retornando **todos** de uma vez. Para um CLI lido por agente, falhar no primeiro erro custa um round-trip por erro.
**Rust:** `struct Diagnostic { code: &'static str, severity: Severity, message: String, target: Locator, fix: Option<String> }`; DFS de Kahn para ciclo: O(V+E).
**Custo:** baixo.

### A8. Migrações: `user_version` atômico, FK off→on, recusa de schema futuro
**Evidência (código):** `concord-mcp/src/db/connection.ts` — `journal_mode=WAL`, `busy_timeout=5000` (*"Wait for brief writers instead of making a live inbox watcher exit on the first SQLITE_BUSY"*), FK **desligado** durante migração (*"rebuilding a referenced table is only possible without it, and SQLite ignores the pragma inside a transaction"*), `foreign_key_check` **dentro** da tx, `user_version` incrementado na mesma tx, e recusa explícita quando `applied > migrations.length`.
**Verificação independente:** `sqlite.org/pragma.html` confirma literalmente: *"This pragma is a no-op within a transaction; foreign key constraint enforcement may only be enabled or disabled when there is no pending BEGIN or SAVEPOINT."*

**Rust/rusqlite:** ~60 linhas (`pragma_update`, `&[&str]` de migrações, `Immediate`).
**Custo:** muito baixo. O item "recusa de schema futuro" é o que evita corrupção silenciosa quando duas versões do binário coexistem.

### A9. Falsificadores nomeados por propriedade
**Evidência (código, dois repositórios independentes):** `amy/plugins/prove/tests/lease.property.test.ts` faz
```ts
const FALSIFIER = "a_seat_held_twice";
const planted = process.env.SF_FALSIFIER === FALSIFIER;
class Overbooked extends Leases { protected override freeSeats(c){ return c; } }
```
e roda `fc.array(move, {minLength:1,maxLength:40})` com **relógio injetado** (`() => new Date(clock)`), afirmando o invariante após *cada* movimento. `software-factory/catalog/L5/every-property-has-a-falsifier.yaml` formaliza a doutrina e — o ponto decisivo — declara o que ela **não** cobre: *"surviving a planted mutation proves the generator reaches that case, not every case, and nobody audits a generator's distribution"*.

**Adaptação para os 15 invariantes da §7:** cada um ganha (a) uma propriedade `proptest` sobre `Vec<Op>` com relógio falso, (b) um falsificador nomeado selecionável por env var, (c) uma linha dizendo o que o falsificador não cobre.
**Rust:** `proptest` + `trait Clock { fn now(&self) -> Ts }` com `FakeClock` — **pré-requisito**, senão o invariante 6 ("stale means stale") só se testa dormindo.
**Custo:** médio (é o maior item de trabalho da lista).

### A10. Idempotência: chave do chamador + hash canônico, unicidade no banco
**Evidência:** `concord-mcp/src/db/schema.ts` — `UNIQUE (sender_agent_id, idempotency_key)`; `beads/internal/linear/idempotency.go` — marcador derivado com *"Hash inputs are intentionally limited to immutable fields … Title is excluded because it can change after creation, which would break dedup on rename"*.

**Adaptação:** `idempotency(op TEXT, key TEXT, request_hash BLOB, result_json TEXT, created_at, PRIMARY KEY(op,key))`, escrita na **mesma** transação da mutação. A lição de beads se transpõe como: se algum atalho (ex.: simple-task) derivar a chave em vez de recebê-la, o hash cobre **apenas** campos imutáveis.
**Ambiguidade aberta:** a spec não define o que conta como "mesmos parâmetros". Precisa de canonicalização explícita (ordenação de campos, normalização de caminhos) antes do hash, ou dois JSONs semanticamente iguais conflitam.

### A11. Escopo explícito no SQL, nunca ambiente
**Evidência:** `gascity/docs/getting-started/how-gas-city-works.md` — rigs compartilham *um* store e *"reads and writes are filtered to the current scope's prefix"*. É a prova de que store único + escopo funciona em escala, **e** o aviso: "the current scope" é um global ambiente; um bug no filtro esconde ou vaza linhas em silêncio.

**Adaptação:** `repository_id` é parâmetro obrigatório de toda função de query; não existe "repo atual" em thread-local, env ou config implícita. Combina com a regra da spec (§5) de devolver candidatos e exigir seleção explícita.
**Custo:** zero em código; alto em valor.

### A12. `status` numa única transação de leitura, com o snapshot declarado
**Evidência:** `concord-mcp/src/db/read-only.ts` — *"a store some session is still writing to gets no count rather than a wrong one"*, com fingerprint (`size@mtime` de db e `-wal`) antes/depois. E `sqlite.org/lang_transaction.html`: com read transaction ativa, a conexão *"will continue to see an historic snapshot"*.

**Adaptação:** todo `status` roda dentro de uma transação DEFERRED única (senão um estágio pode aparecer simultaneamente como claimed e submitted), e o JSON devolve `{snapshot:{read_at, schema_version}}`.
**Custo:** baixo.

---

## 3. Armadilhas a evitar (todas com origem verificada)

1. **Identidade textual como chave de idempotência/igualdade.** Três bases independentes cresceram matchers difusos com exceções: `beads` (`actorMatches`, "ga-wzl83: an idempotent re-claim spelled under a different layer's separator convention"), `gastown` (`matchesSlingTarget`, com três blocos "intentionally NOT matched") e o teste `TestGenerateIdempotencyMarkerExcludesTitle`. No Olorin: `claim` idempotente por *claim id / idempotency key*; actor permanece metadado opaco (§3 da spec já diz que identidade é advisory — reforçar em código).
2. **Estado de conflito codificado na mensagem de erro.** `beads/claim.go` na raiz é um parser de string (`ParseClaimConflict`, `tailAfter`) que existe só por compatibilidade, com o comentário admitindo *"A CALLER ON THE LIBRARY CONTRACT DOES NOT NEED IT"*. Erro tipado desde o primeiro commit; a mensagem é para humano.
3. **`claim` que devolve o estado pré-claim.** `gastown/internal/cmd/wl_claim.go`: *"The returned WantedItem reflects pre-claim state … callers needing post-claim state should re-query"*. Viola o "successful mutations should return the updated entity" da §6.
4. **Check-then-act em dois statements.** `claimWanted` (mesmo arquivo) faz `QueryWanted` → checa status → `ClaimWanted`. É o invariante 1 quebrado em código de produção multi-agente.
5. **Classificar erro por substring de stdout + interpolação de SQL manual.** `claimWantedInLocalClone` no mesmo arquivo: `strings.Contains(s,"nothing to commit")` e `fmt.Sprintf("UPDATE … WHERE id='%s'")` com `EscapeSQL` caseiro. `rusqlite` já parametriza; a lição é não derivar o código de erro de texto de saída.
6. **Regra documentada que o código contradiz.** `beads/backend/conformance/row_version_contract.go`: *"the reopen and label-only answers were documented one way and coded the other"*. Fixado só depois por tabela + teste por tipo.
7. **Fixture que exercita um braço só.** `beads/backend/conformance/claimer_contract.go`: *"a fixture seeding only open-and-unassigned rows collapses [the conjunction] into one reachable arm"* — verde sobre uma implementação hardcoded. A elegibilidade do Olorin é conjunção (estágio elegível ∧ sem claim ativo ∧ claim não-stale); semear os 5–6 estados, não 1.
8. **Confundir wrappers com implementações independentes.** Mesmo arquivo: *"two readings plus an engine check, never three independent votes"*.
9. **Testar o dual contra o dual.** `transaction_parity.go`: *"Making two backends agree on the wrong answer would be worse than the divergence"*. Se o Olorin tiver caminho unit-of-work e caminho store, o oráculo é um modelo de referência simples, não o outro caminho.
10. **Propriedade vacuosa.** `software-factory`: *"a generator that never reaches the case passes forever and reads exactly like a property that holds"*; `amy`'s `Overbooked` existe precisamente para provar que o gerador chega lá.
11. **Poda que apaga a memória do fato.** `amy/work.ts`, `gaveUp`: *"Kept on the record rather than inferred from the queue, because queue history is pruned and history is not"*. Se o Olorin algum dia podar idempotency records (§9 da spec) ou evidência, o fato que sobrevive precisa estar denormalizado antes.
12. **`BEGIN DEFERRED` em read-decide-write.** Ver A4 (doc oficial).
13. **"Read-only" ≠ "nenhum arquivo criado".** `sqlite.org/wal.html`: *"It is not possible to open read-only WAL databases. The opening process must have write privileges for `-shm` … Beginning with 3.22.0 … can be opened if the -shm and -wal files already exist or those files can be created or the database is immutable."* O invariante 13 precisa ser formulado como "nenhuma mutação lógica", e o teste deve afirmar "nenhuma linha mudou", não "mtime inalterado".
14. **`PRAGMA foreign_keys` dentro de transação é no-op.** Verificado literalmente em `pragma.html`. Quem ligar FK dentro da tx de migração acha que ligou.
15. **Re-claim que "estende escopo" confundido com replay idempotente.** `concord-mcp/src/tools/claim-work.ts`: *"Re-claiming an existing task is idempotent for its identity … but **extends** its declared scope"*, com `scopeAdded` no retorno. Extensão de escopo é operação separada; a chave de idempotência faz replay estrito.
16. **Dry-run em código separado do real.** O aviso do `xstate` (`can()` "always return false" fora da máquina) é o sintoma.
17. **Escopo ambiente global.** Ver A11.
18. **Copiar a justificativa do mecanismo, não a função.** `row_lock` existe porque Dolt faz merge célula a célula. Em SQLite o motivo desaparece; o uso (token de CAS) permanece. Copiar o motivo leva a "consertar" um problema que o Olorin não tem.
19. **Importar o `reclaim → open` do beads.** `reclaim_scope.go` reverte o claim stale para `open` (o teste afirma `inProgress("rs-a2") == false` depois do reclaim). Isso é *exatamente* o que o invariante 6 do Olorin proíbe. O que se aproveita é a *forma* do comando: escopo por filtro, "filters never widen the set", *fail-closed* em nenhum match.
20. **Replay de pending-writes do LangGraph.** O mecanismo existe porque os efeitos são persistidos em pedaços. O Olorin grava estado autoritativo atômico; importar o modelo traria o problema que ele evita.

---

## 4. Licenciamento e proveniência

- **Todas as 11 bases são permissivas** (10× MIT, 2× Apache-2.0 — attractor e motif). Nenhuma contaminação copyleft por leitura. A escolha proposta **AGPL-3.0-only** para o Olorin é compatível com incorporação de MIT e de Apache-2.0 (Apache-2.0 é compatível em uma direção com GPLv3/AGPLv3), mas nada aqui exige incorporação: **nenhum código foi copiado e este relatório não assume compatibilidade como conclusão jurídica.**
- **beads não é uniformemente MIT.** `third_party/bdp/spec/LICENSE` é MIT "Copyright (c) 2026 Gas City Inc." — um spec de terceiro vendorizado — e há `THIRD_PARTY_LICENSES` (11 KB) além de patches em `third_party/patches/`. Citar "beads é MIT" é impreciso para esses caminhos.
- **motif tem `NOTICE`** (exigência Apache-2.0 de propagação). Se qualquer trecho for reaproveitado, o NOTICE acompanha.
- **attractor é docs-only.** Não há código, testes nem implementação de referência no repositório (5 arquivos: 3 specs, README, LICENSE). Toda afirmação sobre ele neste relatório é **nível de especificação**, não de comportamento verificado. Se o Olorin implementar o modelo de diagnóstico, é implementação original a partir de prosa.
- **Proveniência de repositório:** beads e gastown declaram módulos Go sob `github.com/steveyegge/...` mas vivem em `gastownhall/...`; gascity vendoriza um patch de beads (`third_party/patches/beads_migrations.patch`). As três bases são do mesmo autor/org e compartilham linhagem — não são três opiniões independentes sobre claims (ver armadilha 8, que é a mesma disciplina aplicada ao próprio material pesquisado).
- **Tweet:** única fonte primária não-code. Recuperado via API de terceiro (`api.fxtwitter.com`), não pela interface do X. O texto foi reproduzido literalmente; a thread subsequente não foi recuperada.

---

## 5. Ambiguidades de produto não resolvidas (não inventei política)

Ordenadas por impacto sobre o design:

1. **`renew` incrementa `version`?** Hoje a spec diz "mutable records carry versions" sem qualificar por operação. Se sim, todo leitor que segura `expected_version` é invalidado a cada heartbeat; se não, `version` deixa de ser "mudou alguma coisa". A1/A2 sugerem: renew **não** incrementa (lease em tabela separada), mas isso é decisão a registrar.
2. **Aquisição de claim incrementa `version` do estágio?** Idem — e afeta diretamente quem chama `stage edit` segurando a versão lida antes do claim.
3. **Qual o `Attempt` de um claim que expirou sem submissão?** A §4.3 dá três desfechos (succeeded/failed/blocked); um claim stale não tem nenhum. O attempt fica em voo para sempre, ou ganha um desfecho terminal `abandoned`? É o buraco semântico mais sério da spec, e A3 (standing) só o torna visível, não o resolve.
4. **`recover` invalida o *claim* ou o *attempt*?** A §4.2 fala em invalidar claim IDs; não diz se o attempt do titular antigo pode ainda submeter com outro claim. O invariante 5 ("stale claims cannot submit into newer attempts") implica que não, mas o caminho legítimo de "o mesmo agente recupera o próprio trabalho" não está descrito.
5. **Precedência de exit codes.** A §6 lista as categorias; `software-factory` mostra o padrão certo ("highest condition wins") mas a ordem do Olorin não existe. Um comando com erro de uso *e* conflito precisa de resposta definida.
6. **Dry-run é superfície pública?** Não está na §6; custo quase zero dado A5/A6, mas é decisão de produto.
7. **Canonicalização do payload de idempotência e retenção dos registros.** §9 adia a retenção; a canonização nem é mencionada, e sem ela o invariante 3 fica indefinido para JSONs semanticamente iguais.
8. **Forma da evidência.** A §3 diz "kind, external reference or short inline text". Um recibo estruturado (exit code) seria uma terceira forma — `motif/outcome.ts` mostra o valor e o perigo (*"arbitrary stdout and prose are not scanned"*). Incluir ou não é escopo, não design.
9. **Dependências entre estágios de repositórios diferentes.** Work item multi-repo existe (§5); o grafo é por task (§4.1). Se uma task referencia dois repos, um estágio em A pode depender de um estágio em B? A spec não diz.
10. **Estados de `Finding`.** "explicit disposition/status" sem enum. Quem fecha um finding — o autor, o dono da task, qualquer um? Um finding pode ser rejeitado como "not a bug"? Sem isso, o invariante 12 é verdadeiro mas inútil (nada nunca sai de "unresolved").
11. **`complete` exige todos os estágios ou só os `required`?** §4.4 diz "Required stages accepted". O que acontece com um estágio opcional que tem attempt submetido e não aceito? Ele fica órfão num grafo imutável.
12. **Duração default de lease** (§9 adia). `beads` usa 5 min; é dado, não política — o Olorin precisa escolher e documentar.

---

## 6. Fontes que não consegui verificar

- **Thread do tweet** (`"moar posts below"`): só a raiz, 152 respostas não recuperadas. A caracterização da §10 da spec ("inspectable nodes, explicit error paths, local intervention") **não é sustentada** pelo texto recuperável, que fala apenas em visualizar a máquina de estados do programa. Tratar como interpretação do autor da spec, não como fonte.
- **attractor:** sem código nem testes; verificado apenas como especificação em prosa.
- **gascity:** li 1 de 113 documentos; fórmulas, orders, convoys, pools, recover interno não inspecionados. Afirmações de mecanismo vêm de doc, não de código.
- **gastown:** 3 arquivos pequenos + overview. `internal/beads/stale_pid.go`, `internal/polecat/workstate.go`, os `doctor/*stale*` não foram lidos.
- **beads:** ~7 de 5.669 arquivos. Nada de `cmd/bd` foi verificado; não afirmo comportamento de CLI.
- **langgraph:** apenas o checkpoint saver base; semântica de retomada no pregel não verificada.
- **xstate:** apenas `can()`/`_canTransition`; `durable/index.ts` não lido.
- **concord:** ~5 de 230 arquivos; o comportamento concorrente do servidor MCP (assunção de processo único) não foi verificado — o que importa, porque o claim dele é check-then-act.
- **amy:** 4 de 2.306 entradas; `dispatch.ts`, `mount.ts`, `calls.ts` não lidos. O que reporto dele é o núcleo (`work.ts`, `process-lock.ts`, `leases.ts`, `operation.ts`) e um teste.
- **temporal:** 4 arquivos; não verifiquei o CAS de transição de attempt no history service além da checagem de token.

---

## 7. Resumo executivo para a spec

Duas referências mudam o desenho de verdade e não são as que a §10 destaca. **beads** entrega o modelo de concorrência pronto — token de CAS uniforme, lease fora da linha histórica, erros de conflito tipados, e a disciplina de teste que fixa, por tipo de mutação, se a versão avança ou não. **amy** entrega o modelo de operação pronto — plano fechado com `why` obrigatório, separação plano/execução, e o padrão de falsificador nomeado com relógio injetado, que é o único caminho viável para os 15 invariantes da §7 em tempo finito.

**temporal** confirma que `claim_id + generation` é o fence correto e acrescenta a peça que a spec deixa faltando: `renew` devolve o *standing*, não um prazo. **concord-mcp**, apesar de ser sobre mensageria, é a melhor fonte sobre pragmática de SQLite (migração atômica, recusa de schema futuro, a realidade de read-only em WAL) e sobre auditoria de propriedade com bracketing de versão. **xstate** custa quase nada e remove uma classe inteira de divergência (dry-run reusando o resolvedor). **software-factory** fornece a disciplina: rule ids como contrato público, exit codes com precedência, e a honestidade explícita sobre o que um falsificador não cobre.

**gastown** e **motif** são rejeições de escopo com valor de contraexemplo; **langgraph** e **attractor** são contrastes — o primeiro mostra o custo de persistir efeitos em pedaços, o segundo mostra um modelo de diagnóstico que vale copiar sem copiar o motor.
