#!/bin/sh
# Replay the recorded cases (rust/app-cases) against the Rust build (run in the harness image).
# The cases carry cookies minted at record time and the CSRF cookie lives 12 h, so the replay
# runs on a copy whose cookies harness_cookies re-signs with the current time.
set -e
export PGHOST=db PGUSER=harness PGPASSWORD=harness-only-password PGDATABASE=rcard_harness
work=$(mktemp -d)
mkdir -p "$work/rust"
cp -r /work/rust/app-cases "$work/rust/"
find "$work/rust/app-cases" -type f -name "*.toml" -exec \
  /work/rust/target/x86_64-unknown-linux-musl/release/harness_cookies \
  harness-session-key-harness-session-key-0001 {} +
status=0
rust-anything app replay "$work" --build /harness/run-rust.sh "$@" || status=$?
cp "$work/rust/app-cases/replay-report.md" /work/rust/app-cases/ 2>/dev/null || true
exit $status
