-- Virtual keys can be shown again after they are made, unless the org turns that off.
alter table orgs add show_keys boolean not null default true;
-- The key itself, encrypted with the master key. Null for keys that cannot be shown again.
alter table virtual_keys add key_enc bytea;
