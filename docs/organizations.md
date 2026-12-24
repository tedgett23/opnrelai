# Organizations, teams and people

[← Back to the README](../README.md)

How the parts fit together, with an example. The exact rules are in [People and sign-in](people.md).

You start with one organization that allows everything and has no budgets. If that is all you need, you can stop reading here.

## What each part is for

| | What it is for | What you set on it |
| --- | --- | --- |
| **Organization** | Keeps people, keys, logs and costs apart, such as two companies or two families | Which providers, routes and MCP servers it has, and a budget for all of it |
| **Team** | A group within an organization that shares access and a budget | An access policy, and a budget that is shared or for each person |
| **Person** | Someone with an account. They can be in several organizations, and in several teams of each | A role, and a budget of their own in each organization |
| **Access policy** | Which models and MCP tools a team may use | Models and tools. Several teams can share one |
| **Virtual key** | What an app uses to get in | Who it belongs to, and if you like, fewer models, fewer tools and a budget of its own |

Two questions decide whether a request goes through.

**May it use this model or tool?** Each step can only take away from the one before:

```text
What the organization has       "Used by" on the provider, route or MCP server
        ↓
What the team may use           its access policy, or the organization's default one
        ↓
What the key may use            everything above, unless you pick less
```

**Is there budget left?** Every budget that applies must have room, and the cost counts towards all of them:

```text
the organization  +  the team  +  the person  +  the key
```

Budgets are ceilings, not money set aside. Two teams with $1,000 each can still be stopped by an organization's budget of $1,500.

## Whose key is it?

| Belongs to | Access policy | Budgets that count, where set | Good for | Goes away when |
| --- | --- | --- | --- | --- |
| **Me** | The team that pays for it | Organization, team, person, key | Your own tools and scripts | You leave that team or the organization |
| **A team** | That team's | Organization, team, key | A bot or app the team shares | The team is deleted |
| **The organization** | The default one | Organization, key | Something everyone uses | The organization is deleted |

Personal keys and chats are always paid for by one team. If you are in one team, it is that one. If you are in several, you choose under **Paid for by**, and that also chooses the access policy. If you are in none, the default policy and the organization's budget count.

## An example

Two companies share one install. Acme has departments with their own budgets. Globex is small and keeps it simple.

```text
OpnRelAI
├── Acme                      $2,000 per month
│   ├── Engineering           $1,000 per month, and $200 for each person
│   │   ├── Ana               team admin
│   │   └── Ben               team member
│   ├── Support               $250 per month
│   │   ├── Ben               team member
│   │   └── Cleo              team member, with $20 per month of their own
│   └── Dan                   organization admin, in no team
└── Globex                    no budget
    └── Sales
        ├── Ana               team member
        └── Eve               team admin
```

A global admin decides what each company has, under **Used by**:

| | Used by |
| --- | --- |
| Provider `openai` | Every organization |
| Provider `anthropic` | Only Acme |
| MCP server `github` | Only Acme |

Dan decides who in Acme may use what, under **Access policies**. Globex leaves its default policy as it is, which allows everything it has.

| Policy in Acme | Teams | Models | MCP tools |
| --- | --- | --- | --- |
| Default | Support | `openai/gpt-5-mini` | None |
| Engineers | Engineering | Everything Acme has | Everything Acme has |

### What happens when…

| | Result | Counts towards |
| --- | --- | --- |
| **Ben** uses Claude with a personal key paid for by **Engineering** | Works | Ben's $200 share, Engineering, Acme |
| **Ben** uses Claude with a personal key paid for by **Support** | Refused: Support's policy does not have it | Nothing |
| **Ben** uses `gpt-5-mini` with that same key | Works | Support, Acme |
| **Cleo** chats with `gpt-5-mini` | Works, until Cleo has used $20. That Support has money left does not help | Cleo's $20, Support, Acme |
| Support's bot uses `gpt-5-mini` with a **key of the team** | Works | Support, Acme, but nobody's own budget |
| Acme's website uses `gpt-5-mini` with a **key of the organization** | Works, with the default policy | Acme |
| **Dan** wants to chat with Claude | Not offered: without a team, the default policy counts, also for admins | Nothing |
| **Ana** uses Claude in **Globex** | Refused: Globex does not have `anthropic` | Nothing |
| **Ana** uses `openai/gpt-5` in **Globex** | Works | No budget is set, but it shows up in Globex's costs |
| Someone else has used up **Engineering's** $1,000 | Ben's first key stops until next month. The one Support pays for still works | |
| **Ben** leaves Engineering | The key Engineering paid for is deleted. The other one stays | |

### Who sees and manages what

| | Sees | Manages |
| --- | --- | --- |
| **Ben**, team member | Their own keys, usage and logs | Their own keys |
| **Ana**, team admin of Engineering | Engineering's keys, usage and logs, but not what was said. In Globex, only their own | Engineering's people and keys, but not its budget or policy |
| **Dan**, organization admin | Everything in Acme, and nothing of Globex | Acme's people, teams, policies, keys and budgets, except the budget of Acme as a whole. Can also add providers, routes and MCP servers for Acme |
| **Global admin** | Everything | Everything, including organizations and their budgets, accounts and single sign-on |

Custom roles are for what is in between, such as someone who only sees costs. Saved conversations are off unless you switch them on.

## Which setup fits?

| You want | Do this |
| --- | --- |
| Only yourself, or one household | Keep the one organization, without teams |
| Some people to have fewer models, such as children | One organization, with a team and an access policy for them |
| Departments with their own budgets | One organization, with a team for each |
| Everyone in a team to get the same amount | One budget on the team, *for each person* |
| Customers, companies or families that must not see each other | An organization for each |
| Something shared by some of them | Add it once, and tick those organizations under *Used by* |
| One app to get only a few models or tools | Pick them on its key |
| To be sure that people cannot go around a limit | Set it on the team or person. They can change their own keys |

If a request is refused, the error says why: the model is not allowed, or which budget has run out and when it starts over.
