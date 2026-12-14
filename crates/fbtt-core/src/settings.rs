//! The settings every surface reads, and the change it sends back.
//!
//! One view, so the TUI, the web UI and the desktop app cannot drift into three different pictures of
//! the same engine: the running rates and queue counts under `speed`, the downloads settings under
//! `downloads`. It is also the wire shape - the same field names in the same places are what
//! `GET /api/v1/settings` answers and what the remote backend parses - so a screen that reads the
//! local engine and a screen that reads a server are written against one type.
//!
//! A change comes back the way a form is submitted: the whole section, with one exception. A surface
//! that has no right to edit the program to run at the end of a torrent (a web UI on a server, which
//! reads it from that server's `config.yaml`) leaves the `on_complete` key out altogether, and leaving
//! it out keeps whatever the file has. Naming it with a program sets it; naming it with nothing clears
//! it. That is the difference between "I cannot change this" and "this should be empty", and a form
//! that could not tell them apart would clear the program on every save of a section that never showed
//! it.
//!
//! [`validate_downloads`] is what turns a submitted change into either a write or one line telling the
//! person what to fix, and [`SettingsProblem::message`] is that line. A server runs it with its allowed
//! folders; a run driving its own engine passes `None` and is confined to nothing but its own rules.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::client::LiveLimits;
use crate::config::{
    AdvancedConfig, AltSpeedConfig, BAD_CLOCK_TIME, Config, ConnectionConfig, DownloadsConfig,
    Encryption, NO_DAYS, PrivacyConfig, SeedingConfig,
};
use crate::interfaces::{Binding, Interface};
use crate::proxy::{ProxyProblem, ProxySetting, ProxyType};
use crate::update::Available;

/// The alternative limits as a surface sees them: rates, the switch, and the window.
///
/// This is the config section itself, not a copy of it: the shape a surface reads is the shape the
/// file holds and the shape `PUT /api/v1/settings/alt-speed` takes, so there is no third thing to
/// keep in step.
pub type AltSpeedView = AltSpeedConfig;

/// The seeding limits as a surface sees them: the ratio, the minutes and the action taken when a
/// limit is reached.
///
/// This is the config section itself, not a copy of it: the shape a surface reads is the shape the
/// file holds and the shape `PUT /api/v1/settings/seeding` takes, so there is no third thing to
/// keep in step.
pub type SeedingView = SeedingConfig;

/// The largest disk cache a save may ask for, in MiB: the plan's bound. The engine itself takes any
/// size, so the bound is this check's to make.
pub const MAX_CACHE_SIZE_MIB: u64 = 16384;

/// The Advanced section as a surface sees it: the disk cache in MiB (the file's top-level
/// `cache_size_mib`) and the section's two switches.
///
/// These are the values `config.yaml` holds, which are the values the engine runs on: a save puts the
/// running engine under them. Pre-allocation counts for torrents added after it is set. Not
/// `#[serde(default)]` as a type, so a body that takes this shape must name every field; the view
/// that carries it ([`SettingsView::advanced`]) defaults it as a whole for a server from before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdvancedView {
    /// The engine's disk cache, in MiB, from 0 (write-through) to [`MAX_CACHE_SIZE_MIB`].
    pub cache_size_mib: u64,
    /// Check a finished download's data again before it becomes a seed.
    pub recheck_on_completion: bool,
    /// Give a new torrent's files their full size on disk up front.
    pub preallocate: bool,
}

/// The Advanced section as a person submitted it: the same three fields as the view.
pub type AdvancedChange = AdvancedView;

impl AdvancedView {
    /// The section as `config` holds it.
    pub fn of(config: &Config) -> AdvancedView {
        AdvancedView {
            cache_size_mib: config.cache_size_mib,
            recheck_on_completion: config.advanced.recheck_on_completion,
            preallocate: config.advanced.preallocate,
        }
    }

    /// Writes this section into `config`: the top-level cache size and the `advanced:` switches.
    pub fn apply_to(&self, config: &mut Config) {
        config.cache_size_mib = self.cache_size_mib;
        config.advanced = AdvancedConfig {
            recheck_on_completion: self.recheck_on_completion,
            preallocate: self.preallocate,
        };
    }
}

impl Default for AdvancedView {
    /// The section a library has before anybody has asked for advanced settings.
    fn default() -> Self {
        AdvancedView::of(&Config::default())
    }
}

/// Whether a submitted Advanced section may be written, or which line to answer it with: the cache is
/// a number of MiB from 0 to [`MAX_CACHE_SIZE_MIB`]. The two switches need no rule.
pub fn validate_advanced(change: &AdvancedChange) -> Result<(), SettingsProblem> {
    if change.cache_size_mib > MAX_CACHE_SIZE_MIB {
        return Err(SettingsProblem::BadCacheSize);
    }
    Ok(())
}

/// The Updates section as a screen shows it: the switch, the running version, and the update known,
/// if any.
///
/// `check` and `available` serialize as `null` when they are `None`, never left out: `null` is an
/// answer of its own ("never answered" for `check`, "nothing newer is known" for `available`), and a
/// screen tells it apart from an answer that is absent because a server from before this section
/// answered without the whole section ([`SettingsView::updates`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatesView {
    /// Whether this run asks GitHub once a day for a newer version. `None`: never answered.
    pub check: Option<bool>,
    /// The running version, as this engine reads it.
    pub version: String,
    /// The newer release known, when one is: the version and the page to open.
    pub available: Option<Available>,
}

/// The Updates section as a form submits it: the switch, and nothing else.
///
/// Like its neighbouring `*Change` types it carries no `deny_unknown_fields`: the route's own body
/// shape is where an unknown key is refused, not the section's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatesChange {
    /// Whether to check for updates automatically.
    pub check: bool,
}

/// The connection settings as a surface sees them: the file's `listen_port` beside the engine's own
/// answer, the port forwarding switches, the two peer limits and the encryption policy, and whether
/// the engine is holding a port this run drew.
///
/// `listen_port` is the number the file holds, whatever the engine is actually listening on: a run
/// with `random_port` draws a port and the file keeps the one the person wrote. `port_in_use` is
/// what the engine is on right now - the drawn port, or the configured one - and is `None` when
/// nothing listens (a proxy, or a session with no listen address). `incoming_off_for_proxy` is the
/// proxy rule's own answer: while a proxy is set, incoming connections are off no matter what the
/// config says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionView {
    /// The port the file holds: `listen_port` in `config.yaml`, the number the person wrote.
    pub listen_port: u16,
    /// The port the engine is listening on right now, when anything is listening.
    pub port_in_use: Option<u16>,
    /// Whether this run draws a port instead of listening on `listen_port`.
    pub random_port: bool,
    /// UPnP port mapping.
    pub upnp: bool,
    /// NAT-PMP port mapping.
    pub natpmp: bool,
    /// Connected peers across all torrents.
    pub max_connections: usize,
    /// Connected peers per torrent.
    pub max_connections_per_torrent: usize,
    /// How peer connections are encrypted.
    pub encryption: Encryption,
    /// Whether incoming connections are off because a proxy is set.
    pub incoming_off_for_proxy: bool,
}

impl Default for ConnectionView {
    /// The settings a library has before anybody has asked for connection settings: the file's
    /// default port, the engine's own limits and encryption, forwarding as the engine has it.
    fn default() -> Self {
        let config = crate::Config::default();
        ConnectionView {
            listen_port: config.listen_port,
            port_in_use: None,
            random_port: config.connection.random_port,
            upnp: config.connection.upnp,
            natpmp: config.connection.natpmp,
            max_connections: config.connection.max_connections,
            max_connections_per_torrent: config.connection.max_connections_per_torrent,
            encryption: config.connection.encryption,
            incoming_off_for_proxy: false,
        }
    }
}

/// The connection settings as a person submitted them: the port and the whole section, flat, so a
/// save writes what the form showed.
///
/// The body is flat and carries no `#[serde(default)]`: a key missing from a body is a badly shaped
/// request, the ordinary answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectionChange {
    /// The port the engine listens on once the save lands.
    pub listen_port: u16,
    /// Whether this run draws a port instead of listening on `listen_port`.
    pub random_port: bool,
    /// UPnP port mapping.
    pub upnp: bool,
    /// NAT-PMP port mapping.
    pub natpmp: bool,
    /// Connected peers across all torrents.
    pub max_connections: usize,
    /// Connected peers per torrent.
    pub max_connections_per_torrent: usize,
    /// How peer connections are encrypted.
    pub encryption: Encryption,
}

impl ConnectionChange {
    /// The section this save writes under `connection:`: the port is the file's own top-level key,
    /// not a key of the section.
    pub fn config(&self) -> ConnectionConfig {
        ConnectionConfig {
            random_port: self.random_port,
            upnp: self.upnp,
            natpmp: self.natpmp,
            max_connections: self.max_connections,
            max_connections_per_torrent: self.max_connections_per_torrent,
            encryption: self.encryption,
        }
    }
}

/// Which privacy switches an override keeps off, whatever the person saved: `true` beside a switch the
/// config has on and the engine is not running. The proxy rule (spec 3.3), an interface binding (local
/// peer discovery cannot run on a bound session) and `serve --offline` are the overrides; a surface
/// shows `Off while a proxy is set` beside such a switch and does not let it be toggled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ForcedOff {
    /// The DHT is on in the config and off in the engine.
    pub dht: bool,
    /// PEX is on in the config and off in the engine.
    pub pex: bool,
    /// Local peer discovery is on in the config and off in the engine.
    pub lsd: bool,
}

/// How the blocklist did when it was last loaded ([`crate::blocklist`]): the default is nothing loaded
/// and nothing wrong. A failed load keeps the counts of the list still in force and sets `problem`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BlocklistState {
    /// The address ranges in force.
    pub ranges: usize,
    /// The lines of the source that were not a range.
    pub skipped: usize,
    /// When the list in force was loaded, in seconds since the Unix epoch.
    pub updated_unix: Option<u64>,
    /// Why the last load failed, display-safe, when it did.
    pub problem: Option<String>,
}

/// The privacy settings as a surface sees them: the section as the file holds it, plus what the engine
/// makes of it right now.
///
/// `forced_off` names the switches an override keeps off. `interface_up` is `None` with no interface
/// configured, `Some(true)` while the engine is sending through it and `Some(false)` while it is not
/// (the interface is missing, has no usable address, or the engine could not build its network on it):
/// no traffic until it is back. `interfaces` are the names the engine's machine has now, display-safe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyView {
    /// Run a DHT node.
    pub dht: bool,
    /// Exchange peers with connected peers (PEX).
    pub pex: bool,
    /// Local peer discovery.
    pub lsd: bool,
    /// The network interface traffic is bound to. `None`: any.
    pub interface: Option<String>,
    /// Where the blocklist is loaded from.
    pub blocklist: Option<String>,
    /// The switches an override keeps off.
    pub forced_off: ForcedOff,
    /// Whether traffic is flowing through the configured interface; `None` with none configured.
    pub interface_up: Option<bool>,
    /// The interface names on the engine's machine now, display-safe.
    pub interfaces: Vec<String>,
    /// How the blocklist did when it was last loaded.
    pub blocklist_state: BlocklistState,
}

impl Default for PrivacyView {
    /// The section a library has before anybody asked for privacy settings, with nothing forced off.
    fn default() -> Self {
        PrivacyView::of(&PrivacyConfig::default())
    }
}

impl PrivacyView {
    /// The view of `config` with nothing known about the engine yet.
    pub fn of(config: &PrivacyConfig) -> PrivacyView {
        PrivacyView {
            dht: config.dht,
            pex: config.pex,
            lsd: config.lsd,
            // Display-safe, as the list's names are, so the saved name is found in that list.
            interface: config
                .interface
                .as_deref()
                .map(|name| fbt::display_safe(name, fbt::MAX_DISPLAY_CHARS)),
            blocklist: config.blocklist.clone(),
            forced_off: ForcedOff::default(),
            interface_up: None,
            interfaces: Vec::new(),
            blocklist_state: BlocklistState::default(),
        }
    }

    /// The view a backend answers: `config` as the file holds it, what `session` runs now, the running
    /// `binding` and the interface `list` the machine has.
    ///
    /// Everything about the engine is read off the session, never assumed from what was asked: a
    /// switch is forced off when the config has it on and the engine's effective settings do not, and
    /// the interface is up only while the engine holds addresses of it and has a network built on
    /// them (a bound change that failed leaves the engine with no listen address).
    pub fn read(
        config: &PrivacyConfig,
        session: &fbt::Session,
        binding: &Binding,
        list: &[Interface],
    ) -> PrivacyView {
        let effective = session.network_settings().effective();
        let pex = session.connection_settings().pex_enabled;
        PrivacyView {
            forced_off: ForcedOff {
                dht: config.dht && !effective.dht_enabled,
                pex: config.pex && !pex,
                lsd: config.lsd && !effective.enable_lsd,
            },
            interface_up: binding
                .name
                .as_ref()
                .map(|_| binding.up() && !session.local_addrs().is_empty()),
            interfaces: crate::interfaces::names(list),
            ..PrivacyView::of(config)
        }
    }
}

/// The base after a privacy save: `base` with the three switches the section owns, and nothing else
/// moved. The interface binding is not part of the base ([`crate::interfaces::engine_network`]).
pub fn privacy_base(base: &fbt::Settings, privacy: &PrivacyConfig) -> fbt::Settings {
    let mut next = base.clone();
    next.dht_enabled = privacy.dht;
    next.enable_lsd = privacy.lsd;
    next.pex_enabled = privacy.pex;
    next
}

/// Whether a submitted privacy section may be written, or which one line to answer it with: an
/// interface that is not in `list` (the machine's interfaces now) is refused, unless it is `bound`, the
/// name this run is already bound to. That one is kept even while it is away, so the other settings in
/// the section can be saved without unbinding first: nothing is sent until it is back either way.
/// `None` (any interface) is always allowed. The blocklist's source must be an absolute file path or an `http` or `https` address
/// ([`validate_blocklist_source`]); whether a file is inside a server's allowed folders is the server's
/// own check.
pub fn validate_privacy(
    change: &PrivacyConfig,
    list: &[Interface],
    bound: Option<&str>,
) -> Result<(), SettingsProblem> {
    match &change.interface {
        Some(name) if bound != Some(name.as_str()) && !crate::interfaces::exists(list, name) => {
            return Err(SettingsProblem::NoSuchInterface);
        }
        _ => {}
    }
    validate_blocklist_source(change.blocklist.as_deref())
}

/// Whether a blocklist source has a shape a load can use: none, an absolute file path, or an `http` or
/// `https` address with no user name or password in it ([`crate::blocklist::Source::parse`]). A remote
/// client checks this before it sends a privacy section; the server checks it again, with its roots.
pub fn validate_blocklist_source(source: Option<&str>) -> Result<(), SettingsProblem> {
    match source {
        None => Ok(()),
        Some(text) => crate::blocklist::Source::parse(text).map(|_| ()),
    }
}

/// What a Settings screen shows: the limits the engine is running under, and the downloads settings.
///
/// Both are the engine's own state as this run reads it, never a form's half-edited values, so two
/// surfaces on one engine see the same numbers. The proxy sits beside them, without its password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsView {
    /// The rates and queue counts the running session is under, in the units a person states them in.
    ///
    /// These are always the normal limits: the alternative pair and which one is in force live under
    /// `alt_speed`, and `speed` never silently becomes the other pair, so a form that edits rates
    /// always edits the ones it shows.
    pub speed: LiveLimits,
    /// Where downloads go, and what happens when one finishes.
    pub downloads: DownloadsView,
    /// The proxy every connection goes through, as a form shows it: never the password itself. A server
    /// from before this section answers without it, which reads as no proxy.
    #[serde(default)]
    pub proxy: ProxyView,
    /// The alternative speed limits and the window they take over in, if any: rates, the switch, and
    /// the schedule. A server from before this section answers without it, which reads as the defaults
    /// - unlimited rates, the switch off - and every surface hides the switch from that answer.
    #[serde(default)]
    pub alt_speed: AltSpeedView,
    /// The seeding limits and the action taken when one is reached: the ratio, the minutes and
    /// the action. A server from before this section answers without it, which reads as the defaults
    /// - no limits, the torrent paused - and every surface hides the section from that answer.
    #[serde(default)]
    pub seeding: SeedingView,
    /// The connection settings: the port, the two forwarding switches, the two peer limits and the
    /// encryption policy. A server from before this section answers without it, which reads as the
    /// defaults - the engine's own switches, limits and encryption - and every surface hides the
    /// section from that answer.
    #[serde(default)]
    pub connection: ConnectionView,
    /// The privacy settings: the three discovery switches, the network interface and the blocklist,
    /// with what the engine makes of them. A server from before this section answers without it, which
    /// reads as the defaults, and every surface hides the section from that answer.
    #[serde(default)]
    pub privacy: PrivacyView,
    /// The Advanced section: the disk cache size and the two disk switches. A server from before this
    /// section answers without it, which reads as the defaults, and every surface hides the section
    /// from that answer.
    #[serde(default)]
    pub advanced: AdvancedView,
    /// The Updates section: the switch, the running version and the update known, if any. A server
    /// from before this section answers without it, which reads as `None` - no question, no section
    /// and no dot on any surface - and is not the same as an answer of "never answered".
    #[serde(default)]
    pub updates: Option<UpdatesView>,
}

/// The downloads section of the view: the folders, the switch, the program, and the latest complaint
/// about each of the two things that can fail on their own.
///
/// `watch_problem` and `on_complete_problem` are about the last run of those two, not about the
/// settings: a watch folder that was deleted while the app ran, or a program that exited non-zero.
/// They are display-safe text (remote and file-system text goes through `fbt::display_safe` before it
/// gets here), and a surface shows them beside the field they belong to rather than swallowing them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadsView {
    /// Where finished contents go: the config's `download_dir`, already absolute.
    pub default_dir: PathBuf,
    /// Where a torrent's files live until it is whole, `None` for "the default folder".
    pub unfinished_dir: Option<PathBuf>,
    /// Whether a new torrent starts paused.
    pub start_paused: bool,
    /// The folder watched for `.torrent` files, `None` for no watch folder.
    pub watch_dir: Option<PathBuf>,
    /// The program run when a torrent finishes, and whether this surface may change it.
    pub on_complete: OnCompleteView,
    /// What went wrong with the watch folder last time it was read, fit to show.
    pub watch_problem: Option<String>,
    /// What went wrong with the program last time it was run, fit to show.
    pub on_complete_problem: Option<String>,
}

/// The program a finished torrent runs, as a surface sees it.
///
/// `editable` is false on a server: it reads the program from its own `config.yaml` and a browser has
/// no business naming a program to run on a machine it is only visiting. A surface shows the value with
/// that answer, and a change that leaves `on_complete` out keeps the value whatever this says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnCompleteView {
    /// The program, by its full path, `None` for nothing to run.
    pub program: Option<PathBuf>,
    /// Whether the surface reading this may change the program at all.
    pub editable: bool,
}

/// The downloads section as a person submitted it: every key of the section, so a save writes the
/// section the form showed rather than a diff a surface has to reason about.
///
/// `on_complete` is the one key that may be absent, and absent means "leave it alone" rather than "set
/// it to nothing": see the module docs and [`OnCompleteSet`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadsChange {
    /// The folder finished contents go to.
    pub default_dir: PathBuf,
    /// The folder a torrent works in until it is whole.
    pub unfinished_dir: Option<PathBuf>,
    /// Whether new torrents start paused.
    pub start_paused: bool,
    /// The folder to watch for `.torrent` files.
    pub watch_dir: Option<PathBuf>,
    /// The program to run when a torrent finishes. Absent: keep the one the config has. Present with
    /// no program: run nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_complete: Option<OnCompleteSet>,
}

/// The program a change sets or clears: `program: null` means run nothing, and the whole key being
/// absent (see [`DownloadsChange::on_complete`]) means keep whatever is there.
///
/// The `default` is for a body that spells `on_complete: {}`: a form that submits the key with no
/// program in it has said "nothing to run", not "I meant to send something".
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OnCompleteSet {
    /// The program to run, by its full path, or `None` to run nothing.
    #[serde(default)]
    pub program: Option<PathBuf>,
}

/// The proxy section of the view: the setting as a form shows it, with the password replaced by whether
/// one is stored.
///
/// The password never leaves the process that stores it: not in a view, not in a response, not in a log
/// line. A form that shows `saved` in the field and offers to replace or clear it needs nothing more than
/// `password_saved`, and a change that keeps it says [`PasswordChange::Keep`] rather than sending it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyView {
    /// Which proxy, `none` when there is none.
    #[serde(rename = "type")]
    pub kind: ProxyType,
    /// The proxy's host name or address, empty with no proxy.
    pub host: String,
    /// The proxy's port, 0 with no proxy.
    pub port: u16,
    /// The user name the proxy is logged in to with, when there is one.
    pub username: Option<String>,
    /// Whether a password is stored for the proxy. The password itself is never in a view.
    pub password_saved: bool,
    /// Where that password is kept, so a form can say so.
    pub password_storage: PasswordStorage,
}

impl Default for ProxyView {
    /// No proxy, nothing stored, and the config file as the place a password would go.
    fn default() -> Self {
        ProxyView {
            kind: ProxyType::None,
            host: String::new(),
            port: 0,
            username: None,
            password_saved: false,
            password_storage: PasswordStorage::ConfigFile,
        }
    }
}

impl ProxyView {
    /// The view of `setting` (the config's `proxy:`, `None` for no section), with its password kept to
    /// whether there is one. A section that names no proxy (`type: none`) reads as the default view.
    pub fn of(setting: Option<&ProxySetting>, password_storage: PasswordStorage) -> ProxyView {
        match setting.filter(|setting| setting.is_set()) {
            Some(setting) => ProxyView {
                kind: setting.kind.clone(),
                host: setting.host.clone(),
                port: setting.port,
                username: setting.username.clone(),
                password_saved: setting
                    .password
                    .as_deref()
                    .is_some_and(|password| !password.is_empty()),
                password_storage,
            },
            None => ProxyView {
                password_storage,
                ..ProxyView::default()
            },
        }
    }
}

/// Where the proxy password is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PasswordStorage {
    /// In `config.yaml`, beside the rest of the setting: the CLI and a server.
    ConfigFile,
    /// In the system keychain: the desktop app's own engine.
    Keychain,
    /// The desktop app's own engine on a system with no keychain, so in `config.yaml` after all.
    Unavailable,
}

/// What the Proxy section says beside the password on a system with no keychain
/// ([`PasswordStorage::Unavailable`]).
pub const PROXY_PASSWORD_IN_CONFIG: &str =
    "This system has no keychain, so the proxy password is kept in config.yaml.";

impl PasswordStorage {
    /// The line the Proxy section shows beside the password field, when there is one to show: only a
    /// desktop app with no keychain says where the password went instead.
    pub fn explanation(self) -> Option<&'static str> {
        match self {
            PasswordStorage::Unavailable => Some(PROXY_PASSWORD_IN_CONFIG),
            PasswordStorage::ConfigFile | PasswordStorage::Keychain => None,
        }
    }
}

/// The proxy section as a person submitted it: every field of the form, and what to do with the stored
/// password.
///
/// The password is not sent back to be kept, because a form never has it: [`PasswordChange::Keep`] keeps
/// whatever is stored, [`PasswordChange::Clear`] removes it and [`PasswordChange::Set`] replaces it. What
/// is checked is the setting this resolves to ([`ProxyChange::resolve`]), not the request: a SOCKS5 login
/// needs both halves once the kept password is put back in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyChange {
    /// Which proxy; `none` removes the `proxy:` section and its password with it.
    #[serde(rename = "type")]
    pub kind: ProxyType,
    /// The proxy's host name or address.
    #[serde(default)]
    pub host: String,
    /// The proxy's port.
    #[serde(default)]
    pub port: u16,
    /// The user name to log in with; absent or empty for none.
    #[serde(default)]
    pub username: Option<String>,
    /// What to do with the stored password.
    pub password: PasswordChange,
}

impl ProxyChange {
    /// The setting this change leaves behind, given the one stored now: `Ok(None)` for no proxy,
    /// otherwise the submitted fields with the password [`PasswordChange`] resolves to. An empty user name
    /// or password is no user name or password, so the file never holds a blank one.
    ///
    /// Keeping a stored password is refused when the change names a different host or port
    /// ([`ProxyProblem::PasswordForNewAddress`]): the password was given for that address, and sending
    /// it to whatever a form now names would hand the login to a host nobody typed it for. A changed type
    /// or user name keeps it, and so does a change with no password stored.
    pub fn resolve(
        &self,
        stored: Option<&ProxySetting>,
    ) -> Result<Option<ProxySetting>, ProxyProblem> {
        if matches!(self.kind, ProxyType::None) {
            return Ok(None);
        }
        let mut setting = ProxySetting {
            kind: self.kind.clone(),
            host: self.host.clone(),
            port: self.port,
            username: self.username.clone().filter(|user| !user.is_empty()),
            password: None,
        };
        setting.password = match &self.password {
            PasswordChange::Keep => match stored {
                Some(stored) if stored.password.as_deref().is_some_and(|p| !p.is_empty()) => {
                    if !stored.same_address(&setting) {
                        return Err(ProxyProblem::PasswordForNewAddress);
                    }
                    stored.password.clone()
                }
                _ => None,
            },
            PasswordChange::Clear => None,
            PasswordChange::Set(password) => Some(password.clone()).filter(|p| !p.is_empty()),
        };
        Ok(Some(setting))
    }
}

/// What a proxy change does with the stored password. On the wire: `"keep"`, `"clear"` or
/// `{"set": "..."}`.
///
/// `Debug` prints a set password as `<redacted>`: a change that reaches a log line, a panic message or a
/// command's `Debug` must not carry the password out with it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PasswordChange {
    /// Keep whatever password is stored, including none.
    Keep,
    /// Remove the stored password.
    Clear,
    /// Store this password instead.
    Set(String),
}

impl std::fmt::Debug for PasswordChange {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PasswordChange::Keep => formatter.write_str("Keep"),
            PasswordChange::Clear => formatter.write_str("Clear"),
            PasswordChange::Set(_) => formatter.write_str("Set(<redacted>)"),
        }
    }
}

/// What is wrong with a submitted downloads section, one variant per thing a person can get wrong.
///
/// The variant is what a route answers with and [`message`](Self::message) is the line the surface
/// shows, so the refusal a person reads is decided here once rather than reworded per surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsProblem {
    /// A folder is a full path, but not inside a root this server may name.
    OutsideRoots,
    /// A folder is named by something other than its full path.
    NotAbsolute,
    /// The unfinished folder is the default folder, which would make it the same folder twice.
    UnfinishedIsDefault,
    /// The watch folder is one of the download folders, so a saved torrent would feed itself.
    WatchIsDownloads,
    /// The program is named by something other than its full path.
    ProgramNotAbsolute,
    /// Nothing to run at that path.
    NoProgram,
    /// The program is a Windows batch file, which is a shell script rather than a program to start.
    BatchFile,
    /// This surface may not change this setting: the server's own config file is where it lives.
    NotEditable,
    /// An alternative-limits schedule time is not a minute of the day: an hour past 23 or a minute
    /// past 59, which the `HH:MM` shape cannot name.
    BadClockTime,
    /// An alternative-limits schedule names no days, so its window can never open.
    NoDays,
    /// A ratio that is not a number from 0 to 9999.
    BadRatio,
    /// A seeding time that is not a whole number of minutes from 1 to 525600.
    BadSeedMinutes,
    /// A port that is not a number from 1 to 65535.
    BadPort,
    /// A maximum connections that is not a number from 2 to 10000.
    BadMaxConnections,
    /// A per-torrent limit that is not a number from 1 to the maximum connections.
    BadMaxPerTorrent,
    /// A network interface this machine does not have.
    NoSuchInterface,
    /// A blocklist source that is neither an absolute file path nor an `http` or `https` address
    /// (or one that carries a user name or password).
    BadBlocklistSource,
    /// A blocklist file that is not inside the server's allowed folders.
    BlocklistOutsideRoots,
    /// A disk cache that is not a number of MiB from 0 to [`MAX_CACHE_SIZE_MIB`].
    BadCacheSize,
}

impl SettingsProblem {
    /// The one line a person reads, in the plan's exact words.
    ///
    /// Product copy with no emoji and no em-dashes, and the same words on every surface: a refusal a
    /// person saw in the TUI should be the refusal they see in the browser.
    pub fn message(&self) -> &'static str {
        match self {
            SettingsProblem::OutsideRoots => "Choose a folder inside the server's allowed folders.",
            SettingsProblem::NotAbsolute => "Choose a folder by its full path.",
            SettingsProblem::UnfinishedIsDefault => {
                "The unfinished folder must be different from the default folder."
            }
            SettingsProblem::WatchIsDownloads => {
                "The watch folder must be different from the download folders."
            }
            SettingsProblem::ProgramNotAbsolute => "Name the program by its full path.",
            SettingsProblem::NoProgram => "No program at that path.",
            SettingsProblem::BatchFile => "Name a program, not a batch file.",
            SettingsProblem::NotEditable => "Set in the server's config file",
            // The same two sentences the config file gives for the same two mistakes, so a person
            // who gets refused in a browser reads the line they would have read in the file.
            SettingsProblem::BadClockTime => BAD_CLOCK_TIME,
            SettingsProblem::NoDays => NO_DAYS,
            SettingsProblem::BadRatio => "The ratio must be a number from 0 to 9999.",
            SettingsProblem::BadSeedMinutes => "The seeding time must be from 1 to 525600 minutes.",
            SettingsProblem::BadPort => "The port must be a number from 1 to 65535.",
            SettingsProblem::BadMaxConnections => "Maximum connections must be from 2 to 10000.",
            SettingsProblem::BadMaxPerTorrent => {
                "Connections per torrent must be from 1 to the maximum connections."
            }
            SettingsProblem::NoSuchInterface => "No such network interface on this machine.",
            SettingsProblem::BadBlocklistSource => "Write a file path or an http or https address.",
            SettingsProblem::BlocklistOutsideRoots => {
                "Choose a file inside the server's allowed folders."
            }
            SettingsProblem::BadCacheSize => "The disk cache must be from 0 to 16384 MiB.",
        }
    }
}

/// Whether a submitted alternative-limits section may be written, or which line to answer it with.
///
/// The rates need no rule - any KiB/s is a rate a person may mean, and 0 is unlimited - and neither
/// does the switch. The schedule does: a time must name a real minute of the day, and a day list
/// must name at least one day. The deserializer already refuses a time that is not `HH:MM` in a
/// body or the file; this catches the hour and minute an in-memory change - a TUI form's - carries,
/// and the empty list, which is a window that can never open rather than a window nobody meant to
/// close.
pub fn validate_alt_speed(change: &AltSpeedConfig) -> Result<(), SettingsProblem> {
    for time in [change.schedule.from, change.schedule.to] {
        if time.hour > 23 || time.minute > 59 {
            return Err(SettingsProblem::BadClockTime);
        }
    }
    if change.schedule.days.is_empty() {
        return Err(SettingsProblem::NoDays);
    }
    Ok(())
}

/// Whether a submitted seeding section may be written, or which line to answer it with.
///
/// The ratio is the one number in the section with an upper bound of its own: the plan's range is
/// 0 to 9999, and the engine accepts any finite non-negative number with no upper bound, so the
/// upper bound is this check's to make. Minutes must be a whole number of minutes of one year or
/// less - the plan's range - and a time of zero is refused rather than handed to the engine as a
/// limit that fires at once on every seed.
pub fn validate_seeding(change: &SeedingConfig) -> Result<(), SettingsProblem> {
    if let Some(ratio) = change.ratio
        && (!ratio.is_finite() || ratio < 0.0 || ratio > 9999.0)
    {
        return Err(SettingsProblem::BadRatio);
    }
    if let Some(minutes) = change.minutes
        && !(1..=525_600).contains(&minutes)
    {
        return Err(SettingsProblem::BadSeedMinutes);
    }
    Ok(())
}

impl DownloadsConfig {
    /// Makes this section say what a validated change says.
    ///
    /// The folders and the switch always come across - a change carries the whole section, and a
    /// surface that did not show one of them showed its value, so writing the value back changes
    /// nothing. `on_complete` is applied only when the change named it: a surface with no right to edit
    /// the program (see [`OnCompleteView::editable`]) leaves the key out, and the file's value survives
    /// the save of another field.
    ///
    /// Validation is [`validate_downloads`]'s job: this writes what it approved.
    pub fn apply(&mut self, change: &DownloadsChange) {
        self.unfinished_dir = change.unfinished_dir.clone();
        self.start_paused = change.start_paused;
        self.watch_dir = change.watch_dir.clone();
        if let Some(on_complete) = &change.on_complete {
            self.on_complete = on_complete.program.clone();
        }
    }
}

/// Whether a submitted connection section may be written, or which one line to answer it with.
///
/// The port is checked first: a port of 0 is refused even though a hand-edited file reads it as
/// "the operating system picks one", because a save that asked for it is a save that has to say
/// what it meant. The two limits come after, in the plan's own order, with the per-torrent limit
/// capped by the maximum: a torrent that may hold more peers than the run may hold at all is not a
/// pair of limits.
pub fn validate_connection(change: &ConnectionChange) -> Result<(), SettingsProblem> {
    if change.listen_port == 0 {
        return Err(SettingsProblem::BadPort);
    }
    if !(2..=10000).contains(&change.max_connections) {
        return Err(SettingsProblem::BadMaxConnections);
    }
    if change.max_connections_per_torrent < 1
        || change.max_connections_per_torrent > change.max_connections
    {
        return Err(SettingsProblem::BadMaxPerTorrent);
    }
    Ok(())
}

/// The one line a refused bind answers with: the port, and the reason the operating system gave,
/// cleaned and cut to the same bound every remote string gets.
pub fn port_not_free(port: u16, reason: &str) -> String {
    format!(
        "Can't listen on port {port}: {}",
        fbt::display_safe(reason, fbt::MAX_DISPLAY_CHARS)
    )
}

/// The port the engine is to listen on when this save lands, or `None` when nothing is to change:
/// the port moves only when the switch is off and either the number moved or the run is leaving a
/// random port.
///
/// The comparison is against the config as the engine runs it - the file's own value, not the
/// base's - because a test engine starts on `127.0.0.1:0` while the file names 6881, and a
/// limits-only save must not rebind the file's port on loopback.
pub fn port_change(old: (u16, &ConnectionConfig), new: (u16, &ConnectionConfig)) -> Option<u16> {
    (!new.1.random_port && (new.0 != old.0 || old.1.random_port)).then_some(new.0)
}

/// The base the network settings are derived over: the switches the save chose, and the port, when
/// the save moves one. The addresses are kept exactly as they are - the IP of each one is the one
/// the run started on (loopback in a test, wildcards in a run) and only the port changes.
pub fn next_base(base: &fbt::Settings, new: &ConnectionConfig, port: Option<u16>) -> fbt::Settings {
    let mut next = base.clone();
    next.enable_upnp = new.upnp;
    next.enable_natpmp = new.natpmp;
    if let Some(port) = port {
        for addr in next.listen_addrs.iter_mut() {
            addr.set_port(port);
        }
    }
    next
}

/// Whether a submitted downloads section may be written, or which one line to answer it with.
///
/// Every folder in it has to be given by its full path: a relative one means different things to the
/// run that saves it and the run that reads it back, which is the mistake
/// [`Config::resolve`](crate::Config::resolve) exists to keep out of a config file. It also has to be
/// inside one of the served folders, when the caller names them. Every folder is folded before any
/// of these comparisons - `.` dropped, `..` resolved against the directory before it, without asking
/// the filesystem - so `/srv/downloads/../etc` cannot pass itself as being under `/srv/downloads` and
/// `/srv/x/../d` cannot pass itself as a folder other than `/srv/d`; the server adds its own
/// canonical check on top of this one when it writes. Then the folders have to be three different
/// places: an unfinished folder that is the default folder splits nothing, and a watch folder that is
/// a download folder is a loop that adds a torrent, saves its `.torrent` in the same folder, and adds
/// it again.
///
/// A program, when the change names one, is a path to start: absolute, and a file that is really there.
/// On Windows it may not be a batch file, because Windows starts those through a shell and a person
/// naming one is asking for something the run does not exec.
///
/// `roots` is `None` for a run that drives its own engine, which serves no folders to anybody else and
/// therefore confines nothing; `Some` for a server, whose allowed folders are the whole point of its
/// `allowed_roots`.
pub fn validate_downloads(
    change: &DownloadsChange,
    roots: Option<&[PathBuf]>,
) -> Result<(), SettingsProblem> {
    // Fold every submitted folder first. A `PathBuf` comparison answers about the spelling, not the
    // folder, so the root list and the "different folder" rules all run on the folded paths or a `..`
    // walks round them. A relative folder is not a folder anybody served: it means "below whatever
    // directory this process was started in", which is the mistake `resolve` exists to keep out of a
    // config file.
    let default_dir = lexical_absolute(&change.default_dir).ok_or(SettingsProblem::NotAbsolute)?;
    let unfinished_dir = change
        .unfinished_dir
        .as_ref()
        .map(|dir| lexical_absolute(dir).ok_or(SettingsProblem::NotAbsolute))
        .transpose()?;
    let watch_dir = change
        .watch_dir
        .as_ref()
        .map(|dir| lexical_absolute(dir).ok_or(SettingsProblem::NotAbsolute))
        .transpose()?;
    for dir in [
        Some(&default_dir),
        unfinished_dir.as_ref(),
        watch_dir.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        if !inside_one_root(dir, roots) {
            return Err(SettingsProblem::OutsideRoots);
        }
    }
    if let Some(unfinished) = &unfinished_dir
        && unfinished == &default_dir
    {
        return Err(SettingsProblem::UnfinishedIsDefault);
    }
    if let Some(watch) = &watch_dir
        && (watch == &default_dir
            || unfinished_dir
                .as_ref()
                .is_some_and(|unfinished| watch == unfinished))
    {
        return Err(SettingsProblem::WatchIsDownloads);
    }
    if let Some(program) = change
        .on_complete
        .as_ref()
        .and_then(|on_complete| on_complete.program.as_ref())
    {
        if !program.is_absolute() {
            return Err(SettingsProblem::ProgramNotAbsolute);
        }
        // Before the existence check, so a batch file is refused for what it is even when nothing is
        // at that path: the person's mistake is the extension, not the location.
        if let Some(problem) = batch_problem(program) {
            return Err(problem);
        }
        if !program.is_file() {
            return Err(SettingsProblem::NoProgram);
        }
    }
    Ok(())
}

/// `path` as absolute components with `.` dropped and every `..` folded against the directory before
/// it, without touching the filesystem: `/srv/downloads/../etc` becomes `/srv/etc`, and `..` above the
/// root stays at the root because there is nowhere above it. `None` for a path that is not absolute.
///
/// Folding lexically is deliberate: the check is about what the person typed, and it has to answer the
/// same way for a folder that does not exist yet. A server canonicalises the folder it actually writes
/// into, which is where a symlink is caught, and that answer cannot depend on this one.
fn lexical_absolute(path: &Path) -> Option<PathBuf> {
    use std::path::Component;

    if !path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            // `pop` leaves a root alone, which is the right answer for `..` at the top of a path.
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

/// Whether an already-folded directory is one of the roots a server serves, compared by components
/// rather than by text so `/srv/downloads-wide` is not inside `/srv/downloads`. `None` roots is a run
/// driving its own engine, which serves no folders to anybody else and so confines nothing.
///
/// A root that is not absolute (a config the caller never resolved) matches nothing: it says nothing
/// about where this run's files are.
fn inside_one_root(dir: &Path, roots: Option<&[PathBuf]>) -> bool {
    roots.is_none_or(|roots| {
        roots
            .iter()
            .any(|root| lexical_absolute(root).is_some_and(|root| dir.starts_with(&root)))
    })
}

/// On Windows, a batch file is a problem; everywhere else the extension means nothing and the program
/// is whatever is at the path. The split is by platform because what a `.bat` *is* differs: Windows
/// starts one through a shell, and the run here starts a program directly.
#[cfg(windows)]
fn batch_problem(program: &Path) -> Option<SettingsProblem> {
    batch_file(program).then_some(SettingsProblem::BatchFile)
}

/// Everywhere a `.bat` is a file name like any other, so there is nothing to refuse on that account.
#[cfg(not(windows))]
fn batch_problem(_program: &Path) -> Option<SettingsProblem> {
    None
}

/// Whether `program`'s file name ends in a Windows batch file's extension, read case-insensitively
/// because Windows spells extensions whichever way it likes, and from the end of the name with any run of
/// trailing dots and spaces dropped.
///
/// The trimming is Windows' own: when it matches a name to a program to run it throws away a name's
/// trailing dots and spaces, so `notify.bat.` and `NOTIFY.BAT ` are that batch file to `cmd.exe` however
/// the person spelled them. Nothing before the end is trimmed - a space in the middle of a name is part
/// of the name, and `notify.bat.txt` is a text file with `.bat` in the middle of it.
///
/// `pub(crate)` rather than private to this module because [`crate::downloads`] asks the same question
/// before it starts a program, and a rule about what a file *is* that two places answer differently is
/// two rules.
pub(crate) fn batch_file(program: &Path) -> bool {
    let Some(name) = program
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
    else {
        return false;
    };
    let name = name.trim_end_matches(['.', ' ']);
    name.ends_with(".bat") || name.ends_with(".cmd")
}

#[cfg(test)]
mod tests {
    use super::{
        AdvancedView, AltSpeedConfig, ConnectionChange, ConnectionView, DownloadsChange,
        DownloadsConfig, DownloadsView, Encryption, ForcedOff, OnCompleteSet, OnCompleteView,
        PasswordChange, PasswordStorage, PrivacyView, ProxyChange, ProxyView, SettingsProblem,
        SettingsView, UpdatesView, batch_file, next_base, port_change, port_not_free, privacy_base,
        validate_alt_speed, validate_connection, validate_downloads, validate_privacy,
        validate_seeding,
    };
    use crate::client::LiveLimits;
    use crate::config::PrivacyConfig;
    use crate::config::{ClockTime, ConnectionConfig, Day, Schedule};
    use crate::config::{SeedAction, SeedingConfig};
    use crate::interfaces::Interface;
    use crate::proxy::{ProxyProblem, ProxySetting, ProxyType};
    use crate::scratch::ScratchDir;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// On Windows a path without a drive letter is not absolute, so tests build absolute paths this way.
    fn abs(p: &str) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(format!("C:{p}"))
        } else {
            PathBuf::from(p)
        }
    }

    /// The four keys a surface always sends, with the program left to the caller: the shape a change
    /// arrives in, spelled once for these tests.
    fn change(
        default_dir: &Path,
        unfinished_dir: Option<&Path>,
        watch_dir: Option<&Path>,
        program: Option<&Path>,
    ) -> DownloadsChange {
        DownloadsChange {
            default_dir: default_dir.to_path_buf(),
            unfinished_dir: unfinished_dir.map(Path::to_path_buf),
            start_paused: false,
            watch_dir: watch_dir.map(Path::to_path_buf),
            on_complete: program.map(|program| OnCompleteSet {
                program: Some(program.to_path_buf()),
            }),
        }
    }

    /// Each thing a person can get wrong about the downloads section, refused with the plan's exact
    /// line. `roots` is `None` for a run driving its own engine and `Some` for a server, whose allowed
    /// folders every submitted folder has to be inside.
    #[test]
    fn validate_refuses_each_problem() {
        let dir = ScratchDir::new("settings_validate");
        let root = dir.path().join("share");
        fs::create_dir(&root).expect("make the root the server serves");
        let program = dir.path().join("notify");
        fs::write(&program, "a program\n").expect("write the program to run");

        let default_dir = root.join("downloads");
        let unfinished = root.join("incomplete");
        let watch = root.join("watch");
        let roots = [root.clone()];

        let refused =
            |change: &DownloadsChange, roots: Option<&[PathBuf]>, problem: SettingsProblem| {
                assert_eq!(
                    validate_downloads(change, roots),
                    Err(problem),
                    "{problem:?} is what a change of {change:?} gets"
                );
                assert!(!problem.message().is_empty(), "{problem:?} says something");
            };

        // Nothing wrong with it: three different folders under the one root, and a real program.
        let good = change(
            &default_dir,
            Some(&unfinished),
            Some(&watch),
            Some(&program),
        );
        assert_eq!(
            validate_downloads(&good, Some(&roots)),
            Ok(()),
            "three folders inside the served root, with a program that exists"
        );
        assert_eq!(
            validate_downloads(&good, None),
            Ok(()),
            "and a run with its own engine is confined to nothing"
        );
        // Nothing optional set either: the default folder and no program is a section on its own.
        assert_eq!(
            validate_downloads(&change(&default_dir, None, None, None), Some(&roots)),
            Ok(()),
            "the default folder alone is a whole section"
        );
        // `null` for the program is a choice, not a missing key: run nothing.
        let cleared = DownloadsChange {
            on_complete: Some(OnCompleteSet { program: None }),
            ..good.clone()
        };
        assert_eq!(
            validate_downloads(&cleared, Some(&roots)),
            Ok(()),
            "clearing the program is always allowed"
        );

        refused(
            &change(
                &default_dir,
                Some(&default_dir),
                Some(&watch),
                Some(&program),
            ),
            None,
            SettingsProblem::UnfinishedIsDefault,
        );
        refused(
            &change(&default_dir, None, Some(&default_dir), Some(&program)),
            None,
            SettingsProblem::WatchIsDownloads,
        );
        refused(
            &change(
                &default_dir,
                Some(&unfinished),
                Some(&unfinished),
                Some(&program),
            ),
            None,
            SettingsProblem::WatchIsDownloads,
        );
        // A folder outside the one folder this server may name.
        refused(
            &change(&abs("/not-under-the-root/downloads"), None, None, None),
            Some(&roots),
            SettingsProblem::OutsideRoots,
        );
        refused(
            &change(
                &default_dir,
                Some(&abs("/elsewhere/incomplete")),
                None,
                None,
            ),
            Some(&roots),
            SettingsProblem::OutsideRoots,
        );
        // A `..` that walks out of the root has to be folded before it is compared, or
        // `/share/../outside` passes itself as being under `/share`.
        refused(
            &change(
                &default_dir,
                Some(&root.join("..").join("outside")),
                None,
                None,
            ),
            Some(&roots),
            SettingsProblem::OutsideRoots,
        );
        refused(
            &change(
                &default_dir,
                None,
                Some(&root.join("share/../../outside")),
                None,
            ),
            Some(&roots),
            SettingsProblem::OutsideRoots,
        );
        // A folder the run cannot root anywhere: relative means "below whatever the process was
        // started in", which is not a folder anybody served, and the person spelling it relative has
        // not chosen to be outside a root list, so the line they get is about the spelling.
        refused(
            &change(Path::new("dl/downloads"), None, None, None),
            None,
            SettingsProblem::NotAbsolute,
        );
        refused(
            &change(&default_dir, Some(Path::new("incomplete")), None, None),
            Some(&roots),
            SettingsProblem::NotAbsolute,
        );
        // The program: named by something other than a full path, and named at a path with nothing
        // there.
        refused(
            &change(&default_dir, None, None, Some(Path::new("notify"))),
            None,
            SettingsProblem::ProgramNotAbsolute,
        );
        refused(
            &change(&default_dir, None, None, Some(&dir.path().join("gone"))),
            None,
            SettingsProblem::NoProgram,
        );
        // A directory is not a program either.
        refused(
            &change(&default_dir, None, None, Some(&root)),
            None,
            SettingsProblem::NoProgram,
        );

        // The lines a person reads, in the plan's words.
        assert_eq!(
            SettingsProblem::OutsideRoots.message(),
            "Choose a folder inside the server's allowed folders."
        );
        assert_eq!(
            SettingsProblem::NotAbsolute.message(),
            "Choose a folder by its full path."
        );
        assert_eq!(
            SettingsProblem::UnfinishedIsDefault.message(),
            "The unfinished folder must be different from the default folder."
        );
        assert_eq!(
            SettingsProblem::WatchIsDownloads.message(),
            "The watch folder must be different from the download folders."
        );
        assert_eq!(
            SettingsProblem::ProgramNotAbsolute.message(),
            "Name the program by its full path."
        );
        assert_eq!(
            SettingsProblem::NoProgram.message(),
            "No program at that path."
        );
        assert_eq!(
            SettingsProblem::NotEditable.message(),
            "Set in the server's config file"
        );
    }

    /// `/srv/x/../d` and `/srv/d` are two spellings of one folder, and a `PathBuf` comparison answers
    /// about the spelling, not the folder: a person who sets the unfinished folder one `..` away from
    /// the default would keep every torrent's files in the folder they are supposed to be moved out
    /// of, and the check would never notice.
    #[test]
    fn validate_unfinished_equal_after_dotdot_is_refused() {
        let outcome = validate_downloads(
            &change(
                &abs("/srv/d"),
                Some(&abs("/srv/x/../d")),
                None,
                Some(&abs("/usr/bin/tool")),
            ),
            None,
        );
        assert_eq!(
            outcome,
            Err(SettingsProblem::UnfinishedIsDefault),
            "/srv/x/../d is the folder the default already names"
        );
    }

    /// The same spelling trick against the watch folder: spelled with a `..` that walks back, the
    /// watch folder is still the default folder, or still the unfinished one, and a torrent saved
    /// there re-enters the engine that was watching for it.
    #[test]
    fn validate_watch_equal_after_dotdot_is_refused() {
        let outcome = validate_downloads(
            &change(
                &abs("/srv/d"),
                Some(&abs("/srv/x/../e")),
                Some(&abs("/srv/x/../d")),
                Some(&abs("/usr/bin/tool")),
            ),
            None,
        );
        assert_eq!(
            outcome,
            Err(SettingsProblem::WatchIsDownloads),
            "the watch folder spelled with a `..` is the default folder"
        );
        let outcome = validate_downloads(
            &change(
                &abs("/srv/d"),
                Some(&abs("/srv/x/e")),
                Some(&abs("/srv/x/e/../e")),
                Some(&abs("/usr/bin/tool")),
            ),
            None,
        );
        assert_eq!(
            outcome,
            Err(SettingsProblem::WatchIsDownloads),
            "and the same trick against the unfinished folder"
        );
    }

    /// A relative folder means "below whatever directory the process was started in", which is a
    /// different folder on every machine, and it is the spelling that is wrong whether or not a
    /// server has a list of allowed folders to be inside: a person running their own engine has
    /// never seen such a list, and telling them about it would send them looking for a setting that
    /// is not the one they got wrong.
    #[test]
    fn validate_relative_folder_is_not_absolute() {
        let outcome = validate_downloads(
            &change(
                Path::new("Downloads/Shows"),
                None,
                None,
                Some(&abs("/usr/bin/tool")),
            ),
            None,
        );
        let problem = outcome.expect_err("a relative folder is not a folder this run can name");
        assert_eq!(problem, SettingsProblem::NotAbsolute);
        assert_eq!(problem.message(), "Choose a folder by its full path.");

        // A run on a server refuses the same folder the same way: what it fails is the spelling, not
        // the list, and the root-list line is for folders that are full paths going outside it.
        let roots = [abs("/srv")];
        assert_eq!(
            validate_downloads(
                &change(
                    Path::new("Downloads/Shows"),
                    None,
                    None,
                    Some(&abs("/usr/bin/tool")),
                ),
                Some(&roots),
            ),
            Err(SettingsProblem::NotAbsolute),
            "the list is not what the relative path fails"
        );
    }

    /// Windows starts a `.bat` through a shell, so one is not a program this run can start: refused
    /// whatever case it is spelled in, and whatever which of the two extensions it uses. The refusal
    /// comes before the existence check, because the mistake is the kind of file, not where it is.
    #[cfg(windows)]
    #[test]
    fn validate_refuses_batch_files() {
        let dir = ScratchDir::new("settings_batch_files");
        for name in ["nightly.bat", "NIGHTLY.BAT", "nightly.Cmd"] {
            let submitted = change(
                &dir.path().join("downloads"),
                None,
                None,
                Some(&dir.path().join(name)),
            );
            assert_eq!(
                validate_downloads(&submitted, None),
                Err(SettingsProblem::BatchFile),
                "`{name}` is a shell script, not a program to start"
            );
        }
        assert_eq!(
            SettingsProblem::BatchFile.message(),
            "Name a program, not a batch file."
        );
    }

    /// The extension test is the same question on every host - a batch file is a batch file, and
    /// Windows spells the extension whichever way it likes - but only Windows refuses one: on Linux or
    /// macOS a `.bat` is an executable file like any other, and refusing it would turn a person's
    /// program into a mistake the settings screen cannot explain.
    #[test]
    fn batch_file_rule_applies_on_windows_only() {
        assert!(
            batch_file(Path::new("/usr/local/bin/Run.CMD")),
            "an upper-case `.cmd` is still a batch file"
        );
        assert!(
            batch_file(Path::new("/usr/local/bin/nightly.bat")),
            "so is a lower-case `.bat`"
        );
        assert!(
            batch_file(Path::new("nightly.BAT")),
            "and the test is on the file name, not on a whole path"
        );
        assert!(
            !batch_file(Path::new("/usr/local/bin/notify")),
            "a program with no extension is not one"
        );
        assert!(
            !batch_file(Path::new("/usr/local/bin/rotate.sh")),
            "and neither is a script of another kind"
        );

        let dir = ScratchDir::new("settings_batch_rule");
        let program = dir.path().join("nightly.bat");
        fs::write(&program, "a script\n").expect("write a .bat file");
        let submitted = change(&dir.path().join("downloads"), None, None, Some(&program));
        if cfg!(windows) {
            assert_eq!(
                validate_downloads(&submitted, None),
                Err(SettingsProblem::BatchFile),
                "Windows refuses the batch file it has to refuse"
            );
        } else {
            assert_eq!(
                validate_downloads(&submitted, None),
                Ok(()),
                "this host runs a .bat as a program like any other"
            );
        }
    }

    /// Windows drops trailing dots and spaces when it matches a name to a program to run, so `notify.bat.`
    /// and `NOTIFY.BAT ` are batch files to `cmd.exe` however the person spelled them. The trimming is
    /// only ever from the end of the name: everything before it is the name itself.
    #[test]
    fn batch_file_rule_reads_trailing_dots_and_spaces() {
        assert!(
            batch_file(Path::new("/srv/hooks/notify.bat.")),
            "a name that ends in a dot is that name without the dot to Windows"
        );
        assert!(
            batch_file(Path::new("NOTIFY.BAT ")),
            "and so is one that ends in a space, spelled whichever way"
        );
        assert!(
            batch_file(Path::new("/srv/hooks/run.cmd... ")),
            "a run of dots and spaces at the end hides the extension behind it"
        );
        assert!(
            batch_file(Path::new("/srv/hooks/notify .bat")),
            "a space in the middle of a name is part of the name, not a reason it is not a batch file"
        );
        assert!(
            !batch_file(Path::new("/srv/hooks/notify.bat.txt")),
            "but only from the end: this is a text file with `.bat` in the middle of its name"
        );
        assert!(
            !batch_file(Path::new("/srv/hooks/...")),
            "and a name that is nothing but dots is not a batch file either"
        );
    }

    /// A change that leaves `on_complete` out keeps the program the config has. That is what a web UI
    /// on a server sends when it saves the folders and the switch, and a save that read "I cannot edit
    /// this" as "set it to nothing" would empty the field on the first save of an unrelated one.
    #[test]
    fn change_without_on_complete_keeps_it() {
        let kept = PathBuf::from("/usr/local/bin/notify");
        let mut downloads = DownloadsConfig {
            unfinished_dir: Some(PathBuf::from("/srv/incomplete")),
            start_paused: false,
            watch_dir: None,
            on_complete: Some(kept.clone()),
        };
        let left_out = DownloadsChange {
            default_dir: PathBuf::from("/srv/downloads"),
            unfinished_dir: Some(PathBuf::from("/srv/incomplete")),
            start_paused: true,
            watch_dir: Some(PathBuf::from("/srv/watch")),
            on_complete: None,
        };

        downloads.apply(&left_out);
        assert_eq!(
            downloads.on_complete,
            Some(kept.clone()),
            "leaving the program out keeps the one the config has"
        );
        assert!(
            downloads.start_paused,
            "the switch the form showed is applied"
        );
        assert_eq!(
            downloads.watch_dir,
            Some(PathBuf::from("/srv/watch")),
            "and so are the folders it showed"
        );

        let named = DownloadsChange {
            on_complete: Some(OnCompleteSet {
                program: Some(PathBuf::from("/usr/local/bin/tell")),
            }),
            ..left_out.clone()
        };
        downloads.apply(&named);
        assert_eq!(
            downloads.on_complete,
            Some(PathBuf::from("/usr/local/bin/tell")),
            "naming a program sets it"
        );

        let cleared = DownloadsChange {
            on_complete: Some(OnCompleteSet { program: None }),
            ..left_out.clone()
        };
        downloads.apply(&cleared);
        assert_eq!(
            downloads.on_complete, None,
            "naming the key with no program clears it"
        );
    }

    /// A name the machine does not have is refused with the plan's line; any interface (`None`) and a
    /// name the list has are taken.
    #[test]
    fn validate_privacy_refuses_an_unknown_interface() {
        let list = vec![Interface {
            name: "wg0".to_string(),
            addresses: vec!["10.0.0.2".parse().expect("an address")],
        }];
        let named = |name: Option<&str>| PrivacyConfig {
            interface: name.map(str::to_string),
            ..PrivacyConfig::default()
        };
        assert_eq!(validate_privacy(&named(None), &list, None), Ok(()));
        assert_eq!(validate_privacy(&named(Some("wg0")), &list, None), Ok(()));
        assert_eq!(
            validate_privacy(&named(Some("tun9")), &list, None),
            Err(SettingsProblem::NoSuchInterface)
        );
        assert_eq!(
            SettingsProblem::NoSuchInterface.message(),
            "No such network interface on this machine."
        );
    }

    /// The interface this run is already bound to is kept while it is away, so the rest of the section
    /// can be saved without unbinding; another name the machine does not have is still refused.
    #[test]
    fn the_bound_interface_is_kept_while_it_is_away() {
        let list: Vec<Interface> = Vec::new();
        let named = |name: &str| PrivacyConfig {
            interface: Some(name.to_string()),
            dht: false,
            ..PrivacyConfig::default()
        };
        assert_eq!(validate_privacy(&named("wg0"), &list, Some("wg0")), Ok(()));
        assert_eq!(
            validate_privacy(&named("tun9"), &list, Some("wg0")),
            Err(SettingsProblem::NoSuchInterface)
        );
        assert_eq!(
            validate_privacy(&named("wg0"), &list, None),
            Err(SettingsProblem::NoSuchInterface)
        );
    }

    /// A privacy save moves the three switches in the base and nothing else: not the limits, not the
    /// encryption, not the forwarding switches, and never the binding.
    #[test]
    fn privacy_base_moves_only_the_three_switches() {
        let mut base = fbt::Settings::default();
        base.max_peers_global = 77;
        base.enable_upnp = false;
        let privacy = PrivacyConfig {
            dht: false,
            pex: false,
            lsd: false,
            interface: Some("wg0".to_string()),
            blocklist: None,
        };
        let next = privacy_base(&base, &privacy);
        assert!(!next.dht_enabled && !next.pex_enabled && !next.enable_lsd);
        assert_eq!(next.max_peers_global, 77);
        assert_eq!(next.encryption, base.encryption);
        assert!(!next.enable_upnp);
        assert_eq!(next.bind, None);
    }

    /// The view's JSON shape, which is also the shape `GET /api/v1/settings` answers and the shape a
    /// remote screen parses: snake_case names, the limits under `speed`, the program under
    /// `downloads.on_complete`. A field renamed here is a web page reading `undefined`, so the shape is
    /// written down here as a test.
    #[test]
    fn settings_view_json_shape() {
        let view = SettingsView {
            speed: LiveLimits {
                download_kib: 100,
                upload_kib: 0,
                active_downloads: Some(2),
                active_seeds: None,
                active_total: Some(9),
            },
            downloads: DownloadsView {
                default_dir: PathBuf::from("/srv/downloads/alice"),
                unfinished_dir: Some(PathBuf::from("/srv/incomplete/alice")),
                start_paused: true,
                watch_dir: None,
                on_complete: OnCompleteView {
                    program: Some(PathBuf::from("/usr/local/bin/notify")),
                    editable: false,
                },
                watch_problem: Some("No watch folder at that path.".to_string()),
                on_complete_problem: None,
            },
            proxy: ProxyView::default(),
            alt_speed: AltSpeedConfig {
                download_kib: 1024,
                upload_kib: 256,
                active: true,
                schedule: Schedule {
                    enabled: true,
                    from: ClockTime {
                        hour: 22,
                        minute: 0,
                    },
                    to: ClockTime { hour: 6, minute: 0 },
                    days: vec![Day::Mon, Day::Tue, Day::Wed, Day::Thu, Day::Fri],
                },
            },
            seeding: SeedingConfig {
                ratio: Some(2.5),
                minutes: Some(90),
                action: SeedAction::Remove,
            },
            connection: ConnectionView {
                listen_port: 7946,
                port_in_use: Some(6881),
                random_port: false,
                upnp: true,
                natpmp: false,
                max_connections: 100,
                max_connections_per_torrent: 20,
                encryption: Encryption::Forced,
                incoming_off_for_proxy: true,
            },
            privacy: PrivacyView {
                interface: Some("wg0".to_string()),
                interface_up: Some(false),
                forced_off: ForcedOff {
                    dht: true,
                    pex: false,
                    lsd: true,
                },
                interfaces: vec!["lo0".to_string(), "wg0".to_string()],
                ..PrivacyView::default()
            },
            advanced: AdvancedView {
                cache_size_mib: 64,
                recheck_on_completion: true,
                preallocate: false,
            },
            updates: None,
        };

        let json = serde_json::to_value(&view).expect("a view is JSON");
        assert_eq!(json["advanced"]["cache_size_mib"], 64, "{json}");
        assert_eq!(json["advanced"]["recheck_on_completion"], true, "{json}");
        assert_eq!(json["advanced"]["preallocate"], false, "{json}");
        assert_eq!(json["privacy"]["interface"], "wg0", "{json}");
        assert_eq!(json["privacy"]["interface_up"], false, "{json}");
        assert_eq!(json["privacy"]["forced_off"]["dht"], true, "{json}");
        assert_eq!(json["privacy"]["interfaces"][1], "wg0", "{json}");
        assert_eq!(json["privacy"]["blocklist_state"]["ranges"], 0, "{json}");
        assert_eq!(
            json["privacy"]["blocklist"],
            serde_json::Value::Null,
            "{json}"
        );
        assert_eq!(
            json["downloads"]["on_complete"]["editable"], false,
            "a server's program is set in its own config file: {json}"
        );
        assert_eq!(
            json["speed"]["download_kib"], 100,
            "the running limits are under `speed`, in KiB/s: {json}"
        );
        assert_eq!(
            json["speed"]["active_seeds"],
            serde_json::Value::Null,
            "an unlimited queue count is null, as it is in config.yaml: {json}"
        );
        assert_eq!(
            json["downloads"]["default_dir"], "/srv/downloads/alice",
            "the folders are absolute paths in plain text: {json}"
        );
        assert_eq!(
            json["downloads"]["on_complete"]["program"], "/usr/local/bin/notify",
            "the program is under the section it belongs to: {json}"
        );
        assert_eq!(
            json["downloads"]["watch_problem"], "No watch folder at that path.",
            "a problem travels with the field it is about: {json}"
        );
        assert_eq!(
            json["downloads"]["on_complete_problem"],
            serde_json::Value::Null,
            "and an absent one is null rather than missing: {json}"
        );
        assert_eq!(
            json["alt_speed"]["active"], true,
            "the switch is a plain boolean under its own section: {json}"
        );
        assert_eq!(
            json["alt_speed"]["download_kib"], 1024,
            "the alternative rates are KiB/s like the normal pair: {json}"
        );
        assert_eq!(
            json["alt_speed"]["schedule"]["from"], "22:00",
            "the window reads as `HH:MM` on the wire, the way it does in config.yaml: {json}"
        );
        assert_eq!(
            json["alt_speed"]["schedule"]["days"],
            serde_json::json!(["mon", "tue", "wed", "thu", "fri"]),
            "the days carry the same lowercase names the config file uses: {json}"
        );
        assert_eq!(
            json["seeding"]["action"], "remove",
            "the action is a plain lowercase word under its own section: {json}"
        );
        assert_eq!(
            json["seeding"]["ratio"], 2.5,
            "the ratio is a plain number, the way the engine reads it: {json}"
        );
        assert_eq!(
            json["seeding"]["minutes"], 90,
            "the minutes are a plain whole number: {json}"
        );
        assert_eq!(
            json["connection"]["listen_port"], 7946,
            "the port is a plain number under its own section: {json}"
        );
        assert_eq!(
            json["connection"]["port_in_use"], 6881,
            "the port the engine is on is beside the one the file holds: {json}"
        );
        assert_eq!(
            json["connection"]["encryption"], "forced",
            "the encryption is a plain lowercase word under its own section: {json}"
        );
        assert_eq!(
            json["connection"]["incoming_off_for_proxy"], true,
            "the proxy rule's own answer is a plain boolean: {json}"
        );

        // The same view reads back as itself: this is the wire shape the backends parse, not only the
        // one they write.
        let again: SettingsView =
            serde_json::from_value(serde_json::to_value(&view).expect("a view is JSON"))
                .expect("the same shape reads back");
        assert_eq!(again, view, "the view round-trips through JSON");

        // The change that goes back the other way, and the one key that may be absent.
        let change = DownloadsChange {
            default_dir: PathBuf::from("/srv/downloads/alice"),
            unfinished_dir: None,
            start_paused: false,
            watch_dir: Some(PathBuf::from("/srv/watch/alice")),
            on_complete: None,
        };
        let json = serde_json::to_value(&change).expect("a change is JSON");
        assert!(
            json.get("on_complete").is_none(),
            "absent means keep the program, so no key is written for it: {json}"
        );

        let cleared = DownloadsChange {
            on_complete: Some(OnCompleteSet { program: None }),
            ..change.clone()
        };
        let json = serde_json::to_value(&cleared).expect("a change is JSON");
        assert_eq!(
            json["on_complete"]["program"],
            serde_json::Value::Null,
            "an explicit null program means run nothing: {json}"
        );
        let again: DownloadsChange =
            serde_json::from_value(serde_json::to_value(&cleared).expect("a change is JSON"))
                .expect("the same shape reads back");
        assert_eq!(
            again, cleared,
            "a cleared program reads back as a cleared program"
        );
    }

    /// An answer without the `updates` field is a server from before the section: it reads as `None`,
    /// which is not an answer of "never answered" but no question, no section and no dot.
    #[test]
    fn an_older_servers_answer_has_no_updates_section() {
        let older = serde_json::json!({
            "speed": {
                "download_kib": 0,
                "upload_kib": 0,
                "active_downloads": null,
                "active_seeds": null,
                "active_total": null,
            },
            "downloads": {
                "default_dir": "/srv/downloads/alice",
                "unfinished_dir": null,
                "start_paused": false,
                "watch_dir": null,
                "on_complete": { "program": null, "editable": false },
                "watch_problem": null,
                "on_complete_problem": null,
            },
        });
        let view: SettingsView =
            serde_json::from_value(older).expect("an older server's answer still reads");
        assert_eq!(
            view.updates, None,
            "no `updates` field is no section, not an unanswered one"
        );
    }

    /// The Updates section reads and writes its three fields, with `check` and `available` as `null`
    /// when they are `None`: the shape the spec's JSON shows.
    #[test]
    fn the_updates_section_reads_and_writes_its_three_fields() {
        let json = serde_json::json!({
            "check": null,
            "version": "0.5.8",
            "available": null,
        });
        let updates: UpdatesView = serde_json::from_value(json.clone()).expect("the shape reads");
        assert_eq!(
            updates,
            UpdatesView {
                check: None,
                version: "0.5.8".to_owned(),
                available: None,
            },
            "null is never answered and nothing known"
        );
        assert_eq!(
            serde_json::to_value(&updates).expect("the section is JSON"),
            json,
            "the section writes back as nulls, never left out"
        );

        let known = serde_json::json!({
            "check": true,
            "version": "0.5.8",
            "available": {
                "version": "0.6.0",
                "url": "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0",
            },
        });
        let updates: UpdatesView = serde_json::from_value(known.clone()).expect("the shape reads");
        assert_eq!(
            updates.available,
            Some(crate::update::Available {
                version: "0.6.0".to_owned(),
                url: "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0"
                    .to_owned(),
            }),
            "the known update carries its version and its page"
        );
        assert_eq!(
            serde_json::to_value(&updates).expect("the section is JSON"),
            known,
            "the answered section writes back exactly"
        );
    }

    /// The connection section's refusals, in the plan's own words, and the order the checks run in:
    /// the port, then the maximum, then the per-torrent limit capped by it.
    #[test]
    fn validate_connection_refuses_a_port_zero_and_out_of_range_limits() {
        let change = ConnectionChange {
            listen_port: 0,
            random_port: false,
            upnp: true,
            natpmp: true,
            max_connections: 100,
            max_connections_per_torrent: 10,
            encryption: Encryption::Preferred,
        };
        assert_eq!(
            validate_connection(&change),
            Err(SettingsProblem::BadPort),
            "a port of zero is refused with the port's own line"
        );
        assert_eq!(
            SettingsProblem::BadPort.message(),
            "The port must be a number from 1 to 65535."
        );

        let change = ConnectionChange {
            listen_port: 6881,
            max_connections: 1,
            ..change.clone()
        };
        assert_eq!(
            validate_connection(&change),
            Err(SettingsProblem::BadMaxConnections),
            "a maximum below the plan's floor is refused with the maximum's own line"
        );
        assert_eq!(
            SettingsProblem::BadMaxConnections.message(),
            "Maximum connections must be from 2 to 10000."
        );

        let change = ConnectionChange {
            listen_port: 6881,
            max_connections: 10001,
            ..change.clone()
        };
        assert_eq!(
            validate_connection(&change),
            Err(SettingsProblem::BadMaxConnections),
            "a maximum past the plan's ceiling is refused the same way"
        );

        let change = ConnectionChange {
            listen_port: 6881,
            max_connections: 100,
            max_connections_per_torrent: 0,
            ..change.clone()
        };
        assert_eq!(
            validate_connection(&change),
            Err(SettingsProblem::BadMaxPerTorrent),
            "a per-torrent limit of zero is refused with the per-torrent limit's own line"
        );
        assert_eq!(
            SettingsProblem::BadMaxPerTorrent.message(),
            "Connections per torrent must be from 1 to the maximum connections."
        );

        let change = ConnectionChange {
            listen_port: 6881,
            max_connections: 100,
            max_connections_per_torrent: 101,
            ..change.clone()
        };
        assert_eq!(
            validate_connection(&change),
            Err(SettingsProblem::BadMaxPerTorrent),
            "a per-torrent limit above the maximum is refused the same way"
        );

        // The one case the engine refuses as well: an equal pair is the plan's ceiling, not a refusal.
        let change = ConnectionChange {
            listen_port: 6881,
            max_connections: 2,
            max_connections_per_torrent: 2,
            ..change.clone()
        };
        assert_eq!(validate_connection(&change), Ok(()));
    }

    /// The base a connection save derives the network over: the switches the save chose, and the port
    /// only when the save moves one. The addresses keep their own IP - loopback in a test, wildcards
    /// in a run - and only the port changes.
    #[test]
    fn next_base_moves_the_switches_and_the_port_only_when_the_port_changes() {
        let mut base = fbt::Settings::default();
        base.listen_addrs = vec!["127.0.0.1:0".parse().expect("a loopback listen address")];
        base.enable_upnp = true;
        base.enable_natpmp = true;
        let new = ConnectionConfig {
            random_port: false,
            upnp: false,
            natpmp: false,
            ..ConnectionConfig::default()
        };

        // No port change: the addresses keep their port, and the switches move.
        let next = next_base(&base, &new, None);
        assert!(!next.enable_upnp);
        assert!(!next.enable_natpmp);
        assert_eq!(
            next.listen_addrs[0].port(),
            0,
            "the port the base holds is kept when the save moves none"
        );

        // A port change: the addresses keep their IP and only the port moves.
        let next = next_base(&base, &new, Some(6881));
        assert_eq!(next.listen_addrs[0].port(), 6881);
        assert_eq!(
            next.listen_addrs[0].ip(),
            "127.0.0.1".parse::<std::net::IpAddr>().expect("loopback"),
            "the IP the run started on is kept"
        );

        // The base is not mutated: the caller keeps the value it started with.
        assert!(base.enable_upnp);
        assert_eq!(base.listen_addrs[0].port(), 0);
    }

    /// The port a save moves, or none: the port moves only when the switch is off and either the
    /// number moved or the run was on a drawn port.
    #[test]
    fn port_change_moves_the_port_only_when_it_is_asked_to() {
        let config = ConnectionConfig::default();
        let new = ConnectionConfig {
            random_port: false,
            ..config
        };

        // The same number, both off: nothing moves.
        assert_eq!(port_change((6881, &config), (6881, &new)), None);
        // A moved number: the new number moves.
        assert_eq!(port_change((6881, &config), (7946, &new)), Some(7946));
        // A run leaving a drawn port: the number moves.
        let drawn = ConnectionConfig {
            random_port: true,
            ..config
        };
        assert_eq!(
            port_change((6881, &drawn), (7946, &new)),
            Some(7946),
            "a drawn port the run leaves is applied at once"
        );
        // Turning the switch on keeps the engine's port until the next start: nothing moves.
        let drawn_on = ConnectionConfig {
            random_port: true,
            ..config
        };
        assert_eq!(port_change((6881, &config), (6881, &drawn_on)), None);
    }

    /// The refusal line for a port that will not bind: the port, and the reason the operating system
    /// gave, cleaned and cut to the bound every remote string gets.
    #[test]
    fn a_hostile_bind_reason_is_display_safe() {
        let reason = "127.0.0.1:6881: Address already in use (os error 48)";
        assert_eq!(
            port_not_free(6881, reason),
            "Can't listen on port 6881: 127.0.0.1:6881: Address already in use (os error 48)"
        );

        // Control characters and escape sequences are gone, the way every remote string is.
        let hostile = "a\u{1b}[31mred\u{1b}[0m b\u{202e}c\nd";
        let line = port_not_free(6881, hostile);
        assert!(
            !line.contains('\u{1b}') && !line.contains('\u{202e}') && !line.contains('\n'),
            "the line is display-safe: {line:?}"
        );

        // A very long reason is cut, not filled.
        let long = "x".repeat(10_000);
        let line = port_not_free(6881, &long);
        assert!(
            line.chars().count()
                < long.chars().count() + "Can't listen on port 6881: ".chars().count(),
            "the line is cut to the bound: {}",
            line.chars().count()
        );
        assert!(
            line.chars().count() <= "Can't listen on port 6881: ".len() + fbt::MAX_DISPLAY_CHARS,
            "the reason is cut to the display bound: {}",
            line.chars().count()
        );
        assert!(
            line.starts_with("Can't listen on port 6881: "),
            "the line names the port: {line}"
        );
    }

    /// The alternative section's refusals, in the plan's own words, and the shape a valid section
    /// passes with. What this check exists for is the day list: a window that names no days is a
    /// window that can never open, which is not what saving a schedule means. A time that is not
    /// `HH:MM` never reaches here from a file or a body (the parser refuses it there), so the
    /// range arm below is what an in-memory change - a TUI form's - gets refused by.
    #[test]
    fn validate_alt_speed_refuses_no_days_and_a_time_that_is_not_a_minute() {
        let ok = AltSpeedConfig {
            download_kib: 1024,
            upload_kib: 0,
            active: false,
            schedule: Schedule {
                enabled: true,
                from: ClockTime {
                    hour: 22,
                    minute: 0,
                },
                to: ClockTime { hour: 6, minute: 0 },
                days: vec![Day::Fri],
            },
        };
        assert_eq!(
            validate_alt_speed(&ok),
            Ok(()),
            "a Friday night window is a schedule"
        );

        let no_days = AltSpeedConfig {
            schedule: Schedule {
                days: Vec::new(),
                ..ok.schedule.clone()
            },
            ..ok.clone()
        };
        assert_eq!(
            validate_alt_speed(&no_days).unwrap_err().message(),
            "Choose at least one day.",
            "a window on no days can never open"
        );

        let mut hour_past_midnight = ok.clone();
        hour_past_midnight.schedule.from = ClockTime {
            hour: 24,
            minute: 0,
        };
        assert_eq!(
            validate_alt_speed(&hour_past_midnight)
                .unwrap_err()
                .message(),
            "Write the time as HH:MM, from 00:00 to 23:59.",
            "hour 24 is not a minute of the day"
        );

        let mut minute_past_the_hour = ok.clone();
        minute_past_the_hour.schedule.to = ClockTime {
            hour: 6,
            minute: 60,
        };
        assert_eq!(
            validate_alt_speed(&minute_past_the_hour)
                .unwrap_err()
                .message(),
            "Write the time as HH:MM, from 00:00 to 23:59.",
            "minute 60 is neither"
        );

        // The section's own defaults - rates 0, switch off, seven days - pass: 0 is unlimited,
        // not a complaint, and the rates have no refusals of their own.
        assert_eq!(validate_alt_speed(&AltSpeedConfig::default()), Ok(()));
    }

    /// The seeding section's refusals, in the plan's own words, and the shape a valid section
    /// passes with. The ratio is the one number with an upper bound of its own: the engine takes
    /// any finite non-negative number, so 10000 is this check's to refuse; a negative or non-finite
    /// ratio reaches here from an in-memory change, and minutes 0 or past the year are the plan's
    /// other two refusals.
    #[test]
    fn validate_seeding_refuses_a_ratio_out_of_range_and_a_time_out_of_range() {
        let ok = SeedingConfig {
            ratio: Some(1.5),
            minutes: Some(90),
            action: SeedAction::Pause,
        };
        assert_eq!(
            validate_seeding(&ok),
            Ok(()),
            "a ratio and a time inside the plan's range are a section"
        );

        let no_limits = SeedingConfig {
            ratio: None,
            minutes: None,
            action: SeedAction::Pause,
        };
        assert_eq!(
            validate_seeding(&no_limits),
            Ok(()),
            "no limits at all is a section"
        );

        let too_big = SeedingConfig {
            ratio: Some(10000.0),
            ..ok.clone()
        };
        assert_eq!(
            validate_seeding(&too_big).unwrap_err().message(),
            "The ratio must be a number from 0 to 9999.",
            "a ratio above the plan's bound is refused in the plan's words"
        );

        let negative = SeedingConfig {
            ratio: Some(-1.0),
            ..ok.clone()
        };
        assert_eq!(
            validate_seeding(&negative).unwrap_err().message(),
            "The ratio must be a number from 0 to 9999.",
            "a ratio below the plan's bound is refused the same way"
        );

        let not_finite = SeedingConfig {
            ratio: Some(f64::NAN),
            ..ok.clone()
        };
        assert_eq!(
            validate_seeding(&not_finite).unwrap_err().message(),
            "The ratio must be a number from 0 to 9999.",
            "a ratio that is not a number is refused the same way"
        );

        let zero_minutes = SeedingConfig {
            minutes: Some(0),
            ..ok.clone()
        };
        assert_eq!(
            validate_seeding(&zero_minutes).unwrap_err().message(),
            "The seeding time must be from 1 to 525600 minutes.",
            "minutes 0 is the engine's own limit that fires at once, refused by the app"
        );

        let year_plus_a_minute = SeedingConfig {
            minutes: Some(525_601),
            ..ok.clone()
        };
        assert_eq!(
            validate_seeding(&year_plus_a_minute).unwrap_err().message(),
            "The seeding time must be from 1 to 525600 minutes.",
            "a minute past the year is refused the same way"
        );

        let one_year = SeedingConfig {
            minutes: Some(525_600),
            ..ok.clone()
        };
        assert_eq!(
            validate_seeding(&one_year),
            Ok(()),
            "one year of minutes is the plan's bound, not past it"
        );
    }

    /// Only a desktop app with no keychain explains where the proxy password went, in the plan's words.
    #[test]
    fn only_a_missing_keychain_explains_the_password() {
        assert_eq!(
            PasswordStorage::Unavailable.explanation(),
            Some("This system has no keychain, so the proxy password is kept in config.yaml.")
        );
        assert_eq!(PasswordStorage::Keychain.explanation(), None);
        assert_eq!(PasswordStorage::ConfigFile.explanation(), None);
    }

    /// A SOCKS5 setting with a login, the stored side of every proxy test below.
    fn stored() -> ProxySetting {
        ProxySetting {
            kind: ProxyType::Socks5,
            host: "proxy.example".to_string(),
            port: 1080,
            username: Some("alice".to_string()),
            password: Some("hunter2".to_string()),
        }
    }

    /// A change to `kind` at proxy.example:1080 as `alice`, doing `password` with the stored password.
    fn proxy_change(kind: ProxyType, password: PasswordChange) -> ProxyChange {
        ProxyChange {
            kind,
            host: "proxy.example".to_string(),
            port: 1080,
            username: Some("alice".to_string()),
            password,
        }
    }

    /// The view of a stored proxy says a password is saved and never carries it: not in its JSON, not in
    /// its `Debug`.
    #[test]
    fn proxy_view_never_carries_the_password() {
        let view = ProxyView::of(Some(&stored()), PasswordStorage::ConfigFile);
        assert!(
            view.password_saved,
            "a stored password is reported as saved"
        );
        assert_eq!(view.username.as_deref(), Some("alice"));
        let json = serde_json::to_string(&view).expect("a view is JSON");
        assert!(!json.contains("hunter2"), "{json}");
        assert!(json.contains("\"type\":\"socks5\""), "{json}");
        assert!(
            json.contains("\"password_storage\":\"config_file\""),
            "{json}"
        );
        assert!(!format!("{view:?}").contains("hunter2"));

        // No section, and a section that names no proxy, read the same: no proxy and nothing saved.
        assert_eq!(
            ProxyView::of(None, PasswordStorage::ConfigFile),
            ProxyView::default()
        );
        let none = ProxySetting {
            kind: ProxyType::None,
            ..stored()
        };
        let view = ProxyView::of(Some(&none), PasswordStorage::ConfigFile);
        assert!(!view.password_saved);
        assert_eq!(view.kind, ProxyType::None);
    }

    /// The password change has the wire shape the remote backend and the web UI send, and a set password
    /// never shows in a `Debug`, the change's or a command's.
    #[test]
    fn password_change_wire_shape_and_debug() {
        let as_json = |change: &PasswordChange| serde_json::to_value(change).expect("JSON");
        assert_eq!(as_json(&PasswordChange::Keep), serde_json::json!("keep"));
        assert_eq!(as_json(&PasswordChange::Clear), serde_json::json!("clear"));
        assert_eq!(
            as_json(&PasswordChange::Set("hunter2".to_string())),
            serde_json::json!({"set": "hunter2"})
        );
        let read: PasswordChange =
            serde_json::from_value(serde_json::json!({"set": "s3"})).expect("a set reads");
        assert_eq!(read, PasswordChange::Set("s3".to_string()));

        let change = proxy_change(
            ProxyType::Socks5,
            PasswordChange::Set("hunter2".to_string()),
        );
        assert!(!format!("{change:?}").contains("hunter2"), "{change:?}");
        let command = crate::Command::Settings(crate::SettingsCommand::Save(
            crate::SettingsChange::Proxy(change),
        ));
        assert!(!format!("{command:?}").contains("hunter2"), "{command:?}");
    }

    /// Keep keeps whatever is stored, whatever else changed; Clear removes it; Set replaces it; `none`
    /// is no proxy at all.
    #[test]
    fn proxy_change_resolves_the_password() {
        let keep = proxy_change(ProxyType::Http, PasswordChange::Keep)
            .resolve(Some(&stored()))
            .expect("the same address keeps the password");
        assert_eq!(
            keep.and_then(|setting| setting.password).as_deref(),
            Some("hunter2"),
            "a changed type keeps the stored password"
        );
        let keep = proxy_change(ProxyType::Socks5, PasswordChange::Keep)
            .resolve(None)
            .expect("nothing stored, nothing to refuse");
        assert_eq!(keep.and_then(|setting| setting.password), None);
        let clear = proxy_change(ProxyType::Socks5, PasswordChange::Clear)
            .resolve(Some(&stored()))
            .expect("a change")
            .expect("a proxy");
        assert_eq!(clear.password, None);
        let set = proxy_change(ProxyType::Socks5, PasswordChange::Set("new".to_string()))
            .resolve(Some(&stored()))
            .expect("a change")
            .expect("a proxy");
        assert_eq!(set.password.as_deref(), Some("new"));
        assert_eq!(
            proxy_change(ProxyType::None, PasswordChange::Keep).resolve(Some(&stored())),
            Ok(None),
            "none removes the section"
        );
        // Keep is only for the same address: compared as dialled (one pair of brackets dropped) and
        // without regard to case, so another spelling of the same host keeps it, and another host or
        // port does not.
        let respelled = ProxyChange {
            host: "PROXY.Example".to_string(),
            ..proxy_change(ProxyType::Socks5, PasswordChange::Keep)
        };
        assert!(respelled.resolve(Some(&stored())).is_ok());
        let bracketed = ProxySetting {
            host: "[::1]".to_string(),
            ..stored()
        };
        let bare = ProxyChange {
            host: "::1".to_string(),
            ..proxy_change(ProxyType::Socks5, PasswordChange::Keep)
        };
        assert!(bare.resolve(Some(&bracketed)).is_ok());
        let elsewhere = ProxyChange {
            host: "other.example".to_string(),
            ..proxy_change(ProxyType::Socks5, PasswordChange::Keep)
        };
        assert_eq!(
            elsewhere.resolve(Some(&stored())),
            Err(ProxyProblem::PasswordForNewAddress)
        );
        // A SOCKS5 login cleared of its password is a half login, which is the resolved setting's to refuse.
        assert!(clear.validate().is_err());
    }
}
