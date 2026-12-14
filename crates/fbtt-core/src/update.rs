//! The update check: asking GitHub once a day whether a newer featherbittorrent exists, and saying so
//! from the process that owns the engine. Nothing is downloaded or installed: the notice links to the
//! release page.
//!
//! What is asked and what is sent, and nothing else: `GET
//! https://api.github.com/repos/featherbitplatform/featherbittorrent/releases/latest` with
//! `User-Agent: featherbittorrent/<version>` and `Accept: application/vnd.github+json`. No identifier,
//! no settings, no torrent data. It goes out through the blocklist's fetcher
//! ([`Fetcher::fetch_with`](crate::blocklist::fetch::Fetcher::fetch_with)), so it uses the proxy and the
//! interface binding the person set, never the system proxy, and does nothing under `--offline`.
//!
//! The bounds, all of them in the check's own [`Limits`]: https
//! only, [`DEADLINE`] for the whole request, at most [`MAX_BYTES`] of body, at most 5 redirects (the
//! fetcher's own). The answer is remote input: it is parsed strictly, the link is checked against a
//! fixed prefix, and the version shown to a person is the parsed version printed again, never the
//! raw tag.
//!
//! The network is never contacted here: [`check`] takes its fetch as a parameter, so tests answer
//! themselves, and [`check_with`] is the one place a run's fetcher is handed in.
//!
//! A running program drives the check through [`Checker`], the handle beside the blocklist loader's:
//! it owns the schedule (one check at once when the switch goes on, then one every [`INTERVAL`]),
//! drops an answer a newer request supersedes, and publishes what the last successful check found
//! on a `watch` channel. Its task takes the address to ask as a parameter - [`LATEST_URL`] in a run,
//! a test's loopback server when the run's options point it there - and no config key or environment
//! variable moves it, so a release build only ever asks GitHub.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::time::Duration;

use reqwest::Url;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::blocklist::fetch::{Fetcher, Limits, Network};
use crate::interfaces::EngineOptions;
use crate::settings::UpdatesView;

/// The address the check asks: GitHub's latest release of this repository.
pub const LATEST_URL: &str =
    "https://api.github.com/repos/featherbitplatform/featherbittorrent/releases/latest";
/// The start of every release page a link is kept from.
pub const RELEASES_PREFIX: &str =
    "https://github.com/featherbitplatform/featherbittorrent/releases/";
/// The page a link is replaced with when the answer's `html_url` is not a plain release page.
pub const FALLBACK_URL: &str =
    "https://github.com/featherbitplatform/featherbittorrent/releases/latest";
/// The releases directory's own path on the host, [`RELEASES_PREFIX`] without the scheme and the
/// host. A kept link's parsed path starts with it, and is either this plus `/latest`, or this plus
/// `/tag/` and exactly one segment (see `is_release_page`).
const RELEASES_PATH: &str = "/featherbitplatform/featherbittorrent/releases";
/// How often the check runs while the switch is on: once a day.
pub const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long one check may take, the body included.
pub const DEADLINE: Duration = Duration::from_secs(15);
/// The most bytes of the answer a check reads: GitHub's release answer is a few kilobytes, so a
/// megabyte is room for a much bigger one and no room for an endless one.
pub const MAX_BYTES: u64 = 1024 * 1024;
/// The longest version [`cleaned`] keeps from a remote server's answer: a version longer than this
/// is not one this product would show, however it parses.
const MAX_CLEANED_VERSION_CHARS: usize = 64;
/// The longest link this product keeps from a remote answer: a longer one becomes the fallback
/// instead of travelling. `cleaned` bounds the link a remote server's Updates section carries with
/// it, and the desktop app's open-release command bounds the address the page hands it with the
/// same bound.
pub const MAX_CLEANED_LINK_CHARS: usize = 2048;

/// What a check says when the answer is not the JSON it was asked for.
const NOT_JSON: &str = "the answer is not the one that was asked for";
/// What a check says when the answer names no `tag_name`.
const NO_TAG: &str = "the answer names no release";
/// What a check says when a tag is not a version.
const NOT_A_VERSION: &str = "the tag is not a version";
/// What a check says when the running version does not parse.
const BAD_RUNNING: &str = "the running version is not a version";

/// A newer release: the version as parsed and printed again, and the page to open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Available {
    /// The newer version, parsed and printed again, so plain ASCII and never the raw tag.
    pub version: String,
    /// The release page to open: `html_url` when it is a plain release page, [`FALLBACK_URL`]
    /// otherwise.
    pub url: String,
}

/// The running version: fbtt-core's `CARGO_PKG_VERSION`, which is the workspace version every crate
/// ships at.
pub fn running_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The headers of the request: the user agent with the version and the JSON accept, nothing else.
pub fn headers() -> Vec<(&'static str, String)> {
    vec![
        (
            "User-Agent",
            format!("featherbittorrent/{}", env!("CARGO_PKG_VERSION")),
        ),
        ("Accept", "application/vnd.github+json".to_owned()),
    ]
}

/// The bounds one check goes out under: [`headers`], [`MAX_BYTES`], [`DEADLINE`] and https only.
fn limits() -> Limits {
    Limits {
        headers: headers(),
        max_bytes: MAX_BYTES,
        deadline: DEADLINE,
        https_only: true,
    }
}

/// The answer's own keys, read strictly: a wrong type on any of them is an error, and so is anything
/// else about the body. The keys this does not name are none of this check's business.
#[derive(Debug, Deserialize)]
struct Answer {
    /// The release's tag, as GitHub spells it.
    tag_name: Option<String>,
    /// Whether the release is a draft.
    draft: Option<bool>,
    /// Whether the release is a prerelease.
    prerelease: Option<bool>,
    /// The release page, as GitHub spells it.
    html_url: Option<String>,
}

/// Reads GitHub's answer. `Ok(None)`: nothing newer than `running`, or a draft, a prerelease, or a tag
/// with a prerelease part. `Err`: not JSON, no `tag_name`, a tag that is not a version, or a `running`
/// that is not one. Every error is a short fixed phrase, so nothing remote is echoed.
pub fn parse_release(body: &[u8], running: &str) -> Result<Option<Available>, String> {
    let mut running = version_of(running).ok_or(BAD_RUNNING)?;
    let answer: Answer = serde_json::from_slice(body).map_err(|_| NOT_JSON)?;
    // The tag is read before the flags: an answer with no tag is an error even when it is also a
    // draft, because "no release" is a shape this check cannot answer about.
    let tag = answer.tag_name.as_deref().ok_or(NO_TAG)?;
    if answer.draft == Some(true) || answer.prerelease == Some(true) {
        return Ok(None);
    }
    // One leading `v` is the project's own spelling of a version; anything else must parse as it is.
    let tag = tag.strip_prefix('v').unwrap_or(tag);
    let mut version = version_of(tag).ok_or(NOT_A_VERSION)?;
    if !version.pre.is_empty() {
        return Ok(None);
    }
    // Build metadata is dropped on both sides before comparing: it says nothing about which is newer.
    version.build = semver::BuildMetadata::EMPTY;
    running.build = semver::BuildMetadata::EMPTY;
    if version <= running {
        return Ok(None);
    }
    Ok(Some(Available {
        version: version.to_string(),
        url: answer
            .html_url
            .as_deref()
            .map(release_link)
            .unwrap_or_else(|| FALLBACK_URL.to_owned()),
    }))
}

/// `text` as a semver version, `None` when it is not one.
fn version_of(text: &str) -> Option<semver::Version> {
    semver::Version::parse(text).ok()
}

/// Whether `path` is a release's own page: the releases directory's own latest page, or one
/// release's page, which is `tag/` plus exactly one non-empty segment and no further slash.
/// Everything else under the releases directory - a download's asset, `new`, a tag page with
/// something after the tag, the directory itself - is not a page a notice links to: the notice
/// says nothing is downloaded, and a download's asset would start a download.
fn is_release_page(path: &str) -> bool {
    let Some(rest) = path.strip_prefix(RELEASES_PATH) else {
        return false;
    };
    if rest == "/latest" {
        return true;
    }
    let Some(tag) = rest.strip_prefix("/tag/") else {
        return false;
    };
    !tag.is_empty() && !tag.contains('/')
}

/// The page to open for a link GitHub spelled: the link when it is a plain release page,
/// [`FALLBACK_URL`] for anything else.
///
/// A plain release page is https, the host exactly `github.com`, no query, no fragment, no login, no
/// control or whitespace character, and a parsed path that is a release's own page: the releases
/// directory's own latest page, or `tag/` plus exactly one segment (`is_release_page`). Anything
/// else under the releases directory - a download's asset, `new`, a tag page with something after
/// the tag, the directory itself - is the fallback, because the notice links to a page and says
/// nothing is downloaded. The path check runs on the PARSED form, because the parser - like every
/// browser - folds `%2e%2e` and `.%2e` into `..`, reads `\` as `/` for https, and percent-encodes
/// what a path may not carry raw; the raw text can hide all of it behind a prefix that looks
/// right. The kept link is therefore the parsed, normalised address, never the raw one, so what a
/// person opens and what the check judged are the same string.
pub fn release_link(text: &str) -> String {
    if text.is_empty()
        || text.chars().any(|c| c.is_whitespace() || c.is_control())
        || !text.starts_with(RELEASES_PREFIX)
    {
        return FALLBACK_URL.to_owned();
    }
    let Ok(url) = Url::parse(text) else {
        return FALLBACK_URL.to_owned();
    };
    let plain = url.scheme() == "https"
        && url.host_str() == Some("github.com")
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.as_str().starts_with(RELEASES_PREFIX)
        && is_release_page(url.path());
    if plain {
        url.as_str().to_owned()
    } else {
        FALLBACK_URL.to_owned()
    }
}

/// One check: fetch through `fetch`, then [`parse_release`]. `fetch` is the network, passed in so a
/// test answers itself; in a run it is [`Fetcher::fetch_with`] ([`check_with`]).
pub async fn check<F, Fut>(running: &str, fetch: F) -> Result<Option<Available>, String>
where
    F: FnOnce(Url, Limits) -> Fut,
    Fut: Future<Output = Result<Vec<u8>, String>>,
{
    let url = Url::parse(LATEST_URL).map_err(|_| LATEST_URL_BROKEN)?;
    let body = fetch(url, limits()).await?;
    parse_release(&body, running)
}

/// What a check says when the address it was told to ask does not parse, which a constant address
/// never does.
const LATEST_URL_BROKEN: &str = "the check has no address to ask";

/// The same check through a run's fetcher: the proxy, the interface binding and `--offline` as that
/// run has them.
pub async fn check_with(fetcher: &Fetcher, running: &str) -> Result<Option<Available>, String> {
    check_with_at(fetcher, LATEST_URL, running).await
}

/// The same check through a run's fetcher, asking `latest` in place of [`LATEST_URL`]: the address a
/// run's options point the checker at when a test stands a loopback server up for it, and
/// [`LATEST_URL`] in a run. Nothing in a release build changes the address asked (no config key, no
/// environment variable), so a run only ever asks GitHub.
pub(crate) async fn check_with_at(
    fetcher: &Fetcher,
    latest: &str,
    running: &str,
) -> Result<Option<Available>, String> {
    let url = Url::parse(latest).map_err(|_| LATEST_URL_BROKEN)?;
    let body = fetcher.fetch_with(&url, &limits()).await?;
    parse_release(&body, running)
}

/// A remote server's Updates section, cleaned: the server's answer is remote input like any other
/// here. The link goes through `clean_link`, so it is a plain release page or [`FALLBACK_URL`];
/// each version goes through `clean_version`, so it is the parsed value printed again with its
/// build metadata dropped, an `available` whose version does not parse is dropped (`None`), and a
/// `version` that does not parse becomes the empty string. The switch is the server's own answer
/// and travels as it is.
pub fn cleaned(view: UpdatesView) -> UpdatesView {
    UpdatesView {
        check: view.check,
        version: clean_version(&view.version).unwrap_or_default(),
        available: view.available.and_then(|found| {
            let version = clean_version(&found.version)?;
            Some(Available {
                version,
                url: clean_link(&found.url),
            })
        }),
    }
}

/// One version from a remote server's answer: the parsed value printed again, with build metadata
/// dropped, or `None` when it is not a version this product would show - one that does not parse,
/// one with a prerelease part, or one longer than [`MAX_CLEANED_VERSION_CHARS`].
fn clean_version(text: &str) -> Option<String> {
    if text.chars().count() > MAX_CLEANED_VERSION_CHARS {
        return None;
    }
    let mut version = version_of(text)?;
    if !version.pre.is_empty() {
        return None;
    }
    version.build = semver::BuildMetadata::EMPTY;
    Some(version.to_string())
}

/// One link from a remote server's answer: [`release_link`]'s judgement, with a length bound of its
/// own, so a megabyte-long link becomes the fallback instead of travelling.
fn clean_link(text: &str) -> String {
    if text.chars().count() > MAX_CLEANED_LINK_CHARS {
        return FALLBACK_URL.to_owned();
    }
    release_link(text)
}

/// What one [`Checker::set`] asked for: the switch, and the network the checks go out on from now on.
#[derive(Debug, Clone)]
struct Request {
    /// Whether the check runs: on, one check at once (when the switch just went on) and one every
    /// [`INTERVAL`]; off, no more checks and a known update is forgotten.
    on: bool,
    /// How the check reaches the network: the proxy, the interface binding and `--offline` the run
    /// has. A request that moves it gives the next check the new network.
    network: Network,
}

/// The shape of one check as [`run_with`] takes it: the network a check goes out on, answered with
/// the newer release or the reason there was none, as a boxed future.
type CheckFuture = Pin<Box<dyn Future<Output = Result<Option<Available>, String>> + Send>>;

/// The update checker's handle: switch it, and read what it knows.
#[derive(Debug, Clone)]
pub struct Checker {
    requests: watch::Sender<(u64, Option<Request>)>,
    /// The publishing side of `available`, so [`set`](Self::set) can forget a known update at
    /// once, in the same locked step as the request it answers.
    published: watch::Sender<Option<Available>>,
    available: watch::Receiver<Option<Available>>,
}

impl Checker {
    /// Starts the checker's task, switched off, on `options`: the one non-public address a test
    /// allowed ([`EngineOptions::blocklist_exempt`]) and the address asked
    /// ([`EngineOptions::updates_at`], [`LATEST_URL`] in a run). No public function in this crate
    /// takes the address to ask, so a release build only ever asks GitHub. The task ends when this
    /// handle is dropped; a run aborts and awaits it at shutdown.
    pub fn spawn(options: &EngineOptions) -> (Checker, JoinHandle<()>) {
        let latest = match options.updates_at() {
            Some(addr) => format!("http://{addr}"),
            None => LATEST_URL.to_owned(),
        };
        let (requests, receiver) = watch::channel((0, None));
        let (published, available) = watch::channel(None);
        let task = tokio::spawn(run(
            options.blocklist_exempt(),
            latest,
            options.update_interval(),
            receiver,
            published.clone(),
        ));
        (
            Checker {
                requests,
                published,
                available,
            },
            task,
        )
    }

    /// Switches the check on or off, with the network it must use from now on (proxy, binding,
    /// offline). On: one check at once, then one every [`INTERVAL`]. Off: no more checks, and a known
    /// update is forgotten at once - here, in the same locked step as the request, so the answer to
    /// switching off carries no update even before the task wakes. Calling it again while on with a
    /// changed network uses the new network for the next check and does NOT check again at once;
    /// switching off then on checks at once.
    pub fn set(&self, on: bool, network: Network) {
        let published = self.published.clone();
        self.requests.send_modify(|value| {
            let (period, request) = value;
            // An off request, and a switch that just went on, start a new period: the task drops
            // its schedule and checks at once. A switch that stays on moves only the network, and
            // the period - with the schedule - stands, so the next check uses the new network and
            // nothing checks at once.
            if !on || !request.as_ref().is_some_and(|request| request.on) {
                *period += 1;
            }
            if !on {
                // The known update is forgotten at once, under the same write lock: an answer a
                // check in flight publishes lands either before this (the task drops it by the
                // period) or after it (this clears it), never in between.
                published.send_replace(None);
            }
            *request = Some(Request {
                on,
                network: network.clone(),
            });
        });
    }

    /// The newer release the last successful check found, if any.
    pub fn available(&self) -> Option<Available> {
        self.available.borrow().clone()
    }

    /// Wakes when [`available`](Self::available) changes, like the blocklist loader's
    /// [`subscribe`](crate::blocklist::Blocklist::subscribe): a backend reads it to publish a new
    /// snapshot the moment an update is found or forgotten.
    pub fn subscribe(&self) -> watch::Receiver<Option<Available>> {
        self.available.clone()
    }
}

/// One on period of the checker: the period it belongs to, the network the checks go out on, when
/// the next one is due, and whether the period has run its first check yet (the at-once check of a
/// switch that just went on). A request that only moves the network keeps the period and the
/// deadline, so the new network is used by the next check and nothing checks at once; a newer
/// period replaces the schedule, and its first check runs at once.
struct Schedule {
    period: u64,
    network: Network,
    due: tokio::time::Instant,
    started: bool,
}

/// The checker's task: the schedule [`Checker::set`] asks for. An answer is applied only while the
/// period it started in is still the one in force - a newer period (the switch off, or off and on
/// again) arrived while the check ran - and a failed check is logged at info level with its reason
/// alone, keeping what was known and never retrying before the next interval. The task ends when
/// the handle's sender is dropped.
async fn run(
    exempt: Option<SocketAddr>,
    latest: String,
    interval: Duration,
    requests: watch::Receiver<(u64, Option<Request>)>,
    published: watch::Sender<Option<Available>>,
) {
    run_with(requests, published, interval, move |network| {
        let exempt = exempt;
        let latest = latest.clone();
        Box::pin(async move {
            let fetcher = Fetcher::for_run(network, exempt);
            check_with_at(&fetcher, &latest, running_version()).await
        })
    })
    .await
}

/// The checker's task, generic over the check: `check` takes the network a check goes out on and
/// answers with the newer release, or the reason there was none. A run passes the function that
/// calls [`check_with_at`]; the module tests pass a scripted one, so the paused clock is the only
/// clock and no socket is in the way. `interval` is how often the checks run while the switch is
/// on: [`INTERVAL`] in a run, a test's own spacing in an integration test that must watch a
/// second check.
async fn run_with<F>(
    mut requests: watch::Receiver<(u64, Option<Request>)>,
    published: watch::Sender<Option<Available>>,
    interval: Duration,
    check: F,
) where
    F: Fn(Network) -> CheckFuture + Send + 'static,
{
    let mut schedule: Option<Schedule> = None;
    loop {
        let (period, request) = requests.borrow_and_update().clone();
        let request = request.unwrap_or(Request {
            on: false,
            network: Network::default(),
        });
        if !request.on {
            // Off: no more checks. The known update is forgotten by `set` itself, in the same
            // locked step as this request, so there is nothing to publish here. The schedule, if
            // any, belongs to an older period and the next on request replaces it.
            if requests.changed().await.is_err() {
                return;
            }
            continue;
        }
        // On: a schedule belongs to a period. A schedule the task already holds for THIS period
        // can only have come from a request the period loop took for the next check, so it is
        // kept and only its network moves; any other schedule belongs to an older period - the
        // period loop below breaks out only on an off request or a newer period - and is
        // replaced, with the new period's first check running at once.
        match &mut schedule {
            Some(schedule) if schedule.period == period => schedule.network = request.network,
            _ => {
                schedule = Some(Schedule {
                    period,
                    network: request.network,
                    due: tokio::time::Instant::now(),
                    started: false,
                })
            }
        }
        // The on period: checks every INTERVAL, until a newer period takes the switch off or off
        // and on again, or the handle is dropped.
        loop {
            let due_now = {
                let Some(schedule) = schedule.as_ref() else {
                    break;
                };
                !schedule.started || tokio::time::Instant::now() >= schedule.due
            };
            if !due_now {
                // Wait for the deadline or for a newer request, whichever comes first. A request
                // that only moved the network keeps the period: it is taken for the next check
                // here, and the wait goes on.
                let due = schedule.as_ref().expect("the period is on").due;
                let moved = tokio::select! {
                    changed = requests.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let (period, request) = requests.borrow_and_update().clone();
                        match request {
                            Some(request) if request.on => {
                                let Some(schedule) = schedule.as_mut() else {
                                    break;
                                };
                                if schedule.period == period {
                                    schedule.network = request.network;
                                    continue;
                                }
                            }
                            _ => {}
                        }
                        true
                    }
                    _ = tokio::time::sleep_until(due) => false,
                };
                if moved {
                    break;
                }
            }
            // One check, under the network the period carries. The next one is due a full
            // interval after this one STARTS: the anchor is the start, not the answer, so a
            // check whose answer arrives after the clock jumped does not move the schedule.
            let started_period = schedule.as_ref().expect("the period is on").period;
            let started_at = tokio::time::Instant::now();
            let network = schedule.as_ref().expect("the period is on").network.clone();
            let outcome = check(network).await;
            let Some(schedule) = schedule.as_mut() else {
                break;
            };
            schedule.started = true;
            schedule.due = started_at + interval;
            // The answer is applied only while the period it started in is still the one in
            // force: a newer period (the switch off, or off and on again) arrived while the
            // check ran. The compare and the publish happen under one guard of the requests,
            // with no await between, so a `set` on another thread lands either before the
            // compare (the answer is dropped by the period) or after the publish (an off `set`
            // has already cleared what was known), never in between; the borrow is dropped
            // before the log call, so nothing is logged under the guard. A failed check keeps
            // what was known, said with its reason alone: the person is never shown an error,
            // and nothing retries before the next interval.
            let failed = {
                let current = requests.borrow();
                if current.0 != started_period {
                    None
                } else {
                    match outcome {
                        Ok(found) => {
                            published.send_replace(found);
                            None
                        }
                        Err(reason) => Some(reason),
                    }
                }
            };
            if let Some(reason) = failed {
                tracing::info!(reason = %reason, "the update check could not reach GitHub");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::{ProxySetting, ProxyType};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// One release answer: the keys this check reads, with the rest left to the caller.
    fn answer(tag: &str) -> String {
        format!(r#"{{"tag_name":"{tag}","html_url":"{RELEASES_PREFIX}tag/{tag}"}}"#)
    }

    /// A `0.10.0` is newer than a `0.9.9`, which a string comparison says the other way round: equal
    /// and older give `None`, a leading `v` is accepted, and build metadata on either side is dropped
    /// before the comparison.
    #[test]
    fn versions_compare_as_semver() {
        let newer = parse_release(answer("v0.10.0").as_bytes(), "0.9.9").expect("a newer release");
        assert_eq!(
            newer,
            Some(Available {
                version: "0.10.0".to_owned(),
                url: format!("{RELEASES_PREFIX}tag/v0.10.0"),
            }),
            "0.10.0 is newer than 0.9.9"
        );
        for (tag, running) in [
            ("v1.2.3", "1.2.3"),       // equal, and the `v` is accepted
            ("1.1.0", "1.2.3"),        // older
            ("1.2.3", "1.2.3+build7"), // build metadata on the running side is dropped
        ] {
            assert_eq!(
                parse_release(answer(tag).as_bytes(), running).expect("an answer"),
                None,
                "{tag} against {running} is not newer"
            );
        }
        // Build metadata on the tag side is dropped too, before the comparison and before printing.
        let built =
            parse_release(answer("1.3.0+build1").as_bytes(), "1.2.3").expect("a newer release");
        assert_eq!(
            built.map(|found| found.version),
            Some("1.3.0".to_owned()),
            "the version printed is the parsed one, without its build metadata"
        );
    }

    /// A draft, a prerelease and a tag with a prerelease part are all nothing newer, however new their
    /// version number is.
    #[test]
    fn drafts_and_prereleases_are_ignored() {
        for body in [
            r#"{"tag_name":"v9.0.0","draft":true}"#.to_owned(),
            r#"{"tag_name":"v9.0.0","prerelease":true}"#.to_owned(),
            r#"{"tag_name":"v9.0.0-rc1"}"#.to_owned(),
            // The flags off is not a reason to ignore.
            r#"{"tag_name":"v9.0.0","draft":false,"prerelease":false}"#.to_owned(),
        ] {
            let found = parse_release(body.as_bytes(), "1.0.0").expect("an answer");
            if body.contains("rc1") {
                assert_eq!(
                    found, None,
                    "a prerelease part in the tag is ignored: {body}"
                );
            } else if body.contains("true") {
                assert_eq!(found, None, "a draft or a prerelease is ignored: {body}");
            } else {
                assert!(found.is_some(), "the flags off leave the release: {body}");
            }
        }
    }

    /// A link that is not a plain release page becomes [`FALLBACK_URL`]: a look-alike host, a `..` in
    /// the path (spelled raw, percent-encoded, or with backslashes the parser reads as slashes), a
    /// query, a fragment, plain `http`, a login in the address, and a whitespace character the raw
    /// text carries. A format character (U+202E) is not whitespace and is not refused: the parser
    /// percent-encodes it, so the kept link is the encoded form and the raw character never travels
    /// (`the_link_kept_is_the_parsed_form`).
    #[test]
    fn a_link_elsewhere_is_replaced() {
        let mut cases: Vec<(String, String)> = Vec::new();
        for link in [
            "https://github.com.evil.example/featherbitplatform/featherbittorrent/releases/tag/v9.0.0",
            "https://github.com/featherbitplatform/featherbittorrent/releases/../../other",
            // The parser folds these into `..`, so the parsed form leaves the release path.
            "https://github.com/featherbitplatform/featherbittorrent/releases/%2e%2e/%2e%2e/%2e%2e/evil/evil/releases/download/v9/payload",
            "https://github.com/featherbitplatform/featherbittorrent/releases/..\\..\\..\\evil/x",
            // The parser folds these into a dot segment too, so the parsed form leaves the path.
            "https://github.com/featherbitplatform/featherbittorrent/releases/.%2e/x",
            "https://github.com/featherbitplatform/featherbittorrent/releases/%2E./x",
            "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0?ref=1",
            "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0#readme",
            "http://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0",
            "https://user:pass@github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0",
            "https://github.com/featherbitplatform/featherbittorrent/releases/ta\tg/v9.0.0",
            "https://github.com/featherbitplatform/featherbittorrent/releases/ta\ng/v9.0.0",
        ] {
            // The link goes into a JSON string, so the parser's own escapes carry the characters a
            // raw address may not: `\t`, `\n` and `\\` are written as JSON spells them.
            let escaped = link
                .replace('\\', "\\\\")
                .replace('\t', "\\t")
                .replace('\n', "\\n");
            cases.push((link.to_owned(), escaped));
        }
        for (link, escaped) in cases {
            let body = format!(r#"{{"tag_name":"v9.0.0","html_url":"{escaped}"}}"#);
            let found = parse_release(body.as_bytes(), "1.0.0")
                .unwrap_or_else(|problem| panic!("an answer: {problem}: {body}"));
            let kept = found.map(|found| found.url);
            assert_eq!(
                kept,
                Some(FALLBACK_URL.to_owned()),
                "{link} is not a plain release page"
            );
        }
        // Only a release's own page is kept: these five are under the releases directory and still
        // not a release's page - a download's asset, `new`, a tag page with something after the
        // tag, a tag page with an empty tag, and the directory itself - so each is the fallback,
        // the way the docs say nothing is downloaded.
        for link in [
            "https://github.com/featherbitplatform/featherbittorrent/releases/download/v9.9.9/x.dmg",
            "https://github.com/featherbitplatform/featherbittorrent/releases/new",
            "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.9.9/extra",
            "https://github.com/featherbitplatform/featherbittorrent/releases/tag/",
            "https://github.com/featherbitplatform/featherbittorrent/releases/",
        ] {
            let body = format!(r#"{{"tag_name":"v9.0.0","html_url":"{link}"}}"#);
            let found = parse_release(body.as_bytes(), "1.0.0").expect("an answer");
            assert_eq!(
                found.map(|found| found.url),
                Some(FALLBACK_URL.to_owned()),
                "only a release's own page is kept: {link}"
            );
        }
        // A character the parser percent-encodes is kept as the encoded form, never the raw text:
        // the raw character does not travel, which is what keeping the parsed form buys. The
        // mutation that returns the raw text fails this assertion (and the one in
        // `the_link_kept_is_the_parsed_form`), so it stays here as well as there.
        let encoded =
            "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0\u{200b}";
        let body = format!(r#"{{"tag_name":"v9.0.0","html_url":"{encoded}"}}"#);
        let found = parse_release(body.as_bytes(), "1.0.0").expect("an answer");
        let kept = found.map(|found| found.url);
        assert_eq!(
            kept,
            Some("https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0%E2%80%8B".to_owned()),
            "an encoded character comes back encoded, never raw: {kept:?}"
        );
        // No `html_url` at all is the same answer.
        let found = parse_release(br#"{"tag_name":"v9.0.0"}"#, "1.0.0").expect("an answer");
        assert_eq!(
            found.map(|found| found.url),
            Some(FALLBACK_URL.to_owned()),
            "a missing html_url is the fallback"
        );
    }

    /// The link kept is the parsed, normalised form: an address the parser percent-encodes comes back
    /// encoded and plain ASCII, never the raw text.
    #[test]
    fn the_link_kept_is_the_parsed_form() {
        // A non-ASCII character is not allowed in a path raw, so the parser writes it as its UTF-8
        // bytes in percent form; the kept link is that encoded form, not the text handed in. A
        // format character (U+202E) is one such: it is not whitespace, so it is not refused, and it
        // comes back encoded rather than travelling raw.
        let link = release_link(
            "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0\u{202e}evil",
        );
        assert_eq!(
            link,
            "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0%E2%80%AEevil",
            "a character the parser encodes comes back encoded"
        );
        assert!(link.is_ascii(), "the kept link is plain ASCII: {link}");
        // A link with a character the parser does not encode is kept as it is.
        let plain = "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0";
        assert_eq!(release_link(plain), plain, "a plain link is kept as it is");
    }

    /// A release's own page is kept as GitHub spelled it: the latest page, and one release's own
    /// page. Everything else under the releases directory is the fallback (the test above).
    #[test]
    fn plain_release_links_are_kept() {
        for link in [
            "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0",
            "https://github.com/featherbitplatform/featherbittorrent/releases/latest",
        ] {
            let body = format!(r#"{{"tag_name":"v9.0.0","html_url":"{link}"}}"#);
            let found = parse_release(body.as_bytes(), "1.0.0").expect("an answer");
            assert_eq!(
                found.map(|found| found.url),
                Some(link.to_owned()),
                "only a release's own page is kept: {link}"
            );
        }
    }

    /// Bad answers are errors, never panics: not JSON, no tag (even beside a draft flag), a tag that
    /// is not a version, a tag that is a number, and answers nested far deeper than anything to parse.
    #[test]
    fn bad_answers_are_errors_not_panics() {
        for body in [
            "not json at all".to_owned(),
            "{}".to_owned(),
            r#"{"draft":true}"#.to_owned(),
            r#"{"tag_name":"latest"}"#.to_owned(),
            r#"{"tag_name":7}"#.to_owned(),
            // 10 000 nested arrays: past any recursion the reader will do.
            format!("{}{}", "[[[[".repeat(10_000), "]]]]".repeat(10_000)),
        ] {
            assert!(
                parse_release(body.as_bytes(), "1.0.0").is_err(),
                "a bad answer is an error: {body:.40}"
            );
        }
        // A valid tag beside a key this check does not read, holding 10 000 nested arrays: the parse
        // answers (the deep key is none of its business), and never panics or overflows the stack.
        let found =
            parse_release(deep_answer().as_bytes(), "1.0.0").expect("a deep answer is not a panic");
        assert_eq!(
            found.map(|found| found.version),
            Some("9.0.0".to_owned()),
            "the deep key changes nothing about the release"
        );
    }

    /// A valid `tag_name` beside an `assets` key holding 10 000 nested arrays: a key this check does
    /// not read, at a depth past any recursion the reader will do.
    fn deep_answer() -> String {
        let nested = "[[[[".repeat(10_000) + &"]]]]".repeat(10_000);
        format!(r#"{{"tag_name":"v9.0.0","assets":{nested}}}"#)
    }

    /// The version shown is the parsed value printed again, build metadata dropped: a tag with metadata
    /// still parses, and what a person reads is `1.2.3` and never the raw tag.
    #[test]
    fn the_version_shown_is_printed_from_the_parsed_value() {
        let found = parse_release(answer("v1.2.3+build42").as_bytes(), "1.0.0")
            .expect("an answer")
            .expect("1.2.3 is newer than 1.0.0");
        assert_eq!(
            found.version, "1.2.3",
            "the version printed is the parsed one, never the raw tag"
        );
    }

    /// One check asks GitHub with the two headers and nothing else, under the check's own bounds.
    #[tokio::test]
    async fn check_asks_github_with_our_headers() {
        let asked: std::sync::Mutex<Option<(Url, Limits)>> = std::sync::Mutex::new(None);
        let body = answer("v9.9.9");
        let found = check("1.0.0", |url, limits| {
            *asked.lock().expect("the recorder") = Some((url, limits));
            async move { Ok(body.into_bytes()) }
        })
        .await
        .expect("the check answers");
        assert_eq!(
            found.map(|found| found.version),
            Some("9.9.9".to_owned()),
            "the answer is the release's"
        );
        let (url, limits) = asked
            .lock()
            .expect("the recorder")
            .take()
            .expect("it asked");
        assert_eq!(url.as_str(), LATEST_URL, "the check asks the fixed address");
        assert_eq!(
            limits.headers,
            headers(),
            "the two headers and nothing else"
        );
        assert_eq!(
            limits.max_bytes, MAX_BYTES,
            "the body cap is the check's own"
        );
        assert_eq!(limits.deadline, DEADLINE, "the deadline is the check's own");
        assert!(limits.https_only, "the check goes out over https only");
    }

    /// A failed fetch is the check's error, as the fetch worded it: nothing is retried here and no
    /// half-answer comes out of it.
    #[tokio::test]
    async fn a_failed_fetch_is_an_error() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let asks = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&asks);
        let failed = check("1.0.0", move |_url, _limits| {
            counter.fetch_add(1, Ordering::SeqCst);
            async { Err("offline".to_owned()) }
        })
        .await;
        assert_eq!(
            failed,
            Err("offline".to_owned()),
            "the fetch's reason is the check's error"
        );
        assert_eq!(asks.load(Ordering::SeqCst), 1, "the check asks once");
    }

    /// The scripted check the module tests drive the schedule with: a queue of answers (the last
    /// one repeats), a counter of calls, and for the held answer a `Notify` the test rings. No
    /// socket and no thread, so the paused clock is the only clock in these tests.
    #[derive(Clone)]
    struct Script {
        calls: Arc<AtomicUsize>,
        answers: Arc<std::sync::Mutex<Vec<Reply>>>,
    }

    /// What one call of the scripted check answers with.
    #[derive(Clone)]
    enum Reply {
        /// The answer, at once.
        Now(Result<Option<Available>, String>),
        /// The answer, but only once the `Notify` has been rung.
        Held(Result<Option<Available>, String>, Arc<tokio::sync::Notify>),
    }

    impl Script {
        fn new(answers: Vec<Reply>) -> Script {
            Script {
                calls: Arc::new(AtomicUsize::new(0)),
                answers: Arc::new(std::sync::Mutex::new(answers)),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        /// The check function: one call per check, the answers in order (the last one repeats).
        fn check(&self) -> impl Fn(Network) -> CheckFuture + 'static {
            let script = self.clone();
            move |_network: Network| {
                script.calls.fetch_add(1, Ordering::SeqCst);
                let reply = {
                    let mut answers = script.answers.lock().expect("the reply queue");
                    if answers.len() > 1 {
                        answers.remove(0)
                    } else {
                        answers[0].clone()
                    }
                };
                match reply {
                    Reply::Now(outcome) => Box::pin(async move { outcome }),
                    Reply::Held(outcome, notify) => Box::pin(async move {
                        notify.notified().await;
                        outcome
                    }),
                }
            }
        }
    }

    /// A checker driven by `script`: the handle and its task.
    fn start(script: &Script) -> (Checker, JoinHandle<()>) {
        let (requests, receiver) = watch::channel((0, None));
        let (published, available) = watch::channel(None);
        let task = tokio::spawn(run_with(
            receiver,
            published.clone(),
            INTERVAL,
            script.check(),
        ));
        (
            Checker {
                requests,
                published,
                available,
            },
            task,
        )
    }

    /// The answer a newer release gives: `9.0.0`, newer than any this workspace ships at.
    fn newer() -> Result<Option<Available>, String> {
        Ok(Some(Available {
            version: "9.0.0".to_owned(),
            url: format!("{RELEASES_PREFIX}tag/v9.0.0"),
        }))
    }

    /// Waits, by yielding, until the scripted check has been called `n` times. Bounded: a checker
    /// that never asks is a failure with a message, never a hung test.
    async fn wait_calls(script: &Script, n: usize) -> bool {
        for _ in 0..1000 {
            if script.calls() >= n {
                return true;
            }
            tokio::task::yield_now().await;
        }
        false
    }

    /// Waits, by yielding, until the checker knows an update, and answers with it.
    async fn wait_available(checker: &Checker) -> Option<Available> {
        for _ in 0..1000 {
            if let Some(found) = checker.available() {
                return Some(found);
            }
            tokio::task::yield_now().await;
        }
        None
    }

    /// Gives the checker's task a few turns of the runtime, so an answer it is about to publish or
    /// drop has been processed before the test judges it.
    async fn settle() {
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
    }

    /// Spawned and left off, two days pass and nothing is asked: the schedule runs only while the
    /// switch is on.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn off_means_no_request() {
        let script = Script::new(vec![Reply::Now(newer())]);
        let (checker, task) = start(&script);
        tokio::time::advance(INTERVAL * 2).await;
        assert_eq!(
            script.calls(),
            0,
            "a checker left off asks nothing, however long passes"
        );
        assert_eq!(checker.available(), None, "and knows nothing");
        drop(checker);
        task.abort();
        let _ = task.await;
    }

    /// An explicit off asks nothing either: the switch off is an answer of its own, and two
    /// intervals pass without a call.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn an_explicit_off_asks_nothing() {
        let script = Script::new(vec![Reply::Now(newer())]);
        let (checker, task) = start(&script);
        checker.set(false, Network::default());
        tokio::time::advance(INTERVAL * 2).await;
        assert_eq!(script.calls(), 0, "a checker switched off asks nothing");
        drop(checker);
        task.abort();
        let _ = task.await;
    }

    /// Switching off from on stops the daily requests: the off request ends the period while the
    /// task waits, and two intervals pass with no further call - the daily check an ignored off
    /// request would keep sending out never runs.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn switching_off_stops_the_daily_requests() {
        let script = Script::new(vec![Reply::Now(newer())]);
        let (checker, task) = start(&script);
        checker.set(true, Network::default());
        assert!(wait_calls(&script, 1).await, "switching on checks at once");
        checker.set(false, Network::default());
        tokio::time::advance(INTERVAL * 2).await;
        settle().await;
        assert_eq!(
            script.calls(),
            1,
            "a checker switched off from on asks nothing more"
        );
        drop(checker);
        task.abort();
        let _ = task.await;
    }

    /// One request right after `set(true)`, and the next only a full [`INTERVAL`] later: the
    /// schedule checks at once and then daily, and not before.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn switching_on_checks_at_once_then_daily() {
        let script = Script::new(vec![Reply::Now(newer())]);
        let (checker, task) = start(&script);
        checker.set(true, Network::default());
        assert!(wait_calls(&script, 1).await, "switching on checks at once");
        assert_eq!(
            script.calls(),
            1,
            "switching on checks at once, and only once"
        );
        // Inside the interval: nothing more.
        tokio::time::advance(INTERVAL - Duration::from_secs(60)).await;
        assert_eq!(
            script.calls(),
            1,
            "the second check is not before the interval is up"
        );
        // Past it: the daily check runs.
        tokio::time::advance(Duration::from_secs(120)).await;
        wait_calls(&script, 2).await;
        assert_eq!(script.calls(), 2, "then one check every interval");
        drop(checker);
        task.abort();
        let _ = task.await;
    }

    /// A newer release is known from the moment the check answers, and forgotten the moment the
    /// switch goes off.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_newer_release_is_known_until_switched_off() {
        let script = Script::new(vec![Reply::Now(newer())]);
        let (checker, task) = start(&script);
        checker.set(true, Network::default());
        assert!(wait_calls(&script, 1).await, "the check was asked");
        let found = wait_available(&checker)
            .await
            .expect("the checker never knew an update");
        assert_eq!(
            found.version, "9.0.0",
            "the newer release is the parsed one: {found:?}"
        );
        assert_eq!(
            found.url,
            format!("{RELEASES_PREFIX}tag/v9.0.0"),
            "the link is the release page: {found:?}"
        );
        checker.set(false, Network::default());
        settle().await;
        assert_eq!(
            checker.available(),
            None,
            "switching off forgets a known update at once"
        );
        drop(checker);
        task.abort();
        let _ = task.await;
    }

    /// A check that fails keeps what the last successful one found: the answer an error gets is
    /// nothing changed, never nothing known.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_failed_check_keeps_what_was_known() {
        let script = Script::new(vec![
            Reply::Now(newer()),
            Reply::Now(Err("the server answered 500".to_owned())),
        ]);
        let (checker, task) = start(&script);
        checker.set(true, Network::default());
        assert!(wait_calls(&script, 1).await, "the first check was asked");
        assert!(
            wait_available(&checker).await.is_some(),
            "the first check's answer never reached the checker"
        );
        // The next interval's check is refused.
        tokio::time::advance(INTERVAL + Duration::from_secs(60)).await;
        wait_calls(&script, 2).await;
        settle().await;
        assert_eq!(
            checker.available().map(|found| found.version),
            Some("9.0.0".to_owned()),
            "a failed check keeps what was known"
        );
        drop(checker);
        task.abort();
        let _ = task.await;
    }

    /// A check that finishes after the switch went off sets nothing: its answer arrives under a
    /// period the newer request has already moved past, so it is dropped, and the published value
    /// never carried it.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_late_answer_after_switching_off_is_dropped() {
        let notify = Arc::new(tokio::sync::Notify::new());
        let script = Script::new(vec![Reply::Held(newer(), Arc::clone(&notify))]);
        let (checker, task) = start(&script);
        checker.set(true, Network::default());
        assert!(wait_calls(&script, 1).await, "the check was asked");
        // The switch goes off while the answer is still held, and the answer arrives after it.
        checker.set(false, Network::default());
        notify.notify_one();
        settle().await;
        assert_eq!(
            checker.available(),
            None,
            "the late answer is dropped: the switch went off while it ran"
        );
        drop(checker);
        task.abort();
        let _ = task.await;
    }

    /// Off then on while a check runs checks again at once: the two requests start a new period,
    /// the running check's period is past, and the new period's first check runs at once.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn off_then_on_during_a_check_checks_again_at_once() {
        let notify = Arc::new(tokio::sync::Notify::new());
        let script = Script::new(vec![
            Reply::Held(newer(), Arc::clone(&notify)),
            Reply::Now(newer()),
        ]);
        let (checker, task) = start(&script);
        checker.set(true, Network::default());
        assert!(wait_calls(&script, 1).await, "the first check was asked");
        // The check is in flight: off, then on again.
        checker.set(false, Network::default());
        checker.set(true, Network::default());
        notify.notify_one();
        settle().await;
        assert_eq!(script.calls(), 2, "off then on checks again at once");
        drop(checker);
        task.abort();
        let _ = task.await;
    }

    /// A network change during a check keeps the answer: a proxy or privacy save moves the network
    /// while a check runs, the period stands, and the answer the check brings is the one known.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_network_change_during_a_check_keeps_the_answer() {
        let notify = Arc::new(tokio::sync::Notify::new());
        let script = Script::new(vec![Reply::Held(newer(), Arc::clone(&notify))]);
        let (checker, task) = start(&script);
        checker.set(true, Network::default());
        assert!(wait_calls(&script, 1).await, "the check was asked");
        // The check is in flight and the network moves.
        checker.set(
            true,
            Network {
                proxy: Some(ProxySetting {
                    kind: ProxyType::Http,
                    host: "proxy.lan".to_owned(),
                    port: 3128,
                    username: None,
                    password: None,
                }),
                ..Network::default()
            },
        );
        notify.notify_one();
        settle().await;
        assert_eq!(
            checker.available().map(|found| found.version),
            Some("9.0.0".to_owned()),
            "a network change keeps the answer"
        );
        drop(checker);
        task.abort();
        let _ = task.await;
    }

    /// A remote server's link that is not a plain release page becomes the fallback, and a plain
    /// release page is kept as the server spelled it.
    #[test]
    fn a_remote_servers_link_elsewhere_is_replaced() {
        let replaced = cleaned(UpdatesView {
            check: None,
            version: "1.0.0".to_owned(),
            available: Some(Available {
                version: "9.0.0".to_owned(),
                url: "https://example.com/elsewhere".to_owned(),
            }),
        });
        let found = replaced.available.expect("the notice stays");
        assert_eq!(
            found.url, FALLBACK_URL,
            "a link elsewhere is replaced: {found:?}"
        );
        let kept = cleaned(UpdatesView {
            check: None,
            version: "1.0.0".to_owned(),
            available: Some(Available {
                version: "9.0.0".to_owned(),
                url: format!("{RELEASES_PREFIX}tag/v9.0.0"),
            }),
        });
        assert_eq!(
            kept.available.map(|found| found.url),
            Some(format!("{RELEASES_PREFIX}tag/v9.0.0")),
            "a plain release page is kept"
        );
    }

    /// A remote server's version is printed from the parsed value: one that does not parse drops the
    /// notice and empties the section's version, and a parseable one comes back printed again.
    #[test]
    fn a_remote_servers_version_is_printed_from_the_parsed_value() {
        let dropped = cleaned(UpdatesView {
            check: Some(true),
            version: "9.0.0\u{1b}[31m".to_owned(),
            available: Some(Available {
                version: "9.0.0\u{1b}[31m".to_owned(),
                url: format!("{RELEASES_PREFIX}tag/v9.0.0"),
            }),
        });
        assert_eq!(
            dropped.available, None,
            "an available version that does not parse drops the notice"
        );
        assert_eq!(
            dropped.version, "",
            "a version that does not parse becomes the empty string"
        );
        assert_eq!(dropped.check, Some(true), "the switch travels as it is");
        let printed = cleaned(UpdatesView {
            check: None,
            version: "9.0.0".to_owned(),
            available: Some(Available {
                version: "9.0.0".to_owned(),
                url: "https://example.com/x".to_owned(),
            }),
        });
        assert_eq!(
            printed.available.map(|found| found.version),
            Some("9.0.0".to_owned()),
            "a parseable version is printed from the parsed value"
        );
        // A prerelease version is not one this product would show: the notice drops, as one that
        // does not parse does.
        let prerelease = cleaned(UpdatesView {
            check: None,
            version: "9.0.0-rc1".to_owned(),
            available: Some(Available {
                version: "9.0.0-rc1".to_owned(),
                url: format!("{RELEASES_PREFIX}tag/v9.0.0-rc1"),
            }),
        });
        assert_eq!(
            prerelease.available, None,
            "a prerelease version drops the notice"
        );
        assert_eq!(
            prerelease.version, "",
            "a prerelease version is not shown either"
        );
        // Build metadata is dropped from what is printed, as the check's own parse drops it.
        let built = cleaned(UpdatesView {
            check: None,
            version: "9.0.0+build7".to_owned(),
            available: Some(Available {
                version: "9.0.0+build7".to_owned(),
                url: format!("{RELEASES_PREFIX}tag/v9.0.0"),
            }),
        });
        assert_eq!(
            built.available.map(|found| found.version),
            Some("9.0.0".to_owned()),
            "the build metadata is dropped from the printed version"
        );
        // A version longer than the bound is not one this product would show, however it parses.
        let long = cleaned(UpdatesView {
            check: None,
            version: "9.0.0".to_owned(),
            available: Some(Available {
                version: format!("9.0.0+{}", "x".repeat(MAX_CLEANED_VERSION_CHARS)),
                url: format!("{RELEASES_PREFIX}tag/v9.0.0"),
            }),
        });
        assert_eq!(
            long.available, None,
            "a version over the bound drops the notice"
        );
        // A link longer than the bound becomes the fallback.
        let long_link = cleaned(UpdatesView {
            check: None,
            version: "9.0.0".to_owned(),
            available: Some(Available {
                version: "9.0.0".to_owned(),
                url: format!("{}{}", RELEASES_PREFIX, "x".repeat(MAX_CLEANED_LINK_CHARS)),
            }),
        });
        assert_eq!(
            long_link.available.map(|found| found.url),
            Some(FALLBACK_URL.to_owned()),
            "a link over the bound becomes the fallback"
        );
    }
}
