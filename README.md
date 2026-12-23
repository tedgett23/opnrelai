# OpnRelAI

A self-hosted AI gateway: one endpoint, compatible with OpenAI and Anthropic clients, in front of your model providers. Apache 2.0, with no paid tier.

**Status: early development.** Working today: 15 types of provider and any other OpenAI-compatible endpoint, streaming, routes with fallbacks, virtual keys, costs, request logs with a conversation view, a dashboard, a chat page, organizations, teams, roles, budgets and rate limits, an audit log, an MCP gateway, single sign-on with OpenID Connect, and running several nodes. The database schema may change without a migration path until the first release.

## Run it

```sh
podman compose up -d --build     # or: docker compose up -d --build
```

Open http://localhost:8080 and create the admin account **straight away**: until you do, anyone who can reach the page can create it. Then add a provider, create a virtual key, and send a request:

```sh
curl http://localhost:8080/v1/chat/completions \
  -H "Authorization: Bearer sk-opn-..." -H "Content-Type: application/json" \
  -d '{"model": "openai/MODEL", "messages": [{"role": "user", "content": "Hello"}]}'
```

If container networking is unavailable, as in some LXC containers, build with `podman build --network=host -t localhost/opnrelai:latest .` and start with `podman compose -f compose.yaml -f compose.host.yaml up -d`.

**Back up the master key.** Provider API keys, and the copies of virtual keys that let you view them again, are encrypted with it. Unless you set one (`MASTER_KEY` in `.env` for compose), it is generated as `master.key` in the `data` volume.

## Using it

- **Endpoints:** `/v1/chat/completions`, `/v1/completions`, `/v1/responses`, `/v1/responses/compact`, `/v1/embeddings`, `/v1/messages`, `/v1/messages/count_tokens`, `/v1/models`.
- **Model names:** `provider/model` picks a provider and accepts any model. A bare model name goes to the oldest provider that lists it.
- **Requests pass through unchanged** when the provider speaks the client's API, apart from the model name and a request for token counts on streamed chats. New provider features then work without an update here.
- **Mixing APIs:** chat completions and Anthropic messages are translated into each other, so an OpenAI client can use Claude and an Anthropic client can use other models. Features with no equivalent on the other side are dropped or refused. The Responses API is not translated.
- **Routes** give a model name of your own to one or more targets. Traffic is split by weight, and the next step is tried when a provider is down, rate limited or rejects its key. Once a response has started it is not retried.
- **Several keys per provider** share traffic by weight and stand in for each other.
- **Headers:** only `Content-Type` and `Accept`, plus Anthropic's version and beta headers, reach the provider unless you allow others on the provider's settings. To forward a caller's own `Authorization`, have callers send their OpnRelAI key in `x-opnrelai-key`. OpnRelAI keys themselves are never forwarded.

### Anthropic clients and Claude Code

```sh
export ANTHROPIC_BASE_URL=http://localhost:8080
export ANTHROPIC_AUTH_TOKEN=sk-opn-...
```

### Providers

OpenAI, Anthropic, Google Gemini, Azure, Amazon Bedrock, OpenRouter, Groq, Mistral, DeepSeek, xAI, Together AI, Fireworks AI, DeepInfra, Cerebras and Ollama. Anything else that speaks the OpenAI API can be added as *Custom*. All of them work with OpenAI and Anthropic clients.

- **Azure** does not list what you deployed, so you name your deployments. One whose name starts with `claude` is sent to Azure's Claude endpoint, so keep that name.
- **Amazon Bedrock** needs a Bedrock API key; other AWS credentials do not work. It uses the `bedrock-mantle` endpoint, which has fewer models than Bedrock as a whole.
- **Gemini** wants its tool calls sent back with a signature. Clients that drop it still work, with a stand-in that Google says can make replies worse.
- **Ollama** is asked once a day how much each model can read. For a model that is not loaded at that moment, this can be more than your server really gives it.

### Chat

Everyone in an organization can chat at `/chat`, without a key, with the models and MCP tools they have access to. Their limits apply, and requests are logged under the name *Chat*, counted to the person and the organization but not to a team.

- **Tools** are switched on per server. Ones that say they only read run by themselves. Others ask first, each time or once per chat.
- **Attachments** are added with the paperclip, by pasting, or by dropping them in the chat: pictures, PDFs, and any kind of text file. Text works with every model. Pictures need a model that can see, and PDFs one whose provider takes them, such as OpenAI, Anthropic or OpenRouter. Pictures are made smaller first, which also removes hidden details such as where they were taken.
- **History** is private: nobody else can open it in OpnRelAI, administrators included. It is stored unencrypted in Postgres until it is deleted.
- **Temporary chats** are not stored. If saving content is on, their messages are still in the request logs, like those of any other request.
- **Long chats** are compacted at 80% of what the model can read, or when you choose to by clicking the context: the model summarizes the older messages, and gets the summary in place of them from then on. You can still read them. It costs one request, and works with any model.
- **Context** is shown as a share when the provider or LiteLLM's list says how much a model can read, and as a number of tokens otherwise. Ollama decides this when it loads a model, so the real number is known after the first reply.
- **Thinking** can be set to a level, or switched on and off, if the provider says what the model can do. Ollama and OpenRouter do. It is not offered for other models.

### Logs and costs

Every request is logged with its model, tokens, cost and timing, and kept for 30 days by default. Prompts, responses and header values are **not** saved unless you turn that on in the settings.

The cost of a request comes from the first of these that has one:

1. The cost the provider reported for it, as OpenRouter does.
2. Your own price for the model, set under *Providers*. Tick *Use this even when the provider reports a cost* to put it first.
3. The provider's published price. Read from OpenRouter, DeepInfra, Novita and others that use one of their formats.
4. LiteLLM's public price list, for OpenAI, Anthropic and custom endpoints it knows by address, such as Groq, Mistral or Together.

Models and prices are refreshed once a day. Nothing about you or your usage is sent along. Without internet access, a list built into the program is used for OpenAI and Anthropic; `scripts/update-catalog.py` updates that one.

To give one organization its own prices, add a provider that only it can use, and set and tick your prices there. Do not write invoices from the logs: they are dropped when Postgres cannot keep up, and deleted after a while. Providers' replies can also show their own cost.

If Postgres is down, up to 20,000 logs (or 256 MB) wait in memory on each node. Logs past that limit are dropped, and waiting ones are lost if the node stops before Postgres returns.

### People, teams and organizations

- **People** are added by email from the People page. No email is sent: you get a one-time link to pass on. Members create their own keys and see their own usage.
- **Team admins** manage their team's people and keys. **Organization admins** manage everything in their organization. **Install admins** manage everything, including providers, routes and accounts. Custom roles give members some of an organization admin's permissions.
- **Organizations** keep people, keys, logs and costs apart. You start with one, and most installs need no more. Providers and routes are shared by all of them unless you choose one when adding them.
- **Leaving** an organization or team deletes the personal keys someone had there. Keys that belong to the team or organization stay.

### Single sign-on

Works with OpenID Connect providers such as Authentik, Keycloak, Entra ID, Okta, Zitadel and Google. Create an application there with the redirect address `https://YOUR-ADDRESS/api/sso/callback`, then add it under *Single sign-on*. Passwords keep working.

- **Rules** turn groups into places: a group gives a role in an organization, or in one of its teams. `*` is a wildcard, and alone it matches everyone. If two rules give different roles in the same place, the first counts. Someone no rule matches is turned away.
- **Teams from groups.** A rule can lead to a team named after the group, made when its first member signs in. Use a pattern such as `ai-*`, because many providers send every group someone has. Teams can be renamed here, and stay when they are empty. A group renamed at the provider gets a new team. Set limits on new teams yourself.
- **Trying rules.** Paste a token or its claims into the form, or do a test sign-in to fetch your own. Neither changes anything.
- **Every sign-in** looks at the groups again and gives or takes places. Losing a place deletes the personal keys that belong to it. Places given by hand are never changed.
- **Until the next sign-in** nothing changes: someone removed at the provider keeps their keys, and a session of up to a day. Switch their account off here to end both at once.
- **Existing accounts** are matched by email address, if the provider says it checked the address or you choose to trust it. Install administrators are never matched: they sign in with a password and connect on their account page.
- **Groups missing?** Some providers only send them after you add a `groups` scope or claim there. Keycloak's client roles are in `resource_access.CLIENT.roles`. Entra ID sends group IDs, and leaves groups out when there are too many: have it send only groups assigned to the application. ID tokens must be signed with an RSA or elliptic curve key, so choose one in Authentik.

### Models, budgets and rate limits

Everything is allowed until you set something. Organizations, teams, people and keys can each have a list of allowed models and any number of limits on cost, tokens or requests, per minute, hour, day, week or month (UTC). A request must pass at every level, so a lower level can only narrow what the one above allows.

- **Overspend:** nodes count in memory and share totals about once a second. Requests already running can finish, so spending may go slightly over.
- **Strict limits** check Postgres before every request. Strict request limits are exact. Strict cost and token limits can still be passed by requests already running.
- **If Postgres is down,** each node keeps to its share of what was left, and requests under a strict limit are refused.
- **Models without a price** count as free towards a cost budget.
- **Replies that end early** are charged at an estimate when the provider did not report usage.

### MCP tools

Add MCP servers under *MCP servers*, and point apps at one address with a virtual key:

```json
{
  "mcpServers": {
    "opnrelai": {
      "type": "http",
      "url": "http://localhost:8080/mcp",
      "headers": { "Authorization": "Bearer YOUR_VIRTUAL_KEY" }
    }
  }
}
```

`/mcp` offers the tools of every server the key may use, named `server__tool`. `/mcp/server` offers one server under its own names, with its prompts and resources too.

- **Versions.** Clients and servers can each use MCP 2025-03-26, 2025-06-18, 2025-11-25 or 2026-07-28, over streamable HTTP. OpnRelAI translates between them. One thing does not translate: a server can only ask the person a question (elicitation, sampling, roots) when client and server are both on 2026-07-28, or both on an older version. Otherwise it is told that the client cannot answer.
- **Signing in to servers.** Nothing, fixed headers, one OAuth account for everyone, or everyone's own OAuth account. Personal accounts are connected under *MCP tools* and only work with personal keys. Sign-in needs the address people open OpnRelAI at to be the same each time.
- **Who may use what.** Tools can be switched off for everyone, or allowed per organization, team, person and key, written as `server/tool` with `*` as a wildcard. Every level must allow a tool. Prompts and resources need access to all of a server (`server/*`).
- **Code mode.** A switch per server. Instead of every tool, apps get four: `listToolFiles`, `readToolFile`, `getToolDocs` and `executeToolCode`. The model looks up what it needs and calls it from one short script, so tool definitions and results in between stay out of its context. That saves tokens with many tools or steps, and costs some with only a few tools. On `/mcp`, servers without code mode are still listed as usual.
  - Scripts are written in Starlark, a small language that looks like Python. Each runs in a process of its own without secrets, files or network, for up to 2 minutes, 200 calls and 64 MB of data.
  - Every call in a script follows the same access rules and limits, and is logged under the script.
  - Apps that ask for permission before each tool only see the script. Switch off tools you do not want scripts to use.
  - A server cannot ask the person a question in the middle of a script.
- **Limits and logs.** Tool calls have their own limit, and do not count as model requests. They are logged with the rest. Arguments and results are only saved when saving content is on.
- Not passed on: resource subscriptions, tasks, and log messages to clients on older versions.

## Settings

These are the program's own variables. With compose, put `PORT`, `DB_PASSWORD`, `MASTER_KEY`, `SECURE_COOKIES` or `PRICE_LIST_URL` in a `.env` file instead.

| Variable | Default | |
| --- | --- | --- |
| `DATABASE_URL` | `postgres://opnrelai:opnrelai@localhost:5432/opnrelai` | Must be a direct or session-pooled connection, because config updates use `LISTEN` |
| `OPNRELAI_MASTER_KEY` | generated | 32 bytes in base64: `openssl rand -base64 32` |
| `OPNRELAI_SECURE_COOKIES` | `false` | Set to `true` when the UI is served over HTTPS |
| `OPNRELAI_LISTEN` | `0.0.0.0:8080` | |
| `OPNRELAI_DATA_DIR` | `data` | Where a generated master key is kept |
| `OPNRELAI_MAX_BODY_MB` | `64` | |
| `OPNRELAI_UPSTREAM_IDLE_SECS` | `600` | How long a provider may stay silent |
| `OPNRELAI_DRAIN_SECS` | `30` | How long running requests get to finish on shutdown |
| `OPNRELAI_PRICE_LIST_URL` | LiteLLM's list | A price list in LiteLLM's format, such as `https://getbifrost.ai/datasheet`, or `off` |
| `OPNRELAI_LOG` | `info` | |

## Several nodes

Run any number of nodes against the same Postgres with the **same `OPNRELAI_MASTER_KEY`**, behind any load balancer that checks `/healthz`. Changes reach every node through Postgres notifications. If Postgres goes down, running nodes keep relaying with the configuration they have; signing in and making changes wait until it returns. Starting a node needs Postgres.

## Putting it on the internet

- Put it behind a reverse proxy with HTTPS and set `SECURE_COOKIES=true`. Let it pass requests of 64 MB: nginx stops at 1 MB unless you set `client_max_body_size`, which is too little for attachments.
- After 10 wrong passwords for an account, new tries are refused for up to 15 minutes. Browsers the person has signed in from before are counted on their own, so someone guessing cannot lock them out there. Single sign-on is not affected.

## Backups and upgrades

A backup is the database and the master key. Without the key, provider keys and other saved secrets cannot be read. Unless you set `MASTER_KEY` yourself, it is in the data volume:

```sh
podman compose exec -T postgres pg_dump -U opnrelai --clean --if-exists opnrelai > backup.sql
podman cp CONTAINER:/data/master.key master.key      # CONTAINER is the opnrelai container's name in `podman ps`
```

To restore on a new install, put the key in `.env` as `MASTER_KEY=...`, then:

```sh
podman compose up -d postgres
podman compose exec -T postgres psql -q -v ON_ERROR_STOP=1 -U opnrelai opnrelai < backup.sql
podman compose up -d
```

With `compose.host.yaml`, give both `-f` files to each compose command, and add `-h 127.0.0.1 -p 5433` to `pg_dump` and `psql`.

To upgrade, back up, get the new version and run `podman compose up -d --build`. The database is updated on start. There is no way back to an older version except restoring the backup.

## Development

Needs Rust, Node 24, pnpm and a Postgres the tests may create databases in.

```sh
podman run -d --name opnrelai-dev-pg --network=host -e POSTGRES_USER=opnrelai -e POSTGRES_PASSWORD=dev \
  docker.io/library/postgres:19-alpine -c port=5442 -c listen_addresses=127.0.0.1
(cd web && pnpm install && pnpm build)   # embedded into the binary
cargo test                               # TEST_DATABASE_URL overrides the database above
DATABASE_URL=postgres://opnrelai:dev@127.0.0.1:5442/opnrelai cargo run
(cd web && pnpm dev)                     # live-reloading UI, proxied to :8080
scripts/ha-test.py target/release/opnrelai   # three nodes, with one node and Postgres killed under load
```
