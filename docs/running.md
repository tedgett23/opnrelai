# Running OpnRelAI

[← Back to the README](../README.md)

## Without container networking

In some LXC containers, container networks do not work. Get `compose.host.yaml` too, and start with the host's network instead:

```sh
curl -O https://raw.githubusercontent.com/tedgett23/opnrelai/main/compose.host.yaml
podman compose -f compose.yaml -f compose.host.yaml up -d
```

Postgres then listens on port 5433, on localhost only.

## Building from source

In a copy of the repository:

```sh
podman compose -f compose.yaml -f compose.build.yaml up -d --build
```

Without container networking, build first, then start with all three files:

```sh
podman build --network=host --format docker -t localhost/opnrelai:latest .
podman compose -f compose.yaml -f compose.host.yaml -f compose.build.yaml up -d
```

## Settings

These are the program's own variables. With compose, put `PORT`, `DB_PASSWORD`, `MASTER_KEY`, `SECURE_COOKIES` or `PRICE_LIST_URL` in a `.env` file instead.

| Variable | Default | |
| --- | --- | --- |
| `DATABASE_URL` | `postgres://opnrelai:opnrelai@localhost:5432/opnrelai` | Must be a direct or session-pooled connection, because config updates use `LISTEN` |
| `OPNRELAI_MASTER_KEY` | generated | 32 bytes in base64: `openssl rand -base64 32` |
| `OPNRELAI_SECURE_COOKIES` | `false` | Set to `true` when the UI is served over HTTPS |
| `OPNRELAI_LISTEN` | `0.0.0.0:8080` | |
| `OPNRELAI_DATA_DIR` | `data` | Where a generated master key is kept |
| `OPNRELAI_MAX_BODY_MB` | `64` | |
| `OPNRELAI_UPSTREAM_IDLE_SECS` | `600` | How long a provider may stay silent |
| `OPNRELAI_DRAIN_SECS` | `30` | How long running requests get to finish on shutdown |
| `OPNRELAI_PRICE_LIST_URL` | LiteLLM's list | A price list in LiteLLM's format, such as `https://getbifrost.ai/datasheet`, or `off` |
| `OPNRELAI_LOG` | `info` | |

## The master key

**Back up the master key.** Provider API keys, and the copies of virtual keys that let you view them again, are encrypted with it. Unless you set one (`MASTER_KEY` in `.env` for compose), it is generated as `master.key` in the `data` volume.

## Several nodes

Run any number of nodes against the same Postgres with the **same `OPNRELAI_MASTER_KEY`**, behind any load balancer that checks `/healthz`. Changes reach every node through Postgres notifications. If Postgres goes down, running nodes keep relaying with the configuration they have; signing in and making changes wait until it returns. Starting a node needs Postgres.

## Putting it on the internet

- Put it behind a reverse proxy with HTTPS and set `SECURE_COOKIES=true`. Let it pass requests of 64 MB: nginx stops at 1 MB unless you set `client_max_body_size`, which is too little for attachments.
- After 10 wrong passwords for an account, new tries are refused for up to 15 minutes. Browsers the person has signed in from before are counted on their own, so someone guessing cannot lock them out there. Single sign-on is not affected.

## Backups and upgrades

A backup is the database and the master key. Without the key, provider keys and other saved secrets cannot be read. Unless you set `MASTER_KEY` yourself, it is in the data volume:

```sh
podman compose exec -T postgres pg_dump -U opnrelai --clean --if-exists opnrelai > backup.sql
podman cp CONTAINER:/data/master.key master.key      # CONTAINER is the opnrelai container's name in `podman ps`
```

To restore on a new install, put the key in `.env` as `MASTER_KEY=...`, then:

```sh
podman compose up -d postgres
podman compose exec -T postgres psql -q -v ON_ERROR_STOP=1 -U opnrelai opnrelai < backup.sql
podman compose up -d
```

With `compose.host.yaml`, give both `-f` files to each compose command, and add `-h 127.0.0.1 -p 5433` to `pg_dump` and `psql`.

To upgrade, back up, then run `podman compose pull` and `podman compose up -d`. To choose the version yourself, change `latest` in `compose.yaml` to one such as `0.3.2`. The database is updated on start, and your data is kept. The exception is a database from before 0.3.2: newer versions refuse to start with it, leave it as it was, and need an empty one. There is no way back to an older version except restoring the backup.
