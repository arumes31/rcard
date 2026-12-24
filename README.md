<p align="center">
  <img src="assets/readme/hero.svg?v=3" width="100%" alt="Rcard: scan a trading card, match the exact printing from a local catalog of 30 games, and track what it is worth.">
</p>

<p align="center">
  <a href="https://github.com/arumes31/rcard/actions/workflows/pipeline.yml"><img src="https://github.com/arumes31/rcard/actions/workflows/pipeline.yml/badge.svg?branch=main" alt="CI/CD Pipeline"></a>
  <img src="https://img.shields.io/badge/Rust-2024-B7410E?logo=rust&logoColor=white" alt="Rust 2024 edition">
  <img src="https://img.shields.io/badge/PostgreSQL-18-4169E1?logo=postgresql&logoColor=white" alt="PostgreSQL 18">
  <img src="https://img.shields.io/badge/HTMX-2-3366CC?logo=htmx&logoColor=white" alt="HTMX 2">
  <img src="https://img.shields.io/badge/license-MIT-593997" alt="MIT License">
</p>

# Rcard

**Rcard** is a self-hosted vault for trading card collectors. Point your phone at a
card, and the server identifies the exact printing from a local catalog, prices it in
EUR and USD, and files it in your collection. It runs as one Rust container next to
PostgreSQL.

<p align="center">
  <img src="assets/readme/scan-flow.svg" width="100%" alt="How a scan works: the phone crops and uploads the card, Claude Vision reads title, set and number, the catalog matches the exact printing with a perceptual-hash tie-break, and the vault attaches EUR and USD market prices.">
</p>

**Contents:** [Key features](#-key-features) · [Technology stack](#-technology-stack) ·
[Architecture](#-project-architecture) · [Getting started](#-getting-started) ·
[Project structure](#-project-structure) · [Card catalog](#-card-catalog) ·
[Market prices](#-market-prices) · [Security](#-security) ·
[Development workflow](#-development-workflow) · [Coding standards](#-coding-standards) ·
[Testing](#-testing) · [Contributing](#-contributing) · [License](#-license)

## ✨ Key features

| | |
| :--- | :--- |
| 📷 **Scanner** | Full-screen mobile camera HUD. The cropped card goes to the server, where the Claude detector reads title, set, collector number and variant and matches them against the catalog. Uncatalogued cards get a synthetic record with market search links. |
| 📚 **Catalog** | A local, versioned catalog of 30 trading card games in up to eight languages, imported from free public sources without API keys. |
| 💶 **Prices** | Daily bulk prices from Scryfall, YGOPRODeck and TCGCSV, per-card TCGdex prices for Pokémon, hourly refresh for tracked cards, price history with 24h/7d change, and a per-account EUR/USD toggle. |
| 🗂️ **Collection** | Binders, a wantlist, a trade view, CSV export, your own scan photo per card, and an opt-in public vault page. |
| 📐 **Centering** | **Scan → Measure** compares a card's borders with PSA, BGS, CGC, SGC, TAG and ACE thresholds, entirely in the browser. See [the Measure guide](MEASURE.md). |
| 🎮 **Progress** | XP for cards, scans and trades, ranks from `Novice Collector` to `Vault Master`, and set completion tracking. |
| 🌗 **Display** | Light, Dark and System themes; English or German interface. Choices are saved in the browser. |

## 🧰 Technology stack

| Layer | Technology |
| :--- | :--- |
| Server | Rust (edition 2024): axum, tokio, sqlx; static musl binaries. Sessions, CSRF cookies and templates stay compatible with the retired Go server |
| Views | Server-rendered Go-`html/template`-compatible templates (`rust/src/gotmpl.rs`), HTMX 2.0 and Alpine 3.17, Tailwind CSS 4.3 |
| Client | Vanilla JavaScript, installable PWA with a service worker; every asset is served locally |
| Database | PostgreSQL 18, plain SQL migrations (golang-migrate compatible runner) |
| Recognition | Claude Vision on the server, perceptual hashes (a bit-exact goimagehash port) as the tie-break |
| Tooling | Node.js 26 for asset builds and JavaScript tests, chromiumoxide (headless Chromium) for browser tests, Docker and GitHub Actions |

## 🧱 Project architecture

<p align="center">
  <img src="assets/readme/architecture.svg" width="100%" alt="Architecture: the browser PWA talks to one Rust container. Requests pass security middleware, then handlers and services; background workers sync catalog, images and prices. The container stores data in PostgreSQL 18 and calls the Claude API and public catalog and price feeds.">
</p>

One process serves the UI and runs the background workers. A request passes the
global middleware (request log, security headers, proxy trust, rate limit), then CSRF
and authentication, then a handler that renders a template or an HTMX fragment.
Workers keep the catalog, the reference-image fingerprints and the market prices
current. Ownership is enforced in SQL: every query on a collector's row carries the
session's `user_id`.

## 🚀 Getting started

### Docker (recommended)

Copy [example.env](example.env) to `.env`, then fill in a unique `DB_PASSWORD`, a random
`SESSION_KEY` (`openssl rand -hex 32`) and your `CLAUDE_API_KEY`. Do not overwrite an
existing `.env`; compare it with the template when upgrading.

```sh
cp example.env .env
# Edit .env before starting. Use SECURE_COOKIES=false only for local HTTP testing.
docker compose up -d --build
```

PowerShell users can use `Copy-Item example.env .env`.

* **App**: `http://localhost:18066`
* **Database**: PostgreSQL 18
* **Reference images**: `./data/catalog-images`

Keep `SECURE_COOKIES=true` for HTTPS deployments. A phone camera or the installed PWA
needs HTTPS when you reach the server over the LAN; plain `http://<server-IP>` is not a
secure camera origin. See [configuration and deployment](CONFIGURATION.md) for native
setup, proxy settings, model choices, persistence, upgrades, and troubleshooting.

To run the published image instead of a source build:

```sh
docker compose -f docker-compose.ghcr.yml pull
docker compose -f docker-compose.ghcr.yml up -d
```

Choose a published tag or digest with `RCARD_IMAGE`. A PR does not publish `latest`;
use a source build to test unmerged changes.

### Upgrading from Pokget

Rcard was called Pokget. The image is now `ghcr.io/arumes31/rcard` and the app
container is `rcard_app`; stop the old `pokget_app` container before starting it.
Stored data keeps its old names on purpose, so an upgrade needs no migration: the
database service, name and user stay `pokget_db`/`pokget_user`, sessions stay valid,
and browsers keep their saved language, theme and scanner settings.

### Claude Vision

Card recognition runs only on the server through the Claude detector. A deployment
without it rejects scans instead of guessing a card.

```env
CLAUDE_ENABLED=true
CLAUDE_API_KEY=your_anthropic_api_key
CLAUDE_MODEL=claude-sonnet-5-5
CLAUDE_PROMPT_CACHING=true
CLAUDE_TIMEOUT_SECONDS=30
```

`claude-opus-5-5` also works. The selected game and card language ground the prompt.
`SCAN_TIMEOUT_SECONDS` bounds a whole scan (detector queueing, local image analysis and
the detector call), `SCAN_MAX_CONCURRENT` sizes the detector slots, and each account
runs one scan at a time. Scans stay cancellable when the caller disconnects.

### Manual setup

Install Rust (stable, edition 2024) and Node.js 26. PostgreSQL must be
reachable; Chromium is needed for browser tests and headless scraping. Build the
bundled static assets with `npm ci --ignore-scripts` followed by `npm run build:static`.

Export the required `DB_HOST`, `DB_PORT`, `DB_USER`, `DB_PASSWORD`, `DB_NAME`, and
`SESSION_KEY` variables before `cargo run --release --manifest-path rust/Cargo.toml`. **The
native binary does not read `.env` automatically.** Adapt the template's Compose URLs to localhost and your
actual database port; see [the native configuration guide](CONFIGURATION.md#native-processes).
Logs use readable `key=value` text by default; use `LOG_FORMAT=json` for a
structured-log collector.

### Install on a phone

Install Rcard as an app to drop the browser bar:

* **iOS (Safari)**: **Share** → **Add to Home Screen** → **Add**, then launch it from the home screen.
* **Android (Chrome)**: **⋮** → **Install app** (or **Add to Home Screen**).

## 📁 Project structure

| Path | Responsibility |
| :--- | :--- |
| `rust/src/main.rs`, `routes.rs`, `server.rs` | The server: routes, middleware wiring, workers, health endpoints. |
| `rust/src/bin/` | Operator and verification tools: `catalog` (catalog sync), `pricegaps` (price coverage), `scan_matrix` (detection accuracy), `ui_scan` (end-to-end scan through the web UI). |
| `rust/src/auth.rs`, `session.rs`, `csrf.rs` | Middleware, hashing, rate limiting, sessions and CSRF. |
| `rust/src/handlers/` | HTMX-driven logic for dashboard, scan API and sharing. |
| `rust/src/scan/`, `service/`, `prices/` | Claude card detection, pHash tie-break, prices, LLM binder naming, mailer. |
| `rust/src/catalog/` | Versioned multi-TCG catalog, reference-image storage and fingerprints. |
| `rust/src/worker/`, `catalog_workers.rs` | Background catalog, image and price synchronization. |
| `rust/src/db.rs`, `migrate.rs`, `migrations/` | Connection handling and SQL migrations. |
| `rust/src/browser_tests/` | Rendered browser tests (headless Chromium). |
| `rust/harness`, `rust/app-cases` | HTTP regression replay recorded from the retired Go app. |
| `templates/`, `static/` | Views, JavaScript, CSS, fonts and the service worker. |
| `scripts/` | Asset build, JavaScript tests, container smoke test, review helper. |

## 📚 Card catalog

| Game | Source |
| :--- | :--- |
| Pokémon | [TCGdex](https://tcgdex.dev/) |
| Magic: The Gathering | [Scryfall bulk data](https://scryfall.com/docs/api/bulk-data) |
| One Piece | [Official card list](https://en.onepiece-cardgame.com/cardlist/) |
| Disney Lorcana | [LorcanaJSON](https://lorcanajson.org/) |
| Weiss Schwarz | [Official card search](https://en.ws-tcg.com/) |
| Yu-Gi-Oh! | [YGOPRODeck](https://ygoprodeck.com/api-guide/) |
| Star Wars: Unlimited | [SWU-DB](https://www.swu-db.com/) |
| Flesh and Blood | [the-fab-cube](https://github.com/the-fab-cube/flesh-and-blood-cards) |
| Digimon | [DigimonCard.io](https://digimoncard.io/) |
| Grand Archive | [GATCG API](https://api.gatcg.com/) |
| Altered | [Altered TCG Card Database](https://github.com/PolluxTroy0/Altered-TCG-Card-Database) |
| Sorcery: Contested Realm | [Sorcery API](https://api.sorcerytcg.com/) |
| Dragon Ball Super (Masters, Fusion World) | [Official card lists](https://www.dbs-cardgame.com/) |
| Union Arena | [Official card list](https://www.unionarena-tcg.com/na/cardlist/) |
| Gundam Card Game | [Official card list](https://www.gundam-gcg.com/en/cards/) |
| Battle Spirits Saga | [Official card list](https://battlespirits-saga.com/cards/) |
| World of Warcraft TCG | [TCG Browser](https://wow.tcgbrowser.com/) |
| Final Fantasy TCG | [Official card browser](https://fftcg.square-enix-games.com/) |
| Shadowverse: Evolve | [Official card list](https://en.shadowverse-evolve.com/) |
| Godzilla Card Game | [Official card list](https://en.godzilla-cardgame.com/) |
| UniVersus | [UVS Ultra](https://uvsultra.online/) |
| Cardfight!! Vanguard | [Official card list](https://en.cf-vanguard.com/) |
| hololive OCG | [Official card list](https://hololive-official-cardgame.com/) |
| Duel Masters | [duel-masters-json](https://github.com/Latepate64/duel-masters-json) |
| Cookie Run: Braverse, Force of Will, WIXOSS, Alpha Clash, Riftbound | [TCGCSV](https://tcgcsv.com/) |

`CATALOG_LANGUAGE` accepts a comma-separated list and defaults to
`en,de,ja,fr,zh-cn,zh-tw,ko,es`: English, German, Japanese, French, both Chinese
scripts, Korean and Spanish. Existing installations with `CATALOG_LANGUAGE=en` in their
deployment environment must update that value and recreate the application
container. The next catalog sync imports the selected languages. The catalog CLI
accepts the same list through `--lang`. TCGdex imports all selected languages in
one source snapshot, preserving separate card and printing identities. LorcanaJSON
imports the supported subset (English, German, French, Italian); other sources
retain their upstream language coverage. A missing language never silently changes
the scanner selection; the prepared image remains available to retry after sync.
Pokémon TCG Pocket sets are not imported: they are digital-only and would compete
with physical printings of the same name.

The application syncs on its own schedule. Operators can also run:

```bash
docker exec rcard_app ./catalog sync --game all --mode full
docker exec rcard_app ./catalog status
docker exec rcard_app ./catalog verify
docker exec rcard_app ./catalog images
```

The first full import can take substantial time and disk space because it downloads large catalogs and reference images. Public sources can change or be temporarily unavailable, and no free public source can guarantee every language, promotional printing, or future physical variant. Sync history and verification commands make such gaps visible.

<details>
<summary><b>Sync semantics</b></summary>

Imports retain source provenance and sync history. A successful full snapshot deactivates records no longer present; failed, incremental, and unchanged runs never remove active records. A run that skipped a set, page or language after an upstream error is partial and deactivates nothing, and so is a "complete" snapshot with less than half of the previous complete record count (after confirming a genuine shrink of that size, set `catalog_source_state.last_record_count` to 0 for the source and run a full sync). The application attempts a full sync per source when the last full attempt is older than seven days. The application worker and the catalog CLI share a per-source lease (renewed while a run is active, released on completion, failure or shutdown); a source that is already syncing elsewhere is skipped, not failed. Reference images are downloaded through an exact hostname allowlist, content-addressed by SHA-256, and indexed with perceptual hashes for the original and small rotations.

Scryfall bulk data is downloaded to a bounded temporary file before database
import, so database processing cannot exhaust the HTTP download timeout. The
temporary file is removed after success or failure.

</details>

<details>
<summary><b>Fingerprint throughput</b></summary>

Reference images are downloaded and hashed by four parallel processors by default
(`CATALOG_IMAGE_CONCURRENCY=4`, range 1–8). Database writes stay serialized.
`CATALOG_IMAGE_BATCH_SIZE=8` is a lease limit, **not** the number of active processors;
it is capped at twice concurrency to avoid a long queue of waiting leases.
The five-second poll interval applies only to idle/error cycles, not queued batches.
Lower concurrency to 1–2 if background work competes with scans for CPU or RAM;
larger images increase memory use per processor. Recreate the app container after
changing these environment settings. No fingerprint algorithm or matching threshold
changes are required, and existing fingerprints remain valid.

`Catalog image batch finished` reports ready/failed/uncommitted counts and elapsed,
lease-query, processing, and database-write timings. `process_total_ms` sums overlapping
jobs and can exceed wall time; `persist_total_ms` measures serialized writes.
The periodic `Catalog image fingerprints reloaded` event also includes its duration.
With `DEBUG=true`, image ID/source and current stage (`download`, `decode`, `hash`,
`store`) are logged, followed by per-stage timings. Processing `outcome=ready` means
the file and hashes are prepared; only the batch's `ready` count confirms database
publication. URLs and image contents are omitted. During imports the queue grows,
so short-window ETA is an estimate, not a stable completion promise.

</details>

## 💶 Market prices

| Source | Games | Currencies |
| :--- | :--- | :--- |
| Scryfall | Magic (incl. foil and etched) | USD, EUR |
| TCGdex | Pokémon, per card (hourly backfill, not a bulk export) | Cardmarket EUR, TCGplayer USD |
| YGOPRODeck | Yu-Gi-Oh! | USD, EUR |
| TCGCSV | the TCGplayer categories in `rust/src/prices/categories.rs` | USD |

EUR for TCGplayer-only cards comes from the daily ECB rate and is marked as estimated.
Altered and Duel Masters have no marketplace with public prices. Bulk exports (Scryfall,
YGOPRODeck, TCGCSV) run at
startup and every `PRICE_BULK_INTERVAL_HOURS` (default 24); tracked cards refresh every
`PRICE_SYNC_INTERVAL_MINUTES` (default 60). `docker exec rcard_app ./pricegaps` reports coverage per
game, language and rarity.

## 🔒 Security

* **Sessions**: Signed and encrypted HttpOnly/Secure session cookies. Logging out or changing the password revokes the account's sessions on every device.
* **Requests**: CSRF tokens plus a cross-origin check on every state-changing route; CSP, HSTS (over HTTPS), `X-Frame-Options`, `nosniff`, Referrer-Policy and Permissions-Policy on every response, including 404s.
* **Brute-force protection**: Token-bucket rate limiting per IP (IPv6 per /64), a failed-attempt lockout for login, password change and account deletion, and a cap on concurrent password hashing.
* **Accounts**: New passwords need at least 12 characters; email verification links expire after 24 hours and are stored hashed. Confirming the link asks for the account password; registering an unverified address again replaces its password, so only the inbox owner who knows the latest password can activate it. A failed login gives the same answer whether the password is wrong or the address is unverified.
* **Your data**: **Settings → Delete account** erases the account, collection, wantlist, audit entries and stored photos after a password check. Photos are set aside first and restored if the deletion fails. Turning the public vault off revokes its link; turning it on again creates a new one.
* **Private notes**: Card notes are never shown on public vault pages. They are stored unencrypted in PostgreSQL, so protect database access and backups.
* **Audit logging**: Sensitive actions (Login, Register, Add Card) are written to the `audit_logs` table with the account ID. Neither the application log nor new audit entries contain passwords, tokens or email addresses.
* **Uploads**: Scan photos are size- and dimension-checked before decoding, stored outside the web root under validated names, and served only to their owner.

Set `BASE_URL` to the public `https://` address so verification emails link to it, and
keep `SECURE_COOKIES=true` (the default) outside local HTTP testing. The Content
Security Policy still allows inline and evaluated scripts because the standard Alpine
build needs them, so template escaping is the XSS defence. See
[SECURITY.md](SECURITY.md) to report a vulnerability.

## 🔁 Development workflow

1. Work on the `test` branch; never commit to `main`.
2. Run the relevant suites locally (see [Testing](#-testing)), push, and open a pull request against `main`.
3. Wait for a green pipeline: Rust tests, browser tests, `cargo clippy`, `cargo audit`, JavaScript asset tests and the container smoke test.
4. Request a review with `node scripts/coderabbit-review.mjs --pr <number> --wait` and fix blocking findings before merging.
5. Merge with `gh pr merge <pr> --merge`. The `main` pipeline builds and publishes the image to GHCR; deploy that image and check `/health/ready`.

[AGENTS.md](AGENTS.md) has the full workflow, toolchain notes and the price-matching rules.

## 📏 Coding standards

* Rust code passes `cargo test` and `cargo clippy --all-targets -- -D warnings`; SQL always uses placeholders, and every query on a user-owned row binds `user_id`.
* Templates rely on `html/template` escaping: no `template.HTML`, no `x-html`, no user text inside Alpine expressions.
* Static assets are hosted locally and referenced with `?v={{ .BuildVersion }}`; a test fails otherwise.
* User-visible strings are translatable: `data-i18n` in templates and a German entry in `static/js/i18n.js`.
* Scanner styles live in `static/css/styles.css`; the HUD accent comes from `--tcg-accent`, one `[data-game]` palette per game.
* Buttons without visible text get a tooltip; buttons with text do not.

## 🧪 Testing

| Suite | Command |
| :--- | :--- |
| Rust unit tests | `cargo test --locked --manifest-path rust/Cargo.toml` |
| Lint | `cargo clippy --locked --all-targets --manifest-path rust/Cargo.toml -- -D warnings` |
| Dependency advisories | `cargo audit` (in `rust/`) |
| Browser (headless Chromium, `RCARD_CHROME_PATH` or `chromium` on `PATH`) | `cargo test --locked --manifest-path rust/Cargo.toml browser_tests:: -- --ignored --test-threads=1` |
| Live catalog providers (network) | `RCARD_CATALOG_SOURCE=tcgdex cargo test --locked --manifest-path rust/Cargo.toml default_providers_live -- --ignored` |
| HTTP regression replay (rust-anything) | see [rust/harness/README.md](rust/harness/README.md) |
| JavaScript, translations, asset build | `npm run build:static && npm run check:static && npm run test:static` |
| Production container | `docker build -t rcard:verification . && bash scripts/container-smoke.sh rcard:verification` |
| Price coverage gate | `./pricegaps -fail-under-usd 80 -fail-under-eur 80` (in the container) |

The container gate starts PostgreSQL on an isolated network, applies every migration,
checks the application health and runtime dependencies, then verifies a complete
dump/restore into a second database. Historical migrations that cannot be reversed
without data loss are listed in `migrations/irreversible.txt` rather than given unsafe
down scripts.

<details>
<summary><b>Scan diagnostics</b></summary>

On submission, server logs record `input=server_image` along with the unique `scan_id`. `Scan scope selected` logs the normalized game/language and eligible-card count. `Scan stage started` / `Scan stage finished` track the active stage (`detector_queue`, `claude_detection`), durations, and completion/timeout outcomes. `Scan request finished` records the HTTP status and total processing duration. Set `DEBUG=true` for detailed stage diagnostics; `LOG_FORMAT=json` enables structured log ingestion.

</details>

<details>
<summary><b>Binder-name suggestions (optional LLM)</b></summary>

Set these variables in `.env` to use an OpenAI-compatible gateway for binder-name
suggestions:

```env
LLM_BASE_URL=https://your-gateway.example/v1
LLM_MODEL=moonshotai/kimi-k3
LLM_API=your-api-key
LLM_MAX_TOKENS=1024
```

Card recognition does not use this model. Provider failures are retried up to three
total primary attempts, with five seconds between failed attempts. Canceling the
request cancels the completion and any pending retry. After three failures, an Ollama
instance configured with `OLLAMA_HOST` (not shipped in the Compose files) receives its
own bounded request budget; Ollama defaults to 128 output tokens. Keep the key in
`.env`, never in source or logs.

</details>

<details>
<summary><b>Scan accuracy</b></summary>

One captured image, end to end through the web UI:

```bash
RCARD_PASSWORD=<password> cargo run --release --manifest-path rust/Cargo.toml --bin ui_scan -- \
  --base-url http://localhost:18066 \
  --fixture <captured-card-image> \
  --expected-id <canonical-card-id> \
  --expected-name <exact-card-name>
```

`cargo run --release --manifest-path rust/Cargo.toml --bin scan_matrix -- -game pokemon -per 10 -seed <n> -json` samples
random catalog cards per language and runs them through the Claude detector
against the real catalog (it needs the server's `DB_*` and `CLAUDE_*`
environment). In JSON output, non-exact rows include the text the model read
in `rows[].extracted`; `-ids <id,id,…>` replays chosen cards after a fix and
fails when an ID is not in scope. When name and number tie across sets, a
printed total (`005/189`) selects the only set whose published official size
matches it.

</details>

<details>
<summary><b>Translations</b></summary>

Run `npm run test:translations` to check translation behavior and coverage. These checks also run in `npm run test:static` and CI. Mark interface text with `data-i18n` and accessibility text with `data-i18n-attrs="aria-label placeholder"`, then add German copy to `static/js/i18n.js`. Keep user content separate; use numbered placeholders for messages containing values. The coverage guard checks templates, authored JavaScript UI messages, and literal handler errors/notifications, and rejects missing translations or markers. Card names and personal content are not translated.

</details>

## 🤝 Contributing

Issues and pull requests are welcome. Follow the [development workflow](#-development-workflow),
add a test for new logic, keep new strings translatable, and update this README when
behaviour changes. Good starting points for the house style are
`rust/src/handlers/settings.rs` (handler with validation and ownership checks),
`rust/src/service/photos.rs` (small service with path validation) and
`scripts/scanner.test.cjs` (JavaScript spec). Report vulnerabilities privately as
described in [SECURITY.md](SECURITY.md).

## 📜 License

Distributed under the [MIT License](LICENSE). Created with 💜 by **arumes31**.
