FROM node:24-bookworm-slim AS web
WORKDIR /src/web
COPY web/package*.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

FROM rust:1.100.1-bookworm AS rust
WORKDIR /src
COPY Cargo.toml Cargo.lock* ./
COPY src ./src
COPY --from=web /src/web/dist ./web/dist
RUN cargo build --release --bin xylem

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home app && mkdir -p /data && chown app:app /data
USER app
COPY --from=rust /src/target/release/xylem /usr/local/bin/xylem
ENV XYLEM_HOST=0.0.0.0 XYLEM_PORT=8422 XYLEM_DB=/data/xylem.db
EXPOSE 8422
HEALTHCHECK --interval=30s --timeout=10s CMD ["xylem", "healthcheck"]
ENTRYPOINT ["xylem"]
