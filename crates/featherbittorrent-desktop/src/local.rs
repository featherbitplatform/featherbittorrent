//! This computer: the engine the desktop app runs for its own window.
//!
//! It is a `featherbittorrent serve` on the app's own library ([`DesktopPaths::library`]) with one
//! difference that matters: unless the person turned on Serve the web UI, it listens on `127.0.0.1` only,
//! on a port the OS picks, and the one credential it accepts is a secret made at this launch
//! ([`launch_secret`]). The secret never leaves process memory except as the answer to the page's
//! `connect` command, so a program elsewhere on the machine that finds the port has nothing to present.
//!
//! The library lock is taken first, before the config is read or written, exactly as `serve` does it: a
//! second app (or a `serve` pointed at the same directories) is refused before it changes anything.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fbtt_core::config::ConfigError;
use fbtt_core::fs_list::{browse_roots, inside_roots, machine_roots};
use fbtt_core::{Config, ConfigLoad, EngineOptions, LibraryLock, LockError, Paths, ServerConfig};
use fbtt_desktop_core::{DesktopPaths, launch_secret};
use fbtt_server::{
    DesktopAccess, DesktopRoots, KeychainCallError, KeychainWorker, Server, ServerError,
};

/// What the app says, and the whole of what it says, when its library is already held by another run.
pub const ALREADY_RUNNING: &str = "featherbittorrent is already running.";

/// The exit code for [`ALREADY_RUNNING`]: the terminal client's, so a script tells "in use" apart from a
/// failure the same way for both programs.
pub const EXIT_ALREADY_RUNNING: i32 = 3;

/// The origin the app's webview sends with every request, which This computer adds to its CORS list.
///
/// Tauri serves the page from `tauri://localhost` on macOS and Linux, and from `http://tauri.localhost`
/// on Windows, where WebView2 cannot register a scheme of its own.
pub fn desktop_origin() -> &'static str {
    if cfg!(windows) {
        "http://tauri.localhost"
    } else {
        "tauri://localhost"
    }
}

/// The line shown when there is no home directory to put the app's files in.
///
/// [`ConfigError::NoHome`]'s own text names the terminal client's variables, which this app does not
/// read, so this names the two it does.
pub fn paths_problem(problem: &ConfigError) -> String {
    match problem {
        ConfigError::NoHome => {
            "featherbittorrent cannot find a home directory to keep its files in. \
             Set FBTT_DESKTOP_CONFIG_DIR and FBTT_DESKTOP_DATA_DIR to the folders it should use."
                .to_string()
        }
        other => other.to_string(),
    }
}

/// Why Serve the web UI did not start: the library's config has logins off, or no user to sign in as.
pub const LOGINS_OFF: &str = "Serve the web UI did not start: logins are off in the library's config.yaml, \
     or it has no user. Turn it on again with a user name and a password.";

/// Whether `config` has logins on and at least one user to sign in as: what serving to other machines
/// needs.
pub fn logins_on(config: &Config) -> bool {
    config
        .server
        .as_ref()
        .is_some_and(|server| server.auth_on() && !server.auth.users.is_empty())
}

/// This computer while it runs: the server, and the secret the page presents to it.
pub struct ThisComputer {
    server: Server,
    secret: String,
    /// Whether this engine was started serving other machines (Serve the web UI), not the window alone.
    exposed: bool,
}

impl std::fmt::Debug for ThisComputer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the secret: a `Debug` printing ends up beside a panic message.
        f.debug_struct("ThisComputer")
            .field("addr", &self.server.local_addr())
            .finish_non_exhaustive()
    }
}

/// Starts This computer on the app's library: the lock, the config (written with this library's defaults
/// when there is none), then the server with a fresh launch secret and the webview's origin. `serve` is
/// the Serve the web UI switch: on, the library's `server:` section applies as it does for `serve`; off,
/// the engine is the window's alone.
///
/// The engine's settings are made from the config by `settings`: [`Config::settings_before_proxy`] for real,
/// and a test keeps the engine on loopback with no DHT and no multicast while everything else runs as it
/// does for real. The config `settings` is handed carries the proxy password the engine logs in with,
/// wherever it is kept. The app's own start goes through [`crate::serving::Serving::start_this_computer`].
///
/// The proxy password lives in `proxy_password`, the system keychain, when the system has one: a password
/// `config.yaml` still holds (written by hand, or by a run on a system with no keychain) is moved there
/// before the engine starts ([`move_password_to_keychain`]).
///
/// The error is the line to show. A library another run holds is exactly [`ALREADY_RUNNING`].
pub(crate) async fn start_with(
    paths: &DesktopPaths,
    serve: bool,
    proxy_password: Arc<KeychainWorker>,
    settings: impl FnOnce(&Config) -> fbt::Settings,
) -> Result<ThisComputer, String> {
    start_with_options(
        paths,
        serve,
        proxy_password,
        settings,
        EngineOptions::default(),
    )
    .await
}

/// [`start_with`] with the engine's run options: a test starts with `offline` on, so every save it makes
/// keeps the engine on loopback with discovery and port forwarding off, as `serve --offline` does.
pub(crate) async fn start_with_options(
    paths: &DesktopPaths,
    serve: bool,
    proxy_password: Arc<KeychainWorker>,
    settings: impl FnOnce(&Config) -> fbt::Settings,
    options: EngineOptions,
) -> Result<ThisComputer, String> {
    let library = paths.library();
    let lock = match LibraryLock::acquire(&library.lock_file()) {
        Ok(lock) => lock,
        Err(LockError::Held) => return Err(ALREADY_RUNNING.to_string()),
        Err(LockError::Io(problem)) => {
            return Err(format!(
                "Could not lock the library ({}): {problem}",
                library.data_dir.display()
            ));
        }
    };
    let config = library_config(&library)?;
    // The keychain and the file are asked off the runtime's threads, and the keychain through its one
    // worker under its deadline: a Secret Service that hangs must not leave the window with nothing in it,
    // and a call that lands late still lands in order.
    let store = Arc::clone(&proxy_password);
    let paths_for = library.clone();
    let (config, engine, roots) = tokio::task::spawn_blocking(move || {
        let mut config = config;
        move_password_to_keychain(&mut config, &paths_for, &store);
        let config = with_allowed_roots(config, &paths_for);
        let roots = run_roots(&config, serve);
        // The engine logs in with the keychain's password; `config` keeps saying what the file holds,
        // which is what the server reports from and writes back. A keychain that does not answer in time
        // is no password at hand: the engine then starts on the proxy with no login, never direct.
        let mut engine = config.clone();
        if let Some(proxy) = engine.proxy.as_mut()
            && proxy.password.as_deref().is_none_or(str::is_empty)
            && store.available()
        {
            proxy.password = match store.get_blocking() {
                Ok(password) => password,
                Err(problem) => {
                    eprintln!("{}", problem.message());
                    None
                }
            };
        }
        (config, engine, roots)
    })
    .await
    .map_err(|problem| format!("This computer could not start: {problem}"))?;
    let secret = launch_secret();
    let access = DesktopAccess {
        launch_secret: secret.clone(),
        origins: vec![desktop_origin().to_string()],
        expose: serve,
        roots: Some(roots),
        proxy_password: Some(proxy_password),
    };
    let download_dir = config.download_dir.clone();
    let config_file = library.config_file();
    let server = Server::start_desktop_with_options(
        settings(&engine),
        config,
        &library,
        lock,
        access,
        options,
    )
    .await
    .map_err(|problem| match problem {
        ServerError::RootAt { path, .. } if download_dir.starts_with(&path) => {
            download_folder_problem(&download_dir, &config_file)
        }
        other => format!("This computer could not start: {other}"),
    })?;
    Ok(ThisComputer {
        server,
        secret,
        exposed: serve,
    })
}

/// The config This computer starts on: the library's file as read, this library's defaults written out
/// when there is none yet, and the defaults (with the file left where it is) when it cannot be read. A
/// problem worth knowing about that does not stop the start goes to stderr.
///
/// The file is read as the desktop app keeps it ([`Config::load_keychained`]): the proxy password belongs in
/// the keychain, so a proxy login without one is the password kept there, even on a run whose keychain is
/// out of reach (the engine then starts on the proxy with no login rather than not at all).
fn library_config(paths: &Paths) -> Result<Config, String> {
    match Config::load_keychained(paths) {
        Ok(ConfigLoad::Loaded(config)) => Ok(config.resolve(paths)),
        Ok(ConfigLoad::Missing) => {
            let config = Config::default_for(paths).resolve(paths);
            if let Err(problem) = config.save(&paths.config_file()) {
                eprintln!("{problem}");
            }
            Ok(config)
        }
        Ok(ConfigLoad::PlayerProblem { config, problem })
        | Ok(ConfigLoad::Bad { config, problem }) => {
            eprintln!("{problem}");
            Ok(config)
        }
        Err(problem) => Err(problem.to_string()),
    }
}

/// Moves a proxy password `config.yaml` holds into `store`, when the system has a keychain: the keychain
/// first, then the file without it, in one save. The config This computer starts on (`config`, as read)
/// stops holding the password only once the file does.
///
/// A keychain that will not take it leaves the file as it is, and the engine starts on the file's
/// password; a file that will not save after the keychain took it is left too, and the engine starts on
/// the keychain's (the same password), and the next start tries again. Either is one line on stderr,
/// which never carries the password.
///
/// A keychain that does not answer within its deadline counts as one that would not take it: the file is
/// kept as it is.
fn move_password_to_keychain(config: &mut Config, paths: &Paths, store: &KeychainWorker) {
    let Some(password) = config
        .proxy
        .as_ref()
        .and_then(|proxy| proxy.password.clone())
        .filter(|password| !password.is_empty())
    else {
        return;
    };
    if !store.available() {
        return;
    }
    match store.set_blocking(&password) {
        Ok(()) => {}
        Err(KeychainCallError::TimedOut) => {
            eprintln!("{}", KeychainCallError::TimedOut.message());
            return;
        }
        Err(problem) => {
            eprintln!(
                "The proxy password stays in config.yaml: {}",
                problem.message()
            );
            return;
        }
    }
    let file = paths.config_file();
    let saved = match Config::load_for_edit_keychained(&file) {
        Ok(Some(mut on_disk)) => {
            if let Some(proxy) = on_disk.proxy.as_mut() {
                proxy.password = None;
            }
            on_disk.save(&file).map_err(|problem| problem.to_string())
        }
        Ok(None) => Ok(()),
        Err(problem) => Err(problem.to_string()),
    };
    match saved {
        Ok(()) => {
            if let Some(proxy) = config.proxy.as_mut() {
                proxy.password = None;
            }
        }
        Err(problem) => eprintln!(
            "The proxy password is in the keychain, but config.yaml still holds it: {problem}"
        ),
    }
}

const DOWNLOAD_FOLDER_PROBLEM_PREFIX: &str = "The download folder ";

/// Whether a start error is the desktop's unusable-default-download-folder refusal.
pub(crate) fn is_download_folder_problem(problem: &str) -> bool {
    problem.starts_with(DOWNLOAD_FOLDER_PROBLEM_PREFIX)
}

/// The line shown when the default download folder cannot be prepared. Both paths are display-safe;
/// the config path is the full path, not just `config.yaml`'s name.
fn download_folder_problem(download_dir: &Path, config_file: &Path) -> String {
    format!(
        "{DOWNLOAD_FOLDER_PROBLEM_PREFIX}{} cannot be used. Connect the drive and start the app again, or change download_dir in {} to a usable folder.",
        fbt::display_safe(&download_dir.to_string_lossy(), fbt::MAX_DISPLAY_CHARS),
        fbt::display_safe(&config_file.to_string_lossy(), fbt::MAX_DISPLAY_CHARS),
    )
}

/// The config this desktop engine starts on: a missing `server:` section is added in memory, then the
/// config is resolved. Runtime-only folders are returned separately by [`run_roots`], so this config can
/// always be written back without serializing them.
fn with_allowed_roots(mut config: Config, paths: &Paths) -> Config {
    if config.server.is_none() {
        config.server = Some(ServerConfig::default());
    }
    config.resolve(paths)
}

/// The folders this run may name, kept outside `Config` and handed to the server separately.
///
/// A window-only engine requires the download folder and makes home and the file system's own roots
/// optional. A serving engine requires the config's roots and the download folder, while unfinished and
/// watch folders are optional. A serving engine's download folder is also checked on its own, because a
/// configured root that is there says nothing about a drive mounted below it, and an engine started
/// without its download folder loses the library's progress; the check adds no row to the picker.
/// Required roots come first in the picker, then optional roots. Containment
/// is resolved with [`inside_roots`] over [`browse_roots`], so a link leading out of a root is included
/// rather than hidden by a lexical prefix. This function touches the disk and runs on the blocking pool.
fn run_roots(config: &Config, serve: bool) -> DesktopRoots {
    if !serve {
        let download_dir = config.download_dir.clone();
        let optional = machine_roots(&download_dir)
            .into_iter()
            .filter(|root| root != &download_dir)
            .collect();
        return DesktopRoots {
            check: Vec::new(),
            required: vec![download_dir],
            optional,
        };
    }

    let configured = config
        .server
        .as_ref()
        .map(|server| server.allowed_roots.clone())
        .unwrap_or_default();
    let mut required = if configured.is_empty() {
        vec![config.download_dir.clone()]
    } else {
        configured
    };
    if !folder_contained(&required, &config.download_dir) {
        required.push(config.download_dir.clone());
    }

    let mut optional = Vec::new();
    for folder in [
        config.downloads.unfinished_dir.clone(),
        config.downloads.watch_dir.clone(),
    ]
    .into_iter()
    .flatten()
    {
        let mut roots = required.clone();
        roots.extend(optional.iter().cloned());
        if !folder_contained(&roots, &folder) {
            optional.push(folder);
        }
    }
    DesktopRoots {
        check: vec![config.download_dir.clone()],
        required,
        optional,
    }
}

/// Whether `folder` is already covered by `roots`, using resolved containment for existing roots. A
/// missing root is about to be created, so its future children are contained lexically instead.
fn folder_contained(roots: &[PathBuf], folder: &Path) -> bool {
    let browse = browse_roots(roots);
    roots
        .iter()
        .any(|root| root == folder || (!root.exists() && folder.starts_with(root)))
        || inside_roots(&browse, folder)
}

impl ThisComputer {
    /// Where the page reaches this engine, and the token it presents: `http://127.0.0.1:<port>` (no
    /// trailing slash) and the launch secret.
    ///
    /// An engine that serves other machines may listen on every address; the page still dials loopback,
    /// because an unspecified address is not one a client can connect to.
    pub fn endpoint(&self) -> (String, String) {
        let addr = self.server.local_addr();
        let ip = match addr.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            ip => ip,
        };
        let base = format!("http://{}", SocketAddr::new(ip, addr.port()));
        (base, self.secret.clone())
    }

    /// The address the engine listens on, as it was bound: an unspecified address when it serves every
    /// interface. [`crate::serving`] turns that into the address other machines type.
    pub fn local_addr(&self) -> SocketAddr {
        self.server.local_addr()
    }

    /// Whether this engine serves other machines: started with Serve the web UI on.
    pub fn exposed(&self) -> bool {
        self.exposed
    }

    /// The network settings the engine runs under right now. Only a test reads this.
    #[cfg(test)]
    pub(crate) fn network_settings(&self) -> fbt::NetworkSettings {
        self.server.network_settings()
    }

    /// Stops the engine: the API closes, the last save runs, the library is released. A save that did not
    /// complete is said on stderr; there is nobody left to show it to.
    pub async fn stop(self) {
        if let Err(problem) = self.server.shutdown().await {
            eprintln!("The last save did not complete: {problem}");
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use fbtt_core::scratch::ScratchDir;
    use fbtt_core::{Config, EngineOptions, ProxySetting, ProxyType, ServerConfig};
    use fbtt_desktop_core::DesktopPaths;
    use fbtt_server::{KeychainWorker, ProxyPasswordStore};
    use reqwest::StatusCode;

    use super::{ALREADY_RUNNING, ThisComputer, paths_problem, start_with_options};
    use crate::keychain::{Keychain, MemoryKeychain, PROXY_ACCOUNT, ProxyKeychain};

    /// How long a test waits for anything from the engine.
    const DEADLINE: Duration = Duration::from_secs(60);

    /// The engine settings every test runs on: nothing leaves loopback, and nothing asks a router.
    pub(crate) fn offline(config: &Config) -> fbt::Settings {
        // Before the proxy, as the app hands them: a proxy removed at runtime goes back to these.
        let mut settings = config.settings_before_proxy();
        settings.listen_addrs = vec!["127.0.0.1:0".parse().expect("a loopback listen address")];
        settings.dht_enabled = false;
        settings.enable_lsd = false;
        settings.enable_upnp = false;
        settings.enable_natpmp = false;
        settings
    }

    /// Desktop paths in `dir`, with a config already written that downloads into `dir` too, so no test
    /// reaches for the host's Downloads folder.
    pub(crate) fn scratch_paths(dir: &ScratchDir) -> DesktopPaths {
        let paths = DesktopPaths {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
        };
        let library = paths.library();
        let config = Config {
            download_dir: dir.path().join("downloads"),
            ..Config::default()
        };
        config
            .save(&library.config_file())
            .expect("write the test config");
        paths
    }

    /// This computer on `paths`, kept off the network.
    pub(crate) async fn start_offline(paths: &DesktopPaths) -> Result<ThisComputer, String> {
        start_keychained(
            paths,
            Arc::new(ProxyKeychain::new(Arc::new(MemoryKeychain::new()))),
        )
        .await
    }

    /// This computer on `paths`, kept off the network, with its proxy password in `store`.
    async fn start_keychained(
        paths: &DesktopPaths,
        store: Arc<dyn ProxyPasswordStore>,
    ) -> Result<ThisComputer, String> {
        tokio::time::timeout(
            DEADLINE,
            start_with_options(
                paths,
                false,
                KeychainWorker::new(store),
                offline,
                EngineOptions::new(true),
            ),
        )
        .await
        .expect("This computer started within the deadline")
    }

    /// This computer with Serve the web UI on, kept on a loopback port chosen by the OS.
    async fn start_exposed_offline(paths: &DesktopPaths) -> Result<ThisComputer, String> {
        tokio::time::timeout(
            DEADLINE,
            start_with_options(
                paths,
                true,
                memory_store(),
                offline,
                EngineOptions::new(true),
            ),
        )
        .await
        .expect("This computer started within the deadline")
    }

    /// A proxy password store over an empty keychain in memory.
    pub(crate) fn memory_store() -> Arc<KeychainWorker> {
        KeychainWorker::new(Arc::new(ProxyKeychain::new(
            Arc::new(MemoryKeychain::new()),
        )))
    }

    /// The proxy password the tests below store. A test value, not anybody's credential.
    const PROXY_PASSWORD: &str = "proxy-pass-hunter2";

    /// A port nothing listens on: the proxy the tests below name, which the engine never reaches.
    fn closed_port() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
        let port = listener.local_addr().expect("its address").port();
        drop(listener);
        port
    }

    /// Writes a `kind` proxy at `127.0.0.1:<closed port>` into the scratch library's config, logged in to
    /// as `bob` with `password` when there is one, keeping the download folder the scratch config named.
    fn write_proxy(paths: &DesktopPaths, kind: ProxyType, password: Option<&str>) {
        let file = paths.library().config_file();
        let mut config = Config::load_for_edit_keychained(&file)
            .expect("the scratch config reads")
            .expect("it is there");
        config.proxy = Some(ProxySetting {
            kind,
            host: "127.0.0.1".to_string(),
            port: closed_port(),
            username: password.map(|_| "bob".to_string()),
            password: password.map(str::to_string),
        });
        config.save(&file).expect("write the proxy");
    }

    fn file_text(paths: &DesktopPaths) -> String {
        std::fs::read_to_string(paths.library().config_file()).expect("the config file")
    }

    /// A password `config.yaml` holds moves into the keychain at the start, and out of the file in the
    /// same start; the engine logs in with it.
    #[tokio::test(flavor = "multi_thread")]
    async fn desktop_start_moves_a_file_password_into_the_keychain() {
        let dir = ScratchDir::new("desktop-local-move-password");
        let paths = scratch_paths(&dir);
        write_proxy(&paths, ProxyType::Socks5, Some(PROXY_PASSWORD));
        let keychain = Arc::new(MemoryKeychain::new());
        let store: Arc<dyn ProxyPasswordStore> = Arc::new(ProxyKeychain::new(keychain.clone()));

        let this = start_keychained(&paths, store)
            .await
            .expect("This computer starts");
        assert_eq!(
            keychain.get(PROXY_ACCOUNT).as_deref(),
            Some(PROXY_PASSWORD),
            "the keychain has it"
        );
        let written = file_text(&paths);
        assert!(!written.contains(PROXY_PASSWORD), "{written}");
        assert!(!written.contains("password:"), "{written}");
        assert!(written.contains("username: bob"), "{written}");
        assert_eq!(
            this.network_settings().proxy.password.as_deref(),
            Some(PROXY_PASSWORD)
        );
        this.stop().await;
    }

    /// The engine logs in with the keychain's password when the file holds none: the config the settings
    /// are made from carries it, and so does the engine.
    #[tokio::test(flavor = "multi_thread")]
    async fn desktop_start_uses_the_keychain_password() {
        let dir = ScratchDir::new("desktop-local-keychain-password");
        let paths = scratch_paths(&dir);
        write_proxy(&paths, ProxyType::Socks5, Some(PROXY_PASSWORD));
        let file = paths.library().config_file();
        let mut config = Config::load_for_edit(&file).expect("reads").expect("there");
        if let Some(proxy) = config.proxy.as_mut() {
            proxy.password = None;
        }
        config.save(&file).expect("the file without the password");
        let keychain = Arc::new(MemoryKeychain::new());
        keychain
            .set(PROXY_ACCOUNT, PROXY_PASSWORD)
            .expect("the keychain holds it");
        let store: Arc<dyn ProxyPasswordStore> = Arc::new(ProxyKeychain::new(keychain));

        let seen: Arc<Mutex<Option<String>>> = Arc::default();
        let seeing = Arc::clone(&seen);
        let this = tokio::time::timeout(
            DEADLINE,
            start_with_options(
                &paths,
                false,
                KeychainWorker::new(store),
                move |config: &Config| {
                    *seeing.lock().expect("the lock") = config
                        .proxy
                        .as_ref()
                        .and_then(|proxy| proxy.password.clone());
                    offline(config)
                },
                EngineOptions::new(true),
            ),
        )
        .await
        .expect("within the deadline")
        .expect("This computer starts");
        assert_eq!(
            seen.lock().expect("the lock").as_deref(),
            Some(PROXY_PASSWORD),
            "the settings are made from the keychain's password"
        );
        assert_eq!(
            this.network_settings().proxy.password.as_deref(),
            Some(PROXY_PASSWORD)
        );
        assert!(!file_text(&paths).contains(PROXY_PASSWORD));
        this.stop().await;
    }

    /// A keychain that will not take the password leaves the file as it is, and the engine starts on the
    /// file's password.
    #[tokio::test(flavor = "multi_thread")]
    async fn desktop_start_keeps_the_file_password_when_the_keychain_refuses() {
        let dir = ScratchDir::new("desktop-local-keychain-refuses");
        let paths = scratch_paths(&dir);
        write_proxy(&paths, ProxyType::Socks5, Some(PROXY_PASSWORD));
        let before = file_text(&paths);
        let keychain = Arc::new(MemoryKeychain::new());
        keychain.fail_writes(true);
        let store: Arc<dyn ProxyPasswordStore> = Arc::new(ProxyKeychain::new(keychain.clone()));

        let this = start_keychained(&paths, store)
            .await
            .expect("This computer starts");
        assert_eq!(file_text(&paths), before, "the file is as it was");
        assert_eq!(keychain.get(PROXY_ACCOUNT), None);
        assert_eq!(
            this.network_settings().proxy.password.as_deref(),
            Some(PROXY_PASSWORD)
        );
        this.stop().await;
    }

    /// A file that will not save after the keychain took the password is left as it is (the next start
    /// tries again), and the engine starts on the keychain's password.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn desktop_start_keeps_the_keychain_password_when_the_file_will_not_save() {
        use std::os::unix::fs::PermissionsExt;

        let dir = ScratchDir::new("desktop-local-file-refuses");
        let paths = scratch_paths(&dir);
        write_proxy(&paths, ProxyType::Socks5, Some(PROXY_PASSWORD));
        let before = file_text(&paths);
        let folder = paths.library().config_dir.clone();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500))
            .expect("make the config folder read-only");
        let keychain = Arc::new(MemoryKeychain::new());
        let store: Arc<dyn ProxyPasswordStore> = Arc::new(ProxyKeychain::new(keychain.clone()));

        let started = start_keychained(&paths, store).await;
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))
            .expect("make it writable again");
        let this = started.expect("This computer starts");
        assert_eq!(file_text(&paths), before, "the file is left");
        assert_eq!(keychain.get(PROXY_ACCOUNT).as_deref(), Some(PROXY_PASSWORD));
        assert_eq!(
            this.network_settings().proxy.password.as_deref(),
            Some(PROXY_PASSWORD)
        );
        this.stop().await;
    }

    /// On a system with no keychain the password stays in `config.yaml`, and the engine logs in with it.
    #[tokio::test(flavor = "multi_thread")]
    async fn desktop_start_without_keychain_keeps_the_file_password() {
        let dir = ScratchDir::new("desktop-local-no-keychain");
        let paths = scratch_paths(&dir);
        write_proxy(&paths, ProxyType::Socks5, Some(PROXY_PASSWORD));
        let before = file_text(&paths);
        let store: Arc<dyn ProxyPasswordStore> =
            Arc::new(ProxyKeychain::new(Arc::new(MemoryKeychain::unavailable())));

        let this = start_keychained(&paths, store)
            .await
            .expect("This computer starts");
        assert_eq!(file_text(&paths), before, "the file keeps it");
        assert_eq!(
            this.network_settings().proxy.password.as_deref(),
            Some(PROXY_PASSWORD)
        );
        this.stop().await;
    }

    /// A keychain out of reach for this run (a Secret Service that missed its deadline), after the
    /// password left the file: This computer still starts, on the proxy with no login, and says no
    /// password is saved. Never direct, and never a start refused over a login it cannot fix.
    #[tokio::test(flavor = "multi_thread")]
    async fn desktop_start_without_keychain_and_password_stays_on_the_proxy() {
        let dir = ScratchDir::new("desktop-local-keychain-out-of-reach");
        let paths = scratch_paths(&dir);
        write_proxy(&paths, ProxyType::Socks5, Some(PROXY_PASSWORD));
        let file = paths.library().config_file();
        let mut config = Config::load_for_edit(&file).expect("reads").expect("there");
        if let Some(proxy) = config.proxy.as_mut() {
            proxy.password = None;
        }
        config
            .save(&file)
            .expect("the file as the keychain left it");
        let store: Arc<dyn ProxyPasswordStore> =
            Arc::new(ProxyKeychain::new(Arc::new(MemoryKeychain::unavailable())));

        let this = start_keychained(&paths, store)
            .await
            .expect("This computer starts");
        let running = this.network_settings();
        assert_eq!(running.proxy.kind, fbt::ProxyKind::Socks5);
        assert_eq!(running.proxy.username, None, "no login");
        assert!(!running.enable_incoming_tcp, "nothing bypasses the proxy");

        let (base, secret) = this.endpoint();
        let view: serde_json::Value = tokio::time::timeout(
            DEADLINE,
            reqwest::Client::new()
                .get(format!("{base}/api/v1/settings"))
                .bearer_auth(&secret)
                .send(),
        )
        .await
        .expect("an answer within the deadline")
        .expect("the request completed")
        .json()
        .await
        .expect("a JSON view");
        assert_eq!(view["proxy"]["password_saved"], false, "{view}");
        assert_eq!(view["proxy"]["password_storage"], "unavailable", "{view}");
        this.stop().await;
    }

    /// A keychain that does not answer (a Secret Service that hangs, a collection waiting on an unlock
    /// prompt) never stops the start: This computer starts within the deadlines, on the proxy with no
    /// login, never direct.
    #[tokio::test(flavor = "multi_thread")]
    async fn desktop_start_does_not_wait_for_a_keychain_that_does_not_answer() {
        let dir = ScratchDir::new("desktop-local-keychain-hangs");
        let paths = scratch_paths(&dir);
        write_proxy(&paths, ProxyType::Socks5, Some(PROXY_PASSWORD));
        let file = paths.library().config_file();
        let mut config = Config::load_for_edit(&file).expect("reads").expect("there");
        if let Some(proxy) = config.proxy.as_mut() {
            proxy.password = None;
        }
        config
            .save(&file)
            .expect("the file as the keychain left it");
        let keychain = Arc::new(MemoryKeychain::new());
        keychain
            .set(PROXY_ACCOUNT, PROXY_PASSWORD)
            .expect("the keychain holds it");
        keychain.hang(true);
        let store: Arc<dyn ProxyPasswordStore> = Arc::new(ProxyKeychain::new(keychain));

        let started = std::time::Instant::now();
        let this = start_keychained(&paths, store)
            .await
            .expect("This computer starts");
        assert!(
            started.elapsed() < crate::keychain::HANG,
            "the start waited for the keychain: {:?}",
            started.elapsed()
        );
        let running = this.network_settings();
        assert_eq!(running.proxy.kind, fbt::ProxyKind::Socks5);
        assert_eq!(running.proxy.username, None, "no login");
        assert!(!running.enable_incoming_tcp, "nothing bypasses the proxy");
        this.stop().await;
    }

    /// Removing the proxy at runtime over This computer's own route brings back the switches it turned
    /// off: the engine is handed its settings before the proxy, as the app's own start hands them.
    #[tokio::test(flavor = "multi_thread")]
    async fn removing_the_proxy_at_runtime_restores_the_switches() {
        let dir = ScratchDir::new("desktop-local-proxy-removed");
        let paths = scratch_paths(&dir);
        write_proxy(&paths, ProxyType::Socks5, Some(PROXY_PASSWORD));
        let this = start_offline(&paths).await.expect("This computer starts");
        let proxied = this.network_settings();
        assert_eq!(proxied.proxy.kind, fbt::ProxyKind::Socks5);
        assert!(
            !proxied.enable_incoming_tcp,
            "the proxy turned incoming off"
        );

        let (base, secret) = this.endpoint();
        let answer = tokio::time::timeout(
            DEADLINE,
            reqwest::Client::new()
                .put(format!("{base}/api/v1/settings/proxy"))
                .bearer_auth(&secret)
                .json(&serde_json::json!({
                    "type": "none", "host": "", "port": 0, "username": null, "password": "keep"
                }))
                .send(),
        )
        .await
        .expect("an answer within the deadline")
        .expect("the request completed");
        let status = answer.status();
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            answer.text().await.unwrap_or_default()
        );

        let running = this.network_settings();
        let config = Config::load_for_edit(&paths.library().config_file())
            .expect("reads")
            .expect("there");
        assert!(config.proxy.is_none(), "the file names no proxy");
        assert_eq!(running.proxy.kind, fbt::ProxyKind::None);
        assert!(running.enable_incoming_tcp, "incoming connections are back");
        assert_eq!(
            running,
            offline(&config.resolve(&paths.library())).network(),
            "the switches are what This computer had before its proxy"
        );
        this.stop().await;
    }

    async fn status(request: reqwest::RequestBuilder) -> StatusCode {
        tokio::time::timeout(DEADLINE, request.send())
            .await
            .expect("an answer within the deadline")
            .expect("the request completed")
            .status()
    }

    /// A downloads section that moves only the default folder, with the other folders left off.
    fn downloads_body(default_dir: &std::path::Path) -> serde_json::Value {
        serde_json::json!({
            "default_dir": default_dir.to_string_lossy(),
            "unfinished_dir": null,
            "start_paused": false,
            "watch_dir": null,
        })
    }

    fn speed_body() -> serde_json::Value {
        serde_json::json!({
            "download_kib": 1,
            "upload_kib": 1,
            "active_downloads": null,
            "active_seeds": null,
            "active_total": null,
        })
    }

    async fn put_json(
        base: &str,
        secret: &str,
        path: &str,
        body: serde_json::Value,
    ) -> (StatusCode, String) {
        let answer = tokio::time::timeout(
            DEADLINE,
            reqwest::Client::new()
                .put(format!("{base}{path}"))
                .bearer_auth(secret)
                .json(&body)
                .send(),
        )
        .await
        .expect("an answer within the deadline")
        .expect("the request completed");
        let status = answer.status();
        let text = answer.text().await.expect("a response body");
        (status, text)
    }

    /// The saved config must not contain a host-wide root or the person's home directory. The home
    /// path is only named here; no real home directory is listed or written.
    fn assert_no_machine_roots_in_file(file: &std::path::Path) {
        let saved = Config::load_for_edit(file)
            .expect("the config reads")
            .expect("the config was written");
        let roots = saved
            .server
            .as_ref()
            .map(|server| server.allowed_roots.clone())
            .unwrap_or_default();
        let home = fbtt_core::fs_list::browse_paths(&saved.download_dir)
            .get(1)
            .cloned();
        for root in roots {
            #[cfg(not(windows))]
            assert_ne!(
                root,
                std::path::PathBuf::from("/"),
                "a filesystem root was saved"
            );
            #[cfg(windows)]
            for letter in b'A'..=b'Z' {
                let drive = std::path::PathBuf::from(format!(
                    "{}:{}",
                    letter as char,
                    std::path::MAIN_SEPARATOR
                ));
                assert_ne!(root, drive, "a drive root was saved");
            }
            if let Some(home) = &home {
                assert_ne!(&root, home, "the home folder was saved");
            }
        }
    }

    fn assert_no_machine_roots(paths: &DesktopPaths) {
        assert_no_machine_roots_in_file(&paths.library().config_file());
    }

    /// The window-only engine can save a default folder beside the old one, without adding a server
    /// section to the file that did not have one.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_window_can_save_the_default_folder_outside_the_old_one() {
        let dir = ScratchDir::new("desktop-local-window-outside-default");
        let paths = scratch_paths(&dir);
        let outside = dir.path().join("beside-downloads");
        std::fs::create_dir_all(&outside).expect("make the outside folder");
        let this = start_offline(&paths).await.expect("This computer starts");
        let (base, secret) = this.endpoint();
        let answer = tokio::time::timeout(
            DEADLINE,
            reqwest::Client::new()
                .put(format!("{base}/api/v1/settings/downloads"))
                .bearer_auth(&secret)
                .json(&downloads_body(&outside))
                .send(),
        )
        .await
        .expect("an answer within the deadline")
        .expect("the request completed");
        let status = answer.status();
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            answer.text().await.unwrap_or_default()
        );

        let saved = Config::load_for_edit(&paths.library().config_file())
            .expect("the config reads")
            .expect("the scratch config is there");
        assert_eq!(saved.download_dir, outside);
        assert!(
            saved.server.is_none(),
            "the file still has no server section"
        );
        this.stop().await;
    }

    /// A magnet can name a folder beside the download folder when the engine belongs to this window.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_magnet_add_outside_the_download_folder_succeeds() {
        let dir = ScratchDir::new("desktop-local-window-outside-magnet");
        let paths = scratch_paths(&dir);
        let outside = dir.path().join("magnet-outside");
        std::fs::create_dir_all(&outside).expect("make the outside folder");
        let this = start_offline(&paths).await.expect("This computer starts");
        let (base, secret) = this.endpoint();
        let body = serde_json::json!({
            "magnet": format!("magnet:?xt=urn:btih:{}", "cd".repeat(20)),
            "save_path": outside.to_string_lossy(),
        });
        let added = tokio::time::timeout(
            DEADLINE,
            reqwest::Client::new()
                .post(format!("{base}/api/v1/torrents"))
                .bearer_auth(&secret)
                .header("content-type", "application/json")
                .body(body.to_string())
                .send(),
        )
        .await
        .expect("an answer within the deadline")
        .expect("the request completed");
        let status = added.status();
        assert!(
            status.is_success(),
            "{status}: {}",
            added.text().await.unwrap_or_default()
        );
        this.stop().await;
    }

    /// Moving the default folder never pins the window's wide, in-memory roots into a file that had
    /// an empty `server.allowed_roots` list.
    #[tokio::test(flavor = "multi_thread")]
    async fn changing_the_folder_never_writes_the_whole_disk_into_the_config() {
        let dir = ScratchDir::new("desktop-local-window-no-wide-pin");
        let paths = scratch_paths(&dir);
        let file = paths.library().config_file();
        let mut config = Config::load_for_edit(&file)
            .expect("the config reads")
            .expect("the scratch config is there");
        config.server = Some(ServerConfig {
            allowed_roots: Vec::new(),
            ..ServerConfig::default()
        });
        config.save(&file).expect("write the empty roots");
        let outside = dir.path().join("outside-with-empty-roots");
        std::fs::create_dir_all(&outside).expect("make the outside folder");

        let this = start_offline(&paths).await.expect("This computer starts");
        let (base, secret) = this.endpoint();
        let answer = tokio::time::timeout(
            DEADLINE,
            reqwest::Client::new()
                .put(format!("{base}/api/v1/settings/downloads"))
                .bearer_auth(&secret)
                .json(&downloads_body(&outside))
                .send(),
        )
        .await
        .expect("an answer within the deadline")
        .expect("the request completed");
        let status = answer.status();
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            answer.text().await.unwrap_or_default()
        );

        let saved = Config::load_for_edit(&file)
            .expect("the config reads")
            .expect("the config is still there");
        assert_eq!(saved.download_dir, outside);
        assert!(
            saved
                .server
                .as_ref()
                .is_some_and(|server| server.allowed_roots.is_empty()),
            "the file's allowed roots stayed empty"
        );
        this.stop().await;
    }

    /// Deleting the config while the window engine runs must not make a later speed save serialize
    /// the runtime's wide roots into the replacement file.
    #[tokio::test(flavor = "multi_thread")]
    async fn deleting_the_config_then_saving_speed_does_not_write_runtime_roots() {
        let dir = ScratchDir::new("desktop-local-deleted-config-speed");
        let paths = scratch_paths(&dir);
        let this = start_offline(&paths).await.expect("This computer starts");
        let file = paths.library().config_file();
        std::fs::remove_file(&file).expect("delete the config while the engine runs");
        let (base, secret) = this.endpoint();
        let (status, text) = put_json(&base, &secret, "/api/v1/settings/speed", speed_body()).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_no_machine_roots(&paths);
        this.stop().await;
    }

    /// The same missing-file case through the downloads route, which also moves the default folder
    /// outside the old one and therefore exercises the pinning path.
    #[tokio::test(flavor = "multi_thread")]
    async fn deleting_the_config_then_saving_downloads_does_not_write_runtime_roots() {
        let dir = ScratchDir::new("desktop-local-deleted-config-downloads");
        let paths = scratch_paths(&dir);
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).expect("make the outside folder");
        let this = start_offline(&paths).await.expect("This computer starts");
        let file = paths.library().config_file();
        std::fs::remove_file(&file).expect("delete the config while the engine runs");
        let (base, secret) = this.endpoint();
        let (status, text) = put_json(
            &base,
            &secret,
            "/api/v1/settings/downloads",
            downloads_body(&outside),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_no_machine_roots(&paths);
        this.stop().await;
    }

    /// The old default folder is not left behind as an allowed folder when the file was deleted: a scratch
    /// folder stands in for an old default that was the home folder, which the next serving run would
    /// otherwise share with other machines for good.
    #[tokio::test(flavor = "multi_thread")]
    async fn moving_the_default_after_the_config_was_deleted_leaves_the_roots_empty() {
        let dir = ScratchDir::new("desktop-local-deleted-config-old-default");
        let paths = scratch_paths(&dir);
        let file = paths.library().config_file();
        let old_default = dir.path().join("home-stand-in");
        let new_default = dir.path().join("new-default");
        std::fs::create_dir_all(&old_default).expect("make the old default folder");
        std::fs::create_dir_all(&new_default).expect("make the new default folder");
        let mut config = Config::load_for_edit(&file)
            .expect("the config reads")
            .expect("the scratch config is there");
        config.download_dir = old_default;
        config.save(&file).expect("write the old default");

        let this = start_offline(&paths).await.expect("This computer starts");
        std::fs::remove_file(&file).expect("delete the config while the engine runs");
        let (base, secret) = this.endpoint();
        let (status, text) = put_json(
            &base,
            &secret,
            "/api/v1/settings/downloads",
            downloads_body(&new_default),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let saved = Config::load_for_edit(&file)
            .expect("the config reads")
            .expect("the config was written");
        assert_eq!(saved.download_dir, new_default);
        let roots = saved
            .server
            .map(|server| server.allowed_roots)
            .unwrap_or_default();
        assert!(roots.is_empty(), "the file names no root: {roots:?}");
        this.stop().await;
    }

    /// A config renamed aside because it cannot be parsed still produces a config with no wide roots.
    /// This test does not start an engine, so it never uses the host's real Downloads folder.
    #[test]
    fn an_unparsable_config_does_not_write_runtime_roots_on_the_next_save() {
        let dir = ScratchDir::new("desktop-local-unparsable-config-speed");
        let paths = scratch_paths(&dir);
        let file = paths.library().config_file();
        std::fs::write(&file, "server: [not, a, section").expect("break the config");
        let config = super::library_config(&paths.library()).expect("the defaults");
        let config = super::with_allowed_roots(config, &paths.library());
        let saved_file = dir.path().join("saved-config.yaml");
        config.save(&saved_file).expect("save to scratch");
        assert!(
            file.with_extension("yaml.bad").exists(),
            "the bad file was kept"
        );
        assert_no_machine_roots_in_file(&saved_file);
    }

    /// An exposed desktop engine pins the config's own root, not an unfinished folder added only to
    /// this run's API roots.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_exposed_engine_pins_only_the_configs_own_root() {
        let dir = ScratchDir::new("desktop-local-exposed-pin-config-root");
        let paths = scratch_paths(&dir);
        let file = paths.library().config_file();
        let mut config = Config::load_for_edit(&file)
            .expect("the config reads")
            .expect("the scratch config is there");
        let download = dir.path().join("downloads");
        let outside = dir.path().join("unfinished");
        std::fs::create_dir_all(&outside).expect("make the unfinished folder");
        config.download_dir = download.clone();
        config.downloads.unfinished_dir = Some(outside.clone());
        config.server = Some(ServerConfig {
            bind: "127.0.0.1:0".parse().expect("a loopback bind"),
            allowed_roots: Vec::new(),
            ..ServerConfig::default()
        });
        config.save(&file).expect("write the serving config");
        let this = start_exposed_offline(&paths)
            .await
            .expect("the exposed engine starts");
        assert!(this.exposed());
        let new_default = outside.join("new-default");
        std::fs::create_dir_all(&new_default).expect("make the new default folder");
        let (base, secret) = this.endpoint();
        let body = serde_json::json!({
            "default_dir": new_default.to_string_lossy(),
            "unfinished_dir": outside.to_string_lossy(),
            "start_paused": false,
            "watch_dir": null,
        });
        let (status, text) = put_json(&base, &secret, "/api/v1/settings/downloads", body).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let saved = Config::load_for_edit(&file)
            .expect("the config reads")
            .expect("the config is there");
        assert_eq!(
            saved
                .server
                .as_ref()
                .expect("a server section")
                .allowed_roots,
            vec![download],
            "only the config's own root was pinned"
        );
        this.stop().await;
    }

    /// An unusable default download folder refuses the start with guidance, leaves `session.state`
    /// byte-for-byte unchanged, and releases the library lock for a later start with a usable folder.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unusable_download_folder_refuses_start_without_touching_the_library() {
        let dir = ScratchDir::new("desktop-local-unusable-download-refused");
        let paths = scratch_paths(&dir);
        let initial = start_offline(&paths)
            .await
            .expect("the initial engine starts");
        initial.stop().await;
        let library = paths.library();
        let state_file = library.state_file();
        let known_state = std::fs::read(&state_file).expect("the known session state");
        assert!(!known_state.is_empty(), "the initial engine wrote a state");

        let file = library.config_file();
        let mut config = Config::load_for_edit(&file)
            .expect("the config reads")
            .expect("the scratch config is there");
        let blocker = dir.path().join("regular-file");
        std::fs::write(&blocker, "not a folder").expect("make the regular file");
        let download = blocker.join("downloads");
        config.download_dir = download.clone();
        config
            .save(&file)
            .expect("write the unusable download folder");

        let problem = start_offline(&paths)
            .await
            .expect_err("the unusable download folder refuses the start");
        for expected in [
            download.to_string_lossy().to_string(),
            "Connect the drive".to_string(),
            "start the app again".to_string(),
            "download_dir".to_string(),
            library.config_file().to_string_lossy().to_string(),
        ] {
            assert!(
                problem.contains(&expected),
                "missing {expected:?} in {problem}"
            );
        }
        assert_eq!(
            std::fs::read(&state_file).expect("the state is still there"),
            known_state,
            "the refused start did not touch session.state"
        );

        std::fs::remove_file(&blocker).expect("remove the regular file");
        std::fs::create_dir_all(&download).expect("make the download folder usable");
        let later = start_offline(&paths)
            .await
            .expect("the lock was released and the later start works");
        later.stop().await;
    }

    /// Serving with a configured root that is there and a download folder inside it that cannot be used is
    /// refused with the download folder's own line, and `session.state` is left byte for byte. Two ways to
    /// be unusable that fail on every platform: a path below a regular file, and a regular file itself,
    /// which containment counts as inside the root.
    #[tokio::test(flavor = "multi_thread")]
    async fn serving_refuses_an_unusable_download_folder_inside_a_configured_root() {
        let dir = ScratchDir::new("desktop-local-serving-contained-download-refused");
        let paths = scratch_paths(&dir);
        let initial = start_offline(&paths)
            .await
            .expect("the initial engine starts");
        initial.stop().await;
        let state_file = paths.library().state_file();
        let known_state = std::fs::read(&state_file).expect("the known session state");
        assert!(!known_state.is_empty(), "the initial engine wrote a state");

        let file = paths.library().config_file();
        let parent = dir.path().join("media");
        std::fs::create_dir_all(&parent).expect("make the configured root");
        let blocker = parent.join("regular-file");
        std::fs::write(&blocker, "not a folder").expect("make the regular file");
        for download in [blocker.join("downloads"), blocker.clone()] {
            let mut config = Config::load_for_edit(&file)
                .expect("the config reads")
                .expect("the scratch config is there");
            config.download_dir = download.clone();
            config.server = Some(ServerConfig {
                bind: "127.0.0.1:0".parse().expect("a loopback bind"),
                allowed_roots: vec![parent.clone()],
                ..ServerConfig::default()
            });
            config.save(&file).expect("write the serving config");

            let problem = match start_exposed_offline(&paths).await {
                Ok(started) => {
                    started.stop().await;
                    panic!("the engine started without {}", download.display());
                }
                Err(problem) => problem,
            };
            assert!(super::is_download_folder_problem(&problem), "{problem}");
            assert!(
                problem.contains(&download.to_string_lossy().to_string()),
                "{problem}"
            );
            assert_eq!(
                std::fs::read(&state_file).expect("the state is still there"),
                known_state,
                "the refused start did not touch session.state"
            );
        }
    }

    /// A download folder inside a configured root is made before the engine starts, and the folder list
    /// still names the configured root alone.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_contained_download_folder_is_made_but_not_listed_twice() {
        let dir = ScratchDir::new("desktop-local-serving-contained-download-listed-once");
        let paths = scratch_paths(&dir);
        let file = paths.library().config_file();
        let mut config = Config::load_for_edit(&file)
            .expect("the config reads")
            .expect("the scratch config is there");
        let parent = dir.path().join("media");
        std::fs::create_dir_all(&parent).expect("make the configured root");
        let download = parent.join("usb").join("downloads");
        config.download_dir = download.clone();
        config.server = Some(ServerConfig {
            bind: "127.0.0.1:0".parse().expect("a loopback bind"),
            allowed_roots: vec![parent.clone()],
            ..ServerConfig::default()
        });
        config.save(&file).expect("write the serving config");

        let this = start_exposed_offline(&paths)
            .await
            .expect("the exposed engine starts");
        assert!(download.is_dir(), "the download folder was made");
        let (base, secret) = this.endpoint();
        let answer = tokio::time::timeout(
            DEADLINE,
            reqwest::Client::new()
                .get(format!("{base}/api/v1/fs/roots"))
                .bearer_auth(&secret)
                .send(),
        )
        .await
        .expect("an answer within the deadline")
        .expect("the request completed");
        assert_eq!(answer.status(), StatusCode::OK);
        let roots: Vec<String> = answer.json().await.expect("a list of roots");
        assert_eq!(roots, vec![parent.to_string_lossy().to_string()]);
        this.stop().await;
    }

    /// An unusable watch folder is omitted from the serving engine's roots with a warning, and the
    /// exposed engine stays up.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unusable_watch_folder_does_not_stop_serving() {
        let dir = ScratchDir::new("desktop-local-unusable-watch");
        let paths = scratch_paths(&dir);
        let file = paths.library().config_file();
        let mut config = Config::load_for_edit(&file)
            .expect("the config reads")
            .expect("the scratch config is there");
        let blocker = dir.path().join("regular-file");
        std::fs::write(&blocker, "not a folder").expect("make the regular file");
        let watch = blocker.join("watch");
        config.downloads.watch_dir = Some(watch.clone());
        config.server = Some(ServerConfig {
            bind: "127.0.0.1:0".parse().expect("a loopback bind"),
            ..ServerConfig::default()
        });
        config.save(&file).expect("write the unusable watch folder");

        let this = start_exposed_offline(&paths)
            .await
            .expect("the exposed engine starts without the unusable watch root");
        assert!(this.exposed(), "the engine remains exposed");
        let (base, secret) = this.endpoint();
        let answer = tokio::time::timeout(
            DEADLINE,
            reqwest::Client::new()
                .get(format!("{base}/api/v1/fs/roots"))
                .bearer_auth(&secret)
                .send(),
        )
        .await
        .expect("an answer within the deadline")
        .expect("the request completed");
        assert_eq!(answer.status(), StatusCode::OK);
        let roots: Vec<String> = answer.json().await.expect("a list of roots");
        assert!(!roots.contains(&watch.to_string_lossy().to_string()));
        this.stop().await;
    }

    /// The blocklist file named at startup is a loader exception only. It loads and can be kept by a
    /// Privacy save, but it never becomes a folder root and a different outside file is still refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_starting_blocklist_file_is_only_a_loader_exception() {
        let dir = ScratchDir::new("desktop-local-blocklist-loader-exception");
        let paths = scratch_paths(&dir);
        let file = paths.library().config_file();
        let mut config = Config::load_for_edit(&file)
            .expect("the config reads")
            .expect("the scratch config is there");
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&root).expect("make the configured root");
        std::fs::create_dir_all(&outside).expect("make the outside folder");
        let list = outside.join("block.p2p");
        let other = outside.join("other.p2p");
        std::fs::write(&list, "one:10.5.0.1-10.5.0.2\n").expect("write the blocklist");
        std::fs::write(&other, "one:10.6.0.1-10.6.0.2\n").expect("write the other list");
        config.download_dir = root.clone();
        config.privacy.blocklist = Some(list.to_string_lossy().to_string());
        config.server = Some(ServerConfig {
            bind: "127.0.0.1:0".parse().expect("a loopback bind"),
            allowed_roots: vec![root],
            ..ServerConfig::default()
        });
        config.save(&file).expect("write the blocklist config");
        let this = start_exposed_offline(&paths)
            .await
            .expect("the exposed engine starts");
        let (base, secret) = this.endpoint();
        let client = reqwest::Client::new();
        let mut view = serde_json::Value::Null;
        tokio::time::timeout(DEADLINE, async {
            loop {
                let response = client
                    .get(format!("{base}/api/v1/settings"))
                    .bearer_auth(&secret)
                    .send()
                    .await
                    .expect("the settings answer");
                assert_eq!(response.status(), StatusCode::OK);
                let candidate: serde_json::Value = response.json().await.expect("a settings view");
                if candidate["privacy"]["blocklist_state"]["ranges"] == 1
                    && candidate["privacy"]["blocklist_state"]["problem"].is_null()
                {
                    view = candidate;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the blocklist loaded without a problem");

        let roots_answer = client
            .get(format!("{base}/api/v1/fs/roots"))
            .bearer_auth(&secret)
            .send()
            .await
            .expect("the roots answer");
        assert_eq!(roots_answer.status(), StatusCode::OK);
        let roots: Vec<String> = roots_answer.json().await.expect("a list of roots");
        assert!(!roots.contains(&list.to_string_lossy().to_string()));

        let privacy = view["privacy"].clone();
        let body = |blocklist: String| {
            serde_json::json!({
                "dht": privacy["dht"],
                "pex": privacy["pex"],
                "lsd": privacy["lsd"],
                "interface": privacy["interface"],
                "blocklist": blocklist,
            })
        };
        let (status, text) = put_json(
            &base,
            &secret,
            "/api/v1/settings/privacy",
            body(list.to_string_lossy().to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let (status, text) = put_json(
            &base,
            &secret,
            "/api/v1/settings/privacy",
            body(other.to_string_lossy().to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
        this.stop().await;
    }

    /// The engine answers on loopback, opens for the launch secret and nothing else, and holds the library
    /// so a second start on the same directories is refused with the one line the app shows.
    #[tokio::test(flavor = "multi_thread")]
    async fn start_serves_loopback_with_a_fresh_secret() {
        let dir = ScratchDir::new("desktop-local-start");
        let paths = scratch_paths(&dir);
        let this = start_offline(&paths).await.expect("This computer starts");
        let (base, secret) = this.endpoint();
        assert!(
            base.starts_with("http://127.0.0.1:"),
            "a loopback base: {base}"
        );
        assert!(!base.ends_with('/'), "no trailing slash: {base}");
        assert!(secret.len() >= fbtt_server::MIN_LAUNCH_SECRET_CHARS);

        let client = reqwest::Client::new();
        let torrents = format!("{base}/api/v1/torrents");
        assert_eq!(
            status(client.get(&torrents).bearer_auth(&secret)).await,
            StatusCode::OK
        );
        assert_eq!(
            status(client.get(&torrents)).await,
            StatusCode::UNAUTHORIZED
        );

        let second = start_offline(&paths).await;
        assert_eq!(second.err().as_deref(), Some(ALREADY_RUNNING));

        // A new launch makes a new secret.
        this.stop().await;
        let again = start_offline(&paths)
            .await
            .expect("This computer starts again");
        assert_ne!(again.endpoint().1, secret);
        again.stop().await;
    }

    /// Desktop paths in `dir` with nothing written: a library the app has never run on.
    fn fresh_paths(dir: &ScratchDir) -> DesktopPaths {
        DesktopPaths {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
        }
    }

    /// The first run on a library with no config.yaml: the config it writes names no server, and the
    /// window-only engine's in-memory list starts with the download folder, followed by the existing
    /// home and file system roots. Nothing starts and nothing is created but the scratch config file
    /// (the download folder may be the host's, so it is only named, never made).
    #[test]
    fn a_fresh_library_gets_the_download_folder_as_its_root() {
        let dir = ScratchDir::new("desktop-local-fresh-roots-unit");
        let paths = fresh_paths(&dir);
        let library = paths.library();
        assert!(!library.config_file().exists(), "a fresh library");

        let config = super::library_config(&library).expect("the defaults");
        let written = Config::load_for_edit(&library.config_file())
            .expect("the config reads")
            .expect("the first run wrote one");
        assert!(written.server.is_none(), "no server section was written");

        let download_dir = config.download_dir.clone();
        let config = super::with_allowed_roots(config, &library);
        assert_eq!(
            config
                .server
                .as_ref()
                .expect("a section in memory")
                .allowed_roots,
            vec![download_dir.clone()],
            "the config keeps only its own root"
        );
        let roots = super::run_roots(&config, false);
        let machine = fbtt_core::fs_list::machine_roots(&download_dir);
        assert!(
            machine.len() > 1,
            "a download-only list is not enough: {machine:?}"
        );
        assert_eq!(roots.required, vec![download_dir.clone()]);
        let expected_optional = machine
            .iter()
            .filter(|root| *root != &download_dir)
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(roots.optional, expected_optional);
        if let Some(home) = fbtt_core::fs_list::browse_paths(&download_dir)
            .get(1)
            .filter(|home| home.is_dir())
        {
            assert!(machine.contains(home), "the real home folder is a root");
        }
        let unique: std::collections::BTreeSet<_> =
            roots.required.iter().chain(roots.optional.iter()).collect();
        assert_eq!(
            unique.len(),
            roots.required.len() + roots.optional.len(),
            "no root is repeated"
        );
        let after = Config::load_for_edit(&library.config_file())
            .expect("the config reads")
            .expect("still there");
        assert!(after.server.is_none(), "still no server section on disk");
    }

    /// Serving keeps the configured roots and appends only downloads folders outside them. Home and
    /// file system roots are not added, and a watch folder already inside a root is not repeated.
    #[test]
    fn serving_roots_stay_confined_and_append_only_outside_download_folders() {
        let dir = ScratchDir::new("desktop-local-serving-roots");
        let paths = scratch_paths(&dir);
        let library = paths.library();
        let mut config = Config::load_for_edit(&library.config_file())
            .expect("the config reads")
            .expect("the scratch config is there");
        let download = dir.path().join("downloads");
        let configured = dir.path().join("configured");
        let outside = dir.path().join("unfinished-outside");
        let inside = configured.join("watch");
        std::fs::create_dir_all(&outside).expect("make the outside folder");
        config.download_dir = download.clone();
        config.downloads.unfinished_dir = Some(outside.clone());
        config.downloads.watch_dir = Some(inside.clone());
        config.server = Some(ServerConfig {
            allowed_roots: vec![configured.clone()],
            ..ServerConfig::default()
        });

        let config = super::with_allowed_roots(config, &library);
        assert_eq!(
            config
                .server
                .as_ref()
                .expect("a section in memory")
                .allowed_roots,
            vec![configured.clone()],
            "appended folders stay out of the config"
        );
        let roots = super::run_roots(&config, true);
        assert_eq!(
            roots.required,
            vec![configured, download.clone()],
            "configured roots and the download folder are required, in that order"
        );
        assert_eq!(
            roots.optional,
            vec![outside],
            "only the outside downloads folders are optional"
        );
        assert!(
            !roots.optional.contains(&inside),
            "the contained watch folder is not appended"
        );
        let browse = fbtt_core::fs_list::browse_paths(&download);
        if let Some(home) = browse.get(1) {
            assert!(
                !roots.required.contains(home) && !roots.optional.contains(home),
                "home is not added to a serving engine"
            );
        }
        #[cfg(not(windows))]
        assert!(
            !roots.required.contains(&std::path::PathBuf::from("/"))
                && !roots.optional.contains(&std::path::PathBuf::from("/"))
        );
    }

    /// Empty serving roots mean the download folder, not home or `/`; folders below it are already
    /// covered, while an outside watch folder is appended once.
    #[test]
    fn serving_empty_roots_use_the_download_folder_and_its_download_folders() {
        let dir = ScratchDir::new("desktop-local-serving-empty-roots");
        let paths = scratch_paths(&dir);
        let library = paths.library();
        let mut config = Config::load_for_edit(&library.config_file())
            .expect("the config reads")
            .expect("the scratch config is there");
        let download = dir.path().join("downloads");
        let inside = download.join("unfinished");
        let outside = dir.path().join("watch-outside");
        std::fs::create_dir_all(&outside).expect("make the outside folder");
        config.download_dir = download.clone();
        config.downloads.unfinished_dir = Some(inside);
        config.downloads.watch_dir = Some(outside.clone());
        config.server = Some(ServerConfig::default());

        let config = super::with_allowed_roots(config, &library);
        assert_eq!(
            config
                .server
                .as_ref()
                .expect("a section in memory")
                .allowed_roots,
            vec![download.clone()]
        );
        let roots = super::run_roots(&config, true);
        assert_eq!(roots.required, vec![download]);
        assert_eq!(roots.optional, vec![outside]);
    }

    /// A symlink inside a serving root that leads outside it is not considered contained. The runtime
    /// roots therefore include the link itself, where the resolved containment check can refuse it.
    #[cfg(unix)]
    #[test]
    fn serving_roots_append_a_symlink_that_leads_outside() {
        let dir = ScratchDir::new("desktop-local-serving-symlink");
        let paths = scratch_paths(&dir);
        let library = paths.library();
        let mut config = Config::load_for_edit(&library.config_file())
            .expect("the config reads")
            .expect("the scratch config is there");
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&root).expect("make the root");
        std::fs::create_dir_all(&outside).expect("make the outside folder");
        let link = root.join("link");
        std::os::unix::fs::symlink(&outside, &link).expect("make the symlink");
        config.download_dir = root.clone();
        config.downloads.unfinished_dir = Some(link.clone());
        config.server = Some(ServerConfig {
            allowed_roots: vec![root],
            ..ServerConfig::default()
        });

        let config = super::with_allowed_roots(config, &library);
        let roots = super::run_roots(&config, true);
        assert!(
            roots.optional.contains(&link),
            "the escaping link was appended as optional: {roots:?}"
        );
    }

    /// A config.yaml whose `proxy:` cannot be used is the startup problem: This computer does not start an
    /// engine that would connect directly, and the line the app shows is the proxy refusal.
    #[test]
    fn an_unusable_proxy_is_the_startup_problem() {
        let dir = ScratchDir::new("desktop-local-bad-proxy");
        let paths = scratch_paths(&dir);
        let library = paths.library();
        let file = library.config_file();
        std::fs::write(
            &file,
            "proxy:\n  type: socks4\n  host: proxy.example\n  port: 1080\n",
        )
        .expect("write a config that names a proxy");

        assert_eq!(
            super::library_config(&library).err().as_deref(),
            Some("Unknown proxy type \"socks4\"; use none, http or socks5.")
        );
        assert!(file.exists(), "the file is left in place");
        assert!(
            !library.config_file().with_extension("yaml.bad").exists(),
            "nothing was set aside"
        );
    }

    /// A library whose config.yaml names no `server:` section (the desktop's default) can add a magnet
    /// into its download folder: the engine's allowed folders are that folder.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_magnet_add_on_a_fresh_library_succeeds() {
        let dir = ScratchDir::new("desktop-local-fresh-add");
        let paths = scratch_paths(&dir);
        let library = paths.library();
        let written = Config::load_for_edit(&library.config_file())
            .expect("the config reads")
            .expect("written by the scratch library");
        assert!(written.server.is_none(), "no server section");
        let downloads = written.resolve(&library).download_dir;
        assert!(
            downloads.starts_with(dir.path()),
            "a scratch download folder"
        );
        let this = start_offline(&paths).await.expect("This computer starts");
        let (base, secret) = this.endpoint();

        let body = serde_json::json!({
            "magnet": format!("magnet:?xt=urn:btih:{}", "cd".repeat(20)),
            "save_path": downloads.to_string_lossy(),
        });
        let added = tokio::time::timeout(
            DEADLINE,
            reqwest::Client::new()
                .post(format!("{base}/api/v1/torrents"))
                .bearer_auth(&secret)
                .header("content-type", "application/json")
                .body(body.to_string())
                .send(),
        )
        .await
        .expect("an answer within the deadline")
        .expect("the request completed");
        let status = added.status();
        assert!(
            status.is_success(),
            "{status}: {}",
            added.text().await.unwrap_or_default()
        );
        this.stop().await;
    }

    /// The folder picker on a library with no `server:` section has somewhere to start: its roots list
    /// is not empty.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_folder_roots_are_not_empty_on_a_fresh_library() {
        let dir = ScratchDir::new("desktop-local-fresh-roots");
        let paths = scratch_paths(&dir);
        let no_section = Config::load_for_edit(&paths.library().config_file())
            .expect("the config reads")
            .expect("written by the scratch library");
        assert!(no_section.server.is_none(), "no server section");
        let this = start_offline(&paths).await.expect("This computer starts");
        let (base, secret) = this.endpoint();
        let answer = tokio::time::timeout(
            DEADLINE,
            reqwest::Client::new()
                .get(format!("{base}/api/v1/fs/roots"))
                .bearer_auth(&secret)
                .send(),
        )
        .await
        .expect("an answer within the deadline")
        .expect("the request completed");
        assert_eq!(answer.status(), StatusCode::OK);
        let roots: Vec<String> =
            serde_json::from_str(&answer.text().await.expect("a body")).expect("a list of roots");
        assert!(!roots.is_empty(), "the download folder is a root");
        this.stop().await;
    }

    /// The desktop's own variables are what the no-home line tells a person to set.
    #[test]
    fn no_home_names_the_desktop_variables() {
        let line = paths_problem(&fbtt_core::config::ConfigError::NoHome);
        assert!(line.contains("FBTT_DESKTOP_CONFIG_DIR"), "{line}");
        assert!(line.contains("FBTT_DESKTOP_DATA_DIR"), "{line}");
    }
}
