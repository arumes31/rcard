FROM node:26-alpine@sha256:6bd9ab43c0ec0190ca7b2d193906cb8b7edf6e7f4afa43ddeccd6452710bffb5 AS static-assets

WORKDIR /app

COPY package.json package-lock.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund

COPY scripts ./scripts
COPY static ./static
COPY templates ./templates
RUN npm run build:static && npm run check:static

# Rust build stage: static musl binaries.
FROM rust:1-alpine AS builder

RUN apk add --no-cache musl-dev

WORKDIR /app/rust
COPY rust/Cargo.toml rust/Cargo.lock ./
# Cache dependencies separately from the sources.
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo fetch --locked && rm -rf src

COPY rust ./
RUN cargo build --release --locked --bin rcard --bin catalog --bin pricegaps && \
	cp target/release/rcard /app/main && \
	cp target/release/catalog /app/catalog && \
	cp target/release/pricegaps /app/pricegaps

WORKDIR /app
COPY templates ./templates
COPY migrations ./migrations

# Final stage
FROM alpine:3.25.0@sha256:69447917796609cfd4bc55d0e4989e311549510ca3c5ee4eb768e25dce5f78bc

# Install runtime dependencies: Chromium for headless catalog scraping.
# Bump the date to rebuild this layer: a cached one keeps packages that have
# security fixes in the Alpine repository, and the image scan then fails.
ARG APK_REFRESH=2026-12-11
RUN echo "apk refresh ${APK_REFRESH}" && apk add --no-cache \
    libcrypto3 \
    libssl3 \
    chromium \
    nss \
    freetype \
    harfbuzz \
    ca-certificates \
    ttf-freefont \
    && apk upgrade --no-cache

RUN addgroup -S -g 10001 rcard \
    && adduser -S -D -H -u 10001 -G rcard rcard \
    && mkdir -p /app/data/cache /app/data/catalog-images /app/data/card-photos \
    && chown -R rcard:rcard /app

ENV HOME=/tmp

WORKDIR /app

# Copy binary from builder
COPY --chown=rcard:rcard --from=builder /app/main .
COPY --chown=rcard:rcard --from=builder /app/catalog .
COPY --chown=rcard:rcard --from=builder /app/pricegaps .
COPY --chown=rcard:rcard --from=builder /app/templates ./templates
COPY --chown=rcard:rcard --from=static-assets /app/dist/static ./static
COPY --chown=rcard:rcard --from=builder /app/migrations ./migrations

# Expose port
EXPOSE 18066

HEALTHCHECK --interval=30s --timeout=15s --start-period=90s --retries=3 \
  CMD ["sh", "-c", "wget -q --spider http://127.0.0.1:${APP_PORT:-18066}/health/ready"]

USER rcard

# Run the binary
CMD ["./main"]
