# MCP tools

[← Back to the README](../README.md)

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
- **Who may use what.** Choose the organizations and teams that get a server under *Used by* on its form ([more](people.md#people-teams-and-organizations)). Within that, tools can be switched off for everyone, or allowed per organization, team, person and key, written as `server/tool` with `*` as a wildcard. Every level must allow a tool. Prompts and resources need access to all of a server (`server/*`).
- **Code mode.** A switch per server. Instead of every tool, apps get four: `listToolFiles`, `readToolFile`, `getToolDocs` and `executeToolCode`. The model looks up what it needs and calls it from one short script, so tool definitions and results in between stay out of its context. That saves tokens with many tools or steps, and costs some with only a few tools. On `/mcp`, servers without code mode are still listed as usual.
  - Scripts are written in Starlark, a small language that looks like Python. Each runs in a process of its own without secrets, files or network, for up to 2 minutes, 200 calls and 64 MB of data.
  - Every call in a script follows the same access rules and limits, and is logged under the script.
  - Apps that ask for permission before each tool only see the script. Switch off tools you do not want scripts to use.
  - A server cannot ask the person a question in the middle of a script.
- **Limits and logs.** Tool calls have their own limit, and do not count as model requests. They are logged with the rest. Arguments and results are only saved when saving content is on.
- Not passed on: resource subscriptions, tasks, and log messages to clients on older versions.
