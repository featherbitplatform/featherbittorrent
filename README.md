<img src="website/static/img/icon.png" alt="featherbittorrent icon" width="96" align="right">

# featherbittorrent

[![Rust coverage](https://img.shields.io/endpoint?url=https%3A%2F%2Ffeatherbitplatform.github.io%2Ffeatherbittorrent%2Fcoverage%2Fbadge.json)](https://featherbitplatform.github.io/featherbittorrent/coverage/html/) [![Web coverage](https://img.shields.io/endpoint?url=https%3A%2F%2Ffeatherbitplatform.github.io%2Ffeatherbittorrent%2Fcoverage%2Fweb%2Fbadge.json)](https://featherbitplatform.github.io/featherbittorrent/coverage/web/)

A BitTorrent client for the terminal, the browser and the desktop, built on
[fbt-lib](https://github.com/featherbitplatform/fbt-lib), a from-scratch pure-Rust BitTorrent library.
It keeps the shape people know from uTorrent, Deluge and qBittorrent (a torrent list with a detail
pane, a daemon and a thin client) and aims to be snappier and lighter: keypresses that feel instant,
redraws that stay smooth with hundreds of torrents, and a server small enough for a Raspberry Pi 2B.

**Documentation:** <https://featherbitplatform.github.io/featherbittorrent/>

![The terminal client connected to a server: the torrent list with progress, speeds, peers and state, and the files of the selected torrent below](docs/images/terminal-client.png)

![The web UI: the torrent list with state filters on the left and the files of the selected torrent below](docs/images/web-ui.png)

*The films in this sample library are Blender open movies, released by the Blender Foundation under Creative Commons licences that let anyone download and share them (see [Blender Studio's films](https://studio.blender.org/films/)). The other entries are Linux installation images, which are free to share as well.*

## Three ways to run it

| | What it is | Guide |
| --- | --- | --- |
| **Terminal** | `featherbittorrent` is a whole client in one binary: the engine runs in the same process, or it connects to a server. | [Terminal client](docs/terminal.md) |
| **Server and web UI** | `featherbittorrent serve` runs headless with an HTTP API, controlled by the terminal client or, in the full build, by a browser. | [Server](docs/server.md), [Web UI](docs/web-ui.md) |
| **Desktop app** | `featherbittorrent-desktop` is the web UI in its own window, with an engine of its own, a tray, `magnet:` links and `.torrent` files. | [Desktop app](docs/desktop.md) |

A typical setup is a Raspberry Pi at home running the server and saving to a NAS, controlled from a
laptop over the LAN or through a reverse proxy.

## Features

- Magnet links and `.torrent` files, DHT, peer exchange, local peer discovery, uTP, encryption, and
  BitTorrent v2 and hybrid torrents.
- A live torrent list with a detail pane: files and their priorities, peers, trackers, pieces.
- Playing a video while it downloads: in mpv or VLC from the terminal, or in the built-in player of
  the web UI and the desktop app, with audio and subtitle choices.
- Settings in every client: download folders, speed limits with a scheduled alternative pair, seeding
  limits, the listening port and port forwarding, an HTTP or SOCKS5 proxy, a network interface to
  bind to, and an IP blocklist.
- Sign-in for the server: users and passwords, Ed25519 device keys, or a gateway in front.
- Packages for Linux (`.deb`, `.rpm`, `.tar.gz`, x86-64 and aarch64), macOS and Windows. No package
  installs or starts a service.

## Install

Downloads are on the [releases page](https://github.com/featherbitplatform/featherbittorrent/releases),
each file beside its own `.sha256`. [Install](docs/install.md) says which file is for your system and
how to check it. Every release ships three programs:

- `featherbittorrent`: the full build, the terminal client and the server with the web UI.
- `featherbittorrent-headless`: the same without the web UI.
- `featherbittorrent-desktop`: the desktop app.

## Quick start

```
featherbittorrent            # the terminal client; press a to add a torrent, ? for the keys
featherbittorrent serve      # the server; the first run asks a few questions
```

Nothing has to be set up first: the first run writes its own `config.yaml` and saves to your
Downloads folder. With the full build, the web UI answers on the address the server prints. On a
network you do not own, put the [featherbit gateway](https://github.com/featherbitplatform/gateway) or
another reverse proxy in front of it ([Reverse proxy](docs/reverse-proxy.md)).

## Guides

| Guide | What is in it |
| --- | --- |
| [Install](docs/install.md) | Which file to download, how to check it, where its files go |
| [Terminal client](docs/terminal.md) | Keys, Settings, the config file, running on a scratch library |
| [Desktop app](docs/desktop.md) | The desktop package and everything you can turn on in it |
| [Web UI](docs/web-ui.md) | The browser UI, its sign-in and its off switch |
| [Server](docs/server.md) | `serve`, its settings and its logins |
| [Reverse proxy](docs/reverse-proxy.md) | TLS, throttling and further authentication in front of the server |
| [Streaming](docs/streaming.md) | Playing a file in mpv or VLC while it downloads |
| [Autostart](docs/autostart.md) | Running `serve` at boot, all of it opt-in |

What changed in each release is in the [changelog](CHANGELOG.md).

## Build from source

A stable Rust toolchain is enough (`rust-toolchain.toml` picks it up with rustup); the full build and
the desktop app also need Node 22 for the front end.

```
# The headless build:
cargo build -p featherbittorrent

# The full build, which serves the web UI. Build the front end first: the web-ui feature embeds
# web/dist and the build refuses to start without it.
npm --prefix web ci && npm --prefix web run build
cargo build -p featherbittorrent --features web-ui

# The desktop app (Linux needs extra libraries first, see below):
cargo run -p featherbittorrent-desktop
```

On Debian and Ubuntu (22.04 or newer) the desktop app builds against these:

```
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libayatana-appindicator3-dev librsvg2-dev
```

`featherbittorrent --version` says `(full)` or `(headless)`. To try a build without touching your own
library, point it at scratch directories:

```
FBTT_CONFIG_DIR=/tmp/fbtt-config FBTT_DATA_DIR=/tmp/fbtt-data cargo run -p featherbittorrent
```

## Contributing

Every change passes the same gates locally and in CI (clippy and tests on Linux, macOS and Windows):

```
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo deny check
bash dev/sast.sh
```

`dev/sast.sh` (`dev/sast.ps1` on Windows) runs the security scans (semgrep, cargo-deny, grype,
gitleaks) through Docker. Tests never contact the public internet. The design the project follows is
[docs/superpowers/specs/2026-11-14-featherbittorrent-design.md](docs/superpowers/specs/2026-11-14-featherbittorrent-design.md),
and a deployment you can run, with a gateway and an identity provider, is in
[docs/examples/gateway-oidc/](docs/examples/gateway-oidc/).

## License

Apache-2.0, see [LICENSE](LICENSE) and [NOTICE](NOTICE).
