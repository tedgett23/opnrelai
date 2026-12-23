alter table provider_models
    add catalog_price jsonb,                               -- from the public price list
    add custom_first boolean not null default false;       -- the custom price beats the cost the provider reports

-- The public price list, by LiteLLM's name for the provider: model to price.
create table price_list (
    provider text primary key,
    prices   jsonb not null
);

-- What is fetched daily. Whichever node gets to it first moves the time on and does the work.
create table refreshes (
    what   text primary key,
    due_at timestamptz not null
);
