//! Fetching a blocklist from a web address (stub).

use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;

use reqwest::Url;

use crate::interfaces::Binding;
use crate::proxy::ProxySetting;

/// How the fetch may reach the network: the run's proxy, its interface binding and `--offline`.
#[derive(Debug, Clone, Default)]
pub struct Network {
    /// The proxy every connection goes through, when one is set.
    pub proxy: Option<ProxySetting>,
    /// The interface traffic is bound to.
    pub binding: Binding,
    /// `serve --offline`: nothing leaves loopback.
    pub offline: bool,
}

/// Where a name's addresses come from.
pub trait Lookup: Send + Sync + 'static {
    /// The addresses `host` has.
    fn lookup(&self, host: &str) -> Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>>;
}

/// Fetches one blocklist.
#[derive(Clone)]
pub struct Fetcher {
    network: Network,
    exempt: Option<SocketAddr>,
    lookup: Option<Arc<dyn Lookup>>,
}

impl std::fmt::Debug for Fetcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fetcher").finish_non_exhaustive()
    }
}

impl Fetcher {
    /// A fetcher for `network`.
    pub fn new(network: Network) -> Fetcher {
        Fetcher {
            network,
            exempt: None,
            lookup: None,
        }
    }

    /// The same fetcher, also allowing `addr`. Test support only.
    #[cfg(any(test, feature = "test-support"))]
    pub fn allowing(mut self, addr: SocketAddr) -> Fetcher {
        self.exempt = Some(addr);
        self
    }

    /// The same fetcher with names looked up through `lookup`. Test support only.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_lookup(mut self, lookup: Arc<dyn Lookup>) -> Fetcher {
        self.lookup = Some(lookup);
        self
    }

    /// Fetches `url`.
    pub async fn fetch(&self, url: &Url) -> Result<Vec<u8>, String> {
        let _ = (url, &self.network, self.exempt, &self.lookup);
        Err("not yet".to_string())
    }
}
