<div align="center">

<img src="src-tauri/icons/128x128.png" width="88" height="88" alt="" />

# Omni Library

**A personal library for offline reading and a self-hosted collection across devices.**

[![Build](https://github.com/xuanji86/omni-library/actions/workflows/build.yml/badge.svg?branch=main)](https://github.com/xuanji86/omni-library/actions/workflows/build.yml)
[![Latest release](https://img.shields.io/github/v/release/xuanji86/omni-library?label=Release&color=e5482d)](https://github.com/xuanji86/omni-library/releases/latest)
[![macOS · Windows · Linux](https://img.shields.io/badge/macOS_%C2%B7_Windows_%C2%B7_Linux-343941?style=flat)](#downloads)
[![Tauri 2](https://img.shields.io/badge/Tauri_2-253b44?style=flat&logo=tauri&logoColor=24c8db)](#development)
[![Rust](https://img.shields.io/badge/Rust-3b3330?style=flat&logo=rust&logoColor=ffffff)](#development)
[![React](https://img.shields.io/badge/React-213849?style=flat&logo=react&logoColor=61dafb)](#development)
[![Docker](https://img.shields.io/badge/Docker-195aa2?style=flat&logo=docker&logoColor=ffffff)](#self-hosting)

[简体中文](README.md) · English　 /　 [Downloads](#downloads)　 [Catalog guide](docs/catalog/README.en.md)　 [Self-hosting](#self-hosting)　 [Development](#development)

</div>

![The cover wall grouped by series, with filters for reading status, language and publication year](docs/library-en.jpg)

<p align="center"><sub>Omni Library 0.3.0　·　Web in dark mode　·　Fictional sample collection. New libraries start empty.</sub></p>

## Start with one book

Drop an EPUB or PDF into the library, confirm the title and language, then add it to your shelf. Keep originals, translations and revisions together under one work, each with its own cover and file. Drag a series in the sidebar to reorder the cover wall.

| Goal | Where to start |
| --- | --- |
| Pick up a book again | Open Reading and narrow the shelf by language, series or publication year |
| Organize a collection | Look up metadata and covers in batches, locking the fields you edited by hand |
| Keep multiple editions | Review duplicates, keep distinct languages and revisions, and recover files from Library Trash |
| Switch devices | Connect to the same server and refresh to see the latest favorites and reading status |

## New in 0.4

Choose a local library or a self-hosted server, then browse books, movies, shows, music, audiobooks, comics or subscription indexes. Collections retain their own favorites, progress and download settings.

- **Ordinary server libraries** support web browsing and editing. Back up your server data and upgrade the server, web assets and desktop client together. Existing server data opens as the first library.
- **Encrypted pairing on macOS** uses a separate encrypted volume and embedded Git. Pairing requires confirmation and includes hidden items and referenced originals. Restore the catalog first and choose files to download. Keep the password and independent copies of your files. The web app lists only the paired library name and status.
- **Video metadata on macOS** includes cast profiles, multiple sources and alternate covers. Automatic lookup can send recognized catalog codes to external providers. Uncheck the option before importing to opt out. Ordinary titles and cast names are queried on request. The in-app video component is optional.
- Upgrades retain production data from 0.3.3. The preview stays separate. No automatic merge or upload occurs. Hiding a regular collection only restricts access inside the app.

## Downloads

Download an installer directly below or open the [latest release](https://github.com/xuanji86/omni-library/releases/latest) for notes and all files.

| Platform | Architecture | Direct downloads |
| --- | --- | --- |
| macOS 14+ | Apple Silicon | [DMG](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-macOS-arm64.dmg) · [ZIP](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-macOS-arm64.zip) |
| macOS 14+ | Intel | [DMG](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-macOS-x64.dmg) · [ZIP](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-macOS-x64.zip) |
| Windows | x64 | [EXE](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Windows-x64.exe) · [MSI](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Windows-x64.msi) |
| Linux | x64 | [AppImage](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Linux-x64.AppImage) · [DEB](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Linux-x64.deb) · [RPM](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Linux-x64.rpm) |
| Web server | Linux x64 | [TAR.GZ](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Server-Linux-x64.tar.gz) |
| Docker | AMD64 · ARM64 | [Build from source](#self-hosting) |

[SHA-256 checksums](https://github.com/xuanji86/omni-library/releases/latest/download/SHA256SUMS) · [All releases](https://github.com/xuanji86/omni-library/releases)

The desktop app runs independently without Docker. Builds do not carry a distribution certificate or Apple notarization.

### Desktop updates

Starting with 0.3.3, the desktop app checks GitHub daily after opening a library. Offline startup does not depend on a successful check. Use Settings → Configuration to turn off automatic checks or check manually. This preference stays on the device.

The update prompt waits until editing and downloads finish. Choose Download and install to fetch the package, verify its signature and signed version, install it and restart. Earlier releases need one manual upgrade. Administrators update Web and Docker deployments separately.

### Create and import catalogs

[Read the guide](docs/catalog/README.en.md) · [Download the kit and sample](https://github.com/xuanji86/omni-library/releases/latest/download/Omni-Library-Catalog-Kit.zip)

- **Try the sample**　Extract the kit and open `sample.omnicatalog` from Manage Books → Catalog → Choose catalog. This switches the public catalog. Choose Revert catalog to undo.
- **Create your own**　Fill in `books.csv` and use the offline script. Covers, `md5` and `isbn` are optional. Books, sources and personal records are excluded.
- **Share a catalog**　Choose Export catalog. Locally created entries are not included.

### Choose a library

| | Local · Default | Server |
| --- | --- | --- |
| Access | Launch the desktop app | Use the server button beside the title or open a browser |
| Storage | Application data on this device | Your own server |
| Books | Open locally or reveal in the file manager | Upload to the server and download copies on demand |
| Best for | Offline use on one computer | One collection across multiple devices |

**The two libraries are independent.** Connecting does not upload local books, sources, reading history or Keychain entries. Changes made while connected go to the server. Network failures never redirect writes to the local library. Disconnect or restart the desktop app to return to local mode.

### Movie and TV catalogs

In a local library, open Movies, TV Shows or All Media and choose the film package action. Export one or more regular collections to an `.omnimedia` file. It contains metadata, season and episode numbers, artwork, tags and version hashes. It excludes video, subtitles, local paths, favorites, progress and hidden collections. Share only material you have permission to distribute.

Preview changes before importing. Each source collection gets its own catalog. Refreshes keep local edits unless you explicitly choose the incoming version. Missing items remain marked. Revert individual collections to the previous snapshot in the same dialog. An identical local file is linked by SHA-256. For paired transfers, use LAN sharing on the Mac to send a package to a specific device. Accept on the device, select a local library and review changes. Original videos can be saved separately while the Mac still shares them.

## Connect an iPhone or iPad to a Mac

On the same local network, enable LAN sharing on the Mac library picker. It starts off by default. Allow local network access on your mobile device and select the Mac from the home screen. Approve only when both six-digit codes match. Paired devices can browse and edit local libraries and download or stream managed and referenced media. Hidden libraries require separate unlocking. The private vault and encrypted paired libraries are excluded. You can revoke access on the Mac. Files already downloaded stay on the device.

With Tailscale running on both devices, My Devices tries the LAN first and falls back to Tailscale. Existing pairings keep their original credentials. Open My Devices once on the LAN after updating both apps or enter the Mac’s Tailscale address and port in the device menu. The Mac must be awake, sharing enabled and the port reachable. A new device can pair remotely using the address and the same six-digit confirmation. On iPhone and iPad, remote audiobooks are read a few minutes ahead, so short dropouts are not heard. After a longer one, playback stops at the last sound you heard and continues from there once the connection is back.

Each release includes an unsigned `Omni-Library-iOS-arm64-unsigned.ipa` for iPhone and iPad running iOS or iPadOS 18 or later. Verify it against `SHA256SUMS` and sign it before installing.

On an Apple silicon Mac with Xcode, Rust and Node.js, run `npm ci`, `rustup target add aarch64-apple-ios-sim aarch64-apple-ios` and `rustup component add llvm-tools`. Use `scripts/ios-sim.sh` for Simulator or `scripts/ios-build.sh ipa` to create an unsigned IPA in `target/`. For development signing, sign in to Xcode, set `OMNI_DEVELOPMENT_TEAM`, `OMNI_DEVICE_UDID` and a unique `OMNI_BUNDLE_ID` locally, then run `scripts/ios-build.sh iphoneos release`. Keep provisioning profiles, credentials and device identifiers out of Git.

## Self-hosting

Run these commands from the repository root. Compose creates a separate data volume and publishes the service on loopback only.

```sh
(umask 077; set -C; openssl rand -hex 32 > omni-token)
docker compose up -d --build
curl --fail http://127.0.0.1:8787/healthz
```

Open the [local server](http://127.0.0.1:8787) and enter the contents of `omni-token`. Use the same root URL and token in the desktop app. Reloading the browser or quitting the desktop process clears the session.

> [!IMPORTANT]
> **Single owner only.** Anyone with the token can edit and delete books, manage sources and use signed-in provider sessions. For remote access, put the server behind a trusted HTTPS reverse proxy. Keep the plain HTTP port private. Avoid simultaneous edits to the same record.

<details>
<summary><strong>Server settings, remote access and backup</strong></summary>

To run the Linux archive directly, unpack it and run this command from the directory containing `dist`.

```sh
OMNI_TOKEN_FILE=/secure/omni-token OMNI_DATA=./server-data ./omni-server
```

| Variable | Default or purpose |
| --- | --- |
| `OMNI_TOKEN_FILE` | Preferred over `OMNI_TOKEN`. Use 32–256 random printable ASCII characters without spaces |
| `OMNI_BIND` | Native default is `127.0.0.1:8787`. Compose publishes only to host loopback |
| `OMNI_DATA` | Native default is `server-data`, container uses `/data`. Start with a dedicated empty directory |
| `OMNI_WEB` | Native default is `dist`, container uses `/web` |

- **Permissions**　On Linux give UID 10001 read access to the secret if necessary. Recreate the container when rotating the token.
- **Proxy**　Forward Authorization and avoid logging headers or bodies. Allow up to 256 MiB for documents, 20 MiB for artwork and 2 GiB for catalog packages.
- **Backups**　Stop the service and back up the entire data volume. Keep the token separately. Public catalog exports include only catalog data and covers. The library does not encrypt files at rest.
- **Network**　No download sources are bundled. Metadata lookup, cover retrieval, provider accounts and downloads use the network on demand. Only import trusted packages and sources. Keychain integration is available in local mode on macOS only.

</details>

## CLI and MCP

Run `cargo install --locked --path crates/omni-cli` from the repository root. The `omni` binary uses the current user's desktop library. Create an isolated test library with `omni --home /path/to/empty-directory init`. Commands print JSON on success and report errors on stderr with a nonzero exit status.

```sh
omni help
omni help edit
omni spaces
omni shelves
omni search --query "lighthouse" --limit 10
omni detail --shelf main --id 900001
omni import --shelf main --path ./book.pdf --title "Islands" --language 英语
OMNI_TOKEN_FILE="$HOME/.config/omni/token" omni --server https://library.example.org --space primary shelves
codex mcp add omni-library -- "$(command -v omni)" mcp
```

Select a location with `--space` before the command. The default is `primary`. Use IDs from `shelves` and `search`. Use the returned `next` as the next `--offset` for paged results. Specify a language label when importing ebooks, plus `--title` for a new work or `--id` for an existing one. Importing into an existing work rejects metadata such as `--title`. Change it with `omni edit`, adding `--language` for a translated title. Use `--replace` with an edition's `sha256` from `omni detail` to swap in a newer file. The old edition moves to library trash after the import, and repeating the command finishes an interrupted swap. Local media imports reference the original by default. Use `--copy true` for managed copies. Remote imports upload a copy. Use HTTPS except on loopback. Authentication uses `OMNI_TOKEN_FILE` or `OMNI_TOKEN`.

On Mac, open **Local settings → MCP** to control MCP access for the current user. It defaults to on for existing setups. Turning it off blocks new tool requests from both new and connected clients, including custom homes and self-hosted servers. In-flight operations finish. CLI commands and Codex registration are unchanged. Update older `omni` binaries and reconnect once for the switch to take effect.

MCP uses stdio. Set the program to the absolute path of `omni` and the arguments to `["mcp"]`, `["--read-only", "mcp"]`, or `["--server", "https://library.example.org", "mcp"]`. Configure remote credentials in the client's environment. Tool names use underscores in place of hyphens. File import, manual book creation and initialization are CLI only. Hidden and encrypted libraries are excluded. Destructive tools require the exact target ID in `confirm`. Configure human approval in the client. Removing media records retains original files. Ebook editions move to library trash. Desktop and web windows show external changes when they regain focus, unless a dialog is open. Avoid simultaneous edits in older desktop versions.

## Development

Both clients use the same React interface and Rust core. Desktop offline mode uses Tauri IPC. Remote mode and the browser share the Axum HTTP API.

| Module | Responsibility |
| --- | --- |
| [src](src) | React interface, connection modes and file pickers |
| [src-tauri](src-tauri) | Native windows, system integration and desktop HTTP client |
| [omni-core](crates/omni-core) | SQLite, catalogs, editions, covers, downloads and personal records |
| [omni-server](crates/omni-server) | Bearer authentication, file transfers and web assets |

Install Node.js 24, Rust 1.92 and the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/).

```sh
npm ci
npm run tauri -- dev
```

<details>
<summary><strong>Build, test and release checks</strong></summary>

```sh
npx playwright install chromium
bash scripts/check.sh
bash scripts/build.sh
npm run build
cargo build --locked --release -p omni-server
```

The [workflow](.github/workflows/build.yml) runs on main pushes, version tags, pull requests and manual dispatch. Main and version tag pushes publish multi-architecture images to a private GHCR package. A tag matching the app version (such as `v0.4.0`) automatically publishes the installers, Web archive and SHA-256 checksums once all checks and builds pass.

Only the tag release job uses signing secrets. Set `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` in Actions Secrets and retain an offline backup. Clients embed the public key. Replacing it prevents previous clients from verifying future packages. Each release includes a `latest.json` manifest with per-platform URLs and signatures.

Before committing, run `node scripts/check-release.mjs` and review `git diff --cached`. Use only synthetic fixtures and verified demo screenshots. Never commit personal catalogs, records, source lists, tokens or screenshots of real libraries.

</details>
