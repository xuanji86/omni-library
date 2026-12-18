<div align="center">

<img src="src-tauri/icons/128x128.png" width="88" height="88" alt="" />

# Omni Library

**A personal library for offline reading and a self-hosted collection across devices.**

[![Build](https://github.com/xuanji86/omni-library/actions/workflows/build.yml/badge.svg?branch=main)](https://github.com/xuanji86/omni-library/actions/workflows/build.yml)

[简体中文](README.md) · English　 /　 [Downloads](#downloads)　 [Self-hosting](#self-hosting)　 [Development](#development)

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

## Downloads

Open a successful [GitHub Actions run](https://github.com/xuanji86/omni-library/actions/workflows/build.yml) and select your platform under **Artifacts**.

| Platform | Architecture | Distribution |
| --- | --- | --- |
| macOS 14+ | Apple Silicon · Intel | DMG and zipped app |
| Windows | x64 | EXE and MSI |
| Linux | x64 | AppImage, DEB and RPM |
| Web server | Linux x64 | Server binary and bundled frontend |
| Docker | AMD64 · ARM64 | [GHCR image](https://github.com/xuanji86/omni-library/pkgs/container/omni-library) |

The desktop app runs independently without Docker. Builds do not carry a distribution certificate or Apple notarization.

### Choose a library

| | Local · Default | Server |
| --- | --- | --- |
| Access | Launch the desktop app | Use the server button beside the title or open a browser |
| Storage | Application data on this device | Your own server |
| Books | Open locally or reveal in the file manager | Upload to the server and download copies on demand |
| Best for | Offline use on one computer | One collection across multiple devices |

**The two libraries are independent.** Connecting does not upload local books, sources, reading history or Keychain entries. Changes made while connected go to the server. Network failures never redirect writes to the local library. Disconnect or restart the desktop app to return to local mode.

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
- **Network**　No download sources are bundled. Metadata lookup, cover retrieval, provider accounts and downloads use the network on demand. Only import trusted packages and sources. Legacy private migration and Keychain integration are local desktop features.

</details>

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

The [workflow](.github/workflows/build.yml) runs on main pushes, version tags, pull requests and manual dispatch. Main and version tag pushes publish multi-architecture images. Version tags also create a draft release with checksums.

Before committing, run `node scripts/check-release.mjs` and review `git diff --cached`. Use only synthetic fixtures and verified demo screenshots. Never commit personal catalogs, records, source lists, tokens or screenshots of real libraries.

</details>
