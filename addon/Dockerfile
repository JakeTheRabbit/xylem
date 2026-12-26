ARG SOURCE_REF=main
FROM debian:bookworm-slim AS source
ARG SOURCE_REF
ARG SOURCE_URL=https://github.com/JakeTheRabbit/xylem.git
ARG BUILD_VERSION=
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git
RUN git init -q /src && cd /src && git fetch -q --depth 1 "${SOURCE_URL}" "${SOURCE_REF}" \
    && git checkout -q FETCH_HEAD && git rev-parse HEAD > /src/COMMIT \
    && if [ -n "${BUILD_VERSION}" ] && ! grep -qxF "version: \"${BUILD_VERSION}\"" addon/config.yaml; then \
        echo "${SOURCE_REF} is not version ${BUILD_VERSION}. Reload the add-on store and try again." >&2; exit 1; fi

FROM node:24-bookworm-slim AS web
COPY --from=source /src/web /src/web
WORKDIR /src/web
RUN npm ci && npm run build

FROM rust:1.100.1-bookworm AS rust
COPY --from=source /src /src
COPY --from=web /src/web/dist /src/web/dist
WORKDIR /src
RUN cargo build --release --locked --bin xylem

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates jq && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home app
COPY --from=rust /src/target/release/xylem /usr/local/bin/
COPY --from=source /src/COMMIT /etc/xylem-commit
COPY run.sh /run.sh
RUN chmod 755 /run.sh
ENV XYLEM_HOST=0.0.0.0 XYLEM_PORT=8422 XYLEM_DB=/data/xylem.db
EXPOSE 8422
HEALTHCHECK --interval=30s --timeout=10s --start-period=15s CMD ["xylem", "healthcheck"]
CMD ["/run.sh"]
