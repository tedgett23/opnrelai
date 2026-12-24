-- Install-wide facts. `key_check` is a known value encrypted with the master key, so a node
-- started with the wrong key refuses to run instead of failing on every request.
create table instance (
    id         boolean primary key default true check (id),
    key_check  bytea not null,
    created_at timestamptz not null default now()
);

-- Bumped by triggers whenever anything the relay caches changes. Nodes compare it to their own copy.
create table config_version (
    id      boolean primary key default true check (id),
    version bigint not null default 1
);
insert into config_version default values;

create table orgs (
    id          uuid primary key,
    name        text not null unique,
    log_content boolean not null default false,      -- keep prompts and responses
    log_headers boolean not null default false,      -- keep request header values, credentials masked
    log_retention_days int not null default 30 check (log_retention_days between 1 and 3650),
    show_keys   boolean not null default true,       -- virtual keys can be viewed after they are made
    created_at  timestamptz not null default now()
);

-- Places people can sign in with, besides a password.
create table sso_connections (
    id           uuid primary key,
    name         text not null unique,
    issuer       text not null,
    client_id    text not null,
    secret_enc   bytea,
    scopes       text not null,
    groups_claim text not null,                 -- where groups are in the claims, such as realm_access.roles
    domains      text[] not null default '{}',  -- of email addresses that may sign in; empty for all
    trust_email  boolean not null default false,-- even if the provider does not say it checked them
    enabled      boolean not null default true,
    sample_enc   bytea,                         -- claims from the last test, to try rules on
    created_at   timestamptz not null default now()
);

create table users (
    id            uuid primary key,
    email         text not null,
    name          text not null default '',
    password_hash text,                              -- null for users who only sign in with SSO
    is_admin      boolean not null default false,    -- a global admin, over every org
    -- the connection that made them one, and may undo it; null if it was done by hand
    admin_sso_id  uuid references sso_connections on delete set null,
    disabled      boolean not null default false,
    created_at    timestamptz not null default now()
);
create unique index users_email_key on users (lower(email));

-- Named sets of permissions, for org members who need more than their own keys but less than everything.
create table roles (
    id          uuid primary key,
    name        text not null unique,
    permissions text[] not null
);

create table org_members (
    org_id  uuid not null references orgs on delete cascade,
    user_id uuid not null references users on delete cascade,
    role    text not null check (role in ('admin', 'member')),
    role_id uuid references roles on delete set null,    -- adds to what a member may do
    -- which connection gave this place; null if it was given by hand, which signing in never changes
    sso_id  uuid references sso_connections on delete set null,
    primary key (org_id, user_id)
);
create index org_members_user on org_members (user_id);

-- What the people and keys of a team may use. `models` lists `provider/model` and route names with `*`
-- as a wildcard, and `tools` does the same for MCP tools, as `server/tool`. Null means everything the
-- org has. Keys have the same lists, which only narrow this.
create table policies (
    id         uuid primary key,
    org_id     uuid not null references orgs on delete cascade,
    name       text not null,
    is_default boolean not null default false,       -- for everyone whose team has no policy of its own
    models     text[],
    tools      text[],
    created_at timestamptz not null default now(),
    unique (org_id, name),
    unique (org_id, id)
);
create unique index policies_default on policies (org_id) where is_default;

-- Every org has a default policy from the start, however it is made.
create function add_default_policy() returns trigger language plpgsql as $$
begin
    insert into policies (id, org_id, name, is_default) values (gen_random_uuid(), new.id, 'Default', true);
    return null;
end $$;
create trigger add_default_policy after insert on orgs for each row execute function add_default_policy();

create table teams (
    id         uuid primary key,
    org_id     uuid not null references orgs on delete cascade,
    name       text not null,
    policy_id  uuid,                                 -- null: the org's default policy
    created_at timestamptz not null default now(),
    unique (org_id, name),
    unique (org_id, id),
    foreign key (org_id, policy_id) references policies (org_id, id)
);

create table team_members (
    org_id  uuid not null,
    team_id uuid not null,
    user_id uuid not null,
    role    text not null check (role in ('admin', 'member')),
    sso_id  uuid references sso_connections on delete set null,    -- as in org_members
    primary key (team_id, user_id),
    foreign key (org_id, team_id) references teams (org_id, id) on delete cascade,
    -- leaving the org means leaving its teams
    foreign key (org_id, user_id) references org_members (org_id, user_id) on delete cascade
);
create index team_members_user on team_members (user_id);

-- Members of a group get a place in an org, or in one of its teams. Without an org, they become global admins.
create table sso_rules (
    connection_id uuid not null references sso_connections on delete cascade,
    position      int not null,
    group_name    text not null,                -- `*` is a wildcard, and alone it matches everyone
    org_id        uuid references orgs on delete cascade,
    team_id       uuid,
    role          text not null check (role in ('admin', 'member')),
    role_id       uuid references roles on delete set null,
    -- leads to a team for each group it matches, made when first needed
    team_from_group boolean not null default false,
    primary key (connection_id, position),
    check (team_id is null or role_id is null),
    check (not team_from_group or (team_id is null and role_id is null)),
    check (org_id is not null or (team_id is null and role_id is null and not team_from_group and role = 'admin')),
    foreign key (org_id, team_id) references teams (org_id, id) on delete cascade
);

create table sso_identities (
    connection_id uuid not null references sso_connections on delete cascade,
    subject       text not null,
    user_id       uuid not null references users on delete cascade,
    primary key (connection_id, subject),
    unique (user_id, connection_id)
);

-- Which team stands for which group, so a team can be renamed here.
create table sso_teams (
    connection_id uuid not null references sso_connections on delete cascade,
    org_id        uuid not null,
    group_name    text not null,
    team_id       uuid not null,
    primary key (connection_id, org_id, group_name),
    foreign key (org_id, team_id) references teams (org_id, id) on delete cascade
);

create table sessions (
    token_hash bytea primary key,
    user_id    uuid not null references users on delete cascade,
    expires_at timestamptz not null,
    created_at timestamptz not null default now()
);
create index sessions_user on sessions (user_id);
create index sessions_expiry on sessions (expires_at);

-- One-time links for choosing a password: for new people, and for those who forgot theirs.
create table invites (
    token_hash bytea primary key,
    user_id    uuid not null references users on delete cascade,
    expires_at timestamptz not null
);
create index invites_user on invites (user_id);

-- Wrong passwords in a row, shared by all nodes. The key is a hash of an account or a browser.
create table sign_in_tries (
    key     bytea primary key,
    tries   int not null default 1,
    ends_at timestamptz not null
);
create index sign_in_tries_end on sign_in_tries (ends_at);

-- Providers, routes and MCP servers are for everyone, or for those in `grants`. `owner_id` is the org
-- whose admins added it and may change it; null if a global admin did. used_by.rs checks that
-- nobody is given two of the same name.
create table providers (
    id              uuid primary key,
    owner_id        uuid references orgs on delete set null,
    everyone        boolean not null default true,
    name            text not null check (name ~ '^[a-z0-9][a-z0-9._-]{0,62}$'),
    kind            text not null check (kind in (
        'openai', 'anthropic', 'gemini', 'azure', 'bedrock', 'openrouter', 'groq', 'mistral', 'deepseek', 'xai',
        'together', 'fireworks', 'deepinfra', 'cerebras', 'ollama', 'custom')),
    base_url        text not null,
    enabled         boolean not null default true,
    forward_headers text[] not null default '{}',
    models          text[] not null default '{}',             -- named by hand; empty: ask the provider
    created_at      timestamptz not null default now()
);

create table provider_keys (
    id          uuid primary key,
    provider_id uuid not null references providers on delete cascade,
    key_enc     bytea not null,
    key_hint    text not null,
    weight      int not null default 1 check (weight between 1 and 1000),
    created_at  timestamptz not null default now()
);
create index provider_keys_provider on provider_keys (provider_id);

-- Prices are JSON in the shape of pricing::Price, in USD per million tokens.
create table provider_models (
    provider_id     uuid not null references providers on delete cascade,
    model           text not null,
    listed          boolean not null default true,   -- false: only here to hold a custom price
    list_price      jsonb,                           -- from the provider's own model list
    catalog_price   jsonb,                           -- from the public price list
    custom_price    jsonb,                           -- set by an administrator; beats both
    custom_first    boolean not null default false,  -- the custom price also beats the cost the provider reports
    context         bigint,                          -- how many tokens it can read, from the provider's own list
    catalog_context bigint,                          -- the same from the public list
    loaded_context  bigint,                          -- what Ollama gave it when it last ran, often less than it could read
    thinking        jsonb,                           -- how much it can be told to think, as models::Thinking; null when not known
    primary key (provider_id, model)
);

-- The public price list, by LiteLLM's name for the provider: model to price, and model to context.
create table price_list (
    provider text primary key,
    prices   jsonb not null,
    contexts jsonb not null default '{}'
);

-- What is fetched daily. Whichever node gets to it first moves the time on and does the work.
create table refreshes (
    what   text primary key,
    due_at timestamptz not null
);

-- A model name of your own, served by an ordered set of targets. Targets in the same tier share
-- traffic by weight; the next tier is used when every target in this one fails.
create table routes (
    id         uuid primary key,
    owner_id   uuid references orgs on delete set null,
    everyone   boolean not null default true,
    name       text not null,
    created_at timestamptz not null default now()
);

create table route_targets (
    route_id    uuid not null references routes on delete cascade,
    position    int not null,
    provider_id uuid not null references providers on delete cascade,
    model       text not null,
    tier        int not null,
    weight      int not null default 1 check (weight between 1 and 1000),
    primary key (route_id, position)
);
create index route_targets_provider on route_targets (provider_id);

create table virtual_keys (
    id         uuid primary key,
    org_id     uuid not null references orgs on delete cascade,
    team_id    uuid,
    user_id    uuid,                                  -- set for personal keys
    name       text not null,
    models     text[],
    tools      text[],
    key_hash   bytea not null unique,
    key_hint   text not null,
    key_enc    bytea,                                 -- to show it again; null if it cannot be
    enabled    boolean not null default true,
    expires_at timestamptz,
    created_at timestamptz not null default now(),
    -- a key's team must belong to the key's org
    foreign key (org_id, team_id) references teams (org_id, id) on delete cascade,
    -- personal keys go when their owner leaves the org, or the team the key is for
    foreign key (org_id, user_id) references org_members (org_id, user_id) on delete cascade,
    foreign key (team_id, user_id) references team_members (team_id, user_id) on delete cascade
);
create index virtual_keys_team on virtual_keys (team_id);
create index virtual_keys_user on virtual_keys (user_id);

-- A personal key made before its owner was in a team is paid for by the first team they join. From then
-- on it is like any other key that team pays for, and goes when they leave.
create function pay_for_early_keys() returns trigger language plpgsql as $$
begin
    update virtual_keys set team_id = new.team_id
        where org_id = new.org_id and user_id = new.user_id and team_id is null;
    return null;
end $$;
create trigger pay_for_early_keys after insert on team_members for each row execute function pay_for_early_keys();

-- Budgets and rate limits. One applies to a key, a person in an org, a team, or the whole org when
-- none of those is set. A request must fit within every limit above it.
create table limits (
    id      uuid primary key,
    org_id  uuid not null references orgs on delete cascade,
    team_id uuid,
    user_id uuid,
    key_id  uuid references virtual_keys on delete cascade,
    metric  text not null check (metric in ('cost', 'tokens', 'requests', 'tool_calls')),
    period  text not null check (period in ('minute', 'hour', 'day', 'week', 'month')),
    amount  bigint not null check (amount > 0),          -- billionths of a US dollar for cost
    strict  boolean not null default false,              -- ask Postgres before every request
    per_person boolean not null default false,           -- each person in the team gets this much
    check (num_nonnulls(team_id, user_id, key_id) <= 1),
    check (not per_person or team_id is not null),
    unique nulls not distinct (org_id, team_id, user_id, key_id, metric, period, per_person),
    foreign key (org_id, team_id) references teams (org_id, id) on delete cascade,
    foreign key (org_id, user_id) references org_members (org_id, user_id) on delete cascade
);

-- MCP servers whose tools are offered through /mcp.
create table mcp_servers (
    id              uuid primary key,
    owner_id        uuid references orgs on delete set null,
    everyone        boolean not null default true,
    -- no underscores, so `server__tool` can only be read one way
    name            text not null check (name ~ '^[a-z0-9][a-z0-9-]{0,30}$'),
    url             text not null,
    -- headers: the same fixed ones for everyone. shared, personal: OAuth, connected once by an
    -- administrator or by each person.
    auth            text not null check (auth in ('none', 'headers', 'shared', 'personal')),
    headers_enc     bytea,                                    -- JSON object of names and values
    header_names    text[] not null default '{}',
    oauth_enc       bytea,                                    -- our registration with its authorization server
    enabled         boolean not null default true,
    forward_headers text[] not null default '{}',
    disabled_tools  text[] not null default '{}',
    code_mode       boolean not null default false,           -- clients get four tools to run scripts with
    version         text,                                     -- of MCP, as last seen
    capabilities    jsonb not null default '{}',
    instructions    text,
    created_at      timestamptz not null default now()
);

create table mcp_tools (
    server_id  uuid not null references mcp_servers on delete cascade,
    name       text not null,
    definition json not null,                                 -- not jsonb, which would reorder parameters
    primary key (server_id, name)
);

-- Apart from mcp_servers, so checking on a server does not make every node reload.
create table mcp_status (
    server_id  uuid primary key references mcp_servers on delete cascade,
    checked_at timestamptz not null default now(),
    error      text
);

create table mcp_tokens (
    server_id  uuid not null references mcp_servers on delete cascade,
    user_id    uuid references users on delete cascade,       -- null when everyone shares it
    token_enc  bytea not null,
    broken     boolean not null default false,                -- must be connected again
    scope      text not null default '',                      -- to ask for next time
    updated_at timestamptz not null default now(),
    unique nulls not distinct (server_id, user_id)
);
create index mcp_tokens_user on mcp_tokens (user_id);

-- OAuth logins under way.
create table mcp_logins (
    state_hash bytea primary key,
    server_id  uuid not null references mcp_servers on delete cascade,
    user_id    uuid not null references users on delete cascade,
    data_enc   bytea not null,
    expires_at timestamptz not null
);

-- Sessions we hold with servers that need them, so any node can continue one.
create table mcp_sessions (
    scope       text not null,
    server_id   uuid not null references mcp_servers on delete cascade,
    session_enc bytea not null,
    version     text not null,
    used_at     timestamptz not null default now(),
    primary key (scope, server_id)
);
create index mcp_sessions_used on mcp_sessions (used_at);

-- Which orgs have a provider, route or MCP server that is not for everyone.
create table grants (
    provider_id uuid references providers on delete cascade,
    route_id    uuid references routes on delete cascade,
    server_id   uuid references mcp_servers on delete cascade,
    org_id      uuid not null references orgs on delete cascade,
    check (num_nonnulls(provider_id, route_id, server_id) = 1),
    unique nulls not distinct (provider_id, route_id, server_id, org_id)
);
create index grants_route on grants (route_id);
create index grants_server on grants (server_id);

-- What all nodes together have used. Periods follow the UTC calendar.
create table limit_usage (
    limit_id     uuid not null references limits on delete cascade,
    -- for limits per person; all zeros when it is counted for all together
    user_id      uuid not null default '00000000-0000-0000-0000-000000000000',
    window_start timestamptz not null,
    used         bigint not null,
    updated_at   timestamptz not null,
    primary key (limit_id, user_id, window_start)
);
create index limit_usage_updated on limit_usage (updated_at);

-- Running nodes, so each knows its share of a limit while Postgres cannot be reached.
create table nodes (
    id      uuid primary key,
    seen_at timestamptz not null
);

-- Who changed what. Names are copied, so entries outlive what they describe.
create table audit_log (
    id      uuid primary key,
    ts      timestamptz not null default now(),
    org_id  uuid,                                        -- null for the whole install
    user_id uuid,
    actor   text not null,
    action  text not null,
    target  text not null,
    details jsonb not null
);
create index audit_log_org on audit_log (org_id, id desc);

-- Conversations from the chat page. Only the person who had one can open it.
create table chats (
    id         uuid primary key,
    org_id     uuid not null references orgs on delete cascade,
    user_id    uuid not null references users on delete cascade,
    title      text not null,
    model      text not null,
    team_id    uuid references teams on delete set null,    -- who pays; null for people without a team
    effort     text,                                -- how much to think; null leaves it to the model
    servers    text[] not null,                     -- MCP servers switched on
    allowed    text[] not null default '{}',        -- tools that may run without asking first
    cost_nanos bigint,                              -- also counts replies that were replaced; null when no price is known
    busy_until timestamptz,                         -- a node is writing a reply, and moves this on while it lives
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now()
);
create index chats_owner on chats (user_id, org_id, updated_at desc);

create table chat_messages (
    chat_id  uuid not null references chats on delete cascade,
    position int not null,
    message  json not null,                         -- not jsonb, which refuses some text
    primary key (chat_id, position)
);

create function bump_config() returns trigger language plpgsql as $$
declare v bigint;
begin
    update config_version set version = version + 1 returning version into v;
    perform pg_notify('opnrelai_config', v::text);
    return null;
end $$;

create trigger bump after insert or update or delete on providers       for each statement execute function bump_config();
create trigger bump after insert or update or delete on provider_models for each statement execute function bump_config();
create trigger bump after insert or update or delete on provider_keys   for each statement execute function bump_config();
create trigger bump after insert or update or delete on routes          for each statement execute function bump_config();
create trigger bump after insert or update or delete on route_targets   for each statement execute function bump_config();
create trigger bump after insert or update or delete on mcp_servers     for each statement execute function bump_config();
create trigger bump after insert or update or delete on mcp_tools       for each statement execute function bump_config();
create trigger bump after insert or update or delete on grants          for each statement execute function bump_config();
create trigger bump after insert or update or delete on orgs            for each statement execute function bump_config();
create trigger bump after insert or update or delete on policies        for each statement execute function bump_config();
create trigger bump after insert or update or delete on teams           for each statement execute function bump_config();
create trigger bump after insert or update or delete on org_members     for each statement execute function bump_config();
create trigger bump after insert or update or delete on team_members    for each statement execute function bump_config();
create trigger bump after insert or update or delete on limits          for each statement execute function bump_config();
create trigger bump after insert or update or delete on virtual_keys    for each statement execute function bump_config();
-- Disabling or deleting a user must also switch off the keys they own.
create trigger bump after update or delete on users for each statement execute function bump_config();

-- One row per request, in daily partitions so old days can be dropped at once. `ts` is always the
-- time inside the UUIDv7 `id`, so an id alone is enough to find the right partition.
create table request_logs (
    id                 uuid not null,
    parent_id          uuid,                 -- the script that made this call
    ts                 timestamptz not null,
    org_id             uuid not null,
    team_id            uuid,
    user_id            uuid,                 -- the owner of a personal key
    key_id             uuid not null,
    key_name           text not null,        -- copied, so logs outlive the key
    api                text not null,
    requested_model    text not null,
    provider           text,                 -- null when no provider was reached
    model              text,
    status             int not null,
    error              text,
    streamed           boolean not null,
    latency_ms         int not null,
    ttft_ms            int,
    input_tokens       bigint,               -- everything read, cached or not
    cache_read_tokens  bigint,
    cache_write_tokens bigint,
    output_tokens      bigint,
    reasoning_tokens   bigint,               -- part of output_tokens
    cost_nanos         bigint,               -- billionths of a US dollar; null when the price is unknown
    attempts           jsonb not null,
    has_content        boolean not null,
    primary key (id, ts)
) partition by range (ts);
create index request_logs_org on request_logs (org_id, ts desc, id desc);
create index request_logs_parent on request_logs (parent_id) where parent_id is not null;

create table request_log_bodies (
    id       uuid not null,
    ts       timestamptz not null,
    headers  text,
    request  text,
    response text,
    preview  text,       -- the start of the last message, or a tool's arguments, for the list of logs
    primary key (id, ts)
) partition by range (ts);

-- Creates partitions for the coming days and drops those that no org keeps any more. Orgs that keep
-- their logs for less than another have theirs deleted by the program.
create function maintain_logs() returns void language plpgsql as $$
declare
    today  date := (now() at time zone 'utc')::date;
    oldest date;
    parent text;
    child  text;
    d      date;
begin
    perform pg_advisory_xact_lock(hashtext('opnrelai_maintain_logs'));
    select today - max(log_retention_days) into oldest from orgs;
    foreach parent in array array['request_logs', 'request_log_bodies'] loop
        for d in select generate_series(today - 1, today + 3, interval '1 day')::date loop
            child := parent || '_' || to_char(d, 'YYYYMMDD');
            if to_regclass(child) is null then
                execute format('create table %I partition of %I for values from (%L) to (%L)',
                    child, parent, d::text || ' 00:00+00', (d + 1)::text || ' 00:00+00');
            end if;
        end loop;
        for child in select c.relname from pg_inherits i join pg_class c on c.oid = i.inhrelid
                     where i.inhparent = parent::regclass loop
            if to_date(right(child, 8), 'YYYYMMDD') < oldest then
                execute format('drop table %I', child);
            end if;
        end loop;
    end loop;
end $$;
