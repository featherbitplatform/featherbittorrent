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

use std::future::Future;
use std::time::Duration;

use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::blocklist::fetch::{Fetcher, Limits};

/// The address the check asks: GitHub's latest release of this repository.
pub const LATEST_URL: &str =
    "https://api.github.com/repos/featherbitplatform/featherbittorrent/releases/latest";
/// The start of every release page a link is kept from.
pub const RELEASES_PREFIX: &str =
    "https://github.com/featherbitplatform/featherbittorrent/releases/";
/// The page a link is replaced with when the answer's `html_url` is not a plain release page.
pub const FALLBACK_URL: &str =
    "https://github.com/featherbitplatform/featherbittorrent/releases/latest";
/// How often the check runs while the switch is on: once a day.
pub const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long one check may take, the body included.
pub const DEADLINE: Duration = Duration::from_secs(15);
/// The most bytes of the answer a check reads: GitHub's release answer is a few kilobytes, so a
/// megabyte is room for a much bigger one and no room for an endless one.
pub const MAX_BYTES: u64 = 1024 * 1024;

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

/// The page to open for a link GitHub spelled: the link when it is a plain release page,
/// [`FALLBACK_URL`] for anything else.
///
/// A plain release page is https, the host exactly `github.com`, no query, no fragment, no login, no
/// control or whitespace character, and a path that is under [`RELEASES_PREFIX`] once the address has
/// been parsed. The last check runs on the PARSED form, because the parser - like every browser -
/// folds `%2e%2e` and `.%2e` into `..`, reads `\` as `/` for https, and percent-encodes what a path
/// may not carry raw; the raw text can hide all of it behind a prefix that looks right. The kept
/// link is therefore the parsed, normalised address, never the raw one, so what a person opens and
/// what the check judged are the same string.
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
        && url.as_str().starts_with(RELEASES_PREFIX);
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

/// What [`check`] says when its own address does not parse, which a constant address never does.
const LATEST_URL_BROKEN: &str = "the check has no address to ask";

/// The same check through a run's fetcher: the proxy, the interface binding and `--offline` as that
/// run has them.
pub async fn check_with(fetcher: &Fetcher, running: &str) -> Result<Option<Available>, String> {
    check(running, |url, limits| async move {
        fetcher.fetch_with(&url, &limits).await
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// A plain release page under [`RELEASES_PREFIX`] is kept as GitHub spelled it.
    #[test]
    fn plain_release_links_are_kept() {
        for link in [
            "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v9.0.0",
            "https://github.com/featherbitplatform/featherbittorrent/releases/9",
        ] {
            let body = format!(r#"{{"tag_name":"v9.0.0","html_url":"{link}"}}"#);
            let found = parse_release(body.as_bytes(), "1.0.0").expect("an answer");
            assert_eq!(
                found.map(|found| found.url),
                Some(link.to_owned()),
                "{link} is kept"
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
}
