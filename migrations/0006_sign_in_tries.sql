-- Wrong passwords in a row, shared by all nodes. The key is a hash of an account or a browser.
create table sign_in_tries (
    key     bytea primary key,
    tries   int not null default 1,
    ends_at timestamptz not null
);
create index sign_in_tries_end on sign_in_tries (ends_at);
