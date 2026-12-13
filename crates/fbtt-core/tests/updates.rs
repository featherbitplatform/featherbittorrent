//! The update check on a local library: the switch saved to `config.yaml`, the view that carries
//! it, and a loopback server standing in for GitHub so a found update reaches the snapshot without
//! the internet. The checker itself - its schedule, its dropped and its failed answers - is tested
//! in `src/update.rs` on a paused clock; here the questions are what a save writes, what a fresh
//! library answers, and what the backend publishes when the check finds something.
//!
//! A test never asks [`fbtt_core::update::LATEST_URL`]: the one that does is pointed at the
//! loopback server through the engine options' test fields, the way the blocklist tests reach one.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use fbtt_core::{
    Client, Command, Config, EngineOptions, Interface, Interfaces, LibraryLock, LocalBackend,
    PrivacyConfig, SettingsChange, SettingsCommand, SettingsState, UpdatesChange, UpdatesView,
};

mod support;
use support::{Library, loopback, shutdown, wait_for, within};

/// The interface name the rebind test configures.
const IFACE: &str = "fbtt-test0";

/// How often the rebind test's watcher reads the interface list.
const WATCH: Duration = Duration::from_millis(50);

/// An interface list a test changes while the engine runs: the watcher reads it on its own period,
/// and a changed list is a rebind.
#[derive(Debug, Default)]
struct FakeInterfaces(std::sync::Mutex<Vec<Interface>>);

impl FakeInterfaces {
    fn new(list: Vec<Interface>) -> Arc<FakeInterfaces> {
        Arc::new(FakeInterfaces(std::sync::Mutex::new(list)))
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

/// The interface carrying `addresses`.
fn iface(addresses: &[&str]) -> Interface {
    Interface {
        name: IFACE.to_string(),
        addresses: addresses
            .iter()
            .map(|text| text.parse().expect("an address"))
            .collect(),
    }
}

/// The answer the stand-in GitHub gives: a release newer than any this workspace ships at, and a
/// plain release page as its link.
fn newer_release() -> Vec<u8> {
    format!(
        r#"{{"tag_name":"v9.0.0","html_url":"{}tag/v9.0.0"}}"#,
        fbtt_core::update::RELEASES_PREFIX
    )
    .into_bytes()
}

/// A web server on `127.0.0.1:0` answering every request with one body, counting the connections
/// it accepted: the stand-in GitHub the checker is pointed at. A std thread, so the engine's and
/// the test's own timing never hold up its answering.
struct UpdatesServer {
    addr: SocketAddr,
    accepted: Arc<AtomicUsize>,
}

impl UpdatesServer {
    fn start(body: Vec<u8>) -> UpdatesServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
        let addr = listener.local_addr().expect("its address");
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&accepted);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                count.fetch_add(1, Ordering::SeqCst);
                let body = body.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                    let mut reader = BufReader::new(&mut stream);
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() {
                        return;
                    }
                    loop {
                        let mut header = String::new();
                        match reader.read_line(&mut header) {
                            Ok(0) | Err(_) => return,
                            Ok(_) if header == "\r\n" || header == "\n" => break,
                            Ok(_) => {}
                        }
                    }
                    let stream = reader.into_inner();
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                });
            }
        });
        UpdatesServer { addr, accepted }
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }
}

/// An interface list that never changes: the update tests do not move interfaces.
#[derive(Debug, Default)]
struct NoInterfaces;

impl Interfaces for NoInterfaces {
    fn list(&self) -> Vec<Interface> {
        Vec::new()
    }
}

/// Starts a backend on `lib` with `options`, the interface list static.
async fn start_with(
    lib: &Library,
    options: EngineOptions,
) -> (Client, tokio::task::JoinHandle<Result<(), String>>) {
    let lock = LibraryLock::acquire(&lib.paths.lock_file()).expect("lock the library");
    let (client, task, _session, _automation) = within(LocalBackend::start_for_test_with_options(
        loopback(&lib.config),
        lib.config.clone(),
        &lib.paths,
        lock,
        options.with_interfaces(Arc::new(NoInterfaces), Duration::from_secs(3600)),
    ))
    .await
    .expect("the engine starts");
    (client, task)
}

/// Asks for the settings and waits for a snapshot whose `updates` section `ready` accepts.
async fn updates_until(client: &mut Client, ready: impl Fn(&UpdatesView) -> bool) -> UpdatesView {
    assert!(
        client.send(Command::Settings(SettingsCommand::Load)),
        "the queue takes the settings load"
    );
    let snapshot = wait_for(client, |snapshot| match &snapshot.settings {
        SettingsState::Loaded(view) => view.updates.as_ref().is_some_and(&ready),
        _ => false,
    })
    .await;
    match &snapshot.settings {
        SettingsState::Loaded(view) => view.updates.clone().expect("waited for a loaded view"),
        _ => unreachable!("waited for a loaded view"),
    }
}

/// The switch saves: `config.yaml` holds the key and the view carries the answer, both ways.
#[tokio::test(flavor = "multi_thread")]
async fn saving_updates_writes_the_key_and_answers_with_it() {
    let lib = Library::new("updates_save");
    let (mut client, task) = start_with(&lib, EngineOptions::new(false)).await;

    assert!(
        client.send(Command::Settings(SettingsCommand::Save(
            SettingsChange::Updates(UpdatesChange { check: true },)
        ))),
        "the queue takes the save"
    );
    let view = updates_until(&mut client, |view| view.check == Some(true)).await;
    assert_eq!(view.check, Some(true), "the view carries the saved switch");
    let file = Config::load_for_edit(&lib.paths.config_file())
        .expect("the config reads back")
        .expect("a file was written");
    assert_eq!(
        file.check_updates,
        Some(true),
        "config.yaml holds the switch: {file:?}"
    );

    assert!(
        client.send(Command::Settings(SettingsCommand::Save(
            SettingsChange::Updates(UpdatesChange { check: false },)
        ))),
        "the queue takes the save"
    );
    let view = updates_until(&mut client, |view| view.check == Some(false)).await;
    assert_eq!(view.check, Some(false), "the view carries the saved switch");
    let file = Config::load_for_edit(&lib.paths.config_file())
        .expect("the config reads back")
        .expect("a file was written");
    assert_eq!(
        file.check_updates,
        Some(false),
        "config.yaml holds the switch: {file:?}"
    );
    shutdown(client, task).await;
}

/// A fresh library has never answered: the section is there with `check: null`, the running
/// version, nothing known, and no key in the file.
#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_library_has_never_answered() {
    let lib = Library::new("updates_fresh");
    let (mut client, task) = start_with(&lib, EngineOptions::new(false)).await;
    let view = updates_until(&mut client, |_| true).await;
    assert_eq!(
        view.check, None,
        "never answered is null, not off: {view:?}"
    );
    assert_eq!(
        view.version,
        fbtt_core::update::running_version(),
        "the version is the running one"
    );
    assert_eq!(view.available, None, "nothing is known: {view:?}");
    // No file yet, or one without the key: both are "never answered".
    let answered = Config::load_for_edit(&lib.paths.config_file())
        .expect("the config reads back")
        .map(|file| file.check_updates);
    assert_eq!(answered, None, "the file holds no key: {answered:?}");
    shutdown(client, task).await;
}

/// A found update shows in the view, and goes when the switch goes off: the checker is pointed at
/// the loopback server through the engine options, the way the blocklist tests reach one.
#[tokio::test(flavor = "multi_thread")]
async fn the_view_shows_a_found_update() {
    let lib = Library::new("updates_found");
    let server = UpdatesServer::start(newer_release());
    let options = EngineOptions::new(false)
        .with_blocklist_from(server.addr)
        .with_updates_at(server.addr);
    let (mut client, task) = start_with(&lib, options).await;

    assert!(
        client.send(Command::Settings(SettingsCommand::Save(
            SettingsChange::Updates(UpdatesChange { check: true },)
        ))),
        "the queue takes the save"
    );
    // The check runs on the checker's task, not on the save's: give it a bounded moment in real
    // time for the found update to reach a snapshot, so the assertions below - not a hung wait -
    // are where a checker that never asked, or a view that never carried the notice, fails.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let found = loop {
        let snapshot = client.snapshot();
        if let SettingsState::Loaded(view) = &snapshot.settings
            && let Some(found) = view.updates.as_ref().and_then(|u| u.available.clone())
        {
            break found;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the found update never reached a snapshot"
        );
        let _ = tokio::time::timeout(Duration::from_millis(100), client.changed().changed()).await;
    };
    assert_eq!(
        found.version, "9.0.0",
        "the newer release is the parsed one: {found:?}"
    );
    assert_eq!(
        found.url,
        format!("{}tag/v9.0.0", fbtt_core::update::RELEASES_PREFIX),
        "the link is the release page: {found:?}"
    );
    assert!(
        server.accepted() >= 1,
        "the checker asked the stand-in GitHub: {}",
        server.accepted()
    );

    assert!(
        client.send(Command::Settings(SettingsCommand::Save(
            SettingsChange::Updates(UpdatesChange { check: false },)
        ))),
        "the queue takes the save"
    );
    // The first snapshot after the save carries no update: `set` forgot it in the same locked
    // step as the request, before any publish, so the answer to switching off is the one the
    // screen reads first.
    let snapshot = wait_for(&mut client, |snapshot| {
        matches!(&snapshot.settings, SettingsState::Loaded(view)
            if view.updates.as_ref().is_some_and(|u| u.check == Some(false)))
    })
    .await;
    let SettingsState::Loaded(view) = &snapshot.settings else {
        unreachable!("waited for a loaded view")
    };
    let updates = view.updates.as_ref().expect("the section is there");
    assert_eq!(updates.check, Some(false), "the switch itself is saved too");
    assert_eq!(
        updates.available, None,
        "the first snapshot after switching off carries no update"
    );
    shutdown(client, task).await;
}

/// A rebind hands the checker the new network: the interface comes back carrying an address the
/// machine does not have, the watcher rebinds, and the check that follows fails at the bind instead
/// of going on with the old network. Before the fix the checker kept the old binding, and the
/// check after the rebind would have reached the server.
#[tokio::test(flavor = "multi_thread")]
async fn a_rebind_hands_the_checker_the_new_network() {
    let lib = Library::new("updates_rebind");
    let server = UpdatesServer::start(newer_release());
    let fake = FakeInterfaces::new(vec![iface(&["127.0.0.1"])]);
    let config = Config {
        privacy: PrivacyConfig {
            interface: Some(IFACE.to_string()),
            ..PrivacyConfig::default()
        },
        check_updates: Some(true),
        ..lib.config.clone()
    };
    let options = EngineOptions::new(false)
        .with_interfaces(Arc::clone(&fake) as Arc<dyn Interfaces>, WATCH)
        .with_blocklist_from(server.addr)
        .with_updates_at(server.addr)
        .with_update_interval(Duration::from_secs(5));
    // The first check runs at start and anchors the interval, so the slack below is measured
    // from before the start, not after it.
    let started = std::time::Instant::now();
    let lock = LibraryLock::acquire(&lib.paths.lock_file()).expect("lock the library");
    let (mut client, task, _session, _automation) =
        within(LocalBackend::start_for_test_with_options(
            loopback(&config),
            config,
            &lib.paths,
            lock,
            options,
        ))
        .await
        .expect("the engine starts");

    // The file says on, so the first check runs at once and reaches the server: the interface
    // binds loopback, and the stand-in answers a newer release.
    assert!(client.send(Command::Settings(SettingsCommand::Load)));
    let snapshot = wait_for(&mut client, |snapshot| {
        matches!(&snapshot.settings, SettingsState::Loaded(view)
            if view.updates.as_ref().is_some_and(|u| u.available.is_some()))
    })
    .await;
    let SettingsState::Loaded(view) = &snapshot.settings else {
        unreachable!("waited for a loaded view")
    };
    let found = view
        .updates
        .as_ref()
        .and_then(|updates| updates.available.clone())
        .expect("the found update");
    assert_eq!(
        found.version, "9.0.0",
        "the first check found it: {found:?}"
    );
    assert_eq!(
        server.accepted(),
        1,
        "the first check reached the stand-in GitHub"
    );

    // The interface comes back carrying an address the machine does not have: the watcher reads
    // the changed list and rebinds, and the checker gets the new network. The interval is five
    // seconds, so the check that follows runs on the schedule - no save to hand it the network a
    // second time - and fails at the bind instead of reaching the server. With the old binding it
    // would have reached it.
    fake.set(vec![iface(&["192.0.2.1"])]);
    // The rebind lands within a watcher tick of this point. If the machine took more than three
    // seconds of the five-second interval to get here, the scheduled check may have run before
    // the rebind and the assertion below would fail for the wrong reason: say so instead.
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the machine was too slow for this test's interval"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while server.accepted() < 2 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        server.accepted(),
        1,
        "the check that follows a rebind to an address the machine does not have never reached \
         the server"
    );
    shutdown(client, task).await;
}
