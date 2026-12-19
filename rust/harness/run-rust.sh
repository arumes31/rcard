#!/bin/sh
# Rust build under test (templates, static and migrations from the mounted repository).
# Started by `rust-anything app record/replay`, which passes the port in $PORT.
cd /work && APP_PORT="$PORT" DB_HOST=db DB_PORT=5432 DB_USER=harness DB_PASSWORD=harness-only-password \
  DB_NAME=rcard_harness DB_SSLMODE=disable SESSION_KEY=harness-session-key-harness-session-key-0001 \
  SECURE_COOKIES=false BASE_URL=http://127.0.0.1:$PORT CLAUDE_ENABLED=false CATALOG_ENABLED=false \
  CATALOG_IMAGES_ENABLED=false CATALOG_IMAGE_STORE=/tmp/ci PORTFOLIO_PHOTO_STORE=/tmp/cp \
  WORKER_FAILURE_PATH=/tmp/wf.jsonl LOG_FORMAT=text TZ=UTC \
  RATE_LIMIT=100000 BURST_LIMIT=100000 AUTH_RATE_LIMIT=100000 AUTH_BURST_LIMIT=100000 \
  SCAN_RATE_LIMIT=100000 SCAN_BURST_LIMIT=100000 exec /work/rust/target/x86_64-unknown-linux-musl/release/rcard
