//! The network interfaces a run can bind its engine to, and the one order every override is applied in.
//!
//! A privacy section that names an interface asks for traffic to leave only through it: the engine's
//! `bind` is that interface's addresses, and its listen addresses are those addresses on the listening
//! port. An interface that is missing, or has no address the engine can use, gives `bind = Some(vec![])`
//! and no listen address, which is no traffic at all: the engine never falls back to the default route
//! while a name is configured. Host names are still looked up by the system's resolver, which is not
//! bound (fbt-lib's own rule).
//!
//! The binding depends on what the machine has now, so it is never part of the stored base the saves
//! derive over: it is applied over that base, from the current interface list, every time an engine
//! starts or changes ([`engine_network`]). The watcher ([`spawn_watcher`]) lists the interfaces every
//! few seconds and hands the list to whoever owns the engine; that owner re-applies the binding through
//! the same path its saves take, so a watcher tick and a save never race.
//!
//! Every path that builds or applies network settings applies the overrides in one order: the config
//! (the base), then the interface binding, then the proxy rule, then `serve --offline`. `--offline`
//! wins over everything: discovery and port forwarding stay off and every socket stays on loopback.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::proxy::{ProxySetting, apply_proxy};

/// How often the watcher lists the machine's interfaces.
pub const WATCH_EVERY: Duration = Duration::from_secs(5);

/// One network interface as the machine has it now: its name and every address it carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interface {
    /// The interface's name (`en0`, `wg0`, `Ethernet 2`).
    pub name: String,
    /// Every address it carries, in the order the system gave them, without repeats.
    pub addresses: Vec<IpAddr>,
}

/// Where the interface list comes from: the machine itself in a run ([`SystemInterfaces`]), a list a
/// test controls in a test.
pub trait Interfaces: Send + Sync {
    /// The interfaces the machine has right now. A system that cannot answer gives an empty list,
    /// which binds a configured interface to nothing: no traffic rather than the default route.
    fn list(&self) -> Vec<Interface>;
}

/// The machine's own interfaces, read with `if-addrs`, without the ones the system says are down
/// ([`listed`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemInterfaces;

impl Interfaces for SystemInterfaces {
    fn list(&self) -> Vec<Interface> {
        let Ok(found) = if_addrs::get_if_addrs() else {
            return Vec::new();
        };
        listed(found.into_iter().map(|entry| {
            let status = oper_status(&entry.oper_status);
            let ip = entry.ip();
            (entry.name, ip, status)
        }))
    }
}

/// Whether an interface is passing traffic, as far as the system says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperStatus {
    /// Up and running.
    Up,
    /// Known not to pass traffic: down, not present, below a lower layer that is down, dormant or
    /// testing.
    Down,
    /// The system does not say. Listed, so a system that never says does not lose every interface.
    Unknown,
}

/// What `if-addrs` (0.15) reports, as [`OperStatus`].
///
/// On Windows the adapter's own `OperStatus` (RFC 2863) is passed through: `Up` is up, `Unknown` is
/// unknown, and every other state is one that passes no traffic. On Linux, macOS and the other POSIX
/// systems `if-addrs` has only the `IFF_RUNNING` flag to go on: set, it reports `Up`; clear, it reports
/// `Unknown`, which there means exactly "not running" (Linux sets the flag for every interface that is up
/// with its carrier, including tunnels whose own state is unknown such as `wg0` and `tun0`; macOS sets it
/// on every interface that is up, `utunN` included). So there `Unknown` is a known down.
pub fn oper_status(status: &if_addrs::IfOperStatus) -> OperStatus {
    use if_addrs::IfOperStatus as Os;
    match status {
        Os::Up => OperStatus::Up,
        Os::Unknown if cfg!(windows) => OperStatus::Unknown,
        // POSIX: `IFF_RUNNING` is clear.
        Os::Unknown => OperStatus::Down,
        Os::Down | Os::Testing | Os::Dormant | Os::NotPresent | Os::LowerLayerDown => {
            OperStatus::Down
        }
    }
}

/// The interface list made of the system's entries, one per address: grouped by name, each address
/// once, and without every entry the system says is down. An interface that is down can still carry its
/// address, and binding to that address would send from it by whatever route the system picks, so a
/// down interface is not listed at all: a run bound to it sends nothing until it is up again. An entry
/// whose status is unknown is listed.
pub fn listed(entries: impl IntoIterator<Item = (String, IpAddr, OperStatus)>) -> Vec<Interface> {
    let mut list: Vec<Interface> = Vec::new();
    for (name, ip, status) in entries {
        if status == OperStatus::Down {
            continue;
        }
        match list.iter_mut().find(|known| known.name == name) {
            Some(known) => {
                if !known.addresses.contains(&ip) {
                    known.addresses.push(ip);
                }
            }
            None => list.push(Interface {
                name,
                addresses: vec![ip],
            }),
        }
    }
    list
}

/// What a run adds on top of the settings its config gives: whether it is offline, where the interface
/// list comes from, and how often the watcher reads it.
#[derive(Clone)]
pub struct EngineOptions {
    /// `serve --offline` (a debug build's switch): DHT, LSD, UPnP and NAT-PMP off and every socket on
    /// loopback, whatever is saved. It wins over every other override.
    pub offline: bool,
    /// Where the interface list comes from.
    interfaces: Arc<dyn Interfaces>,
    /// How often the watcher reads it.
    watch_every: Duration,
    /// The one address a blocklist may be fetched from although it is not a public one: a test's
    /// loopback server. Only [`with_blocklist_from`](Self::with_blocklist_from) sets it, and that needs
    /// the `test-support` feature, so a release build always has `None` here.
    blocklist_exempt: Option<SocketAddr>,
    /// The address the update check asks in place of [`crate::update::LATEST_URL`]: a test's
    /// loopback server. Only [`with_updates_at`](Self::with_updates_at) sets it, and that needs the
    /// `test-support` feature, so a release build always has `None` here and only ever asks
    /// GitHub.
    updates_at: Option<SocketAddr>,
    /// How often the update check runs while the switch is on: [`crate::update::INTERVAL`] in a
    /// run. Only [`with_update_interval`](Self::with_update_interval) sets it, and that needs the
    /// `test-support` feature, so a release build always checks once a day.
    update_interval: Duration,
}

impl EngineOptions {
    /// A run's options: the machine's own interfaces, read every [`WATCH_EVERY`].
    pub fn new(offline: bool) -> EngineOptions {
        EngineOptions {
            offline,
            interfaces: Arc::new(SystemInterfaces),
            watch_every: WATCH_EVERY,
            blocklist_exempt: None,
            updates_at: None,
            update_interval: crate::update::INTERVAL,
        }
    }

    /// The same options with a list a test controls, read every `every` instead of every five seconds.
    /// Needs the `test-support` feature.
    #[cfg(feature = "test-support")]
    pub fn with_interfaces(
        mut self,
        interfaces: Arc<dyn Interfaces>,
        every: Duration,
    ) -> EngineOptions {
        self.interfaces = interfaces;
        self.watch_every = every;
        self
    }

    /// The same options with a blocklist allowed from `addr` (a test's loopback server, by address and
    /// port), which a run would otherwise refuse as not public. Needs the `test-support` feature.
    #[cfg(feature = "test-support")]
    pub fn with_blocklist_from(mut self, addr: SocketAddr) -> EngineOptions {
        self.blocklist_exempt = Some(addr);
        self
    }

    /// The same options with the update check pointed at `addr` (a test's loopback server, by
    /// address and port) instead of [`crate::update::LATEST_URL`]. The address is still allowed
    /// although it is not public only when [`with_blocklist_from`](Self::with_blocklist_from)
    /// allows it too, so a test that stands one server up for both sets both. Needs the
    /// `test-support` feature.
    #[cfg(feature = "test-support")]
    pub fn with_updates_at(mut self, addr: SocketAddr) -> EngineOptions {
        self.updates_at = Some(addr);
        self
    }

    /// The same options with the update check's interval set to `every` instead of
    /// [`crate::update::INTERVAL`], clamped to at least 100 ms and at most [`crate::update::INTERVAL`]:
    /// a test whose schedule must run often enough to watch, and never one that spins. Needs the
    /// `test-support` feature.
    #[cfg(feature = "test-support")]
    pub fn with_update_interval(mut self, every: Duration) -> EngineOptions {
        self.update_interval = every.clamp(Duration::from_millis(100), crate::update::INTERVAL);
        self
    }

    /// The one non-public address a blocklist may come from: `None` outside tests.
    pub fn blocklist_exempt(&self) -> Option<SocketAddr> {
        self.blocklist_exempt
    }

    /// The address the update check asks in place of [`crate::update::LATEST_URL`]: `None` outside
    /// tests, so a release build only ever asks GitHub. Only
    /// [`with_updates_at`](Self::with_updates_at) sets it.
    pub fn updates_at(&self) -> Option<SocketAddr> {
        self.updates_at
    }

    /// How often the update check runs while the switch is on. Only
    /// [`with_update_interval`](Self::with_update_interval) moves it, so a release build always
    /// checks once a day.
    pub fn update_interval(&self) -> Duration {
        self.update_interval
    }

    /// Where the interface list comes from.
    pub fn interfaces(&self) -> &Arc<dyn Interfaces> {
        &self.interfaces
    }

    /// How often the watcher reads it.
    pub fn watch_every(&self) -> Duration {
        self.watch_every
    }
}

impl Default for EngineOptions {
    /// Online, on the machine's own interfaces.
    fn default() -> Self {
        EngineOptions::new(false)
    }
}

impl fmt::Debug for EngineOptions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EngineOptions")
            .field("offline", &self.offline)
            .field("watch_every", &self.watch_every)
            .finish_non_exhaustive()
    }
}

/// Whether the engine can send from `ip`: the addresses fbt-lib refuses in `bind` are left out
/// (unspecified, multicast, broadcast, IPv4-mapped IPv6, and link-local IPv6, which needs a scope the
/// setting cannot carry).
pub fn usable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => !(v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast()),
        IpAddr::V6(v6) => {
            let link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
            !(v6.is_unspecified()
                || v6.is_multicast()
                || link_local
                || v6.to_ipv4_mapped().is_some())
        }
    }
}

/// The interface a run is bound to and the addresses of it the engine was last given.
///
/// `name: None` is no binding at all (any interface). With a name, `addresses` are the usable
/// addresses of that interface in the list it was resolved against: empty when the interface is
/// missing or carries nothing usable, which the engine takes as "send nothing".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Binding {
    /// The interface's name, as configured.
    pub name: Option<String>,
    /// Its usable addresses.
    pub addresses: Vec<IpAddr>,
}

impl Binding {
    /// The binding `name` asks for in `list`.
    pub fn resolve(name: Option<&str>, list: &[Interface]) -> Binding {
        let Some(name) = name else {
            return Binding::default();
        };
        let addresses = find(list, name)
            .map(|interface| {
                interface
                    .addresses
                    .iter()
                    .copied()
                    .filter(|ip| usable(*ip))
                    .collect()
            })
            .unwrap_or_default();
        Binding {
            name: Some(name.to_string()),
            addresses,
        }
    }

    /// The engine's `bind` for this binding: `None` with no interface, the addresses (maybe none)
    /// otherwise. Never `None` while a name is set.
    pub fn bind(&self) -> Option<Vec<IpAddr>> {
        self.name.as_ref().map(|_| self.addresses.clone())
    }

    /// Whether the interface is there with at least one usable address.
    pub fn up(&self) -> bool {
        !self.addresses.is_empty()
    }
}

/// The interface in `list` that `name` names. Names are compared as a surface shows them
/// ([`fbt::display_safe`] on both sides), because a name is chosen from a display-safe list and saved as
/// shown: a name with a control character in it is still found. A name the system spells exactly as
/// given wins over one that only matches once cleaned, and a cleaned form that two interfaces share
/// names neither: binding to the wrong one of two lookalikes would send traffic where it must not go.
pub fn find<'a>(list: &'a [Interface], name: &str) -> Option<&'a Interface> {
    list.iter()
        .find(|interface| interface.name == name)
        .or_else(|| {
            let wanted = shown(name);
            let mut matches = list
                .iter()
                .filter(|interface| shown(&interface.name) == wanted);
            let only = matches.next();
            if matches.next().is_some() { None } else { only }
        })
}

/// `name` as a surface shows it.
fn shown(name: &str) -> String {
    fbt::display_safe(name, fbt::MAX_DISPLAY_CHARS)
}

/// Whether `list` has an interface called `name` ([`find`]'s comparison).
pub fn exists(list: &[Interface], name: &str) -> bool {
    find(list, name).is_some()
}

/// The names in `list`, display-safe, for a surface to offer.
pub fn names(list: &[Interface]) -> Vec<String> {
    list.iter()
        .map(|interface| shown(&interface.name))
        .collect()
}

/// `list` as a surface may show it: every name display-safe.
pub fn display_safe(list: Vec<Interface>) -> Vec<Interface> {
    list.into_iter()
        .map(|interface| Interface {
            name: fbt::display_safe(&interface.name, fbt::MAX_DISPLAY_CHARS),
            addresses: interface.addresses,
        })
        .collect()
}

/// The line a run shows while its interface is away.
pub fn waiting_for(name: &str) -> String {
    format!(
        "Waiting for {}: no traffic until it is back",
        fbt::display_safe(name, fbt::MAX_DISPLAY_CHARS)
    )
}

/// The step of a save that failed: the network change itself, or a step after it (the connection
/// settings that carry PEX, the limits and the encryption) once the network had changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailedStep {
    /// `set_network_settings` answered an error.
    Network,
    /// The network change went through and a later step answered an error.
    AfterNetwork,
}

/// What a save does once one of its engine steps failed ([`after_failure`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailedSave {
    /// The save stands: the file, the config and the base keep the new value, because the engine holds
    /// it, and the answer is an error line that says so.
    Stands,
    /// The engine kept (or goes back to) the previous network: the file and the view go back too, as for
    /// any refused save.
    RollsBack,
}

/// The one decision every save that changes the engine's network takes after an engine error: the
/// proxy save, the connection save and the privacy save, on both backends.
///
/// `asked` is the network the save gave the engine, `held` what the engine holds now (read back from the
/// session after the error, never assumed) and `previous` what it held before the save.
///
/// * The network step failed: a value with `bind` fails closed in the engine (it is stored although
///   its network could not be built, and nothing is sent until it can be). When the engine holds what
///   was asked, the save stands; otherwise the engine kept the previous value and the save rolls back.
/// * A later step failed: rolling the network back would put the previous one in force again. When the
///   save bound an engine that was not bound, that would send from any interface again, so the save
///   stands and keeps the binding; otherwise the network rolls back with the rest.
pub fn after_failure(
    step: FailedStep,
    asked: &fbt::NetworkSettings,
    held: &fbt::NetworkSettings,
    previous: &fbt::NetworkSettings,
) -> FailedSave {
    match step {
        FailedStep::Network if held == asked => FailedSave::Stands,
        FailedStep::Network => FailedSave::RollsBack,
        FailedStep::AfterNetwork if asked.bind.is_some() && previous.bind.is_none() => {
            FailedSave::Stands
        }
        FailedStep::AfterNetwork => FailedSave::RollsBack,
    }
}

/// How [`saved_not_applied`]'s line starts.
const SAVED_NOT_APPLIED: &str = "Saved, but the engine could not apply it yet";
/// How [`saved_partly`]'s line starts.
const SAVED_PARTLY: &str = "Saved and bound, but the engine did not take all of it";

/// The line a save answers when it stands although the engine could not apply its network
/// ([`FailedSave::Stands`] after [`FailedStep::Network`]): saved, and nothing is sent until the engine can
/// apply it. `reason` is the engine's own, display-safe.
pub fn saved_not_applied(reason: &str) -> String {
    format!("{SAVED_NOT_APPLIED}, so it sends nothing until it can. The engine's reason: {reason}")
}

/// The line a save answers when it stands although a step after the network failed
/// ([`FailedSave::Stands`] after [`FailedStep::AfterNetwork`]): saved and bound, and what the engine did
/// not take. `reason` is the engine's own, display-safe.
pub fn saved_partly(reason: &str) -> String {
    format!("{SAVED_PARTLY}: {reason}")
}

/// Whether `line` is one a save answers when it stands although the engine did not take all of it
/// ([`saved_not_applied`], [`saved_partly`]): the file and this run hold what was sent, so a screen
/// shows the line and counts the section as saved.
pub fn save_stands(line: &str) -> bool {
    line.starts_with(SAVED_NOT_APPLIED) || line.starts_with(SAVED_PARTLY)
}

/// The port the base listens on: the first listen address's, 0 (the system picks) when it has none.
fn port_of(base: &fbt::Settings) -> u16 {
    base.listen_addrs.first().map_or(0, SocketAddr::port)
}

/// The engine's network settings, every override applied in the one order: `base` (what the config
/// gives, before anything else), then `binding` (the interface's addresses as `bind` and as the listen
/// addresses on the base's port), then the proxy rule ([`crate::proxy::network_for`]'s), then
/// `offline`, which wins over everything: DHT, LSD, UPnP and NAT-PMP off, and one listen address on
/// loopback (with `bind` on loopback too while an interface is configured, so `bind` is never `None`
/// while a name is set).
pub fn engine_network(
    base: &fbt::Settings,
    binding: &Binding,
    proxy: Option<&ProxySetting>,
    offline: bool,
) -> fbt::NetworkSettings {
    let port = port_of(base);
    let mut network = base.network();
    if let Some(bind) = binding.bind() {
        network.listen_addrs = bind.iter().map(|ip| SocketAddr::new(*ip, port)).collect();
        network.bind = Some(bind);
    }
    apply_proxy(&mut network, proxy);
    if offline {
        network.dht_enabled = false;
        network.enable_lsd = false;
        network.enable_upnp = false;
        network.enable_natpmp = false;
        network.listen_addrs = vec![SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port)];
        if network.bind.is_some() {
            network.bind = Some(vec![Ipv4Addr::LOCALHOST.into()]);
        }
    }
    network
}

/// `current` (what the engine holds now) with the binding's two fields - `bind` and the listen
/// addresses - as [`engine_network`] gives them for `binding`, and everything else untouched: what the
/// watcher applies when an interface's addresses change, so a watcher tick never moves the proxy or a
/// switch.
pub fn rebound(
    current: &fbt::NetworkSettings,
    base: &fbt::Settings,
    binding: &Binding,
    offline: bool,
) -> fbt::NetworkSettings {
    let wanted = engine_network(base, binding, None, offline);
    let mut next = current.clone();
    next.bind = wanted.bind;
    next.listen_addrs = wanted.listen_addrs;
    next
}

/// Lists the interfaces every `every` and hands each list to `lists`, on a task of its own.
///
/// The first list goes out one period after the start (the start resolved the binding from a list of
/// its own). The list is read on the blocking pool, since asking the system is a system call. The task
/// ends when every receiver is gone; a run aborts it and awaits it at shutdown, beside the seeding task.
/// It never applies anything itself: the owner of the engine does, under the same lock or in the same
/// task its saves use.
pub fn spawn_watcher(
    interfaces: Arc<dyn Interfaces>,
    every: Duration,
    lists: watch::Sender<Vec<Interface>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // The interval's first tick is at once; the start has just resolved its own list.
        tick.tick().await;
        loop {
            tick.tick().await;
            if lists.is_closed() {
                return;
            }
            let source = Arc::clone(&interfaces);
            let Ok(list) = tokio::task::spawn_blocking(move || source.list()).await else {
                continue;
            };
            // Every tick goes out, changed or not: the owner compares against what the engine holds,
            // so a change the engine could not take is tried again on the next tick.
            lists.send_replace(list);
        }
    })
}

/// Lists the interfaces on the blocking pool: what a save and a route ask before they decide. A pool
/// that would not run the call answers an empty list.
pub async fn list_now(interfaces: &Arc<dyn Interfaces>) -> Vec<Interface> {
    let source = Arc::clone(interfaces);
    tokio::task::spawn_blocking(move || source.list())
        .await
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    #[test]
    fn link_local_and_unusable_addresses_are_left_out() {
        let list = vec![Interface {
            name: "wg0".to_string(),
            addresses: vec![
                ip("10.0.0.2"),
                ip("fe80::1"),
                ip("fd00::2"),
                ip("::ffff:10.0.0.3"),
                ip("0.0.0.0"),
            ],
        }];
        let binding = Binding::resolve(Some("wg0"), &list);
        assert_eq!(binding.addresses, vec![ip("10.0.0.2"), ip("fd00::2")]);
    }

    #[test]
    fn a_missing_interface_binds_to_nothing_never_to_none() {
        let binding = Binding::resolve(Some("wg0"), &[]);
        assert_eq!(binding.bind(), Some(vec![]));
        let mut base = fbt::Settings::default();
        base.listen_addrs = vec!["0.0.0.0:6881".parse().expect("an address")];
        let network = engine_network(&base, &binding, None, false);
        assert_eq!(network.bind, Some(vec![]));
        assert!(network.listen_addrs.is_empty());
        let offline = engine_network(&base, &binding, None, true);
        assert_eq!(offline.bind, Some(vec![ip("127.0.0.1")]));
        assert_eq!(
            offline.listen_addrs,
            vec!["127.0.0.1:6881".parse::<SocketAddr>().expect("an address")]
        );
    }

    #[test]
    fn no_interface_leaves_the_base_alone() {
        let base = fbt::Settings::default();
        let network = engine_network(&base, &Binding::default(), None, false);
        assert_eq!(network.bind, None);
        assert_eq!(network.listen_addrs, base.listen_addrs);
    }

    #[test]
    fn offline_wins_over_the_switches() {
        let mut base = fbt::Settings::default();
        base.dht_enabled = true;
        base.enable_lsd = true;
        base.enable_upnp = true;
        base.enable_natpmp = true;
        let network = engine_network(&base, &Binding::default(), None, true);
        assert!(!network.dht_enabled && !network.enable_lsd);
        assert!(!network.enable_upnp && !network.enable_natpmp);
        assert!(
            network
                .listen_addrs
                .iter()
                .all(|addr| addr.ip().is_loopback())
        );
    }

    #[test]
    fn a_save_that_stands_is_told_from_a_refusal() {
        assert_eq!(
            saved_not_applied("x"),
            "Saved, but the engine could not apply it yet, so it sends nothing until it can. The engine's reason: x"
        );
        assert_eq!(
            saved_partly("x"),
            "Saved and bound, but the engine did not take all of it: x"
        );
        assert!(save_stands(&saved_not_applied("x")));
        assert!(save_stands(&saved_partly("x")));
        assert!(!save_stands("Saved."));
        assert!(!save_stands(&crate::proxy::not_applied("x")));
        assert!(!save_stands(""));
    }

    #[test]
    fn hostile_names_are_display_safe() {
        let list = vec![Interface {
            name: "wg0\u{1b}[31mred".to_string(),
            addresses: vec![],
        }];
        assert!(names(&list).iter().all(|name| !name.contains('\u{1b}')));
        assert!(!waiting_for("a\u{7}b").contains('\u{7}'));
    }

    #[test]
    fn a_down_interface_is_not_listed() {
        let list = listed(vec![
            ("wg0".to_string(), ip("10.0.0.2"), OperStatus::Down),
            ("en0".to_string(), ip("192.168.1.5"), OperStatus::Up),
            ("en0".to_string(), ip("fd00::5"), OperStatus::Up),
            ("en0".to_string(), ip("192.168.1.5"), OperStatus::Up),
        ]);
        assert_eq!(
            list,
            vec![Interface {
                name: "en0".to_string(),
                addresses: vec![ip("192.168.1.5"), ip("fd00::5")],
            }]
        );
        assert_eq!(Binding::resolve(Some("wg0"), &list).bind(), Some(vec![]));
    }

    #[test]
    fn an_interface_with_unknown_status_is_listed() {
        let list = listed(vec![(
            "utun3".to_string(),
            ip("10.8.0.2"),
            OperStatus::Unknown,
        )]);
        assert_eq!(
            list,
            vec![Interface {
                name: "utun3".to_string(),
                addresses: vec![ip("10.8.0.2")],
            }]
        );
    }

    /// What `if-addrs` reports maps as its source says: on Windows `Unknown` stays unknown, on POSIX it
    /// is `IFF_RUNNING` clear, a known down; every state that passes no traffic is down.
    #[test]
    fn the_systems_status_maps_to_up_down_or_unknown() {
        use if_addrs::IfOperStatus as Os;
        assert_eq!(oper_status(&Os::Up), OperStatus::Up);
        for down in [
            Os::Down,
            Os::Testing,
            Os::Dormant,
            Os::NotPresent,
            Os::LowerLayerDown,
        ] {
            assert_eq!(oper_status(&down), OperStatus::Down, "{down:?}");
        }
        let unknown = if cfg!(windows) {
            OperStatus::Unknown
        } else {
            OperStatus::Down
        };
        assert_eq!(oper_status(&Os::Unknown), unknown);
    }

    /// A name with a control character is found by its display-safe form, the form a surface offers.
    #[test]
    fn a_name_is_found_by_the_form_a_surface_shows() {
        let list = vec![Interface {
            name: "wg\u{7}0".to_string(),
            addresses: vec![ip("10.0.0.2")],
        }];
        let shown = names(&list).remove(0);
        assert!(!shown.contains('\u{7}'));
        assert!(exists(&list, &shown));
        assert!(exists(&list, "wg\u{7}0"));
        assert_eq!(
            Binding::resolve(Some(&shown), &list).bind(),
            Some(vec![ip("10.0.0.2")])
        );
    }

    /// Two interfaces whose names clean to the same form: the cleaned form names neither, so nothing is
    /// bound to a lookalike, while each exact name is still found.
    #[test]
    fn a_cleaned_name_two_interfaces_share_names_neither() {
        let list = vec![
            Interface {
                name: "vpn\u{7}".to_string(),
                addresses: vec![ip("10.0.0.2")],
            },
            Interface {
                name: "vpn\u{8}".to_string(),
                addresses: vec![ip("192.168.1.5")],
            },
        ];
        assert!(find(&list, "vpn").is_none());
        assert_eq!(Binding::resolve(Some("vpn"), &list).bind(), Some(vec![]));
        assert_eq!(
            find(&list, "vpn\u{8}").map(|i| i.addresses.clone()),
            Some(vec![ip("192.168.1.5")])
        );
    }

    fn network(bind: Option<Vec<IpAddr>>, dht: bool) -> fbt::NetworkSettings {
        let mut network = fbt::Settings::default().network();
        network.bind = bind;
        network.dht_enabled = dht;
        network
    }

    /// The network step failed: the save stands only when the engine holds what was asked (a bound
    /// value fails closed), and rolls back when the engine kept the previous value.
    #[test]
    fn a_failed_network_step_stands_only_when_the_engine_stored_it() {
        let previous = network(None, false);
        let asked = network(Some(vec![ip("127.0.0.1")]), false);
        assert_eq!(
            after_failure(FailedStep::Network, &asked, &asked, &previous),
            FailedSave::Stands
        );
        assert_eq!(
            after_failure(FailedStep::Network, &asked, &previous, &previous),
            FailedSave::RollsBack
        );
        let unbinding = network(None, true);
        assert_eq!(
            after_failure(FailedStep::Network, &unbinding, &asked, &asked),
            FailedSave::RollsBack
        );
    }

    /// A later step failed: a save that bound an unbound engine stands (rolling back would unbind it);
    /// any other rolls back.
    #[test]
    fn a_failed_later_step_never_unbinds() {
        let unbound = network(None, false);
        let bound = network(Some(vec![ip("127.0.0.1")]), false);
        assert_eq!(
            after_failure(FailedStep::AfterNetwork, &bound, &bound, &unbound),
            FailedSave::Stands
        );
        assert_eq!(
            after_failure(FailedStep::AfterNetwork, &unbound, &unbound, &bound),
            FailedSave::RollsBack
        );
        let other = network(Some(vec![ip("127.0.0.2")]), false);
        assert_eq!(
            after_failure(FailedStep::AfterNetwork, &bound, &bound, &other),
            FailedSave::RollsBack
        );
        let switches = network(None, true);
        assert_eq!(
            after_failure(FailedStep::AfterNetwork, &switches, &switches, &unbound),
            FailedSave::RollsBack
        );
    }
}
