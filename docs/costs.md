# Logs and costs

[← Back to the README](../README.md)

Every request is logged with its model, tokens, cost and timing, and kept for 30 days by default. Each organization has its own settings for how long that is and what is saved. Prompts, responses and header values are **not** saved unless you turn that on in the settings.

People see their own logs, team admins those of their team, and organization admins those of the whole organization. If content is saved, people can read their own and organization admins can read all of it. Team admins see that a request was made and what it cost, but not what was said. A custom role with *Read conversations* changes that.

The cost of a request comes from the first of these that has one:

1. The cost the provider reported for it, as OpenRouter does.
2. Your own price for the model, set under *Providers*. Tick *Use this even when the provider reports a cost* to put it first.
3. The provider's published price. Read from OpenRouter, DeepInfra, Novita and others that use one of their formats.
4. LiteLLM's public price list, for OpenAI, Anthropic and custom endpoints it knows by address, such as Groq, Mistral or Together.

Models and prices are refreshed once a day. Nothing about you or your usage is sent along. Without internet access, a list built into the program is used for OpenAI and Anthropic; `scripts/update-catalog.py` updates that one.

To give one organization its own prices, add a provider that only it can use, and set and tick your prices there. Do not write invoices from the logs: they are dropped when Postgres cannot keep up, and deleted after a while. Providers' replies can also show their own cost.

If Postgres is down, up to 20,000 logs (or 256 MB) wait in memory on each node. Logs past that limit are dropped, and waiting ones are lost if the node stops before Postgres returns.
