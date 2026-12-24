<div align="center">

<img src="web/src/lib/assets/favicon.svg" width="72" alt="">

# OpnRelAI

**One address for all your AI models and MCP tools.**<br>
A self-hosted gateway with keys, costs, limits, logs and chat. Every feature is free, under Apache 2.0.

[Quick start](#quick-start) · [Connect your apps](#connect-your-apps) · [Documentation](#documentation) · [Development](#development)

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/overview-dark.png">
  <img src="docs/images/overview-light.png" alt="The overview, with requests, cost, tokens and latency over the last day">
</picture>

> [!NOTE]
> **Early development.** Things may still change between versions. A database from before 0.3.2 cannot be used, so start with an empty one when you come from there.

## What it does

| | |
| --- | --- |
| **Any provider** | OpenAI, Anthropic, Gemini, Azure, Bedrock, OpenRouter, Groq, Mistral, DeepSeek, xAI, Together AI, Fireworks AI, DeepInfra, Cerebras, Ollama, and anything else that speaks the OpenAI API |
| **Any client** | OpenAI and Anthropic clients both work, whichever provider answers |
| **Routes** | Your own model names, with traffic split by weight and fallbacks when a provider fails |
| **Keys and access** | Virtual keys, and access policies for which models and tools each team may use |
| **Budgets and limits** | Optional, for organizations, teams, people and keys |
| **Costs and logs** | What each request cost, and full conversations if you choose to save them |
| **MCP gateway** | All your MCP servers at one address, with access rules, OAuth and a code mode that saves tokens |
| **Chat** | A simple chat page with your models, tools, pictures and files |
| **Sign-in** | Single sign-on with OpenID Connect, with places and teams from groups |
| **Several nodes** | Run as many as you like; they only share Postgres |

## Quick start

You need Podman or Docker, with Compose.

```sh
curl -O https://raw.githubusercontent.com/tedgett23/opnrelai/main/compose.yaml
podman compose up -d     # or: docker compose up -d
```

1. Open http://localhost:8080 and create the admin account **straight away**. Until you do, anyone who can reach the page can create it.
2. Add a provider.
3. Create a virtual key, or open **Chat** and start typing.

> [!IMPORTANT]
> Back up the [master key](docs/running.md#the-master-key). Without it, the provider keys you saved cannot be read.

Want to build it yourself? [Build from source](docs/running.md#building-from-source). In an LXC container without container networking? [Use the host's network](docs/running.md#without-container-networking). Going online? [Read this first](docs/running.md#putting-it-on-the-internet).

## Connect your apps

Models are named `provider/model`.

<details open>
<summary><b>curl</b></summary>

```sh
curl http://localhost:8080/v1/chat/completions \
  -H "Authorization: Bearer sk-opn-..." -H "Content-Type: application/json" \
  -d '{"model": "openai/MODEL", "messages": [{"role": "user", "content": "Hello"}]}'
```

</details>

<details>
<summary><b>OpenAI SDK</b></summary>

```python
from openai import OpenAI

client = OpenAI(base_url="http://localhost:8080/v1", api_key="sk-opn-...")
reply = client.chat.completions.create(
    model="anthropic/MODEL",
    messages=[{"role": "user", "content": "Hello"}],
)
```

</details>

<details>
<summary><b>Claude Code and other Anthropic clients</b></summary>

```sh
export ANTHROPIC_BASE_URL=http://localhost:8080
export ANTHROPIC_AUTH_TOKEN=sk-opn-...
```

</details>

<details>
<summary><b>MCP clients</b></summary>

```json
{
  "mcpServers": {
    "opnrelai": {
      "type": "http",
      "url": "http://localhost:8080/mcp",
      "headers": { "Authorization": "Bearer sk-opn-..." }
    }
  }
}
```

</details>

## A closer look

**See every request.** Search and filter, or watch them come in live. Prompts and replies are only saved if you turn that on.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/logs-dark.png">
  <img src="docs/images/logs-light.png" alt="The list of logged requests, with model, message, key, tokens and cost">
</picture>

**Chat with any model.** Use your MCP tools, and see what each chat costs and how full its context is.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/chat-dark.png">
  <img src="docs/images/chat-light.png" alt="A chat in which the model used a tool to look up support tickets">
</picture>

<sub>Screenshots show made-up data.</sub>

## Documentation

| | |
| --- | --- |
| [Models and providers](docs/models.md) | Endpoints, model names, routes, headers, provider notes, budgets and limits |
| [Logs and costs](docs/costs.md) | What is logged, and where prices come from |
| [Chat](docs/chat.md) | Tools, attachments, history, long chats and thinking |
| [MCP tools](docs/mcp.md) | Servers, signing in, access rules and code mode |
| [Organizations, teams and people](docs/organizations.md) | How access, budgets and keys fit together, with an example |
| [People and sign-in](docs/people.md) | The rules for roles, teams and access, and single sign-on |
| [Running OpnRelAI](docs/running.md) | Settings, several nodes, going online, backups and upgrades |

## Development

Needs Rust, Node 24, pnpm and a Postgres the tests may create databases in.

```sh
podman run -d --name opnrelai-dev-pg --network=host -e POSTGRES_USER=opnrelai -e POSTGRES_PASSWORD=dev \
  docker.io/library/postgres:19-alpine -c port=5442 -c listen_addresses=127.0.0.1
(cd web && pnpm install && pnpm build)   # embedded into the binary
cargo test                               # TEST_DATABASE_URL overrides the database above
(cd web && pnpm exec playwright install chromium)   # once, for the browser tests
cargo build && (cd web && pnpm test)                 # in a browser, with the UI from `pnpm build`
DATABASE_URL=postgres://opnrelai:dev@127.0.0.1:5442/opnrelai cargo run
(cd web && pnpm dev)                     # live-reloading UI, proxied to :8080
scripts/ha-test.py target/release/opnrelai   # three nodes, with one node and Postgres killed under load
```

## License

[Apache 2.0](LICENSE)
