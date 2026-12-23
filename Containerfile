FROM docker.io/library/node:24-slim AS web
WORKDIR /src/web
RUN npm install --global pnpm@12
COPY web/package.json web/pnpm-lock.yaml web/pnpm-workspace.yaml ./
RUN pnpm install --frozen-lockfile --ignore-scripts
COPY web ./
RUN pnpm build

FROM docker.io/library/rust:1-slim-trixie AS build
RUN apt-get update && apt-get install -y --no-install-recommends gcc g++ cmake make && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY migrations migrations
COPY --from=web /src/web/build web/build
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/opnrelai /opnrelai && mkdir /data

FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /opnrelai /opnrelai
COPY --from=build --chown=nonroot:nonroot /data /data
ENV OPNRELAI_DATA_DIR=/data
VOLUME /data
EXPOSE 8080
# Here and not in compose.yaml, because podman-compose runs checks through a shell, which this image
# does not have. Podman only keeps this line when building with --format docker.
HEALTHCHECK --interval=10s --timeout=5s --retries=5 CMD ["/opnrelai", "healthcheck"]
ENTRYPOINT ["/opnrelai"]
