# Multi-stage build: dashboard (Node), binary (Rust, pure-Rust crypto: no C toolchain beyond the base image),
# then a slim runtime image. Migrations are compiled into the binary.
FROM node:22-bookworm-slim AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
RUN cargo build --release --locked && strip target/release/smtp-iq

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tzdata && rm -rf /var/lib/apt/lists/* \
    && useradd --system --home /var/lib/smtp-iq --shell /usr/sbin/nologin smtpiq
COPY --from=build /src/target/release/smtp-iq /usr/local/bin/smtp-iq
COPY --from=web /web/dist /usr/share/smtp-iq/web
ENV WEB_DIR=/usr/share/smtp-iq/web BIND_ADDR=0.0.0.0:8080 INBOUND_ADDR=0.0.0.0:25
USER smtpiq
EXPOSE 8080 25 587 465
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/smtp-iq"]
CMD ["serve"]
