# Update check design

Date: 2026-12-13. Follows fbterm's update check (`terminal/crates/fbterm/src/update.rs`), adapted to a
program that also runs as a server.

## 1. What it does

featherbittorrent can ask GitHub once a day whether a newer release exists and say so on every surface.
It is off until a person switches it on, and every surface asks once. Nothing is downloaded or
installed: the notice links to the release page.

Decisions taken with the owner:

- The check runs in the process that owns the engine: `serve`, the TUI on a local library, and the
  server inside the desktop app. A surface on a remote server shows that server's answer and never
  contacts GitHub itself.
- One setting in `config.yaml`, shared by all surfaces of that engine.
- The notice is a dot on the Settings entry plus a row with a link. No release notes, no download.

## 2. The setting

`config.yaml`, top level:

```yaml
# Ask GitHub once a day for a newer featherbittorrent and say so in Settings (true or false).
# Nothing is downloaded or installed. Left out, each surface asks once.
check_updates: true
```

`check_updates: Option<bool>`. Absent means never answered and counts as off. It is written only when a
person answers or changes the switch.

## 3. The check (`fbtt-core::update`)

- URL: `https://api.github.com/repos/featherbitplatform/featherbittorrent/releases/latest`.
- Headers: `User-Agent: featherbittorrent/<version>` and `Accept: application/vnd.github+json`. Nothing
  else is sent: no identifier, no settings, no torrent data.
- It goes out through the blocklist's fetcher (`blocklist::fetch`), so it uses the proxy and the
  interface binding the person set, never the system proxy, and does nothing under `--offline`. The
  fetcher gains what this needs (request headers, a per-call size cap and deadline) without changing
  what the blocklist fetch does.
- Bounds: https only, 15 s for the whole request, at most 1 MiB of body, at most 5 redirects.
- Parsing: `tag_name` without a leading `v`, parsed as semver. A release marked `draft` or `prerelease`
  and a tag with a prerelease part are ignored. Build metadata is dropped on both sides. An update is
  offered only when the release is newer than the running version (`CARGO_PKG_VERSION`).
- Link: `html_url` is kept only when it is a plain path under
  `https://github.com/featherbitplatform/featherbittorrent/releases/` that is a release's own page:
  the releases directory's latest page, or one release's page (`tag/` plus exactly one segment).
  Anything else - a download's asset, `new`, the directory itself - becomes
  `https://github.com/featherbitplatform/featherbittorrent/releases/latest`.
- The version shown to a person goes through `fbt::display_safe`; in practice it is the parsed semver
  printed again, never the raw tag.
- Schedule: when the switch is on, check at once, then every 24 hours. Switching it on checks at once.
  Switching it off stops the schedule and forgets a known update. No last-check time is stored.
- A failed check is logged at info level and keeps what was already known. It never shows an error to
  the person and never retries sooner than the next interval.
- Tests never contact the internet: the check takes its fetch as a parameter, and tests pass fixed
  answers. The scheduler is tested with tokio's paused clock.

## 4. The API

`SettingsView` gains `updates`:

```json
"updates": {
  "check": null,            // null: never answered; true; false
  "version": "0.5.8",       // the running version
  "available": null         // or { "version": "0.6.0", "url": "https://github.com/.../releases/tag/v0.6.0" }
}
```

A server from before this section answers without `updates`. Every surface must then show no question
and no dot (the view's field is optional, not defaulted to "never answered"). The web UI's `Updates`
section is listed like its neighbours and says the server is too old; the terminal client does not
list it.

`PUT /api/v1/settings/updates` with `{ "check": true }` or `{ "check": false }`: same rules as the other
section routes (auth, CSRF for browsers, the 8 KiB body cap, validate, write `config.yaml`, apply,
answer with the whole view). The answer to switching on does not wait for the check: `available`
arrives with a later read.

`SettingsChange::Updates` carries the same change through the client interface, for the local backend
(TUI on its own library) and the remote backend (the PUT above).

## 5. The surfaces

Wording, shared (no emoji, no em-dashes):

- Question title: `Check for updates?`
- Question body: `featherbittorrent can ask GitHub once a day for a newer version and tell you in
  Settings when one is out. Nothing is downloaded or installed. You can change this later in Settings.`
  On a remote server the first sentence starts `This server can ask GitHub` in place of
  `featherbittorrent can ask GitHub`.
- Choices: `Not now` and `Check automatically`.
- Switch: `Check for updates automatically`, with the line `Asks GitHub once a day for a newer version;
  nothing is downloaded`.
- Notice: `Version X.Y.Z is available.` with a `Download` link or button that opens the release page.

### Web UI (browser and desktop app)

- After sign-in, when the settings answer has `updates.check: null`, a modal asks the question. It uses
  the same dialog hook as the desktop first-close question. `Check automatically` saves `true`; `Not
  now`, Escape and the close button save `false`. So it asks once per server. Focus starts on `Not
  now`; the dialog works with a keyboard and a TV remote.
- Settings gains a section `Updates` in the group that holds the server's sections, last in that group:
  the switch (saved at once on change, like a toggle, no Save button), the running version, and the
  notice row when an update is known.
- The Settings button in the header shows a dot while `updates.available` is set. The dot has an
  accessible name (`Update available`).
- The link opens in a new tab with `rel="noopener noreferrer"`; in the desktop app it opens the system
  browser through the bridge the app already uses for outside links.

### TUI

- When the settings load with `check: null`, a modal asks the question: left/right or Tab moves between
  the two choices, Enter confirms, Esc answers `Not now`.
- The settings screen gains an `Updates` section with the switch, the running version and the notice
  with the release address printed as text (the TUI opens nothing).
- The header shows a short marker (`update`) while an update is known.

## 6. Privacy and safety

- Off by default; nothing contacts GitHub until a person says yes.
- What GitHub sees: the request's address (or the proxy's) and the user agent with the version.
- The check honours the proxy, the interface binding and `--offline`.
- The answer is remote input: bounded size and time, parsed strictly, the link checked against a fixed
  prefix, the version re-printed from the parsed value.

## 7. Docs and changelog

- `docs/web-ui.md`: an `Updates` part under Settings, with what is sent.
- `docs/terminal.md`: the question and the section.
- `docs/server.md`: the `check_updates` key.
- `CHANGELOG.md` under `## [Unreleased]`, `### Added`.

## 8. Not in this design

- Downloading or installing an update, or checking signatures.
- A per-version "skip this version".
- A check from the browser page itself.
