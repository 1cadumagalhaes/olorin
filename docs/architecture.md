# Olorin — proposta de arquitetura

Status: proposta após pesquisa das referências e duas rodadas com Gemini Argon. Aguardando aprovação do plano antes de implementação. A especificação de produto em `spec/olorin.md` prevalece; as escolhas abaixo são propostas de implementação, não mudanças de escopo.

## Limites

Um CLI síncrono `olor`, biblioteca interna testável e SQLite global via rusqlite. Sem async runtime, daemon, engine de workflow, MCP, UI ou adapters de harness. Um workspace com um package basta inicialmente. Não criar crates/interfaces sem necessidade concreta. Licença ainda não selecionada.

## Tipos Rust e persistência

| Conceito | Representação proposta | Invariante |
|---|---|---|
| IDs de entidades | Newtypes privados distintos sobre uuid::Uuid, Copy | TaskId não pode ser passado como StageId; nenhuma conversão implícita entre entidades |
| CLI/JSON de IDs | Prefixo de entidade + UUID canônico; geração UUIDv7 | Parsing valida prefixo e UUID; ordem do UUID não representa causalidade/ordem de execução |
| SQLite de IDs | BLOB de 16 bytes | CHECK de tipo/comprimento; decode valida comprimento e domínio |
| Version e Generation | Newtypes diferentes sobre NonZeroI64 | Valor positivo; incremento checado; overflow retorna erro, nunca wrap/cast truncado |
| IdempotencyKey | Texto opaco validado fornecido pelo chamador | Não é ID de entidade, não exige UUID, não é derivado do título |
| Actor/session/harness | Metadados textuais validados | Advisory; não autentica identidade real |
| Tempo e duração | Timestamp UTC explícito e Duration; precisão/unidade documentadas no contrato | Conversões e soma de prazo checadas; um now por operação |
| Razões | Tipo validado não vazio | Exigido em fail/block/reject/cancel; não proibir multiline sem necessidade do campo |

Representação compacta reduz tamanho de chaves comparada a UUID textual; isso não é benchmark de throughput. Serde usa conversões validadas nas bordas; derive não pode furar smart constructors. Decodificação SQLite é igualmente validada, mesmo com CHECK constraints. Dados inválidos persistidos retornam erro de storage/corrupção estruturado, não panic ou sucesso parcial.

### Estados com dados condicionais

- ExecutionOutcome distingue Succeeded, Failed(reason) e Blocked(reason).
- Um registro submetido é uma soma: SuccessfulSubmission(review_state), FailedSubmission(reason) ou BlockedSubmission(reason). Somente SuccessfulSubmission contém PendingReview/Accepted/Rejected(reason). Assim, Failed+Accepted não é representável no modelo.
- TaskStatus distingue Open dos três outcomes terminais com seus dados obrigatórios.
- Attempt nasce no claim com identidade e snapshot de definição, não apenas no submit. Separar ciclo de vida administrativo de resultado de execução evita fabricar falha quando um claim é recuperado. Os detalhes desse encerramento serão aprovados antes dos comandos de execução.
- Campos privados nas structs com invariantes locais. Usar funções específicas e enums, não Stage<Claimed> genérico, mega-Plan, stringly-typed state ou conjuntos independentes de Option/booleans.

Tipos garantem invariantes locais; não provam que autorização, dependências ou lease no disco continuam válidos. Essas condições são revalidadas dentro da transação.

## Estruturas de dados e queries

SQLite é a única fonte persistente autoritativa. O DAG é uma projeção efêmera de uma task, quando necessário: HashMap<StageId, usize> para resolução, Vec para nós/adjacências/indegrees e VecDeque para Kahn. Não impor limites u16 nem carregar todas as tasks do banco.

Construção e travessia são O(V+E) esperado com hash; ordenar saída explícita custa O(V log V) quando necessário. Normalização/deduplicação de arestas tem custo próprio; não escondê-lo no O(V+E). Constraints SQL recusam duplicatas, referências inválidas e auto-dependências; validação transacional recusa ciclos. Múltiplas raízes e componentes independentes são válidos. Não implementar esse módulo antes da fase de work/DAG.

Queries por repositório usam associações explícitas WorkItem–Repository (muitos-para-muitos) e joins relevantes; Task não recebe repo_id único por conveniência. Índices seguem queries reais e são verificados com EXPLAIN QUERY PLAN. Sem N+1 por estágio, caches globais ou índices especulativos. Acesso B-tree não é O(1).

## Escritas e concorrência

Uma função privada de storage centraliza o caminho de mutação, usando rusqlite::Transaction e rollback no Drop; não criar framework typestate adicional.

1. Validar entrada e serializar comando tipado canônico, incluindo operação, parâmetros semânticos, ator, expected_version e fencing quando aplicáveis. Flags de apresentação e IDs/horários gerados não fazem parte do pedido.
2. Abrir BEGIN IMMEDIATE com busy timeout limitado; nenhum Git/network/processo externo com o lock aberto.
3. Consultar a chave global de idempotência antes de pré-condições de estado/versão. Bytes canônicos iguais reproduzem o resultado original; diferentes retornam conflito. Retenção não será implementada especulativamente.
4. Capturar now uma vez para a operação nova e carregar apenas contexto relevante. Revalidar autorização registrada, task aberta, versões, dependências e claim no mesmo escopo de escrita.
5. Aplicar decisão específica da operação, escrever registros e resposta idempotente na mesma transação; commit antes de emitir JSON.

Comparar bytes canônicos diretamente evita dependência criptográfica e premissas de colisão para pedidos pequenos. Representação canônica precisa de teste: mesma operação e parâmetros efetivos, incluindo defaults normalizados, produzem os mesmos bytes. Ordenar mapas se existirem; não presumir que qualquer JSON arbitrário tem representação estável. Erro antes do commit não deixa mutação parcial nem recibo de sucesso.

### Matriz de versões proposta

| Mutação | Versão protegida | Revalidação cruzada obrigatória |
|---|---|---|
| Metadados/associações de work item | WorkItem.version | Repositórios/alvos referenciados |
| Metadados, responsabilidade, fechamento ou topologia da task | Task.version | Stages afetados, permissões, execução e precondições do fechamento |
| Definição/aprovador/configuração local do estágio | Stage.version | Task/permissões/execução; definition_rev separado quando definição muda |
| Lease/execução | Versão do registro alterado + ClaimId/Generation | Task aberta, posse atual, prazo, tentativa/revisão aplicáveis |
| Findings | Finding.version | Escopo do repositório e referências |

A matriz será detalhada por verbo antes de implementá-lo. Alterações em um estágio não incrementam automaticamente a versão de toda a task. Serialização de escritores e revalidação garantem integridade; expected_version detecta intenção stale sobre o registro, não substitui a transação.

### Claim não é atribuição nem timeout que libera vaga

Expiração é derivada de now e expires_at. Claim não encerrado continua ocupando exclusivamente o estágio, inclusive stale. O desenho deve usar slot por stage ou índice único de claims não encerrados, nunca somente WHERE status=active. ClaimId novo e generation monotônico invalidam tokens antigos. Tentativa e definição executada permanecem históricas. Fechamentos terminais invalidam claims atomicamente. Política de renew depois da expiração e detalhes de recover/transfer/release serão explícitos antes da fase de execução.

## Leitura, migração e identidade Git

- DB ausente: status não cria diretório/arquivo; responde estado não inicializado e contexto Git descoberto.
- DB atual: read-only e snapshot consistente para status; zero mutação de schema/domínio e nenhum binding implícito. Sidecars/coordenação normal SQLite não são alteração de domínio. Não prometer ausência de qualquer I/O interno.
- DB antigo: leitura retorna migration_required; o próximo caminho explícito de escrita pode migrar automaticamente. DB futuro: recusa estruturada.
- Escrita inicializa/migra transacionalmente e mantém FK ativa, WAL e timeout. Exceções de FK em futuras reconstruções exigem estratégia específica, foreign_key_check e restauração antes de uso.
- Nunca immutable=1 em banco vivo. Descoberta física Git não abre SQLite; resolução de candidatos consulta banco separadamente.
- Caminhos, branches e remotes são pistas, não identidade lógica suficiente. Worktree e Repository são distintos; correspondência ambígua exige seleção explícita. Registrar repositório não vincula automaticamente worktree a work item.

## Marco Foundation e coordenação

Fundação entrega contratos mínimos, scaffold CLI, storage/migração v1, identidade e descoberta Git, inspeção/status inicial. Não promete workflow completo nem inventa contagens vazias para áreas ainda não implementadas. Schema evolui por milestone; não antecipar DDL do MVP inteiro.

DeepSeek v4.1 Flash 1017 produz o scaffold/contratos em uma etapa serial. Depois, três agentes podem trabalhar em paralelo sobre contratos congelados: storage, discovery e CLI/status. Eles não escrevem simultaneamente no checkout: entregam patches/propostas restritas por módulo, aplicadas por um único integrador em série. Arquivos raiz, dependências e contratos compartilhados têm um único dono. Testes que requerem arquivos novos são executados após integração; agentes não devem alegar testes que não rodaram.

Hydrogen revisa independentemente código e comportamento com comandos reproduzíveis; o parent compara findings, corrige/instrui correções e exige nova evidência para bloqueadores. Argon é consultado em dúvidas arquiteturais reais, não em tarefas mecânicas. Nenhum agente cria worktrees, commits ou pushes sem nova autorização.

## Verificação e decisões adiadas

Foundation: fmt, Clippy com warnings como erro, testes com contagens explícitas, roundtrips de tipos/serde/SQLite, versões inválidas/overflow, migração atômica/futura/antiga, idempotência replay/conflito/rollback, Git normal/worktree/bare/não-Git e ausência de registro/binding por inspeção. Revisão independente Hydrogen cobre contrato/storage e CLI/discovery.

Execução futura: corrida multi-processo, fencing, stale, snapshots, revisão e terminalidade conforme os 15 invariantes da spec. Property tests e fault injection devem atingir o ramo relevante e falhar sob mutação semântica direcionada; sem backdoors de produção.

Pendentes antes dos verbos de execução: detalhes de Interrupted (não um quarto outcome de execução), política de renew após expiração, e comportamento de revisões pendentes quando a task termina. Licença precisa ser escolhida antes da distribuição. Formato de IDs e contrato de leitura propostos neste documento são revisáveis pelo usuário ao aprovar o plano.
