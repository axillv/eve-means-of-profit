<p align="center"><img src="docs/logo.svg" width="320" alt="EVE Means of Profit"></p>

<p align="center">
  <a href="https://github.com/axillv/eve-means-of-profit/actions/workflows/checks.yml"><img src="https://github.com/axillv/eve-means-of-profit/actions/workflows/checks.yml/badge.svg?branch=main" alt="Checks"></a>
  <a href="https://github.com/axillv/eve-means-of-profit/releases/latest"><img src="https://badgen.net/github/release/axillv/eve-means-of-profit" alt="Latest release"></a>
  <a href="https://github.com/axillv/eve-means-of-profit/releases"><img src="https://badgen.net/github/assets-dl/axillv/eve-means-of-profit" alt="Downloads"></a>
  <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20macOS-lightgrey" alt="Platforms: Windows, Linux, macOS">
  <a href="LICENSE"><img src="https://img.shields.io/badge/licence-GPL--3.0--or--later-blue" alt="Licence: GPL-3.0-or-later"></a>
  <a href="https://discord.gg/YTbCbuYGR5"><img src="https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white" alt="Join the Discord"></a>
</p>

# EVE Means of Profit

A desktop app for EVE Online traders and industrialists, for Windows, Linux and macOS. It shows what to haul between two markets, what to restock, and what your characters own. Your data stays on your computer. There is no server behind the app.

It's an early release. It is opinionated today, and everything can change, UI included. [Tell me what you need](https://discord.gg/YTbCbuYGR5).

Need help or have feedback? [Join the Discord](https://discord.gg/YTbCbuYGR5).

## What it does

| Page | What it shows |
| --- | --- |
| Markets | What to buy in one place and sell in another, and what to restock. More below. |
| Orders | Your characters' market orders, each beside the best price in its own market, and what broker fees and sales tax cost you. |
| Contracts | Your characters' contracts: what they sell, buy, auction or ship, their state, and what is in them. More below. |
| Wallet | What you earned and spent by type, your trades and your wallet journal, for the characters you tick. |
| Stockpiles | Items you want to keep in stock, what you hold, and what is short. A target is an amount you type or follows what one of your hubs is short of. An item you build opens to its materials. Copy multibuy copies the shopping list for EVE's multibuy window. |
| Assets | Everything your characters own, where it sits and what it is worth. |
| Net worth | What your items, orders, contracts and wallets are worth, and how that changes over time. |
| Build | Plans for producing items: products and quantities, which parts are cheaper to build or buy, the buy list for EVE's multibuy window, and cost and profit. |
| Jobs | Your characters' industry jobs, when they end and what they cost. Link a job to a Build plan, and the plan stops asking for what that job makes. |
| Characters | Your EVE logins, and what the app reads from jEveAssets (jEve), if you use that tool. |
| Settings | Fees and skills, freight services, facilities, prices, display, updates and backups. |

### Markets

A hub is a route you trade on: the station you buy from, the station you sell at, and how you buy and sell. Press + Hub to make one. Each hub gets its own tab. To look at a route without saving it, use the Any pair tab. It has Explore only.

Press Update to read the prices, order books and sales for the route on screen.

- **Restock** lists the items on the hub's stock list: how many you have listed, how many sell a day, how many days that lasts, and how many to buy. The Margin chip, set for each hub, gives no quantity to items that earn less than that share of the sell price after fees and freight. When the marked way of selling has no price, the margin is tested on a listing just under the hub's cheapest sell order, else on the median of the region's daily prices over the last 30 days (5 or more days with trades). With neither, the item is bought as before and tagged No price. The Profit under the list is what the units to buy earn after fees and freight, counting only the units buyers take.
- **Explore** lists other items that sell at the destination, with the profit of each. Right-click an item and pick + Stock list to add it to Restock.

Both show two profits per unit (Restock's Buy orders list shows what a buy order saves instead): Sell now, into the buy orders already there, and List, with your own sell order. You can set a budget and a cargo size. Copy multibuy copies the list for EVE's multibuy window.

The 7d, 30d and 90d switch sets the days Sold/day covers. In Settings, Market data sets how long each region's daily sales are kept: 30 days to start with, up to 2 years.

Freight is set for each hub: a hauling service, your own rates, or Self if you fly it yourself, which costs 0 ISK. A new hub starts at Not counted, and its profit then leaves freight out.

### Contracts

EVE lists a contract for about 30 days. The app keeps every contract it has read, with its items, so the page reaches further back the longer you use the app. A contract that holds more than one kind of item opens to show them. EVE does not say what is inside a courier package.

Net worth counts your open contracts in two lines:

- Contracts: the asking price of what you sell, an auction's highest bid (or its starting bid), and the ISK you offer. EVE takes that ISK from your wallet when you make the contract. Items on a contract that asks for no ISK count at their own price.
- Contract collateral: the collateral of couriers you sent, which stands in for the goods, and the collateral you locked for couriers you carry.

Contracts offered to you count once you accept them. Contracts you made for your corporation do not count.

### Net worth

The chart shows the last update of each day. To take a wrong one off, right-click it and choose Remove point. It leaves the chart and the totals, and the day shows its update before that, if it has one. The point stays saved: Removed points, beside the filters, lists every one with a Bring back button.

## Install

Downloads are on the [releases page](https://github.com/axillv/eve-means-of-profit/releases). The first version is 0.1.0. If the page is empty, it is not out yet. In the file names below, `<version>` is the version number.

### Windows (64-bit)

1. Download `eve-means-of-profit-<version>-windows-x86_64.exe`.
2. Put it in a folder of your own, not in Program Files, so that it can update itself. There is no installer.
3. Run it. The file is not signed with a Microsoft certificate, so Windows may show "Windows protected your PC". Choose More info, then Run anyway.

### Linux (x86_64)

The app is built on Ubuntu 22.04. An older system may not run it. From version 0.2.0 there are two downloads, and both update themselves.

#### Plain program (recommended)

1. Download `eve-means-of-profit-<version>-linux-x86_64.tar.gz`.
2. Move it to a folder of your own, so that the app can update itself, and unpack it there: `tar -xzf eve-means-of-profit-<version>-linux-x86_64.tar.gz`.
3. Open the unpacked folder and run `./eve-means-of-profit`.

An update replaces the program inside that folder, so the folder keeps the version number you first downloaded.

#### AppImage (one file)

1. Download `eve-means-of-profit-<version>-linux-x86_64.AppImage`.
2. Put it in a folder of your own, so that it can update itself.
3. Make it executable with `chmod +x`, then run it.

AppImageLauncher 2.x cannot start this AppImage. If you have it, use the plain program.

### macOS (Apple Silicon only)

You need a Mac with an Apple chip (M1 or later) and macOS 11 or newer. It does not run on Intel Macs.

1. Download `eve-means-of-profit-<version>-macos-arm64.zip` and unzip it.
2. Open `EVE Means of Profit.app`. macOS refuses the first time, because the app is not registered with Apple.
3. Open System Settings, go to Privacy & Security, scroll down and press Open Anyway. On macOS 11 and 12, this is in System Preferences, under Security & Privacy, General.
4. Quit the app, move it to the Applications folder and open it from there. It cannot update itself from Downloads.

### Updates

At start, the app asks GitHub whether a newer version is out. You can turn this off in Settings. It downloads a new version only when you press Update to `<version>` in the What's new window, and checks the file's signature before using it.

## First start

The app first downloads EVE's public game data: item names, volumes, recipes and the map. Then it offers two choices:

- **Try without logging in** opens a page called Build, where you plan the production of one item. Build is in the list on the left. For trading, click Markets there.
- **Import from jEve** opens Characters, with the characters from your jEveAssets profile. Skip it if you don't use jEveAssets.

Markets works without a login for NPC stations. Your own orders, sales and skills need one, and so do player structures. Your assets need a login or a jEveAssets profile.

To log in, open Characters and press Add character. Choose the permissions, then press EVE's login button. You log in on EVE's own page in your browser. The app never sees your password.

## Permissions

The Add character window lists every permission the app can ask for. These are the ones it uses today:

| Permission | What it is for |
| --- | --- |
| assets | Your items, on Assets and wherever the app counts what you own. |
| structure names | The names of player structures. |
| character orders | Your market orders, on Orders, Markets, Stockpiles and Net worth. |
| character jobs | Your industry jobs, on Jobs, Build, Stockpiles and Net worth. |
| wallet | Your wallet journal and trades on Wallet, your balance on Net worth, and your sales and fees on Markets. |
| contracts | Your contracts, on Contracts and Net worth. |
| skills | Your sales tax, broker fee and invention skills. |
| standings | Your broker fee. |
| structure markets | The market of a player structure you use in a hub. |
| structure search | Finding a player structure by name when you set up a hub. |
| open windows | The Open next in game button on Markets, which opens an item's market window in EVE. |

The window ticks the groups Used now and Coming features for you. Used now cannot be unticked. It includes blueprints, which the app does not use yet. Structure markets and structure search are under Coming features, although Markets already uses them. Open windows is at the bottom, under Actions in game client, and starts unticked. Nothing uses the other permissions yet, so you can untick them. The Corporation group starts unticked, and you can leave it so.

To take access away, remove the character on Characters, or go to https://developers.eveonline.com/authorized-apps.

## Your data

The data folder is at:

- Windows: `%APPDATA%\eve-means-of-profit\data`
- Linux: `~/.local/share/eve-means-of-profit`
- macOS: `~/Library/Application Support/eve-means-of-profit`

Your own data is in `user.sqlite`. Settings > Data and logs has `Save backup`, `Copy path`, `Open folder` and `Change folder`. `Save backup` saves a copy of `user.sqlite`. `Change folder` moves the data to the folder you choose: the database, game data, icons, saved character data and logs. Only files the app made are moved; anything else stays where it is. The app restarts, moves the data and removes the old copy once it has opened the new folder. `Next to the app` picks a folder beside the program, for a portable copy. If you choose a folder that already holds app data, the app uses it and moves nothing. The download cache stays in the system cache folder.

If the chosen folder is missing, read-only or without `user.sqlite` at start, the app shows a message box and changes nothing. If it cannot open the data there, for example data made by a newer version, you can choose another folder. Only one copy of the app runs at a time.

The log is in the `logs` folder inside the data folder. The app keeps the last five starts, and the log holds no logins. Settings > Data and logs has `Open log folder`, which opens that folder, `Copy log`, which copies the log, and `Save log file`, which writes it to one file.

Your EVE logins are kept in your system's password store (the keychain). If there is none, the app says so and keeps them in a plain file, `esi/tokens.json`, in the data folder. Anyone who can read that file can read your characters' data.

The app talks to EVE's own servers, two player-run data sites (Fuzzwork for prices, EVE Ref for daily sales), and GitHub for updates.

## jEveAssets

The app can read an existing jEveAssets profile and never changes it. jEveAssets keeps its profiles in:

- Windows: `%USERPROFILE%\.jeveassets\profiles`
- Linux: `~/.jeveassets/profiles`
- macOS: `~/Library/Preferences/JEveAssets/profiles`

The app reads jEve's `#Default.db` profile at start for its characters and their assets. On Characters you can pick another profile. After a restart, the app uses that one once you open Characters. Corporation assets are left out.

On Wallet, Import jEve history adds jEve's wallet journal lines and market transactions, so Wallet reaches further back than the 30 days EVE keeps. Import wallet history on Characters does the same. On Net worth, Import jEve history adds jEve's net worth history points from its Tracker file. On Stockpiles, Import from jEve adds stockpiles from a jEve stockpile XML file and lists anything it could not hold.

## Licence

EVE Means of Profit is licensed under GPL-3.0-or-later: [LICENSE](LICENSE). You can use, share and change the code, and any version you pass on must stay under the same licence.

EVE Online® and Fenris Creations™ and all related logos and other elements are trademarks of Fenris Creations. ©2026 Fenris Creations. All rights reserved.

EVE Means of Profit is not made or endorsed by Fenris Creations.

## For developers

How the parts fit together, where data comes from and what is kept: [ARCHITECTURE.md](ARCHITECTURE.md).

### Build

```
cargo build --release
cargo test
```

### Contributing

Enable the git hooks once per clone:
```
git config core.hooksPath .githooks
```
Commits then run `cargo fmt --check` and `cargo clippy` with warnings denied, and pushes run `cargo test`.
