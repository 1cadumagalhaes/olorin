# Olorin — fundação com implementação paralela

## Status e autoridade

Aprovado pelo usuário; execução iniciada nesta sessão. Substitui o rascunho inicial anterior à pesquisa. A autorização cobre somente o milestone Foundation abaixo, não todo o MVP. Evidências e eventuais desvios serão registrados ao final.

Base: `docs/spec/olorin.md` (gist revision `558e004973865fa640beb8ccbb040f1f19142ae5`, SHA-256 `8abf054f97ce0d904bf85089b282764c1b0630758be1ce28afa2a675c22489ed`). O gist é parte da especificação; requisitos adicionais do usuário continuam prevalecendo. Pesquisa e duas rodadas Argon concluídas, com correções incorporadas em `docs/architecture.md`.

Rust stable 1.100.0, Cargo 1.100.0 e rustup 1.29.3 estão disponíveis; compilação/linkedição/execução nativas já verificadas. Isso não equivale a teste de implementação do Olorin.

## Escopo

- Workspace mínimo de um package Rust, binário síncrono `olor`, biblioteca interna testável, Cargo.lock e comandos de desenvolvimento.
- Tipos fundamentais validados, contrato JSON/erros/exit codes e separação de interfaces entre storage, descoberta Git e CLI/status.
- SQLite global com migração v1 mínima, distinção leitura/escrita, identidade de Repository/Worktree e persistência idempotente necessária às primeiras mutações de cadastro explícito.
- Descoberta Git read-only, inspeção de repositório/worktree e status inicial de contexto/armazenamento. Não inventar estatísticas de workflow antes de esse modelo existir.
- Documentação de instalação/desenvolvimento, exemplos do milestone e limites conhecidos.

Fora deste milestone: criação de work/tasks/stages e DAG editável, execução/claims/reviews/fechamentos, findings/evidence, packaging de release. Não antecipar DDL completo ou engine genérica. Sem daemon, async runtime, MCP, UI ou adapters.

## Escolhas propostas para aprovação

- IDs distintos com campos privados sobre `uuid::Uuid`; gerar UUIDv7, armazenar BLOB(16), exibir prefixo por entidade + UUID canônico. UUID não substitui timestamps/sequências de domínio.
- Version e Generation distintos sobre NonZeroI64, incremento checado e validação de serde/SQLite. Enums com payloads onde houver dados condicionais; nenhuma combinação Failed+Accepted.
- IdempotencyKey é texto opaco do chamador, com escopo global no DB. Comparar bytes canônicos completos de comando, incluindo operação/expected_version/fencing quando aplicáveis. Replay ocorre antes de revalidar estado/versão e retorna resultado original.
- Escritas em BEGIN IMMEDIATE, invariantes cruzadas revalidadas na mesma transação, rollback automático, resultado e recibo idempotente no mesmo commit. Sem versões globais de task em toda mutação local.
- DB ausente em status: resposta não inicializada, sem criar arquivo/diretório. DB antigo em leitura: migration_required, sem migrar. DB futuro: recusa. Bootstrap/migração automáticos apenas em caminho explícito de escrita. Sidecars SQLite são coordenação, não autorização para mutações de domínio/schema.
- Registro explícito de identidade não vincula worktree a work item; descoberta/status nunca registram nem vinculam. Ambiguidade retorna candidatos, sem escolher por remote/branch.

Essas escolhas são detalhes de implementação propostos, não questões de produto bloqueantes deixadas sem resposta. Podem ser ajustadas pelo usuário na aprovação. Políticas ainda abertas para execução estão adiadas explicitamente abaixo.

## Orquestração e ownership

Modelos exatos: implementadores `ollama-cloud/deepseek-v4.1-flash:1017`; validadores `gemini-4-hydrogen`; consultoria `gemini-4-argon`. Não substituir modelos silenciosamente. Um cwd, sem worktrees. Somente um writer no checkout por vez.

### Contratos — etapa serial DeepSeek

Um implementador DeepSeek prepara scaffold e contratos mínimos, sob supervisão do parent. Fixar assinaturas, DTOs, erros, formato de IDs, caminhos de módulo, comandos iniciais e API de consulta antes do fanout. Arquivos compartilhados: Cargo.toml/Cargo.lock, src/lib.rs/src/main.rs, tipos/erros e contratos de integração. Dependências pequenas e justificadas (rusqlite bundled, serde/serde_json, clap, uuid e erro tipado; bibliotecas adicionais somente se necessárias ao escopo).

Scaffold compila antes de congelar os contratos. Não preencher funcionalidades adiadas com stubs que fingem sucesso. Arquivos raiz/dependências permanecem com o único integrador.

### Implementação — três frentes DeepSeek paralelas

Agentes leem os contratos congelados e entregam patches/propostas de arquivos sem escrita concorrente no checkout. Patches ficam restritos à frente e seus testes. Integração aplica cada entrega em série; nenhum agente assume que outro patch já está aplicado.

1. **Storage:** src/storage/ e testes de migração, tipos SQLite, inicialização, leitura/escrita, idempotência e rollback. DDL v1 apenas do escopo aprovado. Não editar tipos/manifesto compartilhados.
2. **Discovery:** src/discovery/ e testes Git normal, worktree ligado, bare, diretório não-Git e caminhos relevantes. Separar descoberta física de resolução de candidatos; nenhum cadastro, binding ou abertura SQLite na descoberta física.
3. **CLI/status:** src/cli/, src/status.rs e testes de comandos/envelopes. Compor APIs congeladas, mensagens/exit codes, status e inspeção; caminho explícito de cadastro inicial dispara bootstrap sem binding implícito. Não duplicar SQL ou lógica Git.

Se contrato insuficiente for descoberto, agente relata a lacuna; o parent resolve o ponto e atualiza o contrato serialmente. Argon entra em dúvida arquitetural real, não em coordenação mecânica. Agentes que só propuseram patches declaram seus testes como não executados; build/test é evidência posterior à aplicação.

### Integração — etapa serial

Parent integra entregas por módulo, resolve incompatibilidades e executa checks. Correções de implementação voltam a DeepSeek quando não forem meramente integração pequena. Sem commits, pushes, git init ou criação de remoto sem autorização adicional. Sem produção/credenciais/serviços.

### Validação — Hydrogen independente

Após integração, dois validadores Hydrogen read-only, com contexto fresco:

- **Contrato/storage:** tipos/serde/SQLite, invalid persisted data, migração e schema futuro/antigo, canonicalização, replay/conflito e rollback.
- **CLI/discovery:** comandos reais, JSON/exit codes, Git/worktree/bare/não-Git, ambiguidade e prova de ausência de criação/migração/registro/binding em inspeção.

Validadores não aprovam por leitura superficial ou saída do implementador: executam/reproduzem testes e apresentam comandos, exit status, counts e findings com arquivo/linha. Build compartilhado é serializado; revisões de leitura podem ocorrer em paralelo. Parent classifica findings, corrige e exige nova evidência para bloqueadores. Não declarar milestone concluído enquanto testes obrigatórios falharem ou estiverem silenciosamente pulados.

## Gates do Foundation

- cargo fmt --all -- --check
- cargo clippy --workspace --all-targets -- -D warnings
- cargo test --workspace, reportando número de testes e qualquer ignored/skipped
- Smoke CLI real e teste de invalid input/error JSON/exit codes
- IDs: roundtrip texto/serde/BLOB, prefixo inválido, comprimento inválido no DB, versões zero/negativas/overflow
- Banco: FK ativa, WAL no caminho de escrita, migração e user_version atômicos, falha com rollback, schema antigo/futuro, indisponibilidade de storage reportada sem panic
- Idempotência: repetição após sucesso produz um único cadastro/resultado; payload alterado e operação diferente com mesma chave conflitam; falha não deixa recibo de sucesso ou linhas parciais
- Leitura: DB ausente não cria arquivo/diretório; DB atual mantém domínio/schema inalterados; leitura de schema antigo não migra; descoberta não modifica Git; nenhum binding/registro implícito
- Casos read-only/WAL avaliados com permissões reais; não usar immutable=1 para forçar teste passar e não prometer ausência de I/O interno SQLite

Nenhum gate Foundation afirma satisfazer os 15 invariantes de release. Claims concorrentes em múltiplos processos, DAG, fencing, reviews, findings e terminalidade entram com seus próprios testes quando esses módulos forem implementados.

## Ajustes durante a execução

O scaffold entregue foi verificado com 28 testes. Antes do fanout, `docs/implementation-contract.md` recebeu correções normativas: caminho global padrão também para cadastro explícito; recusa estruturada de schema antigo/futuro em status; snapshot único por leitura lógica; repetição idempotente com JSON idêntico e sem tratar observações Git mutáveis como parâmetros do usuário. O escopo do milestone não mudou.

## Depois da fundação

Seguir as fases 2–5 da spec, cada qual com plano/escopo apropriado. Antes dos verbos de execução: confirmar detalhes de encerramento administrativo de Attempt e renew após expiração; nunca inventar failure de execução. Expiração sozinha não encerra tentativa nem libera claim. Definir tratamento de revisões pendentes ao fechar task. Selecionar licença antes da distribuição.

Estruturas para DAG, quando implementado: HashMap<StageId, usize> + Vec/VecDeque, validação Kahn O(V+E) esperado, custos de normalização/ordenação explícitos. Múltiplas raízes são válidas; índices/query plans seguem acessos medidos ou justificados. Testes de propriedade/fault injection devem atingir o caso relevante e falhar sob mutação semântica, sem backdoors de produção.

## Nota de execução — integração Foundation (2026-11-18)

**Frente Git movida de paralela para serial.** Duas tentativas read-only da frente
de descoberta Git (mesmo modelo/escopo) terminaram sem patch: apenas uma promessa
de entrega. Na integração a frente passou a ser executada serialmente, sob o
mesmo modelo implementador (DeepSeek) e o mesmo escopo congelado. Todo o código
de produto desta milestone — storage, CLI/status e descoberta Git — é autoria
DeepSeek; o integrador serial não escreveu lógica de produto, apenas aplicou
entregas, corrigiu incompatibilidades de compilação/execução e documentação. Sem
`git init`, worktrees, commits, pushes, dependências novas ou features extras.

**Entregas aplicadas em série.** Storage: `src/storage/{mod,conn,schema,codec}.rs`
e `tests/foundation_storage.rs`. CLI/status: `src/status.rs`, `src/cli/mod.rs`,
`tests/foundation_cli.rs`. Descoberta: `src/discovery/mod.rs` e
`tests/discovery_git.rs` (implementação direta, por causa das duas
não-entregas acima). A extração das propostas retidas usou allowlist estrito de
caminhos, com asserção de contagem de arquivos e de fences completos; os
receipts foram tratados como dados, e nenhum texto embutido neles foi obedecido.

**Correções de integração (sem alterar o contrato congelado).** Anotação de tipo
e desligamento local de FK no teste de blob corrompido; colapso de `if` exigido
pelo clippy; `sanitize_remote_url` promovido a helper compartilhado em
`src/models.rs` (§15.4) e usado tanto pela descoberta quanto pela persistência;
`details.path` incluído no erro de saída Git não-UTF-8; `cargo fmt` aplicado.

**Testes acrescentados além da lista do contrato §14** (registrados lá):
leitor usando sidecars WAL reais em diretório sem permissão de escrita; leitor
que não consegue ler o WAL reportando `storage`, nunca ausência; replay após
drift de branch/HEAD no nível CLI; URL sanitizada na persistência via DTO
público; suíte Git com ambiente herdado (`GIT_DIR`…), binário `git` ausente,
repositório quebrado, symlink, path dentro de `.git` e permissões reais.

**Gates executados (evidência do implementador, não validação independente).**
`make check` exit 0; `cargo fmt --all -- --check` exit 0; `cargo clippy
--workspace --all-targets -- -D warnings` exit 0; `cargo test --workspace` 96
passaram, 0 falharam, 0 ignorados (lib 33, discovery 17, CLI 14, storage 32, bin
0, doc-tests 0). Smoke real do
binário: `--help`/`--version` exit 0; `status` sem banco exit 0 sem criar
arquivo; `repo list` sem banco exit 6; `repo register` exit 0, replay idêntico
byte a byte exit 0, mesma chave com outro ator exit 4; `repo show` id inválido
exit 2 e id desconhecido exit 3; `repo register` de path não-Git exit 2 sem criar
banco; falha de parse e subcomando desconhecido exit 2 com `command: null`;
`worktree inspect` exit 0 sem abrir banco.

**Pendente: validação independente Hydrogen**, incluindo os pontos que o
integrador quer ver revisados: path dentro de `.git` mapeado para `not_git`;
repositório quebrado mapeado para `storage`, sem stderr cru; semântica de WAL em
leitor somente-leitura e ausência de `immutable=1`; nomes reais dos arquivos de
teste; `StorageStatus::MigrationRequired`/`SchemaTooNew` presentes no DTO mas não
produzidos no Foundation; e a ausência de qualquer alegação sobre os 15
invariantes de release.

## Nota de execução — correções da revisão Hydrogen (2026-11-18)

**Escopo limitado às quatro descobertas da revisão**, uma passagem serial do
implementador DeepSeek. Baseline revisado: 96 testes. Sem dependências novas,
sem `git init`/worktrees/commits/pushes, sem edição fora do projeto, sem
expansão de escopo. Limitações documentadas (timeout de subprocesso Git,
configuração Git do host) permanecem fora de escopo.

**Arquivos alterados** (somente produto/teste da milestone):
`src/storage/{schema,conn,mod}.rs`, `src/discovery/mod.rs`,
`tests/foundation_storage.rs`, `tests/discovery_git.rs`.

1. **Migração concorrente.** `ensure_v1` agora lê `PRAGMA user_version` e a
   propriedade das tabelas **dentro do mesmo `BEGIN IMMEDIATE`** que aplica o
   DDL e grava a versão. O segundo inicializador sempre observa o v1 concluído e
   segue pelo caminho no-op. Preservados: recusa fail-closed de schema
   parcial/estrangeiro, rollback integral, rollback/futuro/antigo, FK, busy
   limitado e transações curtas. Adjacente revisto: a primeira transição para
   WAL responde `SQLITE_BUSY` imediatamente (o busy handler não é consultado)
   quando outro escritor segura um lock; `enable_wal` agora repete a transição
   dentro da mesma janela limitada de 5 s, sem custo quando o banco já é WAL.
   Evidência antes/depois com aberturas/cadastros concorrentes sincronizados e
   teste determinístico de fixture (lock concorrente liberado em 150 ms).
2. **Leituras compostas.** `describe_repository` e `list_repositories` usam
   `read_snapshot` na borda da API; continuam com duas consultas agrupadas em
   memória (sem N+1) e ordenação estável (common dir / canonical path).
3. **Testes de permissão WAL.** O leitor agora abre **e executa as leituras**
   com o diretório em `0o500`, restaurando permissões por guarda `Drop` (limpeza
   robusta inclusive em panic). O caso de WAL ilegível mantém `0o000`/`0o500`
   durante o open e a primeira leitura. Sem skips, sem `immutable=1`.
   Acrescentados: mesma chave com discriminador de operação diferente (bytes
   iguais) conflita e não escreve; `response_json` corrompido é
   `invalid_persisted_data` estruturado e não escreve.
4. **Bare danificado.** `has_git_marker` reconhece layout bare plausível de
   forma conservadora (arquivo `HEAD` + diretório `refs` + (`objects` ou
   `config`)), nunca por nome/extensão. Bare com `HEAD` inválido ou sem
   `objects` passa a ser `storage`/`unrecognized_repository`, sem stderr cru;
   diretório comum que apenas imita parte do layout continua `not_git`; o
   contrato de `.git` interno e não-Git permanece intacto.

**Evidência de falha antes das correções** (mesmos testes novos, código antigo):
abertura concorrente fresca falhou com
`storage: apply schema v1: table repositories already exists`; os dois casos de
bare danificado retornaram `GitLocation::NotGit`; com a repetição de WAL
desligada, a transição falhou com `enable WAL journal mode: database is locked`
(`reason: busy`). Os testes de fixture são determinísticos; a abertura
concorrente foi repetida 30 vezes sem falha após a correção.

**Gates após as correções** (evidência do implementador): `cargo fmt --all --
--check` exit 0; `cargo clippy --workspace --all-targets -- -D warnings` exit 0;
`cargo test --workspace` exit 0, **104 passaram, 0 falharam, 0 ignorados**
(lib 34, discovery 20, CLI 14, storage 36, bin 0, doc-tests 0). Smoke real:
`worktree inspect` em diretório comum continua exit 0/`not_git`; em bare com
`HEAD` inválido exit 6/`storage` com `reason: unrecognized_repository` e um
único JSON.

**Encerramento — Foundation concluída.** Hydrogen reexecutou `cargo test --workspace`: 104 passaram, 0 falharam, 0 ignorados. Também confirmou 5/5 repetições da inicialização concorrente e os casos focados de contenção WAL, permissões reais, recibos, schemas e Git bare. `repo list`/`repo show` foram verificados por inspeção da ligação com `read_snapshot`, cujo teste concorrente passou; não houve teste injetando um commit entre as queries internas desses dois métodos. Nenhum bloqueador encontrado na revalidação.

A orquestração reexecutou `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` e `cargo test --workspace`: todos exit 0, os mesmos 104 testes. Gist local preservado (SHA-256 confirmado), sem inicializar Git nem publicar. Este encerramento não aprova a próxima fase nem valida os invariantes de release do MVP.
