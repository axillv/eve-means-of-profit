# Architecture

How the app is put together: what each part does, where its data comes from, and what it keeps. Read this before the code. The README covers building and the git hooks.

## The shape

```
                 ┌────────────────────────── crates/app (egui) ──────────────────────────┐
                 │  pages: Today, What to build, Build, Stockpiles, Assets, Orders, …    │
                 │  one background worker thread does every download and file read       │
                 └──────┬──────────┬──────────┬──────────┬──────────┬──────────┬─────────┘
                        │          │          │          │          │          │
                      esi        market      sde       jeve       store       core
                (login, your  (Jita and   (game's    (jEveAssets (your own  (math: money,
                 characters)  Forge       static     profile,    data in    builds, fees,
                              prices)     data)      read-only)  SQLite)    profit, stock)
```

Every crate except `app` is plain Rust with no UI. `core` depends on nothing; the others depend on `core`, and `store` also on `market` and `sde`. `update` also depends on `sde` (for its downloader). Only `app` uses egui. A different front end would replace `crates/app` and keep the rest.

## The crates

| Crate | Package | What it does |
|---|---|---|
| `core` | `mop-core` | The calculations: money and rates as exact integers, build and invention costs, job time, fees, freight, make-or-buy, profit, buy lists, stock and stockpiles, reservations, net worth. No files, no network. |
| `esi` | `mop-esi` | EVE's single sign-on (login page, PKCE, tokens) and the character calls: assets, blueprints, industry jobs, skills, wallet, places. Long-lived login keys go to the system keychain (one entry for all characters on macOS, one per character on Windows and Linux), or a plain file when there is none. |
| `market` | `mop-market` | Prices. Order books and quotes from ESI, cached by ESI's own cache and rate-limit headers. A region's summary prices from Fuzzwork. Daily sales history per item from ESI, and per day for whole regions from EVE Ref. No clock inside: callers pass the time in. |
| `sde` | `mop-sde` | The game's static data (item names, volumes, recipes, invention, structures and rigs, the map), downloaded from EVE's developer site and imported into a local database. |
| `jeve` | `mop-jeve` | Reads a jEveAssets profile file: its characters, assets, blueprints and stockpiles. Read-only. The file also holds login tokens; the reader never selects them. |
| `store` | `mop-store` | Everything the user owns or set up: plans, facilities, freight routes, settings, stockpiles, reservations, blueprints, wallet journal and transactions, the change log, net worth history and price history. One SQLite file, one transaction per method. |
| `update` | `mop-update` | The app's own updates: asks GitHub for the newest release, downloads this system's program, checks its size and its minisign signature against the release key built into the app, replaces the program and keeps the old one, and decides at start whether a new version failed and must be rolled back. No UI. |
| `app` | `eve-means-of-profit` | The desktop program: pages, panels, layouts, the first-run setup, and the worker thread. |

## Where data comes from

| Source | What | Crate |
|---|---|---|
| ESI (CCP's API), after login | Your characters' assets, orders, jobs, blueprints, skills, wallet | `esi` |
| ESI, public | Order books and daily sales history of the regions you trade in | `market` |
| Fuzzwork (`market.fuzzwork.co.uk`) | Summary prices for every item in a region | `market` |
| EVE Ref (`data.everef.net`) | Daily sales of every item in the regions you trade in, one file a day | `market` |
| EVE developer site (static data export) | Items, recipes, map, structures | `sde` |
| jEveAssets on the same machine | An existing profile, so you don't start from nothing | `jeve` |
| GitHub (`api.github.com`) | Whether a newer version of the app is out, and its download, once at start (can be turned off in Settings) and when you click Check now | `update` |

The app talks to no other data source. There is no server of its own: your data stays on your machine.

## Where it lives on disk

In the system's data folder for `eve-means-of-profit` (on Linux `~/.local/share/eve-means-of-profit/`):

| File or folder | What |
|---|---|
| `user.sqlite` | The `store` database: your data. |
| `sde.sqlite` | The imported static data. It can always be downloaded again. |
| `order-books.json` | The markets of your open orders, as the Orders page last read them. It can always be read again. |
| `esi/` | Login data for your characters. |
| `images/` | Item icons and character portraits from `images.evetech.net`. |
| `layouts.txt` | Your saved page layouts. |
| `update/` | A downloaded new version while it is checked, the previous program and a copy of `user.sqlite` from just before the new version's first start, and a short note (`pending.txt`) about an update in progress. |

The layout of `user.sqlite` is numbered in steps. A file from an older step is upgraded in place after a backup, and a file from a newer step is refused untouched. Until the first release, a file made with an earlier version of step 1 is set aside and a fresh one is made.

## How a refresh flows

1. A page asks for something (a refresh button, the start of the app). The UI sends a job to the worker.
2. The worker thread runs jobs one at a time, in order. It does the network calls and file reads, so a slow download never freezes the window.
3. Each job sends its result back over a channel and asks the window to redraw.
4. Pages only read what the worker already loaded. No page fetches from EVE itself.

## What is kept, and for how long

One rule decides it: **keep for good what can never be fetched again; thin out what can be fetched again.**

Kept for good:
- **What you held.** For assets, orders and jobs, the store keeps each character's latest state and appends only what changed at each refresh: what appeared, what changed, what is gone, by EVE item id (`crates/store/src/changes.rs`). An unchanged refresh adds nothing.
- **Net worth over time.** Each record keeps the wallet, sell orders, buy escrow, and the items it counted. Prices are kept as one reading per item per day.
- **Your wallet journal and transactions.**

Thinned or refetched:
- **Market history** for the markets you chose: one reading a day, kept for as long as that market's retention setting says.
- **The static data** and the cached order books, which can always be downloaded again.

What ESI cannot tell us: when two stacks merge, EVE gives the result a new item id, so the change log sees one stack gone and a new one appear. Where an item came from (bought, built, looted) is not in the data, and the app does not guess.

## Number rules

- **Money is an `i64` count of ten-thousandths of ISK** (0.0001 ISK). Multiplication goes through `i128`, and rounding happens only for display. No floats for money.
- **Arithmetic is checked.** An out-of-range result is an error, never clamped to a limit.
- Times are passed in by the caller wherever possible, so the calculations can be tested without a clock.

## Tests

Each crate has its own tests (`crates/<name>/tests/` and unit tests next to the code). The UI is tested with `egui_kittest`, including snapshot images of panels. `cargo test` runs everything; the git hooks in the README run formatting, clippy and the tests on commit and push.
