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

-- Members of a group get a place in an org, or in one of its teams.
create table sso_rules (
    connection_id uuid not null references sso_connections on delete cascade,
    position      int not null,
    group_name    text not null,                -- `*` is a wildcard, and alone it matches everyone
    org_id        uuid not null references orgs on delete cascade,
    team_id       uuid,
    role          text not null check (role in ('admin', 'member')),
    role_id       uuid references roles on delete set null,
    primary key (connection_id, position),
    check (team_id is null or role_id is null),
    foreign key (org_id, team_id) references teams (org_id, id) on delete cascade
);

create table sso_identities (
    connection_id uuid not null references sso_connections on delete cascade,
    subject       text not null,
    user_id       uuid not null references users on delete cascade,
    primary key (connection_id, subject),
    unique (user_id, connection_id)
);

-- Which connection gave this place. Null for places given by hand, which signing in never changes.
alter table org_members add sso_id uuid references sso_connections on delete set null;
alter table team_members add sso_id uuid references sso_connections on delete set null;
