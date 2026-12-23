-- Conversations from the chat page. Only the person who had one can open it.
create table chats (
    id         uuid primary key,
    org_id     uuid not null references orgs on delete cascade,
    user_id    uuid not null references users on delete cascade,
    title      text not null,
    model      text not null,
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

-- How many tokens a model can read, from the provider's own list and from the public one.
alter table provider_models add context bigint, add catalog_context bigint;
alter table price_list add contexts jsonb not null default '{}';
-- So these are filled in now and not tomorrow.
update refreshes set due_at = now();
