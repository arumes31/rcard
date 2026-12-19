# Parity harness

Replays the recorded HTTP cases in `rust/app-cases` (bodies, headers, DB state after
each request, sent mail) against the Rust build with `rust-anything app replay`. The
cases were recorded from the retired Go app and now serve as a regression suite.
Everything runs in Docker on an internal network: no internet, synthetic data only.

1. Build the release binary for musl:
   `docker run --rm -v <repo>:/src -w /src/rust rust:1-alpine sh -c 'apk add -q musl-dev; cargo build --release --locked --target x86_64-unknown-linux-musl'`
2. Build the minified static files the cases were recorded with (the image serves them):
   `docker run --rm -v <repo>:/app -w /app node:26-alpine sh -c 'npm ci && npm run build:static'`
   (`dist/static`; restore `static/css/tailwind.css` afterwards, the build regenerates it)
3. `docker compose -p rcard-harness -f rust/harness/compose.yml up -d db`
4. `docker build -t rcard-harness rust/harness`
5. Replay: `docker run --rm --network rcard-harness_harness -v <repo>:/work rcard-harness /harness/replay.sh`

- Cookies: the cases carry cookies minted at record time and the CSRF cookie lives 12 h, so
  `replay.sh` replays a copy whose cookies `harness_cookies` (a crate binary) re-signs with
  the current time; the payloads, and therefore the recorded CSRF tokens, stay the same.
- `seed.sql`: the schema plus a test user, admin, binder, portfolio and wantlist
  (re-dump after a new migration).
- `creds.env`: harness-only bcrypt hash, session and CSRF cookies for the fixed
  harness `SESSION_KEY` (never production keys). They were minted once with the
  Go securecookie encoding, which `rust/src/securecookie.rs` reads unchanged.
- `smoke.sh`: an end-to-end write-flow smoke against a running app
  (`APP_IMAGE=rcard:local docker compose -p rcard-harness -f rust/harness/compose.yml up -d`).
- Rate limits are lifted for the replay because the token bucket makes answers timing
  dependent; the limiter is covered by unit tests instead.
