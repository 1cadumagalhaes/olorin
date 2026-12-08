## v0.4.0 (2026-12-08)
Schema: v7, envelope v1

### Mudanças de comportamento
- Adiciona as quatro tabelas da v7 `task_policy_snapshots`, `verification_runs`, `verification_waivers` e `verification_baselines` numa migração aditiva; `olor migrate` é a atualização explícita, todo verbo de escrita migra atomicamente e leituras nunca migram.
- Adiciona 14 folhas de verificação (65 no total): `verify run`, `verify import`, `verify assert`, `verify list`, `verify show`, `verify baseline set|show`, `verify waiver add|revoke|list`, mais as folhas de política da fatia 1; novos prefixos de id tipado `psnap_`, `vrun_`, `vwaiv_`, `vbase_`.
- Adiciona `.olorin/config.toml` (`config_version = 1`) com `config validate`/`config effective` e `init`, e snapshots imutáveis de política de tarefa via `task create --template` e `task policy refresh` (recusado com reivindicações abertas).
- `verify run` é o único verbo que lança um comando configurado: declarações argv-only (formas de shell exigem `allow_shell=true`), `env_clear()` com `env_allowlist`, executável canonizado, relógio limitado pela configuração, tetos por fluxo de saída e limpeza da árvore de processos (grupo POSIX; Job Object no Windows); conclusão exige saída do líder e EOF nos dois pipes.
- Execuções vão de `running` para `finished` com recibo provisório finalizado na mesma transação dos fatos terminais; repetir a mesma chave relata a execução existente e nunca relança, e linhas `running` com pid comprovadamente ausente leem como `orphaned` derivado, sem mutação na leitura.
- A frescura é honesta: impressões digitais pré/pós iguais para `valid`, `stale` para árvore alterada, `stale_fence` para reivindicação alterada/expirada/transferida, `ineligible` para tetos ou relatórios incompletos/inanalisáveis; importações são observações pontuais sem isolamento de snapshot.
- `stage submit`, `stage accept` e `gate` leem apenas snapshots, execuções, baselines e dispensas persistidas; só calculam impressão digital quando o snapshot de política exige verificadores e nunca lançam processos; o gate do Pi exibe a remediação exit-6 `migration_required` / `schema_too_new` uma vez, visivelmente, sem consumir continuação.
- O runner observa e carimba; ele não contém: um comando declarado roda com os privilégios do chamador, sistema de arquivos e rede, e o casamento de baseline/dispensa falha fechado em `identity_insufficient`.
- Alvos de release: `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl` (estáticos), `x86_64-apple-darwin`, `aarch64-apple-darwin`, `x86_64-pc-windows-msvc`.

### Notas de atualização
- A atualização de v6 para v7 é aditiva: quatro tabelas novas, nenhum `ALTER TABLE`, nenhuma linha reescrita; um arquivo anterior à v6 migra pelo mesmo caminho.
- Execute `olor migrate` ou `make install`. O schema v7 é só-para-frente: após a migração, um binário antigo reporta `schema_too_new` (saída 6) e deve ser atualizado.

## v0.3.0 (2026-11-30)
Schema: v6, envelope v1

### Mudanças de comportamento
- A escrita resolve `--actor`, `--session` e `--harness` de `OLOR_ACTOR`, `OLOR_SESSION` e `OLOR_HARNESS`; sem os três, ela é recusada com `usage` antes de o arquivo de estado ser aberto.
- `stage submit --outcome blocked` exige `--blocker-class external` e `--unblock-action`; `deprioritized` aponta para `stage defer` e `failed` para `--outcome failed`, que devolve a etapa a `eligible`.
- `stage defer` e `task defer` exigem `--until` ou `--snooze-ms`.
- `stage submit --outcome succeeded` exige evidência na tentativa, ou `--no-evidence --reason`, gravado como dispensa.
- A evidência carrega `--artifact` e `--sha256` nos tipos `frame`, `measurement` e `artifact`, e a evidência posterior ao fechamento é aceita, marcada `late`.
- `status` informa `blocker_class`, `unblock_action`, `holder`, `claim_age_ms` e `claim_expires_at_ms`.
- `olor gate [--path PATH] [--explain] [--actor NAME]` responde se o turno pode parar: saída 0, ou 10 enquanto resta trabalho. `integrations/pi/` o liga ao `agent_before_settle` do Pi.

### Notas de atualização
- A atualização de v5 para v6 é aditiva: três tabelas laterais, nenhum `ALTER TABLE`, nenhuma linha reescrita; um arquivo v4 vai direto para v6.
- Execute `olor migrate` ou `make install`. Tentativas bloqueadas anteriores à v6 leem como não classificadas.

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
