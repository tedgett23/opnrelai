# People and sign-in

[← Back to the README](../README.md)

## People, teams and organizations

- **People** are added by email from the People page. No email is sent: you get a one-time link to pass on. Members create their own keys and see their own usage.
- **Team admins** manage their team's people and keys. **Organization admins** manage everything in their organization, and can add providers, routes and MCP servers for it. **Global admins** manage everything in every organization, along with accounts and single sign-on. Make someone one on the Accounts page, or with a sign-in rule. Custom roles give members some of an organization admin's permissions.
- **Organizations** keep people, keys, logs and costs apart. You start with one, and most installs need no more.
- **Used by.** Every provider, route and MCP server is for everyone, or only for the organizations and teams you tick on its form. You can change that at any time.
  - New organizations and teams only get what is for everyone, or for the whole organization, until you tick them.
  - A key made for a team gets what that team has. A personal key without a team, and the chat, get what any of the person's teams has. An organization's key only gets what the whole organization has.
  - A route does not open up its providers: targets on a provider someone may not use are skipped for them. So one route can lead each organization to its own provider.
  - Two with the same name are fine if they are for different people. If someone has both, their team's comes first, then their organization's, then the one for everyone.
- **Who may change what.** Organization admins can change what their organization added, as long as it is only for them. They see what a global admin gave them, but not its address or credentials, and cannot change it. Since they choose addresses that OpnRelAI then connects to, they can reach whatever the server it runs on can reach. Only make people organization admins if that is fine.
- **Allow lists** on organizations, teams, people and keys narrow that further, down to single models and tools.
- **Leaving** an organization or team deletes the personal keys someone had there. Keys that belong to the team or organization stay.

## Single sign-on

Works with OpenID Connect providers such as Authentik, Keycloak, Entra ID, Okta, Zitadel and Google. Create an application there with the redirect address `https://YOUR-ADDRESS/api/sso/callback`, then add it under *Single sign-on*. Passwords keep working.

- **Rules** turn groups into places: a group gives a role in an organization, or in one of its teams. `*` is a wildcard, and alone it matches everyone. If two rules give different roles in the same place, the first counts. Someone no rule matches is turned away.
- **Global admins from a group.** Choose *All organizations* instead of an organization. The group's exact name is needed, without `*`. Whoever can put people in that group at the provider can make them global admins. Someone who leaves the group stops being one at their next sign-in, unless they were made one by hand or are the last one.
- **Teams from groups.** A rule can lead to a team named after the group, made when its first member signs in. Use a pattern such as `ai-*`, because many providers send every group someone has. Teams can be renamed here, and stay when they are empty. A group renamed at the provider gets a new team. Set limits on new teams yourself.
- **Trying rules.** Paste a token or its claims into the form, or do a test sign-in to fetch your own. Neither changes anything.
- **Every sign-in** looks at the groups again and gives or takes places. Losing a place deletes the personal keys that belong to it. Places given by hand are never changed.
- **Until the next sign-in** nothing changes: someone removed at the provider keeps their keys, and a session of up to a day. Switch their account off here to end both at once.
- **Existing accounts** are matched by email address, if the provider says it checked the address or you choose to trust it. Global admins are only matched if a rule makes them one anyway. Otherwise they sign in with a password and connect on their account page.
- **Groups missing?** Some providers only send them after you add a `groups` scope or claim there. Keycloak's client roles are in `resource_access.CLIENT.roles`. Entra ID sends group IDs, and leaves groups out when there are too many: have it send only groups assigned to the application. ID tokens must be signed with an RSA or elliptic curve key, so choose one in Authentik.
