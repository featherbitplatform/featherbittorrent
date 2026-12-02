//! The IP blocklist end to end, all on loopback: a list from a file and from a web address reaches the
//! running engine, gzip is read and a gzip bomb is not, a load that fails keeps the list in force, and a
//! fetch never goes where it must not: not to loopback or a private network (literal, by name, or by a
//! redirect), never direct while a proxy is set, never unbound while an interface is set.
//!
//! The web servers here are std threads on `127.0.0.1:0` that count every connection they accept, so
//! "nothing was fetched" is a count of zero read after the load has already failed, never a sleep.

use std::future::Future;
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use fbtt_core::blocklist::Blocklist;
use fbtt_core::blocklist::fetch::{Fetcher, Lookup, Network};
use fbtt_core::{
    AddSource, Binding, BlocklistState, Client, Command, Config, EngineOptions, Interface,
    Interfaces, LibraryLock, LocalBackend, PrivacyConfig, ProxySetting, ProxyType, SettingsChange,
    SettingsCommand, SettingsState, TorrentId,
};
use tokio::task::JoinHandle;

mod support;
use support::{
    Library, MIB, id_of, loopback, row_of, shutdown, torrent_for, wait_for, within, write_file,
};

/// An interface list that never changes: the blocklist tests do not move interfaces.
#[derive(Debug, Default)]
struct NoInterfaces;

impl Interfaces for NoInterfaces {
    fn list(&self) -> Vec<Interface> {
        Vec::new()
    }
}

/// What a test web server answers one request with.
#[derive(Clone)]
enum Answer {
    /// `200` and these bytes, sent with no `Content-Length` and the connection closed after them.
    Body(Arc<Vec<u8>>),
    /// A `302` to this location.
    Redirect(String),
    /// Nothing: the connection is closed as soon as the request is read.
    Close,
    /// A `200` declaring this `Content-Length`, then no body: the connection stays open until the
    /// client closes it (or ten seconds pass).
    Declares(u64),
    /// `200` and these bytes, sent only once the gate is opened (or after thirty seconds).
    Held(Arc<Vec<u8>>, Arc<Gate>),
}

/// A gate a held answer waits at, and the mark it leaves once it has answered.
#[derive(Default)]
struct Gate {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}

impl Gate {
    fn open(&self) {
        self.state.lock().expect("the gate").0 = true;
        self.changed.notify_all();
    }

    /// Waits until the gate is open, for at most thirty seconds.
    fn wait_open(&self) {
        let guard = self.state.lock().expect("the gate");
        let _ = self
            .changed
            .wait_timeout_while(guard, Duration::from_secs(30), |state| !state.0);
    }

    fn mark_answered(&self) {
        self.state.lock().expect("the gate").1 = true;
        self.changed.notify_all();
    }

    fn answered(&self) -> bool {
        self.state.lock().expect("the gate").1
    }
}

/// A web server on loopback answering every request with one [`Answer`], counting what it accepted.
struct WebServer {
    addr: SocketAddr,
    accepted: Arc<AtomicUsize>,
    /// The request lines it read, in order.
    requests: Arc<Mutex<Vec<String>>>,
}

impl WebServer {
    fn start(answer: Answer) -> WebServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
        let addr = listener.local_addr().expect("its address");
        let accepted = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (count, seen) = (Arc::clone(&accepted), Arc::clone(&requests));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                count.fetch_add(1, Ordering::SeqCst);
                let answer = answer.clone();
                let seen = Arc::clone(&seen);
                std::thread::spawn(move || serve_one(stream, &answer, &seen));
            }
        });
        WebServer {
            addr,
            accepted,
            requests,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("the request log").clone()
    }
}

fn serve_one(stream: TcpStream, answer: &Answer, seen: &Mutex<Vec<String>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    seen.lock()
        .expect("the request log")
        .push(line.trim_end().to_string());
    loop {
        let mut header = String::new();
        match reader.read_line(&mut header) {
            Ok(0) | Err(_) => return,
            Ok(_) if header == "\r\n" || header == "\n" => break,
            Ok(_) => {}
        }
    }
    let mut stream = reader.into_inner();
    match answer {
        Answer::Body(bytes) => {
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
            for chunk in bytes.chunks(64 * 1024) {
                if stream.write_all(chunk).is_err() {
                    return;
                }
            }
        }
        Answer::Redirect(location) => {
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            );
        }
        Answer::Close => return,
        Answer::Declares(length) => {
            let _ = stream.write_all(
                format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n").as_bytes(),
            );
            let _ = stream.flush();
            // Hold the connection until the client lets it go: a client that read the body would wait
            // here for bytes that never come.
            let mut rest = [0u8; 64];
            while matches!(std::io::Read::read(&mut stream, &mut rest), Ok(read) if read > 0) {}
            return;
        }
        Answer::Held(bytes, gate) => {
            gate.wait_open();
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(bytes);
            let _ = stream.flush();
            gate.mark_answered();
            return;
        }
    }
    let _ = stream.flush();
}

/// A loopback port with nothing listening on it.
fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
    let port = listener.local_addr().expect("its address").port();
    drop(listener);
    port
}

fn ip(text: &str) -> IpAddr {
    text.parse().expect("an address")
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(bytes).expect("gzip in memory");
    encoder.finish().expect("gzip in memory")
}

fn privacy_with(blocklist: Option<String>) -> PrivacyConfig {
    PrivacyConfig {
        blocklist,
        ..PrivacyConfig::default()
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Starts a backend on `lib` whose privacy section names `blocklist`, with `options`.
async fn start(
    lib: &Library,
    blocklist: Option<String>,
    options: EngineOptions,
) -> (Client, JoinHandle<Result<(), String>>, fbt::Session) {
    let config = Config {
        privacy: privacy_with(blocklist),
        ..lib.config.clone()
    };
    let lock = LibraryLock::acquire(&lib.paths.lock_file()).expect("lock the library");
    let (client, task, session, _automation) = within(LocalBackend::start_for_test_with_options(
        loopback(&config),
        config,
        &lib.paths,
        lock,
        options.with_interfaces(Arc::new(NoInterfaces), Duration::from_secs(3600)),
    ))
    .await
    .expect("the engine starts");
    (client, task, session)
}

/// Saves the privacy section with `blocklist` as its source.
fn save_source(client: &Client, blocklist: Option<String>) {
    assert!(client.send(Command::Settings(SettingsCommand::Save(
        SettingsChange::Privacy(privacy_with(blocklist))
    ))));
}

/// Asks for the settings and waits for a blocklist state `ready` accepts.
async fn state_until(
    client: &mut Client,
    ready: impl Fn(&BlocklistState) -> bool,
) -> BlocklistState {
    assert!(client.send(Command::Settings(SettingsCommand::Load)));
    let snapshot = wait_for(client, |snapshot| match &snapshot.settings {
        SettingsState::Loaded(view) => ready(&view.privacy.blocklist_state),
        _ => false,
    })
    .await;
    match &snapshot.settings {
        SettingsState::Loaded(view) => view.privacy.blocklist_state.clone(),
        _ => unreachable!("waited for a loaded view"),
    }
}

/// Waits for a load that worked and blocked `ranges` entries.
async fn loaded(client: &mut Client, ranges: usize) -> BlocklistState {
    state_until(client, |state| {
        state.ranges == ranges && state.problem.is_none() && state.updated_unix.is_some()
    })
    .await
}

/// Waits for a load that failed, and returns its line.
async fn failed(client: &mut Client) -> (BlocklistState, String) {
    let state = state_until(client, |state| state.problem.is_some()).await;
    let line = state.problem.clone().expect("waited for a problem");
    (state, line)
}

/// A file blocklist with one loopback address in it: a peer at that address is refused by the engine
/// with `PeerBlocked`, and the state says one range is in force.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_from_a_file_blocks_a_peer() {
    let lib = Library::new("blocklist_file");
    let list = write_file(
        lib.dir.path(),
        "list.p2p",
        b"# test list\nLoopback peer:127.0.0.1-127.0.0.1\nnot a line\n",
    );
    let (mut client, task, session) =
        start(&lib, Some(path_text(&list)), EngineOptions::new(false)).await;
    let state = loaded(&mut client, 1).await;
    assert_eq!(state.skipped, 1, "{state:?}");
    assert!(session.ip_filter().is_blocked(ip("127.0.0.1")));

    let payload = write_file(
        &lib.dir.path().join("payload"),
        "file.bin",
        &support::sample_for(MIB, "blocklist_file"),
    );
    let bytes = torrent_for(&payload).await;
    let metainfo = fbt::Metainfo::from_bytes(&bytes).expect("the torrent we just made");
    let id: TorrentId = id_of(&metainfo.info_hashes);
    assert!(client.send(Command::Add {
        source: AddSource::File(bytes),
        dir: Some(lib.config.download_dir.clone()),
    }));
    wait_for(&mut client, |snapshot| row_of(snapshot, &id).is_some()).await;
    let torrent = session
        .torrent(&metainfo.info_hashes)
        .expect("the backend holds the torrent");
    let peer = TcpListener::bind("127.0.0.1:0").expect("a loopback peer");
    let peer_addr = peer.local_addr().expect("its address");
    let mut events = session.subscribe(fbt::EventMask::PEER);
    let _ = torrent.add_peer(peer_addr).await;
    let blocked = within(async {
        loop {
            match events.recv().await {
                Some(fbt::Event::PeerBlocked { addr, reason, .. }) if addr == peer_addr => {
                    return reason;
                }
                Some(_) => {}
                None => panic!("the session stopped"),
            }
        }
    })
    .await;
    assert_eq!(blocked, fbt::BlockReason::IpFilter);
    shutdown(client, task).await;
}

/// A gzip list is recognised by its first two bytes and read.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_gzip_is_read() {
    let lib = Library::new("blocklist_gzip");
    let list = write_file(
        lib.dir.path(),
        "list.gz",
        &gzip(b"10.0.0.0/8\n192.0.2.1 - 192.0.2.9 , 0 , docs\n"),
    );
    let (mut client, task, session) =
        start(&lib, Some(path_text(&list)), EngineOptions::new(false)).await;
    loaded(&mut client, 2).await;
    assert!(session.ip_filter().is_blocked(ip("10.20.30.40")));
    assert!(session.ip_filter().is_blocked(ip("192.0.2.5")));
    shutdown(client, task).await;
}

/// A gzip that inflates past 64 MiB is refused while it inflates, with a line that says so, and the
/// list in force before it stays in force.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_gzip_bomb_is_refused_and_the_old_list_stays() {
    let lib = Library::new("blocklist_bomb");
    let good = write_file(lib.dir.path(), "good.p2p", b"good:10.1.1.1-10.1.1.2\n");
    let mut zeros = b"10.9.9.9\n".to_vec();
    zeros.resize(65 * MIB, 0);
    let bomb = write_file(lib.dir.path(), "bomb.gz", &gzip(&zeros));
    assert!(std::fs::metadata(&bomb).expect("the bomb").len() < MIB as u64);
    let (mut client, task, session) =
        start(&lib, Some(path_text(&good)), EngineOptions::new(false)).await;
    let before = loaded(&mut client, 1).await;

    save_source(&client, Some(path_text(&bomb)));
    let (state, line) = failed(&mut client).await;
    assert_eq!(
        line,
        "Can't load the blocklist: it expands to more than 64 MiB"
    );
    assert_eq!(state.ranges, 1, "the old list's count stays: {state:?}");
    assert_eq!(state.updated_unix, before.updated_unix);
    let filter = session.ip_filter();
    assert!(filter.is_blocked(ip("10.1.1.1")), "the old list stays");
    assert!(
        !filter.is_blocked(ip("10.9.9.9")),
        "nothing of the bomb went in"
    );
    shutdown(client, task).await;
}

/// A list with no valid line is a failed load: the list in force stays, and the line says why.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_with_no_valid_line_keeps_the_old_list() {
    let lib = Library::new("blocklist_novalid");
    let good = write_file(lib.dir.path(), "good.p2p", b"good:10.1.1.1-10.1.1.2\n");
    let junk = write_file(
        lib.dir.path(),
        "junk.p2p",
        b"# only comments\nnot an address\n999.1.1.1\n",
    );
    let (mut client, task, session) =
        start(&lib, Some(path_text(&good)), EngineOptions::new(false)).await;
    loaded(&mut client, 1).await;

    save_source(&client, Some(path_text(&junk)));
    let (state, line) = failed(&mut client).await;
    assert_eq!(
        line,
        "Can't load the blocklist: it has no address range in it"
    );
    assert_eq!(state.ranges, 1, "{state:?}");
    assert!(
        session.ip_filter().is_blocked(ip("10.1.1.2")),
        "the old list stays"
    );
    shutdown(client, task).await;
}

/// A file that is not a regular file (a folder here) is a failed load, never read.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_from_a_folder_is_refused() {
    let lib = Library::new("blocklist_folder");
    let folder = lib.dir.path().join("a-folder");
    std::fs::create_dir_all(&folder).expect("a folder");
    let (mut client, task, _session) =
        start(&lib, Some(path_text(&folder)), EngineOptions::new(false)).await;
    let (_, line) = failed(&mut client).await;
    assert_eq!(line, "Can't load the blocklist: it is not a regular file");
    shutdown(client, task).await;
}

/// A list from a web address on loopback, allowed by the test constructor, reaches the engine.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_from_a_url_is_fetched() {
    let lib = Library::new("blocklist_url");
    let server = WebServer::start(Answer::Body(Arc::new(
        b"one:10.2.2.0-10.2.2.255\n10.3.0.0/16\n".to_vec(),
    )));
    let (mut client, task, session) = start(
        &lib,
        Some(server.url("/list.p2p")),
        EngineOptions::new(false).with_blocklist_from(server.addr),
    )
    .await;
    loaded(&mut client, 2).await;
    assert!(session.ip_filter().is_blocked(ip("10.3.4.5")));
    assert_eq!(
        server.requests(),
        vec!["GET /list.p2p HTTP/1.1".to_string()]
    );

    // Update now loads it again, from the same address.
    assert!(client.send(Command::UpdateBlocklist));
    within(async {
        while server.requests().len() < 2 {
            tokio::time::sleep(support::POLL).await;
        }
    })
    .await;
    loaded(&mut client, 2).await;
    shutdown(client, task).await;
}

/// The production constructor refuses a web address on loopback, written as an address or as a name
/// that resolves to loopback, without making any connection.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_url_to_a_loopback_address_is_refused() {
    let lib = Library::new("blocklist_loopback");
    let server = WebServer::start(Answer::Body(Arc::new(b"10.0.0.1\n".to_vec())));
    let (mut client, task, session) =
        start(&lib, Some(server.url("/list")), EngineOptions::new(false)).await;
    let (state, line) = failed(&mut client).await;
    assert_eq!(
        line,
        "Can't load the blocklist: the address is not a public one"
    );
    assert_eq!(state.ranges, 0);
    assert!(session.ip_filter().is_empty());
    // The same address spelled as IPv4-mapped IPv6, and in decimal: still loopback.
    for spelled in [
        format!("http://[::ffff:127.0.0.1]:{}/list", server.addr.port()),
        format!("http://2130706433:{}/list", server.addr.port()),
    ] {
        let fetched = Fetcher::new(Network::default())
            .fetch(&spelled.parse().expect("a url"))
            .await;
        assert_eq!(
            fetched,
            Err("the address is not a public one".to_string()),
            "{spelled}"
        );
    }
    // A name the resolver answers with loopback (and a private address) is refused the same way.
    let lookup = Arc::new(Answers(vec![ip("127.0.0.1"), ip("10.0.0.1"), ip("::1")]));
    let fetched = Fetcher::new(Network::default())
        .with_lookup(lookup)
        .fetch(
            &format!("http://lists.example:{}/list", server.addr.port())
                .parse()
                .expect("a url"),
        )
        .await;
    assert_eq!(fetched, Err("the name has no public address".to_string()));
    assert_eq!(server.accepted(), 0, "no connection was made");
    shutdown(client, task).await;
}

/// A resolver double that answers every name with the same addresses.
struct Answers(Vec<IpAddr>);

impl Lookup for Answers {
    fn lookup(
        &self,
        _host: &str,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<Vec<IpAddr>>> + Send>> {
        let answers = self.0.clone();
        Box::pin(async move { Ok(answers) })
    }
}

/// An allowed server that redirects to another loopback address: the redirect is refused before any
/// connection to it, and the load fails.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_redirect_to_a_loopback_address_is_refused() {
    let lib = Library::new("blocklist_redirect");
    let target = WebServer::start(Answer::Body(Arc::new(b"10.0.0.1\n".to_vec())));
    let first = WebServer::start(Answer::Redirect(target.url("/list")));
    let (mut client, task, session) = start(
        &lib,
        Some(first.url("/start")),
        EngineOptions::new(false).with_blocklist_from(first.addr),
    )
    .await;
    let (_, line) = failed(&mut client).await;
    assert_eq!(
        line,
        "Can't load the blocklist: the address is not a public one"
    );
    assert_eq!(first.requests().len(), 1);
    assert_eq!(target.accepted(), 0, "the redirect was never followed");
    assert!(session.ip_filter().is_empty());
    shutdown(client, task).await;
}

/// More than five redirects is a failed load.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_redirects_stop_after_five() {
    let selfish = SelfRedirect::start();
    let fetched = Fetcher::new(Network::default())
        .allowing(selfish.addr)
        .fetch(
            &format!("http://{}/again", selfish.addr)
                .parse()
                .expect("a url"),
        )
        .await;
    assert_eq!(fetched, Err("it redirected more than 5 times".to_string()));
    assert_eq!(
        selfish.requests(),
        6,
        "the first request and five redirects"
    );
}

/// A server that redirects every request to itself.
struct SelfRedirect {
    addr: SocketAddr,
    seen: Arc<AtomicUsize>,
}

impl SelfRedirect {
    fn start() -> SelfRedirect {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
        let addr = listener.local_addr().expect("its address");
        let seen = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                count.fetch_add(1, Ordering::SeqCst);
                let log = Mutex::new(Vec::new());
                serve_one(
                    stream,
                    &Answer::Redirect(format!("http://{addr}/again")),
                    &log,
                );
            }
        });
        SelfRedirect { addr, seen }
    }

    fn requests(&self) -> usize {
        self.seen.load(Ordering::SeqCst)
    }
}

/// With a proxy set that cannot be reached, the fetch fails and never goes to the server directly,
/// whether the proxy is SOCKS5 or HTTP.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_fetch_with_an_unreachable_proxy_fails_and_never_goes_direct() {
    let server = WebServer::start(Answer::Body(Arc::new(b"10.0.0.1\n".to_vec())));
    for kind in [ProxyType::Socks5, ProxyType::Http] {
        let network = Network {
            proxy: Some(ProxySetting {
                kind: kind.clone(),
                host: "127.0.0.1".to_string(),
                port: closed_port(),
                username: None,
                password: None,
            }),
            ..Network::default()
        };
        let fetched = Fetcher::new(network)
            .allowing(server.addr)
            .fetch(&server.url("/list").parse().expect("a url"))
            .await;
        let reason = fetched.expect_err("an unreachable proxy fails the fetch");
        assert!(
            reason.starts_with("the proxy could not be reached"),
            "{kind:?}: {reason}"
        );
    }
    assert_eq!(server.accepted(), 0, "nothing went direct");
}

/// With an HTTP proxy that works, the request goes to the proxy, and the server named in the address
/// hears nothing from this client.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_fetch_goes_through_an_http_proxy() {
    let server = WebServer::start(Answer::Body(Arc::new(b"never fetched\n".to_vec())));
    let proxy = WebServer::start(Answer::Body(Arc::new(b"10.0.0.1\n".to_vec())));
    let network = Network {
        proxy: Some(ProxySetting {
            kind: ProxyType::Http,
            host: "127.0.0.1".to_string(),
            port: proxy.addr.port(),
            username: Some("user".to_string()),
            password: Some("proxy-secret".to_string()),
        }),
        ..Network::default()
    };
    let fetched = Fetcher::new(network)
        .allowing(server.addr)
        .fetch(&server.url("/list").parse().expect("a url"))
        .await;
    assert_eq!(fetched, Ok(b"10.0.0.1\n".to_vec()));
    assert_eq!(
        proxy.requests(),
        vec![format!("GET {} HTTP/1.1", server.url("/list"))]
    );
    assert_eq!(server.accepted(), 0);
}

/// What a SOCKS5 stand-in read from one connection.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct SocksSeen {
    /// The user name and password of the login, when the client offered one.
    login: Option<(String, String)>,
    /// The request's address type: 1 an IPv4 address, 3 a name, 4 an IPv6 address.
    address_type: u8,
    host: String,
    port: u16,
}

/// The server side of one SOCKS5 handshake (RFC 1928, with the login of RFC 1929 when it is offered):
/// every connect request is granted, and nothing is connected anywhere.
fn socks5_handshake(stream: &mut TcpStream) -> Option<SocksSeen> {
    use std::io::Read;
    let mut seen = SocksSeen::default();
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).ok()?;
    if head[0] != 5 {
        return None;
    }
    let mut methods = vec![0u8; usize::from(head[1])];
    stream.read_exact(&mut methods).ok()?;
    if methods.contains(&2) {
        stream.write_all(&[5, 2]).ok()?;
        let mut start = [0u8; 2];
        stream.read_exact(&mut start).ok()?;
        let mut user = vec![0u8; usize::from(start[1])];
        stream.read_exact(&mut user).ok()?;
        let mut length = [0u8; 1];
        stream.read_exact(&mut length).ok()?;
        let mut password = vec![0u8; usize::from(length[0])];
        stream.read_exact(&mut password).ok()?;
        seen.login = Some((
            String::from_utf8_lossy(&user).into_owned(),
            String::from_utf8_lossy(&password).into_owned(),
        ));
        stream.write_all(&[1, 0]).ok()?;
    } else {
        stream.write_all(&[5, 0]).ok()?;
    }
    let mut request = [0u8; 4];
    stream.read_exact(&mut request).ok()?;
    seen.address_type = request[3];
    seen.host = match request[3] {
        1 => {
            let mut address = [0u8; 4];
            stream.read_exact(&mut address).ok()?;
            std::net::Ipv4Addr::from(address).to_string()
        }
        3 => {
            let mut length = [0u8; 1];
            stream.read_exact(&mut length).ok()?;
            let mut name = vec![0u8; usize::from(length[0])];
            stream.read_exact(&mut name).ok()?;
            String::from_utf8_lossy(&name).into_owned()
        }
        4 => {
            let mut address = [0u8; 16];
            stream.read_exact(&mut address).ok()?;
            std::net::Ipv6Addr::from(address).to_string()
        }
        _ => return None,
    };
    let mut port = [0u8; 2];
    stream.read_exact(&mut port).ok()?;
    seen.port = u16::from_be_bytes(port);
    // Granted, bound to 0.0.0.0:0.
    stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).ok()?;
    Some(seen)
}

/// A SOCKS5 proxy on loopback: it answers every handshake and grants every request, then answers the
/// request on the same connection with `answer`, so the "destination" is the stand-in itself.
struct SocksProxy {
    addr: SocketAddr,
    accepted: Arc<AtomicUsize>,
    /// The request lines it read after the handshakes, in order.
    requests: Arc<Mutex<Vec<String>>>,
    /// What every handshake that completed read, in order.
    handshakes: Arc<Mutex<Vec<SocksSeen>>>,
}

impl SocksProxy {
    fn start(answer: Answer) -> SocksProxy {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
        let addr = listener.local_addr().expect("its address");
        let accepted = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let handshakes = Arc::new(Mutex::new(Vec::new()));
        let (count, seen, done) = (
            Arc::clone(&accepted),
            Arc::clone(&requests),
            Arc::clone(&handshakes),
        );
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                count.fetch_add(1, Ordering::SeqCst);
                let answer = answer.clone();
                let seen = Arc::clone(&seen);
                let done = Arc::clone(&done);
                std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                    if let Some(read) = socks5_handshake(&mut stream) {
                        done.lock().expect("the handshake log").push(read);
                    }
                    serve_one(stream, &answer, &seen);
                });
            }
        });
        SocksProxy {
            addr,
            accepted,
            requests,
            handshakes,
        }
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("the request log").clone()
    }

    fn handshakes(&self) -> Vec<SocksSeen> {
        self.handshakes.lock().expect("the handshake log").clone()
    }
}

/// With a SOCKS5 proxy that works, the request goes through it and nothing goes direct: the name
/// reaches the proxy unresolved (address type 3, never looked up here), the request line is
/// origin-form, so it went through the tunnel and not to the proxy as an HTTP proxy request, and the
/// server named in the address hears nothing from this client. Proves the `socks` feature of reqwest
/// is really in the build: without it the client talks HTTP to the SOCKS port and the fetch fails.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_fetch_goes_through_a_socks5_proxy() {
    let server = WebServer::start(Answer::Body(Arc::new(b"never fetched\n".to_vec())));
    let proxy = SocksProxy::start(Answer::Body(Arc::new(b"10.0.0.1\n".to_vec())));
    let network = Network {
        proxy: Some(ProxySetting {
            kind: ProxyType::Socks5,
            host: "127.0.0.1".to_string(),
            port: proxy.addr.port(),
            username: Some("user".to_string()),
            password: Some("proxy-secret".to_string()),
        }),
        ..Network::default()
    };
    // A host that exists nowhere, so only the proxy could reach it and no lookup leaves the machine
    // (the destination name goes to the proxy; `.invalid` is reserved by RFC 2606).
    let url = format!("http://{}:{}/list.p2p", "lists.invalid", 8080);
    let fetched = Fetcher::new(network)
        .allowing(server.addr)
        .fetch(&url.parse().expect("a url"))
        .await;
    assert_eq!(fetched, Ok(b"10.0.0.1\n".to_vec()));
    assert_eq!(
        proxy.handshakes(),
        vec![SocksSeen {
            login: Some(("user".to_string(), "proxy-secret".to_string())),
            address_type: 3,
            host: "lists.invalid".to_string(),
            port: 8080,
        }],
        "the name was resolved by the proxy, never here"
    );
    assert_eq!(proxy.accepted(), 1, "the proxy was contacted once");
    assert_eq!(
        proxy.requests(),
        vec!["GET /list.p2p HTTP/1.1".to_string()],
        "the request went through the tunnel, not to the proxy as an HTTP proxy request"
    );
    assert_eq!(server.accepted(), 0);
}

/// With an interface set, the fetch is bound to its address: bound to an address this machine does
/// not have, the connection cannot be made and nothing reaches the server; bound to loopback it works.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_fetch_is_bound_to_the_interface() {
    let server = WebServer::start(Answer::Body(Arc::new(b"10.0.0.1\n".to_vec())));
    let url = server.url("/list").parse().expect("a url");
    let bound = |address: &str| Network {
        binding: Binding {
            name: Some("tun9".to_string()),
            addresses: vec![ip(address)],
        },
        ..Network::default()
    };
    let elsewhere = Fetcher::new(bound("192.0.2.1"))
        .allowing(server.addr)
        .fetch(&url)
        .await;
    assert!(elsewhere.is_err(), "{elsewhere:?}");
    assert_eq!(server.accepted(), 0, "nothing left unbound");
    let here = Fetcher::new(bound("127.0.0.1"))
        .allowing(server.addr)
        .fetch(&url)
        .await;
    assert_eq!(here, Ok(b"10.0.0.1\n".to_vec()));
}

/// An interface that is set and missing fails the fetch before anything is sent.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_fetch_with_the_interface_missing_fails() {
    let server = WebServer::start(Answer::Body(Arc::new(b"10.0.0.1\n".to_vec())));
    let network = Network {
        binding: Binding {
            name: Some("tun9".to_string()),
            addresses: Vec::new(),
        },
        ..Network::default()
    };
    let fetched = Fetcher::new(network)
        .allowing(server.addr)
        .fetch(&server.url("/list").parse().expect("a url"))
        .await;
    assert_eq!(
        fetched,
        Err("the network interface tun9 is not up".to_string())
    );
    assert_eq!(server.accepted(), 0);
}

/// `--offline`: no web address is fetched at all, unless it is the test's own allowed one.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_fetch_offline_stays_on_loopback() {
    let server = WebServer::start(Answer::Body(Arc::new(b"10.0.0.1\n".to_vec())));
    let offline = Network {
        offline: true,
        ..Network::default()
    };
    let url = server.url("/list").parse().expect("a url");
    let refused = Fetcher::new(offline.clone()).fetch(&url).await;
    assert_eq!(refused, Err("this run is offline".to_string()));
    let named = Fetcher::new(offline.clone())
        .fetch(&"https://lists.example/list".parse().expect("a url"))
        .await;
    assert_eq!(named, Err("this run is offline".to_string()));
    assert_eq!(server.accepted(), 0);
    let allowed = Fetcher::new(offline)
        .allowing(server.addr)
        .fetch(&url)
        .await;
    assert_eq!(allowed, Ok(b"10.0.0.1\n".to_vec()));
}

/// A body past 64 MiB is refused while it streams, whatever the server says about its length.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_body_over_the_cap_is_refused() {
    let mut body = b"10.4.4.4\n".to_vec();
    body.resize(64 * MIB + 1, b'#');
    let server = WebServer::start(Answer::Body(Arc::new(body)));
    let fetched = Fetcher::new(Network::default())
        .allowing(server.addr)
        .fetch(&server.url("/big").parse().expect("a url"))
        .await;
    assert_eq!(fetched, Err("it is larger than 64 MiB".to_string()));
}

/// Clearing the source empties the engine's filter and the state.
#[tokio::test(flavor = "multi_thread")]
async fn clearing_the_source_empties_the_filter() {
    let lib = Library::new("blocklist_clear");
    let good = write_file(lib.dir.path(), "good.p2p", b"good:10.1.1.1-10.1.1.2\n");
    let (mut client, task, session) =
        start(&lib, Some(path_text(&good)), EngineOptions::new(false)).await;
    loaded(&mut client, 1).await;
    assert!(!session.ip_filter().is_empty());

    save_source(&client, None);
    let state = state_until(&mut client, |state| *state == BlocklistState::default()).await;
    assert_eq!(state, BlocklistState::default());
    within(async {
        while !session.ip_filter().is_empty() {
            tokio::time::sleep(support::POLL).await;
        }
    })
    .await;
    shutdown(client, task).await;
}

/// A source that is neither an absolute path nor an http or https address is refused at the save and
/// nothing is loaded.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_source_is_refused_at_the_save() {
    let lib = Library::new("blocklist_bad_source");
    let (mut client, task, _session) = start(&lib, None, EngineOptions::new(false)).await;
    for source in [
        "relative/list.p2p",
        "ftp://lists.example/list",
        "http://user:secret@lists.example/list",
        "",
    ] {
        save_source(&client, Some(source.to_string()));
        assert_eq!(
            support::error_text(support::notice(&mut client).await),
            "Write a file path or an http or https address.",
            "{source}"
        );
    }
    shutdown(client, task).await;
}

/// A failed fetch's line never carries the address it was asked for, so a token in its query cannot
/// reach the state, a log or a screen.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_fetch_never_shows_the_query() {
    let lib = Library::new("blocklist_query");
    let server = WebServer::start(Answer::Close);
    let source = server.url("/list?pin=SECRET");
    let (mut client, task, _session) = start(
        &lib,
        Some(source.clone()),
        EngineOptions::new(false).with_blocklist_from(server.addr),
    )
    .await;
    let (_, line) = failed(&mut client).await;
    assert!(server.accepted() >= 1, "the request was made: {line}");
    assert!(!line.contains("SECRET"), "{line}");
    assert!(!line.contains("pin="), "{line}");
    let fetched = Fetcher::new(Network::default())
        .allowing(server.addr)
        .fetch(&source.parse().expect("a url"))
        .await;
    let reason = fetched.expect_err("a closed connection fails the fetch");
    assert!(!reason.contains("SECRET"), "{reason}");
    shutdown(client, task).await;
}

/// Two sources asked for back to back, the first one slow: the second is the one in force, and the
/// first, answered after it, never applies.
#[tokio::test(flavor = "multi_thread")]
async fn the_newest_load_wins() {
    let lib = Library::new("blocklist_newest");
    let gate = Arc::new(Gate::default());
    let slow = WebServer::start(Answer::Held(
        Arc::new(b"slow:10.7.7.0-10.7.7.255\n".to_vec()),
        Arc::clone(&gate),
    ));
    let second = write_file(lib.dir.path(), "second.p2p", b"second:10.8.8.1-10.8.8.2\n");
    let (mut client, task, session) = start(
        &lib,
        None,
        EngineOptions::new(false).with_blocklist_from(slow.addr),
    )
    .await;
    save_source(&client, Some(slow.url("/slow")));
    // The first load is in flight: its request has reached the slow server.
    within(async {
        while slow.requests().is_empty() {
            tokio::time::sleep(support::POLL).await;
        }
    })
    .await;
    save_source(&client, Some(path_text(&second)));
    let state = loaded(&mut client, 1).await;
    assert!(session.ip_filter().is_blocked(ip("10.8.8.1")));
    assert!(!session.ip_filter().is_blocked(ip("10.7.7.7")));

    // The slow server answers now, after the second load.
    gate.open();
    within(async {
        while !gate.answered() {
            tokio::time::sleep(support::POLL).await;
        }
    })
    .await;
    let after = loaded(&mut client, 1).await;
    assert_eq!(after, state, "the state is still the second load's");
    let filter = session.ip_filter();
    assert!(filter.is_blocked(ip("10.8.8.2")));
    assert!(
        !filter.is_blocked(ip("10.7.7.7")),
        "the first load never applied"
    );
    shutdown(client, task).await;
}

/// Updates asked for over and over while a big list loads: the loader never runs two blocking stages
/// at once, and the last request is the one in force.
#[tokio::test(flavor = "multi_thread")]
async fn repeated_updates_run_one_load_at_a_time() {
    let lib = Library::new("blocklist_one_at_a_time");
    let lines = 400_000;
    let mut text = Vec::with_capacity(lines * 16);
    for line in 0..lines {
        text.extend_from_slice(format!("10.{}.{}.1\n", (line >> 8) & 0xff, line & 0xff).as_bytes());
    }
    let big = write_file(lib.dir.path(), "big.txt", &text);
    let (client, task, session) = start(&lib, None, EngineOptions::new(false)).await;
    let (blocklist, loader) = Blocklist::spawn(session.clone(), None, None);
    let mut generation = 0;
    for _ in 0..12 {
        generation = blocklist.request(Some(path_text(&big)), Network::default());
        // Wait until this load's blocking work runs (or the load is already over), then ask again.
        within(async {
            while blocklist.blocking_now() == 0 && blocklist.subscribe().borrow().done < generation
            {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
        assert!(
            blocklist.blocking_peak() <= 1,
            "{} blocking stages ran at once",
            blocklist.blocking_peak()
        );
    }
    within(blocklist.settled(generation, support::DEADLINE)).await;
    let state = blocklist.state();
    assert_eq!(state.problem, None, "{state:?}");
    assert_eq!(state.ranges, lines, "{state:?}");
    assert_eq!(blocklist.blocking_peak(), 1);
    assert!(session.ip_filter().is_blocked(ip("10.1.2.1")));
    drop(blocklist);
    let _ = within(loader).await;
    shutdown(client, task).await;
}

/// A proxy whose URL cannot be built is a failed fetch with a message, and nothing goes direct.
#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_proxy_url_never_goes_direct() {
    let server = WebServer::start(Answer::Body(Arc::new(b"10.0.0.1\n".to_vec())));
    for kind in [ProxyType::Http, ProxyType::Socks5] {
        let network = Network {
            proxy: Some(ProxySetting {
                kind: kind.clone(),
                host: "pro{xy".to_string(),
                port: 3128,
                username: None,
                password: None,
            }),
            ..Network::default()
        };
        let fetched = Fetcher::new(network)
            .allowing(server.addr)
            .fetch(&server.url("/list").parse().expect("a url"))
            .await;
        assert_eq!(
            fetched,
            Err("the proxy setting cannot be used".to_string()),
            "{kind:?}"
        );
    }
    assert_eq!(server.accepted(), 0, "nothing went direct");
}

/// Every other spelling of loopback in a URL is refused before any connection: hexadecimal, octal and
/// decimal IPv4, a trailing dot, IPv4-mapped, NAT64 and 6to4 IPv6, and a name (with a trailing dot) that
/// resolves to loopback. The name goes to a resolver double, so no real lookup is made.
#[tokio::test(flavor = "multi_thread")]
async fn blocklist_literal_loopback_forms_are_refused() {
    let server = WebServer::start(Answer::Body(Arc::new(b"10.0.0.1\n".to_vec())));
    let port = server.addr.port();
    for literal in [
        format!("http://0x7f000001:{port}/"),
        format!("http://017700000001:{port}/"),
        format!("http://2130706433:{port}/"),
        format!("http://127.0.0.1.:{port}/"),
        format!("http://[::ffff:127.0.0.1]:{port}/"),
        format!("http://[64:ff9b::7f00:1]:{port}/"),
        format!("http://[2002:7f00:1::]:{port}/"),
    ] {
        let fetched = Fetcher::new(Network::default())
            .fetch(&literal.parse().expect("a url"))
            .await;
        assert_eq!(
            fetched,
            Err("the address is not a public one".to_string()),
            "{literal}"
        );
    }
    let fetched = Fetcher::new(Network::default())
        .with_lookup(Arc::new(Answers(vec![ip("127.0.0.1"), ip("::1")])))
        .fetch(&format!("http://localhost.:{port}/").parse().expect("a url"))
        .await;
    assert_eq!(fetched, Err("the name has no public address".to_string()));
    assert_eq!(server.accepted(), 0, "no connection was made");
}

/// A `Content-Length` over 64 MiB is refused as soon as the answer's head arrives, before any of the
/// body is read: the server here never sends one.
#[tokio::test(flavor = "multi_thread")]
async fn a_declared_length_over_the_cap_is_refused_early() {
    let server = WebServer::start(Answer::Declares(64 * MIB as u64 + 1));
    let fetched = within(
        Fetcher::new(Network::default())
            .allowing(server.addr)
            .fetch(&server.url("/big").parse().expect("a url")),
    )
    .await;
    assert_eq!(fetched, Err("it is larger than 64 MiB".to_string()));
}
