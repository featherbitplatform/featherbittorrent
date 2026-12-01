//! The IP blocklist: a list of address ranges, from a file or a web address, that the engine refuses
//! peers from. It replaces the engine's whole IP filter, so it and fbt-api's own
//! `PUT /api/v1/session/ip-filter` overwrite each other.
//!
//! A load reads the source ([`read_file`] or [`fetch::Fetcher`]), inflates it when its first two bytes
//! are gzip's ([`decode`]), parses it ([`parse::parse`]) and hands the filter to the engine. Every step
//! is bounded: [`fetch::MAX_SOURCE_BYTES`] read, [`MAX_INFLATED_BYTES`] inflated (counted while it
//! inflates, so a gzip bomb stops there), [`fbt::MAX_IP_FILTER_RANGES`] entries, a line of
//! [`parse::MAX_LINE_BYTES`], and [`fetch::FETCH_DEADLINE`] around the whole load. Reading a file,
//! inflating and parsing run on the blocking pool, one such stage at a time per loader (a semaphore with
//! one permit, the permit moved into the blocking closure), and each looks at its load's cancel flag as it
//! goes (every chunk read or inflated, every [`parse::LINES_PER_CANCEL_CHECK`] lines parsed). The flag is
//! set when the load ends, finished or dropped, so a cancelled load's blocking work stops promptly and a
//! newer load waits for it to end before starting its own.
//!
//! A load that fails, or finds no range, leaves the filter in force and sets
//! [`BlocklistState::problem`] to `Can't load the blocklist: <reason>`. Clearing the source sets an
//! empty filter and clears the state.
//!
//! Loads run on one task, [`Blocklist::spawn`], one at a time: a request is a generation number and a
//! source in a `watch` channel, so a newer request replaces one not yet started, and one that arrives
//! while a load runs cancels that load (it is dropped at its next await, and its blocking work stops at
//! its next look at the cancel flag and is thrown away). Results are applied in the order the requests were
//! made and only the newest is applied. The state, with the generation it answers, is published on a
//! second `watch` channel, which is how a backend learns the result.

pub mod fetch;
pub mod parse;

use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Url;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;

pub use fetch::{Fetcher, Network};
pub use parse::{Parsed, parse};

use crate::fs_list::{Root, inside_lexically, inside_resolved};
use crate::settings::{BlocklistState, SettingsProblem};

/// The most bytes a gzip list may inflate to: 64 MiB.
pub const MAX_INFLATED_BYTES: u64 = 64 * 1024 * 1024;
/// The longest source a setting may name, in characters.
pub const MAX_SOURCE_CHARS: usize = 4096;
/// gzip's magic: the first two bytes of every gzip member.
const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];
/// What a read, an inflate or a parse says when its load was cancelled. A cancelled load's result is
/// thrown away, so nobody reads this but a test.
pub const CANCELLED: &str = "the load was cancelled";
/// How much a capped read takes from its reader at a time, between two looks at the cancel flag.
const READ_CHUNK: usize = 64 * 1024;

/// Sets a load's cancel flag when the load ends, finished or dropped, so the blocking work it started
/// stops at its next look at the flag.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// A loader's blocking stage: reading a file, inflating and parsing go through it, one at a time.
#[derive(Debug, Clone)]
pub(crate) struct Stage {
    /// One permit: the blocking work that holds it is the only one this loader runs.
    permits: Arc<Semaphore>,
    /// How many blocking stages run now, and the most that ever ran at once.
    #[cfg(any(test, feature = "test-support"))]
    busy: Arc<Busy>,
}

/// The test-only count of a loader's blocking stages.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Default)]
struct Busy {
    now: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
}

/// One blocking stage counted in [`Busy`] while it lives.
#[cfg(any(test, feature = "test-support"))]
struct Entered(Arc<Busy>);

#[cfg(any(test, feature = "test-support"))]
impl Entered {
    fn new(busy: Arc<Busy>) -> Entered {
        let now = busy.now.fetch_add(1, Ordering::SeqCst) + 1;
        busy.peak.fetch_max(now, Ordering::SeqCst);
        Entered(busy)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for Entered {
    fn drop(&mut self) {
        self.0.now.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Stage {
    pub(crate) fn new() -> Stage {
        Stage {
            permits: Arc::new(Semaphore::new(1)),
            #[cfg(any(test, feature = "test-support"))]
            busy: Arc::default(),
        }
    }

    /// Runs `work` on the blocking pool once no other blocking stage of this loader runs; the permit
    /// moves into the closure and is let go only when `work` returns, even if the load that asked was
    /// dropped meanwhile. `Err` when the work could not run or panicked.
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, ()> {
        let permit = Arc::clone(&self.permits)
            .acquire_owned()
            .await
            .map_err(|_| ())?;
        #[cfg(any(test, feature = "test-support"))]
        let busy = Arc::clone(&self.busy);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            #[cfg(any(test, feature = "test-support"))]
            let _entered = Entered::new(busy);
            work()
        })
        .await
        .map_err(|_| ())
    }
}

/// Where a blocklist comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// An absolute file path.
    File(PathBuf),
    /// An `http` or `https` address, with no login in it.
    Web(Url),
}

impl Source {
    /// Reads a setting's source: an absolute file path, or an `http://` or `https://` address with a
    /// host and no user name or password. Anything else (a relative path, another scheme, a login in
    /// the address, a control character, an empty or over-long text) is
    /// [`SettingsProblem::BadBlocklistSource`].
    pub fn parse(text: &str) -> Result<Source, SettingsProblem> {
        if text.is_empty()
            || text.chars().count() > MAX_SOURCE_CHARS
            || text.chars().any(char::is_control)
        {
            return Err(SettingsProblem::BadBlocklistSource);
        }
        let web = ["http://", "https://"].iter().any(|scheme| {
            text.get(..scheme.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
        });
        if web {
            let url = Url::parse(text).map_err(|_| SettingsProblem::BadBlocklistSource)?;
            let ok = matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some_and(|host| !host.is_empty())
                && url.username().is_empty()
                && url.password().is_none();
            return if ok {
                Ok(Source::Web(url))
            } else {
                Err(SettingsProblem::BadBlocklistSource)
            };
        }
        if text.contains("://") {
            return Err(SettingsProblem::BadBlocklistSource);
        }
        let path = Path::new(text);
        if path.is_absolute() {
            Ok(Source::File(path.to_path_buf()))
        } else {
            Err(SettingsProblem::BadBlocklistSource)
        }
    }
}

/// One load asked for: the source (`None` clears the filter) and how a web address may be reached.
#[derive(Debug, Clone)]
pub struct Request {
    /// Where the list comes from; `None` clears the filter.
    pub source: Option<String>,
    /// How a web address may be reached: the run's proxy, interface binding and `--offline`.
    pub network: Network,
}

/// How far the loader has got: the newest request it answered and the state that left.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    /// The generation of the newest request answered (0: none yet).
    pub done: u64,
    /// The state after it.
    pub state: BlocklistState,
}

/// The handle on the loader task: where requests go and where its progress comes from.
#[derive(Debug)]
pub struct Blocklist {
    requests: watch::Sender<(u64, Option<Request>)>,
    progress: watch::Receiver<Progress>,
    /// The loader's blocking stage, kept here for the test-only counts.
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    stage: Stage,
}

impl Blocklist {
    /// Starts the loader for `session`. `roots` are a server's allowed folders, which a file source must
    /// be inside (`None` on a run that serves nobody); `exempt` is the test constructor's one allowed
    /// address ([`crate::EngineOptions::blocklist_exempt`]). The task ends when this handle is dropped;
    /// a run aborts and awaits it at shutdown, before the engine is saved.
    pub fn spawn(
        session: fbt::Session,
        roots: Option<Arc<[Root]>>,
        exempt: Option<SocketAddr>,
    ) -> (Blocklist, JoinHandle<()>) {
        let (requests, receiver) = watch::channel((0, None));
        let (published, progress) = watch::channel(Progress::default());
        let stage = Stage::new();
        let task = tokio::spawn(run(
            session,
            roots,
            exempt,
            stage.clone(),
            receiver,
            published,
        ));
        (
            Blocklist {
                requests,
                progress,
                stage,
            },
            task,
        )
    }

    /// How many of this loader's blocking stages run now. Needs the `test-support` feature.
    #[cfg(any(test, feature = "test-support"))]
    pub fn blocking_now(&self) -> usize {
        self.stage.busy.now.load(Ordering::SeqCst)
    }

    /// The most of this loader's blocking stages that ever ran at once. Needs the `test-support`
    /// feature.
    #[cfg(any(test, feature = "test-support"))]
    pub fn blocking_peak(&self) -> usize {
        self.stage.busy.peak.load(Ordering::SeqCst)
    }

    /// Asks for a load of `source` (`None`: clear the filter) and returns the request's generation,
    /// which [`Progress::done`] reaches once it is answered (or a newer one is).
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

    /// A receiver of every progress the loader publishes.
    pub fn subscribe(&self) -> watch::Receiver<Progress> {
        self.progress.clone()
    }

    /// Waits until request `generation` (or a newer one) is answered, for at most `within`.
    pub async fn settled(&self, generation: u64, within: Duration) {
        let mut progress = self.progress.clone();
        let _ = tokio::time::timeout(within, progress.wait_for(|p| p.done >= generation)).await;
    }
}

/// The loader task: one load at a time, the newest request winning.
async fn run(
    session: fbt::Session,
    roots: Option<Arc<[Root]>>,
    exempt: Option<SocketAddr>,
    stage: Stage,
    mut requests: watch::Receiver<(u64, Option<Request>)>,
    published: watch::Sender<Progress>,
) {
    let mut in_force = BlocklistState::default();
    if requests.changed().await.is_err() {
        return;
    }
    loop {
        let (generation, request) = requests.borrow_and_update().clone();
        if let Some(request) = request {
            let outcome = match request.source.as_deref() {
                None => None,
                Some(source) => {
                    let loading = load(source, &request.network, roots.as_deref(), exempt, &stage);
                    tokio::select! {
                        changed = requests.changed() => {
                            // A newer request: this load is dropped, and the newer one starts.
                            if changed.is_err() {
                                return;
                            }
                            continue;
                        }
                        loaded = loading => Some(loaded),
                    }
                }
            };
            match outcome {
                None => {
                    session.set_ip_filter(fbt::IpFilter::default()).await;
                    in_force = BlocklistState::default();
                }
                Some(Ok(parsed)) => {
                    let (ranges, skipped) = (parsed.ranges, parsed.skipped);
                    session.set_ip_filter(parsed.filter).await;
                    in_force = BlocklistState {
                        ranges,
                        skipped,
                        updated_unix: Some(now_unix()),
                        problem: None,
                    };
                }
                Some(Err(reason)) => {
                    let line = problem_line(&reason);
                    tracing::warn!("{line}");
                    in_force.problem = Some(line);
                }
            }
            published.send_replace(Progress {
                done: generation,
                state: in_force.clone(),
            });
        }
        if requests.changed().await.is_err() {
            return;
        }
    }
}

/// The line a failed load leaves in the state: `Can't load the blocklist: <reason>`, display-safe.
pub fn problem_line(reason: &str) -> String {
    fbt::display_safe(
        &format!("Can't load the blocklist: {reason}"),
        fbt::MAX_DISPLAY_CHARS,
    )
}

/// How the line a failed `Update now` is answered with starts.
const UPDATE_FAILED: &str = "The blocklist could not be updated: ";

/// The line a failed `Update now` is answered with on a remote connection: `reason` is already
/// display-safe, and the whole line is made so again, so the prefix cannot push it past the limit.
/// It starts the same way every time, so a screen that is also waiting on a save can tell this
/// refusal from the save's ([`is_update_failure`]).
pub fn update_failed(reason: &str) -> String {
    fbt::display_safe(&format!("{UPDATE_FAILED}{reason}"), fbt::MAX_DISPLAY_CHARS)
}

/// Whether `line` is [`update_failed`]'s.
pub fn is_update_failure(line: &str) -> bool {
    line.starts_with(UPDATE_FAILED)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// One load of `source`, within [`fetch::FETCH_DEADLINE`]: the list's filter, or the reason it could
/// not be had (a list with no range in it is a reason too). Its blocking work goes through `stage`, and
/// stops at its next look at the cancel flag once this future ends, finished or dropped.
pub(crate) async fn load(
    source: &str,
    network: &Network,
    roots: Option<&[Root]>,
    exempt: Option<SocketAddr>,
    stage: &Stage,
) -> Result<Parsed, String> {
    let cancel = Arc::new(AtomicBool::new(false));
    let _cancel_on_drop = CancelOnDrop(Arc::clone(&cancel));
    let loading = async {
        let bytes = match Source::parse(source).map_err(|problem| problem.message().to_owned())? {
            Source::File(path) => {
                let roots: Option<Vec<Root>> = roots.map(<[Root]>::to_vec);
                let cancel = Arc::clone(&cancel);
                stage
                    .run(move || read_file(&path, roots.as_deref(), &cancel))
                    .await
                    .map_err(|()| "the file could not be read".to_owned())??
            }
            Source::Web(url) => {
                Fetcher::for_run(network.clone(), exempt)
                    .fetch(&url)
                    .await?
            }
        };
        let cancel = Arc::clone(&cancel);
        stage
            .run(move || decode_and_parse(&bytes, &cancel))
            .await
            .map_err(|()| "the list could not be read".to_owned())?
    };
    match tokio::time::timeout(fetch::FETCH_DEADLINE, loading).await {
        Ok(loaded) => loaded.map_err(|reason| fbt::display_safe(&reason, fbt::MAX_DISPLAY_CHARS)),
        Err(_) => Err(format!(
            "it took longer than {} seconds",
            fetch::FETCH_DEADLINE.as_secs()
        )),
    }
}

/// Reads a blocklist file: a regular file, at most [`fetch::MAX_SOURCE_BYTES`]. With `roots` (a
/// server's allowed folders) it must be inside one of them as written and again once every link in its
/// path is followed, so a link inside the roots that leads out is refused. The name is looked at, then
/// opened without waiting, then the open file is asked what it is; under roots it must be the very file
/// that was looked at. What this does not catch: a folder above the file replaced by a link between the
/// resolve and the look (the look then follows it, so the identity matches), and a hard link inside the
/// roots to a file outside them, which no path can tell apart. On Windows the file is opened without
/// following a link at its last component, so a list kept as a cloud placeholder or another kind of
/// reparse point may not be read. A link swapped in at the last moment is refused after the open, not
/// before it, so the open itself still follows it once. Stops with [`CANCELLED`] once `cancel` is set.
/// Blocks: run it on the blocking pool.
pub fn read_file(
    path: &Path,
    roots: Option<&[Root]>,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let outside = || OUTSIDE_ROOTS.to_owned();
    let (target, confined) = match roots {
        Some(roots) => {
            if !inside_lexically(roots, path) {
                return Err(outside());
            }
            let canonical = path
                .canonicalize()
                .map_err(|problem| cannot_read(&problem))?;
            if !inside_resolved(roots, &canonical) {
                return Err(outside());
            }
            (canonical, true)
        }
        None => (path.to_path_buf(), false),
    };
    // The look. Under roots `target` is a resolved path, so a link at that name now was put there after
    // it was resolved: the name is looked at as itself. Without roots the path is the person's own and
    // may be a link to the list, so what it leads to is looked at.
    let looked_at = if confined {
        std::fs::symlink_metadata(&target)
    } else {
        std::fs::metadata(&target)
    }
    .map_err(|problem| cannot_read(&problem))?;
    if !looked_at.is_file() {
        return Err(NOT_REGULAR.to_owned());
    }
    #[cfg(feature = "test-support")]
    crate::downloads::test_support::before_read(&target);
    let file = open_without_waiting(&target, confined).map_err(|problem| cannot_read(&problem))?;
    // What was opened, whatever the name says now: a pipe or a folder swapped in is refused here.
    let opened = file.metadata().map_err(|problem| cannot_read(&problem))?;
    if !opened.is_file() {
        return Err(NOT_REGULAR.to_owned());
    }
    #[cfg(unix)]
    if confined {
        use std::os::unix::fs::MetadataExt as _;
        // The same file has the same device and inode. A link swapped in after the look opens as the
        // file it leads to, which is another one.
        if opened.dev() != looked_at.dev() || opened.ino() != looked_at.ino() {
            return Err(CHANGED.to_owned());
        }
    }
    read_capped(file, fetch::MAX_SOURCE_BYTES, cancel).map_err(|problem| match problem {
        Capped::Over => format!(
            "it is larger than {} MiB",
            fetch::MAX_SOURCE_BYTES / (1024 * 1024)
        ),
        Capped::Cancelled => CANCELLED.to_owned(),
        Capped::Io(problem) => cannot_read(&problem),
    })
}

/// Opens `target` for reading without ever waiting inside the open. On Unix the open carries
/// `O_NONBLOCK`: a name that became a pipe after it was looked at opens at once (and is then refused as
/// no regular file) instead of waiting for a writer; a regular file opens and reads as it does without
/// the flag. On Windows a confined open asks for the name itself (`FILE_FLAG_OPEN_REPARSE_POINT`), so a
/// link put there after the look is opened as a link and refused as no regular file. The same two
/// flags the watch folder opens its candidates with.
fn open_without_waiting(target: &Path, confined: bool) -> std::io::Result<std::fs::File> {
    let mut open = std::fs::File::options();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let _ = confined;
        open.custom_flags(crate::downloads::open_nonblock());
    }
    #[cfg(windows)]
    if confined {
        use std::os::windows::fs::OpenOptionsExt as _;
        open.custom_flags(0x0020_0000);
    }
    open.open(target)
}

/// Why a file a load was asked for is refused on a server: one clause of the load's own sentence
/// (`Can't load the blocklist: ...`), where the save's refusal has a sentence of its own.
const OUTSIDE_ROOTS: &str = "the file is outside the server's allowed folders";

/// What a load says of a path that is no regular file: a folder, a pipe, a device.
const NOT_REGULAR: &str = "it is not a regular file";
/// What a load says when the file that was opened is not the one that was looked at.
#[cfg(unix)]
const CHANGED: &str = "the file changed while it was being opened";

fn cannot_read(problem: &std::io::Error) -> String {
    format!("the file cannot be read: {problem}")
}

/// Why a capped read stopped.
#[derive(Debug)]
enum Capped {
    /// There was more than the cap.
    Over,
    /// The load was cancelled.
    Cancelled,
    /// The reader failed.
    Io(std::io::Error),
}

/// Reads at most `cap` bytes from `reader`; more than that is [`Capped::Over`], found by reading one
/// byte past the cap and no further. `cancel` is looked at before every chunk of [`READ_CHUNK`] bytes,
/// the first one included: once it is set the read stops with [`Capped::Cancelled`].
fn read_capped(mut reader: impl Read, cap: u64, cancel: &AtomicBool) -> Result<Vec<u8>, Capped> {
    let limit = cap.saturating_add(1);
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; READ_CHUNK];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Capped::Cancelled);
        }
        let room = limit.saturating_sub(bytes.len() as u64);
        if room == 0 {
            break;
        }
        let want = usize::try_from(room).map_or(READ_CHUNK, |room| room.min(READ_CHUNK));
        match reader.read(&mut chunk[..want]) {
            Ok(0) => break,
            Ok(read) => bytes.extend_from_slice(&chunk[..read]),
            Err(problem) if problem.kind() == std::io::ErrorKind::Interrupted => {}
            Err(problem) => return Err(Capped::Io(problem)),
        }
    }
    if bytes.len() as u64 > cap {
        return Err(Capped::Over);
    }
    Ok(bytes)
}

/// The list's bytes as text: inflated when they start with gzip's magic, at most
/// [`MAX_INFLATED_BYTES`] of output, counted while inflating; [`CANCELLED`] once `cancel` is set.
pub fn decode<'a>(
    bytes: &'a [u8],
    cancel: &AtomicBool,
) -> Result<std::borrow::Cow<'a, [u8]>, String> {
    if !bytes.starts_with(&GZIP_MAGIC) {
        return Ok(std::borrow::Cow::Borrowed(bytes));
    }
    let inflating = flate2::read::MultiGzDecoder::new(bytes);
    match read_capped(inflating, MAX_INFLATED_BYTES, cancel) {
        Ok(text) => Ok(std::borrow::Cow::Owned(text)),
        Err(Capped::Over) => Err(format!(
            "it expands to more than {} MiB",
            MAX_INFLATED_BYTES / (1024 * 1024)
        )),
        Err(Capped::Cancelled) => Err(CANCELLED.to_owned()),
        Err(Capped::Io(_)) => Err("it is not a gzip file that can be read".to_owned()),
    }
}

/// [`decode`] then [`parse::parse`], refusing a list with more than [`fbt::MAX_IP_FILTER_RANGES`]
/// entries or with none; [`CANCELLED`] once `cancel` is set. Blocks: run it on the blocking pool.
pub fn decode_and_parse(bytes: &[u8], cancel: &AtomicBool) -> Result<Parsed, String> {
    let text = decode(bytes, cancel)?;
    let (parsed, over) = parse::parse_capped(&text, fbt::MAX_IP_FILTER_RANGES, cancel)
        .map_err(|parse::Cancelled| CANCELLED.to_owned())?;
    if over {
        return Err(format!(
            "it has more than {} ranges",
            fbt::MAX_IP_FILTER_RANGES
        ));
    }
    if parsed.ranges == 0 {
        return Err("it has no address range in it".to_owned());
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_failure_is_told_by_how_it_starts() {
        assert_eq!(update_failed("x"), "The blocklist could not be updated: x");
        assert!(is_update_failure(&update_failed("x")));
        assert!(!is_update_failure(&problem_line("x")));
        assert!(!is_update_failure("Saved."));
    }

    #[test]
    fn a_long_update_failure_stays_within_the_display_limit() {
        let line = update_failed(&"x".repeat(fbt::MAX_DISPLAY_CHARS));
        assert!(
            line.chars().count() <= fbt::MAX_DISPLAY_CHARS,
            "the line is {} characters",
            line.chars().count()
        );
        assert!(
            line.starts_with("The blocklist could not be updated: "),
            "{line}"
        );
    }

    #[test]
    fn a_source_is_an_absolute_path_or_a_web_address() {
        let absolute = if cfg!(windows) {
            r"C:\lists\block.p2p"
        } else {
            "/srv/lists/block.p2p"
        };
        assert_eq!(
            Source::parse(absolute),
            Ok(Source::File(PathBuf::from(absolute)))
        );
        assert!(matches!(
            Source::parse("https://lists.example/block.gz"),
            Ok(Source::Web(_))
        ));
        assert!(matches!(
            Source::parse("HTTP://lists.example/block.gz"),
            Ok(Source::Web(_))
        ));
        for bad in [
            "",
            "block.p2p",
            "./block.p2p",
            "ftp://lists.example/block",
            "file:///etc/hosts",
            "http://user:secret@lists.example/block",
            "http://user@lists.example/block",
            "http://",
            "https://:443/list",
            "/srv/with\nnewline",
        ] {
            assert_eq!(
                Source::parse(bad),
                Err(SettingsProblem::BadBlocklistSource),
                "{bad:?}"
            );
        }
        assert_eq!(
            Source::parse(&format!("/{}", "a".repeat(MAX_SOURCE_CHARS))),
            Err(SettingsProblem::BadBlocklistSource)
        );
    }

    fn going() -> AtomicBool {
        AtomicBool::new(false)
    }

    #[test]
    fn a_read_stops_one_byte_past_the_cap() {
        assert_eq!(
            read_capped(&b"12345"[..], 5, &going()).expect("at the cap"),
            b"12345"
        );
        assert!(matches!(
            read_capped(&b"123456"[..], 5, &going()),
            Err(Capped::Over)
        ));
        // Over many chunks, too.
        let long = vec![b'x'; 3 * READ_CHUNK + 7];
        assert_eq!(
            read_capped(&long[..], long.len() as u64, &going())
                .expect("at the cap")
                .len(),
            long.len()
        );
        assert!(matches!(
            read_capped(&long[..], long.len() as u64 - 1, &going()),
            Err(Capped::Over)
        ));
    }

    #[test]
    fn a_broken_gzip_is_a_reason_not_a_panic() {
        assert_eq!(
            decode(&[0x1f, 0x8b, 0x08, 0x00, 0xff], &going()).err(),
            Some("it is not a gzip file that can be read".to_owned())
        );
        assert_eq!(
            decode(b"1.2.3.4\n", &going()).expect("plain text").as_ref(),
            b"1.2.3.4\n"
        );
    }

    /// With its load's cancel flag set, the capped reader (which reads files and inflates gzip) and the
    /// parser stop with the cancelled error before they take anything from their input.
    #[test]
    fn a_cancelled_load_stops_its_work() {
        let cancelled = AtomicBool::new(true);
        let mut input = std::io::Cursor::new(b"1.2.3.4\n".repeat(10_000));
        assert!(matches!(
            read_capped(&mut input, fetch::MAX_SOURCE_BYTES, &cancelled),
            Err(Capped::Cancelled)
        ));
        assert_eq!(input.position(), 0, "nothing was read");

        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gzip, &b"1.2.3.4\n".repeat(10_000)).expect("gzip in memory");
        let gzip = gzip.finish().expect("gzip in memory");
        assert_eq!(decode(&gzip, &cancelled).err(), Some(CANCELLED.to_owned()));
        assert_eq!(
            decode_and_parse(b"1.2.3.4\n", &cancelled).err(),
            Some(CANCELLED.to_owned())
        );
        assert!(
            parse::parse_capped(b"1.2.3.4\n", 10, &cancelled).is_err(),
            "the parse stops before its first line"
        );

        // Set midway, the read stops at its next chunk rather than at the end of the input.
        let flag = Arc::new(AtomicBool::new(false));
        let mut midway = SetsFlagAfterOneRead {
            flag: Arc::clone(&flag),
            reads: 0,
        };
        assert!(matches!(
            read_capped(&mut midway, u64::MAX - 1, &flag),
            Err(Capped::Cancelled)
        ));
        assert_eq!(midway.reads, 1);
    }

    /// An endless reader that sets the cancel flag on its first read.
    struct SetsFlagAfterOneRead {
        flag: Arc<AtomicBool>,
        reads: usize,
    }

    impl Read for SetsFlagAfterOneRead {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.reads += 1;
            self.flag.store(true, Ordering::SeqCst);
            buf.fill(b'#');
            Ok(buf.len())
        }
    }

    /// A list that was the agreed regular file at the look and a FIFO by the time the open runs is
    /// refused, not waited on.
    ///
    /// The read is asked from a thread of its own with a clock on the answer, because the bug this test
    /// is for is a read that never comes back: an ordinary read-mode open of a FIFO with no writer
    /// blocks until one appears, and the loader's one permit is held with it for the life of the
    /// process.
    #[cfg(all(unix, feature = "test-support"))]
    #[test]
    fn a_list_that_turned_into_a_pipe_is_refused_without_waiting() {
        use crate::downloads::test_support::{self as hooks, AtRead};
        use crate::scratch::ScratchDir;

        let dir = ScratchDir::new("blocklist_fifo_at_open");
        let path = dir.path().join("list.p2p");
        std::fs::write(&path, b"10.0.0.1\n").expect("write the list");
        hooks::when_the_watch_folder_reads(path.clone(), AtRead::SwapToFifo);

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let answer = read_file(&path, None, &going());
            let _ = tx.send(answer);
        });
        let answer = rx.recv_timeout(Duration::from_secs(10)).expect(
            "the read of a pipe answered inside 10 seconds instead of waiting inside the open for a \
             writer who may never come",
        );
        assert_eq!(answer, Err("it is not a regular file".to_owned()));
    }

    /// A link put where the list was - after the look that accepted it, before the open of it - is
    /// refused, and nothing is read from behind it. The name is inside the roots; what the link leads to
    /// is not.
    #[cfg(all(unix, feature = "test-support"))]
    #[test]
    fn a_link_swapped_in_under_the_roots_is_refused() {
        use crate::downloads::test_support::{self as hooks, AtRead};
        use crate::scratch::ScratchDir;

        let dir = ScratchDir::new("blocklist_link_under_roots");
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&root).expect("the allowed folder");
        std::fs::create_dir_all(&outside).expect("the folder beside it");
        let list = root.join("list.p2p");
        let secret = outside.join("secret.p2p");
        std::fs::write(&list, b"10.0.0.1\n").expect("write the list");
        std::fs::write(&secret, b"10.9.9.9\n").expect("write the file outside the roots");
        let roots = Root::prepare(std::slice::from_ref(&root)).expect("the root");
        let canonical = list.canonicalize().expect("it is there");
        hooks::when_the_watch_folder_reads(
            canonical,
            AtRead::SwapToSymlink {
                target: secret.clone(),
            },
        );

        assert_eq!(
            read_file(&list, Some(&roots), &going()),
            Err("the file changed while it was being opened".to_owned())
        );
        assert!(
            std::fs::symlink_metadata(&list)
                .expect("the name is still there")
                .file_type()
                .is_symlink(),
            "the swap happened, so the refusal is about it"
        );
    }

    /// Without roots the path is the person's own, so a link of theirs to the list they mean is read as
    /// what it leads to. This guards the other direction of the test above: a link is refused there
    /// because it appeared after the look, not because links are refused.
    #[cfg(all(unix, feature = "test-support"))]
    #[test]
    fn without_roots_a_link_to_a_list_is_read() {
        use crate::scratch::ScratchDir;

        let dir = ScratchDir::new("blocklist_link_without_roots");
        let real = dir.path().join("real.p2p");
        let link = dir.path().join("link.p2p");
        std::fs::write(&real, b"10.0.0.1\n").expect("write the list");
        std::os::unix::fs::symlink(&real, &link).expect("make the link");

        assert_eq!(read_file(&link, None, &going()), Ok(b"10.0.0.1\n".to_vec()));
    }
}
