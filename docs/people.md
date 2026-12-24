# People and sign-in

[← Back to the README](../README.md)

## People, teams and organizations

New to this? [Organizations, teams and people](organizations.md) shows how it fits together, with an example.

- **People** are added by email from the People page. No email is sent: you get a one-time link to pass on. Members create their own keys and see their own usage.
- **Team admins** manage their team's people and keys, and see its usage and logs. They cannot read saved conversations, unless a role lets them. **Organization admins** manage everything in their organization, and can add providers, routes and MCP servers for it. **Global admins** manage everything in every organization, along with accounts and single sign-on. Make someone one on the Accounts page, or with a sign-in rule. Custom roles give members some of an organization admin's permissions.
- **Organizations** keep people, keys, logs and costs apart. You start with one, and most installs need no more.
- **Used by.** With more than one organization, every provider, route and MCP server is for all of them, or only for those you tick on its form.
  - A route does not open up its providers: targets on a provider an organization does not have are skipped. So one route can lead each organization to its own provider.
  - Two with the same name are fine if they are for different organizations. An organization's own comes before the one for everyone.
- **Access policies** decide which of those models and tools a team may use. Pick whole providers and MCP servers, or single models and tools. `*` stands for anything, as in `gpt-5*`.
  - Every organization has a default policy, which starts out allowing everything. It is for teams without another policy, people without a team, and keys that belong to the organization.
  - A team has one policy, and several teams can share one. A new team, also one made by single sign-on, has the default policy until you choose another.
  - Changes also count for keys that already exist.
- **Keys** can be limited further with the same picker, but never go beyond the policy. People can change their own keys at any time. What you want to be sure of belongs in a policy, or in a limit on the team or person.
- **Who pays.** The chat and personal keys of someone in a team use that team's budget and access policy, and are tracked under it. Whoever is in several teams chooses one for each key and chat under *Paid for by*, and can change it later. Without a team, the default policy and the organization's budget count. A personal key made before its owner was in a team is paid for by the first one they join.
- **Budgets and rate limits** are set on organizations, teams, people and keys, and a request has to fit within all of them. A team's limit is shared, or for each person in it. The latter covers the personal keys and chats that the team pays for.
- **Who may change what.** Organization admins can change what their organization added, as long as it is only for them. They see what a global admin gave them, but not its address or credentials, and cannot change it. Since they choose addresses that OpnRelAI then connects to, they can reach whatever the server it runs on can reach. Only make people organization admins if that is fine.
- **Leaving** an organization or team deletes the personal keys someone had there. Keys that belong to the team or organization stay.

## Single sign-on

Works with OpenID Connect providers such as Authentik, Keycloak, Entra ID, Okta, Zitadel and Google. Create an application there with the redirect address `https://YOUR-ADDRESS/api/sso/callback`, then add it under *Single sign-on*. Passwords keep working.

- **Rules** turn groups into places: a group gives a role in an organization, or in one of its teams. `*` is a wildcard, and alone it matches everyone. If two rules give different roles in the same place, the first counts. Someone no rule matches is turned away.
- **Global admins from a group.** Choose *All organizations* instead of an organization. The group's exact name is needed, without `*`. Whoever can put people in that group at the provider can make them global admins. Someone who leaves the group stops being one at their next sign-in, unless they were made one by hand or are the last one.
- **Teams from groups.** A rule can lead to a team named after the group, made when its first member signs in. Use a pattern such as `ai-*`, because many providers send every group someone has. Teams can be renamed here, and stay when they are empty. A group renamed at the provider gets a new team. Choose their access policy and limits yourself.
- **Trying rules.** Paste a token or its claims into the form, or do a test sign-in to fetch your own. Neither changes anything.
- **Every sign-in** looks at the groups again and gives or takes places. Losing a place deletes the personal keys that belong to it. Places given by hand are never changed.
- **Until the next sign-in** nothing changes: someone removed at the provider keeps their keys, and a session of up to a day. Switch their account off here to end both at once.
- **Existing accounts** are matched by email address, if the provider says it checked the address or you choose to trust it. Global admins are only matched if a rule makes them one anyway. Otherwise they sign in with a password and connect on their account page.
- **Groups missing?** Some providers only send them after you add a `groups` scope or claim there. Keycloak's client roles are in `resource_access.CLIENT.roles`. Entra ID sends group IDs, and leaves groups out when there are too many: have it send only groups assigned to the application. ID tokens must be signed with an RSA or elliptic curve key, so choose one in Authentik.
