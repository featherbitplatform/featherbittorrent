# Settings, Rounds 2 to 4 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. The implementer step runs through the `local-implementer` skill; Claude reviews every task.

**Goal:** The TUI, the web UI and the desktop app can set alternative speed limits with a schedule, seeding limits, the connection settings, the privacy settings (discovery switches, a blocklist, binding to a network interface) and the advanced disk settings; every save applies to the running engine and is written to `config.yaml`.

**Architecture:** Each new section follows round 1's path end to end: a top-level `config.yaml` struct in `fbtt-core` (`#[serde(default)]`, skipped when default), a field on `SettingsView`, a `SettingsChange` variant the local and remote backends answer, a `PUT /api/v1/settings/<section>` route in `fbtt-server` that validates, writes under the config lock, then applies and rolls back on failure, a web section component, and a TUI form. Engine settings are derived in `Config::settings_before_proxy()`, and the two existing overrides stay last in this order: config, then `--offline`, then the proxy rule. Behaviour that outlives a request (the speed schedule, the seeding action, the interface watcher, the blocklist loader) is a task in `fbtt-core` that the local backend and the server both spawn, as the downloads automation is.

**Tech Stack:** Rust 2024 (1.99), fbt / fbt-api v0.14.0, axum, ratatui; React 19, Vite, Tailwind 4, vitest in `web/`. New workspace dependencies, each named in its task: `jiff` (local wall-clock time), `if-addrs` (interface addresses), `flate2` (gzip blocklists).

**Spec:** `docs/superpowers/specs/2026-11-25-settings-and-proxy-design.md`, section 8, with sections 5, 6, 7 and 10 for the rules every section follows. Engine work: fbt-lib `docs/superpowers/plans/2026-11-29-runtime-settings-0.14.md`.

## Engine interface (fbt-lib v0.14.0)

Names from the fbt-lib plan. If the released tag differs, the controller corrects this block before dispatching the task that uses it.

```rust
SeedLimits::new(ratio: Option<f64>, time: Option<Duration>);      Session::set_seed_limits(&self, SeedLimits) -> Result<(), SessionError>
ConnectionSettings::new(max_peers_global, max_peers_per_torrent, encryption: EncryptionPolicy, pex_enabled: bool)
Session::set_connection_settings(&self, ConnectionSettings).await -> Result<(), SessionError>
NetworkSettings { .., listen_addrs: Vec<SocketAddr>, bind: Option<Vec<IpAddr>> }   // through the existing set_network_settings
//   bind None = any address; Some(addrs) = only from these, listen addresses must be among them; Some(vec![]) = no traffic at all
DiskSettings::new(cache_size: u64, allocation: AllocationMode /* Sparse | Full */, recheck_on_completion: bool)
Session::set_disk_settings(&self, DiskSettings).await -> Result<(), SessionError>
Settings::{seed_limits, set_seed_limits, connection, set_connection, disk, set_disk}   // the same values for Session::new
Event::SeedLimitReached { torrent }   // the engine has already paused the torrent and taken it out of the queue
```

## Global Constraints

- Everything in the repo's `CLAUDE.md` holds; dependencies only in `[workspace.dependencies]`; Conventional Commits with the crate as scope; no attribution trailers or session links.
- **Tests never contact the internet.** Test `Settings` keep DHT, LSD, UPnP, NAT-PMP off and listen on `127.0.0.1:0`. A blocklist URL in a test is a server on loopback inside the test.
- Remote text through `fbt::display_safe(s, fbt::MAX_DISPLAY_CHARS)`: torrent names in messages, blocklist error reasons, interface names.
- The UI thread never awaits the network or the disk.
- `config.yaml`: no existing key is renamed, removed or given a new default. A file without the new keys behaves exactly as today: every new default is read from `fbt::Settings::default()` or is "off". New keys only:
```yaml
alt_speed: { download_kib: 0, upload_kib: 0, active: false,
             schedule: { enabled: false, from: "08:00", to: "20:00", days: [mon, tue, wed, thu, fri, sat, sun] } }
seeding:    { ratio: null, minutes: null, action: pause }          # action: pause | remove
connection: { random_port: false, upnp: <engine default>, natpmp: <engine default>, max_connections: <engine default>,
              max_connections_per_torrent: <engine default>, encryption: preferred }   # forced | preferred | disabled
privacy:    { dht: <engine default>, pex: <engine default>, lsd: <engine default>, interface: null, blocklist: null }
advanced:   { recheck_on_completion: false, preallocate: false }
```
- Precedence, tested in Task 8: values from `config.yaml`, then `serve --offline` (discovery and port forwarding off), then the proxy rule of spec 3.3. A switch the user turned on never beats the two overrides.
- Older peers: every new `SettingsView` field is `#[serde(default)]`; every new web `ProductSettings` field is optional. A section whose data an old server does not send shows `This server is too old to change its settings here. Update it to change them.`
- Sections appear only when built (spec 6): each web and TUI task adds its section to the registry in the same commit that makes it work.
- Product copy: no emoji, no em-dashes. Exact strings:
  - sections `Seeding`, `Connection`, `Privacy`, `Advanced`; sub-headings inside Speed `Alternative limits`, `Schedule`;
  - Speed: `Alternative download limit KiB/s`, `Alternative upload limit KiB/s`, `Use alternative limits`, `Switch on a schedule`, `From`, `To`, `Days`, day names `Mon` `Tue` `Wed` `Thu` `Fri` `Sat` `Sun`; main-screen state `Alternative limits on`; refusals `Write the time as HH:MM, from 00:00 to 23:59.`, `Choose at least one day.`;
  - Seeding: `Stop seeding at ratio`, `Stop seeding after minutes`, `When a limit is reached`, `Pause the torrent`, `Remove the torrent, keep its files`; refusals `The ratio must be a number from 0 to 9999.`, `The seeding time must be from 1 to 525600 minutes.`; messages `Paused <name>: it reached the seeding limit.`, `Removed <name>: it reached the seeding limit. Its files were kept.`; help `Limits apply to queued torrents, not to ones you started by force.`;
  - Connection: `Listening port`, `Use a random port on each start`, `Port in use now: <N>`, `Forward the port with UPnP`, `Forward the port with NAT-PMP`, `Maximum connections`, `Maximum connections per torrent`, `Encryption`, `Preferred`, `Forced`, `Disabled`; refusals `The port must be a number from 1 to 65535.` (exists), `Maximum connections must be from 2 to 10000.`, `Connections per torrent must be from 1 to the maximum connections.`, `Can't listen on port <N>: <reason>`; note `While a proxy is set, incoming connections and port forwarding are off.`;
  - Privacy: `DHT`, `Peer exchange`, `Local peer discovery`, `Network interface`, `Any`, `Blocklist`, `File or web address`, `Update now`, `<N> ranges blocked`, `<N> lines skipped`, `Can't load the blocklist: <reason>`, `Waiting for <interface>: no traffic until it is back`; help `Traffic leaves only through this interface. Names are still looked up by the system.`; note `Off while a proxy is set` (beside a switch the proxy rule forces off); refusals `No such network interface on this machine.`, `Write a file path or an http or https address.`, `Choose a file inside the server's allowed folders.`;
  - Advanced: `Disk cache MiB`, `Check files again when a download completes`, `Reserve disk space for new torrents`, `Player program` and `Player arguments` (TUI only); refusal `The disk cache must be from 0 to 16384 MiB.`
- `CHANGELOG.md`: each task with a user-visible change adds its line under `## [Unreleased]`, ending `([#NN](https://github.com/featherbitplatform/featherbittorrent/pull/NN))`.
- Docs: `docs/server.md` (config keys), `docs/web-ui.md` (Settings subsections), `docs/desktop.md` (section list). The task that makes a section visible on the web documents it.

## Order

One lane, in this order. Tasks 1 to 3 need no engine change and run before fbt-lib v0.14.0 exists.

| Task | Round | Depends on |
|---|---|---|
| 1 Alternative limits and schedule: core, server, backends | 2 | none |
| 2 Alternative limits: web | 2 | 1 |
| 3 Alternative limits: TUI | 2 | 1 |
| 4 Move fbt and fbt-api to v0.14.0 | | the tag exists |
| 5 Seeding: core, server, backends | 2 | 4 |
| 6 Seeding: web and TUI, round 2 docs | 2 | 5 |
| 7 Connection: core, server, backends | 3 | 4 |
| 8 Privacy switches and interface binding: core, server, backends | 3 | 7 |
| 9 Blocklist: core, server, backends | 3 | 8 |
| 10 Connection and Privacy: web, round 3 docs | 3 | 9 |
| 11 Connection and Privacy: TUI | 3 | 9 |
| 12 Advanced: core, server, backends, TUI player | 4 | 4 |
| 13 Advanced: web and TUI, round 4 docs | 4 | 12 |

## Review Focus

1. **Saving the Speed section while alternative limits are on.** The engine then runs the alternative numbers, and round 1 reads the Speed values off the session. Expected: Speed shows and saves the normal limits, the engine keeps the alternative ones, and turning alternative off restores the saved normal ones. Test: Task 1 `saving_normal_limits_while_alternative_is_on_keeps_both`.
2. **A schedule window that crosses midnight, starts and ends at the same time, or meets a clock change.** Expected: `22:00` to `06:00` on Fri covers Fri 22:00 to Sat 06:00; equal times mean the whole day; an hour that does not exist or happens twice never panics and never flips twice a minute. Test: Task 1 `window_*` tests.
3. **The configured interface is missing at start, or goes away while running** (a VPN drops). Expected: no traffic at all until it is back, never the default route; the app starts and says so. Test: Task 8 `a_missing_interface_starts_with_no_traffic`, `an_interface_that_goes_away_stops_traffic`.
4. **A switch the user turned on against an override.** DHT on with a proxy, UPnP on with `--offline`. Expected: the override wins and the UI says why. Test: Task 8 `offline_and_the_proxy_still_turn_discovery_off`.
5. **A hostile or broken blocklist:** a gzip that expands without end, a 2 GB file, lines of garbage, no valid line at all, a URL that redirects to a loopback address. Expected: bounded memory and time, the previous list stays in force, one clear message. Test: Task 9 `blocklist_*` tests.
6. **The new listening port is taken.** Expected: the save is refused with the reason, `config.yaml` holds the old port again, the old port still listens. Test: Task 7 `a_port_in_use_is_refused_and_rolled_back`.

---

### Task 1: Alternative limits and schedule: core, server, backends

**Files:**
- Create: `crates/fbtt-core/src/alt_speed.rs`
- Modify: `crates/fbtt-core/src/config.rs`, `settings.rs`, `client.rs`, `local.rs`, `remote/commands.rs`, `remote/backend.rs`, `lib.rs`; `crates/fbtt-server/src/routes/mod.rs`, `routes/settings.rs`; `Cargo.toml` (`jiff` joins `[workspace.dependencies]` at the version already in `Cargo.lock`)
- Test: `crates/fbtt-core/src/alt_speed.rs` (unit), `crates/fbtt-core/tests/alt_speed.rs`, `crates/fbtt-server/tests/settings.rs`

**Interfaces:**
- Produces:
```rust
// config.rs
pub struct AltSpeedConfig { pub download_kib: u64, pub upload_kib: u64, pub active: bool, pub schedule: Schedule }
pub struct Schedule { pub enabled: bool, pub from: ClockTime, pub to: ClockTime, pub days: Vec<Day> }
pub struct ClockTime { pub hour: u8, pub minute: u8 }   // YAML and JSON: "HH:MM"
pub enum Day { Mon, Tue, Wed, Thu, Fri, Sat, Sun }      // lower case in YAML and JSON
impl Config { pub fn engine_limits(&self) -> fbt::RateLimit }   // alternative when alt_speed.active, else limits; settings_before_proxy uses it
// alt_speed.rs
pub fn in_window(s: &Schedule, weekday: Day, time: ClockTime) -> bool;
pub fn spawn(...) -> JoinHandle<()>;    // the scheduler; arguments are the builder's, both backends call it
// settings.rs / client.rs
pub type AltSpeedView = AltSpeedConfig;                       // SettingsView.alt_speed, #[serde(default)]
SettingsChange::AltSpeed(AltSpeedConfig)                      // saves the section; `active` in the body is ignored
Command::SetAltSpeed(bool)                                    // the manual switch
Snapshot.alt_speed: Option<bool>                              // None: not known (old server)
SettingsProblem::{BadClockTime, NoDays}
```
- Routes: `PUT /api/v1/settings/alt-speed` (body `AltSpeedConfig`, answers `SettingsView`); `PUT /api/v1/settings/alt-speed/active` (body `{"active": bool}`, answers `SettingsView`).
- Rules:
  - `SettingsView.speed` is always the normal limits (from the config, not the session); `PUT /settings/speed` writes the normal limits and applies them to the engine only when alternative is off.
  - `active` is the single state. The manual switch sets it. The scheduler, once a minute and at start, computes `in_window` for the local time; when that value differs from the one it computed last, it sets `active` to it, writes `config.yaml` through the same config write path as a save, and applies the engine limits. At start with the schedule enabled, `active` becomes `in_window` now. Between two edges a manual switch stands.
  - `in_window`: `from < to` covers that span on a listed day; `from > to` covers `from` to midnight on a listed day and midnight to `to` on the day after; `from == to` covers the whole of a listed day.
  - The remote backend reads `GET /api/v1/settings` every 60 s to keep `Snapshot.alt_speed` current.

- [ ] **Step 1: Write the failing unit tests** in `alt_speed.rs`: `window_inside_one_day`, `window_across_midnight_belongs_to_its_start_day` (Fri 22:00 to 06:00: Fri 23:00 true, Sat 05:59 true, Sat 06:00 false, Sat 23:00 false when Sat is not listed), `window_with_equal_times_is_the_whole_day`, `window_on_a_day_not_listed_is_off`; in `config.rs` tests: `alt_speed_round_trips_and_is_absent_when_default`, `a_bad_clock_time_is_a_config_problem` (`"24:00"`, `"7:5"`, `"ab:cd"`), `engine_limits_follow_active`.
- [ ] **Step 2: Write the failing integration tests:**
  - core `alt_speed.rs`: `the_manual_switch_changes_the_engine_limits_and_the_file`; `saving_normal_limits_while_alternative_is_on_keeps_both` (alt 100/50 on, save Speed 500/400: `session.rate_limit()` is 100/50 KiB, file `limits` is 500/400, `SettingsView.speed` is 500/400; switch off: session is 500/400); `the_scheduler_flips_active_on_an_edge_and_leaves_a_manual_switch_alone` (drive the scheduler with an injected clock: inside, manual off, still inside on the next tick stays off, leaving and re-entering turns it on); `restart_inside_the_window_starts_active`.
  - server `settings.rs`: `put_alt_speed_saves_and_answers_the_view`, `put_alt_speed_active_switches`, `a_schedule_without_days_is_refused` (400 `invalid_setting`, `Choose at least one day.`), `the_view_from_a_config_without_alt_speed_has_the_defaults`.
- [ ] **Step 3: Run** `cargo test -p fbtt-core alt_speed && cargo test -p fbtt-server --test settings alt_speed`. Expected: does not compile.
- [ ] **Step 4: Implement.** The scheduler takes its clock as a parameter (`jiff::Zoned::now()` in production) so tests inject one.
- [ ] **Step 5: Run** the tests above, then `cargo test --workspace --all-features`. Expected: PASS.
- [ ] **Step 6: Commit** `feat(core): alternative speed limits with a schedule`.

### Task 2: Alternative limits: web

**Files:**
- Modify: `web/src/api/client.ts`, `web/src/components/settings/SpeedSection.tsx`, the header component of the torrent list (where the speed totals show)
- Test: `web/src/api/client.test.ts`, `web/src/components/settings/SpeedSection.test.tsx`, the header's test file

**Interfaces:**
- Consumes: Task 1's routes and JSON.
- Produces: `ProductSettings.alt_speed?: AltSpeedSettings`; `Api.saveAltSpeed(v: AltSpeedSettings): Promise<ProductSettings>`; `Api.setAltSpeedActive(active: boolean): Promise<ProductSettings>`.
- UI: inside Speed, under Queue, the sub-headings `Alternative limits` (two number fields) and `Schedule` (`Switch on a schedule` checkbox, `From` and `To` as `<input type="time">`, seven day checkboxes), saved by Speed's own Save (two requests when both halves changed: speed first, then alt-speed). A toggle button labelled `Use alternative limits` in the header, `aria-pressed`, showing `Alternative limits on` when active; it re-reads the settings every 60 s and after a click.

- [ ] **Step 1: Write the failing tests:** `speed_section_shows_and_saves_alternative_limits`, `a_schedule_without_days_shows_the_refusal`, `an_old_server_without_alt_speed_hides_the_alternative_fields_and_speed_still_saves`, `the_header_toggle_switches_and_shows_its_state`, `the_header_toggle_is_absent_on_an_old_server`, client tests for the two calls.
- [ ] **Step 2: Run** `npm --prefix web test -- SpeedSection client`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `npm --prefix web test`, `run lint`, `run typecheck`, `run build`, `run size`. Expected: PASS, inside the 300 KB budget.
- [ ] **Step 5: Docs:** `docs/web-ui.md` Speed subsection and `docs/server.md` config keys gain the alternative limits and schedule, including that the schedule uses the engine machine's local time.
- [ ] **Step 6: Commit** `feat(web): alternative speed limits and their schedule`.

### Task 3: Alternative limits: TUI

**Files:**
- Modify: `crates/fbtt-tui/src/settings/mod.rs` (`SpeedForm`), `view/settings.rs`, `keys.rs`, `model.rs`, the status line view, the help and Keyboard shortcuts list
- Test: `crates/fbtt-tui/tests/settings.rs`, the key tests

**Interfaces:**
- Consumes: `SettingsChange::AltSpeed`, `Command::SetAltSpeed`, `Snapshot.alt_speed`.
- UI: Speed gains the same fields (times typed as `HH:MM`, days as seven switches). On the main screen a free key (builder's choice, listed in help) sends `Command::SetAltSpeed(!current)`; the status line shows `Alternative limits on` when `Snapshot.alt_speed == Some(true)`; the key does nothing when it is `None`.

- [ ] **Step 1: Write the failing tests:** `speed_form_saves_alternative_limits_as_their_own_change`, `a_bad_time_shows_the_refusal_and_sends_nothing`, `the_toggle_key_sends_the_command`, `the_status_line_says_when_alternative_limits_are_on`, `the_toggle_key_is_inert_when_the_state_is_unknown`.
- [ ] **Step 2: Run** `cargo test -p fbtt-tui`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p fbtt-tui`, clippy for the workspace. Expected: PASS.
- [ ] **Step 5: Commit** `feat(tui): alternative speed limits and a key to switch them`.

### Task 4: Move fbt and fbt-api to v0.14.0

**Files:** `Cargo.toml`, `Cargo.lock`, `CLAUDE.md` (the two places that name the tag); any `match` or struct update the new tag breaks.

- [ ] **Step 1:** Set both tags to `v0.14.0`; `cargo update -p fbt -p fbt-api`.
- [ ] **Step 2:** `Config::settings_before_proxy()` builds the same `Settings` as before (no new field set). Where `NetworkSettings` is built, it comes from `Settings::network()`, so `listen_addrs` and `bind` carry through.
- [ ] **Step 3: Run** the full gate (`CLAUDE.md`), including `npm --prefix web run gen:api && git diff --exit-code web/src/api/schema.ts`; commit a schema change if the engine's API changed. Expected: PASS.
- [ ] **Step 4: Commit** `chore: fbt and fbt-api v0.14.0`.

### Task 5: Seeding: core, server, backends

**Files:**
- Create: `crates/fbtt-core/src/seeding.rs`
- Modify: `config.rs`, `settings.rs`, `client.rs`, `local.rs`, `remote/commands.rs`, `lib.rs`; `crates/fbtt-server/src/routes/mod.rs`, `routes/settings.rs`, the server's start path
- Test: `crates/fbtt-core/tests/seeding.rs`, `crates/fbtt-server/tests/settings.rs`

**Interfaces:**
- Produces:
```rust
pub struct SeedingConfig { pub ratio: Option<f64>, pub minutes: Option<u64>, pub action: SeedAction }
pub enum SeedAction { Pause, Remove }            // lower case in YAML and JSON
impl SeedingConfig { pub fn limits(&self) -> fbt::SeedLimits }
pub type SeedingView = SeedingConfig;            // SettingsView.seeding, #[serde(default)]
SettingsChange::Seeding(SeedingConfig)
SettingsProblem::{BadRatio, BadSeedMinutes}
pub fn seeding::spawn(...) -> JoinHandle<()>;    // listens for Event::SeedLimitReached
```
- Route: `PUT /api/v1/settings/seeding`.
- Rules: `settings_before_proxy()` sets the limits; a save calls `Session::set_seed_limits`. On `SeedLimitReached` the task reads the action from the config in force at that moment: `Pause` posts `Paused <name>: it reached the seeding limit.`; `Remove` removes the torrent keeping its files and posts `Removed <name>: it reached the seeding limit. Its files were kept.` Names go through `display_safe`.

- [ ] **Step 1: Write the failing tests:** core `a_saved_ratio_reaches_the_running_engine` (`session.seed_limits()`), `reaching_the_limit_with_pause_posts_the_message`, `reaching_the_limit_with_remove_removes_the_torrent_and_keeps_the_files` (two loopback sessions, ratio 0; the file still exists, the torrent is gone from the list), `a_hostile_torrent_name_is_display_safe_in_the_message`; config `seeding_round_trips_and_is_absent_when_default`; server `put_seeding_saves_and_applies`, `a_ratio_out_of_range_is_refused` (`-1`, `10000`, `NaN` as a JSON string), `minutes_zero_is_refused`.
- [ ] **Step 2: Run** `cargo test -p fbtt-core --test seeding && cargo test -p fbtt-server --test settings seeding`. Expected: does not compile.
- [ ] **Step 3: Implement.** Both backends spawn `seeding::spawn` where they spawn the downloads automation.
- [ ] **Step 4: Run** the tests, then the workspace tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(core): seeding limits with a pause or remove action`.

### Task 6: Seeding: web and TUI, round 2 docs

**Files:**
- Create: `web/src/components/settings/SeedingSection.tsx` and its test
- Modify: `web/src/components/settings/sections.ts`, `web/src/screens/Settings.tsx`, `web/src/api/client.ts`; `crates/fbtt-tui/src/settings/mod.rs`, `view/settings.rs`; `docs/web-ui.md`, `docs/server.md`, `docs/desktop.md`
- Test: `SeedingSection.test.tsx`, `sections.test.ts`, `Settings.test.tsx`, `client.test.ts`, `crates/fbtt-tui/tests/settings.rs`

**Interfaces:**
- Consumes: Task 5. Produces `ProductSettings.seeding?`, `Api.saveSeeding`, `SectionId` `'seeding'` after `'proxy'`; `TuiSection::Seeding` after `Proxy`.
- UI: two optional number fields (empty means no limit), a two-option choice for the action, the help line. Web follows `SpeedSection.tsx`; the TUI follows `SpeedForm`.

- [ ] **Step 1: Write the failing tests:** web `seeding_section_loads_saves_and_shows_saved`, `an_empty_field_saves_as_no_limit`, `a_bad_ratio_shows_the_refusal`, `an_old_server_shows_too_old`, `seeding_is_listed_after_proxy`; TUI `seeding_form_sends_its_change`, `seeding_form_refuses_a_bad_ratio`, `seeding_is_in_the_section_list`.
- [ ] **Step 2: Run** `npm --prefix web test -- Seeding sections Settings` and `cargo test -p fbtt-tui`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Docs:** a `### Seeding` subsection in `docs/web-ui.md`; the `seeding:` and `alt_speed:` keys in `docs/server.md`; the section list in `docs/desktop.md`.
- [ ] **Step 5: Run** the web gate (test, lint, typecheck, build, size) and `cargo test -p fbtt-tui`. Expected: PASS.
- [ ] **Step 6: Commit** `feat: seeding settings in the web UI and the TUI`.

### Task 7: Connection: core, server, backends

**Files:**
- Modify: `crates/fbtt-core/src/config.rs`, `settings.rs`, `client.rs`, `local.rs`, `remote/commands.rs`, `proxy/mod.rs` (`network_for`), `lib.rs`; `crates/fbtt-server/src/routes/mod.rs`, `routes/settings.rs`
- Test: `crates/fbtt-core/tests/connection.rs`, `crates/fbtt-server/tests/settings.rs`

**Interfaces:**
- Produces:
```rust
pub struct ConnectionConfig { pub random_port: bool, pub upnp: bool, pub natpmp: bool,
    pub max_connections: usize, pub max_connections_per_torrent: usize, pub encryption: Encryption }
pub enum Encryption { Forced, Preferred, Disabled }
pub struct ConnectionView { pub listen_port: u16, pub port_in_use: Option<u16>, /* the ConnectionConfig fields */
    pub incoming_off_for_proxy: bool }                       // SettingsView.connection, #[serde(default)]
pub struct ConnectionChange { pub listen_port: u16, /* the ConnectionConfig fields */ }
SettingsChange::Connection(ConnectionChange)
SettingsProblem::{BadMaxConnections, BadMaxPerTorrent, PortNotFree { port: u16, reason: String }}
```
- Route: `PUT /api/v1/settings/connection`.
- Rules:
  - `settings_before_proxy()` sets the listen addresses, `enable_upnp`, `enable_natpmp` and `Settings::set_connection(...)` from the config. With `random_port`, the port for this run is drawn once at start from 49152 to 65535 and is not written to the file; `port_in_use` reports it.
  - A save writes the file, then applies: `set_connection_settings` for limits and encryption (PEX stays as Task 8 sets it), `set_network_settings` for the port and the two forwarding switches, through `proxy::network_for` so the proxy rule still holds. Any failure rolls the file back as `save_proxy` does; a failed bind is `Can't listen on port <N>: <reason>` (`invalid_setting`, 400).
  - Turning `random_port` off applies `listen_port` at once; turning it on keeps the current port until the next start.

- [ ] **Step 1: Write the failing tests:** core `a_new_port_is_listened_on_without_a_restart` (`session.local_addrs()`), `a_port_in_use_is_refused_and_rolled_back` (the test holds the port; the file has the old port; the old port still listens), `random_port_draws_from_the_dynamic_range_and_keeps_the_file_port`, `encryption_and_limits_reach_the_engine` (`session.connection_settings()`), `with_a_proxy_forwarding_stays_off_whatever_is_saved`, `connection_round_trips_and_is_absent_when_default`, `a_file_without_connection_gives_todays_engine_settings` (compare with `fbt::Settings::default()` field by field); server `put_connection_saves_and_applies`, `max_connections_out_of_range_is_refused`, `per_torrent_above_the_maximum_is_refused`, `port_zero_is_refused`.
- [ ] **Step 2: Run** `cargo test -p fbtt-core --test connection && cargo test -p fbtt-server --test settings connection`. Expected: does not compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests, the proxy tests of round 1, the workspace tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(core): connection settings applied to the running engine`.

### Task 8: Privacy switches and interface binding: core, server, backends

**Files:**
- Create: `crates/fbtt-core/src/interfaces.rs`
- Modify: `config.rs`, `settings.rs`, `client.rs`, `local.rs`, `remote/commands.rs`, `proxy/mod.rs`, `lib.rs`; `featherbittorrent/src/serve.rs` (`offline_settings`); the desktop offline test helper; `crates/fbtt-server/src/routes/mod.rs`, `routes/settings.rs`; `Cargo.toml` (`if-addrs` joins `[workspace.dependencies]`; `cargo deny check` passes)
- Test: `crates/fbtt-core/tests/privacy.rs`, `crates/fbtt-server/tests/settings.rs`, `featherbittorrent/tests` where `--offline` is tested

**Interfaces:**
- Produces:
```rust
pub struct PrivacyConfig { pub dht: bool, pub pex: bool, pub lsd: bool, pub interface: Option<String>,
    pub blocklist: Option<String> }                       // blocklist is used by Task 9; this task only stores it
pub struct PrivacyView { /* the config fields */ pub forced_off: ForcedOff, pub interface_up: Option<bool>,
    pub interfaces: Vec<String>,                          // the names on the engine's machine now, display-safe
    pub blocklist_state: BlocklistState }                 // SettingsView.privacy, #[serde(default)]; BlocklistState::default() until Task 9
pub struct ForcedOff { pub dht: bool, pub pex: bool, pub lsd: bool }   // true: an override keeps it off
SettingsChange::Privacy(PrivacyConfig)
SettingsProblem::NoSuchInterface
// interfaces.rs
pub struct Interface { pub name: String, pub addresses: Vec<IpAddr> }
pub trait Interfaces: Send + Sync { fn list(&self) -> Vec<Interface>; }   // SystemInterfaces in production, a fake in tests
pub fn spawn_watcher(...) -> JoinHandle<()>;
```
- Routes: `PUT /api/v1/settings/privacy`; `GET /api/v1/settings/interfaces` (answers `[{ "name": "...", "addresses": ["..."] }]`, names through `display_safe`).
- Rules:
  - Switches: `settings_before_proxy()` sets `dht_enabled`, `enable_lsd` and PEX from the config; a save applies DHT and LSD through `set_network_settings` and PEX through `set_connection_settings`. `--offline` and the proxy rule are applied after, so they win; `ForcedOff` reports it.
  - Interface: with a name set, the engine's `bind` is `Some(addresses of that interface)`, link-local IPv6 addresses left out, and the listen addresses are those addresses on the listening port. An interface that is missing or has no address gives `Some(vec![])` and no listen address: no traffic. This holds at start too: the app starts, shows `Waiting for <interface>: no traffic until it is back`, and connects nothing.
  - The watcher lists the interfaces every 5 s; when the addresses of the configured one differ from those applied, it applies the new set through `set_network_settings`. It never sets `bind` to `None` while a name is configured.
  - Saving a name that is not in the list now is refused (`No such network interface on this machine.`). Saving `null` returns to any address.
  - The proxy and the interface both apply when both are set.

- [ ] **Step 1: Write the failing tests:** core `switches_reach_the_engine_without_a_restart`; `offline_and_the_proxy_still_turn_discovery_off` (config has all three on; with `--offline` settings and with a proxy, `session.network_settings().effective()` has DHT and LSD off, and `ForcedOff` is true for them); `a_missing_interface_starts_with_no_traffic` (fake `Interfaces` without the name: `bind == Some(vec![])`, `local_addrs()` empty, a loopback peer given to a torrent gets no connection in 5 s); `an_interface_that_goes_away_stops_traffic` (fake starts with `127.0.0.1`, a download is running, the fake drops the interface: within 10 s the peer is disconnected and `interface_up == Some(false)`); `an_interface_that_comes_back_with_a_new_address_is_used`; `link_local_addresses_are_left_out`; `a_file_without_privacy_gives_todays_engine_settings`; server `put_privacy_saves_and_applies`, `an_unknown_interface_is_refused`, `interfaces_are_listed`.
- [ ] **Step 2: Run** `cargo test -p fbtt-core --test privacy && cargo test -p fbtt-server --test settings privacy`. Expected: does not compile.
- [ ] **Step 3: Implement.** Every start path (TUI, `serve`, desktop) reaches the binding through `settings_before_proxy()`; grep proves no path builds `fbt::Settings` another way.
- [ ] **Step 4: Run** the tests, round 1's proxy and `--offline` tests, the workspace tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(core): discovery switches and binding to a network interface`.

### Task 9: Blocklist: core, server, backends

**Files:**
- Create: `crates/fbtt-core/src/blocklist/mod.rs` (load, apply, state), `blocklist/parse.rs`, `blocklist/fetch.rs`
- Modify: `settings.rs`, `client.rs`, `local.rs`, `remote/commands.rs`, `lib.rs`; `crates/fbtt-server/src/routes/mod.rs`, `routes/settings.rs`; `Cargo.toml` (`flate2` joins `[workspace.dependencies]` at the version in `Cargo.lock`; `reqwest` features as needed, `cargo deny check` passes)
- Test: `crates/fbtt-core/src/blocklist/parse.rs` (unit), `crates/fbtt-core/tests/blocklist.rs`, `crates/fbtt-server/tests/settings.rs`

**Interfaces:**
- Produces:
```rust
pub struct Parsed { pub filter: fbt::IpFilter, pub ranges: usize, pub skipped: usize }
pub fn parse(bytes: &[u8]) -> Parsed;                         // never fails; bad lines are counted
#[derive(Default)] pub struct BlocklistState { pub ranges: usize, pub skipped: usize,
    pub updated_unix: Option<u64>, pub problem: Option<String> }
Command::UpdateBlocklist
SettingsProblem::{BadBlocklistSource, OutsideRoots /* exists */}
```
- Route: `POST /api/v1/settings/blocklist/update` (answers `SettingsView`). The source itself is saved with the Privacy section.
- Rules:
  - Source: an absolute file path, or an `http://` or `https://` address. On a server the file must be inside `allowed_roots`.
  - Formats, one entry per line, mixed freely: `name:1.2.3.4-1.2.3.255` (the range is after the last colon for IPv4), `1.2.3.4 - 1.2.3.255 , 100 , name` (a level above 127 is not blocked and is skipped), `1.2.3.0/24`, a single address; IPv6 as a range or a CIDR; `#` and `//` comments and blank lines ignored. Gzip is recognised by its first two bytes.
  - Bounds: 64 MiB read from the source, 64 MiB after decompression, `fbt::MAX_IP_FILTER_RANGES` ranges; over a bound the load fails with a message. A line longer than 1024 bytes or not UTF-8 is skipped and counted. Parsing runs in `spawn_blocking`.
  - Loaded at start, when the source is saved, and on Update now. A failed load, or a load with no valid range, keeps the filter in force and sets `problem` to `Can't load the blocklist: <reason>`. Clearing the source sets an empty filter.
  - Fetching a URL: 60 s in total, at most 5 redirects. With a proxy set the request goes through it (SOCKS5 with the name resolved by the proxy, or HTTP) and fails if the proxy does; it never goes direct. With an interface set it is bound to that interface's address. Without a proxy, the client's resolver refuses any address that is loopback, private, link-local or otherwise not global, and a literal address in the URL is judged the same way; the judgement is inside the resolver the connection dials with, so a redirect is covered. A test constructor allows loopback.
  - The product blocklist replaces the engine's whole IP filter; the docs say that the engine route `/api/v1/session/ip-filter` and the blocklist overwrite each other.

- [ ] **Step 1: Write the failing unit tests** in `parse.rs`: `parses_p2p_lines`, `parses_dat_lines_and_skips_levels_above_127`, `parses_cidr_and_single_addresses`, `parses_ipv6`, `counts_bad_lines_and_never_panics` (binary garbage, a 1 MiB line, reversed ranges, `999.1.1.1`), `stops_at_the_range_cap`.
- [ ] **Step 2: Write the failing integration tests:** `blocklist_from_a_file_blocks_a_peer` (a loopback peer's address in the list; it is refused with `PeerBlocked`); `blocklist_gzip_is_read`; `blocklist_gzip_bomb_is_refused_and_the_old_list_stays`; `blocklist_with_no_valid_line_keeps_the_old_list`; `blocklist_from_a_url_is_fetched` (loopback server, test constructor); `blocklist_url_to_a_loopback_address_is_refused` (production constructor); `blocklist_redirect_to_a_loopback_address_is_refused`; `blocklist_fetch_with_an_unreachable_proxy_fails_and_never_goes_direct` (the loopback server sees no request); `clearing_the_source_empties_the_filter`; server `update_now_reloads`, `a_file_outside_the_roots_is_refused`, `a_source_that_is_neither_path_nor_address_is_refused`.
- [ ] **Step 3: Run** `cargo test -p fbtt-core blocklist && cargo test -p fbtt-server --test settings blocklist`. Expected: does not compile.
- [ ] **Step 4: Implement.**
- [ ] **Step 5: Run** the tests, the workspace tests, `cargo deny check`. Expected: PASS.
- [ ] **Step 6: Commit** `feat(core): an IP blocklist from a file or a web address`.

### Task 10: Connection and Privacy: web, round 3 docs

**Files:**
- Create: `web/src/components/settings/ConnectionSection.tsx`, `PrivacySection.tsx` and their tests
- Modify: `sections.ts`, `web/src/screens/Settings.tsx`, `web/src/api/client.ts`; `docs/web-ui.md`, `docs/server.md`, `docs/desktop.md`

**Interfaces:**
- Consumes: Tasks 7 to 9. Produces `ProductSettings.connection?`, `.privacy?`; `Api.saveConnection`, `savePrivacy`, `interfaces()`, `updateBlocklist()`; `SectionId` `'connection'`, `'privacy'` after `'seeding'`.
- UI: Connection as the copy list gives it, with `Port in use now: <N>` when it differs from the saved port and the proxy note when `incoming_off_for_proxy`. Privacy: three switches, each disabled with `Off while a proxy is set` when forced off; `Network interface` as a select of `Any` plus the listed names, with the waiting banner when `interface_up === false`; `Blocklist` with the source field, `Update now`, the two counts and the problem banner.

- [ ] **Step 1: Write the failing tests:** `connection_section_loads_and_saves`, `a_port_in_use_refusal_is_shown`, `the_proxy_note_shows_when_incoming_is_off`, `privacy_switches_forced_off_are_disabled_and_say_why`, `the_interface_list_offers_any_and_the_names`, `a_waiting_interface_shows_the_banner`, `update_now_reloads_and_shows_the_counts`, `a_blocklist_problem_is_shown`, `an_old_server_shows_too_old` for both, `sections_are_listed_in_order`.
- [ ] **Step 2: Run** `npm --prefix web test -- Connection Privacy sections`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Docs:** `### Connection` and `### Privacy` in `docs/web-ui.md`; the keys, the precedence rule, the blocklist formats and bounds, and the interface rule (no traffic while it is away, names still resolved by the system) in `docs/server.md`.
- [ ] **Step 5: Run** the web gate. Expected: PASS, inside the size budget.
- [ ] **Step 6: Commit** `feat(web): connection and privacy settings`.

### Task 11: Connection and Privacy: TUI

**Files:** `crates/fbtt-tui/src/settings/mod.rs`, `view/settings.rs`, `model.rs`; test `crates/fbtt-tui/tests/settings.rs`

**Interfaces:**
- Consumes: `SettingsChange::{Connection, Privacy}`, `Command::UpdateBlocklist`, `SettingsView.{connection, privacy}`. The interface names for the choice row are `PrivacyView.interfaces`.
- Produces: `TuiSection::{Connection, Privacy}` after `Seeding`.

- [ ] **Step 1: Write the failing tests:** `connection_form_sends_its_change`, `connection_form_refuses_a_bad_port`, `privacy_form_sends_its_change`, `a_forced_off_switch_cannot_be_toggled_and_says_why`, `update_now_sends_the_command`, `the_waiting_interface_line_is_drawn`.
- [ ] **Step 2: Run** `cargo test -p fbtt-tui`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p fbtt-tui` and workspace clippy. Expected: PASS.
- [ ] **Step 5: Commit** `feat(tui): connection and privacy settings`.

### Task 12: Advanced: core, server, backends, TUI player

**Files:**
- Modify: `crates/fbtt-core/src/config.rs`, `settings.rs`, `client.rs`, `local.rs`, `remote/commands.rs`, `remote/backend.rs`, `lib.rs`; `crates/fbtt-server/src/routes/mod.rs`, `routes/settings.rs`
- Test: `crates/fbtt-core/tests/advanced.rs`, `crates/fbtt-server/tests/settings.rs`

**Interfaces:**
- Produces:
```rust
pub struct AdvancedConfig { pub recheck_on_completion: bool, pub preallocate: bool }
pub struct AdvancedView { pub cache_size_mib: u64, pub recheck_on_completion: bool, pub preallocate: bool }   // SettingsView.advanced
pub type AdvancedChange = AdvancedView;
SettingsChange::Advanced(AdvancedChange)
SettingsProblem::BadCacheSize
Command::SavePlayer(PlayerConfig)        // answered with Notice::Info("Saved.") or the player_problem() line
Snapshot.player: PlayerConfig            // the player this TUI will run
```
- Route: `PUT /api/v1/settings/advanced`.
- Rules: `settings_before_proxy()` sets `Settings::set_disk(...)`; a save applies `set_disk_settings`. Pre-allocation counts for torrents added after the save. The player belongs to the machine the TUI runs on: `Command::SavePlayer` writes that machine's `config.yaml` in both backends (the remote backend never sends it to the server) and the next Play uses it; validation is the existing `player_problem()`.

- [ ] **Step 1: Write the failing tests:** core `disk_settings_reach_the_engine` (`session.disk_settings()`), `advanced_round_trips_and_is_absent_when_default`, `the_player_is_saved_locally_and_used_by_the_next_play`, `connected_to_a_server_the_player_is_still_saved_locally` (the test server receives no request), `a_bad_player_is_refused_with_the_existing_message`; server `put_advanced_saves_and_applies`, `a_cache_over_the_bound_is_refused`.
- [ ] **Step 2: Run** `cargo test -p fbtt-core --test advanced && cargo test -p fbtt-server --test settings advanced`. Expected: does not compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests and the workspace tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(core): advanced disk settings and a saved player`.

### Task 13: Advanced: web and TUI, round 4 docs

**Files:**
- Create: `web/src/components/settings/AdvancedSection.tsx` and its test
- Modify: `sections.ts`, `Settings.tsx`, `client.ts`; `crates/fbtt-tui/src/settings/mod.rs`, `view/settings.rs`; `docs/web-ui.md`, `docs/server.md`, `docs/desktop.md`, the TUI guide

**Interfaces:**
- Consumes: Task 12. Produces `ProductSettings.advanced?`, `Api.saveAdvanced`, `SectionId` `'advanced'` last in Torrents; `TuiSection::Advanced` last. The TUI section has the three disk fields (one Save, `SettingsChange::Advanced`) and, under a `Player` sub-heading, the program and arguments (their own Save, `Command::SavePlayer`). The web section has the disk fields only.

- [ ] **Step 1: Write the failing tests:** web `advanced_section_loads_and_saves`, `a_cache_refusal_is_shown`, `an_old_server_shows_too_old`, `advanced_is_last_in_torrents`; TUI `advanced_form_sends_its_change`, `the_player_rows_send_save_player`, `arguments_are_split_one_per_line`.
- [ ] **Step 2: Run** `npm --prefix web test -- Advanced sections` and `cargo test -p fbtt-tui`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Docs:** `### Advanced` in `docs/web-ui.md`; the keys in `docs/server.md`, with what pre-allocation and the recheck cost; the player fields in the TUI guide.
- [ ] **Step 5: Run** the full gate from `CLAUDE.md` (Rust and web). Expected: PASS.
- [ ] **Step 6: Commit** `feat: advanced settings in the web UI and the TUI`.
