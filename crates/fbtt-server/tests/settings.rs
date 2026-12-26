//! The server's own settings over the API: the normal speed limits, the alternative pair with its window
//! and the downloads section, saved to the server's `config.yaml` so they survive a restart.
//!
//! These are the parts that only show up over http: which credential may reach the routes, what the
//! answers say, and what lands in the file. What a change means for the engine and the downloads
//! automation is checked where those live (`fbtt-core`), and the shape of the view in `fbtt_core`'s own
//! tests; here the questions are who may write, what they get, and what the file holds afterwards.
//!
//! The engine settings are loopback-only, as in `tests/web_session.rs`: nothing here can leave the
//! machine, and every wait has a deadline so a server that stops answering is a failure with a message
//! instead of a hung test job.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use fbtt_core::config::Limits;
use fbtt_core::scratch::ScratchDir;
use fbtt_core::{
    AltSpeedConfig, AuthConfig, ClockTime, Config, ConnectionConfig, Day, DeviceEntry,
    DownloadsConfig, EngineOptions, Interface, Interfaces, LibraryLock, Paths, PrivacyConfig,
    ProxySetting, ProxyType, Schedule, SeedAction, SeedingConfig, ServerConfig, UserEntry,
};
use fbtt_server::LOGIN_NAMESPACE;
use fbtt_server::auth::password;
use fbtt_server::{DesktopAccess, Server};
use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use ssh_key::{Algorithm, HashAlg, LineEnding, PrivateKey, rand_core::UnwrapErr};

/// How long a test waits for anything from the server. Starting an engine takes a moment and an Argon2
/// verify is meant to be slow; nothing here should take longer than that many times over.
const DEADLINE: Duration = Duration::from_secs(60);
/// The account these tests sign in as, and the password it signs in with. Neither is a secret: this is a
/// test log, and the point of the pair is that the account is on the config's list.
const USER: &str = "alice";
const SECRET: &str = "hunter2";
/// The secret the desktop app launches an engine with, as long as the shortest `start_desktop` accepts.
/// A test value, not anybody's credential.
const LAUNCH_SECRET: &str = "launch-secret-for-this-test-only-0123456789";
/// The header a change carries its session's CSRF token in. Named here rather than imported: the server's
/// own copy of the name is a detail of its guard, and a test that spelled it differently would be testing
/// the test.
const CSRF: &str = "x-csrf-token";
/// A real Ed25519 public key line, for the one test that puts a device in the file by hand: what a
/// person pastes into `authorized_keys`. Nothing here verifies a signature; the key only has to be one.
const PUBLIC_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJ8DMsPmXeaez8OSQsPlY1gfyaNUfLtK9VVHPGZJ8ay8 settings test";
/// A second real Ed25519 public key line, so a test that races a device removal against a device add is
/// about two different keys rather than one key under two names. A key line, nothing more; nothing here
/// verifies a signature with it.
const OTHER_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIDhj3vphewkV33lT9kbTx4mTkKc5zaWFUuQlm65H6IG/ settings race test";
/// The stand-in program these tests name as `downloads.on_complete`: this test binary's own path, which is
/// absolute, is really there and is not a batch file - the three things the route checks a program for.
/// Making the engine name it is about the *value* the route takes; nothing here starts it.
fn fake() -> PathBuf {
    std::env::current_exe().expect("this test binary's own path")
}

/// Runs `what` under the deadline, so a server that never answers is a failure with a message rather than
/// a hung test job.
async fn within<T>(what: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(DEADLINE, what)
        .await
        .unwrap_or_else(|_| panic!("nothing happened within {} seconds", DEADLINE.as_secs()))
}

/// The wall a schedule test stands a server on: the tick the scheduler counts, and the readings it
/// gets between them. A fn pointer - the fixed walls these tests use - so a restart can hand the next
/// run the same wall as is (see [`Served::start_with_clock`] and [`Served::restart`]).
type ScheduleWall = (Duration, fn() -> (Day, ClockTime));

/// A server with a library of its own, on a scratch directory kept alive beside it.
struct Served {
    /// The scratch library, removed when this goes down. Held for no other reason than that everything
    /// the server writes is inside it.
    dir: ScratchDir,
    /// Where `config.yaml` and the state file are.
    paths: Paths,
    server: Server,
    /// The scheduler tick and clock given to this server, `None` when it reads the machine's own wall:
    /// held so [`restart`](Self::restart) hands the next run the same wall the first ran on, and no
    /// schedule assertion here ever depends on the minute the test job started in.
    clock: Option<ScheduleWall>,
}

impl Served {
    /// A server on a library in a scratch directory named after `tag`, configured by `base`. The
    /// directory is made here and handed to `base`, so the config can name its download folder as soon as
    /// it knows where it is; what comes back is resolved the way a run resolves it.
    async fn start(tag: &str, base: impl FnOnce(&Path) -> Config) -> Served {
        let dir = ScratchDir::new(tag);
        let paths = Paths {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
        };
        let config = base(dir.path()).resolve(&paths);
        let lock = LibraryLock::acquire(&paths.lock_file()).expect("lock the library");
        let server = within(Server::start_with_settings(
            loopback(&config),
            config,
            &paths,
            lock,
        ))
        .await
        .expect("start the server");
        Served {
            dir,
            paths,
            server,
            clock: None,
        }
    }

    /// [`start`](Self::start) with the alt-speed scheduler's tick and wall handed to the server: what the
    /// schedule tests need, so a window's answer comes from the test's own readings and a server with an
    /// enabled schedule never reads the machine's clock (see [`Server::start_with_clock`]). The tick is not
    /// production's minute either, so an edge lands on the next reading rather than the next real minute.
    async fn start_with_clock(
        tag: &str,
        tick: Duration,
        wall: fn() -> (Day, ClockTime),
        base: impl FnOnce(&Path) -> Config,
    ) -> Served {
        let dir = ScratchDir::new(tag);
        let paths = Paths {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
        };
        let config = base(dir.path()).resolve(&paths);
        let lock = LibraryLock::acquire(&paths.lock_file()).expect("lock the library");
        let server = within(Server::start_with_clock(
            loopback(&config),
            config,
            &paths,
            lock,
            tick,
            wall,
        ))
        .await
        .expect("start the server");
        Served {
            dir,
            paths,
            server,
            clock: Some((tick, wall)),
        }
    }

    /// The same, on the desktop app's engine: [`Server::start_desktop`] with [`LAUNCH_SECRET`] and no
    /// origins, which no request here sends.
    async fn start_desktop(tag: &str, expose: bool, base: impl FnOnce(&Path) -> Config) -> Served {
        let dir = ScratchDir::new(tag);
        let paths = Paths {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
        };
        let config = base(dir.path()).resolve(&paths);
        let lock = LibraryLock::acquire(&paths.lock_file()).expect("lock the library");
        let access = DesktopAccess {
            launch_secret: LAUNCH_SECRET.to_string(),
            origins: Vec::new(),
            expose,
            roots: None,
            proxy_password: None,
        };
        let server = within(Server::start_desktop(
            loopback(&config),
            config,
            &paths,
            lock,
            access,
        ))
        .await
        .expect("start the server");
        Served {
            dir,
            paths,
            server,
            clock: None,
        }
    }

    /// [`start`](Self::start) with the run's options handed to the server ([`Server::start_with_options`])
    /// and the engine settings `settings` makes from the config: what the privacy and `--offline` tests
    /// need, an interface list they control and the override the run keeps.
    async fn start_with_options(
        tag: &str,
        options: EngineOptions,
        settings: fn(&Config) -> fbt::Settings,
        base: impl FnOnce(&Path) -> Config,
    ) -> Served {
        let dir = ScratchDir::new(tag);
        let paths = Paths {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
        };
        let config = base(dir.path()).resolve(&paths);
        let lock = LibraryLock::acquire(&paths.lock_file()).expect("lock the library");
        let server = within(Server::start_with_options(
            settings(&config),
            config,
            &paths,
            lock,
            options,
        ))
        .await
        .expect("start the server");
        Served {
            dir,
            paths,
            server,
            clock: None,
        }
    }

    /// The address to send requests to.
    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.server.local_addr())
    }

    /// Where this server's `config.yaml` is.
    fn file(&self) -> PathBuf {
        self.paths.config_file()
    }

    /// The download folder a run of `base` resolves to: `<scratch>/downloads`.
    fn download_dir(&self) -> PathBuf {
        self.dir.path().join("downloads")
    }

    /// Stops serving, saves and releases the library, then starts again on the same library, with its
    /// config read back from the file - the restart that says a save survives.
    async fn restart(self) -> Served {
        let Served {
            dir,
            paths,
            server,
            clock,
        } = self;
        within(server.shutdown()).await.expect("the last save ran");
        let config = Config::load_for_edit(&paths.config_file())
            .expect("the config reads back")
            .expect("a file was written");
        let config = config.resolve(&paths);
        let lock = LibraryLock::acquire(&paths.lock_file()).expect("lock the library");
        // The next run gets the wall the first one ran on: a schedule assertion survives a restart only
        // if it does not depend on which minute the restart happens in.
        let server = match clock {
            Some((tick, wall)) => within(Server::start_with_clock(
                loopback(&config),
                config,
                &paths,
                lock,
                tick,
                wall,
            ))
            .await
            .expect("start the server again"),
            None => within(Server::start_with_settings(
                loopback(&config),
                config,
                &paths,
                lock,
            ))
            .await
            .expect("start the server again"),
        };
        Served {
            dir,
            paths,
            server,
            clock,
        }
    }

    /// Writes `config` to `config.yaml` as it stands, unresolved: what a person editing the file by hand
    /// leaves behind, and what a route reading it has to keep.
    fn save_config(&self, config: &Config) {
        let file = self.file();
        fs::create_dir_all(file.parent().expect("the config directory"))
            .expect("make the config directory");
        config.save(&file).expect("write the config file");
    }

    /// Stops serving and drops the scratch directory, so nothing is removed while a write is in flight.
    async fn stop(self) {
        let Served { dir, server, .. } = self;
        within(server.shutdown()).await.expect("the last save ran");
        drop(dir);
    }
}

/// The wall the schedule tests stand the servers on: Wednesday noon, every reading. Equal answers
/// make "this window is open right now" and "this one is closed" hold on every run whatever day and
/// hour the test job starts in, and a fn pointer means a restart hands the same wall to the next run
/// as is (see [`Served::start_with_clock`]).
fn wednesday_noon() -> (Day, ClockTime) {
    (
        Day::Wed,
        ClockTime {
            hour: 12,
            minute: 0,
        },
    )
}

/// The settings every engine here runs on: this config's, with the listening moved to loopback on a port
/// the OS picks and with DHT, LSD, UPnP and NAT-PMP turned off.
fn loopback(config: &Config) -> fbt::Settings {
    // Before the proxy: the server applies the config's own and keeps these as what removing it restores.
    let mut settings = config.settings_before_proxy();
    settings.listen_addrs = vec!["127.0.0.1:0".parse().expect("a loopback listen address")];
    settings.dht_enabled = false;
    settings.enable_lsd = false;
    settings.enable_upnp = false;
    settings.enable_natpmp = false;
    settings
}

/// A config that serves on a port the OS picks, with [`USER`] as its only account, logins on and
/// downloads in `<scratch>/downloads`.
fn with_alice(scratch: &Path) -> Config {
    Config {
        download_dir: scratch.join("downloads"),
        server: Some(ServerConfig {
            bind: "127.0.0.1:0".parse().expect("a loopback bind address"),
            auth: AuthConfig {
                enabled: Some(true),
                users: vec![UserEntry {
                    name: USER.to_string(),
                    password_hash: password::hash(SECRET),
                }],
                devices: Vec::new(),
            },
            ..ServerConfig::default()
        }),
        ..Config::default()
    }
}

/// The client every request goes through: no redirects followed, no per-request timeout ([`within`]
/// bounds a test), and no proxy (every URL here is `127.0.0.1`). It has no cookie store, so a cookie is
/// only ever on a request a test put it on.
fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .expect("an http client")
}

/// A web server on `127.0.0.1:0` answering every request with one body, counting the connections it
/// accepted: the stand-in GitHub the update check asks. A std thread, so the server's own timing
/// never holds up an answer.
struct UpdatesServer {
    addr: SocketAddr,
    accepted: Arc<AtomicUsize>,
}

impl UpdatesServer {
    fn start(body: Vec<u8>) -> UpdatesServer {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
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

    /// How many connections the server has accepted: the checker asking is the proof the switch
    /// reached it.
    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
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

/// A `GET` with the bearer token.
async fn get_bearer(client: &reqwest::Client, url: &str, token: &str) -> Response {
    within(client.get(url).bearer_auth(token).send())
        .await
        .expect("the server answered")
}

/// A `PUT` of `body` with the bearer token: one send, the `Response` as it came. A test that WANTS the
/// bind refusal (see [`put_bearer`]) sends the save with this.
async fn put_bearer_once(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    body: Value,
) -> Response {
    within(client.put(url).bearer_auth(token).json(&body).send())
        .await
        .expect("the server answered")
}

/// A `PUT` of `body` with the bearer token, sent again when the engine refuses the save because another
/// socket took its port. Under a proxy the engine reports a peer port it does not hold, another test of
/// this binary can be handed that port, and the save's rebuild of the engine's network then cannot bind
/// it and is refused with `500`, the file and the keychain rolled back. The engine has no bound address
/// left after such a refusal, so the same save sent again binds a new port and applies. Sends the save
/// up to three times and returns the first answer that is not that refusal, or the last one when all
/// three are. A test that WANTS the refusal uses [`put_bearer_once`].
async fn put_bearer(client: &reqwest::Client, url: &str, token: &str, body: Value) -> Response {
    for attempt in 1..=3 {
        let response = put_bearer_once(client, url, token, body.clone()).await;
        let status = response.status();
        if status != StatusCode::INTERNAL_SERVER_ERROR {
            return response;
        }
        let headers = response.headers().clone();
        let bytes = within(response.bytes())
            .await
            .expect("the refusal's body")
            .to_vec();
        let refused = String::from_utf8_lossy(&bytes).contains("cannot bind the peer listener");
        if !refused || attempt == 3 {
            // The refusal's body was read to judge it, so the answer is rebuilt from what came: the
            // same status, headers and bytes.
            let mut rebuilt = Response::from(
                axum::http::Response::builder()
                    .status(status)
                    .body(bytes)
                    .expect("the status of the answer"),
            );
            rebuilt.headers_mut().extend(headers);
            return rebuilt;
        }
    }
    unreachable!("the third send answers before the loop ends")
}

/// A `POST` of `body` with the bearer token.
async fn post_bearer(client: &reqwest::Client, url: &str, token: &str, body: Value) -> Response {
    within(client.post(url).bearer_auth(token).json(&body).send())
        .await
        .expect("the server answered")
}

/// A `PUT` of `body` carrying the session cookie and its CSRF token.
async fn put_cookie(
    client: &reqwest::Client,
    url: &str,
    cookie: &str,
    csrf: &str,
    body: Value,
) -> Response {
    within(
        client
            .put(url)
            .header(reqwest::header::COOKIE, cookie)
            .header(CSRF, csrf)
            .json(&body)
            .send(),
    )
    .await
    .expect("the server answered")
}

/// A password login at `/api/v1/auth/session`: the bearer token the protected requests here use.
async fn bearer(served: &Served) -> String {
    let response = within(
        http()
            .post(served.url("/api/v1/auth/session"))
            .basic_auth(USER, Some(SECRET))
            .send(),
    )
    .await
    .expect("the login reached the server");
    let body = body(response).await;
    body["token"]
        .as_str()
        .expect("a login that answers with a token")
        .to_string()
}

/// A browser sign-in, from the password to the `fbtt_session` value and the CSRF value a change needs.
async fn sign_in(served: &Served) -> (String, String) {
    let response = within(
        http()
            .post(served.url("/api/v1/auth/web-session"))
            .json(&json!({ "user": USER, "password": SECRET }))
            .send(),
    )
    .await
    .expect("the sign-in reached the server");
    let status = response.status();
    assert_eq!(status, StatusCode::OK, "a sign-in that did not succeed");
    let cookie = response
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .expect("an answer that sets a cookie")
        .split(';')
        .next()
        .expect("a cookie line")
        .to_string();
    let body = body(response).await;
    let csrf = body["csrf"].as_str().expect("a CSRF value").to_string();
    (cookie, csrf)
}

/// The JSON a response carries, which every route here answers in - errors included.
async fn body(response: Response) -> Value {
    within(response.json::<Value>()).await.expect("a JSON body")
}

/// The `{error: {code, message}}` every error here carries, so one parse handles the whole API.
async fn error_of(response: Response) -> (StatusCode, String, String) {
    let status = response.status();
    let body = body(response).await;
    let code = body["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("an error without a code in it: {body}"))
        .to_string();
    let message = body["error"]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("an error without a message in it: {body}"))
        .to_string();
    (status, code, message)
}

/// The `speed` half of a settings write: the normal pair as a person states it, in KiB/s.
fn speed(
    download_kib: u64,
    upload_kib: u64,
    queue: (Option<usize>, Option<usize>, Option<usize>),
) -> Value {
    json!({
        "download_kib": download_kib,
        "upload_kib": upload_kib,
        "active_downloads": queue.0,
        "active_seeds": queue.1,
        "active_total": queue.2,
    })
}

/// [`with_alice`], plus the two rate pairs and the window a settings run leaves behind: the normal pair at
/// `normal` KiB/s, the alternative pair at `alt` KiB/s, the switch as `active`, and the schedule as given.
/// A test that hands [`Schedule::default()`] gets a server whose own schedule asks nothing of the clock,
/// which is what keeps every rate assertion below about this run and not about the minute it runs in.
fn alt_config(
    normal: (u64, u64),
    alt: (u64, u64),
    active: bool,
    schedule: Schedule,
) -> impl FnOnce(&Path) -> Config {
    move |scratch| Config {
        limits: Limits {
            download_kib: normal.0,
            upload_kib: normal.1,
            ..Limits::default()
        },
        alt_speed: AltSpeedConfig {
            download_kib: alt.0,
            upload_kib: alt.1,
            active,
            schedule,
        },
        ..with_alice(scratch)
    }
}

/// The alternative pair as the API takes it: the two rates, the switch as the screen last read it (the
/// rates route does not write it), and the window, with `days` as the array the request carries.
fn alt_speed_body(
    download_kib: u64,
    upload_kib: u64,
    active: bool,
    enabled: bool,
    from: &str,
    to: &str,
    days: Value,
) -> Value {
    json!({
        "download_kib": download_kib,
        "upload_kib": upload_kib,
        "active": active,
        "schedule": {"enabled": enabled, "from": from, "to": to, "days": days},
    })
}

/// The alternative pair `config.yaml` holds now, as a run reads it.
fn file_alt_speed(served: &Served) -> AltSpeedConfig {
    Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("a file was written")
        .alt_speed
}

/// The seeding section as the API takes it: the ratio and the minutes, with the action as the
/// lowercase word the plan spells.
fn seeding_body(ratio: Value, minutes: Value, action: &str) -> Value {
    json!({
        "ratio": ratio,
        "minutes": minutes,
        "action": action,
    })
}

/// The seeding section `config.yaml` holds now, as a run reads it.
fn file_seeding(served: &Served) -> SeedingConfig {
    Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("a file was written")
        .seeding
}

/// The connection section as the API takes it: the port and the whole section, flat.
fn connection_body(
    listen_port: u16,
    random_port: bool,
    upnp: bool,
    natpmp: bool,
    max_connections: usize,
    max_connections_per_torrent: usize,
    encryption: &str,
) -> Value {
    json!({
        "listen_port": listen_port,
        "random_port": random_port,
        "upnp": upnp,
        "natpmp": natpmp,
        "max_connections": max_connections,
        "max_connections_per_torrent": max_connections_per_torrent,
        "encryption": encryption,
    })
}

/// The connection section `config.yaml` holds now, as a run reads it.
fn file_connection(served: &Served) -> ConnectionConfig {
    Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("a file was written")
        .connection
}

/// A loopback port with nothing listening on it, so a bind to it succeeds the way a free port
/// should.
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
    let port = listener.local_addr().expect("its address").port();
    drop(listener);
    port
}

/// A loopback port free for both TCP and UDP, for a port the engine is to LISTEN on: the engine
/// binds both on one port and refuses the change when either fails. It comes from the UDP
/// allocator (so it sits in no block reserved for UDP, the Windows case) and a TCP bind on it
/// proves TCP can use it too. Both probes are dropped before the port is returned.
fn listen_port() -> u16 {
    for _ in 0..20 {
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").expect("a probe UDP socket");
        let local = udp.local_addr().expect("the probe UDP address");
        let tcp_free = std::net::TcpListener::bind(local).is_ok();
        drop(udp);
        if tcp_free {
            return local.port();
        }
    }
    panic!("no port free for both TCP and UDP in 20 tries")
}

/// Sends a connection save, retrying with a new port when the engine refused the bind: a port the
/// test picked can be taken between the pick and the save. Returns the answer to the port that was
/// saved, and the port it was saved with.
async fn save_connection(
    client: &reqwest::Client,
    served: &Served,
    token: &str,
    base: impl Fn(u16) -> Value,
) -> (StatusCode, Value, u16) {
    let mut port = listen_port();
    let mut last = String::new();
    for _ in 0..3 {
        let response = put_bearer(
            client,
            &served.url("/api/v1/settings/connection"),
            token,
            base(port),
        )
        .await;
        let status = response.status();
        let value = body(response).await;
        let refused = status == StatusCode::BAD_REQUEST
            && value["error"]["message"]
                .as_str()
                .is_some_and(|line| line.contains("Can't listen on port"));
        if !refused {
            return (status, value, port);
        }
        last = value["error"]["message"]
            .as_str()
            .expect("a refusal carries the engine's line")
            .to_string();
        port = listen_port();
    }
    panic!("the engine refused every port the test offered; the last refusal: {last}")
}

/// The downloads section as the API takes it. `program` is the one key that may be absent: `None` leaves
/// it out (keep the program the file has), `Some(None)` sends `program: null` (run nothing), and
/// `Some(Some(_))` names one.
fn downloads_body(
    default_dir: &Path,
    unfinished_dir: Option<&Path>,
    watch_dir: Option<&Path>,
    start_paused: bool,
    program: Option<Option<&Path>>,
) -> Value {
    let mut body = json!({
        "default_dir": default_dir,
        "unfinished_dir": unfinished_dir,
        "start_paused": start_paused,
        "watch_dir": watch_dir,
    });
    if let Some(program) = program {
        body["on_complete"] = match program {
            Some(program) => json!({ "program": program }),
            None => json!({ "program": Value::Null }),
        };
    }
    body
}

/// The bytes of a file, for the tests that say a refused write left it exactly as it was.
fn bytes(path: &Path) -> Vec<u8> {
    fs::read(path).expect("the file is where it was")
}

/// A fresh Ed25519 device key whose private half this test owns, so a key login can really be made and then
/// really refused. What the device routes take is only the public line; the signature needs the private one.
fn keypair() -> PrivateKey {
    let mut rng = UnwrapErr(getrandom::SysRng);
    PrivateKey::random(&mut rng, Algorithm::Ed25519).expect("an ed25519 key")
}

/// The one-line OpenSSH public key of `key`: what a config stores and what a request names.
fn public_line(key: &PrivateKey) -> String {
    key.public_key().to_openssh().expect("the public key line")
}

/// The armored `sshsig` `key` makes over the challenge nonce spelled `nonce`, in the login namespace -
/// what a device sends to answer a challenge.
fn sign(nonce: &str, key: &PrivateKey) -> String {
    let bytes = BASE64_URL_SAFE_NO_PAD
        .decode(nonce)
        .expect("the nonce we were given");
    key.sign(LOGIN_NAMESPACE, HashAlg::Sha512, &bytes)
        .expect("sign the challenge")
        .to_pem(LineEnding::LF)
        .expect("armour the signature")
}

/// A key login with `key` - the challenge, the answer it is signed with - and the session route's answer.
/// The challenge route issues a nonce whether or not it knows the key, so a refusal for a key this server no
/// longer has is the session route's, which is what a test reads.
async fn key_login(served: &Served, key: &PrivateKey) -> Response {
    let client = http();
    let base = served.url("");
    let line = public_line(key);
    let challenge = within(
        client
            .post(format!("{base}/api/v1/auth/challenge"))
            .json(&json!({ "public_key": line }))
            .send(),
    )
    .await
    .expect("the challenge reached the server");
    assert_eq!(
        challenge.status(),
        StatusCode::OK,
        "a challenge is issued whether or not the key is known",
    );
    let nonce = body(challenge).await["nonce"]
        .as_str()
        .expect("a nonce")
        .to_string();
    within(
        client
            .post(format!("{base}/api/v1/auth/session"))
            .json(&json!({
                "public_key": line,
                "nonce": nonce,
                "signature": sign(&nonce, key),
            }))
            .send(),
    )
    .await
    .expect("the login reached the server")
}

/// The device names the API lists, sorted: what `GET /api/v1/auth/devices` answers, which is the list a key
/// login is checked against.
async fn listed_devices(client: &reqwest::Client, url: &str, token: &str) -> Vec<String> {
    let listed = body(get_bearer(client, url, token).await).await;
    let mut names: Vec<String> = listed
        .as_array()
        .expect("a list of devices")
        .iter()
        .map(|row| row["name"].as_str().expect("a name").to_string())
        .collect();
    names.sort();
    names
}

/// The device names `config.yaml` holds, sorted.
fn file_devices(served: &Served) -> Vec<String> {
    let config = Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("a file was written");
    let mut names: Vec<String> = config
        .server
        .as_ref()
        .expect("a server section")
        .auth
        .devices
        .iter()
        .map(|device| device.name.clone())
        .collect();
    names.sort();
    names
}

/// Waits until the number a `watch` receiver carries reaches `want`, and returns it. What it counts is
/// published in order and only ever rises, so a `want`'s worth of arrivals reads back as exactly `want`.
async fn wait_until(count: &mut tokio::sync::watch::Receiver<u64>, want: u64) -> u64 {
    while *count.borrow_and_update() < want {
        within(count.changed()).await.expect("the count moved");
    }
    *count.borrow_and_update()
}

/// Repeats the bearer `GET` at `url` until the answer satisfies `is_done`, and returns that answer: what
/// the schedule tests use to watch this server's own loop act, since the reading that produces the edge
/// is the injected clock's next tick and not something a request can make happen. Bounded by the same
/// [`DEADLINE`] every other wait here uses, so a server that never acts fails with a message.
async fn get_until(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    is_done: impl Fn(&Value) -> bool,
) -> Value {
    within(async {
        loop {
            let answer = body(get_bearer(client, url, token).await).await;
            if is_done(&answer) {
                return answer;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
}

/// Opens the save hold when a test goes out of scope, including on the way out of a failed assertion: tokio
/// waits for every blocking job when a runtime is dropped, and a parked save only stops waiting when somebody
/// opens the hold. Releasing twice costs nothing.
struct ReleaseSaves<'a>(&'a Server);

impl Drop for ReleaseSaves<'_> {
    fn drop(&mut self) {
        self.0.release_parked_config_saves();
    }
}

// ---------------------------------------------------------------------------
// What the settings screen reads
// ---------------------------------------------------------------------------

/// `GET /api/v1/settings` answers the normal pair as `config.yaml` holds it, never the pair the engine
/// happens to be running under: the engine's own route changes what it runs without touching the file, and
/// a screen that read the running rates under the heading that edits the normal ones would take them back
/// as the normal ones on its next save. What the engine is *really* under is fbt-api's own `/api/v1/session`
/// route's answer, which is why this test reads both and asks them different questions.
#[tokio::test(flavor = "multi_thread")]
async fn get_settings_reports_the_normal_pair_and_downloads() {
    let served = Served::start("settings-get", with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    // fbt-api's own route, in bytes per second: 100 KiB/s.
    let response = within(
        client
            .put(served.url("/api/v1/session/limits"))
            .bearer_auth(&token)
            .json(&json!({ "download": 100 * 1024, "upload": 0 }))
            .send(),
    )
    .await
    .expect("the server answered");
    assert!(
        response.status().is_success(),
        "the engine's own limits route did not answer: {}",
        response.status(),
    );

    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"],
        100 * 1024,
        "the engine route's own answer says what the engine is under: {session}",
    );
    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(
        view["speed"]["download_kib"], 0,
        "the settings view reports the file's pair, which this run started under and the engine route did not write: {view}",
    );
    assert_eq!(
        view["downloads"]["default_dir"],
        served.download_dir().to_string_lossy().as_ref(),
        "the downloads section reports the folder this run works in: {view}",
    );
    assert_eq!(
        view["downloads"]["on_complete"]["editable"], false,
        "a password session may not name a program to run on this machine: {view}",
    );

    served.stop().await;
}

/// A folder written relatively in `config.yaml` is a folder in the library directory once the run resolves
/// it, and the settings screen has to report the folder the run would work in rather than the spelling the
/// file happens to use. The file is read back on the first write, so that is where a stale unresolved copy
/// would surface: after a save, `GET` answers the resolved folder.
#[tokio::test(flavor = "multi_thread")]
async fn settings_report_a_relative_download_dir_resolved() {
    let served = Served::start("settings-relative", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    // A config a person wrote by hand, naming the download folder relatively: the run resolves that against
    // the library directory, and so must anything that reads the file back.
    let mut written = with_alice(served.dir.path());
    written.download_dir = PathBuf::from("downloads");
    served.save_config(&written);

    // A write is what reads the file back in; a speed save is the smallest one that does.
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/speed"),
        &token,
        speed(64, 0, (None, None, None)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK, "a speed save");

    let expected = served.paths.data_dir.join("downloads");
    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(
        view["downloads"]["default_dir"],
        expected.to_string_lossy().as_ref(),
        "a relative folder is reported as the absolute one this run would work in: {view}",
    );

    served.stop().await;
}

// ---------------------------------------------------------------------------
// Speed: applied and saved
// ---------------------------------------------------------------------------

/// A speed save does two things and the order matters: the file gets the limits, and then the engine is
/// put under them. Written to `config.yaml`, they are there again the next time this library is served.
#[tokio::test(flavor = "multi_thread")]
async fn put_speed_applies_and_survives_restart() {
    let served = Served::start("settings-speed", with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/speed"),
        &token,
        speed(64, 32, (Some(2), Some(3), Some(4))),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a speed save answers the settings it made",
    );
    let view = body(response).await;
    assert_eq!(view["speed"]["download_kib"], 64, "{view}");

    // The engine itself is running under them: fbt-api's session route reads the live values, in bytes
    // per second.
    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"],
        64 * 1024,
        "the running download limit is 64 KiB/s in bytes: {session}",
    );
    assert_eq!(
        session["upload_limit"],
        32 * 1024,
        "and the upload one is 32 KiB/s: {session}",
    );
    let queue = body(get_bearer(&client, &served.url("/api/v1/session/queue"), &token).await).await;
    assert_eq!(queue["active_downloads"], 2, "{queue}");
    assert_eq!(queue["active_seeds"], 3, "{queue}");
    assert_eq!(queue["active_limit"], 4, "{queue}");

    // Stop and serve the same library again, the config read back from the file: the limits survive.
    let served = served.restart().await;
    let client = http();
    let token = bearer(&served).await;
    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(
        view["speed"]["download_kib"], 64,
        "the saved download limit is what the next run starts under: {view}",
    );
    assert_eq!(
        view["speed"]["upload_kib"], 32,
        "and the upload one: {view}",
    );

    served.stop().await;
}

// ---------------------------------------------------------------------------
// Alternative limits: the second pair, its switch and its window
// ---------------------------------------------------------------------------

/// The window of the plan's example, `22:00` on Friday until `06:00`: it belongs to the day it starts
/// on, and a file and a view that still hold it after a save and a restart are the point of the save.
fn friday_window() -> Schedule {
    Schedule {
        enabled: true,
        from: ClockTime {
            hour: 22,
            minute: 0,
        },
        to: ClockTime { hour: 6, minute: 0 },
        days: vec![Day::Fri],
    }
}

/// The seven day names, in the order the file writes them: what `days` holds when nobody chose, and
/// what the view of a config without the section answers, part for part.
const ALL_DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// `PUT /api/v1/settings/alt-speed` answers the pair it wrote and the window it wrote with it, leaves
/// the normal pair and the switch alone, and the file then holds all three: the next start of this
/// library reads the same pair and the same window out of the same file, which is the whole promise a
/// settings save makes.
#[tokio::test(flavor = "multi_thread")]
async fn put_alt_speed_saves_and_answers_the_view() {
    // The normal pair at 7 KiB/s and no alternative pair at all, which is how a file from before this
    // section reads: the rates the engine runs under are the normal ones, and the switch has nothing
    // yet to say about them. The scheduler stands on the test's own clock and tick: the Friday window
    // this test saves is closed at every reading this run will ever get, so every rate assertion below
    // is about this run and not about the minute the test job happens to start in - on the machine's
    // own wall a suite run on a Friday night would have had the window open on the server before the
    // first assertion ran.
    let served = Served::start_with_clock(
        "settings-alt-save",
        Duration::from_millis(25),
        wednesday_noon,
        alt_config((7, 4), (0, 0), false, Schedule::default()),
    )
    .await;
    let client = http();
    let token = bearer(&served).await;

    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"],
        7 * 1024,
        "this run starts under the normal pair: {session}",
    );

    // Rates and window, with the body carrying `active: true` - a screen shows the switch it read, and
    // a rates save that wrote its copy back would move a switch nobody touched.
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/alt-speed"),
        &token,
        alt_speed_body(30, 5, true, true, "22:00", "06:00", json!(["fri"])),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "an alternative save answers the settings it made",
    );
    let view = body(response).await;
    assert_eq!(view["alt_speed"]["download_kib"], 30, "{view}");
    assert_eq!(view["alt_speed"]["upload_kib"], 5, "{view}");
    assert_eq!(
        view["alt_speed"]["active"], false,
        "the switch stays where the file had it: {view}",
    );
    assert_eq!(view["alt_speed"]["schedule"]["enabled"], true, "{view}");
    assert_eq!(view["alt_speed"]["schedule"]["from"], "22:00", "{view}");
    assert_eq!(view["alt_speed"]["schedule"]["to"], "06:00", "{view}");
    assert_eq!(
        view["alt_speed"]["schedule"]["days"],
        json!(["fri"]),
        "{view}"
    );
    assert_eq!(
        view["speed"]["download_kib"], 7,
        "the speed half shows the normal pair, not the pair just saved: {view}",
    );

    // The engine follows a rates save only while the alternative pair is in force, and here it is not:
    // the rates this run is under are still the normal pair, and only the file changed. The window it
    // just got is closed at every reading this clock will ever give, so no reading moves the switch
    // under it either, and this assertion holds a tick later exactly as it holds now.
    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"],
        7 * 1024,
        "the alternative save left the running rates alone: {session}",
    );

    let stored = file_alt_speed(&served);
    assert_eq!(
        stored,
        AltSpeedConfig {
            download_kib: 30,
            upload_kib: 5,
            active: false,
            schedule: friday_window(),
        },
        "the file holds the pair and the window, with the switch as the file had it",
    );

    // Stop and serve the same library again, the config read back from the file: the pair and the
    // window are what the next run reads, part for part. That run gets the same Wednesday noon the
    // first one stood on, so which pair it starts under - and stays under - is settled by the record
    // and this clock together, not by the minute of the restart.
    let served = served.restart().await;
    let client = http();
    let token = bearer(&served).await;
    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(view["alt_speed"]["download_kib"], 30, "{view}");
    assert_eq!(view["alt_speed"]["upload_kib"], 5, "{view}");
    assert_eq!(view["alt_speed"]["schedule"]["enabled"], true, "{view}");
    assert_eq!(view["alt_speed"]["schedule"]["from"], "22:00", "{view}");
    assert_eq!(
        view["alt_speed"]["schedule"]["days"],
        json!(["fri"]),
        "{view}",
    );
    assert_eq!(view["speed"]["download_kib"], 7, "{view}");
    // The window the file now holds is closed at every reading of this wall and the switch in it says
    // off, so the next run starts - and, with no edge coming, keeps on running - under the normal pair.
    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"],
        7 * 1024,
        "the closed window answers off and the run starts under the normal pair: {session}"
    );
    assert_eq!(session["upload_limit"], 4 * 1024, "{session}");

    served.stop().await;
}

/// The schedule half of an alternative save reaching the server's own loop: `PUT
/// `/api/v1/settings/alt-speed`` hands the new window - and the switch as the file holds it - to the
/// scheduler inside the same write that saved it, so the window the loop judges its next reading by is
/// the one just written, and a server whose switch is off comes under an open window at that next
/// reading with nobody touching the switch route. This wall is Wednesday noon and the saved window is
/// every Wednesday from noon to noon - equal readings are the whole day - so the window is open the
/// moment the loop hears of it, and the server's own file, switch and engine move to the alternative
/// pair together. Without the save telling the loop, the run would sit on the schedule it started with
/// and never ask.
#[tokio::test(flavor = "multi_thread")]
async fn a_saved_open_schedule_takes_the_server_on_its_next_reading() {
    let served = Served::start_with_clock(
        "settings-alt-schedule-on",
        Duration::from_millis(25),
        wednesday_noon,
        alt_config((7, 4), (30, 5), false, Schedule::default()),
    )
    .await;
    let client = http();
    let token = bearer(&served).await;

    // Off, under the normal pair, before anybody saves a window.
    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"],
        7 * 1024,
        "this run starts with the switch off: {session}"
    );

    // The window, enabled and open right now on this wall, with the body carrying the screen's copy of
    // the switch - the route keeps the file's off, and says so in its answer.
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/alt-speed"),
        &token,
        alt_speed_body(30, 5, false, true, "12:00", "12:00", json!(["wed"])),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a schedule save answers the settings it made",
    );
    let view = body(response).await;
    assert_eq!(
        view["alt_speed"]["active"], false,
        "the save keeps the switch as the file has it: {view}"
    );
    assert_eq!(
        view["alt_speed"]["schedule"]["days"],
        json!(["wed"]),
        "{view}"
    );

    // And then the server acts on its own: the loop's next reading falls inside the window it just
    // got, the answer differs from the switch, and the switch route's whole write - file, switch and
    // engine together - runs on the server for it. The view goes live first because the engine and the
    // file move inside that write before its new state can be read from it, so the waits below end in
    // the order the change lands, never beside it.
    let moved = get_until(&client, &served.url("/api/v1/settings"), &token, |answer| {
        answer["alt_speed"]["active"] == json!(true)
    })
    .await;
    assert_eq!(
        moved["alt_speed"]["schedule"]["days"],
        json!(["wed"]),
        "the switch moved under the window just saved: {moved}"
    );
    assert_eq!(
        moved["speed"]["download_kib"], 7,
        "and the normal pair in the view is still the normal pair: {moved}"
    );
    let session = get_until(&client, &served.url("/api/v1/session"), &token, |answer| {
        answer["download_limit"] == json!(30 * 1024) && answer["upload_limit"] == json!(5 * 1024)
    })
    .await;
    assert_eq!(
        session["download_limit"],
        30 * 1024,
        "the engine is under the alternative pair the open window chose: {session}"
    );
    assert!(
        file_alt_speed(&served).active,
        "and the file records the window's answer"
    );

    served.stop().await;
}

/// The switch is the one state that decides which of the two pairs the engine runs under: on, the
/// alternative pair; off, the normal pair exactly as the file holds it. A browser, the TUI and this
/// server's own schedule all move it through this one route, and the file and the engine move with it
/// inside the same write.
#[tokio::test(flavor = "multi_thread")]
async fn put_alt_speed_active_switches() {
    let served = Served::start(
        "settings-alt-active",
        alt_config((7, 4), (30, 5), false, Schedule::default()),
    )
    .await;
    let client = http();
    let token = bearer(&served).await;

    // On. The engine is put under the alternative pair inside the same write that recorded the switch,
    // so a screen that reads the running rates next sees the pair the switch chose.
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/alt-speed/active"),
        &token,
        json!({"active": true}),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "the switch answers the settings it made"
    );
    let view = body(response).await;
    assert_eq!(view["alt_speed"]["active"], true, "{view}");
    assert_eq!(
        view["speed"]["download_kib"], 7,
        "the speed half still shows the normal pair while the other one is in force: {view}",
    );
    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(session["download_limit"], 30 * 1024, "{session}");
    assert_eq!(session["upload_limit"], 5 * 1024, "{session}");
    assert!(
        file_alt_speed(&served).active,
        "the file records the switch too"
    );

    // And off again: the engine comes back under the normal pair the file holds, not under whatever
    // the alternative one was.
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/alt-speed/active"),
        &token,
        json!({"active": false}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"],
        7 * 1024,
        "switching off restores the normal pair: {session}",
    );
    assert_eq!(session["upload_limit"], 4 * 1024, "{session}");
    assert!(
        !file_alt_speed(&served).active,
        "and the file records that too"
    );

    // The body is the switch and nothing else: a client that sends more than that has a wrong idea of
    // this route, and a client that sends less has no answer to give.
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/alt-speed/active"),
        &token,
        json!({"active": true, "download_kib": 999}),
    )
    .await;
    let (status, code, _) = error_of(response).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a switch body naming more than the switch"
    );
    assert_eq!(code, "invalid_request");
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/alt-speed/active"),
        &token,
        json!({}),
    )
    .await;
    let (status, code, _) = error_of(response).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a switch body with no switch in it"
    );
    assert_eq!(code, "invalid_request");
    assert!(
        !file_alt_speed(&served).active,
        "and neither refusal moved the switch"
    );

    // A save of the normal pair while the alternative is in force changes the file and the screen's
    // numbers, not the rates the engine runs under: it keeps the alternative pair until the switch lets
    // go, and it keeps the pair the file holds, not some rate copied along with it.
    put_bearer(
        &client,
        &served.url("/api/v1/settings/alt-speed/active"),
        &token,
        json!({"active": true}),
    )
    .await;
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/speed"),
        &token,
        speed(11, 2, (None, None, None)),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a speed save while the alternative is on"
    );
    let view = body(response).await;
    assert_eq!(
        view["speed"]["download_kib"], 11,
        "the speed half reports the pair the save wrote: {view}",
    );
    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"],
        30 * 1024,
        "while the switch is on the engine keeps the alternative rates: {session}",
    );
    assert_eq!(session["upload_limit"], 5 * 1024, "{session}");

    // A run that comes up with the file saying alternative reads the alternative pair out of the same
    // file it reads the switch from, and starts under it: the engine's first rates are the switch's
    // answer, before any request asks.
    let served = served.restart().await;
    let client = http();
    let token = bearer(&served).await;
    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"],
        30 * 1024,
        "a run that starts with the switch on starts under the alternative pair: {session}",
    );
    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(
        view["speed"]["download_kib"], 11,
        "and the speed half shows the normal pair the file holds: {view}",
    );

    served.stop().await;
}

/// A schedule with no days has a window that can never open, so the save that carries it is refused in
/// the same words the file and the TUI use, and nothing about this run moves: not the file, not the
/// rates the engine runs under.
#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_without_days_is_refused() {
    let base = alt_config((7, 4), (30, 5), false, Schedule::default());
    let served = Served::start("settings-alt-no-days", base).await;
    // The file the run would have written, as a person leaves it, so "nothing changed" can be said of
    // exact bytes and not of a file the refusal would be free to create.
    served.save_config(&alt_config((7, 4), (30, 5), false, Schedule::default())(
        served.dir.path(),
    ));
    let client = http();
    let token = bearer(&served).await;
    let before = bytes(&served.file());

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/alt-speed"),
        &token,
        alt_speed_body(120, 12, false, true, "22:00", "06:00", json!([])),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "no days is a refusal: {message}"
    );
    assert_eq!(code, "invalid_setting");
    assert_eq!(message, "Choose at least one day.");

    // The window's times are refused too, in the same words: a body whose time is not a minute of the
    // day cannot even be read as a section, so it is refused as a badly shaped body that carries this
    // server's own line about what a time is.
    for from in ["24:00", "7:5", "ab:cd"] {
        let response = put_bearer(
            &client,
            &served.url("/api/v1/settings/alt-speed"),
            &token,
            alt_speed_body(120, 12, false, true, from, "06:00", json!(["fri"])),
        )
        .await;
        let (status, code, message) = error_of(response).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{from} is not a minute of the day: {message}"
        );
        assert_eq!(code, "invalid_request");
        assert!(
            message.contains("Write the time as HH:MM, from 00:00 to 23:59."),
            "the refusal names the shape it wanted: {message}"
        );
    }

    assert_eq!(bytes(&served.file()), before, "a refusal wrote nothing");
    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"],
        7 * 1024,
        "or applied anything: {session}",
    );

    served.stop().await;
}

/// A `config.yaml` from before this section existed is a config whose section is at its defaults, and
/// the view says so in full: unlimited rates, the switch off, and the waking-hours window waiting
/// unused. A screen reading an older server's answer without the key gets the same shape from
/// `#[serde(default)]`, which is the other half of the same promise.
#[tokio::test(flavor = "multi_thread")]
async fn the_view_from_a_config_without_alt_speed_has_the_defaults() {
    let served = Served::start("settings-alt-absent", with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(
        view["alt_speed"],
        json!({
            "download_kib": 0,
            "upload_kib": 0,
            "active": false,
            "schedule": {
                "enabled": false,
                "from": "08:00",
                "to": "20:00",
                "days": ALL_DAYS,
            },
        }),
        "{view}",
    );

    // A save of the defaults is a save like any other, and the section stays out of the file because
    // it says there exactly what it would say unread: a library that never asked for alternative
    // limits keeps the exact shape it had before this feature.
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/alt-speed"),
        &token,
        alt_speed_body(0, 0, false, false, "08:00", "20:00", json!(ALL_DAYS)),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "the defaults are a save like any other"
    );
    let text = String::from_utf8(bytes(&served.file())).expect("the config is text");
    assert!(
        !text.contains("alt_speed"),
        "the default section stays out of the file: {text}"
    );

    served.stop().await;
}

/// `PUT /api/v1/settings/seeding` answers the section it wrote, leaves the rest of the file alone,
/// puts the engine under the limits it wrote, and the next start of this library reads the same
/// section back from the file.
#[tokio::test(flavor = "multi_thread")]
async fn put_seeding_saves_and_applies() {
    let served = Served::start("settings-seeding-save", with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/seeding"),
        &token,
        seeding_body(json!(2.5), json!(90), "remove"),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a seeding save answers the settings it made",
    );
    let view = body(response).await;
    assert_eq!(view["seeding"]["ratio"], 2.5, "{view}");
    assert_eq!(view["seeding"]["minutes"], 90, "{view}");
    assert_eq!(view["seeding"]["action"], "remove", "{view}");

    // The engine follows the save: the limits the person just wrote are the limits the run is
    // under, not the ones the run started with.
    assert_eq!(
        served.server.seed_limits(),
        fbt::SeedLimits::new(Some(2.5), Some(Duration::from_secs(90 * 60))),
        "the save put the engine under the limits it wrote",
    );

    let stored = file_seeding(&served);
    assert_eq!(
        stored,
        SeedingConfig {
            ratio: Some(2.5),
            minutes: Some(90),
            action: SeedAction::Remove,
        },
        "the file holds the section the save wrote",
    );

    // Stop and serve the same library again: the next run reads the same section back from the
    // same file, part for part, and starts under the same limits.
    let served = served.restart().await;
    let client = http();
    let token = bearer(&served).await;
    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(view["seeding"]["ratio"], 2.5, "{view}");
    assert_eq!(view["seeding"]["minutes"], 90, "{view}");
    assert_eq!(view["seeding"]["action"], "remove", "{view}");
    assert_eq!(
        served.server.seed_limits(),
        fbt::SeedLimits::new(Some(2.5), Some(Duration::from_secs(90 * 60))),
        "the restarted run starts under the limits the file holds",
    );

    served.stop().await;
}

/// A ratio outside the range the plan allows is refused in the plan's own words, with nothing
/// written or applied; the same refusal is made for the one ratio the app refuses by its own
/// rule rather than the engine's - the upper bound - and a string where the number goes is a
/// badly shaped body, the ordinary answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_ratio_out_of_range_is_refused() {
    let served = Served::start("settings-seeding-range", with_alice).await;
    served.save_config(&with_alice(served.dir.path()));
    let client = http();
    let token = bearer(&served).await;
    let before = bytes(&served.file());

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/seeding"),
        &token,
        seeding_body(json!(10000), json!(null), "pause"),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a ratio above the plan's bound is a refusal: {message}",
    );
    assert_eq!(code, "invalid_setting");
    assert_eq!(
        message, "The ratio must be a number from 0 to 9999.",
        "the plan's own line for a ratio out of range",
    );

    // A negative ratio parses and is refused by the app's own rule, the way 10000 is.
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/seeding"),
        &token,
        seeding_body(json!(-1), json!(null), "pause"),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a negative ratio is refused: {message}",
    );
    assert_eq!(code, "invalid_setting");
    assert_eq!(
        message, "The ratio must be a number from 0 to 9999.",
        "the plan's own line for a ratio out of range",
    );

    // JSON has no NaN literal: a string where the number goes is a badly shaped body.
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/seeding"),
        &token,
        seeding_body(json!("NaN"), json!(null), "pause"),
    )
    .await;
    let (status, code, _) = error_of(response).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a string where the number goes is a refusal",
    );
    assert_eq!(code, "invalid_request");

    assert_eq!(bytes(&served.file()), before, "a refusal wrote nothing");
    assert_eq!(
        served.server.seed_limits(),
        fbt::SeedLimits::new(None, None),
        "or applied anything",
    );

    served.stop().await;
}

/// A seeding time of zero is refused in the plan's own words, with nothing written or applied:
/// the engine accepts a zero duration and fires every seed at once, so the app's rule is the one
/// that stops that.
#[tokio::test(flavor = "multi_thread")]
async fn minutes_zero_is_refused() {
    let served = Served::start("settings-seeding-zero", with_alice).await;
    served.save_config(&with_alice(served.dir.path()));
    let client = http();
    let token = bearer(&served).await;
    let before = bytes(&served.file());

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/seeding"),
        &token,
        seeding_body(json!(null), json!(0), "pause"),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "minutes 0 is a refusal: {message}",
    );
    assert_eq!(code, "invalid_setting");
    assert_eq!(
        message, "The seeding time must be from 1 to 525600 minutes.",
        "the plan's own line for a seeding time out of range",
    );

    assert_eq!(bytes(&served.file()), before, "a refusal wrote nothing");
    assert_eq!(
        served.server.seed_limits(),
        fbt::SeedLimits::new(None, None),
        "or applied anything",
    );

    served.stop().await;
}

// ---------------------------------------------------------------------------
// Connection: saved and applied to the running engine
// ---------------------------------------------------------------------------

/// The connection route answers the view the save left behind, puts the engine under the limits it
/// wrote, and writes the file the next run reads back.
#[tokio::test(flavor = "multi_thread")]
async fn put_connection_saves_and_applies() {
    let served = Served::start("settings-connection-save", with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    // The port the test picked can be taken by someone else between the pick and the save, so the
    // save retries with a new port when the engine refuses the bind.
    let (status, view, port) = save_connection(&client, &served, &token, |port| {
        connection_body(port, false, false, false, 100, 10, "disabled")
    })
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a connection save answers the settings it made",
    );
    assert_eq!(view["connection"]["listen_port"], port, "{view}");
    assert_eq!(view["connection"]["port_in_use"], port, "{view}");
    assert_eq!(view["connection"]["max_connections"], 100, "{view}");
    assert_eq!(
        view["connection"]["max_connections_per_torrent"], 10,
        "{view}"
    );
    assert_eq!(view["connection"]["encryption"], "disabled", "{view}");
    assert_eq!(view["connection"]["random_port"], false, "{view}");
    assert_eq!(view["connection"]["upnp"], false, "{view}");
    assert_eq!(view["connection"]["natpmp"], false, "{view}");

    // The engine follows the save: the limits and the encryption the person just wrote are the
    // ones the run is under, not the ones the run started with.
    assert_eq!(
        served.server.connection_settings().max_peers_global,
        100,
        "the save put the engine under the limits it wrote",
    );
    assert_eq!(
        served.server.connection_settings().max_peers_per_torrent,
        10,
        "the per-torrent limit reached the engine",
    );
    assert_eq!(
        served.server.connection_settings().encryption,
        fbt::EncryptionPolicy::Disabled,
        "the encryption reached the engine",
    );

    // The file holds the port and the section the save wrote.
    assert_eq!(
        Config::load_for_edit(&served.file())
            .expect("the config reads back")
            .expect("a file was written")
            .listen_port,
        port,
        "the file holds the port the save wrote",
    );
    let stored = file_connection(&served);
    assert_eq!(
        stored,
        ConnectionConfig {
            random_port: false,
            upnp: false,
            natpmp: false,
            max_connections: 100,
            max_connections_per_torrent: 10,
            encryption: fbtt_core::Encryption::Disabled,
        },
        "the file holds the section the save wrote",
    );

    // Stop and serve the same library again: the next run reads the same port and section back.
    let served = served.restart().await;
    let client = http();
    let token = bearer(&served).await;
    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(view["connection"]["listen_port"], port, "{view}");
    assert_eq!(view["connection"]["max_connections"], 100, "{view}");
    assert_eq!(view["connection"]["encryption"], "disabled", "{view}");
    assert_eq!(
        served.server.connection_settings().max_peers_global,
        100,
        "the restarted run starts under the limits the file holds",
    );

    served.stop().await;
}

/// A maximum outside the plan's range is refused in the plan's own words, with nothing written or
/// applied.
#[tokio::test(flavor = "multi_thread")]
async fn max_connections_out_of_range_is_refused() {
    let served = Served::start("settings-connection-range", with_alice).await;
    served.save_config(&with_alice(served.dir.path()));
    let client = http();
    let token = bearer(&served).await;
    let before = bytes(&served.file());

    for maximum in [1, 10001] {
        let response = put_bearer(
            &client,
            &served.url("/api/v1/settings/connection"),
            &token,
            connection_body(6881, false, false, false, maximum, 10, "preferred"),
        )
        .await;
        let (status, code, message) = error_of(response).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "a maximum of {maximum} is a refusal: {message}",
        );
        assert_eq!(code, "invalid_setting");
        assert_eq!(
            message, "Maximum connections must be from 2 to 10000.",
            "the plan's own line for a maximum out of range",
        );
    }

    assert_eq!(bytes(&served.file()), before, "a refusal wrote nothing");
    assert_eq!(
        served.server.connection_settings().max_peers_global,
        fbt::Settings::default().max_peers_global,
        "or applied anything",
    );

    served.stop().await;
}

/// A per-torrent limit above the maximum is refused in the plan's own words, with nothing written
/// or applied: an equal pair is the plan's ceiling and is not a refusal.
#[tokio::test(flavor = "multi_thread")]
async fn per_torrent_above_the_maximum_is_refused() {
    let served = Served::start("settings-connection-per-torrent", with_alice).await;
    served.save_config(&with_alice(served.dir.path()));
    let client = http();
    let token = bearer(&served).await;
    let before = bytes(&served.file());

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/connection"),
        &token,
        connection_body(6881, false, false, false, 100, 101, "preferred"),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a per-torrent limit above the maximum is a refusal: {message}",
    );
    assert_eq!(code, "invalid_setting");
    assert_eq!(
        message, "Connections per torrent must be from 1 to the maximum connections.",
        "the plan's own line for a per-torrent limit out of range",
    );

    assert_eq!(bytes(&served.file()), before, "a refusal wrote nothing");
    assert_eq!(
        served.server.connection_settings().max_peers_per_torrent,
        fbt::Settings::default().max_peers_per_torrent,
        "or applied anything",
    );

    served.stop().await;
}

/// A port of zero is refused in the plan's own words, with nothing written or applied: a hand-edited
/// file reads it as "the operating system picks one", but a save that asked for it is a save that
/// has to say what it meant.
#[tokio::test(flavor = "multi_thread")]
async fn port_zero_is_refused() {
    let served = Served::start("settings-connection-zero-port", with_alice).await;
    served.save_config(&with_alice(served.dir.path()));
    let client = http();
    let token = bearer(&served).await;
    let before = bytes(&served.file());

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/connection"),
        &token,
        connection_body(0, false, false, false, 100, 10, "preferred"),
        // The port is the one being refused: the check runs before the port is used.
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a port of zero is a refusal: {message}",
    );
    assert_eq!(code, "invalid_setting");
    assert_eq!(
        message, "The port must be a number from 1 to 65535.",
        "the plan's own line for a port of zero",
    );

    assert_eq!(bytes(&served.file()), before, "a refusal wrote nothing");
    assert_eq!(
        served.server.connection_settings().max_peers_global,
        fbt::Settings::default().max_peers_global,
        "or applied anything",
    );

    served.stop().await;
}

/// A port the test holds is refused: the engine keeps the port it had, the file keeps the old one,
/// and the answer says the port and the reason the operating system gave.
#[tokio::test(flavor = "multi_thread")]
async fn a_port_in_use_is_refused() {
    let served = Served::start("settings-connection-refused", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let old_port = served
        .server
        .engine_local_addrs()
        .first()
        .map(|addr| addr.port())
        .expect("the engine is listening");
    // The config the server started on: no save has written a file yet.
    let before = with_alice(served.dir.path());

    // The test holds the port for the whole test: a bind that would succeed has nowhere to go.
    let squatter = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
    let held_port = squatter.local_addr().expect("its address").port();

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/connection"),
        &token,
        connection_body(held_port, false, false, false, 100, 10, "preferred"),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a taken port is refused: {message}",
    );
    assert_eq!(code, "invalid_setting");
    assert!(
        message.starts_with(&format!("Can't listen on port {held_port}: ")),
        "the refusal names the port and the reason: {message}",
    );

    assert_eq!(
        served
            .server
            .engine_local_addrs()
            .first()
            .map(|addr| addr.port()),
        Some(old_port),
        "the engine is still on the port it had before the save",
    );
    assert!(
        String::from_utf8(bytes(&served.file()))
            .expect("the file is text")
            .contains(&format!("listen_port: {}", before.listen_port)),
        "the file keeps the old port",
    );

    // The view after the refusal is the one before it: the in-memory config went back too.
    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(
        view["connection"]["listen_port"], before.listen_port,
        "the view keeps the file's old port after a refused save: {view}"
    );

    drop(squatter);
    served.stop().await;
}

/// A port written into the file by hand, then a save of another section, then a connection save of
/// that same port: the save compares against the port the engine was given, not the file's number
/// the other save read back, so the engine moves to the port and the answer is not a quiet `200`
/// over an engine still on the old one.
#[tokio::test(flavor = "multi_thread")]
async fn a_hand_edited_port_is_applied_by_the_next_connection_save() {
    let served = Served::start("settings-connection-hand-edit", with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    // The port the test picked can be taken by someone else between the pick and the save, so the
    // whole round retries with a new port, up to three times.
    let mut applied = None;
    for _ in 0..3 {
        let port = listen_port();
        served.save_config(&Config {
            listen_port: port,
            ..with_alice(served.dir.path())
        });
        let response = put_bearer(
            &client,
            &served.url("/api/v1/settings/seeding"),
            &token,
            seeding_body(json!(2.5), json!(90), "remove"),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "the seeding save is taken"
        );

        let response = put_bearer(
            &client,
            &served.url("/api/v1/settings/connection"),
            &token,
            connection_body(port, false, false, false, 100, 10, "preferred"),
        )
        .await;
        let status = response.status();
        let value = body(response).await;
        let refused = status == StatusCode::BAD_REQUEST
            && value["error"]["message"]
                .as_str()
                .is_some_and(|line| line.contains("Can't listen on port"));
        if !refused {
            applied = Some((status, value, port));
            break;
        }
    }
    let (status, value, port) = applied.expect("the engine refused every port the test offered");
    assert_eq!(
        status,
        StatusCode::OK,
        "a connection save of the hand-edited port is taken: {value}",
    );
    assert_eq!(
        served
            .server
            .engine_local_addrs()
            .first()
            .map(|addr| addr.port()),
        Some(port),
        "the engine is listening on the hand-edited port the save named: {:?}",
        served.server.engine_local_addrs()
    );

    served.stop().await;
}

/// A proxy saved after a port change must not bring the old port back: the base the proxy save
/// derives over carries the port the connection save moved.
#[tokio::test(flavor = "multi_thread")]
async fn a_proxy_change_after_a_port_change_keeps_the_new_port() {
    let served = Served::start("settings-connection-proxy-after-port", with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    // A new port first: the run is on the port the save named. The port the test picked can be
    // taken by someone else between the pick and the save, so the save retries with a new port.
    let (status, _view, port) = save_connection(&client, &served, &token, |port| {
        connection_body(port, false, false, false, 100, 10, "preferred")
    })
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a connection save answers the settings it made",
    );
    assert_eq!(
        served
            .server
            .engine_local_addrs()
            .first()
            .map(|addr| addr.port()),
        Some(port),
        "the engine is listening on the port the save named",
    );

    // Then a proxy, then none: the switches the proxy turned off come back to what the run started
    // on, and the port the run moved to is kept.
    let proxy = json!({
        "type": "socks5",
        "host": "127.0.0.1",
        "port": free_port(),
        "username": null,
        "password": "keep",
    });
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/proxy"),
        &token,
        proxy,
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a proxy save answers the settings it made"
    );

    let none = json!({
        "type": "none",
        "host": "",
        "port": 0,
        "username": null,
        "password": "keep",
    });
    let response = put_bearer(&client, &served.url("/api/v1/settings/proxy"), &token, none).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a proxy removal answers the settings it made"
    );

    assert_eq!(
        served
            .server
            .engine_local_addrs()
            .first()
            .map(|addr| addr.port()),
        Some(port),
        "the port the run moved to survives a proxy save and a removal",
    );

    served.stop().await;
}

// ---------------------------------------------------------------------------
// Downloads: persisted, and the program only with the secret
// ---------------------------------------------------------------------------

/// A downloads save writes this library's file, so everything else in it - the accounts, the device keys,
/// and any key this version does not know - is the person's, not the route's, and has to come through
/// untouched.
#[tokio::test(flavor = "multi_thread")]
async fn put_downloads_persists_and_keeps_users_devices_and_unknown_keys() {
    let served = Served::start("settings-downloads", with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    // The file as a person leaves it: a device key, and a key from a newer version.
    let mut config = with_alice(served.dir.path());
    config
        .server
        .as_mut()
        .expect("a server section")
        .auth
        .devices
        .push(DeviceEntry {
            name: "phone".to_string(),
            public_key: PUBLIC_KEY.to_string(),
        });
    served.save_config(&config);
    let hash = config.server.as_ref().expect("a server section").auth.users[0]
        .password_hash
        .clone();
    let mut text = fs::read_to_string(served.file()).expect("the config file");
    text.push_str("future_key: 1\n");
    fs::write(served.file(), text).expect("add a key this version does not know");

    let unfinished = served.download_dir().join("incomplete");
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/downloads"),
        &token,
        downloads_body(&served.download_dir(), Some(&unfinished), None, true, None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK, "a downloads save");

    let after = Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("the file is still there");
    let server = after.server.as_ref().expect("a server section");
    assert_eq!(
        server
            .auth
            .users
            .iter()
            .map(|user| user.name.as_str())
            .collect::<Vec<_>>(),
        vec![USER],
        "the accounts are the person's, not the route's",
    );
    assert_eq!(
        server.auth.users[0].password_hash, hash,
        "and their hashes came through the save as the file had them",
    );
    assert_eq!(
        after
            .server
            .as_ref()
            .expect("a server section")
            .auth
            .devices,
        vec![DeviceEntry {
            name: "phone".to_string(),
            public_key: PUBLIC_KEY.to_string(),
        }],
        "and so are the device keys",
    );
    assert!(
        after.unknown_keys.contains_key("future_key"),
        "a key this version does not know survives the save: {:?}",
        after.unknown_keys,
    );
    assert!(
        fs::read_to_string(served.file())
            .expect("the config file")
            .contains("future_key: 1"),
        "and is written back as it was read",
    );
    assert_eq!(after.download_dir, served.download_dir(), "the new folder");
    assert_eq!(
        after.downloads.unfinished_dir,
        Some(unfinished.clone()),
        "and the unfinished folder beside it: {:?}",
        after.downloads,
    );
    assert!(after.downloads.start_paused, "{:?}", after.downloads);

    served.stop().await;
}

/// A folder outside the folders this server serves is refused before anything is written: the allowed
/// folders are the whole point of `server.allowed_roots`, and the answer says which line a person reads.
#[tokio::test(flavor = "multi_thread")]
async fn put_downloads_outside_roots_is_403() {
    let served = Served::start("settings-outside", with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    let outside = served.dir.path().join("elsewhere");
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/downloads"),
        &token,
        downloads_body(&outside, None, None, false, None),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a folder outside the roots");
    assert_eq!(code, "outside_roots");
    assert_eq!(
        message, "Choose a folder inside the server's allowed folders.",
        "the refusal is the plan's own line: {message}",
    );
    assert!(
        !served.file().exists(),
        "nothing was written for a refused change",
    );

    served.stop().await;
}

/// A link inside the roots that leads out is outside them too. Its own spelling is below a root, so the
/// lexical check the plan makes accepts it; resolved, it points somewhere this server does not serve, so
/// the folder has to be refused before it is written down - otherwise a torrent would land wherever the
/// link leads, and a change that looked local would write outside the library.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn put_downloads_through_a_symlink_out_of_the_roots_is_403() {
    let served = Served::start("settings-symlink", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    // Somewhere this server does not serve, and a link to it inside the folder it does serve.
    let outside = served.dir.path().join("outside");
    fs::create_dir_all(&outside).expect("a folder outside the roots");
    let link = served.download_dir().join("out");
    std::os::unix::fs::symlink(&outside, &link).expect("a link inside the roots that leads out");
    // A config on disk, so a refusal can be told apart from "nothing had been written anyway".
    served.save_config(&with_alice(served.dir.path()));
    let before = bytes(&served.file());

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/downloads"),
        &token,
        downloads_body(&link, None, None, false, None),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "a link that leads out is outside the roots",
    );
    let (status, code, message) = error_of(response).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a link that leads out is outside the roots: {message}",
    );
    assert_eq!(code, "outside_roots");
    assert_eq!(
        bytes(&served.file()),
        before,
        "the file is exactly as it was: nothing was written for a refused change",
    );

    served.stop().await;
}

/// The deepest part of a folder that exists is what decides: a folder that is not there yet is judged by
/// the root above it, so a downloads change may name one before anything has made it. This is the other
/// half of the symlink rule - the check must not refuse a plain new folder just because it does not exist.
#[tokio::test(flavor = "multi_thread")]
async fn put_downloads_may_name_a_folder_that_is_not_there_yet() {
    let served = Served::start("settings-new-folder", with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    let fresh = served.download_dir().join("not-made-yet");
    assert!(!fresh.exists(), "the folder really is not there");
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/downloads"),
        &token,
        downloads_body(&fresh, None, None, false, None),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a folder below a root is accepted whether or not it is there yet",
    );

    served.stop().await;
}

/// A root reached through a link of its own has two spellings, and a client may arrive with either: the one
/// `config.yaml` names, or the one the file system resolves it to. On a machine where they differ - a link
/// in the download folder's own path, and by default on macOS, where `/var` is a link to `/private/var` -
/// a folder spelled the way the file system spells it is inside a root just as much as the other, so the
/// check is handed both. Refusing the resolved spelling would refuse a person the folder the server itself
/// had just shown them.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn put_downloads_accepts_a_root_spelled_the_way_the_file_system_resolves_it() {
    let served = Served::start("settings-root-spellings", |scratch| {
        let real = scratch.join("real");
        fs::create_dir_all(&real).expect("the folder the library really is in");
        let link = scratch.join("link");
        std::os::unix::fs::symlink(&real, &link).expect("a link to it");
        let mut config = with_alice(scratch);
        // The library is served through the link, so the root this run serves has the link as its own
        // spelling and `real` as the form the file system resolves.
        config.download_dir = link;
        config
    })
    .await;
    let client = http();
    let token = bearer(&served).await;

    // The same root, spelled the way the file system resolves it: on this machine the scratch directory's
    // own prefix resolves too, which is what makes the two spellings differ even without a link of ours.
    let root_resolved = served
        .dir
        .path()
        .join("link")
        .canonicalize()
        .expect("the root resolves");
    let resolved = root_resolved.join("shows");
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/downloads"),
        &token,
        downloads_body(&resolved, None, None, false, None),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "the folder spelled the way the file system resolves the root is inside a root",
    );

    served.stop().await;
}
#[tokio::test(flavor = "multi_thread")]
async fn put_downloads_unfinished_equal_default_is_400() {
    let served = Served::start("settings-unfinished", with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/downloads"),
        &token,
        downloads_body(
            &served.download_dir(),
            Some(&served.download_dir()),
            None,
            false,
            None,
        ),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{message}");
    assert_eq!(code, "invalid_setting");
    assert_eq!(
        message, "The unfinished folder must be different from the default folder.",
        "the refusal is the plan's own line: {message}",
    );

    served.stop().await;
}

/// A password session - over a bearer token - may not name a program for this server to run: the program
/// lives in the server's own `config.yaml` and a client that merely visits the machine has no business
/// naming one. The refusal comes before anything is written, so the file is exactly as it was.
#[tokio::test(flavor = "multi_thread")]
async fn run_a_program_from_a_password_session_is_403() {
    let served = Served::start("settings-program-bearer", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    served.save_config(&with_alice(served.dir.path()));
    let before = bytes(&served.file());

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/downloads"),
        &token,
        downloads_body(
            &served.download_dir(),
            None,
            None,
            false,
            Some(Some(&fake())),
        ),
    )
    .await;
    let (status, code, _) = error_of(response).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a password session");
    assert_eq!(code, "set_in_config_file");
    assert_eq!(
        bytes(&served.file()),
        before,
        "nothing was written for a refused change",
    );

    served.stop().await;
}

/// The same refusal for the browser's cookie session: the desktop engine that started this server took a
/// launch secret, so *a* client may name a program, but a page the browser signed in to is not that client.
/// The cookie is a real credential here - it reaches the route - and it must still not carry the secret.
#[tokio::test(flavor = "multi_thread")]
async fn run_a_program_from_the_web_cookie_session_is_403() {
    let served = Served::start_desktop("settings-program-cookie", true, with_alice).await;
    let client = http();
    let (cookie, csrf) = sign_in(&served).await;
    served.save_config(&with_alice(served.dir.path()));
    let before = bytes(&served.file());

    let response = put_cookie(
        &client,
        &served.url("/api/v1/settings/downloads"),
        &cookie,
        &csrf,
        downloads_body(
            &served.download_dir(),
            None,
            None,
            false,
            Some(Some(&fake())),
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "a cookie session may not name a program",
    );
    let (status, code, _) = error_of(response).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a cookie session");
    assert_eq!(code, "set_in_config_file");
    assert_eq!(
        bytes(&served.file()),
        before,
        "nothing was written for a refused change",
    );

    served.stop().await;
}

/// The desktop app's engine is the one thing that may name a program: the app made the secret for this
/// launch, and it is the app that runs the engine for the person sitting at this machine.
#[tokio::test(flavor = "multi_thread")]
async fn run_a_program_with_the_launch_secret_is_saved() {
    let served = Served::start_desktop("settings-program-secret", false, with_alice).await;
    let client = http();

    let response = within(
        client
            .put(served.url("/api/v1/settings/downloads"))
            .bearer_auth(LAUNCH_SECRET)
            .json(&downloads_body(
                &served.download_dir(),
                None,
                None,
                false,
                Some(Some(&fake())),
            ))
            .send(),
    )
    .await
    .expect("the server answered");
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "the launch secret names a program",
    );

    let after = Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("the file was written");
    assert_eq!(
        after.downloads.on_complete,
        Some(fake()),
        "the program is in the file",
    );

    served.stop().await;
}

/// A desktop engine that also serves others - `expose` - takes the configured logins as well, and the
/// launch secret beside them. The password account still may not name a program; the secret still may.
#[tokio::test(flavor = "multi_thread")]
async fn exposed_desktop_password_user_cannot_set_the_program() {
    let served = Served::start_desktop("settings-program-exposed", true, with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    let body_with_program = downloads_body(
        &served.download_dir(),
        None,
        None,
        false,
        Some(Some(&fake())),
    );
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/downloads"),
        &token,
        body_with_program.clone(),
    )
    .await;
    let (status, code, _) = error_of(response).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a password session");
    assert_eq!(code, "set_in_config_file");

    let response = within(
        client
            .put(served.url("/api/v1/settings/downloads"))
            .bearer_auth(LAUNCH_SECRET)
            .json(&body_with_program)
            .send(),
    )
    .await
    .expect("the server answered");
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "the launch secret names a program on an exposed engine too",
    );
    let after = Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("the file was written");
    assert_eq!(after.downloads.on_complete, Some(fake()));

    served.stop().await;
}

/// The launch secret is the `Authorization` header and nothing else. A request that carries it in the
/// query - a URL a log or a browser history keeps - is not the desktop app saying "this is my machine",
/// however well the guard treats the query token for reaching the API at all.
#[tokio::test(flavor = "multi_thread")]
async fn query_token_secret_does_not_count_as_launch_secret() {
    let served = Served::start_desktop("settings-program-query", true, with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    let url = format!(
        "{}?token={LAUNCH_SECRET}",
        served.url("/api/v1/settings/downloads")
    );
    let response = put_bearer(
        &client,
        &url,
        &token,
        downloads_body(
            &served.download_dir(),
            None,
            None,
            false,
            Some(Some(&fake())),
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "the query token never counts as the launch secret",
    );
    let (status, code, _) = error_of(response).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "the query token never counts as the launch secret",
    );
    assert_eq!(code, "set_in_config_file");
    assert!(
        !served.file().exists(),
        "nothing was written for a refused change",
    );

    served.stop().await;
}

/// The same rule with no session at all: a `?token=<launch secret>` and nothing else is refused before any
/// handler runs, because the launch secret is only ever read from the `Authorization` header. The query
/// token is a credential for the file-stream and event routes and for nothing else, so on a settings route
/// there is nothing in it for the guard to accept and the answer is `401`, not a `200` and not a `403` from
/// inside the handler.
#[tokio::test(flavor = "multi_thread")]
async fn a_query_token_on_its_own_does_not_reach_the_settings_routes() {
    let served = Served::start_desktop("settings-query-alone", true, with_alice).await;
    let client = http();
    let url = format!(
        "{}?token={LAUNCH_SECRET}",
        served.url("/api/v1/settings/downloads")
    );

    let response = within(
        client
            .put(&url)
            .json(&downloads_body(
                &served.download_dir(),
                None,
                None,
                false,
                Some(Some(&fake())),
            ))
            .send(),
    )
    .await
    .expect("the server answered");
    assert_ne!(
        response.status(),
        StatusCode::OK,
        "the launch secret in a URL is not the desktop app naming a program",
    );
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "and it is not a credential on this route at all: it is refused before the handler runs",
    );
    assert!(
        !served.file().exists(),
        "nothing was written for a refused change",
    );

    served.stop().await;
}

/// A `GET` with the same query token and no header is refused the same way: the settings routes read no
/// credential from the URL, so the address alone is not enough to read a server's settings.
#[tokio::test(flavor = "multi_thread")]
async fn a_query_token_on_its_own_does_not_read_the_settings() {
    let served = Served::start_desktop("settings-query-get", true, with_alice).await;
    let client = http();
    let url = format!("{}?token={LAUNCH_SECRET}", served.url("/api/v1/settings"));

    let response = within(client.get(&url).send())
        .await
        .expect("the server answered");
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "a query token is not a session on the settings routes",
    );

    served.stop().await;
}

/// The view says whether *this* request may change the program, and shows the configured one either way:
/// the field is not hidden from a password session, it is shown as read-only, which is the difference
/// between "you cannot change this" and "there is nothing here".
#[tokio::test(flavor = "multi_thread")]
async fn get_reports_program_not_editable_without_the_secret() {
    let served = Served::start_desktop("settings-program-view", true, |scratch| {
        let mut config = with_alice(scratch);
        config.downloads = DownloadsConfig {
            on_complete: Some(fake()),
            ..DownloadsConfig::default()
        };
        config
    })
    .await;
    let client = http();
    let token = bearer(&served).await;

    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(
        view["downloads"]["on_complete"]["program"],
        fake().to_string_lossy().as_ref(),
        "the configured program is shown to a password session: {view}",
    );
    assert_eq!(
        view["downloads"]["on_complete"]["editable"], false,
        "which may not change it: {view}",
    );

    let response = within(
        client
            .get(served.url("/api/v1/settings"))
            .bearer_auth(LAUNCH_SECRET)
            .send(),
    )
    .await
    .expect("the server answered");
    let view = body(response).await;
    assert_eq!(
        view["downloads"]["on_complete"]["program"],
        fake().to_string_lossy().as_ref(),
        "the secret sees the same value: {view}",
    );
    assert_eq!(
        view["downloads"]["on_complete"]["editable"], true,
        "and may change it: {view}",
    );

    served.stop().await;
}

// ---------------------------------------------------------------------------
// The allowed folders do not move, and two saves do not lose one another
// ---------------------------------------------------------------------------

/// An empty `server.allowed_roots` in the file means "the download folder", which `Config::resolve` fills
/// in at startup: the folders this run serves. Moving the download folder would then move the allowed
/// folders with it, so a change to the folder pins the roots this run serves into the file first.
#[tokio::test(flavor = "multi_thread")]
async fn changing_default_folder_pins_empty_roots() {
    let served = Served::start("settings-pin", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    // The file as a person wrote it: the roots unnamed, so resolving this file today means "the download
    // folder" and nothing else.
    served.save_config(&with_alice(served.dir.path()));
    let old = served.download_dir();

    let moved = old.join("shows");
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/downloads"),
        &token,
        downloads_body(&moved, None, None, false, None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK, "a downloads save");

    let after = Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("the file is still there");
    assert_eq!(
        after.download_dir, moved,
        "the new download folder is what was asked for",
    );
    assert_eq!(
        after
            .server
            .as_ref()
            .expect("a server section")
            .allowed_roots,
        vec![old.clone()],
        "and the folders this run serves are pinned, so they do not move with it",
    );

    served.stop().await;
}

/// The same on `serve` when `config.yaml` is not there: the save starts from this run's own config, and the
/// folder it serves is still pinned, so moving the default does not move what other machines may reach.
#[tokio::test(flavor = "multi_thread")]
async fn changing_default_folder_without_a_file_pins_the_served_folder() {
    let served = Served::start("settings-pin-no-file", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    assert!(!served.file().exists(), "this library has no config.yaml");
    let old = served.download_dir();

    let moved = old.join("shows");
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/downloads"),
        &token,
        downloads_body(&moved, None, None, false, None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK, "a downloads save");

    let after = Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("the save wrote a file");
    assert_eq!(after.download_dir, moved);
    assert_eq!(
        after
            .server
            .as_ref()
            .expect("a server section")
            .allowed_roots,
        vec![old],
        "the folder this run serves is pinned",
    );

    served.stop().await;
}

/// Every config write goes through one lock, because each is a read-modify-write of the same file: two
/// that read before either writes leave one of them with a change nobody asked for and the other with
/// nothing at all. A speed save, a downloads save and a device add, all at once, all end up in the file.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_section_saves_keep_both() {
    let served = Served::start("settings-concurrent", with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    let speed_url = served.url("/api/v1/settings/speed");
    let downloads_url = served.url("/api/v1/settings/downloads");
    let devices_url = served.url("/api/v1/auth/devices");
    let download_dir = served.download_dir();
    let (speed_response, downloads_response, device_response) = tokio::join!(
        put_bearer(
            &client,
            &speed_url,
            &token,
            speed(64, 32, (None, None, None))
        ),
        put_bearer(
            &client,
            &downloads_url,
            &token,
            downloads_body(&download_dir, None, None, true, None),
        ),
        post_bearer(
            &client,
            &devices_url,
            &token,
            json!({ "name": "phone", "public_key": PUBLIC_KEY }),
        ),
    );
    for (what, response) in [
        ("the speed save", speed_response),
        ("the downloads save", downloads_response),
        ("the device add", device_response),
    ] {
        assert!(
            response.status().is_success(),
            "{what} did not succeed: {}",
            response.status(),
        );
    }

    let after = Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("the file was written");
    assert_eq!(
        after.limits.download_kib, 64,
        "the speed save is in the file: {:?}",
        after.limits,
    );
    assert!(
        after.downloads.start_paused,
        "and so is the downloads save: {:?}",
        after.downloads,
    );
    assert!(
        after
            .server
            .as_ref()
            .expect("a server section")
            .auth
            .devices
            .iter()
            .any(|device| device.name == "phone"),
        "and the device add: {:?}",
        after
            .server
            .as_ref()
            .expect("a server section")
            .auth
            .devices,
    );

    served.stop().await;
}

/// Two speed saves at once: the file gets one, then the engine is put under it, both inside one lock, so
/// whichever save is written last is the one the engine ends up under. With the engine put under the
/// limits after the lock is released, the two applies can land in the reverse order and leave the running
/// engine on limits the file no longer holds - a client reads 128 KiB/s from the file and the engine is
/// still on 64.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_speed_saves_leave_the_engine_on_the_file() {
    let served = Served::start("settings-speed-race", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let url = served.url("/api/v1/settings/speed");

    let (one, two) = tokio::join!(
        put_bearer(&client, &url, &token, speed(64, 8, (None, None, None))),
        put_bearer(&client, &url, &token, speed(128, 16, (None, None, None))),
    );
    for (what, response) in [
        ("the first speed save", one),
        ("the second speed save", two),
    ] {
        assert!(
            response.status().is_success(),
            "{what} did not succeed: {}",
            response.status(),
        );
    }

    let after = Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("the file was written");
    let in_the_file = after.limits.download_kib;
    assert!(
        in_the_file == 64 || in_the_file == 128,
        "one of the two saves is in the file: {in_the_file}",
    );
    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"],
        in_the_file * 1024,
        "the engine is running under the limits the file holds, not the other save's: {session} against {in_the_file} KiB/s",
    );

    served.stop().await;
}

/// A device removed while another is added: each change reads what the last one wrote, so the list logins
/// check against is the list the file holds when both have answered - the removed key is gone from both.
/// With the list swapped after the lock is released, two swaps can land in the reverse order and leave a
/// key the file no longer has still accepted, which is the worst kind of stale: a revoked key that keeps
/// working.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_remove_racing_an_add_leaves_the_file_and_the_list_agreeing() {
    let served = Served::start("settings-device-race", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let devices_url = served.url("/api/v1/auth/devices");

    // A key that is really there to begin with, so removing it is a removal rather than a no-op.
    let added = post_bearer(
        &client,
        &devices_url,
        &token,
        json!({ "name": "old", "public_key": PUBLIC_KEY }),
    )
    .await;
    assert_eq!(added.status(), StatusCode::CREATED, "a device to remove");

    let remove_url = format!("{devices_url}/old");
    let (removed, added_again) = tokio::join!(
        within(client.delete(&remove_url).bearer_auth(&token).send()),
        post_bearer(
            &client,
            &devices_url,
            &token,
            json!({ "name": "new", "public_key": OTHER_KEY }),
        ),
    );
    let removed = removed.expect("the server answered");
    assert_eq!(removed.status(), StatusCode::NO_CONTENT, "the remove");
    assert_eq!(
        added_again.status(),
        StatusCode::CREATED,
        "the add beside it",
    );

    let after = Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("the file was written");
    let mut in_the_file: Vec<String> = after
        .server
        .as_ref()
        .expect("a server section")
        .auth
        .devices
        .iter()
        .map(|device| device.name.clone())
        .collect();
    in_the_file.sort();
    assert!(
        !in_the_file.iter().any(|name| name == "old"),
        "the removal is in the file whatever order the two changes were written in: {in_the_file:?}",
    );

    let listed = body(get_bearer(&client, &devices_url, &token).await).await;
    let mut in_the_list: Vec<String> = listed
        .as_array()
        .expect("a list of devices")
        .iter()
        .map(|row| row["name"].as_str().expect("a name").to_string())
        .collect();
    in_the_list.sort();
    assert_eq!(
        in_the_list, in_the_file,
        "the list logins check against is the list the file holds, so a removed key is gone from both",
    );

    served.stop().await;
}

/// A device removal whose request is dropped partway through still takes effect: the file loses the key, the
/// list logins check against loses it too, and the key no longer logs in. A request future is dropped the
/// moment its client disconnects, and so is everything it is waiting on - which here is the save, already
/// under way. With the whole change run in that future, the save lands but the swap that follows it never
/// runs, so `config.yaml` no longer has the key while the table logins read still accepts it: a revoked key
/// that keeps working until a restart, and a second DELETE that finds nothing to remove.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_device_remove_still_takes_effect() {
    let served = Served::start("settings-cancelled-remove", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let devices_url = served.url("/api/v1/auth/devices");
    let key = keypair();
    let line = public_line(&key);

    // A device that is really there, so removing it is a removal, and a key that really logs in, so the
    // refusal below is about the removal rather than about a key that never worked.
    let added = post_bearer(
        &client,
        &devices_url,
        &token,
        json!({ "name": "stolen", "public_key": line }),
    )
    .await;
    assert_eq!(added.status(), StatusCode::CREATED, "a device to remove");
    assert_eq!(
        key_login(&served, &key).await.status(),
        StatusCode::OK,
        "the key logs in before it is removed",
    );

    // From here every save stops inside the job until this test lets it go.
    let mut parked = served.server.park_config_saves();
    let release = ReleaseSaves(&served.server);
    // And every change reports here when its request is over, whether it finished or was dropped.
    let mut endings = served.server.config_change_endings();
    let ended_before = *endings.borrow_and_update();

    // The removal, as a future this test drives and then drops: the tab closing mid-save.
    let remove_url = format!("{devices_url}/stolen");
    let removing = tokio::spawn({
        let client = client.clone();
        let token = token.clone();
        async move { client.delete(&remove_url).bearer_auth(&token).send().await }
    });
    // Drive it until the save is parked...
    wait_until(&mut parked, 1).await;
    // ... then hang up on it: the request's future is dropped while it waits on that save.
    removing.abort();
    let _ = removing.await;
    // Wait until the server has really let the request go before opening the hold, so what comes next is the
    // change finishing on its own rather than a race with the disconnect arriving.
    wait_until(&mut endings, ended_before + 1).await;

    // The save finishes now - and so must the change that asked for it.
    drop(release);

    // A bounded wait for the change to take effect: the list logins check against loses the key, and stays
    // whatever the file holds.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let listed = listed_devices(&client, &devices_url, &token).await;
        if !listed.iter().any(|name| name == "stolen") {
            assert_eq!(
                listed,
                file_devices(&served),
                "the list logins check against is the list the file holds",
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the removal never took effect: the list still has the key the file does not ({listed:?})",
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // And the key itself no longer logs in: the table logins read is the file's list.
    assert_eq!(
        key_login(&served, &key).await.status(),
        StatusCode::UNAUTHORIZED,
        "the removed key no longer logs in",
    );

    served.stop().await;
}

/// A file this server cannot read is not one to write over: the change is answered and nothing happens.
/// In particular the engine is not put under limits the file does not have, so the running session is
/// exactly where it was.
#[tokio::test(flavor = "multi_thread")]
async fn unreadable_config_is_500_and_applies_nothing() {
    let served = Served::start("settings-unreadable", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let file = served.file();
    fs::create_dir_all(file.parent().expect("the config directory"))
        .expect("make the config directory");
    fs::write(&file, "server:\n  allowed_hosts: [bit.local\n").expect("write an unreadable config");

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/speed"),
        &token,
        speed(64, 32, (None, None, None)),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "a file this server cannot read is not its to repair",
    );
    let (status, code, _) = error_of(response).await;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "a file this server cannot read is not its to repair",
    );
    assert_eq!(code, "config_unreadable");

    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"], 0,
        "the limits the file does not have were not applied: {session}",
    );

    served.stop().await;
}

/// A config this server can read but not write is a different failure from one it cannot read, and gets a
/// different name: `500 config_unwritable`, saying what the operating system said, so whoever runs this
/// server can act on it instead of looking for a parse error that is not there. Like every other answer
/// here it names no path and no file name - that is what the log line is for - and the file is left exactly
/// as it was, with the engine not put under limits the file does not hold.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_config_that_cannot_be_written_is_500_config_unwritable() {
    use std::os::unix::fs::PermissionsExt;

    let served = Served::start("settings-unwritable", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    served.save_config(&with_alice(served.dir.path()));
    let before = bytes(&served.file());
    // The folder the config lives in, made read-only: the file can still be read, so the failure is the
    // save's and not the read's.
    let config_dir = served
        .file()
        .parent()
        .expect("the config directory")
        .to_path_buf();
    let original = fs::metadata(&config_dir)
        .expect("the config directory")
        .permissions();
    let mut read_only = original.clone();
    read_only.set_mode(0o555);
    fs::set_permissions(&config_dir, read_only).expect("make the config folder read-only");

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/speed"),
        &token,
        speed(64, 0, (None, None, None)),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "a config that cannot be written is not a client's mistake",
    );
    let (status, code, message) = error_of(response).await;
    // Put the folder back first, so the scratch directory can be removed even if an assertion below fails.
    fs::set_permissions(&config_dir, original).expect("make the config folder writable again");

    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "a config that cannot be written is not a client's mistake: {message}",
    );
    assert_eq!(code, "config_unwritable");
    assert!(
        message.contains("write its config file"),
        "the answer says which file failed: {message}",
    );
    assert!(
        message.to_lowercase().contains("permission"),
        "and says what the operating system said: {message}",
    );
    // The same silence every other answer here keeps: a caller is not told where the config lives or what
    // it is called, however useful that would be to an operator - they have the log line for it.
    let directory = config_dir.to_string_lossy().into_owned();
    assert!(
        !message.contains(&directory) && !message.contains("config.yaml"),
        "the answer names neither the path nor the file: {message}",
    );
    assert_eq!(
        bytes(&served.file()),
        before,
        "the file is exactly as it was: nothing was written",
    );
    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"], 0,
        "and the limits the file does not have were not applied: {session}",
    );

    served.stop().await;
}

// ---------------------------------------------------------------------------
// The engine's own routes are untouched
// ---------------------------------------------------------------------------

/// fbt-api's `/api/v1/session/limits` still sets the running limits and still does not write anything:
/// the new routes are the ones that persist, and an older client keeps working the way it did.
#[tokio::test(flavor = "multi_thread")]
async fn engine_routes_still_work_and_do_not_persist() {
    let served = Served::start("settings-engine-routes", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    served.save_config(&with_alice(served.dir.path()));
    let before = bytes(&served.file());

    let response = within(
        client
            .put(served.url("/api/v1/session/limits"))
            .bearer_auth(&token)
            .json(&json!({ "download": 2048, "upload": 0 }))
            .send(),
    )
    .await
    .expect("the server answered");
    assert!(
        response.status().is_success(),
        "the engine's own limits route still works: {}",
        response.status(),
    );

    let session = body(get_bearer(&client, &served.url("/api/v1/session"), &token).await).await;
    assert_eq!(
        session["download_limit"], 2048,
        "the engine is running under the new limit: {session}",
    );
    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(
        view["speed"]["download_kib"], 0,
        "and the settings view keeps reporting the file's pair, which this route does not write: {view}",
    );
    assert_eq!(
        bytes(&served.file()),
        before,
        "and the file was not touched: the engine's route does not persist",
    );

    served.stop().await;
}

// ---------------------------------------------------------------------------
// The proxy, saved and applied at runtime
// ---------------------------------------------------------------------------

/// The proxy password the tests below store. A test value: what is checked is that no answer carries it.
const PROXY_PASSWORD: &str = "proxy-pass-hunter2";

/// A loopback port with nothing listening on it, so a proxy there is one the engine cannot reach and
/// nothing leaves the machine.
fn closed_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
    let port = listener.local_addr().expect("its address").port();
    drop(listener);
    port
}

/// [`with_alice`], plus a SOCKS5 proxy at `127.0.0.1:port` logged in to as `bob` with [`PROXY_PASSWORD`].
fn with_proxy(port: u16) -> impl FnOnce(&Path) -> Config {
    move |scratch| Config {
        proxy: Some(ProxySetting {
            kind: ProxyType::Socks5,
            host: "127.0.0.1".to_string(),
            port,
            username: Some("bob".to_string()),
            password: Some(PROXY_PASSWORD.to_string()),
        }),
        ..with_alice(scratch)
    }
}

/// The proxy section `config.yaml` holds now, read the way a run reads it.
fn file_proxy(served: &Served) -> Option<ProxySetting> {
    Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("a file was written")
        .proxy
}

/// A single `PUT /api/v1/settings/proxy` of `body`, answered as the status and the body's text, so a test
/// can look for the password in exactly what went over the wire. A test that WANTS the bind refusal
/// (see [`put_proxy`]) sends the save with this.
async fn put_proxy_once(served: &Served, token: &str, body: Value) -> (StatusCode, String) {
    let response =
        put_bearer_once(&http(), &served.url("/api/v1/settings/proxy"), token, body).await;
    let status = response.status();
    let text = within(response.text()).await.expect("a body");
    (status, text)
}

/// A `PUT /api/v1/settings/proxy` of `body`; the retry is [`put_bearer`]'s, and a test that wants the
/// refusal uses [`put_proxy_once`].
async fn put_proxy(served: &Served, token: &str, body: Value) -> (StatusCode, String) {
    let response = put_bearer(&http(), &served.url("/api/v1/settings/proxy"), token, body).await;
    let status = response.status();
    let text = within(response.text()).await.expect("a body");
    (status, text)
}

/// The stored proxy password is never sent back: the settings view says only that one is saved, and its
/// text does not hold the password anywhere.
#[tokio::test(flavor = "multi_thread")]
async fn get_never_returns_the_password() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-get", with_proxy(proxy_port)).await;
    served.save_config(&with_proxy(proxy_port)(served.dir.path()));
    let token = bearer(&served).await;

    let response = get_bearer(&http(), &served.url("/api/v1/settings"), &token).await;
    assert_eq!(response.status(), StatusCode::OK);
    let text = within(response.text()).await.expect("a body");
    assert!(
        !text.contains(PROXY_PASSWORD),
        "the answer carries the password: {text}"
    );
    let view: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(view["proxy"]["password_saved"], true, "{view}");
    assert_eq!(view["proxy"]["type"], "socks5", "{view}");
    assert_eq!(view["proxy"]["username"], "bob", "{view}");
    assert_eq!(view["proxy"]["password_storage"], "config_file", "{view}");
    assert!(view["proxy"].get("password").is_none(), "{view}");

    served.stop().await;
}

/// `keep` keeps the stored password while the type changes at the same address, and the answer does not
/// carry it.
#[tokio::test(flavor = "multi_thread")]
async fn put_proxy_keep_preserves_the_stored_password() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-keep", with_proxy(proxy_port)).await;
    served.save_config(&with_proxy(proxy_port)(served.dir.path()));
    let token = bearer(&served).await;

    let (status, text) = put_proxy(
        &served,
        &token,
        json!({"type": "http", "host": "127.0.0.1", "port": proxy_port, "username": "bob", "password": "keep"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains(PROXY_PASSWORD), "{text}");
    let stored = file_proxy(&served).expect("a proxy in the file");
    assert_eq!(
        stored.kind,
        ProxyType::Http,
        "the rest of the section changed"
    );
    assert_eq!(
        stored.password.as_deref(),
        Some(PROXY_PASSWORD),
        "and the password stayed"
    );
    assert_eq!(
        served.server.network_settings().proxy.kind,
        fbt::ProxyKind::Http,
        "the engine runs on it"
    );

    served.stop().await;
}

/// Keeping the stored password while naming another host is refused with the line to show, and nothing
/// changes: the password was given for the old address.
#[tokio::test(flavor = "multi_thread")]
async fn put_proxy_keep_refused_for_a_new_host() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-keep-host", with_proxy(proxy_port)).await;
    served.save_config(&with_proxy(proxy_port)(served.dir.path()));
    let token = bearer(&served).await;
    let before = bytes(&served.file());
    let engine_before = served.server.network_settings();

    let response = put_bearer(
        &http(),
        &served.url("/api/v1/settings/proxy"),
        &token,
        json!({"type": "socks5", "host": "127.0.0.2", "port": proxy_port, "username": "bob", "password": "keep"}),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "invalid_setting");
    assert_eq!(
        message,
        "Enter the password again when the proxy's host or port changes."
    );
    assert_eq!(bytes(&served.file()), before, "the file is as it was");
    assert_eq!(
        served.server.network_settings(),
        engine_before,
        "and so is the engine"
    );

    served.stop().await;
}

/// Keeping the stored password while naming another port is refused the same way.
#[tokio::test(flavor = "multi_thread")]
async fn put_proxy_keep_refused_for_a_new_port() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-keep-port", with_proxy(proxy_port)).await;
    served.save_config(&with_proxy(proxy_port)(served.dir.path()));
    let token = bearer(&served).await;
    let before = bytes(&served.file());
    let engine_before = served.server.network_settings();
    let other_port = if proxy_port == u16::MAX {
        proxy_port - 1
    } else {
        proxy_port + 1
    };

    let response = put_bearer(
        &http(),
        &served.url("/api/v1/settings/proxy"),
        &token,
        json!({"type": "socks5", "host": "127.0.0.1", "port": other_port, "username": "bob", "password": "keep"}),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "invalid_setting");
    assert_eq!(
        message,
        "Enter the password again when the proxy's host or port changes."
    );
    assert_eq!(bytes(&served.file()), before, "the file is as it was");
    assert_eq!(
        served.server.network_settings(),
        engine_before,
        "and so is the engine"
    );

    served.stop().await;
}

/// A new user name at the same address keeps the stored password: only the address decides. The host
/// is compared the way it is dialled, so the same address spelled in another case is the same address.
#[tokio::test(flavor = "multi_thread")]
async fn put_proxy_keep_allowed_for_a_new_user_name() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-keep-user", with_proxy(proxy_port)).await;
    served.save_config(&with_proxy(proxy_port)(served.dir.path()));
    let token = bearer(&served).await;

    let (status, text) = put_proxy(
        &served,
        &token,
        json!({"type": "socks5", "host": "127.0.0.1", "port": proxy_port, "username": "carol", "password": "keep"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let stored = file_proxy(&served).expect("a proxy in the file");
    assert_eq!(stored.username.as_deref(), Some("carol"));
    assert_eq!(stored.password.as_deref(), Some(PROXY_PASSWORD));
    assert_eq!(
        served.server.network_settings().proxy.username.as_deref(),
        Some("carol"),
        "the engine logs in as the new user"
    );

    served.stop().await;
}

/// A proxy save the engine refuses because another test of this binary took the peer port the engine
/// reports under a proxy is sent again: the refusal leaves the engine without a bound address, and the
/// save sent again binds a new port and applies.
#[tokio::test(flavor = "multi_thread")]
async fn put_proxy_is_sent_again_when_another_socket_took_the_engine_port() {
    let proxy_port = closed_port();
    let body = || json!({"type": "socks5", "host": "127.0.0.1", "port": proxy_port, "username": "carol", "password": "keep"});

    // Half one: the engine's reported port is taken, so the first save is refused.
    let served = Served::start("settings-proxy-port-taken-once", with_proxy(proxy_port)).await;
    served.save_config(&with_proxy(proxy_port)(served.dir.path()));
    let token = bearer(&served).await;
    let engine_port = served
        .server
        .engine_local_addrs()
        .first()
        .expect("the engine bound its port")
        .port();
    let _squatter = std::net::TcpListener::bind(("127.0.0.1", engine_port))
        .expect("under a proxy the engine does not hold its port");

    let (status, text) = put_proxy_once(&served, &token, body()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{text}");
    assert!(
        text.contains("cannot bind the peer listener"),
        "a taken engine port refuses the first save: {text}"
    );

    served.stop().await;

    // Half two: a new server, because the refusal left the first one without an address. Its engine
    // port is taken the same way, and the retrying helper gets the save through on a new port.
    let served = Served::start("settings-proxy-port-taken", with_proxy(proxy_port)).await;
    served.save_config(&with_proxy(proxy_port)(served.dir.path()));
    let token = bearer(&served).await;
    let engine_port = served
        .server
        .engine_local_addrs()
        .first()
        .expect("the engine bound its port")
        .port();
    let _squatter = std::net::TcpListener::bind(("127.0.0.1", engine_port))
        .expect("under a proxy the engine does not hold its port");

    let (status, text) = put_proxy(&served, &token, body()).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the save is sent again and applies on a new port: {text}"
    );
    let stored = file_proxy(&served).expect("a proxy in the file");
    assert_eq!(stored.username.as_deref(), Some("carol"));
    assert_eq!(
        served.server.network_settings().proxy.username.as_deref(),
        Some("carol"),
        "the engine logs in as the new user on the new port"
    );

    served.stop().await;
}

/// A privacy save on a server whose engine's reported port another socket took is sent again too: the
/// refusal is about the engine's port, not about the section being saved, so the retry reaches a save
/// that is not a proxy save. A privacy save rebuilds the engine's network when it changes a switch in
/// it - this one turns the DHT on - and the rebuild is what cannot bind the taken port. The server's
/// settings are [`quiet`]'s, so the DHT the save turns on bootstraps from no node at all, as every
/// other privacy save's does.
#[tokio::test(flavor = "multi_thread")]
async fn a_privacy_save_is_sent_again_when_another_socket_took_the_engine_port() {
    let proxy_port = closed_port();
    let fake = FakeInterfaces::new(Vec::new());
    let served = Served::start_with_options(
        "settings-privacy-port-taken",
        without_watcher(&fake),
        quiet,
        with_proxy(proxy_port),
    )
    .await;
    served.save_config(&with_proxy(proxy_port)(served.dir.path()));
    let token = bearer(&served).await;
    let engine_port = served
        .server
        .engine_local_addrs()
        .first()
        .expect("the engine bound its port")
        .port();
    let _squatter = std::net::TcpListener::bind(("127.0.0.1", engine_port))
        .expect("under a proxy the engine does not hold its port");

    let response = put_bearer(
        &http(),
        &served.url("/api/v1/settings/privacy"),
        &token,
        json!({ "dht": true, "pex": false, "lsd": false, "interface": null, "blocklist": null }),
    )
    .await;
    let status = response.status();
    let text = within(response.text()).await.expect("a body");
    assert_eq!(status, StatusCode::OK, "the privacy save: {text}");
    let view: Value = serde_json::from_str(&text).expect("the view");
    assert_eq!(view["privacy"]["dht"], true, "{view}");
    assert!(
        served.server.network_settings().dht_enabled,
        "the engine runs the DHT the save turned on: {:?}",
        served.server.network_settings()
    );
    assert!(file_privacy(&served).dht, "the file records the save");

    served.stop().await;
}

/// `clear` removes the stored password from the file.
#[tokio::test(flavor = "multi_thread")]
async fn put_proxy_clear_removes_it() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-clear", with_proxy(proxy_port)).await;
    served.save_config(&with_proxy(proxy_port)(served.dir.path()));
    let token = bearer(&served).await;

    // A SOCKS5 login is both halves or neither, so clearing the password goes with the user name.
    let (status, text) = put_proxy(
        &served,
        &token,
        json!({"type": "socks5", "host": "127.0.0.1", "port": closed_port(), "username": null, "password": "clear"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let view: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(view["proxy"]["password_saved"], false, "{view}");
    let stored = file_proxy(&served).expect("a proxy in the file");
    assert_eq!(stored.password, None);
    assert!(
        !fs::read_to_string(served.file())
            .expect("the file")
            .contains(PROXY_PASSWORD)
    );

    served.stop().await;
}

/// `{"set": ..}` replaces the stored password, and neither the old one nor the new one is in the answer.
#[tokio::test(flavor = "multi_thread")]
async fn put_proxy_set_replaces_it() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-set", with_proxy(proxy_port)).await;
    served.save_config(&with_proxy(proxy_port)(served.dir.path()));
    let token = bearer(&served).await;
    let new_password = "a-new-proxy-password";

    let (status, text) = put_proxy(
        &served,
        &token,
        json!({"type": "socks5", "host": "127.0.0.1", "port": closed_port(), "username": "bob", "password": {"set": new_password}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(
        !text.contains(new_password),
        "the answer carries the new password: {text}"
    );
    assert!(!text.contains(PROXY_PASSWORD), "{text}");
    let stored = file_proxy(&served).expect("a proxy in the file");
    assert_eq!(stored.password.as_deref(), Some(new_password));
    assert_eq!(
        served.server.network_settings().proxy.password.as_deref(),
        Some(new_password),
        "the engine logs in with the new password"
    );

    served.stop().await;
}

/// `none` removes the `proxy:` key and takes the proxy off the engine, with the switches it turned off
/// back to what this run started on.
#[tokio::test(flavor = "multi_thread")]
async fn put_proxy_none_removes_the_key_and_restores_switches() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-none", with_proxy(proxy_port)).await;
    served.save_config(&with_proxy(proxy_port)(served.dir.path()));
    let token = bearer(&served).await;
    let proxied = served.server.network_settings();
    assert_eq!(
        proxied.proxy.kind,
        fbt::ProxyKind::Socks5,
        "the run starts on the proxy"
    );
    assert!(
        !proxied.enable_incoming_tcp,
        "and with incoming connections off"
    );

    let (status, text) = put_proxy(
        &served,
        &token,
        json!({"type": "none", "host": "", "port": 0, "username": null, "password": "keep"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let written = fs::read_to_string(served.file()).expect("the file");
    assert!(!written.contains("proxy:"), "{written}");
    assert!(!written.contains(PROXY_PASSWORD), "{written}");

    let running = served.server.network_settings();
    let started_on = loopback(&with_alice(served.dir.path())).network();
    assert_eq!(running.proxy.kind, fbt::ProxyKind::None);
    assert_eq!(
        running, started_on,
        "the switches are what this run had before its proxy, DHT and LSD still off"
    );

    served.stop().await;
}

/// A change the checks refuse is `400 invalid_setting` with the line to show, and changes nothing: not
/// the file, not the engine.
#[tokio::test(flavor = "multi_thread")]
async fn put_proxy_invalid_is_400_and_nothing_changes() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-invalid", with_proxy(proxy_port)).await;
    served.save_config(&with_proxy(proxy_port)(served.dir.path()));
    let token = bearer(&served).await;
    let before = bytes(&served.file());
    let engine_before = served.server.network_settings();

    for (body, line) in [
        (
            json!({"type": "socks5", "host": "", "port": 1080, "username": null, "password": "clear"}),
            "Enter the proxy's host name or address.",
        ),
        (
            // Clearing the password leaves the SOCKS5 login with one half: the resolved setting is refused.
            json!({"type": "socks5", "host": "127.0.0.1", "port": 1080, "username": "bob", "password": "clear"}),
            "A SOCKS5 login needs both a user name and a password.",
        ),
    ] {
        let response =
            put_bearer(&http(), &served.url("/api/v1/settings/proxy"), &token, body).await;
        let (status, code, message) = error_of(response).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(code, "invalid_setting");
        assert_eq!(message, line);
        assert_eq!(bytes(&served.file()), before, "the file is as it was");
        assert_eq!(
            served.server.network_settings(),
            engine_before,
            "and so is the engine"
        );
    }

    served.stop().await;
}

/// Two proxy saves in quick succession leave the engine on the second, the one the file holds: the first
/// is held inside its save while the second waits behind it, and the apply happens inside the same
/// serialized save as the write.
#[tokio::test(flavor = "multi_thread")]
async fn two_quick_proxy_saves_leave_the_engine_on_the_second() {
    let served = Served::start("settings-proxy-race", with_alice).await;
    let token = bearer(&served).await;
    let (first, second) = (closed_port(), closed_port());
    let body = |port: u16| json!({"type": "socks5", "host": "127.0.0.1", "port": port, "username": null, "password": "keep"});

    let mut parked = served.server.park_config_saves();
    let release = ReleaseSaves(&served.server);
    let url = served.url("/api/v1/settings/proxy");
    let saving_first = tokio::spawn({
        let (url, token, body) = (url.clone(), token.clone(), body(first));
        async move {
            http()
                .put(&url)
                .bearer_auth(&token)
                .json(&body)
                .send()
                .await
        }
    });
    // The first save is inside its write, holding the config lock.
    wait_until(&mut parked, 1).await;
    let saving_second = tokio::spawn({
        let (url, token, body) = (url.clone(), token.clone(), body(second));
        async move {
            http()
                .put(&url)
                .bearer_auth(&token)
                .json(&body)
                .send()
                .await
        }
    });
    // Give the second request time to reach the server and queue behind the first.
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(release);

    for saving in [saving_first, saving_second] {
        let response = within(saving)
            .await
            .expect("the task ran")
            .expect("an answer");
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert_eq!(
        file_proxy(&served).expect("a proxy").port,
        second,
        "the file holds the second"
    );
    assert_eq!(
        served.server.network_settings().proxy.port,
        second,
        "and the engine runs on the second, not the first"
    );

    served.stop().await;
}

/// A speed save on a server whose `config.yaml` has a `proxy:` it cannot read is refused rather than
/// written: writing would drop the line and leave a config that connects directly on the next start.
#[tokio::test(flavor = "multi_thread")]
async fn speed_save_never_drops_a_proxy_it_cannot_read() {
    let served = Served::start("settings-proxy-unreadable", with_alice).await;
    let token = bearer(&served).await;
    served.save_config(&with_alice(served.dir.path()));
    let mut written = fs::read_to_string(served.file()).expect("the file");
    written.push_str("proxy:\n  type: socks4\n  host: proxy.example\n  port: 1080\n");
    fs::write(served.file(), &written).expect("write the file");

    let response = put_bearer(
        &http(),
        &served.url("/api/v1/settings/speed"),
        &token,
        speed(10, 0, (None, None, None)),
    )
    .await;
    let (status, code, _) = error_of(response).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(code, "config_unreadable");
    assert_eq!(
        fs::read_to_string(served.file()).expect("the file"),
        written,
        "the file was not written over"
    );

    served.stop().await;
}

/// [`with_alice`], plus an HTTP proxy at `127.0.0.1:port` with no login.
fn with_http_proxy(port: u16) -> impl FnOnce(&Path) -> Config {
    move |scratch| Config {
        proxy: Some(ProxySetting {
            kind: ProxyType::Http,
            host: "127.0.0.1".to_string(),
            port,
            username: None,
            password: None,
        }),
        ..with_alice(scratch)
    }
}

/// A proxy change the engine cannot switch to puts the previous setting back. The engine starts on an
/// HTTP proxy, which takes no incoming connections, so it binds its BitTorrent port only to learn it and
/// lets it go; this test then takes that port with a listener of its own. Removing the proxy needs the
/// engine to listen on that port again, which the operating system refuses, so the engine's new network
/// stack does not build and the engine stays on the HTTP proxy. The answer is `500 proxy_not_applied`,
/// and the file, the view and the engine all still describe the HTTP proxy, never a direct connection.
#[tokio::test(flavor = "multi_thread")]
async fn put_proxy_failed_apply_rolls_back() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-rollback", with_http_proxy(proxy_port)).await;
    served.save_config(&with_http_proxy(proxy_port)(served.dir.path()));
    let token = bearer(&served).await;
    let engine_port = served
        .server
        .engine_local_addrs()
        .first()
        .expect("the engine bound its port")
        .port();
    let squatter = std::net::TcpListener::bind(("127.0.0.1", engine_port))
        .expect("the engine let its port go under an HTTP proxy");

    // The refusal is the point of the test: the save is sent once, because the retry would get the
    // removal through on a new port (see [`put_bearer_once`]).
    let response = put_bearer_once(
        &http(),
        &served.url("/api/v1/settings/proxy"),
        &token,
        json!({"type": "none", "host": "", "port": 0, "username": null, "password": "keep"}),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{message}");
    assert_eq!(code, "proxy_not_applied");
    assert!(
        message.starts_with(
            "The engine could not switch to this proxy, so the previous setting is kept: "
        ),
        "{message}"
    );

    let stored = file_proxy(&served).expect("the file still names the proxy");
    assert_eq!(stored.kind, ProxyType::Http);
    assert_eq!(stored.port, proxy_port);
    let view = body(get_bearer(&http(), &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(
        view["proxy"]["type"], "http",
        "the view still shows the proxy: {view}"
    );
    assert_eq!(view["proxy"]["port"], proxy_port, "{view}");
    assert_eq!(
        served.server.network_settings().proxy.kind,
        fbt::ProxyKind::Http,
        "the engine is still on the proxy"
    );
    assert_ne!(
        served.server.proxy_health(),
        fbtt_core::ProxyHealth::Off,
        "and its health does not say there is no proxy"
    );

    drop(squatter);
    served.stop().await;
}

/// `GET /api/v1/settings/proxy/state` on an engine whose proxy is a closed loopback port: it reports
/// `unreachable` with a reason, the reason carries neither the proxy's login nor its address, and the
/// route is behind the same sign-in as the other settings routes.
#[tokio::test(flavor = "multi_thread")]
async fn proxy_state_route_reports_unreachable() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-state", with_proxy(proxy_port)).await;
    let client = http();
    let token = bearer(&served).await;
    let url = served.url("/api/v1/settings/proxy/state");

    // Nobody signed in: refused like the rest.
    let anonymous = within(client.get(&url).send())
        .await
        .expect("the server answered");
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    // The engine probes the proxy by itself and says so once it has tried.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let state = loop {
        let response = get_bearer(&client, &url, &token).await;
        assert_eq!(response.status(), StatusCode::OK);
        let state = body(response).await;
        if state["state"] == "unreachable" {
            break state;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the proxy never reported unreachable: {state}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let text = state.to_string();
    for leaked in [PROXY_PASSWORD, "bob", "127.0.0.1"] {
        assert!(!text.contains(leaked), "{leaked} leaked: {text}");
    }

    served.stop().await;
}

/// Without a proxy the route answers `off`.
#[tokio::test(flavor = "multi_thread")]
async fn proxy_state_route_is_off_without_a_proxy() {
    let served = Served::start("settings-proxy-state-off", with_alice).await;
    let token = bearer(&served).await;
    let state =
        body(get_bearer(&http(), &served.url("/api/v1/settings/proxy/state"), &token).await).await;
    assert_eq!(state, json!({ "state": "off" }));
    served.stop().await;
}

/// A `PUT /api/v1/settings/speed` that has to succeed, answering the view it left behind.
async fn save_speed(served: &Served, token: &str) -> Value {
    let response = put_bearer(
        &http(),
        &served.url("/api/v1/settings/speed"),
        token,
        speed(10, 0, (None, None, None)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    body(response).await
}

/// A proxy somebody types into `config.yaml` by hand takes effect at the next start. A speed save in the
/// meantime keeps it in the file, and the Proxy section, the health and the engine all go on saying there
/// is no proxy: the view shows what the engine runs, never a proxy it is not using.
#[tokio::test(flavor = "multi_thread")]
async fn a_hand_added_proxy_is_not_shown_before_a_restart() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-hand-added", with_alice).await;
    let token = bearer(&served).await;
    served.save_config(&with_proxy(proxy_port)(served.dir.path()));

    let answered = save_speed(&served, &token).await;
    assert_eq!(answered["proxy"]["type"], "none", "{answered}");
    let view = body(get_bearer(&http(), &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(view["proxy"]["type"], "none", "{view}");
    let state =
        body(get_bearer(&http(), &served.url("/api/v1/settings/proxy/state"), &token).await).await;
    assert_eq!(state, json!({ "state": "off" }));
    assert_eq!(
        served.server.network_settings().proxy.kind,
        fbt::ProxyKind::None,
        "the engine has no proxy"
    );
    assert_eq!(
        file_proxy(&served).map(|proxy| proxy.port),
        Some(proxy_port),
        "the hand edit is still in the file for the next start"
    );

    served.stop().await;
}

/// The reverse: a proxy taken out of `config.yaml` by hand is still the one the engine runs until the next
/// start, so after a speed save the Proxy section still shows it and the health does not say `off`.
#[tokio::test(flavor = "multi_thread")]
async fn a_hand_removed_proxy_is_still_shown_before_a_restart() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-hand-removed", with_proxy(proxy_port)).await;
    let token = bearer(&served).await;
    served.save_config(&with_alice(served.dir.path()));

    let answered = save_speed(&served, &token).await;
    assert_eq!(answered["proxy"]["type"], "socks5", "{answered}");
    let view = body(get_bearer(&http(), &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(view["proxy"]["type"], "socks5", "{view}");
    assert_eq!(view["proxy"]["port"], proxy_port, "{view}");
    assert_eq!(
        served.server.network_settings().proxy.kind,
        fbt::ProxyKind::Socks5,
        "the engine is still on the proxy"
    );
    assert_ne!(
        served.server.proxy_health(),
        fbtt_core::ProxyHealth::Off,
        "and its health does not say there is no proxy"
    );
    assert_eq!(file_proxy(&served), None, "the file keeps the hand edit");

    served.stop().await;
}

/// A proxy change the engine refuses, on a file whose `proxy:` was changed by hand: the file gets its own
/// section back, and the view keeps showing the proxy the engine stayed on, not the hand-edited one.
#[tokio::test(flavor = "multi_thread")]
async fn put_proxy_failed_apply_over_a_hand_edit_shows_the_running_proxy() {
    let proxy_port = closed_port();
    let served = Served::start("settings-proxy-hand-rollback", with_http_proxy(proxy_port)).await;
    let token = bearer(&served).await;
    let engine_port = served
        .server
        .engine_local_addrs()
        .first()
        .expect("the engine bound its port")
        .port();
    let squatter = std::net::TcpListener::bind(("127.0.0.1", engine_port))
        .expect("the engine let its port go under an HTTP proxy");
    let hand_port = closed_port();
    served.save_config(&with_proxy(hand_port)(served.dir.path()));

    // The refusal is the point of the test: the save is sent once, because the retry would get the
    // removal through on a new port (see [`put_bearer_once`]).
    let response = put_bearer_once(
        &http(),
        &served.url("/api/v1/settings/proxy"),
        &token,
        json!({"type": "none", "host": "", "port": 0, "username": null, "password": "keep"}),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{message}");
    assert_eq!(code, "proxy_not_applied");
    assert_eq!(
        file_proxy(&served).map(|proxy| proxy.port),
        Some(hand_port),
        "the file gets its own section back"
    );
    let view = body(get_bearer(&http(), &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(view["proxy"]["type"], "http", "{view}");
    assert_eq!(view["proxy"]["port"], proxy_port, "{view}");
    assert_eq!(
        served.server.network_settings().proxy.kind,
        fbt::ProxyKind::Http,
        "the engine is still on the proxy"
    );

    drop(squatter);
    served.stop().await;
}

/// How often the watcher lists the fake interfaces in the privacy tests.
const WATCH: Duration = Duration::from_millis(50);
/// The interface name the privacy tests configure.
const IFACE: &str = "fbtt-test0";

/// An interface list a test changes while the server runs.
#[derive(Debug, Default)]
struct FakeInterfaces(std::sync::Mutex<Vec<Interface>>);

impl FakeInterfaces {
    fn new(list: Vec<Interface>) -> std::sync::Arc<FakeInterfaces> {
        std::sync::Arc::new(FakeInterfaces(std::sync::Mutex::new(list)))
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

/// `name` carrying `addresses`.
fn interface(name: &str, addresses: &[&str]) -> Interface {
    Interface {
        name: name.to_string(),
        addresses: addresses
            .iter()
            .map(|text| text.parse().expect("an address"))
            .collect(),
    }
}

/// Options with `fake` as the interface list, read only once an hour: for the tests about what a save
/// gives the engine, so the watcher cannot put a binding back that the save dropped.
fn without_watcher(fake: &std::sync::Arc<FakeInterfaces>) -> EngineOptions {
    EngineOptions::new(false).with_interfaces(
        std::sync::Arc::clone(fake) as std::sync::Arc<dyn Interfaces>,
        Duration::from_secs(3600),
    )
}

/// Options with `fake` as the interface list.
fn fake_options(fake: &std::sync::Arc<FakeInterfaces>, offline: bool) -> EngineOptions {
    EngineOptions::new(offline).with_interfaces(
        std::sync::Arc::clone(fake) as std::sync::Arc<dyn Interfaces>,
        WATCH,
    )
}

/// [`loopback`], with the DHT and local peer discovery made harmless instead of turned off, so a save
/// may turn them on: no DHT bootstrap node to ask, and local peer discovery on a loopback port.
fn quiet(config: &Config) -> fbt::Settings {
    let mut settings = loopback(config);
    settings.dht_bootstrap_nodes = Vec::new();
    settings.lsd_groups = vec![std::net::SocketAddr::from(([127, 0, 0, 1], free_port()))];
    settings.lsd_bind = Some("127.0.0.1:0".parse().expect("a loopback address"));
    settings
}

/// The privacy section `config.yaml` holds now, as a run reads it.
fn file_privacy(served: &Served) -> PrivacyConfig {
    Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("a file was written")
        .privacy
}

/// Polls `ready` under the deadline.
async fn until(ready: impl Fn() -> bool) {
    within(async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

/// A privacy save lands in the file, reaches the engine without a restart (the two discovery switches,
/// PEX, the interface binding and its listen address) and is answered with the view, which lists the
/// machine's interfaces and says the interface is up. The limits are not touched.
#[tokio::test(flavor = "multi_thread")]
async fn put_privacy_saves_and_applies() {
    let fake = FakeInterfaces::new(vec![
        interface("lo-other", &["127.0.0.1"]),
        interface(IFACE, &["127.0.0.1"]),
    ]);
    let served = Served::start_with_options(
        "settings-privacy-save",
        fake_options(&fake, false),
        quiet,
        with_alice,
    )
    .await;
    let client = http();
    let token = bearer(&served).await;
    let limits_before = served.server.connection_settings();

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/privacy"),
        &token,
        json!({ "dht": true, "pex": false, "lsd": true, "interface": IFACE, "blocklist": null }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body(response).await;
    assert_eq!(view["privacy"]["dht"], true, "{view}");
    assert_eq!(view["privacy"]["pex"], false, "{view}");
    assert_eq!(view["privacy"]["interface"], IFACE, "{view}");
    assert_eq!(view["privacy"]["interface_up"], true, "{view}");
    assert_eq!(
        view["privacy"]["interfaces"],
        json!(["lo-other", IFACE]),
        "{view}"
    );
    // Local peer discovery cannot run on a bound session: the view says the binding keeps it off.
    assert_eq!(view["privacy"]["forced_off"]["lsd"], true, "{view}");
    assert_eq!(view["privacy"]["forced_off"]["dht"], false, "{view}");

    let network = served.server.network_settings();
    assert!(network.dht_enabled && network.enable_lsd, "{network:?}");
    assert_eq!(
        network.bind,
        Some(vec!["127.0.0.1".parse().expect("an address")])
    );
    assert!(
        served
            .server
            .engine_local_addrs()
            .iter()
            .all(|addr| addr.ip().is_loopback()),
        "{:?}",
        served.server.engine_local_addrs()
    );
    let running = served.server.connection_settings();
    assert!(!running.pex_enabled, "{running:?}");
    assert_eq!(running.max_peers_global, limits_before.max_peers_global);
    assert_eq!(running.encryption, limits_before.encryption);

    assert_eq!(
        file_privacy(&served),
        PrivacyConfig {
            dht: true,
            pex: false,
            lsd: true,
            interface: Some(IFACE.to_string()),
            blocklist: None,
        }
    );

    // Back to any interface: the binding goes, and the engine listens where the run started.
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/privacy"),
        &token,
        json!({ "dht": false, "pex": true, "lsd": false, "interface": null, "blocklist": null }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body(response).await;
    assert_eq!(view["privacy"]["interface_up"], Value::Null, "{view}");
    assert_eq!(served.server.network_settings().bind, None);
    assert!(served.server.connection_settings().pex_enabled);
    served.stop().await;
}

/// A name the machine does not have is refused with `400 invalid_setting` and the plan's line, and
/// nothing is written or applied.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_interface_is_refused() {
    let fake = FakeInterfaces::new(vec![interface(IFACE, &["127.0.0.1"])]);
    let served = Served::start_with_options(
        "settings-privacy-unknown",
        fake_options(&fake, false),
        loopback,
        with_alice,
    )
    .await;
    let token = bearer(&served).await;
    let response = put_bearer(
        &http(),
        &served.url("/api/v1/settings/privacy"),
        &token,
        json!({ "dht": false, "pex": true, "lsd": false, "interface": "tun9", "blocklist": null }),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "invalid_setting");
    assert_eq!(message, "No such network interface on this machine.");
    assert!(!served.file().exists(), "nothing was written");
    assert_eq!(served.server.network_settings().bind, None);
    served.stop().await;
}

/// The interfaces route lists every interface with its addresses, behind the same sign-in, with each
/// name display-safe.
#[tokio::test(flavor = "multi_thread")]
async fn interfaces_are_listed() {
    let fake = FakeInterfaces::new(vec![
        interface(IFACE, &["127.0.0.1", "fe80::1"]),
        interface("evil\u{1b}[31m", &[]),
    ]);
    let served = Served::start_with_options(
        "settings-privacy-interfaces",
        fake_options(&fake, false),
        loopback,
        with_alice,
    )
    .await;
    let client = http();
    let response = within(client.get(served.url("/api/v1/settings/interfaces")).send())
        .await
        .expect("the server answered");
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "behind the sign-in"
    );
    let token = bearer(&served).await;
    let response = get_bearer(&client, &served.url("/api/v1/settings/interfaces"), &token).await;
    assert_eq!(response.status(), StatusCode::OK);
    let list = body(response).await;
    assert_eq!(list[0]["name"], IFACE, "{list}");
    assert_eq!(
        list[0]["addresses"],
        json!(["127.0.0.1", "fe80::1"]),
        "{list}"
    );
    let hostile = list[1]["name"].as_str().expect("a name");
    assert!(!hostile.contains('\u{1b}'), "{list}");
    served.stop().await;
}

/// The watcher on a server: the interface goes away and the engine is bound to nothing within the
/// deadline, then comes back and the engine is on it again, without a request.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_follows_its_interface() {
    let fake = FakeInterfaces::new(vec![interface(IFACE, &["127.0.0.1"])]);
    let served = Served::start_with_options(
        "settings-privacy-watcher",
        fake_options(&fake, false),
        loopback,
        |dir| Config {
            privacy: PrivacyConfig {
                interface: Some(IFACE.to_string()),
                ..PrivacyConfig::default()
            },
            ..with_alice(dir)
        },
    )
    .await;
    let loopback_ip: std::net::IpAddr = "127.0.0.1".parse().expect("an address");
    assert_eq!(
        served.server.network_settings().bind,
        Some(vec![loopback_ip])
    );
    fake.set(Vec::new());
    until(|| served.server.network_settings().bind == Some(vec![])).await;
    assert!(served.server.engine_local_addrs().is_empty());
    let token = bearer(&served).await;
    let view = body(get_bearer(&http(), &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(view["privacy"]["interface_up"], false, "{view}");
    fake.set(vec![interface(IFACE, &["127.0.0.1"])]);
    until(|| {
        served.server.network_settings().bind == Some(vec![loopback_ip])
            && !served.server.engine_local_addrs().is_empty()
    })
    .await;
    served.stop().await;
}

/// Under `serve --offline` a connection save that turns UPnP and NAT-PMP on writes them to the file and
/// leaves them off in the engine, which stays on loopback: the override wins on every save, not only at
/// the start.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_save_under_offline_keeps_forwarding_off() {
    let fake = FakeInterfaces::new(Vec::new());
    let served = Served::start_with_options(
        "settings-connection-offline",
        fake_options(&fake, true),
        loopback,
        with_alice,
    )
    .await;
    let client = http();
    let token = bearer(&served).await;
    let (status, view, _port) = save_connection(&client, &served, &token, |port| {
        connection_body(port, false, true, true, 100, 10, "preferred")
    })
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        view["connection"]["upnp"], true,
        "the file's choice is shown: {view}"
    );
    let network = served.server.network_settings();
    assert!(
        !network.enable_upnp && !network.enable_natpmp,
        "{network:?}"
    );
    assert!(!network.dht_enabled && !network.enable_lsd, "{network:?}");
    assert!(
        network
            .listen_addrs
            .iter()
            .all(|addr| addr.ip().is_loopback()),
        "{network:?}"
    );
    assert!(
        file_connection(&served).upnp,
        "the file keeps what was saved"
    );
    served.stop().await;
}

/// A connection save keeps the PEX switch the privacy section set: PEX belongs to privacy, and the
/// connection save writes the limits only.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_save_keeps_the_privacy_pex() {
    let fake = FakeInterfaces::new(Vec::new());
    let served = Served::start_with_options(
        "settings-connection-pex",
        fake_options(&fake, false),
        loopback,
        with_alice,
    )
    .await;
    let client = http();
    let token = bearer(&served).await;
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/privacy"),
        &token,
        json!({ "dht": false, "pex": false, "lsd": false, "interface": null, "blocklist": null }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let (status, view, _port) = save_connection(&client, &served, &token, |port| {
        connection_body(port, false, false, false, 100, 10, "preferred")
    })
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert!(!served.server.connection_settings().pex_enabled);
    served.stop().await;
}

/// A PEX switch written into the file by hand is left alone by the next connection save, like every
/// other key of the privacy section: the save takes PEX from the engine it is changing, not from the
/// file it is rewriting, so the hand edit still waits for the next start.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_save_leaves_a_hand_edited_pex_alone() {
    let served = Served::start("settings-connection-pex-hand-edit", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let running = served.server.connection_settings().pex_enabled;
    served.save_config(&Config {
        privacy: PrivacyConfig {
            pex: !running,
            ..PrivacyConfig::default()
        },
        ..with_alice(served.dir.path())
    });
    let (status, view, _port) = save_connection(&client, &served, &token, |port| {
        connection_body(port, false, false, false, 100, 10, "preferred")
    })
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        served.server.connection_settings().pex_enabled,
        running,
        "the engine keeps the PEX it runs with"
    );
    assert_eq!(served.server.connection_settings().max_peers_global, 100);
    assert_eq!(file_privacy(&served).pex, !running);
    served.stop().await;
}

/// A config bound to [`IFACE`], served to [`USER`].
fn bound_to_iface(dir: &Path) -> Config {
    Config {
        privacy: PrivacyConfig {
            dht: false,
            pex: true,
            lsd: false,
            interface: Some(IFACE.to_string()),
            blocklist: None,
        },
        ..with_alice(dir)
    }
}

/// A SOCKS5 proxy body for `127.0.0.1:port`, no login.
fn socks5_body(port: u16) -> Value {
    json!({
        "type": "socks5",
        "host": "127.0.0.1",
        "port": port,
        "username": null,
        "password": "keep",
    })
}

/// The body that removes the proxy.
fn no_proxy_body() -> Value {
    json!({
        "type": "none",
        "host": "",
        "port": 0,
        "username": null,
        "password": "keep",
    })
}

/// `127.0.0.1`, the fake interface's address.
fn loopback_ip() -> std::net::IpAddr {
    "127.0.0.1".parse().expect("an address")
}

/// A proxy save on a bound server keeps the binding, and so does removing the proxy.
#[tokio::test(flavor = "multi_thread")]
async fn a_proxy_save_keeps_the_binding() {
    let fake = FakeInterfaces::new(vec![interface(IFACE, &["127.0.0.1"])]);
    let served = Served::start_with_options(
        "settings-proxy-binding",
        without_watcher(&fake),
        loopback,
        bound_to_iface,
    )
    .await;
    let client = http();
    let token = bearer(&served).await;
    let bind = Some(vec![loopback_ip()]);
    assert_eq!(served.server.network_settings().bind, bind);

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/proxy"),
        &token,
        socks5_body(closed_port()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let network = served.server.network_settings();
    assert_eq!(network.proxy.kind, fbt::ProxyKind::Socks5, "{network:?}");
    assert_eq!(network.bind, bind, "a proxy save keeps the binding");

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/proxy"),
        &token,
        no_proxy_body(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let network = served.server.network_settings();
    assert_eq!(network.proxy.kind, fbt::ProxyKind::None, "{network:?}");
    assert_eq!(network.bind, bind, "removing the proxy keeps the binding");
    served.stop().await;
}

/// A connection save on a bound server keeps the binding, and the engine listens only on the
/// interface's addresses.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_save_keeps_the_binding() {
    let fake = FakeInterfaces::new(vec![interface(IFACE, &["127.0.0.1"])]);
    let served = Served::start_with_options(
        "settings-connection-binding",
        without_watcher(&fake),
        loopback,
        bound_to_iface,
    )
    .await;
    let client = http();
    let token = bearer(&served).await;
    let (status, view, _port) = save_connection(&client, &served, &token, |port| {
        connection_body(port, false, false, false, 100, 10, "preferred")
    })
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let network = served.server.network_settings();
    assert_eq!(network.bind, Some(vec![loopback_ip()]), "{network:?}");
    assert!(
        network
            .listen_addrs
            .iter()
            .all(|addr| addr.ip() == loopback_ip()),
        "{network:?}"
    );
    assert!(!served.server.engine_local_addrs().is_empty());
    served.stop().await;
}

/// A connection save while the interface is missing sends nothing: the engine stays bound to no address
/// and listens nowhere.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_save_with_the_interface_missing_sends_nothing() {
    let fake = FakeInterfaces::new(Vec::new());
    let served = Served::start_with_options(
        "settings-connection-missing",
        without_watcher(&fake),
        loopback,
        bound_to_iface,
    )
    .await;
    let client = http();
    let token = bearer(&served).await;
    let (status, view, _port) = save_connection(&client, &served, &token, |port| {
        connection_body(port, false, false, false, 100, 10, "preferred")
    })
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let network = served.server.network_settings();
    assert_eq!(network.bind, Some(vec![]), "{network:?}");
    assert!(network.listen_addrs.is_empty(), "{network:?}");
    assert!(
        served.server.engine_local_addrs().is_empty(),
        "{:?}",
        served.server.engine_local_addrs()
    );
    served.stop().await;
}

/// Under `serve --offline` a privacy save with every switch on writes them to the file and leaves the
/// engine as `--offline` keeps it: no DHT, no local peer discovery, no port forwarding, and every
/// address on loopback.
#[tokio::test(flavor = "multi_thread")]
async fn a_privacy_save_under_offline_stays_offline() {
    let fake = FakeInterfaces::new(Vec::new());
    let served = Served::start_with_options(
        "settings-privacy-offline",
        fake_options(&fake, true),
        quiet,
        with_alice,
    )
    .await;
    let token = bearer(&served).await;
    let response = put_bearer(
        &http(),
        &served.url("/api/v1/settings/privacy"),
        &token,
        json!({ "dht": true, "pex": true, "lsd": true, "interface": null, "blocklist": null }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body(response).await;
    assert_eq!(view["privacy"]["forced_off"]["dht"], true, "{view}");
    assert_eq!(view["privacy"]["forced_off"]["lsd"], true, "{view}");
    let network = served.server.network_settings();
    assert!(!network.dht_enabled && !network.enable_lsd, "{network:?}");
    assert!(
        !network.enable_upnp && !network.enable_natpmp,
        "{network:?}"
    );
    assert!(
        network
            .listen_addrs
            .iter()
            .all(|addr| addr.ip().is_loopback()),
        "{network:?}"
    );
    assert!(
        served
            .server
            .engine_local_addrs()
            .iter()
            .all(|addr| addr.ip().is_loopback()),
        "{:?}",
        served.server.engine_local_addrs()
    );
    let file = file_privacy(&served);
    assert!(file.dht && file.lsd, "the file keeps what was saved");
    served.stop().await;
}

/// Under `serve --offline` the watcher keeps the engine on loopback whatever the interface does: gone,
/// or back on an address that is not loopback.
#[tokio::test(flavor = "multi_thread")]
async fn the_watcher_under_offline_keeps_loopback() {
    let fake = FakeInterfaces::new(vec![interface(IFACE, &["127.0.0.1"])]);
    let served = Served::start_with_options(
        "settings-watcher-offline",
        fake_options(&fake, true),
        loopback,
        bound_to_iface,
    )
    .await;
    let token = bearer(&served).await;
    let client = http();
    let on_loopback = |served: &Served| {
        let network = served.server.network_settings();
        assert_eq!(network.bind, Some(vec![loopback_ip()]), "{network:?}");
        assert!(
            network
                .listen_addrs
                .iter()
                .all(|addr| addr.ip().is_loopback())
                && !network.listen_addrs.is_empty(),
            "{network:?}"
        );
        assert!(
            served
                .server
                .engine_local_addrs()
                .iter()
                .all(|addr| addr.ip().is_loopback()),
            "{:?}",
            served.server.engine_local_addrs()
        );
    };
    on_loopback(&served);

    // Gone: the watcher has run once the view says the interface is not up.
    fake.set(Vec::new());
    get_until(&client, &served.url("/api/v1/settings"), &token, |view| {
        view["privacy"]["interface_up"] == false
    })
    .await;
    on_loopback(&served);

    // Back, on an address of the documentation range that is not this machine's.
    fake.set(vec![interface(IFACE, &["192.0.2.7"])]);
    get_until(&client, &served.url("/api/v1/settings"), &token, |view| {
        view["privacy"]["interface_up"] == true
    })
    .await;
    on_loopback(&served);
    served.stop().await;
}

/// A stand-in SOCKS5 proxy on loopback: it takes no login and grants every UDP association with a relay
/// on `[::1]`, which is never contacted. Returns its port. A server bound to IPv4 addresses only has no
/// address of the relay's family, which fbt-lib documents as failing closed. Each connection is answered
/// on a thread of its own, since the engine's health task dials it again and again.
fn socks5_with_an_ipv6_relay() -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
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
                reply.extend_from_slice(&std::net::Ipv6Addr::LOCALHOST.octets());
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

/// A bound proxy change that fails closed: the engine refuses it yet holds it and sends nothing until it
/// can be built. The save stands: `500 interface_not_applied` saying so, the file and the view name the
/// new proxy, and the engine holds it and the binding.
#[tokio::test(flavor = "multi_thread")]
async fn a_bound_change_that_fails_closed_keeps_the_save() {
    let fake = FakeInterfaces::new(vec![interface(IFACE, &["127.0.0.1"])]);
    let served = Served::start_with_options(
        "settings-fails-closed",
        fake_options(&fake, false),
        loopback,
        bound_to_iface,
    )
    .await;
    let client = http();
    let token = bearer(&served).await;
    let port = socks5_with_an_ipv6_relay();
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/proxy"),
        &token,
        socks5_body(port),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(code, "interface_not_applied");
    assert!(
        message.starts_with("Saved, but the engine could not apply it yet, so it sends nothing"),
        "{message}"
    );
    let network = served.server.network_settings();
    assert_eq!(network.proxy.kind, fbt::ProxyKind::Socks5, "{network:?}");
    assert_eq!(network.proxy.port, port, "{network:?}");
    assert_eq!(network.bind, Some(vec![loopback_ip()]), "{network:?}");
    let file = file_proxy(&served).expect("the file names the proxy");
    assert_eq!(file.port, port);
    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(view["proxy"]["type"], "socks5", "{view}");
    assert_eq!(view["proxy"]["port"], port, "{view}");
    served.stop().await;
}

/// A privacy body without every key is refused as a body of the wrong shape (`400 invalid_request`, what
/// the connection route answers a body missing a key with), and nothing is written or applied: a missing
/// switch never reads as its default.
#[tokio::test(flavor = "multi_thread")]
async fn a_partial_privacy_body_is_refused() {
    let fake = FakeInterfaces::new(Vec::new());
    let served = Served::start_with_options(
        "settings-privacy-partial",
        fake_options(&fake, false),
        loopback,
        with_alice,
    )
    .await;
    let token = bearer(&served).await;
    let pex_before = served.server.connection_settings().pex_enabled;
    let response = put_bearer(
        &http(),
        &served.url("/api/v1/settings/privacy"),
        &token,
        json!({ "pex": !pex_before }),
    )
    .await;
    let (status, code, _) = error_of(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "invalid_request");
    assert!(!served.file().exists(), "nothing was written");
    assert_eq!(served.server.connection_settings().pex_enabled, pex_before);
    let response = put_bearer(
        &http(),
        &served.url("/api/v1/settings/privacy"),
        &token,
        json!({ "dht": false, "pex": true, "lsd": false, "blocklist": null }),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "`interface` is a required key, `null` or not"
    );
    assert!(!served.file().exists(), "nothing was written");
    served.stop().await;
}

/// A privacy body with a key the section does not have (a misspelt one) is refused with
/// `400 invalid_request`, the answer the connection route gives a body of the wrong shape, and nothing is
/// written.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_privacy_key_is_refused() {
    let fake = FakeInterfaces::new(Vec::new());
    let served = Served::start_with_options(
        "settings-privacy-unknown-key",
        fake_options(&fake, false),
        loopback,
        with_alice,
    )
    .await;
    let token = bearer(&served).await;
    let response = put_bearer(
        &http(),
        &served.url("/api/v1/settings/privacy"),
        &token,
        json!({
            "dht": false, "pex": true, "lsd": false, "interface": null, "blocklist": null,
            "dhtt": true,
        }),
    )
    .await;
    let (status, code, _) = error_of(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "invalid_request");
    assert!(!served.file().exists(), "nothing was written");
    served.stop().await;
}

/// The privacy body with `blocklist` as its source and everything else at the defaults.
fn blocklist_body(blocklist: Value) -> Value {
    json!({ "dht": true, "pex": true, "lsd": true, "interface": null, "blocklist": blocklist })
}

/// Reads `GET /api/v1/settings` until its blocklist state satisfies `ready`, and returns that state.
async fn blocklist_state_until(
    served: &Served,
    client: &reqwest::Client,
    token: &str,
    ready: impl Fn(&Value) -> bool,
) -> Value {
    within(async {
        loop {
            let view = body(get_bearer(client, &served.url("/api/v1/settings"), token).await).await;
            let state = view["privacy"]["blocklist_state"].clone();
            if ready(&state) {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
}

/// A blocklist file inside the allowed folders is loaded after the save; after the file changes, Update
/// now loads it again and answers the view with the new count, and the engine holds the new list.
#[tokio::test(flavor = "multi_thread")]
async fn update_now_reloads() {
    let served = Served::start("settings-blocklist-update", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let list = served.download_dir().join("lists").join("block.p2p");
    fs::create_dir_all(list.parent().expect("a folder")).expect("make the folder");
    fs::write(&list, "one:10.5.0.1-10.5.0.2\n").expect("write the list");

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/privacy"),
        &token,
        blocklist_body(json!(list.to_string_lossy())),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        file_privacy(&served).blocklist.as_deref(),
        Some(list.to_string_lossy().as_ref())
    );
    let state = blocklist_state_until(&served, &client, &token, |state| state["ranges"] == 1).await;
    assert!(state["problem"].is_null(), "{state}");
    assert!(state["updated_unix"].is_u64(), "{state}");
    assert!(
        served
            .server
            .ip_filter()
            .is_blocked("10.5.0.2".parse().expect("an address"))
    );

    fs::write(&list, "one:10.5.0.1-10.5.0.2\n10.6.0.0/16\n# note\n").expect("write the list");
    let response = post_bearer(
        &client,
        &served.url("/api/v1/settings/blocklist/update"),
        &token,
        json!({}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body(response).await;
    assert_eq!(view["privacy"]["blocklist_state"]["ranges"], 2, "{view}");
    assert!(
        served
            .server
            .ip_filter()
            .is_blocked("10.6.7.8".parse().expect("an address"))
    );
    served.stop().await;
}

/// A blocklist file outside the allowed folders is refused, and so is one reached through a link inside
/// them that leads out; nothing is written.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_outside_the_roots_is_refused() {
    let served = Served::start("settings-blocklist-outside", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let outside = served.dir.path().join("elsewhere").join("block.p2p");
    fs::create_dir_all(outside.parent().expect("a folder")).expect("make the folder");
    fs::write(&outside, "10.5.0.1\n").expect("write the list");
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut refused = vec![outside.clone()];
    #[cfg(unix)]
    {
        let inside = served.download_dir().join("link.p2p");
        fs::create_dir_all(served.download_dir()).expect("make the folder");
        std::os::unix::fs::symlink(&outside, &inside).expect("a link that leads out");
        refused.push(inside);
    }
    for path in refused {
        let response = put_bearer(
            &client,
            &served.url("/api/v1/settings/privacy"),
            &token,
            blocklist_body(json!(path.to_string_lossy())),
        )
        .await;
        let (status, code, message) = error_of(response).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{}", path.display());
        assert_eq!(code, "outside_roots");
        assert_eq!(
            message,
            "Choose a file inside the server's allowed folders."
        );
    }
    assert!(!served.file().exists(), "nothing was written");
    assert!(served.server.ip_filter().is_empty());
    served.stop().await;
}

/// A source that is neither an absolute path nor an http or https address, or that carries a login, is
/// refused with the plan's line; nothing is written.
#[tokio::test(flavor = "multi_thread")]
async fn a_source_that_is_neither_path_nor_address_is_refused() {
    let served = Served::start("settings-blocklist-bad", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    for source in [
        "relative/block.p2p",
        "ftp://lists.example/block.p2p",
        "file:///etc/hosts",
        "http://user:secret@lists.example/block.p2p",
        "",
    ] {
        let response = put_bearer(
            &client,
            &served.url("/api/v1/settings/privacy"),
            &token,
            blocklist_body(json!(source)),
        )
        .await;
        let (status, code, message) = error_of(response).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{source}");
        assert_eq!(code, "invalid_setting");
        assert_eq!(message, "Write a file path or an http or https address.");
        assert!(!message.contains("secret"));
    }
    assert!(!served.file().exists(), "nothing was written");
    served.stop().await;
}

/// The privacy body cap is sized to the source the privacy section carries: the most characters the
/// blocklist setting allows is saved even as non-ASCII characters, which take more bytes in a JSON body
/// than the other settings bodies ever need.
#[tokio::test(flavor = "multi_thread")]
async fn a_blocklist_source_at_the_length_limit_is_saved() {
    let served = Served::start("settings-blocklist-long", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let source: String = "http://127.0.0.1/"
        .chars()
        .chain(std::iter::repeat('\u{754c}'))
        .take(4096)
        .collect();
    assert_eq!(source.chars().count(), 4096);
    assert!(source.len() > 8 * 1024, "the body is over the other cap");
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/privacy"),
        &token,
        blocklist_body(json!(source.clone())),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        file_privacy(&served).blocklist.as_deref(),
        Some(source.as_str())
    );
    served.stop().await;
}

/// One character over the source's own limit is the setting's refusal, not the body cap's: a body the
/// checks would accept and one the checks refuse answer the same way whatever the cap is set to.
#[tokio::test(flavor = "multi_thread")]
async fn a_blocklist_source_one_character_over_the_limit_is_400() {
    let served = Served::start("settings-blocklist-over-long", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let source: String = "http://127.0.0.1/"
        .chars()
        .chain(std::iter::repeat('\u{754c}'))
        .take(4097)
        .collect();
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/privacy"),
        &token,
        blocklist_body(json!(source)),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "invalid_setting");
    assert_eq!(message, "Write a file path or an http or https address.");
    assert!(!served.file().exists(), "nothing was written");
    served.stop().await;
}

/// The privacy cap is a cap, not no cap: a body bigger than the largest body the checks could accept
/// is still `413 body_too_large`, and nothing is written.
#[tokio::test(flavor = "multi_thread")]
async fn a_privacy_body_over_its_cap_is_413() {
    let served = Served::start("settings-blocklist-body-cap", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/privacy"),
        &token,
        blocklist_body(json!("x".repeat(70_000))),
    )
    .await;
    let (status, code, _message) = error_of(response).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(code, "body_too_large");
    assert!(!served.file().exists(), "nothing was written");
    served.stop().await;
}

/// A blocklist file outside the allowed folders that the config file names by hand (no save checked it)
/// is still not read: the load checks the roots again, links followed, and says why.
#[tokio::test(flavor = "multi_thread")]
async fn a_hand_edited_file_outside_the_roots_is_not_loaded() {
    let outside = ScratchDir::new("settings-blocklist-hand-outside");
    let list = outside.path().join("block.p2p");
    fs::write(&list, "10.5.0.1\n").expect("write the list");
    let source = list.to_string_lossy().into_owned();
    let served = Served::start("settings-blocklist-hand", move |scratch| Config {
        privacy: PrivacyConfig {
            blocklist: Some(source),
            ..PrivacyConfig::default()
        },
        ..with_alice(scratch)
    })
    .await;
    let client = http();
    let token = bearer(&served).await;
    let state = blocklist_state_until(&served, &client, &token, |state| {
        !state["problem"].is_null()
    })
    .await;
    assert_eq!(
        state["problem"],
        "Can't load the blocklist: the file is outside the server's allowed folders"
    );
    assert!(served.server.ip_filter().is_empty());
    served.stop().await;
}

/// The advanced section as the API takes it: every field, flat.
fn advanced_body(cache_size_mib: u64, recheck_on_completion: bool, preallocate: bool) -> Value {
    json!({
        "cache_size_mib": cache_size_mib,
        "recheck_on_completion": recheck_on_completion,
        "preallocate": preallocate,
    })
}

/// The disk settings `advanced_body(8, true, true)` asks the engine for.
fn advanced_disk() -> fbt::DiskSettings {
    fbt::DiskSettings::new(8 * 1024 * 1024, fbt::AllocationMode::Full, true)
}

/// `PUT /api/v1/settings/advanced` writes the cache size and the section, puts the running engine
/// under them, answers the view, and a restart starts on them.
#[tokio::test(flavor = "multi_thread")]
async fn put_advanced_saves_and_applies() {
    let served = Served::start("settings-advanced-save", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(
        view["advanced"]["cache_size_mib"],
        Config::default().cache_size_mib,
        "{view}"
    );

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/advanced"),
        &token,
        advanced_body(8, true, true),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body(response).await;
    assert_eq!(view["advanced"]["cache_size_mib"], 8, "{view}");
    assert_eq!(view["advanced"]["recheck_on_completion"], true, "{view}");
    assert_eq!(view["advanced"]["preallocate"], true, "{view}");
    assert_eq!(
        served.server.disk_settings(),
        advanced_disk(),
        "the engine runs the saved disk settings"
    );
    assert_eq!(
        served.server.base_settings().disk(),
        advanced_disk(),
        "the stored base carries them"
    );

    let file = Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("a file was written");
    assert_eq!(file.cache_size_mib, 8);
    assert!(file.advanced.recheck_on_completion && file.advanced.preallocate);

    let served = served.restart().await;
    assert_eq!(
        served.server.disk_settings(),
        advanced_disk(),
        "a restart starts on the file's disk settings"
    );
    served.stop().await;
}

/// A cache over the bound is refused in the plan's words, with nothing written or applied.
#[tokio::test(flavor = "multi_thread")]
async fn a_cache_over_the_bound_is_refused() {
    let served = Served::start("settings-advanced-bound", with_alice).await;
    served.save_config(&with_alice(served.dir.path()));
    let client = http();
    let token = bearer(&served).await;
    let before = bytes(&served.file());
    let engine_before = served.server.disk_settings();

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/advanced"),
        &token,
        advanced_body(16385, true, true),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "invalid_setting");
    assert_eq!(message, "The disk cache must be from 0 to 16384 MiB.");
    assert_eq!(bytes(&served.file()), before, "nothing was written");
    assert_eq!(served.server.disk_settings(), engine_before, "or applied");

    served.stop().await;
}

/// A body missing a field, or carrying one the route does not know, is a badly shaped request.
#[tokio::test(flavor = "multi_thread")]
async fn a_partial_advanced_body_is_refused() {
    let served = Served::start("settings-advanced-partial", with_alice).await;
    served.save_config(&with_alice(served.dir.path()));
    let client = http();
    let token = bearer(&served).await;
    let before = bytes(&served.file());

    for body in [
        json!({ "cache_size_mib": 8, "recheck_on_completion": true }),
        json!({ "recheck_on_completion": true, "preallocate": true }),
        json!({
            "cache_size_mib": 8,
            "recheck_on_completion": true,
            "preallocate": true,
            "sparse": false,
        }),
    ] {
        let response = put_bearer(
            &client,
            &served.url("/api/v1/settings/advanced"),
            &token,
            body.clone(),
        )
        .await;
        let (status, code, _) = error_of(response).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(code, "invalid_request", "{body}");
    }
    assert_eq!(bytes(&served.file()), before, "nothing was written");
    assert_eq!(
        served.server.disk_settings(),
        Config::default().settings_before_proxy().disk()
    );

    served.stop().await;
}

/// A connection save after an advanced one leaves the disk settings where the advanced save put them:
/// in the engine, in the stored base, in the file and in the view.
#[tokio::test(flavor = "multi_thread")]
async fn a_later_save_keeps_the_disk_settings() {
    let served = Served::start("settings-advanced-later", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/advanced"),
        &token,
        advanced_body(8, true, true),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    // The start config's own port, so the save rebinds nothing.
    let port = with_alice(served.dir.path()).listen_port;
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/connection"),
        &token,
        connection_body(port, false, false, false, 100, 10, "preferred"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body(response).await;
    assert_eq!(view["advanced"]["cache_size_mib"], 8, "{view}");
    assert_eq!(view["advanced"]["preallocate"], true, "{view}");

    assert_eq!(served.server.disk_settings(), advanced_disk());
    assert_eq!(served.server.base_settings().disk(), advanced_disk());
    let file = Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("a file was written");
    assert_eq!(file.cache_size_mib, 8);
    assert!(file.advanced.preallocate);

    served.stop().await;
}

/// An engine that refuses the Advanced section puts everything back: the answer is
/// `500 advanced_not_applied` with the engine's line, the file holds the bytes it had, and the
/// settings the server reports are the old three values.
#[tokio::test(flavor = "multi_thread")]
async fn an_engine_refusal_puts_the_advanced_settings_back() {
    let served = Served::start("settings-advanced-refused", with_alice).await;
    served.save_config(&with_alice(served.dir.path()));
    let client = http();
    let token = bearer(&served).await;
    let before = bytes(&served.file());
    let old = Config::default();

    // A session that has shut down refuses every change: the one engine refusal a test can cause.
    within(served.server.shut_engine_down()).await;
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/advanced"),
        &token,
        advanced_body(8, true, true),
    )
    .await;
    let (status, code, message) = error_of(response).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{message}");
    assert_eq!(code, "advanced_not_applied");
    assert!(
        message.contains("shut down"),
        "the engine's own line: {message}"
    );
    assert_eq!(bytes(&served.file()), before, "the file went back");

    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(
        view["advanced"]["cache_size_mib"], old.cache_size_mib,
        "{view}"
    );
    assert_eq!(
        view["advanced"]["recheck_on_completion"], old.advanced.recheck_on_completion,
        "{view}"
    );
    assert_eq!(
        view["advanced"]["preallocate"], old.advanced.preallocate,
        "{view}"
    );

    // The last save fails on a session that is already gone; only the stop matters here.
    let Served { dir, server, .. } = served;
    let _ = within(server.shutdown()).await;
    drop(dir);
}

/// `GET /api/v1/settings` carries the Updates section, unanswered: `check` is null, the version is
/// the running one, and nothing is known. A server from before the section answers without it; this
/// one has it.
#[tokio::test(flavor = "multi_thread")]
async fn get_settings_has_the_updates_section_unanswered() {
    let served = Served::start("settings-updates-unanswered", with_alice).await;
    let client = http();
    let token = bearer(&served).await;
    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    let updates = &view["updates"];
    assert!(updates.is_object(), "the section is there: {view}");
    assert!(
        updates["check"].is_null(),
        "never answered is null, not off: {updates}"
    );
    assert_eq!(
        updates["version"],
        fbtt_core::update::running_version(),
        "the version is the running one"
    );
    assert!(
        updates["available"].is_null(),
        "nothing is known: {updates}"
    );
    served.stop().await;
}

/// A PUT saves the switch and answers with the view: 200, `updates.check` in the answer, in a
/// following GET, and in the file - both ways round.
#[tokio::test(flavor = "multi_thread")]
async fn put_updates_saves_and_answers_with_the_view() {
    let served = Served::start("settings-updates-save", with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/updates"),
        &token,
        json!({ "check": true }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body(response).await;
    assert_eq!(
        view["updates"]["check"],
        json!(true),
        "the answer carries the saved switch: {view}"
    );
    assert_eq!(
        view["updates"]["version"],
        fbtt_core::update::running_version(),
        "{view}"
    );

    let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
    assert_eq!(
        view["updates"]["check"],
        json!(true),
        "a following GET says so: {view}"
    );

    let file = Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("a file was written");
    assert_eq!(file.check_updates, Some(true), "the file holds the switch");

    // And off again: the same route, the same answers.
    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/updates"),
        &token,
        json!({ "check": false }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body(response).await;
    assert_eq!(view["updates"]["check"], json!(false), "{view}");

    let file = Config::load_for_edit(&served.file())
        .expect("the config reads back")
        .expect("a file was written");
    assert_eq!(file.check_updates, Some(false), "the file holds the switch");

    served.stop().await;
}

/// A body missing `check`, carrying a non-boolean one, or carrying an extra key is a badly shaped
/// request: the status the Advanced route gives a bad body, and the file unchanged.
#[tokio::test(flavor = "multi_thread")]
async fn put_updates_refuses_a_bad_body() {
    let served = Served::start("settings-updates-bad-body", with_alice).await;
    served.save_config(&with_alice(served.dir.path()));
    let client = http();
    let token = bearer(&served).await;
    let before = bytes(&served.file());

    for body in [
        json!({}),
        json!({ "check": "yes" }),
        json!({ "check": true, "x": 1 }),
    ] {
        let response = put_bearer(
            &client,
            &served.url("/api/v1/settings/updates"),
            &token,
            body.clone(),
        )
        .await;
        let (status, code, _) = error_of(response).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(code, "invalid_request", "{body}");
    }
    assert_eq!(bytes(&served.file()), before, "nothing was written");

    served.stop().await;
}

/// The route needs a login: without the bearer the answer is 401 and nothing is written.
#[tokio::test(flavor = "multi_thread")]
async fn put_updates_needs_a_login() {
    let served = Served::start("settings-updates-login", with_alice).await;
    served.save_config(&with_alice(served.dir.path()));
    let client = http();
    let before = bytes(&served.file());

    let response = within(
        client
            .put(served.url("/api/v1/settings/updates"))
            .json(&json!({ "check": true }))
            .send(),
    )
    .await
    .expect("the server answered");
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "the route needs a login"
    );
    assert_eq!(bytes(&served.file()), before, "nothing was written");

    served.stop().await;
}

/// A found update shows in the view and goes when the switch goes off: the stand-in GitHub answers
/// a newer release, and the server's options point its checker at it - the way the blocklist tests
/// reach a loopback server, with both test fields set.
#[tokio::test(flavor = "multi_thread")]
async fn a_found_update_shows_in_the_view_and_goes_when_switched_off() {
    let server = UpdatesServer::start(newer_release());
    let options = EngineOptions::new(false)
        .with_blocklist_from(server.addr)
        .with_updates_at(server.addr);
    let served =
        Served::start_with_options("settings-updates-found", options, loopback, with_alice).await;
    let client = http();
    let token = bearer(&served).await;

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/updates"),
        &token,
        json!({ "check": true }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body(response).await;
    assert_eq!(view["updates"]["check"], json!(true), "{view}");

    // The check runs on the server's own task: the answer arrives with a later read.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let available = loop {
        let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
        if view["updates"]["available"].is_object() {
            break view["updates"]["available"].clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the found update never showed: {view}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(
        available["version"],
        json!("9.0.0"),
        "the newer release is the parsed one: {available}"
    );
    assert_eq!(
        available["url"],
        json!(format!("{}tag/v9.0.0", fbtt_core::update::RELEASES_PREFIX)),
        "the link is the release page: {available}"
    );
    assert!(
        server.accepted() >= 1,
        "the checker asked the stand-in GitHub: {}",
        server.accepted()
    );

    let response = put_bearer(
        &client,
        &served.url("/api/v1/settings/updates"),
        &token,
        json!({ "check": false }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let view = body(response).await;
    assert_eq!(view["updates"]["check"], json!(false), "{view}");
    assert!(
        view["updates"]["available"].is_null(),
        "the answer to switching off carries no update: {view}"
    );

    // Switching off stops the schedule and forgets a known update; a read confirms it.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
        if view["updates"]["available"].is_null() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the known update never went: {view}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    served.stop().await;
}

/// A rebind hands the checker the new network: the interface comes back carrying an address the
/// machine does not have, the watcher rebinds, and the check that follows fails at the bind instead
/// of going on with the old network. Before the fix the checker kept the old binding, and the
/// check after the rebind would have reached the server.
#[tokio::test(flavor = "multi_thread")]
async fn a_rebind_hands_the_checker_the_new_network() {
    // A loaded machine can take the whole interval to get from the server's start to the rebind,
    // and then the scheduled check may have run on the old network and the last assertion would
    // fail for the wrong reason. One attempt says so instead of failing (see [`rebind_scenario`]),
    // and the test tries again on a longer interval, where the same stretch of the machine is
    // slack enough. Each attempt runs on a server of its own, so two attempts never share state.
    let attempts = [
        (Duration::from_secs(5), "settings-updates-rebind-5s"),
        (Duration::from_secs(15), "settings-updates-rebind-15s"),
        (Duration::from_secs(45), "settings-updates-rebind-45s"),
    ];
    let intervals = attempts.map(|(interval, _)| interval);
    for (interval, tag) in attempts {
        match rebind_scenario(interval, tag).await {
            Outcome::Conclusive => return,
            Outcome::TooSlow => {}
        }
    }
    panic!("the machine was too slow for all three intervals: {intervals:?}");
}

/// Whether one attempt at the rebind scenario proved the point: the machine got from the start to
/// the rebind inside the interval's slack, so the check scheduled after the rebind ran on the new
/// network and the count says it never reached the server.
enum Outcome {
    Conclusive,
    /// The machine took the whole slack to get to the rebind: the scheduled check may already have
    /// run on the old network, so the scenario proves nothing and the caller can try a longer
    /// interval.
    TooSlow,
}

/// The rebind scenario on its own: a server on `interval` with a library in a scratch directory
/// named after `tag`, the interface comes back carrying an address the machine does not have, and
/// the check that follows must fail at the bind instead of reaching the server. The slack is three
/// fifths of the interval, as the three seconds of the five-second interval this replaced were:
/// inside it the rebind lands before the scheduled check and the run is conclusive; past it, the
/// run shuts down cleanly and answers [`Outcome::TooSlow`] instead of failing, because the
/// scheduled check may already have run on the old network.
async fn rebind_scenario(interval: Duration, tag: &str) -> Outcome {
    let server = UpdatesServer::start(newer_release());
    let fake = FakeInterfaces::new(vec![interface(IFACE, &["127.0.0.1"])]);
    let options = EngineOptions::new(false)
        .with_interfaces(
            std::sync::Arc::clone(&fake) as std::sync::Arc<dyn Interfaces>,
            WATCH,
        )
        .with_blocklist_from(server.addr)
        .with_updates_at(server.addr)
        .with_update_interval(interval);
    // The first check runs at start and anchors the schedule, so the slack below is measured
    // from before the start, not after it.
    let started = tokio::time::Instant::now();
    let slack = interval / 5 * 3;
    let served = Served::start_with_options(tag, options, loopback, |scratch| Config {
        privacy: PrivacyConfig {
            interface: Some(IFACE.to_string()),
            ..PrivacyConfig::default()
        },
        check_updates: Some(true),
        ..with_alice(scratch)
    })
    .await;
    let client = http();
    let token = bearer(&served).await;

    // The file says on, so the first check runs at once and reaches the server. The wait is the
    // file's generous deadline: a loaded machine can take its time to answer, and a retry must
    // not fail on a slow first answer.
    let deadline = tokio::time::Instant::now() + DEADLINE;
    let available = loop {
        let view = body(get_bearer(&client, &served.url("/api/v1/settings"), &token).await).await;
        if view["updates"]["available"].is_object() {
            break view["updates"]["available"].clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the first check never found the release: {view}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(
        available["version"],
        json!("9.0.0"),
        "the first check found it: {available}"
    );
    // The first check's own start anchored the schedule, and it started before this point: if
    // the machine took the whole slack to get here, the second check is due already and may
    // have run on the old network, so the count below would not be a real one. Under the slack
    // no second check can be due yet, so the assertion below is one. Say too slow when it is
    // not.
    if started.elapsed() >= slack {
        served.stop().await;
        return Outcome::TooSlow;
    }
    assert_eq!(
        server.accepted(),
        1,
        "the first check reached the stand-in GitHub"
    );

    // The interface comes back carrying an address the machine does not have: the watcher reads
    // the changed list and rebinds, and the checker gets the new network. The check that follows
    // runs on the schedule - no save to hand it the network a second time - and fails at the bind
    // instead of reaching the server. With the old binding it would have reached it.
    fake.set(vec![interface(IFACE, &["192.0.2.7"])]);
    // The rebind lands within a watcher tick of this point. If the machine took the whole slack
    // of the interval to get here, the scheduled check may have run before the rebind and the
    // assertion below would fail for the wrong reason: shut down cleanly and say too slow, so
    // the caller can try a longer interval instead of the test failing on a loaded machine.
    if started.elapsed() >= slack {
        served.stop().await;
        return Outcome::TooSlow;
    }
    // The wait covers the scheduled check: the schedule is anchored at the first check's own
    // start, which is at or after `started`, so the scheduled check is due before `now +
    // interval`; the three seconds after that give it time to fail at the bind and leave the
    // count where it is.
    let deadline = tokio::time::Instant::now() + interval + Duration::from_secs(3);
    while server.accepted() < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        server.accepted(),
        1,
        "the check that follows a rebind to an address the machine does not have never reached \
         the server"
    );

    served.stop().await;
    Outcome::Conclusive
}
