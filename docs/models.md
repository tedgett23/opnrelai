# Models and providers

[← Back to the README](../README.md)

## Sending requests

- **Endpoints:** `/v1/chat/completions`, `/v1/completions`, `/v1/responses`, `/v1/responses/compact`, `/v1/embeddings`, `/v1/messages`, `/v1/messages/count_tokens`, `/v1/models`.
- **Model names:** `provider/model` picks a provider and accepts any model. A bare model name goes to the oldest provider that lists it.
- **Requests pass through unchanged** when the provider speaks the client's API, apart from the model name and a request for token counts on streamed chats. New provider features then work without an update here.
- **Mixing APIs:** chat completions and Anthropic messages are translated into each other, so an OpenAI client can use Claude and an Anthropic client can use other models. Features with no equivalent on the other side are dropped or refused. The Responses API is not translated.
- **Routes** give a model name of your own to one or more targets. Traffic is split by weight, and the next step is tried when a provider is down, rate limited or rejects its key. Once a response has started it is not retried.
- **Several keys per provider** share traffic by weight and stand in for each other.
- **Headers:** only `Content-Type` and `Accept`, plus Anthropic's version and beta headers, reach the provider unless you allow others on the provider's settings. To forward a caller's own `Authorization`, have callers send their OpnRelAI key in `x-opnrelai-key`. OpnRelAI keys themselves are never forwarded.

## Providers

OpenAI, Anthropic, Google Gemini, Azure, Amazon Bedrock, OpenRouter, Groq, Mistral, DeepSeek, xAI, Together AI, Fireworks AI, DeepInfra, Cerebras and Ollama. Anything else that speaks the OpenAI API can be added as *Custom*. All of them work with OpenAI and Anthropic clients.

- **Azure** does not list what you deployed, so you name your deployments. One whose name starts with `claude` is sent to Azure's Claude endpoint, so keep that name.
- **Amazon Bedrock** needs a Bedrock API key; other AWS credentials do not work. It uses the `bedrock-mantle` endpoint, which has fewer models than Bedrock as a whole.
- **Gemini** wants its tool calls sent back with a signature. Clients that drop it still work, with a stand-in that Google says can make replies worse.
- **Ollama** is asked once a day how much each model can read. For a model that is not loaded at that moment, this can be more than your server really gives it.

## Models, budgets and rate limits

Everything is allowed until you set something. Access policies decide which models a team may use, and a key can narrow that further. Organizations, teams, people and keys can each have any number of limits on cost, tokens or requests, per minute, hour, day, week or month (UTC), and a request must fit within all of them. [Organizations, teams and people](organizations.md) has an example.

- **Overspend:** nodes count in memory and share totals about once a second. Requests already running can finish, so spending may go slightly over.
- **Strict limits** check Postgres before every request. Strict request limits are exact. Strict cost and token limits can still be passed by requests already running.
- **If Postgres is down,** each node keeps to its share of what was left, and requests under a strict limit are refused.
- **Models without a price** count as free towards a cost budget.
- **Replies that end early** are charged at an estimate when the provider did not report usage.
