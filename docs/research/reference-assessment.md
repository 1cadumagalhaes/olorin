# Avaliação das recomendações de pesquisa

Status: notas de revisão, não arquitetura aprovada. A especificação em `../spec/olorin.md` prevalece sobre sugestões do researcher. Discussão com Gemini Argon em andamento. Nenhum código de implementação iniciado.

## Fontes conferidas diretamente pelo integrador

Leitura via GitHub API nas revisões fixadas pelo relatório, sem executar código remoto:

- [beads: claim.go](https://github.com/gastownhall/beads/blob/a6b7cd76943765a05c5f26074b10e6a3f7b7db14/internal/storage/issueops/claim.go), linhas 66–70, 105–110, 127–144, 209–214: CAS sobre `row_lock` e lease separado estão no código. A motivação de merge célula a célula do Dolt e a persistência efêmera do lease não devem ser transplantadas para SQLite. No Olorin, claims/leases precisam sobreviver ao processo.
- [amy: work.ts](https://github.com/nicolasmelo1/amy/blob/923afadbc96f70259f3a547c15d2fd4fbdaee170/packages/core/src/work.ts), linhas 83–97, 137–147, 158–179: plano discriminado, razões e aplicação separada existem. Contagem de tentativas, reembolso e scheduling são políticas desse runtime, não requisitos do Olorin.
- [concord-mcp: connection.ts](https://github.com/Get-Concord-AI/concord-mcp/blob/45efc0c2db79e9785c8af96ffff9632fcb030dc1/src/db/connection.ts), linhas 23–33 e 58–64: WAL, timeout, migração, validação de FK e avanço de `user_version` existem. O código desliga FK para permitir reconstrução de tabelas; isso não justifica desligá-la em toda migração do Olorin.

As demais fontes continuam com o nível de evidência declarado pelo researcher, sem nova auditoria independente. Leitura de arquivos não comprova o comportamento concorrente do projeto completo.

## Correções necessárias antes de adaptar

1. **Stale continua exclusivo.** `UNIQUE(stage_id) WHERE status = active` não protege uma linha cujo status persistido virou stale. Verificação com SQLite em memória reproduziu que um segundo claim passa. Um índice candidato sobre claims não encerrados (`WHERE ended_at IS NULL`) recusou a mesma aquisição. Foram dois probes de desenho, ambos com assertions e saída 0; não são testes de aceitação Rust. Expiração não deve encerrar o claim automaticamente. A escolha final de schema ainda será discutida.
2. **Idempotência compara o pedido completo.** Excluir parâmetros porque descrevem propriedades mutáveis do alvo faria pedidos diferentes parecerem iguais. A representação canônica precisa incluir todos os campos semanticamente relevantes, com escopo de chave explícito. Replay deve ser reconhecido antes de rejeitar a versão antiga de um pedido já aplicado.
3. **CAS não é uma transação de domínio.** `UPDATE ... WHERE version = ?` protege uma linha, mas não substitui revalidar task, permissões, dependências, claim e revisão sob a mesma transação de escrita.
4. **DAG não exige raiz única.** Estágios independentes são válidos; não importar regras de reachability/start/end de motores de workflow. Kahn usa indegrees e fila, não DFS. Complexidade linear vale para travessia de grafo já indexado, não automaticamente para carga, normalização e ordenação.
5. **Sem expansão silenciosa.** `--check`, razões obrigatórias em toda transição, framework genérico de planos, refunds, histórico de cada transição e novos outcomes de execução não foram aprovados. Compartilhar funções de validação pode ser útil sem criar novas superfícies públicas.
6. **Testes não precisam de backdoors em produção.** Priorizar relógio controlável, falhas injetadas na fronteira de persistência em testes e mutações direcionadas; não introduzir variáveis de ambiente de falsificação no binário distribuído.
7. **Custos não são O(1) por decreto.** SQLite usa B-trees; acesso por chave tem custo de busca/manutenção e leituras/escritas de páginas. HashMap tem acesso esperado O(1), não garantia universal; BTreeMap e ordenação têm custos próprios. Justificar por padrões de acesso, não slogans.
8. **Licenças: corrigir a contagem.** A matriz lista 11 repositórios e um tweet: 9 repositórios classificados MIT e 2 Apache-2.0, não 10 MIT + 2 Apache. Isso continua sendo classificação do relatório, não auditoria jurídica ou autorização de copiar código.

## Questões para modelagem Rust

- IDs distintos por entidade, sem misturar `TaskId`, `StageId`, `AttemptId` e `ClaimId`; representação interna compacta e conversões explícitas nas bordas. Comparar UUID com alternativas antes de fixar formato público.
- Version e Generation são conceitos distintos; validar limites e overflow compatíveis com INTEGER assinado do SQLite. Não usar casts silenciosos de u64 para i64.
- Enums com payloads para outcomes e decisões, preservando a diferença entre sucesso de execução e aceitação. Evitar combinações inválidas de booleans e `Option`.
- Dados vindos de JSON e SQLite continuam não confiáveis: validar ao construir tipos; derive de Deserialize não pode furar invariantes de smart constructors.
- Tipos de domínio não substituem transações, autorização registrada e estado atual. Evitar typestate genérico para registros persistidos que podem mudar em outro processo.
- Para DAG por task, comparar IDs indexados em HashMap + Vec de adjacência/indegrees com BTreeMap simples. Ordenação determinística é explícita na saída, não um efeito acidental da tabela hash. Não manter cache global nem segunda fonte autoritativa do grafo.
- Query/index design parte das operações reais; status consulta o escopo relevante e usa snapshot de leitura consistente, não carrega todo o banco para filtrar em Rust.

## Pendências sem inventar comportamento

- Encerramento administrativo de tentativa vs outcome de execução quando há release/recovery/transfer: não registrar failure de trabalho que não foi observado.
- Fechamento de task com tentativa opcional ainda aberta/submetida e o que permanece consultável depois.
- Inicialização automática em caminhos de escrita vs inspeção sem criação/migração/registro; esclarecer sidecars WAL, sem `immutable=1` em banco vivo.
- Escopo de idempotência e quais versões protegem definição do grafo, estágio e lease.

Essas pendências não são todas bloqueadoras da fundação. A decisão de milestone e as perguntas realmente bloqueadoras serão consolidadas após Argon.

## Coordenação solicitada

DeepSeek v4.1 Flash 1017 implementa; Hydrogen valida independentemente; Argon discute arquitetura. Um diretório, sem worktrees. Contratos primeiro; propostas de módulos podem ser desenvolvidas em paralelo sem escrita concorrente no checkout, com um único integrador. Manifesto, dependências, arquivos compartilhados e integração permanecem serializados. Plano anterior da fundação será revisado antes de execução.
