<p align="center">
  <picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.svg">
  <img src=".github/assets/banner-light.svg" alt="Rcard — Scan, price and organize your trading cards" width="100%">
</picture>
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

<details>
<summary>Contents</summary>

[Features](#-key-features) · [Getting started](#-getting-started) · [Reference](docs/reference.md) · [Contributing](#-contributing) · [License](#-license)

</details>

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

## 🚀 Getting started

### Docker Compose (local build)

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

### Docker Compose (published image)

[GHCR](https://github.com/arumes31/rcard/pkgs/container/rcard) publishes
`ghcr.io/arumes31/rcard:latest` for `linux/amd64`. A separate Compose file
uses that image and starts the same PostgreSQL service:

```sh
docker compose -f docker-compose.ghcr.yml pull
docker compose -f docker-compose.ghcr.yml up -d
```

To pin the image, edit the app's `image:` line in
[`docker-compose.ghcr.yml`](docker-compose.ghcr.yml) to the published digest
you want. That file currently uses a literal image reference, not
`RCARD_IMAGE`. Use the source-build path to test unmerged work or build for
a platform that has no published image.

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

<a name="-technology-stack"></a>
<a name="-project-architecture"></a>
<a name="-project-structure"></a>
<a name="-card-catalog"></a>
<a name="-market-prices"></a>
<a name="-security"></a>
<a name="-development-workflow"></a>
<a name="-coding-standards"></a>
<a name="-testing"></a>

## Documentation

- [Architecture, catalog, pricing, security and development](docs/reference.md)
- [Configuration and deployment](CONFIGURATION.md)
- [Card centering guide](MEASURE.md)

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
