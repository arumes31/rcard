#!/bin/sh
# Replay the recorded cases (rust/app-cases) against the Rust build (run in the harness image).
set -e
export PGHOST=db PGUSER=harness PGPASSWORD=harness-only-password PGDATABASE=rcard_harness
rust-anything app replay /work --build /harness/run-rust.sh "$@"
