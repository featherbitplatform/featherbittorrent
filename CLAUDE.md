# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

**featherbittorrent**: a BitTorrent client for the terminal, built on `fbt-lib` (`../fbt-lib`, released as `v0.15.2`). One binary, two roles: plain `featherbittorrent` runs a TUI that embeds the engine (or, from milestone 2, connects to one server), and `featherbittorrent serve` runs headless and is controlled over the network. Cargo workspace under `crates/`: `fbtt-core` (config, platform paths, the library lock, the client interface, the local backend over `fbt::Session`, the remote backend and its login methods), `fbtt-tui` (the model: keys in, actions out; plus ratatui rendering), `fbtt-server` (the HTTP server: fbt-api's routes plus this product's auth, device and fs routes, the Host guard when auth is off), `featherbittorrent` (the binary that wires terminal, runtime, backends, the wizard and the `user`/`device` admin commands together), and the two desktop crates: `fbtt-desktop-core` (the desktop app's paths, `desktop.yaml` settings, instance list, launch secret and the links and files handed to a running copy; no Tauri, so it is tested without a webview) and `featherbittorrent-desktop` (the Tauri 2 shell: window chrome, tray, closing and quitting, start at login, instances and the keychain, `magnet:` and `.torrent` handling, This computer's engine and Serve the web UI; its page is `web/dist`, embedded by `generate_context!`, so `web/dist` must be built before the crate compiles). The screen side of a backend comes apart through `Client::split`: the command sender and the two receivers become fields the runtime owns, because a method on the client borrows the whole client and one `select!` branch cannot hold that borrow while another sends on it.

Status: milestone 1, the local client, is complete (branch `feature/m1-local-client`). Milestone 2, the server role (`serve`), the remote backend, logins (users and passwords, Ed25519 device keys, gateway private key and gateway password), the folder picker, the devices screen, the wizard and hand-off, `docs/server.md` and `docs/reverse-proxy.md` with a runnable gateway-Authelia example under `docs/examples/gateway-oidc/`, a root `Dockerfile` and the release workflow, is complete and carried the first release (`v0.1.0`). Every release bumps the workspace version on its own `release/X.Y.Z` branch. Milestone 4, packages and autostart docs, shipped in `v0.2.0`: the hidden `generate-assets` subcommand (man pages and shell completions written from the same `Command` as `--help`), `.deb` and `.rpm` for x86_64 and aarch64 plus Linux, macOS and Windows archives that carry the same files, the service examples under `packaging/`, the smoke scripts that check every artifact in a clean container or runner before anything is published, `docs/install.md` and `docs/autostart.md`; no package installs or enables a service, and removal keeps the user's config. Milestone 3, also in `v0.2.0`: streaming to mpv or VLC with `s` (a local path or a loopback stream, server stream tokens from `POST /api/v1/stream-tokens`, the loopback gateway relay), the `player:` settings, and the featherbit mark drawn as an image in the header and on the help screen (`logo: auto | off`, kitty graphics, iTerm2 inline images, sixel) with the terminal probe; `docs/streaming.md` describes it. Web UI milestones 1, 2 (the media player) and 2b (file priorities, torrent actions, New folder, Settings with devices and shortcuts, the phone layout) shipped in `v0.3.0`. Milestone 1: a React app in `web/` built with Vite, embedded into `fbtt-server` behind the `web-ui` cargo feature (on `featherbittorrent` as `web-ui = ["fbtt-server/web-ui"]`), served on the API's own origin. Browser sign-in is a cookie session (`fbtt_session`, `SameSite=Strict`, a CSRF token `X-CSRF-Token` on every change); the live torrent table, the detail pane, and add, pause, resume and remove are in it, with `server.web_ui: false` and `FBTT_WEB_UI` as the off switch. Every release ships two builds: the full build (`--features web-ui`, which serves the web UI and needs `web/dist` built first) and the headless build (no feature, no front end, today's binary), and the two are named `featherbittorrent` and `featherbittorrent-headless` in the release artifacts and remove the other on install in the Linux packages (the `.deb` says so with `Conflicts` and `Replaces`, the `.rpm` with `Obsoletes`); `featherbittorrent --version` prints `(full)` or `(headless)` to say which. `docs/web-ui.md` covers the web UI, its sign-in, the off switch and where to serve it. Release `0.2.0` carried milestones 3 and 4, `0.2.1` is a fix release (fbt-lib `v0.11.0` and the milestone 3 leftovers), `0.2.2` makes the image logo work: the probe runs in raw mode and on Windows, and the mark keeps its alpha, `0.2.3` fixes the mark drawn over the text header and moves to fbt-lib `v0.11.1`, `0.3.0` is the first release with the web UI, `0.4.0` is the first release with the desktop app and the docs site, `0.4.1` is a fix release (Add over Settings, playback errors, Open in player, playing a file downloads it in order, download progress and cancel), `0.5.0` is the settings release (the proxy, and the Downloads, Speed with alternative limits, Seeding, Connection, Privacy with the blocklist, and Advanced sections in the terminal client, the web UI and the desktop app), and `0.5.1` is a fix release (the desktop player's `401` on every video that is not WebM, the stream headers a cross-origin page may read with fbt-lib `v0.15.0`, the settings follow-ups, and the terminal client's guide `docs/terminal.md` taken out of the README), `0.5.2` is a fix release (the player's fullscreen, the Remove torrent dialog's buttons on one line, the question before playing an unfinished file of a paused torrent, and a `Play` button on the torrent's own row with a chooser when it holds several videos), and `0.5.3` is a fix release (the terminal client's question before playing an unfinished file of a paused torrent, and the Raspberry Pi 2B named as a claim about lightness, not a reference host), and `0.5.4` is a fix release (the desktop app's new icon with the download sign on a white tile, the Seeding settings keeping another field's error line in the terminal client, and screenshots of the terminal client and the web UI in the README and the guides), and `0.5.5` changes nothing in the product (CI measures test coverage and the docs site publishes the reports and two badges), and `0.5.6` is a fix release (the desktop app's macOS menu bar icon drawn as a template image, in the menu bar's own colour), and `0.5.7` is a security release (`serde_json` 1.0.157 for RUSTSEC-2026-0649 and RUSTSEC-2026-0650), and `0.5.8` moves to fbt-lib `v0.15.2` (the same `serde_json` update in the engine's own lock file, no change to its code) and carries the web UI changes that came from using it on a TV (the Sign in card's padding, menus that measure the room they have, the fullscreen player hiding its title and controls when idle, and the player's controls walked with a remote's arrows), and `0.6.0` adds the opt-in update check (a question asked once on every surface, the Updates section of Settings, and a notice that links to the release page; nothing is downloaded or installed), and `0.6.1` is a fix release (the desktop app takes any folder of the computer as its download folder and names one it cannot use at the start, the folder list scrolls inside its own box, and `zbus` 5.19.1 for RUSTSEC-2026-0724), so the workspace version is `0.6.1`. The desktop app (plan `docs/superpowers/plans/2026-11-23-desktop-app.md`) shipped in `0.4.0`: it is its own package, `featherbittorrent-desktop`, beside the two CLI builds, with `docs/desktop.md` as its guide.

Binding design: `docs/superpowers/specs/2026-11-14-featherbittorrent-design.md`. Read it before any feature work; it records which decisions are the owner's and which are the builder's calls. The current plan is `docs/superpowers/plans/2026-11-19-milestone-3-streaming-and-logo.md`, and its Global Constraints are the rules below.

## Rules specific to this repo

- **Rust edition 2024, `rust-version = "1.99"`, stable.** No `unsafe` anywhere: `#![forbid(unsafe_code)]` at the top of every crate and the same lint at the workspace.
- **Dependencies** are declared once in `[workspace.dependencies]` and inherited with `dep.workspace = true`; crates never pin their own versions, and nothing is added outside that table. The engine comes from fbt-lib as `fbt = { git = "https://github.com/featherbitplatform/fbt-lib", tag = "v0.15.2", features = ["serde"] }`, pinned by tag (cargo-deny enforces the tag); `fbt-api` joins the table at that same tag when the server crate starts using it.
- **Tests never contact the public internet**, the public DHT, a real router or a real proxy: every test `Settings` sets `dht_enabled = false`, `enable_lsd = false`, `enable_upnp = false`, `enable_natpmp = false`, and `listen_addrs` on `127.0.0.1:0`.
- **Tests never need a real media player or an image-capable terminal.** The player a test starts is `fbtt-fake-player`: it appends the arguments it was given and the contents of the playlist it was handed to a log file, so "no secret on the player's command line" is a test rather than a manual check. No test runs mpv or VLC; no test reads a real tty.
- **Remote text is display-safe.** Torrent names, file paths, tracker messages, peer client names and error strings go through `fbt::display_safe(s, fbt::MAX_DISPLAY_CHARS)` before they are drawn.
- **The UI thread never awaits the network or the disk.** It redraws from the latest snapshot, only when the snapshot or the model changed, at most 30 frames per second.
- **Colours** come only from the Graphite tokens in `fbtt-tui`'s `theme.rs`: canvas `#0b0b0e`, selected row `#151518`, rules `#313135`, muted text `#919199`, body text `#b6b6bf`, strong text `#f5f5f7`, accent `#863bff`, accent light `#a584ff`, seeding `#2bbb71`, stalled `#f2a635`, connection `#59c5f5`, error `#ed4a49`.
- **Product copy** (UI strings, docs, README): no emoji and no em-dashes. Naming other torrent clients is allowed, since interop and migration are part of the domain.
- **No source file headers.** `LICENSE` and `NOTICE` at the root cover everything.
- **Remote input never panics, hangs or allocates without bound.** A server, a peer or a torrent file must not take the TUI or the server down.
- **The update check is opt-in and asks one fixed address.** `fbtt_core::update` asks GitHub's latest-release address only when `check_updates` is `true`, through the blocklist's fetcher (the set proxy and interface, nothing under `--offline`), and no build has a setting that changes the address. Tests never ask it: they pass their own answer or a loopback server.
- **Cross-platform.** Builds and tests pass on macOS, Linux and Windows.
- **Packages never install, enable or start a service** (the owner's rule): no maintainer scripts, nothing under `/lib/systemd`, `/usr/lib/systemd`, `/etc/systemd`, `/etc/init.d` or `/Library/Launch*`, and no service account created. The systemd, launchd and Task Scheduler examples live under `packaging/` and ship as documentation only: `/usr/share/doc/featherbittorrent/examples/` in the `.deb` and `.rpm`, `examples/` inside the archives. `check_no_service` in `dev/package-linux.sh` enforces it at build time and `dev/smoke-linux.sh` after an install, and a package owns nothing of the user's: `apt purge` and `dnf remove` leave the config and library where they are.
- **The desktop app's Linux floor is higher: glibc 2.35, built inside `ubuntu:22.04`.** Tauri 2 links WebKitGTK 4.1, GTK 3 and libsoup 3 from the distribution, and Ubuntu 22.04 is the oldest system that has them, so RHEL 9 and its rebuilds are out for the desktop app (the CLI keeps 2.34). `dev/check-linux-binary.sh --desktop` holds the binary to GLIBC_2.35 and to an allow list extended by the libraries it links (`libgtk-3`, `libgdk-3`, `libgdk_pixbuf-2.0`, `libgobject-2.0`, `libglib-2.0`, `libgio-2.0`, `libpango-1.0`, `libcairo`, `libcairo-gobject`, `libdbus-1`, `libwebkit2gtk-4.1`, `libjavascriptcoregtk-4.1`, `libsoup-3.0`); a new library goes into that list and into `bundle.linux` `deb.depends` and `rpm.depends` in `crates/featherbittorrent-desktop/tauri.conf.json` together. The tray's AppIndicator library is dlopened, not linked, so no package declares it. The same no-service rule holds for the desktop packages: no maintainer script, no scriptlet, and start at login is the app's own setting written at runtime, never by a package.
- **Linux artifacts need glibc 2.34 or newer**, built inside `almalinux:9` (RHEL 9's glibc, the oldest supported target: Ubuntu 22.04 and RHEL 9 up to Debian 13 and Raspberry Pi OS 13), so one binary serves the `.deb`, the `.rpm` and the `.tar.gz`. `dev/check-linux-binary.sh` refuses a binary that needs a glibc symbol newer than that floor or any `NEEDED` library outside `libc.so.6`, `libm.so.6`, `libgcc_s.so.1`, `libpthread.so.0`, `libdl.so.2`, `librt.so.1`, `ld-linux-x86-64.so.2` and `ld-linux-aarch64.so.1`; a new library goes into that allow list and into `[package.metadata.deb] depends` together.

## Conventions

- **Gitflow:** `main` holds tagged releases (`vX.Y.Z`) only; `develop` is the integration branch; work on `feature/<name>` off `develop` (milestone 1 works on `feature/m1-local-client`); `release/X.Y.Z` and `hotfix/<name>` as in the other featherbit repos.
- **Conventional Commits** with the crate as scope (`feat(core): ...`, `feat(tui): ...`, `ci: ...`, `chore: ...`).
- **No attribution of any kind:** no `Co-Authored-By` trailer, no `Claude-Session` line or session link in commits, no "Generated with" footer or session link in PR bodies.
- **Semantic versioning.** The workspace version is bumped on the `release/X.Y.Z` branch; the annotated `vX.Y.Z` tag on `main` triggers the release workflow.
- **Changelog:** `CHANGELOG.md` at the root (Keep a Changelog); user-visible changes go under `## [Unreleased]`, each ending in its PR link.
- **Docs website:** Docusaurus in `website/`, deployed to `https://featherbitplatform.github.io/featherbittorrent/` by `.github/workflows/docs.yml` (builds on pull requests, deploys from `main` only), same pattern as `../terminal/website`. It reads the user guides in `docs/` in place (`docs/intro.md` is the landing page); `docs/superpowers/` and `docs/examples/` are left out. README.md and this file link to `docs/*.md`, so never move or copy a guide into `website/`. A link from a guide to anything outside `docs/` (`packaging/`, `crates/`, an example folder) must be an absolute `https://github.com/featherbitplatform/featherbittorrent/blob/develop/...` (or `/tree/develop/...`) URL so it works on GitHub and on the site; broken links and anchors fail the build. The Changelog page is generated: `website/scripts/changelog.mjs` copies `CHANGELOG.md` to `website/src/pages/changelog.md` (git-ignored) before `npm start` and `npm run build`; never edit the copy. `website/audit-ci.jsonc` gates its npm dependencies in `security.yml`, and releases attach a docs SBOM (`featherbittorrent-docs-<version>.cdx.json`).
- **CI gates:** `cargo fmt --all --check` (Linux), `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `cargo test --workspace --all-features` on Linux, macOS and Windows, `cargo doc` with warnings denied, cargo-deny, plus the security scans in `.github/workflows/security.yml` (semgrep, grype, gitleaks over the full history; also weekly on `main`). Their configs live at the repo root (`deny.toml`, `.semgrepignore`, `.gitleaks.toml`, `.grype.yaml`); every ignore carries a one-line reason. `--all-features` is what makes `fbtt-core`'s `local` test target run at all: it requires that crate's `test-support` feature, and a filtered-out test is a test nobody noticed. PRs merge only when every gate is green.

## Commands

Run `source "$HOME/.cargo/env"` first if cargo is not on PATH.

```
# The web UI (the full build's front end, in web/). Node 22. The full build embeds web/dist, so the
# full build below needs `npm --prefix web ci && npm --prefix web run build` run first: its build.rs
# refuses to compile the server crate without the built page in it.
npm --prefix web ci
npm --prefix web run build
npm --prefix web test

# The two builds. Headless is a plain build and is today's binary; full turns on the web-ui feature,
# which embeds web/dist and serves the web UI. Both print which they are: `--version` ends with
# (headless) or (full). The smoke checks the version exactly, so a full build smoked as headless (or
# the other way around) fails rather than shipping.
cargo build -p featherbittorrent                          # headless
cargo build -p featherbittorrent --features web-ui        # full

# The client: no subcommand runs the local TUI (it needs a real terminal; a second
# instance on a locked library prints one line and exits 3 without touching the tty)
cargo run -p featherbittorrent

# The same library with no screen: logs to stderr, one line per event, and the first
# line is exactly `listening on <addr>`. Ctrl-C or SIGTERM stops it. A config.yaml with
# a `server:` section means no wizard questions; without one it asks five (docs/server.md).
cargo run -p featherbittorrent -- serve

# Logins and devices in a server's config.yaml. A running server reads them when it
# starts, so restart it for a change to take effect. `device add` takes an
# `ssh-ed25519` public key line or a file holding one (stdin with no argument).
cargo run -p featherbittorrent -- user set alice
cargo run -p featherbittorrent -- user list
cargo run -p featherbittorrent -- user remove alice
cargo run -p featherbittorrent -- device add 'studio laptop' ~/.ssh/id_ed25519.pub
cargo run -p featherbittorrent -- device list
cargo run -p featherbittorrent -- device remove 'studio laptop'

# serve's two debug-build-only flags, hidden from help and compiled out of release
# builds: --stop-file PATH stops as soon as that file exists, and --offline keeps every
# socket on loopback with DHT, LSD, UPnP and NAT-PMP off. Tests and scripts use them.
cargo run -p featherbittorrent -- serve --offline

# The stand-in media player the play tests start instead of a real one: fbtt-fake-player --log FILE
# [--hold-ms N] [media...] appends one JSON line to FILE with every argument it was given and the
# contents of the playlist it was handed, then exits. No window, no codec, nothing over the network;
# it needs fbtt-core's test-support feature, and release archives build -p featherbittorrent only, so
# it is never shipped. Run it with no --log and it prints its usage line and exits 2.
cargo run -p fbtt-core --features test-support --bin fbtt-fake-player

# Release version helper (its test is `bash dev/test-release-version.sh`): it prints the
# workspace version and refuses a tag that does not match it; --notes prints that
# version's CHANGELOG.md section, which is what the release workflow publishes as notes.
bash dev/release-version.sh
bash dev/release-version.sh --notes

# The man pages and shell completions the packages install, written from the same Command as --help:
# <dir>/man holds one page per command, <dir>/completions the bash, zsh, fish and PowerShell files. The
# subcommand is hidden from --help and present in every build, because the packaging scripts make these
# by running the release binary itself.
cargo run -p featherbittorrent -- generate-assets /tmp/fbtt-assets

# Packaging checks that build nothing and ask nothing about the platform, so they run on any OS (the
# release workflow's verify job runs the first): dev/check-linux-binary.sh against objdump fixtures, the
# deb/rpm version mapping and package-linux.sh's argument refusals, then the service examples.
bash dev/test-packaging.sh
bash dev/test-service-examples.sh

# The release-safe CLI smoke: --version, --help, serve --help, serve --offline refused with exit 2 (that
# is what proves the artifact is a release build), then user set and user list against a scratch HOME.
# Build the binary first; the last argument names the build the binary is, and it is required, so a full
# build smoked as headless (or the other way around) fails:
#   bash dev/smoke-cli.sh target/release/featherbittorrent "$(bash dev/release-version.sh)" "$(mktemp -d)" headless
#   bash dev/smoke-cli.sh target/release/featherbittorrent "$(bash dev/release-version.sh)" "$(mktemp -d)" full
# Windows twin: ./dev/smoke-cli.ps1 -Binary <exe> -Version <v> -Scratch <dir> -Variant <full|headless>
cargo build --release -p featherbittorrent
bash dev/smoke-cli.sh target/release/featherbittorrent "$(bash dev/release-version.sh)" "$(mktemp -d)" headless

# The Linux packages (.deb, .rpm and .tar.gz, each beside its own .sha256), built on the glibc 2.34 floor.
# On Apple silicon this makes the aarch64 (Raspberry Pi) artifacts; the separate target dir keeps them
# apart from the macOS build. Needs Docker.
docker run --rm -v "$PWD:/src" -w /src -e CARGO_TARGET_DIR=/src/target/linux-docker almalinux:9 bash -c '
  dnf install -y -q gcc make git tar gzip binutils rpm cpio findutils &&
  curl --proto =https -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal &&
  . "$HOME/.cargo/env" &&
  cargo install --locked cargo-deb@3.8.0 cargo-generate-rpm@0.21.1 &&
  bash dev/package-linux.sh "$(bash dev/release-version.sh)" "$(uname -m)"'

# Then smoke each artifact in a clean container, as root: it checks the .sha256, installs with no
# recommends or weak deps, proves nothing was installed, enabled or started, removes the package and
# asserts the config it wrote survived. dev/smoke-linux.sh refuses to run outside a container or CI.
docker run --rm -v "$PWD:/src" -w /src debian:12 bash dev/smoke-linux.sh deb target/dist <version>
docker run --rm -v "$PWD:/src" -w /src fedora:41 bash dev/smoke-linux.sh rpm target/dist <version>
docker run --rm -v "$PWD:/src" -w /src ubuntu:22.04 bash dev/smoke-linux.sh tar.gz target/dist <version>

# The universal macOS archive, its .sha256 and the smoke on a fresh extraction (macOS only: lipo,
# codesign and plutil are Apple's own tools). Windows twin: ./dev/package-windows.ps1 -Version <v>
# -Target x86_64-pc-windows-msvc
bash dev/package-macos.sh "$(bash dev/release-version.sh)"

# The desktop app (crates/featherbittorrent-desktop, Tauri 2). It is a workspace member, so every
# cargo step above and below builds it, and on Linux that needs the webview libraries: apt install
# libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libayatana-appindicator3-dev librsvg2-dev
# (macOS and Windows need nothing extra). It embeds web/dist, so build the front end first. Its logic
# is tested without a window: `cargo test -p fbtt-desktop-core -p featherbittorrent-desktop` runs
# This computer on a scratch library and needs no display.
npm --prefix web ci && npm --prefix web run build
cargo run -p featherbittorrent-desktop                    # opens the window on your own profile
cargo test -p fbtt-desktop-core -p featherbittorrent-desktop
cargo run -p featherbittorrent-desktop -- --version       # answered before any window exists

# A throwaway desktop profile: these two replace the desktop app's config and data directories, and
# the CLI's FBTT_CONFIG_DIR and FBTT_DATA_DIR are deliberately not read by it (four variables move
# both programs). Use them for every manual run so your own library and desktop.yaml stay untouched.
FBTT_DESKTOP_CONFIG_DIR=/tmp/fbtt-desktop-config FBTT_DESKTOP_DATA_DIR=/tmp/fbtt-desktop-data \
  cargo run -p featherbittorrent-desktop

# The desktop packages, each followed by its own smoke (the release workflow's desktop-* jobs run the
# same scripts). tauri-cli is pinned: `cargo install --locked tauri-cli@2.12.6`, and the macOS and Windows scripts
# refuse any other version. Output: target/dist/featherbittorrent-desktop-<version>-<os>-<arch>.<ext> and .sha256.
bash dev/package-desktop-macos.sh "$(bash dev/release-version.sh)"            # universal .dmg, macOS only
./dev/package-desktop-windows.ps1 -Version <v>                                # .msi, Windows only, x86-64
# Linux .deb, .rpm and .tar.gz, native per architecture, inside ubuntu:22.04 (the script's header has
# the full docker run line); needs Docker:
bash dev/package-desktop-linux.sh "$(bash dev/release-version.sh)" "$(uname -m)"
bash dev/smoke-desktop-linux.sh <deb|rpm|tar.gz> target/dist <version>        # in a clean container, as root
bash dev/smoke-desktop-macos.sh target/dist <version>
./dev/smoke-desktop-windows.ps1 target/dist <version>                         # as administrator, on a clean machine

# The desktop app's icons (icons/icon.icns, icon.ico and the PNGs) and the docs site's icon
# (website/static/img/icon.png), composed by dev/icon_master.py from the featherbit mark and the
# download sign in dev/assets/. macOS only (sips, iconutil), needs python3 with Pillow. icons/tray.png
# is the plain mark, which the tray shows in place of the application icon, and is not regenerated.
# icons/tray-template.png is the macOS menu bar icon (black with alpha, a template image macOS colours
# itself), written by dev/tray_template.py from the same mark.
bash dev/make-desktop-icons.sh [mark.png]

# Full gate, as CI runs it (fmt is Linux-only in CI; deny runs as cargo-deny-action)
cargo fmt --all
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo deny check

# Test coverage, the two runs CI measures: the Rust mode needs
# `cargo install cargo-llvm-cov --locked` and `rustup component add llvm-tools-preview`
# (and the front end built first, because --all-features embeds web/dist); the web mode
# needs `npm --prefix web ci`. CI runs both (.github/workflows/coverage.yml) and the docs
# site publishes the reports and the badge from main.
bash dev/coverage.sh target/coverage        # Rust: one suite run, an HTML report and a badge.json
bash dev/coverage.sh --web target/coverage  # Web: vitest coverage into target/coverage/web/

# The docs site (website/, Node 22): dev server, and the production build that fails on broken links.
cd website && npm ci && npm start
cd website && npm run build

# Local security scans via Docker (semgrep, deny, grype, gitleaks); one tool:
# bash dev/sast.sh semgrep. Windows twin: ./dev/sast.ps1
bash dev/sast.sh

# Scratch config and data directories (added with the config code in Task 2). They win over the
# platform's config and data dirs, and they are what services and containers use as well: the systemd
# system unit and the LaunchDaemon variant keep a library under /var/lib/featherbittorrent with them,
# and the Dockerfile's documented run line passes them with -e (FBTT_CONFIG_DIR=/data/config and
# FBTT_DATA_DIR=/data/library); the image itself sets no ENV for either.
FBTT_CONFIG_DIR=/tmp/fbtt-config FBTT_DATA_DIR=/tmp/fbtt-data cargo run -p featherbittorrent
```

## What CI cannot check on the desktop app

Tests cover the logic (settings, instances, close and tray decisions, handoff, serving) and the packages
are smoked as files, but nothing here drives a real window, tray or file association. These need a person
on the real system, by eye, before a release (the plan's last step is a pass on the built `.app`):

- Window chrome: the macOS window buttons sitting on the title bar, the drawn controls on Windows and
  Linux, dragging, double-click to maximize, edge resize and Windows snap on an undecorated window, and
  `Use the system title bar` on Linux.
- The tray: GNOME with and without the AppIndicator extension (without it the app must offer no tray and
  closing must quit), KDE, the macOS menu bar and the Windows notification area; Show, the instance line,
  Quit, and on macOS the Dock icon leaving when the window is closed to the tray and coming back with the
  window.
- Start at login on each system (the LaunchAgent, the Run key, the autostart file) and that a
  `--background` start shows no window; on macOS, the Dock icon on a login start (hidden until the window
  opens, then in the Dock and the window in front).
- File associations: a `magnet:` link from Firefox and from Chrome on each system, with the app closed
  and open, and a `.torrent` double-clicked; on Linux through the `.deb` and `.rpm` launchers and through
  the `.tar.gz` plus its two `xdg-mime` commands. The Linux launcher is listed as `featherbittorrent` from
  every format.
- MSE playback of a video in WebView2, WKWebView and WebKitGTK.
- Download from the player (a file the webview cannot play): the save dialog opens, the file is written where
  chosen, and the window stays on the app.
- The Download button of the Updates section opening the release page in the system browser on each
  system.
- Saved passwords in the macOS keychain, the Windows credential manager and a Linux Secret Service, and the
  `This system has no keychain` line where there is none.
- Serving the web UI to a phone on the same network.
