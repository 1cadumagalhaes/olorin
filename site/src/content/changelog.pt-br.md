## v0.2.0 (2026-11-27)
Schema: v5, envelope v1

### Mudanças de comportamento
- O adiamento é um estado registrado. `task defer` e `stage defer` armazenam um motivo e um prazo, `task resume` e `stage resume` limpam o adiamento, e `stage claim --resume-deferred` remove somente um adiamento ativo da etapa. Um adiamento ativo da tarefa ainda recusa a reivindicação com `task_deferred` (saída 5). `status` informa etapas `externally_blocked` junto com `deferred`, `eligible`, `claimed`, `stale`, `submitted`, `accepted` e `blocked_by_dependencies`.
- A criação do grafo é atômica. `stage graph apply` adiciona etapas e arestas de dependência em uma transação, e `task create --graph-json` ou `--graph-file` cria uma tarefa com todo o DAG sob uma chave de idempotência. `--approver` define o aprovador padrão durante a criação. `evidence add --batch-json` ou `--batch-file` registra várias linhas de evidência em uma escrita.
- Os comandos de listagem usam o escopo do repositório. `work list`, `task list` e `finding list` resolvem o escopo com `--path` e informam `scope` e `repository_id` em cada resposta. `--all-repositories` amplia o escopo e `--repository <ID>` seleciona um repositório. Informar as duas opções é um erro de uso (saída 2).
- As leituras são paginadas. `--limit` usa 50 por padrão e aceita de 1 a 200, `--cursor` é opaco e vinculado ao escopo em que foi criado, e as respostas incluem `next_cursor` e `has_more`. `evidence list` também usa paginação.
- As listas aninhadas têm limite e informam quando foram truncadas: `active_tasks_total` e `active_tasks_has_more` em `status`, e `tasks_total` e `tasks_has_more` nas respostas de itens de trabalho. Os contadores agregados permanecem completos enquanto a lista contém uma página.
- A migração é explícita. `olor migrate` atualiza o arquivo no local e `make install` executa esse comando. As leituras não migram: um arquivo antigo retorna `migration_required` (saída 6) até que um comando de escrita seja executado.
- Todos os comandos de escrita aceitam `--session` e `--harness` como atribuição opcional. A telemetria JSONL local registra o identificador estável do comando, o código de saída, o código do erro, a duração e esses valores de atribuição, nunca títulos, caminhos ou valores de argumentos. `OLOR_TELEMETRY=0` desativa a telemetria. O binário não contém código de rede.

### Notas de atualização
- A atualização de v4 para v5 é aditiva e só pode ser feita em uma direção. Ela ocorre em uma transação `BEGIN IMMEDIATE` e preserva todas as linhas e os recibos de idempotência.
- Execute `olor migrate` ou `make install`, que executa a migração após a instalação.
- Faça uma cópia do arquivo SQLite antes da atualização se precisar voltar a uma versão anterior. A v0.1.0 recusa um arquivo v5 com `schema_too_new` (saída 6).
- `olor migrate` em um banco ausente retorna `storage_not_initialized` com saída 0 e não cria arquivos.

## v0.1.0 (2026-11-22)
Schema: v4, envelope v1

### Mudanças de comportamento
- Versão inicial.
- A descoberta do Git é somente leitura, e a associação ao registro exige `repo register` ou `worktree bind` explícitos.
- O registro contém itens de trabalho, tarefas, DAGs acíclicos de etapas, reivindicações com prazo protegidas por `(claim_id, generation)`, tentativas revisadas com `stage accept` e `stage reject`, apontamentos, evidências e referências externas.
- O estado fica em um único arquivo SQLite local, usando `rusqlite` incluído no binário e modo WAL.
- As escritas são idempotentes e atribuídas. As opções de versão otimista recusam uma atualização desatualizada em vez de mesclá-la.
- A saída é um único documento JSON em stdout sob `.result`, stderr fica vazio, e os códigos de saída de 0 e de 2 a 8 identificam a classe do erro.
- Os caminhos padrão do estado são resolvidos por plataforma, em Linux, macOS e Windows.
- O kit de integração com agentes inclui `integrations/AGENTS.md` e `integrations/skills/olorin/`.

### Notas de atualização
- Esta é a versão inicial do esquema v4. O esquema é criado no primeiro comando de escrita, como `olor repo register`.
