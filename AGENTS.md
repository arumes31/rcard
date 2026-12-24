# Agent guide

Rcard is a Rust web app (axum, tokio, sqlx in `rust/`) with server-rendered
Go-`html/template`-compatible views (`rust/src/gotmpl.rs` renders `templates/`),
vanilla JS assets in `static/`, and Alpine/HTMX on the client. CI runs
`cargo test`, `cargo clippy`, `cargo audit`, the headless-Chromium browser tests,
Node asset tests, container smoke tests and publishes the image to GHCR. The
production host pulls that image (`dr-dnode01`). The Go app it replaced is gone;
its recorded HTTP cases (`rust/app-cases`) stay as a regression replay
(`rust/harness`).

## Local toolchain

- Build and test Rust in Docker: `rust:1-alpine` with `apk add musl-dev`, e.g.
  `docker run --rm -v <repo>:/src -w /src/rust rust:1-alpine sh -c 'apk add -q musl-dev; cargo test --locked'`.
  Use a named volume for `/src/rust/target` and `/usr/local/cargo/registry` to keep builds incremental.
- Node tooling (`npm run build:static`, `npm run test:static`) is used for
  minification and the JavaScript specs; Docker `node:26-alpine` works too.
  On the Windows build machine a portable Node lives in `D:\BUILD\_nodetool`
  (`node.exe`, `npm.cmd`).
- Browser tests (`rust/src/browser_tests`) are `#[ignore]`d and need Chromium:
  `cargo test --locked browser_tests:: -- --ignored --test-threads=1` with `RCARD_CHROME_PATH` set
  (or `chromium` on `PATH`; in Docker `apk add chromium font-dejavu`).
- The live catalog provider check is ignored too:
  `RCARD_CATALOG_SOURCE=<source> cargo test --locked default_providers_live -- --ignored`
  (the weekly `Catalog Source Health` workflow runs it per source).
- `graphify hook install` pins the absolute interpreter path in `.git/hooks/*`.
  Re-run it on a new machine/venv, otherwise commits print
  "could not locate a Python with graphify installed".

## Pull request workflow

1. Work on `test`, run the relevant suites locally, then push and open a PR
   against `main`. `test` is deleted on merge — restore it afterwards
   (`git push origin test`).
2. Wait until CI is green (ignore `Strix (advisory)` and CodeRabbit for the
   merge gate, but see the next point).
3. **CodeRabbit review**: this repository gets no automatic CodeRabbit reviews
   (the OSS plan needs >= 10 stars). Request one explicitly with
   `node scripts/coderabbit-review.mjs --pr <number> --wait` while the hourly
   free quota is free (currently 3 reviews/hour). The script skips drafts,
   closed PRs, already reviewed heads, duplicate requests, and PRs whose newest
   CodeRabbit comment reports an exhausted quota; `--wait` blocks until
   CodeRabbit answered for the current head commit (exit 3 on timeout, 1 on
   requested changes). CodeRabbit refuses to review a closed PR, so the review
   must be requested **before** merging, and its blocking findings must be fixed
   before the merge.
4. Merge with `gh pr merge <pr> --merge`, then let the `main` pipeline build
   and publish the image before deploying it.
5. Verify the deploy: `/health/ready` returns 204, container is `healthy` with
   `0 restarts`, `docker logs` shows no `level=ERROR` and no `status=5xx`.

## Rollback

Production runs the Rust build since 2026-12-19 (compose file `/mnt/sdb1/rcard/docker-compose.yml`
on `dr-dnode01`; its service names still carry the old `pokget_` prefix). The last Go image is kept on
`dr-dnode01` as `ghcr.io/arumes31/rcard:go-rollback`, with the database dump taken
right before the switch at `/mnt/sdb1/rcard/backups/pre-rust-20261219.dump`.

- **Any image predating a migration refuses to start on it** (the migrator reports "no
  migration found for version N"). Before starting an older image, revert every migration
  the old image does not ship, newest first:
  1. `docker compose stop pokget_app` (compose service; the container is `rcard_app`), so
     nothing writes while the schema changes.
  2. For each newer version, newest first, run its down file and lower the version:
     `docker exec -i pokget_db sh -c 'psql -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
     < migrations/0000NN_*.down.sql`, then the same `psql` with
     `-c "UPDATE schema_migrations SET version = <NN-1>, dirty = false"`.
  3. Point compose at the old tag or digest and `docker compose up -d pokget_app`.
- **To Go:** same steps down to version 41 (the last Go migration), then use the
  `go-rollback` tag. Migrations added after the switch: `000042_card_cache_columns`
  (drops two generated columns, no data loss).
- **Restore the dump** only if data itself is damaged: it discards every write made
  since the switch.

Retire the Go image tag and the dump once the Rust build has run for a month without a
rollback (after 2027-01-19): `docker image rm ghcr.io/arumes31/rcard:go-rollback` and
delete the dump.

## Market prices

Price coverage is measured, not assumed: `pricegaps` (`./pricegaps` in the container, `cargo run --bin pricegaps --` in `rust/`) prints it per
game/language/rarity and `-fail-under-usd 80 -fail-under-eur 80` turns the report
into a gate (exit 2). `-sources` additionally probes every TCGCSV category.

Sources per game: Scryfall (Magic, USD+EUR incl. foil/etched), YGOPRODeck
(Yu-Gi-Oh), TCGdex (Pokémon per card, Cardmarket EUR + TCGplayer USD) and TCGCSV
(the TCGplayer categories listed in `rust/src/prices/categories.rs`). EUR for
TCGplayer-only rows is derived from the daily ECB rate and flagged with
`cards.price_eur_estimated`. `altered` and `duel_masters` have no marketplace with
public prices.

Matching rules in `rust/src/worker/matching.rs` (both sides run the same
normalizer, so never key raw strings):

- set code + collector number, normalized (leading zeros, set code inside the
  number, rarity suffix, print run, separators),
- set name + number for games whose set codes disagree,
- card name inside the set for products without a collector number (WoW, Sorcery),
- composite number alone for numbers that carry the set code (Weiss uses `NIK/`
  while the number says `NIK/S135-E063`),
- language-bound categories (`ja`, `ko`, `zh-cn`, `zh-tw` share the Japanese
  Pokémon set codes) run before the language-agnostic pass; the generic pass skips
  those languages.

Bulk rules: a source never wipes a currency it does not know, the fallback only
fills cards without a price, and an upsert batch retries after `40P01`/`40001`/
`55P03` because the price worker writes the same rows.

Refresh cadence (`rust/src/worker/mod.rs`, `sync.rs`): the bulk exports run at startup
and every `PRICE_BULK_INTERVAL_HOURS` (default 24 h), the tracked-card sync runs
every `PRICE_SYNC_INTERVAL_MINUTES` (default 60 min) with `PRICE_TRACKED_LIMIT`
cards per cycle split across the collectors that track cards, and the per-card
backfill runs with the price cycle. `cards.last_updated` means "the price changed
at"; `cards.price_checked_at` means "a source verified it at" — show the second one
to users, otherwise a stable price looks stale.

## Conventions

- Static assets referenced from templates carry `?v={{ .BuildVersion }}`;
  `repo_tests::templates_version_every_static_asset` fails otherwise.
- Static, updatable files must stay cache-safe; the service worker cache name
  embeds the build version and is registered as `/sw.js?v=<build>`.
- Scanner styles live in `static/css/styles.css`; the HUD accent is driven by
  `--tcg-accent` (one `[data-game]` palette per TCG).
- Keep user-visible strings translatable: `data-i18n` in templates, German
  entries in `static/js/i18n.js`; `npm run test:static` enforces coverage.
