//! The privacy settings on a live engine, all on loopback: the discovery switches applied without a
//! restart, the overrides (`--offline`, the proxy rule) that keep them off whatever is saved, and the
//! binding to a network interface with an interface list the test controls.
//!
//! No test here reaches the network. The engines that run a DHT node have no bootstrap node, so the node
//! asks nobody; local peer discovery announces to a loopback port nothing listens on instead of the LAN's
//! multicast groups; UPnP and NAT-PMP stay off. The "interface" the binding tests use is loopback itself.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv6Addr, SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fbtt_core::{
    AddSource, Client, Command, Config, ConfigLoad, ConnectionChange, Encryption, EngineOptions,
    Interface, Interfaces, LibraryLock, LocalBackend, Notice, PasswordChange, PrivacyConfig,
    PrivacyView, ProxyChange, ProxySetting, ProxyType, SettingsChange, SettingsCommand,
    SettingsState, SettingsView, TorrentId,
};
use tokio::task::JoinHandle;

mod support;
use support::{
    Library, MIB, POLL, error_text, id_of, info_text, listen_port, notice, row_of, sample_for,
    shutdown, torrent_for, wait_for, wait_until_seeding, wire_of, within, write_file,
};

/// How often the watcher lists the fake interfaces in these tests.
const WATCH: Duration = Duration::from_millis(50);
/// The name the binding tests configure.
const IFACE: &str = "fbtt-test0";
/// How long a test offers a peer to an engine that must not reach it.
const NO_TRAFFIC_WINDOW: Duration = Duration::from_secs(5);

/// An interface list the test changes while the engine runs.
#[derive(Debug, Default)]
struct FakeInterfaces(Mutex<Vec<Interface>>);

impl FakeInterfaces {
    fn new(list: Vec<Interface>) -> Arc<FakeInterfaces> {
        Arc::new(FakeInterfaces(Mutex::new(list)))
    }

    fn set(&self, list: Vec<Interface>) {
        *self.0.lock().expect("the fake's lock") = list;
    }
}

impl Interfaces for FakeInterfaces {
    fn list(&self) -> Vec<Interface> {
        self.0.lock().expect("the fake's lock").clone()
    }
}

fn ip(text: &str) -> IpAddr {
    text.parse().expect("an address")
}

/// The test interface carrying `addresses`.
fn iface(addresses: &[&str]) -> Vec<Interface> {
    vec![Interface {
        name: IFACE.to_string(),
        addresses: addresses.iter().map(|text| ip(text)).collect(),
    }]
}

/// A loopback port with nothing listening on it.
fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
    let port = listener.local_addr().expect("its address").port();
    drop(listener);
    port
}

/// The settings these engines start on: the config's own discovery switches, made harmless rather than
/// turned off, so the overrides have something to override. Loopback on a port the OS picks, no DHT
/// bootstrap node, local peer discovery on a loopback port, no port forwarding.
fn quiet(config: &Config) -> fbt::Settings {
    let mut settings = config.settings_before_proxy();
    settings.listen_addrs = vec!["127.0.0.1:0".parse().expect("a loopback listen address")];
    settings.dht_bootstrap_nodes = Vec::new();
    settings.lsd_groups = vec![SocketAddr::from(([127, 0, 0, 1], closed_port()))];
    settings.lsd_bind = Some("127.0.0.1:0".parse().expect("a loopback address"));
    settings.enable_upnp = false;
    settings.enable_natpmp = false;
    settings.rate_limit_local_peers = true;
    settings.proxy_retry_base = Duration::from_millis(50);
    settings.proxy_retry_max = Duration::from_millis(200);
    settings
}

/// Starts a backend on `config` with `options`.
async fn start(
    lib: &Library,
    config: Config,
    options: EngineOptions,
) -> (Client, JoinHandle<Result<(), String>>, fbt::Session) {
    let lock = LibraryLock::acquire(&lib.paths.lock_file()).expect("lock the library");
    let (client, task, session, _automation) = within(LocalBackend::start_for_test_with_options(
        quiet(&config),
        config,
        &lib.paths,
        lock,
        options,
    ))
    .await
    .expect("the engine starts");
    (client, task, session)
}

/// Options with `fake` as the interface list, read only once an hour: for the tests about what a save
/// gives the engine, so the watcher cannot put a binding back that the save dropped.
fn without_watcher(fake: &Arc<FakeInterfaces>) -> EngineOptions {
    EngineOptions::new(false).with_interfaces(
        Arc::clone(fake) as Arc<dyn Interfaces>,
        Duration::from_secs(3600),
    )
}

/// Options with `fake` as the interface list, read every [`WATCH`].
fn with_fake(fake: &Arc<FakeInterfaces>, offline: bool) -> EngineOptions {
    EngineOptions::new(offline).with_interfaces(Arc::clone(fake) as Arc<dyn Interfaces>, WATCH)
}

fn privacy(dht: bool, pex: bool, lsd: bool, interface: Option<&str>) -> PrivacyConfig {
    PrivacyConfig {
        dht,
        pex,
        lsd,
        interface: interface.map(str::to_string),
        blocklist: None,
    }
}

/// Sends one privacy save and returns the next notice, which is the save's answer.
async fn save_privacy(client: &mut Client, change: PrivacyConfig) -> Notice {
    assert!(
        client.send(Command::Settings(SettingsCommand::Save(
            SettingsChange::Privacy(change)
        ))),
        "the queue takes the save"
    );
    notice(client).await
}

/// Asks for the settings and waits for a privacy view that `ready` accepts.
async fn privacy_view(client: &mut Client, ready: impl Fn(&PrivacyView) -> bool) -> PrivacyView {
    assert!(client.send(Command::Settings(SettingsCommand::Load)));
    let snapshot = wait_for(client, |snapshot| match &snapshot.settings {
        SettingsState::Loaded(view) => ready(&view.privacy),
        _ => false,
    })
    .await;
    match &snapshot.settings {
        SettingsState::Loaded(view) => view.privacy.clone(),
        _ => unreachable!("waited for a loaded view"),
    }
}

/// Polls `session` until `ready` holds, under the deadline.
async fn until(session: &fbt::Session, ready: impl Fn(&fbt::Session) -> bool) {
    within(async {
        while !ready(session) {
            tokio::time::sleep(POLL).await;
        }
    })
    .await;
}

/// A seed on loopback holding `tag`'s payload complete, uploading at `upload` bytes a second (0 for no
/// limit), and the torrent's bytes and id.
async fn seed(lib: &Library, tag: &str, upload: u64) -> (fbt::Session, Vec<u8>, TorrentId) {
    let seed_dir = lib.dir.path().join("seed");
    let seeded = write_file(&seed_dir, "payload.bin", &sample_for(4 * MIB, tag));
    let bytes = torrent_for(&seeded).await;
    let metainfo = fbt::Metainfo::from_bytes(&bytes).expect("the torrent we just made");
    let id = id_of(&metainfo.info_hashes);
    let mut settings = quiet(&Config {
        privacy: privacy(false, false, false, None),
        ..lib.config.clone()
    });
    settings.rate_limit = fbt::RateLimit::new(0, upload);
    let seed = fbt::Session::new(settings)
        .await
        .expect("a session to seed with");
    seed.add_torrent(fbt::AddTorrent::new(metainfo, seed_dir))
        .await
        .expect("seed the torrent");
    wait_until_seeding(&seed).await;
    (seed, bytes, id)
}

/// Adds `bytes` to the backend and returns the engine's handle on it.
async fn add(
    client: &mut Client,
    session: &fbt::Session,
    lib: &Library,
    bytes: Vec<u8>,
    id: &TorrentId,
) -> fbt::TorrentHandle {
    assert!(client.send(Command::Add {
        source: AddSource::File(bytes),
        dir: Some(lib.config.download_dir.clone()),
    }));
    wait_for(client, |snapshot| row_of(snapshot, id).is_some()).await;
    session
        .torrent(&fbt::InfoHashes::from_v1(wire_of(id)))
        .expect("the backend holds the torrent it added")
}

/// The three switches reach the running engine on a save, without a restart: DHT and local peer
/// discovery through the network settings, PEX through the connection settings. The limits and the
/// encryption are not this save's to move, and the file keeps the section.
#[tokio::test(flavor = "multi_thread")]
async fn switches_reach_the_engine_without_a_restart() {
    let lib = Library::new("privacy_switches");
    let config = Config {
        privacy: privacy(false, true, false, None),
        ..lib.config.clone()
    };
    let fake = FakeInterfaces::new(Vec::new());
    let (mut client, task, session) = start(&lib, config, with_fake(&fake, false)).await;
    assert!(!session.network_settings().dht_enabled);
    let mut limits = session.connection_settings();
    limits.max_peers_global = 77;
    limits.max_peers_per_torrent = 7;
    limits.encryption = fbt::EncryptionPolicy::Forced;
    session
        .set_connection_settings(limits)
        .await
        .expect("the test's own limits");

    let answer = save_privacy(&mut client, privacy(true, false, true, None)).await;
    assert_eq!(info_text(answer), "Saved.");
    let network = session.network_settings();
    assert!(network.dht_enabled, "the DHT is on: {network:?}");
    assert!(
        network.enable_lsd,
        "local peer discovery is on: {network:?}"
    );
    let running = session.connection_settings();
    assert!(!running.pex_enabled, "PEX is off: {running:?}");
    assert_eq!(running.max_peers_global, 77, "the limits stay");
    assert_eq!(running.max_peers_per_torrent, 7, "the limits stay");
    assert_eq!(
        running.encryption,
        fbt::EncryptionPolicy::Forced,
        "the encryption stays"
    );
    let file = std::fs::read_to_string(lib.paths.config_file()).expect("the file");
    assert!(file.contains("privacy:"), "{file}");

    let answer = save_privacy(&mut client, privacy(false, true, false, None)).await;
    assert_eq!(info_text(answer), "Saved.");
    let network = session.network_settings();
    assert!(!network.dht_enabled && !network.enable_lsd, "{network:?}");
    assert!(session.connection_settings().pex_enabled);

    let view = privacy_view(&mut client, |view| view.pex && !view.dht).await;
    assert_eq!(view.forced_off, fbtt_core::ForcedOff::default());
    assert_eq!(view.interface_up, None);
    shutdown(client, task).await;
}

/// A switch the person turned on never beats the two overrides. With every switch on in the config:
/// under `--offline` the engine runs no DHT and no local peer discovery, and a save that turns them on
/// again changes nothing; under an HTTP proxy the same. The view says which switches are forced off.
#[tokio::test(flavor = "multi_thread")]
async fn offline_and_the_proxy_still_turn_discovery_off() {
    let all_on = privacy(true, true, true, None);

    let lib = Library::new("privacy_offline");
    let config = Config {
        privacy: all_on.clone(),
        ..lib.config.clone()
    };
    let fake = FakeInterfaces::new(Vec::new());
    let (mut client, task, session) = start(&lib, config, with_fake(&fake, true)).await;
    let effective = session.network_settings().effective();
    assert!(
        !effective.dht_enabled && !effective.enable_lsd,
        "{effective:?}"
    );
    assert!(
        !effective.enable_upnp && !effective.enable_natpmp,
        "{effective:?}"
    );
    let answer = save_privacy(&mut client, all_on.clone()).await;
    assert_eq!(info_text(answer), "Saved.");
    let effective = session.network_settings().effective();
    assert!(
        !effective.dht_enabled && !effective.enable_lsd,
        "a save under --offline: {effective:?}"
    );
    assert!(
        session
            .local_addrs()
            .iter()
            .all(|addr| addr.ip().is_loopback()),
        "every socket stays on loopback: {:?}",
        session.local_addrs()
    );
    let view = privacy_view(&mut client, |view| view.forced_off.dht).await;
    assert!(view.forced_off.dht && view.forced_off.lsd, "{view:?}");
    assert!(!view.forced_off.pex, "{view:?}");
    shutdown(client, task).await;

    let lib = Library::new("privacy_proxy");
    let config = Config {
        privacy: all_on.clone(),
        proxy: Some(ProxySetting {
            kind: ProxyType::Http,
            host: "127.0.0.1".to_string(),
            port: closed_port(),
            username: None,
            password: None,
        }),
        ..lib.config.clone()
    };
    let (mut client, task, session) = start(&lib, config, with_fake(&fake, false)).await;
    let effective = session.network_settings().effective();
    assert!(
        !effective.dht_enabled && !effective.enable_lsd,
        "{effective:?}"
    );
    let answer = save_privacy(&mut client, all_on).await;
    assert_eq!(info_text(answer), "Saved.");
    let effective = session.network_settings().effective();
    assert!(
        !effective.dht_enabled && !effective.enable_lsd,
        "a save under a proxy: {effective:?}"
    );
    let view = privacy_view(&mut client, |view| view.forced_off.dht).await;
    assert!(view.forced_off.dht && view.forced_off.lsd, "{view:?}");
    shutdown(client, task).await;
}

/// The configured interface is missing at the start: the run starts, says it is waiting, binds the
/// engine to nothing (never to the default route) and listens nowhere, and a seed on loopback offered
/// to a torrent for five seconds never sees a connection.
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_interface_starts_with_no_traffic() {
    let lib = Library::new("privacy_missing");
    let (seed, bytes, id) = seed(&lib, "privacy_missing", 0).await;
    let seed_torrent = seed
        .torrent(&fbt::InfoHashes::from_v1(wire_of(&id)))
        .expect("the seed holds it");
    let config = Config {
        privacy: privacy(false, false, false, Some(IFACE)),
        ..lib.config.clone()
    };
    let fake = FakeInterfaces::new(Vec::new());
    let (mut client, task, session) = start(&lib, config, with_fake(&fake, false)).await;
    assert_eq!(
        error_text(notice(&mut client).await),
        format!("Waiting for {IFACE}: no traffic until it is back")
    );
    assert_eq!(session.network_settings().bind, Some(vec![]));
    assert!(
        session.local_addrs().is_empty(),
        "{:?}",
        session.local_addrs()
    );

    let torrent = add(&mut client, &session, &lib, bytes, &id).await;
    let started = Instant::now();
    while started.elapsed() < NO_TRAFFIC_WINDOW {
        let _ = torrent.add_peer(seed.local_addr()).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let seen = seed_torrent
        .peers()
        .await
        .expect("the seed lists its peers");
    assert!(seen.is_empty(), "the seed saw a peer: {seen:?}");
    let progress = row_of(&client.snapshot(), &id).map_or(1.0, |row| row.progress);
    assert_eq!(progress, 0.0);
    let view = privacy_view(&mut client, |view| view.interface_up.is_some()).await;
    assert_eq!(view.interface_up, Some(false));
    assert_eq!(view.interface.as_deref(), Some(IFACE));

    shutdown(client, task).await;
    seed.shutdown().await;
}

/// The interface goes away in the middle of a download: within ten seconds the peer is disconnected,
/// the engine is bound to nothing, and the view says the interface is not up.
#[tokio::test(flavor = "multi_thread")]
async fn an_interface_that_goes_away_stops_traffic() {
    let lib = Library::new("privacy_goes_away");
    // A slow seed, so the download is still running when the interface goes.
    let (seed, bytes, id) = seed(&lib, "privacy_goes_away", 64 * 1024).await;
    let seed_torrent = seed
        .torrent(&fbt::InfoHashes::from_v1(wire_of(&id)))
        .expect("the seed holds it");
    let config = Config {
        privacy: privacy(false, false, false, Some(IFACE)),
        ..lib.config.clone()
    };
    let fake = FakeInterfaces::new(iface(&["127.0.0.1"]));
    let (mut client, task, session) = start(&lib, config, with_fake(&fake, false)).await;
    assert_eq!(session.network_settings().bind, Some(vec![ip("127.0.0.1")]));

    let torrent = add(&mut client, &session, &lib, bytes, &id).await;
    torrent
        .add_peer(seed.local_addr())
        .await
        .expect("the seed is a peer");
    within(async {
        loop {
            if !torrent.peers().await.expect("the peers").is_empty() {
                return;
            }
            tokio::time::sleep(POLL).await;
        }
    })
    .await;
    assert!(
        row_of(&client.snapshot(), &id).is_some_and(|row| row.progress < 1.0),
        "the download is still running"
    );

    fake.set(Vec::new());
    let gone = Instant::now();
    until(&session, |session| {
        session.network_settings().bind == Some(vec![])
    })
    .await;
    within(async {
        loop {
            if torrent.peers().await.expect("the peers").is_empty()
                && seed_torrent
                    .peers()
                    .await
                    .expect("the seed's peers")
                    .is_empty()
            {
                return;
            }
            tokio::time::sleep(POLL).await;
        }
    })
    .await;
    assert!(
        gone.elapsed() < Duration::from_secs(10),
        "the peer was let go within ten seconds: {:?}",
        gone.elapsed()
    );
    assert!(session.local_addrs().is_empty());
    let view = privacy_view(&mut client, |view| view.interface_up == Some(false)).await;
    assert_eq!(view.interface_up, Some(false));

    shutdown(client, task).await;
    seed.shutdown().await;
}

/// The interface comes back carrying a new address: the engine moves onto it and the download runs to
/// the end. Before that it carried only a link-local address, which is no usable address: no traffic.
#[tokio::test(flavor = "multi_thread")]
async fn an_interface_that_comes_back_with_a_new_address_is_used() {
    let lib = Library::new("privacy_comes_back");
    let (seed, bytes, id) = seed(&lib, "privacy_comes_back", 0).await;
    let config = Config {
        privacy: privacy(false, false, false, Some(IFACE)),
        ..lib.config.clone()
    };
    let fake = FakeInterfaces::new(iface(&["fe80::5"]));
    let (mut client, task, session) = start(&lib, config, with_fake(&fake, false)).await;
    assert_eq!(
        error_text(notice(&mut client).await),
        format!("Waiting for {IFACE}: no traffic until it is back")
    );
    assert_eq!(session.network_settings().bind, Some(vec![]));
    let torrent = add(&mut client, &session, &lib, bytes, &id).await;

    fake.set(iface(&["fe80::5", "127.0.0.1"]));
    until(&session, |session| {
        session.network_settings().bind == Some(vec![ip("127.0.0.1")])
            && !session.local_addrs().is_empty()
    })
    .await;
    assert!(
        session
            .local_addrs()
            .iter()
            .all(|addr| addr.ip() == ip("127.0.0.1"))
    );
    torrent
        .add_peer(seed.local_addr())
        .await
        .expect("the seed is a peer");
    wait_for(&mut client, |snapshot| {
        row_of(snapshot, &id).is_some_and(|row| row.progress >= 1.0)
    })
    .await;
    let view = privacy_view(&mut client, |view| view.interface_up == Some(true)).await;
    assert_eq!(view.interface_up, Some(true));

    shutdown(client, task).await;
    seed.shutdown().await;
}

/// A link-local IPv6 address is never handed to the engine (it refuses one in `bind`): the interface's
/// other addresses are, and the engine starts on them.
#[tokio::test(flavor = "multi_thread")]
async fn link_local_addresses_are_left_out() {
    let lib = Library::new("privacy_link_local");
    let config = Config {
        privacy: privacy(false, false, false, Some(IFACE)),
        ..lib.config.clone()
    };
    let fake = FakeInterfaces::new(iface(&["fe80::1", "127.0.0.1"]));
    let (client, task, session) = start(&lib, config, with_fake(&fake, false)).await;
    assert_eq!(session.network_settings().bind, Some(vec![ip("127.0.0.1")]));
    assert!(!session.local_addrs().is_empty());
    shutdown(client, task).await;
}

/// A file without a `privacy:` key runs the engine as it ran before the section existed: the engine's
/// own discovery switches and no binding, at the start and in the running engine.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_without_privacy_gives_todays_engine_settings() {
    let lib = Library::new("privacy_no_key");
    let file = write_file(
        &lib.paths.config_dir,
        "config.yaml",
        format!(
            "download_dir: {}\nlisten_port: 6881\n",
            lib.config.download_dir.display()
        )
        .as_bytes(),
    );
    let config = match Config::load(&lib.paths).expect("reads") {
        ConfigLoad::Loaded(config) => config,
        other => panic!("expected the file to load, got {other:?}"),
    };
    let engine = fbt::Settings::default();
    let settings = config.settings_before_proxy();
    assert_eq!(settings.dht_enabled, engine.dht_enabled);
    assert_eq!(settings.enable_lsd, engine.enable_lsd);
    assert_eq!(settings.pex_enabled, engine.pex_enabled);
    assert_eq!(settings.bind, None);

    let fake = FakeInterfaces::new(Vec::new());
    let (client, task, session) = start(&lib, config, with_fake(&fake, false)).await;
    let network = session.network_settings();
    assert_eq!(network.bind, None);
    assert_eq!(network.dht_enabled, engine.dht_enabled, "{network:?}");
    assert_eq!(network.enable_lsd, engine.enable_lsd, "{network:?}");
    assert_eq!(
        session.connection_settings().pex_enabled,
        engine.pex_enabled
    );
    shutdown(client, task).await;
    let written = std::fs::read_to_string(file).expect("the file");
    assert!(!written.contains("privacy:"), "{written}");
}

/// A name the machine does not have is refused with the plan's line, and nothing is written.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_interface_is_refused_locally() {
    let lib = Library::new("privacy_unknown");
    let fake = FakeInterfaces::new(iface(&["127.0.0.1"]));
    let (mut client, task, session) =
        start(&lib, lib.config.clone(), with_fake(&fake, false)).await;
    let answer = save_privacy(&mut client, privacy(false, false, false, Some("tun9"))).await;
    assert_eq!(
        error_text(answer),
        "No such network interface on this machine."
    );
    assert!(!lib.paths.config_file().exists(), "nothing was written");
    assert_eq!(session.network_settings().bind, None);
    shutdown(client, task).await;
}

/// A privacy save that keeps a bound interface that is away is a save like any other: its answer is
/// `Saved.`, with no error line before it (the view's `interface_up` says the run is waiting), so a
/// screen that takes the first error as the save's answer does not read it as refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_save_with_the_interface_away_answers_saved_only() {
    let lib = Library::new("privacy_save_away");
    let config = Config {
        privacy: privacy(false, false, false, Some(IFACE)),
        ..lib.config.clone()
    };
    let fake = FakeInterfaces::new(Vec::new());
    let (mut client, task, session) = start(&lib, config, without_watcher(&fake)).await;
    assert_eq!(
        error_text(notice(&mut client).await),
        format!("Waiting for {IFACE}: no traffic until it is back"),
        "the start says it is waiting"
    );

    let answer = save_privacy(&mut client, privacy(false, true, false, Some(IFACE))).await;
    assert_eq!(
        info_text(answer),
        "Saved.",
        "the save's first notice is its answer"
    );
    assert_eq!(session.network_settings().bind, Some(vec![]));
    let view = privacy_view(&mut client, |view| view.pex).await;
    assert_eq!(
        view.interface_up,
        Some(false),
        "the view says it is waiting"
    );

    shutdown(client, task).await;
}

/// Binding by a save and unbinding by saving no interface: the engine moves onto the interface's
/// addresses and back to any address, both without a restart.
#[tokio::test(flavor = "multi_thread")]
async fn binding_is_saved_and_cleared_without_a_restart() {
    let lib = Library::new("privacy_bind_save");
    let fake = FakeInterfaces::new(iface(&["127.0.0.1"]));
    let (mut client, task, session) =
        start(&lib, lib.config.clone(), with_fake(&fake, false)).await;
    let answer = save_privacy(&mut client, privacy(false, false, false, Some(IFACE))).await;
    assert_eq!(info_text(answer), "Saved.");
    assert_eq!(session.network_settings().bind, Some(vec![ip("127.0.0.1")]));
    let answer = save_privacy(&mut client, privacy(false, false, false, None)).await;
    assert_eq!(info_text(answer), "Saved.");
    assert_eq!(session.network_settings().bind, None);
    assert!(!session.local_addrs().is_empty());
    shutdown(client, task).await;
}

/// A stand-in SOCKS5 proxy on loopback: it takes no login and grants every UDP association with a relay
/// on `[::1]`, which is never contacted. Returns its port. An engine bound to IPv4 addresses only has no
/// address of the relay's family, which is the case fbt-lib documents as failing closed: the change is
/// refused, yet the value asked for is stored and nothing is sent until it can be built. Each connection
/// is answered on a thread of its own, since the engine's health task dials it again and again.
fn socks5_with_an_ipv6_relay() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
    let port = listener.local_addr().expect("its address").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            std::thread::spawn(move || {
                // `05 01 00`: version 5, one method, no login.
                let mut greeting = [0u8; 3];
                if stream.read_exact(&mut greeting).is_err() || stream.write_all(&[5, 0]).is_err() {
                    return;
                }
                // `05 03 00 01 0.0.0.0:0`: a UDP association, the client's address not known yet.
                let mut request = [0u8; 10];
                if stream.read_exact(&mut request).is_err() || request[1] != 3 {
                    return;
                }
                let mut reply = vec![5, 0, 0, 4];
                reply.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
                reply.extend_from_slice(&6881u16.to_be_bytes());
                if stream.write_all(&reply).is_err() {
                    return;
                }
                // The association lives as long as this connection: held until the client closes it.
                let mut rest = [0u8; 64];
                while matches!(stream.read(&mut rest), Ok(read) if read > 0) {}
            });
        }
    });
    port
}

/// A SOCKS5 proxy change at `127.0.0.1:port`, no login.
fn socks5_change(port: u16) -> ProxyChange {
    ProxyChange {
        kind: ProxyType::Socks5,
        host: "127.0.0.1".to_string(),
        port,
        username: None,
        password: PasswordChange::Keep,
    }
}

/// Removing the proxy.
fn no_proxy() -> ProxyChange {
    ProxyChange {
        kind: ProxyType::None,
        host: String::new(),
        port: 0,
        username: None,
        password: PasswordChange::Keep,
    }
}

/// Sends one settings save and returns the next notice, which is the save's answer.
async fn save(client: &mut Client, change: SettingsChange) -> Notice {
    assert!(
        client.send(Command::Settings(SettingsCommand::Save(change))),
        "the queue takes the save"
    );
    notice(client).await
}

/// A connection change on `port` with the safe switches.
fn connection(port: u16) -> ConnectionChange {
    ConnectionChange {
        listen_port: port,
        random_port: false,
        upnp: false,
        natpmp: false,
        max_connections: 100,
        max_connections_per_torrent: 10,
        encryption: Encryption::Preferred,
    }
}

/// Saves a connection change, with a new port when the engine refused the bind (a port the test
/// picked can be taken before the save).
async fn save_connection(client: &mut Client) -> Notice {
    let mut last = String::new();
    for _ in 0..3 {
        let answer = save(
            client,
            SettingsChange::Connection(connection(listen_port())),
        )
        .await;
        let refused = match &answer {
            Notice::Error(line) if line.starts_with("Can't listen on port ") => {
                last = line.clone();
                true
            }
            _ => false,
        };
        if !refused {
            return answer;
        }
    }
    panic!("the engine refused every port the test offered; the last refusal: {last}")
}

/// The whole settings view, once loaded.
async fn settings_view(client: &mut Client) -> SettingsView {
    assert!(client.send(Command::Settings(SettingsCommand::Load)));
    let snapshot = wait_for(client, |snapshot| {
        matches!(snapshot.settings, SettingsState::Loaded(_))
    })
    .await;
    match &snapshot.settings {
        SettingsState::Loaded(view) => view.clone(),
        _ => unreachable!("waited for a loaded view"),
    }
}

/// A config bound to [`IFACE`].
fn bound(lib: &Library) -> Config {
    Config {
        privacy: privacy(false, false, false, Some(IFACE)),
        ..lib.config.clone()
    }
}

/// A proxy save on a bound run keeps the binding: the engine goes through the proxy from the interface's
/// addresses, and removing the proxy leaves it bound.
#[tokio::test(flavor = "multi_thread")]
async fn a_proxy_save_keeps_the_binding() {
    let lib = Library::new("privacy_proxy_binding");
    let fake = FakeInterfaces::new(iface(&["127.0.0.1"]));
    let (mut client, task, session) = start(&lib, bound(&lib), without_watcher(&fake)).await;
    let bind = Some(vec![ip("127.0.0.1")]);
    assert_eq!(session.network_settings().bind, bind);

    let answer = save(
        &mut client,
        SettingsChange::Proxy(socks5_change(closed_port())),
    )
    .await;
    assert_eq!(info_text(answer), "Saved.");
    let network = session.network_settings();
    assert_eq!(network.proxy.kind, fbt::ProxyKind::Socks5, "{network:?}");
    assert_eq!(network.bind, bind, "a proxy save keeps the binding");

    let answer = save(&mut client, SettingsChange::Proxy(no_proxy())).await;
    assert_eq!(info_text(answer), "Saved.");
    let network = session.network_settings();
    assert_eq!(network.proxy.kind, fbt::ProxyKind::None, "{network:?}");
    assert_eq!(network.bind, bind, "removing the proxy keeps the binding");
    shutdown(client, task).await;
}

/// A connection save on a bound run keeps the binding, and the engine listens only on the interface's
/// addresses.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_save_keeps_the_binding() {
    let lib = Library::new("privacy_connection_binding");
    let fake = FakeInterfaces::new(iface(&["127.0.0.1"]));
    let (mut client, task, session) = start(&lib, bound(&lib), without_watcher(&fake)).await;
    assert_eq!(info_text(save_connection(&mut client).await), "Saved.");
    let network = session.network_settings();
    assert_eq!(network.bind, Some(vec![ip("127.0.0.1")]), "{network:?}");
    assert!(
        network
            .listen_addrs
            .iter()
            .all(|addr| addr.ip() == ip("127.0.0.1")),
        "{network:?}"
    );
    assert!(!session.local_addrs().is_empty());
    shutdown(client, task).await;
}

/// A connection save while the interface is missing sends nothing: the engine stays bound to no address
/// and listens nowhere, never on the default route.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_save_with_the_interface_missing_sends_nothing() {
    let lib = Library::new("privacy_connection_missing");
    let fake = FakeInterfaces::new(Vec::new());
    let (mut client, task, session) = start(&lib, bound(&lib), without_watcher(&fake)).await;
    assert_eq!(
        error_text(notice(&mut client).await),
        format!("Waiting for {IFACE}: no traffic until it is back")
    );
    assert_eq!(info_text(save_connection(&mut client).await), "Saved.");
    let network = session.network_settings();
    assert_eq!(network.bind, Some(vec![]), "{network:?}");
    assert!(network.listen_addrs.is_empty(), "{network:?}");
    assert!(
        session.local_addrs().is_empty(),
        "{:?}",
        session.local_addrs()
    );
    shutdown(client, task).await;
}

/// A bound proxy change that fails closed: the engine refuses it (the proxy's relay is of a family the
/// binding has no address for) yet holds it and sends nothing until it can be built. The save stands:
/// the file and the view name the new proxy, the engine holds it and the binding, and the answer says
/// it is saved and nothing is sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_bound_change_that_fails_closed_keeps_the_save() {
    let lib = Library::new("privacy_fails_closed");
    let fake = FakeInterfaces::new(iface(&["127.0.0.1"]));
    let (mut client, task, session) = start(&lib, bound(&lib), with_fake(&fake, false)).await;
    let port = socks5_with_an_ipv6_relay();

    let answer = save(&mut client, SettingsChange::Proxy(socks5_change(port))).await;
    let line = error_text(answer);
    assert!(
        line.starts_with("Saved, but the engine could not apply it yet, so it sends nothing"),
        "{line}"
    );
    let network = session.network_settings();
    assert_eq!(network.proxy.kind, fbt::ProxyKind::Socks5, "{network:?}");
    assert_eq!(network.proxy.port, port, "{network:?}");
    assert_eq!(network.bind, Some(vec![ip("127.0.0.1")]), "{network:?}");
    let file = std::fs::read_to_string(lib.paths.config_file()).expect("the file");
    assert!(file.contains("socks5"), "{file}");
    assert!(file.contains(&port.to_string()), "{file}");
    let view = settings_view(&mut client).await;
    assert_eq!(view.proxy.kind, ProxyType::Socks5, "{view:?}");
    assert_eq!(view.proxy.port, port, "{view:?}");
    shutdown(client, task).await;
}

/// A name with a control character in it is offered display-safe, can be chosen as offered, binds the
/// engine to that interface, and is still found by the watcher when the interface goes and comes back.
#[tokio::test(flavor = "multi_thread")]
async fn an_interface_name_with_control_characters_can_be_chosen() {
    let lib = Library::new("privacy_control_name");
    let raw = "fbtt\u{7}test1";
    let listed = |addresses: &[&str]| {
        vec![Interface {
            name: raw.to_string(),
            addresses: addresses.iter().map(|text| ip(text)).collect(),
        }]
    };
    let fake = FakeInterfaces::new(listed(&["127.0.0.1"]));
    let (mut client, task, session) =
        start(&lib, lib.config.clone(), with_fake(&fake, false)).await;
    let offered = privacy_view(&mut client, |view| !view.interfaces.is_empty()).await;
    let shown = offered.interfaces[0].clone();
    assert!(!shown.contains('\u{7}'), "{shown:?}");

    let answer = save_privacy(&mut client, privacy(false, false, false, Some(&shown))).await;
    assert_eq!(info_text(answer), "Saved.");
    assert_eq!(session.network_settings().bind, Some(vec![ip("127.0.0.1")]));
    let view = privacy_view(&mut client, |view| view.interface_up == Some(true)).await;
    assert_eq!(view.interface.as_deref(), Some(shown.as_str()));

    fake.set(Vec::new());
    until(&session, |session| {
        session.network_settings().bind == Some(vec![])
    })
    .await;
    fake.set(listed(&["127.0.0.1"]));
    until(&session, |session| {
        session.network_settings().bind == Some(vec![ip("127.0.0.1")])
            && !session.local_addrs().is_empty()
    })
    .await;
    shutdown(client, task).await;
}
