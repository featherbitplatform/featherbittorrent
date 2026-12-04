//! The connection settings on a live engine, all on loopback: the port applied without a restart,
//! the limits and the encryption that reach the engine, the refusal that rolls everything back,
//! and the forwarding switches the proxy rule turns off.
//!
//! Every save here uses `upnp: false, natpmp: false`, so no test reaches the router; the one
//! exception is the proxy test, which saves `upnp: true` because the proxy rule turns it off
//! before it reaches the engine. A port that must be free is bound and dropped, and a save that
//! answers a bind refusal is retried with a new port, up to three times.

use std::net::{TcpListener, UdpSocket};
use std::time::Duration;

use fbtt_core::{
    Client, Command, Config, ConnectionChange, LibraryLock, LocalBackend, Notice, PasswordChange,
    ProxyChange, ProxySetting, ProxyType, SettingsChange, SettingsCommand, SettingsState,
};
use tokio::task::JoinHandle;

mod support;
use support::{
    Library, error_text, info_text, listen_port, loopback, notice, shutdown, wait_for, within,
};

/// A loopback port with nothing listening on it: bound and released, so a dial to it is refused the
/// way a port that is taken refuses a bind.
fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
    let port = listener.local_addr().expect("its address").port();
    drop(listener);
    port
}

/// Starts a backend on `config`, with the engine's proxy retry knobs turned down.
async fn start(
    lib: &Library,
    config: Config,
) -> (Client, JoinHandle<Result<(), String>>, fbt::Session) {
    let mut settings = loopback(&config);
    settings.proxy_retry_base = Duration::from_millis(50);
    settings.proxy_retry_max = Duration::from_millis(200);
    let lock = LibraryLock::acquire(&lib.paths.lock_file()).expect("lock the library");
    let (client, task, session, _automation) = within(LocalBackend::start_for_test(
        settings, config, &lib.paths, lock,
    ))
    .await
    .expect("the engine starts whatever the connection settings are doing");
    (client, task, session)
}

/// A connection change with the given port: the safe switches and the defaults a test saves.
fn change(port: u16) -> ConnectionChange {
    ConnectionChange {
        listen_port: port,
        random_port: false,
        upnp: false,
        natpmp: false,
        max_connections: 100,
        max_connections_per_torrent: 10,
        encryption: fbtt_core::Encryption::Preferred,
    }
}

/// Sends one connection save and returns the next notice's text, which is the save's answer.
async fn save_connection(client: &mut Client, change: ConnectionChange) -> Notice {
    assert!(
        client.send(Command::Settings(SettingsCommand::Save(
            SettingsChange::Connection(change)
        ))),
        "the queue takes the save"
    );
    notice(client).await
}

/// Sends a connection save and, if the engine refused the bind, retries with a new port, up to
/// three times: a port the test picked can be taken by someone else between the drop and the save.
/// Returns the notice and the port that was saved.
async fn save_connection_retry(
    client: &mut Client,
    mut base: ConnectionChange,
    mut port: u16,
) -> (Notice, u16) {
    let mut last = String::new();
    for _ in 0..3 {
        base.listen_port = port;
        let notice = save_connection(client, base.clone()).await;
        let refused = match &notice {
            Notice::Error(line) if line.starts_with("Can't listen on port ") => {
                last = line.clone();
                true
            }
            _ => false,
        };
        if !refused {
            return (notice, port);
        }
        port = listen_port();
    }
    panic!("the engine refused every port the test offered; the last refusal: {last}")
}

/// The file as it stands, as text.
fn file_text(lib: &Library) -> String {
    std::fs::read_to_string(lib.paths.config_file()).expect("the save wrote a file")
}

/// A new port is listened on without a restart: the engine moves its listen address to the port
/// the save named, and the file keeps it.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_port_is_listened_on_without_a_restart() {
    let lib = Library::new("connection_new_port");
    let (mut client, task, session) = start(&lib, lib.config.clone()).await;

    let (answer, port) = save_connection_retry(&mut client, change(0), listen_port()).await;
    assert_eq!(info_text(answer), "Saved.");

    assert_eq!(
        session.local_addrs().first().map(|addr| addr.port()),
        Some(port),
        "the engine is listening on the port the save named: {:?}",
        session.local_addrs()
    );
    assert!(
        file_text(&lib).contains(&format!("listen_port: {port}")),
        "the file keeps the port the save named: {}",
        file_text(&lib)
    );

    shutdown(client, task).await;
}

/// A port the test holds is refused: the engine keeps the port it had, the file keeps the old one,
/// and the refusal says the port and the reason the operating system gave.
#[tokio::test(flavor = "multi_thread")]
async fn a_port_in_use_is_refused_and_rolled_back() {
    let lib = Library::new("connection_refused");
    let (mut client, task, session) = start(&lib, lib.config.clone()).await;
    let old_port = session
        .local_addrs()
        .first()
        .map(|addr| addr.port())
        .expect("the engine is listening");

    // The test holds the port for the whole test: a bind that would succeed has nowhere to go.
    let squatter = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
    let held_port = squatter.local_addr().expect("its address").port();

    let answer = save_connection(&mut client, change(held_port)).await;
    let line = error_text(answer);
    assert!(
        line.starts_with(&format!("Can't listen on port {held_port}: ")),
        "the refusal names the port and the reason: {line}"
    );

    assert_eq!(
        session.local_addrs().first().map(|addr| addr.port()),
        Some(old_port),
        "the engine is still on the port it had before the save: {:?}",
        session.local_addrs()
    );
    assert!(
        file_text(&lib).contains(&format!("listen_port: {}", lib.config.listen_port)),
        "the file keeps the old port: {}",
        file_text(&lib)
    );
    assert_eq!(
        session.connection_settings().max_peers_global,
        fbt::Settings::default().max_peers_global,
        "the refusal changed nothing in the engine: {:?}",
        session.connection_settings()
    );

    // The view after the refusal is the one before it: the in-memory config went back too.
    assert!(
        client.send(Command::Settings(SettingsCommand::Load)),
        "the queue takes the load"
    );
    let snapshot = wait_for(&mut client, |snapshot| {
        matches!(&snapshot.settings, SettingsState::Loaded(_))
    })
    .await;
    let SettingsState::Loaded(view) = &snapshot.settings else {
        unreachable!("the wait above only returns a loaded view")
    };
    assert_eq!(
        view.connection.listen_port, lib.config.listen_port,
        "the view keeps the file's old port after a refused save: {:?}",
        view.connection
    );
    assert_eq!(
        view.connection.port_in_use,
        Some(old_port),
        "the view says the engine is still on the port it had: {:?}",
        view.connection
    );
    drop(snapshot);

    // A proxy save after the refusal: the base the save derives over must not claim the held port,
    // or the removal of the proxy below would fail to bind it.
    let proxy = ProxyChange {
        kind: ProxyType::Socks5,
        host: "127.0.0.1".to_string(),
        port: closed_port(),
        username: None,
        password: PasswordChange::Keep,
    };
    assert!(
        client.send(Command::Settings(SettingsCommand::Save(
            SettingsChange::Proxy(proxy)
        ))),
        "the queue takes the save"
    );
    let answer = notice(&mut client).await;
    assert_eq!(info_text(answer), "Saved.");

    let none = ProxyChange {
        kind: ProxyType::None,
        host: String::new(),
        port: 0,
        username: None,
        password: PasswordChange::Keep,
    };
    assert!(
        client.send(Command::Settings(SettingsCommand::Save(
            SettingsChange::Proxy(none)
        ))),
        "the queue takes the save"
    );
    let answer = notice(&mut client).await;
    assert_eq!(
        info_text(answer.clone()),
        "Saved.",
        "a proxy removed after the refusal goes back to the port the run had: {answer:?}"
    );
    assert_eq!(
        session.local_addrs().first().map(|addr| addr.port()),
        Some(old_port),
        "the engine is back on the port it had before the refusal: {:?}",
        session.local_addrs()
    );

    drop(squatter);
    shutdown(client, task).await;
}

/// The limits and the encryption reach the running engine, and the PEX switch - which this save
/// does not own - is left alone.
#[tokio::test(flavor = "multi_thread")]
async fn encryption_and_limits_reach_the_engine() {
    let lib = Library::new("connection_limits");
    let (mut client, task, session) = start(&lib, lib.config.clone()).await;
    let pex_before = session.connection_settings().pex_enabled;

    let (answer, _) = save_connection_retry(
        &mut client,
        ConnectionChange {
            encryption: fbtt_core::Encryption::Disabled,
            ..change(0)
        },
        listen_port(),
    )
    .await;
    assert_eq!(info_text(answer), "Saved.");

    // The limits and the encryption the save wrote are the ones the engine is running under.
    let running = session.connection_settings();
    assert_eq!(
        running.max_peers_global, 100,
        "the global limit reached the engine"
    );
    assert_eq!(
        running.max_peers_per_torrent, 10,
        "the per-torrent limit reached the engine"
    );
    assert_eq!(
        running.encryption,
        fbt::EncryptionPolicy::Disabled,
        "the encryption reached the engine"
    );
    assert_eq!(
        running.pex_enabled, pex_before,
        "the PEX switch is not this save's to move"
    );

    shutdown(client, task).await;
}

/// A save that changes nothing about the network does not move the port the engine holds: the
/// limits and the encryption are applied on the settings the run started on.
#[tokio::test(flavor = "multi_thread")]
async fn saving_limits_does_not_change_pex() {
    let lib = Library::new("connection_pex");
    // The PEX switch is off in the privacy section, which owns it: a literal `true` in the save, or
    // the engine's own default, would turn it on and fail this assertion.
    let config = fbtt_core::Config {
        privacy: fbtt_core::PrivacyConfig {
            pex: false,
            ..fbtt_core::PrivacyConfig::default()
        },
        ..lib.config.clone()
    };
    let (mut client, task, session) = start(&lib, config).await;
    assert!(
        !session.connection_settings().pex_enabled,
        "the run starts with PEX off"
    );
    let port_before = session.local_addrs().first().map(|addr| addr.port());

    let answer = save_connection(
        &mut client,
        ConnectionChange {
            // The file's own port, unchanged: the run is on a loopback port the OS picked, and the
            // file's number is not what the engine listens on.
            listen_port: lib.config.listen_port,
            encryption: fbtt_core::Encryption::Preferred,
            ..change(lib.config.listen_port)
        },
    )
    .await;
    assert_eq!(info_text(answer), "Saved.");

    let running = session.connection_settings();
    assert!(
        !running.pex_enabled,
        "the PEX switch is not this save's to move: {running:?}"
    );
    assert_eq!(
        session.local_addrs().first().map(|addr| addr.port()),
        port_before,
        "a limits-only save does not rebind the engine"
    );

    shutdown(client, task).await;
}

/// While a proxy is set, the forwarding switches the save turns on stay off in the engine: the
/// proxy rule turns them off before the settings reach it, and the file keeps what the person
/// wrote.
#[tokio::test(flavor = "multi_thread")]
async fn with_a_proxy_forwarding_stays_off_whatever_is_saved() {
    let lib = Library::new("connection_proxy");
    let proxy = ProxySetting {
        kind: ProxyType::Socks5,
        host: "127.0.0.1".to_string(),
        port: closed_port(),
        username: None,
        password: None,
    };
    let config = Config {
        proxy: Some(proxy),
        ..lib.config.clone()
    };
    let (mut client, task, session) = start(&lib, config).await;

    let (answer, _) = save_connection_retry(
        &mut client,
        ConnectionChange {
            upnp: true,
            natpmp: true,
            ..change(0)
        },
        listen_port(),
    )
    .await;
    assert_eq!(info_text(answer), "Saved.");

    let running = session.network_settings();
    assert!(
        !running.enable_upnp,
        "the proxy rule turns UPnP off whatever the file says: {running:?}"
    );
    assert!(
        !running.enable_natpmp,
        "the proxy rule turns NAT-PMP off whatever the file says: {running:?}"
    );
    let text = file_text(&lib);
    assert!(
        text.contains("upnp: true"),
        "the file keeps the switch the person wrote: {text}"
    );
    assert!(
        text.contains("natpmp: true"),
        "the file keeps the switch the person wrote: {text}"
    );

    shutdown(client, task).await;
}

/// A proxy saved after a port change must not bring the old port back: the base the proxy save
/// derives over carries the port the connection save moved.
#[tokio::test(flavor = "multi_thread")]
async fn a_proxy_change_after_a_port_change_keeps_the_new_port() {
    let lib = Library::new("connection_proxy_after_port");
    let (mut client, task, session) = start(&lib, lib.config.clone()).await;

    // A new port first: the run is on the port the save named.
    let (answer, port) = save_connection_retry(&mut client, change(0), listen_port()).await;
    assert_eq!(info_text(answer), "Saved.");
    assert_eq!(
        session.local_addrs().first().map(|addr| addr.port()),
        Some(port),
        "the engine is listening on the port the save named: {:?}",
        session.local_addrs()
    );

    // Then a proxy, then none: the switches the proxy turned off come back to what the run started
    // on, and the port the run moved to is kept.
    let proxy = ProxyChange {
        kind: ProxyType::Socks5,
        host: "127.0.0.1".to_string(),
        port: closed_port(),
        username: None,
        password: PasswordChange::Keep,
    };
    assert!(
        client.send(Command::Settings(SettingsCommand::Save(
            SettingsChange::Proxy(proxy)
        ))),
        "the queue takes the save"
    );
    let answer = notice(&mut client).await;
    assert_eq!(info_text(answer), "Saved.");

    let none = ProxyChange {
        kind: ProxyType::None,
        host: String::new(),
        port: 0,
        username: None,
        password: PasswordChange::Keep,
    };
    assert!(
        client.send(Command::Settings(SettingsCommand::Save(
            SettingsChange::Proxy(none)
        ))),
        "the queue takes the save"
    );
    let answer = notice(&mut client).await;
    assert_eq!(info_text(answer), "Saved.");

    assert_eq!(
        session.local_addrs().first().map(|addr| addr.port()),
        Some(port),
        "the port the run moved to survives a proxy save and a removal: {:?}",
        session.local_addrs()
    );

    shutdown(client, task).await;
}

/// The helper the listen-port tests draw from: the port it returns takes a UDP bind and a TCP bind
/// on `127.0.0.1`, which is what the engine does when it binds one port for both protocols.
#[test]
fn a_listen_port_is_free_for_tcp_and_udp() {
    let port = listen_port();
    let udp = UdpSocket::bind(("127.0.0.1", port)).expect("the port takes a UDP bind");
    let tcp = TcpListener::bind(("127.0.0.1", port)).expect("the port takes a TCP bind");
    drop(udp);
    drop(tcp);
}
