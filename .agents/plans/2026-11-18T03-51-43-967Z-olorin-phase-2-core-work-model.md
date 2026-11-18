# Olorin Fase 2 — Modelo de trabalho

## Objetivo e limites

Sobre a Foundation em `main` (baseline funcional `9363a71`, HEAD `c70385a`; 104 testes), entregar um fluxo local para criar e consultar work items, tasks e stages, editar o DAG, registrar owner/editors/approvers e criar uma task simples com um stage implícito. Seguimos `docs/spec/olorin.md` e reutilizamos tipos, registro Git, contrato de erros, snapshots e transações da Foundation. A aprovação deste plano não autoriza a Fase 3.

**Decisão confirmada:** quando B depende explicitamente de A, B aguarda o aceite de A, mesmo se A for opcional. O atributo `required` controla o fechamento da task, não a força da aresta. Nesta fase apenas se registra e valida o grafo; não há mecanismo de aceite, claim ou execução, nem contagem simulada em `status`. A avaliação de elegibilidade entra junto das transições reais na Fase 3.

**Fora do escopo:** claims/leases, attempts, submit/review/closure, supersessão com histórico de execução, atribuição ativa de stages, findings/evidence/refs, binding de worktree, painel de status do workflow, engine de automação. Não criar tabelas/stubs para essas áreas. Sem remotos, pushes, worktrees ou mudanças na configuração Git global.

## Contrato proposto

- **Work item:** ID tipado, título, descrição opcional e zero ou mais IDs de repositórios existentes informados explicitamente em `work create`. Não criar/bindar repositório nem usar o remoto como identidade. `work list` com filtro opcional por ID de repositório e ordenação estável; `work show` por ID. Sem comando genérico de atualização ou exclusão de work items.
- **Task:** `task create --work ID` cria uma task sob um work item existente; o ator da criação é o owner inicial. `task show` mostra a task e o grafo sem histórico de execução. A opção `--simple` cria, no mesmo commit SQLite, a task e um único stage obrigatório derivado de seu título/descrição, com owner como aprovador efetivo. Não cria claim nem marca como aceita. Não exigir configuração manual do DAG para esse caso.
- **Papéis:** ator continua sendo metadado fornecido pelo caller, não autenticação. Somente owner altera editores e configura aprovadores; owner e editores podem editar o grafo e definições de stages. Aprovador efetivo: override do stage, depois default explícito da task, senão owner. A função de aprovador, sozinha, não concede edição. Sem gestão de contas/grupos, mudança de owner ou política de revisão independente.
- **Stage/DAG:** `stage add/show/edit/remove` (remoção explícita nesta fase, em que não há attempts) e `stage depends add/remove`. Ao remover stage, rejeitar enquanto houver arestas incidentes e informar quais remover, em vez de alterar dependências de outros stages silenciosamente. Arestas sempre no mesmo task. Rejeitar auto-dependência, duplicatas e ciclos. Múltiplas raízes, componentes desconectados e stages opcionais são válidos. Fixar as flags e envelopes no contrato antes do fanout; os nomes acima são a proposta dessa fatia.
- **Versões:** usar `Version` para concorrência e um contador separado para revisão da definição do stage. Alterações de membros/arestas e papéis/default da task comparam e avançam a versão da task; mudanças locais de definição/aprovador comparam e avançam a versão do stage, sem conflitar desnecessariamente com stages independentes. Incrementar revisão só quando mudar a definição executável. Fixar semântica de no-op por verbo, motivo de conflito e campos JSON de versão no contrato. A autoridade e o estado correntes sempre são revalidados na transação, não inferidos da versão do cliente.

## Modelo físico e operações

- Acrescentar migração v2 aditiva sob o mesmo `BEGIN IMMEDIATE` da leitura da versão e do DDL. Banco novo roda v1 → v2; banco v1 preserva repositórios/worktrees e recibos, inclusive replay exato de `repo register`. Leitores novos recusam schema antigo/futuro sem migrar; binário antigo continua recusando schema futuro. Nunca usar banco real de usuário durante os testes de migração.
- Compartilhar o caminho privado de mutação só no ponto em que existir um segundo caller: operação + payload canônico tipado + chave global, replay antes das precondições de estado/versão, ação e resposta atômicas, rollback por erro. Não reserializar payloads antigos de registro nem mudar o contrato dos recibos v1. Criar DTOs e conversões validadas das bordas JSON/SQLite sem expor SQL na CLI.
- IDs compactos tipados (UUID em BLOB16) para work item, task e stage. FKs, CHECKs e unicidade no schema; associação work item–repo muitos-para-muitos, sem `tasks.repo_id` artificial. Usar chave estrangeira composta para os dois endpoints da aresta no mesmo task; verificar integridade na mesma transação. Índices orientados por queries; `EXPLAIN QUERY PLAN` nas consultas que filtram por task ou repo, sem N+1.
- Validação efêmera por task: mapa de ID → índice `usize`, adjacências/indegrees em vetores e Kahn com fila. O(V+E) esperado para construção/travessia, mais ordenação onde saída estável for necessária. O grafo persistido tem uma só fonte de verdade; nenhum cache global ou engine genérico. Aplicar a validação do grafo e o avanço de versão sob o mesmo lock da escrita. Consultas compostas usam um snapshot consistente.

## Ordem e microcommits

Entregar em fatias verticais, cada uma com código, testes e documentação pertinente e `make check` verde; não fazer commits de stubs ou intercalar mudanças de estilo. Sugestões, a ajustar pela granularidade real:

1. `feat(work): add versioned work items and repository links` — migração v2, caminho de mutação compartilhado só onde justificado, CLI/storage de work item e preservação v1. V2 é o schema final desta fase: o contrato do schema é definido antes da primeira fatia; se houver evolução real após esse commit, adicionar migração em vez de editar v2 já usado.
2. `feat(task): add task creation and role metadata` — criação/consulta, owner/editor/default approver, autorização de domínio e testes de versão.
3. `feat(stage): add stage definitions and simple tasks` — operações em stages, override do aprovador e criação composta atômica. Se a fatia ficar grande, stage e atalho simples são commits distintos com testes.
4. `feat(dag): enforce task-local dependency graphs` — arestas, validação, conflitos e CLI. Dá para separar validador puro com unit tests da integração, se mantiver história compilável.
5. Correções confirmadas na revisão rendem microcommits `fix(...)` com regressão correspondente; sem rebase ou squash automático. Registrar evidência final no próprio plano.

## Orquestração

1. Depois da aprovação, discutir com Gemini Argon as dúvidas de arquitetura que afetem o contrato: fronteiras de versão (task vs stage), estratégia de migração v2 e garantias de edição concorrente. Usar a decisão já confirmada sobre arestas; se aparecer uma escolha nova de produto, trazer ao usuário em vez de decidir por conveniência.
2. DeepSeek v4.1 Flash 1017 congela contratos e escreve a primeira fatia em série. Após assinaturas e schema estáveis, paralelizar trabalho sem escrita concorrente no mesmo checkout: validador DAG puro, lógica de papéis e testes/CLI de integração podem ter entregas independentes sob contratos fixos. Usar artefatos completos por frente e uma única escrita serial DeepSeek para integrar; não criar worktrees. A orquestração mantém escopo, revisa diffs e organiza os commits locais autorizados.
3. Gemini Hydrogen valida independentemente em duas frentes — storage/migração/conflitos e CLI/DAG/papéis — e reexecuta regressões de qualquer correção. Sem troca silenciosa de modelo. Comunicar bloqueios na hora; resultado de agente sem artefato/teste não fecha etapa.

## Aceitação

- `make check` e comandos do gate de Foundation: fmt, Clippy com warnings fatais e suíte completa com contagem exata e nenhum caso obrigatório pulado.
- CLI real em fixtures isoladas: criar/consultar work item, task normal e simples, editar papéis, montar DAG com estágios independentes, bloquear ciclo e edição sem papel, retornar erros/status/versões estruturados. Mostrar opcional como predecessor explícito sem inferir aceite ou liberação (a execução é Fase 3).
- SQLite real: v0→v2/v1→v2, transação de migração sem dados parciais, v1 preservado inclusive replay anterior; leitura antiga/futura/DB ausente sem mutação; FKs entre tasks, versão inválida e esperado desatualizado com versão corrente; os recibos continuam estritos e replays reconhecem a versão antiga já consumida. Falha injetada na criação da task simples depois da primeira escrita não deixa task, stage ou recibo.
- Concorrência CLI com dois processos sobre a mesma versão de topologia: só um vence; ao repetir a aresta inversa com chave nova e versão atual, a tentativa é recusada por ciclo, com grafo e versão preservados. Casos negativos de DAG (dois nós, ciclo longo, duplicata, autoaresta, outra task) e positivo de múltiplas raízes.
- Documentar o setup em README, schema/contrato e exemplos fase 2, limites, contagem final e eventuais gates não verificados. Não alegar cobertura de execução ou release do MVP.

## Execução e encerramento

Implementação entregue em `bc1ad69` (work items + v2), `4f9f7bf` (tasks e papéis), `df32502` (stages e criação simples) e `7802e95` (DAG). Argon revisou as fronteiras de versão e migração. Depois dos contratos, DeepSeek trabalhou em paralelo na fatia de tasks e no validador puro, integrado em série sem worktrees. `--simple` entrou junto de stages para não publicar um placeholder; `task edit` foi retirado do rascunho de contrato por estar fora do escopo. Remover um stage exige as duas versões para não apagar uma edição local concorrente não observada. O Kahn usa um heap para o desempate determinístico: travessia O(E + V log V), memória O(V + E). Sem mudanças no DDL v2 depois do primeiro commit.

Duas revisões independentes Hydrogen no baseline `7802e95`: 200 testes na suíte completa, 55 testes focados de tasks/stages/DAG, smoke real e corrida de arestas opostas 4/4. Confirmadas migração com rollback, preservação exata dos recibos v1 e de task normal, rollback da criação simples, concorrência, restrições de papéis e interpretação da aresta opcional. Achados pequenos corrigidos em `d67580a`: o diagnóstico aponta para a tabela de origem, schema exige objetos do tipo tabela e consultas de saída buscam diretamente por ID do stage (assertiva EXPLAIN). Foram verificadas pela orquestração após o commit, sem nova rodada delegada.

Gates finais: `make check` e comandos separados de fmt, Clippy com `-D warnings` e `cargo test --workspace` verdes, **202 passaram, 0 falharam, 0 ignorados**. Provas adicionais no binário real: 16/16 casos de `work list/show`, `task show` e `stage show` contra caminho ausente e schemas 0, 1 e 99, recusados com JSON/exit code esperado sem criação de arquivo ou mudança nas fixtures. Testes não cobrem cada par de verbos idempotentes separadamente; o runner transacional compartilhado, os replays e as colisões representativas têm cobertura. Permissões WAL são testadas com usuário não-root. Sem uso de banco real, push ou remoto. Fase 3 e invariantes de release não iniciados.
