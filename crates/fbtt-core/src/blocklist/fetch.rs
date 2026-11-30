//! Fetching a blocklist from a web address a person typed, from a process that may be a server: the
//! fetch must not become a way to reach what that server can reach and the person cannot (SSRF), must
//! not leave the proxy or the interface the person set, and must not read or hold without bound.
//!
//! The mechanisms, each where it lives:
//! - **Names.** Without a proxy, the HTTP client dials only addresses its own resolver (`Judged`)
//!   handed it, and that resolver drops every answer that is not a public unicast address (loopback,
//!   private, link-local, unique-local, CGNAT, unspecified, multicast, documentation, benchmarking and
//!   reserved ranges, with an IPv4-mapped IPv6 address judged as the IPv4 address it maps). The judgement
//!   is inside the lookup the connection is made from, so there is no second lookup a name could answer
//!   differently (no rebinding window), and a redirect to a name goes through the same resolver.
//! - **Literal addresses.** An address written in the URL never reaches a resolver, so it is judged
//!   before the request (`Rules::literal`) and again on every redirect hop by the client's redirect
//!   policy, which also refuses a scheme other than `http` or `https`, a login in the URL and a sixth hop.
//! - **A proxy.** The client has no proxy but the one set (`no_proxy()` first, so no system proxy), for
//!   every scheme: SOCKS5 with the name resolved by the proxy (`socks5h`), or HTTP. Its URL is checked to
//!   parse the way the client will parse it, because a proxy URL the client could not read would leave it
//!   with no proxy at all. The resolver then answers only the proxy's own name: a destination name never
//!   resolves locally, so a connection that went direct could not even find its address. Literal
//!   destinations are still judged.
//! - **An interface.** The client is bound to one of its addresses (`local_address`), and the resolver
//!   and the literal check keep to that address's family, since the client binds only connections of
//!   the bound family. An interface that is set and missing fails the fetch.
//! - **`--offline`.** Nothing leaves loopback: every fetch fails, except to the one address a test
//!   allowed (`Fetcher::allowing`, `test-support` only).
//! - **Bounds.** [`FETCH_DEADLINE`] around the whole fetch including the body, which is read chunk by
//!   chunk and refused at [`MAX_SOURCE_BYTES`] whatever `Content-Length` said.

use std::error::Error as StdError;
use std::fmt;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect;

use crate::interfaces::Binding;
use crate::proxy::{ProxySetting, ProxyType};

/// The most bytes a blocklist source may be, read from a file or a web address: 64 MiB.
pub const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;
/// How long one fetch may take, the body included.
pub const FETCH_DEADLINE: Duration = Duration::from_secs(60);
/// How many redirects one fetch follows.
pub const MAX_REDIRECTS: usize = 5;

/// What the fetch says when it is refused an address.
const NOT_PUBLIC: &str = "the address is not a public one";
/// What the fetch says when a name has no address it may use.
const NO_PUBLIC_ADDRESS: &str = "the name has no public address";
/// What the fetch says under `--offline`.
const OFFLINE: &str = "this run is offline";

/// How the fetch may reach the network: the run's proxy, its interface binding and `--offline`, as
/// the engine has them.
#[derive(Debug, Clone, Default)]
pub struct Network {
    /// The proxy every connection goes through, when one is set.
    pub proxy: Option<ProxySetting>,
    /// The interface traffic is bound to.
    pub binding: Binding,
    /// `serve --offline`: nothing leaves loopback.
    pub offline: bool,
}

/// Where a name's addresses come from: the system's resolver in a run, a double in a test.
pub trait Lookup: Send + Sync + 'static {
    /// The addresses `host` has.
    fn lookup(&self, host: &str) -> Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>>;
}

/// The system's resolver, on the blocking pool (tokio's `lookup_host`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemLookup;

impl Lookup for SystemLookup {
    fn lookup(&self, host: &str) -> Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>> {
        let host = host.to_owned();
        Box::pin(async move {
            Ok(tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .map(|addr| addr.ip())
                .collect())
        })
    }
}

/// A refusal of this fetch's own, carried through the HTTP client's errors so it reaches the person as
/// it was worded.
#[derive(Debug, Clone)]
pub struct Refused(String);

impl fmt::Display for Refused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl StdError for Refused {}

fn refused(text: &str) -> Refused {
    Refused(text.to_owned())
}

/// Whether `ip` is a public unicast address: what a fetch without a proxy may connect to. An
/// IPv4-mapped IPv6 address is judged as its IPv4 address; NAT64 and 6to4 addresses by the IPv4
/// address they carry.
pub fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0                                    // this network
        || a == 10                              // private
        || (a == 100 && (64..128).contains(&b)) // CGNAT 100.64/10
        || a == 127                             // loopback
        || (a == 169 && b == 254)               // link-local
        || (a == 172 && (16..32).contains(&b))  // private
        || (a == 192 && b == 0 && c == 0)       // IETF protocol assignments
        || (a == 192 && b == 0 && c == 2)       // documentation
        || (a == 192 && b == 88 && c == 99)     // 6to4 relay anycast
        || (a == 192 && b == 168)               // private
        || (a == 198 && (b == 18 || b == 19))   // benchmarking
        || (a == 198 && b == 51 && c == 100)    // documentation
        || (a == 203 && b == 0 && c == 113)     // documentation
        || a >= 224) // multicast, reserved, broadcast
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    // NAT64 (64:ff9b::/96) carries an IPv4 address in its last 32 bits.
    if segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        let [.., hi, lo] = segments;
        return is_public_v4(Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo)));
    }
    // 6to4 (2002::/16) carries one in bits 16 to 48.
    if segments[0] == 0x2002 {
        return is_public_v4(Ipv4Addr::from(
            (u32::from(segments[1]) << 16) | u32::from(segments[2]),
        ));
    }
    // Global unicast is 2000::/3; inside it, what is not public.
    (segments[0] & 0xe000) == 0x2000
        && !((segments[0] == 0x2001 && segments[1] < 0x0200) // IETF protocol assignments, Teredo
            || (segments[0] == 0x2001 && segments[1] == 0x0db8) // documentation
            || (segments[0] & 0xfff0) == 0x3ff0) // documentation 3fff::/20
}

/// Which family the bound address is: the only family a bound client binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    V4,
    V6,
}

fn family(ip: IpAddr) -> Family {
    match ip.to_canonical() {
        IpAddr::V4(_) => Family::V4,
        IpAddr::V6(_) => Family::V6,
    }
}

/// What one fetch may connect to.
#[derive(Debug, Clone)]
struct Rules {
    /// The one non-public socket address a test allowed.
    exempt: Option<SocketAddr>,
    /// `--offline`.
    offline: bool,
    /// The proxy's host when one is set: the only name the resolver answers then.
    proxy_host: Option<String>,
    /// The family of the bound address, when the fetch is bound.
    family: Option<Family>,
}

impl Rules {
    /// Whether a literal destination `ip:port` may be connected to (directly or through the proxy).
    fn literal(&self, ip: IpAddr, port: u16) -> Result<(), Refused> {
        let ip = ip.to_canonical();
        if self
            .exempt
            .is_some_and(|exempt| exempt.ip().to_canonical() == ip && exempt.port() == port)
        {
            return Ok(());
        }
        if self.offline {
            return Err(refused(OFFLINE));
        }
        if !is_public(ip) {
            return Err(refused(NOT_PUBLIC));
        }
        // Through a proxy the proxy connects, so the bound family is the proxy's, not this address's.
        if self.proxy_host.is_none() && self.family.is_some_and(|wanted| wanted != family(ip)) {
            return Err(refused(
                "the address cannot be reached from the network interface",
            ));
        }
        Ok(())
    }

    /// The host of `url` as a literal address, judged; `Ok` for a name (the resolver judges those),
    /// except under `--offline`, where no name is looked up at all.
    fn url(&self, url: &Url) -> Result<(), Refused> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(refused("the address is not an http or https one"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(refused("the address carries a login"));
        }
        let port = url.port_or_known_default().unwrap_or(80);
        match url.host() {
            Some(url::Host::Ipv4(v4)) => self.literal(IpAddr::V4(v4), port),
            Some(url::Host::Ipv6(v6)) => self.literal(IpAddr::V6(v6), port),
            Some(url::Host::Domain(_)) if self.offline => Err(refused(OFFLINE)),
            Some(url::Host::Domain(_)) => Ok(()),
            None => Err(refused("the address names no host")),
        }
    }

    /// Whether the resolver may hand the client `ip`.
    fn answer(&self, ip: IpAddr) -> bool {
        let family_ok = self.family.is_none_or(|wanted| wanted == family(ip));
        // With a proxy the only name looked up is the proxy's own, which may well be on this network.
        family_ok && (self.proxy_host.is_some() || is_public(ip))
    }
}

/// The resolver the client dials with: it looks a name up once and hands the client only the answers
/// [`Rules::answer`] allows, so what is judged is exactly what is dialled.
struct Judged {
    lookup: Arc<dyn Lookup>,
    rules: Rules,
}

impl Resolve for Judged {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let rules = self.rules.clone();
        let lookup = Arc::clone(&self.lookup);
        Box::pin(async move {
            if rules.offline {
                return Err(Box::new(refused(OFFLINE)) as Box<dyn StdError + Send + Sync>);
            }
            if let Some(proxy_host) = &rules.proxy_host
                && !proxy_host.eq_ignore_ascii_case(&host)
            {
                // With a proxy set, destination names are the proxy's to resolve. A name asked for
                // here would be a connection about to go around the proxy.
                return Err(Box::new(refused("only the proxy may look a name up"))
                    as Box<dyn StdError + Send + Sync>);
            }
            let answers = lookup.lookup(&host).await?;
            let kept: Vec<SocketAddr> = answers
                .into_iter()
                .filter(|ip| rules.answer(*ip))
                .map(|ip| SocketAddr::new(ip, 0))
                .collect();
            if kept.is_empty() {
                return Err(Box::new(refused(NO_PUBLIC_ADDRESS)) as Box<dyn StdError + Send + Sync>);
            }
            Ok(Box::new(kept.into_iter()) as Addrs)
        })
    }
}

/// Fetches one blocklist from a web address, by the rules this module's documentation lists.
#[derive(Clone)]
pub struct Fetcher {
    network: Network,
    exempt: Option<SocketAddr>,
    lookup: Arc<dyn Lookup>,
}

impl fmt::Debug for Fetcher {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Fetcher")
            .field("network", &self.network)
            .field("exempt", &self.exempt)
            .finish_non_exhaustive()
    }
}

impl Fetcher {
    /// The fetcher a run uses: public addresses only, through the system's resolver.
    pub fn new(network: Network) -> Fetcher {
        Fetcher {
            network,
            exempt: None,
            lookup: Arc::new(SystemLookup),
        }
    }

    /// A run's fetcher, with `exempt` allowed although it is not public when it is `Some`. Only a run
    /// whose options were made with the test constructor has one (see
    /// [`crate::EngineOptions::blocklist_exempt`]).
    pub(crate) fn for_run(network: Network, exempt: Option<SocketAddr>) -> Fetcher {
        Fetcher {
            exempt,
            ..Fetcher::new(network)
        }
    }

    /// The same fetcher, also allowing `addr` (an address and a port, such as a test's loopback
    /// server) although it is not public. Needs the `test-support` feature.
    #[cfg(any(test, feature = "test-support"))]
    pub fn allowing(mut self, addr: SocketAddr) -> Fetcher {
        self.exempt = Some(addr);
        self
    }

    /// The same fetcher with names looked up through `lookup` (a test's resolver double). Needs the
    /// `test-support` feature.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_lookup(mut self, lookup: Arc<dyn Lookup>) -> Fetcher {
        self.lookup = lookup;
        self
    }

    /// Fetches `url`: the body, at most [`MAX_SOURCE_BYTES`], within [`FETCH_DEADLINE`]. The `Err` is
    /// the reason, one display-safe phrase with no login in it.
    pub async fn fetch(&self, url: &Url) -> Result<Vec<u8>, String> {
        match tokio::time::timeout(FETCH_DEADLINE, self.fetch_unbounded_in_time(url)).await {
            Ok(fetched) => {
                fetched.map_err(|reason| fbt::display_safe(&reason, fbt::MAX_DISPLAY_CHARS))
            }
            Err(_) => Err(format!(
                "it took longer than {} seconds",
                FETCH_DEADLINE.as_secs()
            )),
        }
    }

    async fn fetch_unbounded_in_time(&self, url: &Url) -> Result<Vec<u8>, String> {
        let rules = self.rules()?;
        rules.url(url).map_err(|refusal| refusal.0)?;
        let client = self.client(&rules)?;
        let mut response = client
            .get(url.clone())
            .send()
            .await
            .map_err(|error| self.reason(&error))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("the server answered {}", status.as_u16()));
        }
        if response
            .content_length()
            .is_some_and(|length| length > MAX_SOURCE_BYTES)
        {
            return Err(too_large());
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| self.reason(&error))?
        {
            if (body.len() as u64).saturating_add(chunk.len() as u64) > MAX_SOURCE_BYTES {
                return Err(too_large());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    /// The rules for this fetch's network, or why it cannot be made at all.
    fn rules(&self) -> Result<Rules, String> {
        let bound = self.bound_address()?;
        let proxy = self.proxy();
        Ok(Rules {
            exempt: self.exempt,
            offline: self.network.offline,
            proxy_host: proxy.map(|proxy| unbracketed(&proxy.host).to_owned()),
            family: bound.map(family),
        })
    }

    /// The proxy this fetch goes through: the run's, when one is set and the run is not offline.
    /// `--offline` keeps every socket on loopback, and a proxy is a way off it.
    fn proxy(&self) -> Option<&ProxySetting> {
        self.network
            .proxy
            .as_ref()
            .filter(|proxy| proxy.is_set() && !self.network.offline)
    }

    /// The address the client is bound to: the binding's first IPv4 address, or its first IPv6 one,
    /// `None` with no interface set. An interface that is set and has no address fails the fetch.
    fn bound_address(&self) -> Result<Option<IpAddr>, String> {
        let binding = &self.network.binding;
        let Some(name) = binding.name.as_deref() else {
            return Ok(None);
        };
        if self.network.offline {
            // Offline, the engine itself is on loopback whatever the interface; so is this fetch.
            return Ok(None);
        }
        let first = |v4: bool| {
            binding
                .addresses
                .iter()
                .copied()
                .find(|ip| ip.to_canonical().is_ipv4() == v4)
        };
        match first(true).or_else(|| first(false)) {
            Some(ip) => Ok(Some(ip)),
            None => Err(format!(
                "the network interface {} is not up",
                fbt::display_safe(name, fbt::MAX_DISPLAY_CHARS)
            )),
        }
    }

    /// The HTTP client for one fetch.
    fn client(&self, rules: &Rules) -> Result<reqwest::Client, String> {
        let redirects = rules.clone();
        let policy = redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() > MAX_REDIRECTS {
                return attempt.error(refused("it redirected more than 5 times"));
            }
            match redirects.url(attempt.url()) {
                Ok(()) => attempt.follow(),
                Err(refusal) => attempt.error(refusal),
            }
        });
        let mut builder = reqwest::Client::builder()
            // No system proxy, ever: the only proxy is the one set below.
            .no_proxy()
            .redirect(policy)
            .dns_resolver(Arc::new(Judged {
                lookup: Arc::clone(&self.lookup),
                rules: rules.clone(),
            }))
            .timeout(FETCH_DEADLINE)
            .referer(false)
            .user_agent("featherbittorrent");
        if let Some(local) = self.bound_address()? {
            builder = builder.local_address(local);
        }
        if let Some(proxy) = self.proxy() {
            let proxy_url = proxy_url(proxy)?;
            if let Some(local) = self.bound_address()?
                && let Ok(proxy_ip) = unbracketed(&proxy.host).parse::<IpAddr>()
                && family(proxy_ip) != family(local)
            {
                return Err("the proxy cannot be reached from the network interface".to_owned());
            }
            let proxy = reqwest::Proxy::all(proxy_url)
                .map_err(|_| "the proxy setting cannot be used".to_owned())?;
            builder = builder.proxy(proxy);
        }
        builder
            .build()
            .map_err(|_| "the download could not be set up".to_owned())
    }

    /// The reason a request failed, in one phrase: a refusal of this module's as it was worded, a
    /// timeout as the deadline, otherwise what failed and the innermost cause, with the proxy's login
    /// taken out.
    fn reason(&self, error: &reqwest::Error) -> String {
        let mut cause: Option<&(dyn StdError + 'static)> = Some(error);
        let mut innermost = String::new();
        while let Some(current) = cause {
            if let Some(refusal) = current.downcast_ref::<Refused>() {
                return refusal.0.clone();
            }
            innermost = current.to_string();
            cause = current.source();
        }
        if error.is_timeout() {
            return format!("it took longer than {} seconds", FETCH_DEADLINE.as_secs());
        }
        if let Some(proxy) = &self.network.proxy {
            for secret in [proxy.username.as_deref(), proxy.password.as_deref()]
                .into_iter()
                .flatten()
                .filter(|secret| !secret.is_empty())
            {
                innermost = innermost.replace(secret, "<redacted>");
            }
        }
        if error.is_connect() && self.proxy().is_some() {
            format!("the proxy could not be reached: {innermost}")
        } else if error.is_connect() {
            format!("the connection failed: {innermost}")
        } else {
            format!("the download failed: {innermost}")
        }
    }
}

fn too_large() -> String {
    format!("it is larger than {} MiB", MAX_SOURCE_BYTES / (1024 * 1024))
}

/// A host without one surrounding pair of brackets.
fn unbracketed(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host)
}

/// The proxy as the URL the client is handed: `socks5h://` (names resolved by the proxy) or
/// `http://`, with the login in it. Checked to parse the way the client parses it, with a scheme and an
/// authority, because a proxy URL the client cannot read would leave it with no proxy and connecting
/// directly.
fn proxy_url(proxy: &ProxySetting) -> Result<Url, String> {
    let scheme = match proxy.kind {
        ProxyType::Http => "http",
        // An unknown type never reaches a run (it is refused at load); were it to, it is still a proxy.
        ProxyType::Socks5 | ProxyType::Other(_) => "socks5h",
        ProxyType::None => return Err("the proxy setting cannot be used".to_owned()),
    };
    let host = unbracketed(&proxy.host);
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let mut url = Url::parse(&format!("{scheme}://{host}:{}", proxy.port))
        .map_err(|_| "the proxy setting cannot be used".to_owned())?;
    if let Some(user) = proxy.username.as_deref().filter(|user| !user.is_empty()) {
        url.set_username(user)
            .map_err(|()| "the proxy setting cannot be used".to_owned())?;
        url.set_password(proxy.password.as_deref().filter(|pass| !pass.is_empty()))
            .map_err(|()| "the proxy setting cannot be used".to_owned())?;
    }
    let parsed: axum::http::Uri = url
        .as_str()
        .parse()
        .map_err(|_| "the proxy setting cannot be used".to_owned())?;
    if parsed.scheme_str() != Some(scheme) || parsed.authority().is_none() {
        return Err("the proxy setting cannot be used".to_owned());
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    #[test]
    fn only_public_unicast_addresses_are_public() {
        for public in [
            "1.1.1.1",
            "93.184.216.34",
            "100.63.255.255",
            "100.128.0.0",
            "172.15.0.1",
            "2606:4700::1111",
            "::ffff:1.1.1.1",
            "64:ff9b::101:101",
            "2002:101:101::1",
        ] {
            assert!(is_public(ip(public)), "{public}");
        }
        for private in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "127.255.255.254",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.1",
            "192.0.2.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::127.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::1",
            "2001:db8::1",
            "2001::1",
            "3fff::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "100::1",
        ] {
            assert!(!is_public(ip(private)), "{private}");
        }
    }

    /// A resolver double that answers a public address on the first lookup and loopback on every one
    /// after it, counting the lookups.
    struct Rebinding(AtomicUsize);

    impl Lookup for Rebinding {
        fn lookup(
            &self,
            _host: &str,
        ) -> Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>> {
            let first = self.0.fetch_add(1, Ordering::SeqCst) == 0;
            Box::pin(async move {
                Ok(vec![if first {
                    "93.184.216.34".parse().expect("an address")
                } else {
                    "127.0.0.1".parse().expect("an address")
                }])
            })
        }
    }

    fn judged(lookup: Arc<dyn Lookup>) -> Judged {
        Judged {
            lookup,
            rules: Rules {
                exempt: None,
                offline: false,
                proxy_host: None,
                family: None,
            },
        }
    }

    /// DNS rebinding: a name that answers a public address and then loopback. Every answer the client
    /// is handed comes out of the one judged lookup it dials with, so the second answer is refused
    /// rather than dialled.
    #[tokio::test]
    async fn a_rebinding_name_is_judged_on_every_answer() {
        let lookup = Arc::new(Rebinding(AtomicUsize::new(0)));
        let resolver = judged(Arc::clone(&lookup) as Arc<dyn Lookup>);
        let first: Vec<SocketAddr> = resolver
            .resolve("rebind.example".parse().expect("a name"))
            .await
            .expect("the public answer is kept")
            .collect();
        assert_eq!(first, vec![SocketAddr::new(ip("93.184.216.34"), 0)]);
        let second = resolver
            .resolve("rebind.example".parse().expect("a name"))
            .await;
        let error = second.err().expect("the loopback answer is refused");
        assert_eq!(error.to_string(), NO_PUBLIC_ADDRESS);
        assert_eq!(lookup.0.load(Ordering::SeqCst), 2, "one lookup per resolve");
    }

    /// With a proxy set, the resolver answers the proxy's own name (on this network or not) and refuses
    /// any other: a destination name is the proxy's to resolve.
    #[tokio::test]
    async fn with_a_proxy_only_the_proxys_name_is_looked_up() {
        let mut resolver = judged(Arc::new(Rebinding(AtomicUsize::new(1))));
        resolver.rules.proxy_host = Some("Proxy.Lan".to_owned());
        let answers: Vec<SocketAddr> = resolver
            .resolve("proxy.lan".parse().expect("a name"))
            .await
            .expect("the proxy's name resolves")
            .collect();
        assert_eq!(answers, vec![SocketAddr::new(ip("127.0.0.1"), 0)]);
        let other = resolver
            .resolve("lists.example".parse().expect("a name"))
            .await;
        assert!(other.is_err());
    }

    /// A bound fetch keeps to the bound address's family: the other family's answers are dropped and its
    /// literal addresses refused, since the client binds only connections of its own family.
    #[test]
    fn a_bound_fetch_keeps_to_its_family() {
        let rules = Rules {
            exempt: None,
            offline: false,
            proxy_host: None,
            family: Some(Family::V4),
        };
        assert!(rules.answer(ip("1.1.1.1")));
        assert!(!rules.answer(ip("2606:4700::1111")));
        assert!(rules.literal(ip("1.1.1.1"), 80).is_ok());
        assert!(rules.literal(ip("2606:4700::1111"), 80).is_err());
    }

    #[test]
    fn a_redirect_rule_refuses_other_schemes_and_logins() {
        let rules = Rules {
            exempt: None,
            offline: false,
            proxy_host: None,
            family: None,
        };
        for bad in [
            "ftp://lists.example/list",
            "file:///etc/passwd",
            "http://user:pass@lists.example/list",
            "http://10.0.0.1/list",
            "http://[fe80::1]/list",
            "http://0x7f.1/list",
        ] {
            assert!(rules.url(&bad.parse().expect("a url")).is_err(), "{bad}");
        }
        assert!(
            rules
                .url(&"https://lists.example/list".parse().expect("a url"))
                .is_ok()
        );
        assert!(
            rules
                .url(&"http://1.1.1.1/list".parse().expect("a url"))
                .is_ok()
        );
    }

    #[test]
    fn the_proxy_url_carries_the_login_and_socks5h() {
        let proxy = ProxySetting {
            kind: ProxyType::Socks5,
            host: "[::1]".to_owned(),
            port: 1080,
            username: Some("us er".to_owned()),
            password: Some("p@ss:word".to_owned()),
        };
        let url = proxy_url(&proxy).expect("a usable proxy url");
        assert_eq!(url.scheme(), "socks5h");
        assert_eq!(url.host_str(), Some("[::1]"));
        assert_eq!(url.port(), Some(1080));
        assert_eq!(url.username(), "us%20er");
        assert_eq!(url.password(), Some("p%40ss%3Aword"));
    }
}
