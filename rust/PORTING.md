# Rust port ledger

The port is finished: production runs the Rust build and the Go app has been removed
from the repository. This file records how the switch was verified. The Go source paths
below are historical (they exist in git history before the removal PR).

## Deploy gate (passed before the Rust image replaced Go in production)

1. Every route and package below is `done` with its parity check green.
2. `rust-anything app replay` passes 100% against cases recorded from the Go app
   (clean `origin/main` build, synthetic data, throwaway Postgres).
3. The chromedp UI suite (`cmd/ui_scan_test`) passes against the Rust server (now
   ported to `rust/src/browser_tests`).
4. `pricegaps -fail-under-usd 80 -fail-under-eur 80` passes on a DB the Rust workers
   filled.
5. Image fingerprints: distance histogram of Rust vs stored hashes on a sample of
   catalog images, and identical `scan_matrix` outcomes.
6. Logs keep the slog text shape (`level=ERROR`, `status=5xx`) so the AGENTS.md deploy
   check is not vacuous.
7. Rollback: the last Go image tag is recorded before the switch.

## Compatibility constraints

- Schema: run on the existing schema; migrations read/write golang-migrate's
  `schema_migrations(version, dirty)`. Never point sqlx's migrator at production.
- Sessions: gorilla/securecookie format, key label `pokget:session:aes256` (done, golden
  cookies from Go both ways).
- Passwords: bcrypt hashes from Go must verify; cost 12.
- CSRF / client IP / rate limits: same field and header names as the unchanged JS;
  proxy-trust tests ported as tables.
- Templates: html/template escapes by context; review every `{{` inside `<script>`,
  `href`/`src`, `style`, `on*`.
- CSRF key label is `rcard:csrf:auth` (changed by the rename PR, live since 2026-12-18; keep it).
- DB pool: 40 open, 5 idle, 30 min lifetime, 5 min idle, readiness ping 10 s.

## Status

| Area | Go source | Status | Parity check |
| --- | --- | --- | --- |
| config | internal/config | done | env names/defaults |
| db pool | internal/db (Connect) | done | sslmode table |
| migrations | internal/db (ApplyMigrations) | done | pg_dump --schema-only + schema_migrations identical to golang-migrate, both directions |
| health, static, manifest, sw | cmd/rcard/health.go, static.go | done | route tests |
| session cookie | internal/auth (Store) | done | Go golden cookies, Go decodes Rust |
| models | internal/models | done | Go test tables |
| auth (passwords, rate limit, proxy IP, middleware) | internal/auth | done | Go test tables |
| templates + render | templates/, handlers.render | done | app replay |
| handlers | internal/handlers | done | app replay |
| middleware | internal/middleware | done | header tests |
| errors | internal/errors | done | JSON shape |
| services | internal/service | done | Go golden I/O |
| price matching | internal/worker/price_match.go | done | Go golden normaliser I/O |
| workers | internal/worker | done | Go test tables |
| catalog + sources | internal/catalog, internal/catalog/source | done | Go golden parser I/O per provider |
| scan pipeline, claude detector | internal/service, internal/claudedetect | done | hash histogram, scan_matrix |
| cmd/catalog, cmd/pricegaps | cmd/* | done | CLI output |
| cmd/ui_scan_test, cmd/scan_matrix (operator tools) | cmd/* | done | flag and result tests |
| chromedp UI tests | cmd/ui_scan_test/*_test.go | done | `rust/src/browser_tests`, real Chromium |
| live catalog provider check | internal/catalog/source/providers_live_test.go | done | `default_providers_live` (ignored) |

## Tools

- `rust-anything` 6.3.0 (crates.io, repo erkamyaman/rust-anything), run in Docker:
  `analyze` ranked 19 units; `app replay` replays the cases recorded from the Go app
  (the recording path left with the Go code).
- Tests: `docker run --rm -v <repo>:/src -w /src/rust rust:1-alpine cargo test`.

## Status (2026-12-19)

Production runs the Rust build (PR #439, #440, #441). Verified: 83/83 parity replay cases,
write-flow smoke identical to Go (`rust/harness/smoke.sh`), catalog rows identical to Go's
`cmd/catalog` for a live sync, pHash vs Go on 68 real images (PNG 0 bits, JPEG ≤ 2, lossy
WebP ≤ 4 on rotations), the TCGplayer scraper's live price equal to Go's, and the container
smoke gate. Cardmarket returns 403 to datacenter IPs for both Go and Rust.

## Go removal

The Go app (`cmd/`, `internal/`, `go.mod`, `go.sum`, `.golangci.yml`) was deleted once
its tests had Rust counterparts: the chromedp suite became `rust/src/browser_tests`
(ignored tests, run in CI with Chromium), the live provider check became
`default_providers_live`, and `ui_scan`/`scan_matrix` became Rust bins. The parity
harness keeps only the replay; `rust/app-cases` and the goldens in `rust/testdata`
stay as the regression suite. CI swapped the Go test, race, golangci-lint, gosec and
govulncheck jobs for `cargo clippy` and `cargo audit`.
