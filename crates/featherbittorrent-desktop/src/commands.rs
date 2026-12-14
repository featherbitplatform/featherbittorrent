//! The commands the page calls through Tauri's `invoke`.
//!
//! Each command is a thin wrapper over a plain function that takes what the command reads from the app's
//! state, so the decisions are tested without a webview. Torrents, files and settings never pass through
//! here: the page calls the engine's HTTP API directly with the endpoint [`connect`] hands it, which is the
//! one client code path the browser build uses too.

use std::time::Duration;

use fbtt_desktop_core::LOCAL_ID;
use serde::Serialize;

use crate::instances::Instances;
use crate::startup::{START_WAIT, Startup};

/// What the shell keeps for the commands: This computer's start and, once it finished, the engine or why
/// there is none ([`Startup`]).
#[derive(Debug)]
pub struct DesktopState {
    startup: Startup,
}

impl DesktopState {
    /// The state while This computer starts (off the main thread, `startup::spawn`).
    pub fn starting() -> Self {
        DesktopState {
            startup: Startup::starting(),
        }
    }

    /// The state of a run whose engine already runs: what a test starts from.
    #[cfg(test)]
    pub fn running(this_computer: crate::local::ThisComputer) -> Self {
        let state = DesktopState::starting();
        state.startup.finish(Ok(this_computer));
        state
    }

    /// This computer's start, which connect, quit and a serving restart wait on.
    pub fn startup(&self) -> &Startup {
        &self.startup
    }

    /// The address This computer listens on, while it runs (served to others or not). The tests' view.
    #[cfg(test)]
    pub fn local_addr(&self) -> Option<std::net::SocketAddr> {
        self.startup
            .with_running(crate::local::ThisComputer::local_addr)
    }

    /// The address This computer serves other machines on: only while it runs and was started with Serve
    /// the web UI on. A window-only engine (loopback, launch secret only) is never an address to give out.
    pub fn serving_addr(&self) -> Option<std::net::SocketAddr> {
        self.startup
            .with_running(|this| this.exposed().then(|| this.local_addr()))
            .flatten()
    }
}

/// Which system the app runs on, spelled the way the page spells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Macos,
    Windows,
    Linux,
}

impl Platform {
    /// The system this build is for. Anything that is neither macOS nor Windows is built with the Linux
    /// stack (GTK and WebKitGTK), so it gets the Linux answer.
    pub fn current() -> Platform {
        if cfg!(target_os = "macos") {
            Platform::Macos
        } else if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Linux
        }
    }
}

/// The app's version and the system it runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DesktopInfo {
    pub version: String,
    pub platform: Platform,
}

/// An instance the page can talk to: an absolute base address with no trailing slash, and the bearer
/// token to present there, or none when the page has to sign in first (a remote instance with no saved
/// password). Serialized as `{ kind: "bearer", base, token }`, the page's `Endpoint`.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct EndpointDto {
    pub kind: &'static str,
    pub base: String,
    pub token: Option<String>,
}

impl std::fmt::Debug for EndpointDto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the token.
        f.debug_struct("EndpointDto")
            .field("kind", &self.kind)
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

/// What [`connect`] answers for `local`: This computer's endpoint, once its start finished (waiting at
/// most `limit`), or the line saying why there is none. Any other id is refused here; the command hands
/// remote ids to [`Instances::connect`].
pub async fn connect_to(
    state: &DesktopState,
    id: &str,
    limit: Duration,
) -> Result<EndpointDto, String> {
    if id != LOCAL_ID {
        return Err(format!(
            "There is no instance called {}.",
            fbt::display_safe(id, fbt::MAX_DISPLAY_CHARS)
        ));
    }
    let (base, token) = state.startup.endpoint(limit).await?;
    Ok(EndpointDto {
        kind: "bearer",
        base,
        token: Some(token),
    })
}

/// The app's version and platform, for the page's title bar and About text.
#[tauri::command]
pub fn desktop_info() -> DesktopInfo {
    DesktopInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform: Platform::current(),
    }
}

/// The endpoint for instance `id`, which the page builds its connection on.
#[tauri::command]
pub async fn connect(
    id: String,
    state: tauri::State<'_, DesktopState>,
    instances: tauri::State<'_, Instances>,
) -> Result<EndpointDto, String> {
    if id != LOCAL_ID {
        return instances.connect(&id).await;
    }
    connect_to(&state, &id, START_WAIT).await
}

/// The page to open for a link the page handed over:
/// [`release_link`](fbtt_core::update::release_link)'s judgement run again in Rust, because the
/// page's own check is not trusted and the shell opens only what this answers. An address longer
/// than [`MAX_CLEANED_LINK_CHARS`](fbtt_core::update::MAX_CLEANED_LINK_CHARS) is the fallback
/// without being parsed, the bound the core's `cleaned` uses. Whatever the page sends, only a
/// release's own page, or the fallback latest page, is ever opened.
fn release_page_to_open(url: &str) -> String {
    if url.chars().count() > fbtt_core::update::MAX_CLEANED_LINK_CHARS {
        return fbtt_core::update::FALLBACK_URL.to_owned();
    }
    fbtt_core::update::release_link(url)
}

/// The command's whole decision and opening: [`release_page_to_open`] decides the page, and `open`
/// opens it. In a run `open` is the system browser through the opener plugin; a test hands it a
/// recorder, so no test opens anything.
fn open_release_page_with(
    url: &str,
    open: &mut impl FnMut(String) -> Result<(), String>,
) -> Result<(), String> {
    open(release_page_to_open(url))
}

/// Opens the release page `url` names in the system browser, for the update notice's Download. The
/// page hands over the address its settings answer named, and the address is checked again here in
/// Rust ([`release_page_to_open`]), so only a release's own page, or the fallback latest page, is
/// ever opened, whatever the page sends. The page never calls the opener plugin itself: this
/// command is the app's one way out to the browser. The address must only ever reach `open_url`
/// through [`open_release_page_with`], so the check and the bound are the one place a run and the
/// tests share.
#[tauri::command]
pub fn open_release_page(url: String, app: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    open_release_page_with(&url, &mut |page| {
        app.opener()
            .open_url(page, None::<&str>)
            .map_err(|problem| format!("The release page could not be opened: {problem}"))
    })
}

#[cfg(test)]
mod tests {
    use fbtt_core::scratch::ScratchDir;

    use std::time::Duration;

    use super::{DesktopState, Platform, connect_to, desktop_info, open_release_page_with};
    use crate::local::tests::{scratch_paths, start_offline};

    /// `local` answers a bearer endpoint carrying This computer's own address and launch secret.
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_local_returns_the_secret() {
        let dir = ScratchDir::new("desktop-connect-local");
        let paths = scratch_paths(&dir);
        let this = start_offline(&paths).await.expect("This computer starts");
        let (base, secret) = this.endpoint();
        let state = DesktopState::starting();
        state.startup().finish(Ok(this));
        let wait = Duration::from_secs(30);

        let answer = connect_to(&state, "local", wait)
            .await
            .expect("local connects");
        assert_eq!(answer.kind, "bearer");
        assert_eq!(answer.base, base);
        assert_eq!(answer.token.as_deref(), Some(secret.as_str()));
        assert!(
            !format!("{answer:?}").contains(&secret),
            "Debug hides the token"
        );

        assert!(connect_to(&state, "nowhere", wait).await.is_err());

        state
            .startup()
            .take_when_settled(wait)
            .await
            .expect("still running")
            .stop()
            .await;
        assert!(
            connect_to(&state, "local", wait).await.is_err(),
            "a stopped engine has no endpoint"
        );
    }

    #[test]
    fn desktop_info_names_this_build() {
        let info = desktop_info();
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(info.platform, Platform::current());
        let json = serde_json::to_value(&info).expect("serializes");
        assert!(matches!(
            json["platform"].as_str(),
            Some("macos" | "windows" | "linux")
        ));
    }

    /// The Linux menu lists the app as featherbittorrent, as macOS and Windows do, from the `.deb` and
    /// `.rpm` (the template) and from the tarball (its own desktop file) alike.
    #[test]
    fn the_linux_launcher_is_named_featherbittorrent() {
        let named = |file: &str| {
            file.lines()
                .filter(|line| line.starts_with("Name="))
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            named(include_str!("../linux.desktop.template")),
            ["Name=featherbittorrent"]
        );
        assert_eq!(
            named(include_str!("../../../dev/package-desktop-linux.sh")),
            ["Name=featherbittorrent"]
        );
    }

    /// Only a release's own page is ever opened: the address the page hands over is checked again
    /// in Rust, so a look-alike host, a `file:` path, a `javascript:` script, an address with
    /// `%2e%2e` that parses out of the releases directory, an empty string and an over-long
    /// address each open the fallback latest page, and a release's own page is opened as it is.
    /// The opener records the address instead of opening a browser, so no test opens anything.
    #[test]
    fn only_a_release_page_is_ever_opened() {
        use fbtt_core::update::FALLBACK_URL;
        let mut opened: Vec<String> = Vec::new();
        let page = "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.9.9";
        // The bound is the core's own: a valid release page longer than it is the fallback without
        // being parsed.
        let long = format!(
            "https://github.com/featherbitplatform/featherbittorrent/releases/tag/{}",
            "x".repeat(5000)
        );
        {
            let mut record = |address: String| -> Result<(), String> {
                opened.push(address);
                Ok(())
            };
            for url in [
                "https://evil.example/",
                "file:///etc/passwd",
                "javascript:alert(1)",
                "https://github.com/featherbitplatform/featherbittorrent/releases/%2e%2e/%2e%2e/evil",
                "",
            ] {
                open_release_page_with(url, &mut record).expect("the command answers");
            }
            open_release_page_with(long.as_str(), &mut record).expect("the command answers");
            open_release_page_with(page, &mut record).expect("the command answers");
        }
        let (refused, rest) = opened.split_at(opened.len() - 2);
        let (long_opened, kept) = rest.split_at(1);
        assert!(
            refused.iter().all(|address| address == FALLBACK_URL),
            "every address that is not kept opens the fallback: {refused:?}"
        );
        assert_eq!(
            long_opened,
            [FALLBACK_URL.to_owned()],
            "an over-long address was parsed"
        );
        assert_eq!(
            kept,
            [page.to_owned()],
            "a real release page is opened as it is"
        );
    }

    /// `tauri.conf.json` names no version of its own, so the window, the bundles and `desktop_info` all
    /// carry the workspace's: Tauri falls back to the crate's version, which is the workspace's.
    #[test]
    fn tauri_conf_takes_the_workspace_version() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json"))
            .expect("tauri.conf.json parses");
        assert!(
            conf.get("version").is_none(),
            "tauri.conf.json must not pin a version: the workspace's is the app's"
        );
        assert_eq!(
            conf["identifier"],
            "io.featherbit.featherbittorrent.desktop"
        );
        assert_eq!(conf["productName"], "featherbittorrent");
    }
}
