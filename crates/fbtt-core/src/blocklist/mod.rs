//! The IP blocklist (stub).

pub mod fetch;
pub mod parse;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;

pub use fetch::{Fetcher, Network};
pub use parse::{Parsed, parse};

use crate::fs_list::Root;
use crate::settings::BlocklistState;

/// One load asked for.
#[derive(Debug, Clone)]
pub struct Request {
    /// Where the list comes from; `None` clears the filter.
    pub source: Option<String>,
    /// How a web address may be reached.
    pub network: Network,
}

/// How far the loader has got.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    /// The newest request answered.
    pub done: u64,
    /// The state that answer left.
    pub state: BlocklistState,
}

/// The handle on the loader task.
#[derive(Debug)]
pub struct Blocklist {
    requests: watch::Sender<(u64, Option<Request>)>,
    progress: watch::Receiver<Progress>,
}

impl Blocklist {
    /// Starts the loader for `session`.
    pub fn spawn(
        session: fbt::Session,
        roots: Option<Arc<[Root]>>,
        exempt: Option<SocketAddr>,
    ) -> (Blocklist, JoinHandle<()>) {
        let (requests, _rx) = watch::channel((0, None));
        let (_tx, progress) = watch::channel(Progress::default());
        let _ = (session, roots, exempt);
        (Blocklist { requests, progress }, tokio::spawn(async {}))
    }

    /// Asks for a load.
    pub fn request(&self, source: Option<String>, network: Network) -> u64 {
        let mut generation = 0;
        self.requests.send_modify(|value| {
            value.0 += 1;
            value.1 = Some(Request {
                source: source.clone(),
                network: network.clone(),
            });
            generation = value.0;
        });
        generation
    }

    /// The state now.
    pub fn state(&self) -> BlocklistState {
        self.progress.borrow().state.clone()
    }

    /// A receiver of the progress.
    pub fn subscribe(&self) -> watch::Receiver<Progress> {
        self.progress.clone()
    }

    /// Waits until `generation` is answered, at most `within`.
    pub async fn settled(&self, generation: u64, within: Duration) {
        let mut progress = self.progress.clone();
        let _ = tokio::time::timeout(within, progress.wait_for(|p| p.done >= generation)).await;
    }
}
