# Discussão arquitetural com Gemini Argon

Status: duas rodadas Argon concluídas; desenho proposto consolidado em `../architecture.md`, ainda não aprovado para implementação. Referências avaliadas separadamente em `reference-review.md` e `reference-assessment.md`.

## Pontos de convergência da primeira rodada

- CLI síncrono e módulos por responsabilidade: domínio, storage, descoberta Git, entrada/saída e erros. DAG apenas quando o milestone implementar operações de grafo.
- Identidades distintas por entidade; validação em CLI/JSON e ao decodificar SQLite. Campos privados nos tipos com invariantes.
- Outcomes de execução e decisões de revisão separados. `Failed` não pode carregar `Accepted`; rejeição conserva o sucesso originalmente submetido.
- Escrever sob `BEGIN IMMEDIATE`, revalidando dentro da transação todos os fatos usados na decisão. Replay idempotente precede checagem de versões e estado atual.
- Clock controlável para testes, sem sleeps como prova de expiração. Validação pura por operação quando útil, sem motor genérico de workflow.
- Claims stale continuam ocupando o estágio; expiração é derivada do relógio e não libera nada.
- Migrações com versão atômica e recusa de schema futuro. FK ativa normalmente. Sem inicialização/migração/registro implícitos em inspeção.
- JSON, códigos de erro tipados, testes CLI com SQLite real e validação independente Hydrogen.

## Objeções encaminhadas à segunda rodada

### Tentativa começa na aquisição, não apenas no submit

A primeira consultoria preferiu criar Attempt somente no submit para evitar tentativas sem outcome. Isso perde identidade e histórico da execução em andamento descritos na especificação. Proposta em avaliação: separar ciclo de vida administrativo de resultado reportado de execução. Uma execução interrompida por recuperação não é necessariamente trabalho que falhou. Expiração, sozinha, não encerra a tentativa. O nome e a política desse encerramento precisam ser decididos antes dos comandos de execução, não silenciosamente no schema.

### Versões: integridade transacional não é o mesmo que intenção stale do cliente

A primeira consultoria chamou mudanças de contexto entre leitura e comando de write skew e recomendou uma versão universal de task. Sob SQLite com escritor serializado em `BEGIN IMMEDIATE` e revalidação completa no mesmo snapshot de escrita, o exemplo não demonstra write skew de banco. Ainda é necessário definir qual versão detecta intenção antiga em metadados, definição e topologia; mas uma versão universal pode gerar conflitos entre estágios paralelos sem melhorar integridade. Precisa existir uma matriz explícita por operação, sem exigir um vetor de tokens em toda chamada nem prometer independência falsa.

### Estruturas de dados sem limites inventados

A primeira consultoria presumiu V=1..100 e E=0..300 sem medição. Esses números não são requisitos nem evidência de uso. Também propôs índices/indegrees `u16`, criando um limite não solicitado e risco de overflow. A alternativa encaminhada usa `usize` em estruturas efêmeras, IDs compactos tipados e algoritmos por task. Comparar Vec ordenado/busca binária com HashMap+Vec por complexidade e simplicidade, sem criar cache global. Ordenar saída apenas quando necessário.

### Tipos Rust e fronteiras

- Avaliar IDs newtype de `uuid::Uuid` em vez de strings heap com validação superficial; UUIDv4/v7 e formato público ainda não congelados. UUID não substitui ordenação temporal explícita.
- `Version` e `Generation` podem encapsular `NonZeroI64`, com incremento checado, evitando limite adicional de `NonZeroU64` para SQLite.
- ADTs para variantes condicionais; nenhum typestate genérico de entidades persistidas só por estética.
- A transação de rusqlite já faz rollback ao cair; um runner privado que centralize replay, escrita de resposta e commit pode ser menor que novos wrappers typestate. Escolher pela prevenção de erro concreto.
- Comparação direta de payload canônico é candidata à hash, evitando dependência extra e suposição de colisões. Incluir operação e todos os parâmetros semânticos, mas não IDs/timestamps gerados pela primeira execução. Escopo da chave ainda precisa ser explicitado.

### Sem expandir relações e superfície

O schema sugerido com `tasks.repo_id` único não é derivado da spec: work items suportam múltiplos repositórios. Não congelar DDL inteiro do MVP ou implementar DAG futuro só para gerar tarefas paralelas. Não adicionar pré-condição de ausência de claims opcionais para complete nem flag force sem aprovação; todos os outcomes terminais devem invalidar claims conforme a spec.

## Correção factual confirmada na documentação oficial SQLite

A primeira consultoria afirmou que `immutable=1` ignora completamente WAL. Essa justificativa não é sustentada pela documentação:

- [WAL §5, Read-Only Databases](https://www.sqlite.org/wal.html#read_only_databases): desde SQLite 3.22.0, uma conexão pode ler banco WAL read-only quando os sidecars existem, podem ser criados, **ou** quando a conexão é aberta como immutable.
- [URI filenames, parâmetro immutable](https://www.sqlite.org/uri.html): immutable desliga locking e detecção de mudanças; se o arquivo mudar, consultas podem retornar resultados incorretos e/ou SQLITE_CORRUPT.

Conclusão mantida, motivo corrigido: não usar immutable em banco vivo compartilhado. Status pode usar abertura read-only normal e snapshot consistente, com possíveis arquivos de coordenação SQLite; não pode criar schema/entidades/bindings. Descobrir Git não exige abrir SQLite.

## Resultado da segunda rodada

Argon retirou as recomendações de Attempt criado somente no submit, versão agregada universal por task, limites u16, task com repo_id único, DDL completo antecipado, wrappers typestate de transação e o racional incorreto de immutable/WAL. Concordou com tentativa alocada no claim, tipos compactos UUID, contadores NonZeroI64, validação transacional, payload idempotente completo e escopo global de chave.

Correções finais do integrador: a segunda resposta ainda esboçou Submitted com outcome e review opcionais que permitiriam Failed+Accepted; o contrato consolidado usa uma variante específica para submissão bem-sucedida, única que carrega revisão. IdempotencyKey é texto opaco do chamador, não UUID gerado pelo Olorin. O risco de immutable em banco vivo é possibilidade de resultado incorreto/corrupção detectada, não garantia de que qualquer escrita concorrente causará erro.

## Pendências restantes

A resposta Argon não é aprovação do usuário. O plano de fundação precisa de aprovação antes de código. Detalhes de recuperação/transferência/encerramento administrativo de tentativas e renovação após expiração ficam explicitamente pendentes antes dos comandos de execução. Não bloqueiam a fundação nem autorizam políticas novas silenciosamente.
