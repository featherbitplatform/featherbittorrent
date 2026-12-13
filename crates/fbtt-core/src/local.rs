//! The backend over the embedded engine: one task owns the session.
//!
//! A `fbt::Session` is cheap to clone but is not something two places should drive at
//! once, so exactly one task holds it - through the [`Engine`] that owns the library and its
//! state file. That task takes commands off a queue, answers them, and publishes a snapshot of
//! what the session looks like afterwards. Nothing else touches the engine, so there is no lock
//! between the screen and the swarm, and a command that waits on a peer cannot hold a keystroke
//! hostage: the screen is not in this task at all.
//!
//! The task ends with [`Engine::shutdown`], which writes the state file and only then lets go of
//! the library lock. A second featherbittorrent therefore starts on either the old state or the
//! new one, never between them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use directories::UserDirs;
use fbt::{
    AddTorrent, InfoHashV1, InfoHashes, Magnet, Metainfo, Priority, RateLimit, RemoveMode, Session,
    SessionError, Settings, TorrentHandle,
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::client::{
    AddSource, Client, Command, Connection, Detail, DetailTab, DirListing, FilePriority,
    LiveLimits, Notice, PlaySource, SettingsChange, SettingsCommand, SettingsState, Snapshot,
    TorrentId, TorrentRow, Totals,
};
use crate::config::{
    Config, Limits, PlayerConfig, PrivacyConfig, Schedule, SeedingConfig, player_problem,
};
use crate::downloads::{Automation, AutomationHandle};
use crate::engine::{Engine, SAVE_EVERY, map, prefer_for_playback};
use crate::fs_list;
use crate::interfaces::{
    Binding, EngineOptions, FailedSave, FailedStep, Interface, Interfaces, after_failure,
    engine_network, list_now, rebound, saved_not_applied, saved_partly, spawn_watcher, waiting_for,
};
use crate::lock::LibraryLock;
use crate::paths::Paths;
use crate::proxy::{apply_now, not_applied, not_rolled_back};
use crate::settings::{
    AdvancedChange, AdvancedView, AltSpeedView, ConnectionChange, ConnectionView, DownloadsChange,
    DownloadsView, OnCompleteView, PasswordStorage, PrivacyView, ProxyChange, ProxyView,
    SeedingView, SettingsView, UpdatesChange, UpdatesView, next_base, port_change, port_not_free,
    privacy_base, validate_advanced, validate_alt_speed, validate_connection, validate_downloads,
    validate_privacy, validate_seeding,
};
use crate::stream::local::{Choice, LocalEndpoint, choose_file, local_source};
use crate::update::{Available, Checker};

/// How often the snapshot is rebuilt, and with it the watched pane. Short enough that
/// a rate looks alive, long enough that nobody pays for it.
const TICK: Duration = Duration::from_millis(500);
/// What the screen is told when an id names nothing this session holds. Ids come from
/// the screen (and, from milestone 2, from a server), so a stale or malformed one is an
/// ordinary answer rather than a failure.
const NO_TORRENT: &str = "the torrent is not in this library";
/// The line a saved settings section answers with.
const SAVED: &str = "Saved.";

/// What the screen is told when it asks about devices: which keys may sign in to a featherbittorrent
/// server is that server's `config.yaml` to hold, and a library running its own engine has no list of
/// them - not an empty one, none at all.
const DEVICES_ON_A_SERVER: &str = "Devices are managed on a server";

/// The backend that runs the torrents in this process.
///
/// It has no state of its own: each [`start`](Self::start) spawns the task that owns one engine -
/// its session, its state file and its lock - and hands back the client that talks to it. What the
/// engine does not know is what a screen wants from it: the snapshot, the watched pane and the
/// config file are this backend's work.
#[derive(Debug)]
pub struct LocalBackend;

impl LocalBackend {
    /// Starts the engine on `paths`, restoring whatever its state file holds, on the settings
    /// [`Config::session_settings`] describes. A `config` whose download folder is relative gets
    /// it rooted in `paths` first ([`Config::resolve`]), which is what a run that read a
    /// hand-written config file hands in.
    ///
    /// `lock` is this library's, taken with [`LibraryLock::acquire`]: the backend holds it until
    /// its state is written. The returned handle resolves once `Shutdown` has been answered and
    /// that file is on disk, which is what a quit (or a test) waits on before starting again on
    /// the same directories. Its `Err` is one line about a final save that did not happen: the
    /// library on disk is then the one from before this run, and only the person running it can
    /// act on that, so the binary prints it after putting the terminal back. Whatever the state
    /// file could not be read as, or could not be kept, arrives as notices on the client.
    pub async fn start(
        config: Config,
        paths: &Paths,
        lock: LibraryLock,
    ) -> Result<(Client, JoinHandle<Result<(), String>>), SessionError> {
        // The session and the downloads automation come back too and are dropped here: the engine the
        // task owns already holds the session, and so does the task's own handle on the automation (see
        // `crate::downloads`).
        // The settings before the proxy: `spawn` applies the config's proxy itself and keeps these as the
        // base a proxy changed at runtime is derived over.
        let (client, task, ..) = spawn(
            config.settings_before_proxy(),
            config,
            paths,
            lock,
            EngineOptions::default(),
        )
        .await?;
        Ok((client, task))
    }

    /// [`start`](Self::start) with the engine settings spelled out rather than derived
    /// from the config, which is how a test keeps every session on loopback.
    ///
    /// The config's `proxy:` is applied to `settings` here whatever they say, so hand in
    /// [`Config::settings_before_proxy`] and your own changes: those are what a proxy removed at
    /// runtime goes back to.
    pub async fn start_with(
        settings: Settings,
        config: Config,
        paths: &Paths,
        lock: LibraryLock,
    ) -> Result<(Client, JoinHandle<Result<(), String>>), SessionError> {
        let (client, task, ..) =
            spawn(settings, config, paths, lock, EngineOptions::default()).await?;
        Ok((client, task))
    }

    /// [`start_with`](Self::start_with), plus a clone of the session it started so that
    /// a test can hand the engine a peer of its own, and the handle on the downloads automation
    /// started beside it, which is how a test changes those settings without a config file.
    /// Needs the `test-support` feature.
    #[cfg(feature = "test-support")]
    pub async fn start_for_test(
        settings: Settings,
        config: Config,
        paths: &Paths,
        lock: LibraryLock,
    ) -> Result<
        (
            Client,
            JoinHandle<Result<(), String>>,
            Session,
            AutomationHandle,
        ),
        SessionError,
    > {
        spawn(settings, config, paths, lock, EngineOptions::default()).await
    }

    /// [`start_for_test`](Self::start_for_test) with the run's options given: `--offline`, and an
    /// interface list the test controls, read by the watcher on the test's own short period (see
    /// [`EngineOptions::with_interfaces`]). Needs the `test-support` feature.
    #[cfg(feature = "test-support")]
    pub async fn start_for_test_with_options(
        settings: Settings,
        config: Config,
        paths: &Paths,
        lock: LibraryLock,
        options: EngineOptions,
    ) -> Result<
        (
            Client,
            JoinHandle<Result<(), String>>,
            Session,
            AutomationHandle,
        ),
        SessionError,
    > {
        spawn(settings, config, paths, lock, options).await
    }

    /// [`start_for_test`](Self::start_for_test) with the alt-speed scheduler's tick and clock
    /// given to it as well: what a schedule test needs in order to drive a window on a clock it
    /// moves, so an edge lands on the next reading rather than on the next real minute (see
    /// [`crate::alt_speed::spawn`]). Needs the `test-support` feature.
    #[cfg(feature = "test-support")]
    pub async fn start_for_test_with_clock<C>(
        settings: Settings,
        config: Config,
        paths: &Paths,
        lock: LibraryLock,
        tick: Duration,
        clock: C,
    ) -> Result<
        (
            Client,
            JoinHandle<Result<(), String>>,
            Session,
            AutomationHandle,
        ),
        SessionError,
    >
    where
        C: Fn() -> (crate::Day, crate::ClockTime) + Send + 'static,
    {
        spawn_with_clock(
            settings,
            config,
            paths,
            lock,
            tick,
            clock,
            EngineOptions::default(),
        )
        .await
    }
}

/// Starts the engine and the task that owns it, `paths` and `lock`, with the production
/// scheduler tick and clock: one minute, and the machine's own clock (see
/// [`spawn_with_clock`], and [`crate::alt_speed`] for what the loop does with them).
async fn spawn(
    settings: Settings,
    config: Config,
    paths: &Paths,
    lock: LibraryLock,
    options: EngineOptions,
) -> Result<
    (
        Client,
        JoinHandle<Result<(), String>>,
        Session,
        AutomationHandle,
    ),
    SessionError,
> {
    spawn_with_clock(
        settings,
        config,
        paths,
        lock,
        crate::alt_speed::SCHEDULER_TICK,
        crate::alt_speed::clock_now,
        options,
    )
    .await
}

/// Starts the engine and the task that owns it, `paths` and `lock`, with the alt-speed
/// scheduler's tick and clock given to it.
///
/// The engine's own problems with the state file - what it could not read, what it kept aside,
/// what it therefore refuses to write - come back with it as notices, one line each, and go out on
/// the new client before its first snapshot is anything a screen could act on. The engine clone
/// comes back with the client so a caller can drive the same session, and so does the handle on the
/// downloads automation that starts beside the engine: the task owns its own handle and stops that
/// before it stops the engine (see `crate::downloads`).
async fn spawn_with_clock<C>(
    settings: Settings,
    config: Config,
    paths: &Paths,
    lock: LibraryLock,
    tick: Duration,
    clock: C,
    options: EngineOptions,
) -> Result<
    (
        Client,
        JoinHandle<Result<(), String>>,
        Session,
        AutomationHandle,
    ),
    SessionError,
>
where
    C: Fn() -> (crate::Day, crate::ClockTime) + Send + 'static,
{
    // Whatever the config file named for downloads, this run works on an absolute
    // directory (`Config::resolve`), so a snapshot's default folder, an add with no
    // folder typed in, and the fallback a save writes are all the same place.
    let config = config.resolve(paths);
    // The settings as handed in are the base a proxy changed at runtime is derived over; the engine
    // starts on them with this config's proxy applied, so a run never starts on a proxy-less session
    // because a caller forgot to apply one.
    //
    // The overrides go on in the one order every path uses (`crate::interfaces::engine_network`): the
    // interface binding from the list the machine has now, the proxy, then `--offline`. A configured
    // interface that is missing binds the engine to nothing, so the run starts and sends nothing.
    let base_settings = settings.clone();
    let interfaces = Arc::clone(options.interfaces());
    let list = list_now(&interfaces).await;
    let binding = Binding::resolve(config.privacy.interface.as_deref(), &list);
    let mut settings = settings;
    settings.set_network(engine_network(
        &base_settings,
        &binding,
        config.proxy.as_ref(),
        options.offline,
    ));
    settings.set_seed_limits(fbt::SeedLimits::default());
    let (mut engine, problems) = Engine::start(settings, paths, lock).await?;

    // The first snapshot is taken here rather than in the task, so a client never sees
    // an empty library that is about to fill up with restored torrents.
    let mut stalled = HashMap::new();
    let (torrents, totals) = rows(engine.session(), Instant::now(), &mut stalled);
    let initial = Arc::new(Snapshot {
        connection: Connection::Local,
        torrents,
        totals,
        limits: map::limits(engine.session()),
        detail: None,
        default_dir: config.download_dir.clone(),
        dirs: None,
        devices: None,
        settings: SettingsState::NotLoaded,
        // The file's switch is the run's answer from the first snapshot: a local backend always
        // knows its own library's state, whatever the schedule is doing underneath it.
        alt_speed: Some(config.alt_speed.active),
        proxy: crate::proxy::health(engine.session()).redacted(config.proxy.as_ref()),
        // This machine's player, the one the run's config names.
        player: config.player.clone(),
    });
    let (client, channels) = Client::paired(Arc::clone(&initial));
    // The screen may not be reading yet, so these wait in the queue, and past its room they are
    // dropped: that is what a notice always means. A restore reports one per torrent it could not
    // add, which is how many there can be.
    for notice in problems {
        let _ = channels.notices.try_send(notice);
    }
    if let Some(name) = binding.name.as_deref()
        && !binding.up()
    {
        let _ = channels.notices.try_send(Notice::Error(waiting_for(name)));
    }
    // A save that leaves a torrent out says so torrent by torrent, and those lines belong on the
    // screen beside everything else this backend reports.
    engine.report_to(channels.notices.clone());

    let session = engine.session().clone();
    #[cfg(feature = "test-support")]
    let client = client.with_session(&session);

    // The downloads settings, acted on: the unfinished folder, the watch folder and the program a
    // finished torrent runs. It works beside the engine rather than inside the task below, it reports on
    // the same queue the engine reports on, and the task stops it when the engine stops. `editable` is
    // true because a library running in this process is one this person runs themselves, which is the
    // answer the settings screen needs for the program field (see `crate::OnCompleteView`).
    let automation = Automation::spawn(
        session.clone(),
        config.download_dir.clone(),
        config.downloads.clone(),
        true,
        channels.notices.clone(),
    );

    // The alt-speed scheduler, beside the automation and stopped the same way - before the engine -
    // for the same reason: whatever it does, it does to this session. It starts with the schedule as
    // the config has it, and its news comes back to the task below as the very command a hand on the
    // switch sends, because that task is the one writer of this library's `config.yaml`: an edge and
    // a flip are one path, and file, switch and engine cannot drift apart across two writers. The
    // channels are unbounded because the loop sends at most one edge a minute and a save one update,
    // and this task reads everything it is given (see `crate::alt_speed`).
    let (alt_edges_tx, alt_edges_rx) = mpsc::unbounded_channel();
    let (alt_updates_tx, alt_updates_rx) = mpsc::unbounded_channel();
    let alt_speed = crate::alt_speed::spawn(
        config.alt_speed.schedule.clone(),
        config.alt_speed.active,
        tick,
        clock,
        alt_updates_rx,
        crate::alt_speed::edge_sender(alt_edges_tx),
    );

    // The seeding action, beside the automation and the scheduler: the task owns no state of
    // its own, reads the action from the channel this run writes, and reports on the same queue.
    // The channel is a watch rather than a queue because the task wants the whole section, not a
    // stream of edits.
    let (seeding_tx, seeding_rx) = watch::channel(config.seeding.clone());
    let seeding = crate::seeding::spawn(session.clone(), seeding_rx, channels.notices.clone());
    // The limits are applied after the seeding task subscribes, so no torrent reaches a limit unseen.
    if let Err(e) = session.set_seed_limits(config.seeding.limits()) {
        let _ = channels.notices.try_send(Notice::Error(format!(
            "The seeding limits could not be applied: {}",
            map::clean(&e.to_string())
        )));
    }

    // The interface watcher, beside the scheduler and stopped the same way. It only lists; this task
    // applies, between commands, so a watcher tick and a save never interleave.
    let (lists_tx, interface_lists) = watch::channel(list);
    let watcher = spawn_watcher(Arc::clone(&interfaces), options.watch_every(), lists_tx);

    // The blocklist loader, beside the watcher and stopped the same way. The first load starts now that
    // the engine is up; a list that fails to load does not stop the start, it sets the state's problem.
    // A run on this machine serves nobody, so a file source is confined to nothing.
    let (blocklist, blocklist_task) =
        crate::blocklist::Blocklist::spawn(session.clone(), None, options.blocklist_exempt());
    if config.privacy.blocklist.is_some() {
        blocklist.request(
            config.privacy.blocklist.clone(),
            crate::blocklist::Network {
                proxy: config.proxy.clone(),
                binding: binding.clone(),
                offline: options.offline,
            },
        );
    }
    let blocklist_progress = blocklist.subscribe();

    // The update checker, beside the blocklist loader and stopped the same way. It starts
    // switched off and takes its switch and network from the config's `check_updates` key and this
    // run's network; the address asked is `LATEST_URL` unless a test's options pointed it at a
    // loopback server (see [`EngineOptions::updates_at`]), so a run only ever asks GitHub.
    let (checker, checker_task) = Checker::spawn(&options);
    checker.set(
        config.check_updates == Some(true),
        crate::blocklist::Network {
            proxy: config.proxy.clone(),
            binding: binding.clone(),
            offline: options.offline,
        },
    );
    let updates = checker.subscribe();

    let backend = Backend {
        engine,
        base_settings,
        offline: options.offline,
        interfaces,
        binding,
        rebind_problem: None,
        interface_lists,
        watcher,
        blocklist,
        blocklist_task,
        blocklist_progress,
        checker,
        checker_task,
        updates,
        config,
        paths: paths.clone(),
        watching: None,
        dirs: None,
        stalled,
        stream: None,
        settings_loaded: false,
        automation: automation.clone(),
        alt_speed,
        alt_edges: alt_edges_rx,
        alt_updates: Some(alt_updates_tx),
        seeding,
        seeding_tx: Some(seeding_tx),
        published: initial,
        snapshot_tx: channels.snapshot,
        notices: channels.notices,
    };
    let task = tokio::spawn(backend.run(channels.commands));
    Ok((client, task, session, automation))
}

/// The table and the header totals for the session as it is now.
///
/// `stalled` is updated as it goes, one entry per torrent the session holds: [`map::stalled_clock`]
/// keeps a torrent's count running only while it is downloading and taking nothing, and starts it
/// again from `now` at every other moment, so a download is only called stalled from the last time
/// it had a chance to make progress. A torrent no longer in the session loses its entry.
fn rows(
    session: &Session,
    now: Instant,
    stalled: &mut HashMap<TorrentId, Instant>,
) -> (Vec<TorrentRow>, Totals) {
    let seen = std::mem::take(stalled);
    let mut next = HashMap::with_capacity(seen.len());
    let mut down_rate = 0u64;
    let mut up_rate = 0u64;
    let torrents = session
        .torrents_status()
        .into_iter()
        .map(|status| {
            let id = TorrentId::from_wire_hash(status.info_hashes.wire_hash());
            let zero_since = map::stalled_clock(
                status.state,
                status.download_rate,
                seen.get(&id).copied(),
                now,
            );
            let row = map::row(&status, zero_since, now);
            next.insert(id, zero_since);
            down_rate = down_rate.saturating_add(status.download_rate);
            up_rate = up_rate.saturating_add(status.upload_rate);
            row
        })
        .collect();
    *stalled = next;
    let totals = Totals {
        down_rate,
        up_rate,
        dht_nodes: session
            .dht_stats()
            .map(|stats| stats.nodes_v4.saturating_add(stats.nodes_v6)),
    };
    (torrents, totals)
}

/// The folders a listing on this machine may name: the download folder this run saves to, and the
/// person's own home directory when their host has one.
///
/// Home is in the list because that is where everything else they own already is, and it is also the
/// bound that keeps a picker inside the two places a torrent plausibly goes rather than anywhere on the
/// file system. This costs no directory reads - which is why the backend's own thread may call it, while
/// everything that does read a directory happens in the blocking task ([`Backend::list_dirs"]). A host
/// with no home directory gets the download folder alone, which is the one thing a listing can say here.
fn browse_paths(download_dir: &Path) -> Vec<PathBuf> {
    let mut given = vec![download_dir.to_path_buf()];
    if let Some(dirs) = UserDirs::new() {
        let home = dirs.home_dir().to_path_buf();
        // The same folder named twice would show up twice in the list someone picks from.
        if !given.contains(&home) {
            given.push(home);
        }
    }
    given
}

/// One browse of this machine's folders, answered: the folders to start from when none was named, and
/// otherwise the directories inside the one that was, under the rules every featherbittorrent listing
/// uses ([`fs_list`]) - sorted, nothing hidden, names fit to draw, at most [`fs_list::MAX_DIRS`] of them,
/// a link only where it stays inside a root, and no file among them.
///
/// A folder that cannot be listed says so inside the listing rather than as a notice: the picker shows
/// that line beside the folder it failed on and can go back to `roots`, which a notice alone would not
/// have told it. Runs on a blocking thread, because this is where the directory reads happen.
fn listing_of(given: Vec<PathBuf>, path: Option<PathBuf>) -> DirListing {
    let Some(path) = path else {
        // Nothing named means nothing to read: the folders to start from were decided before anyone
        // asked, and there are no directories to report below them until someone names one.
        return DirListing {
            path: None,
            roots: given,
            dirs: Vec::new(),
            error: None,
        };
    };
    let allowed = fs_list::browse_roots(&given);
    let (dirs, error) = match fs_list::list_dirs(&allowed, &path) {
        Ok(dirs) => (dirs, None),
        Err(problem) => (Vec::new(), Some(problem.to_string())),
    };
    DirListing {
        path: Some(path),
        roots: given,
        dirs,
        error,
    }
}

/// The task's side of the library: the engine it drives, and what a screen wants built on top of
/// it - the snapshot, the watched pane, the config file the limits are saved to.
struct Backend {
    /// The engine this task drives alone: its session, its state file and this library's lock,
    /// which it releases after the last save.
    engine: Engine,
    /// The engine settings this run started on before its proxy was applied: what a proxy saved at
    /// runtime is derived over ([`crate::proxy::network_for`]), so removing one brings back the
    /// switches it had turned off.
    base_settings: Settings,
    /// `--offline`: discovery and port forwarding off and every socket on loopback, over everything.
    offline: bool,
    /// Where the interface list comes from: the machine's, or a test's.
    interfaces: Arc<dyn Interfaces>,
    /// The interface this run is bound to (the running privacy section's) and the addresses of it the
    /// engine was last given. Changed only by a privacy save and by the watcher's lists, both in this
    /// task.
    binding: Binding,
    /// The last error the engine answered a move onto the interface's addresses with, while the moves
    /// keep failing: a warning is logged when it changes, not on every list.
    rebind_problem: Option<String>,
    /// The watcher's lists, newest last; `None` once the watcher has stopped for good.
    interface_lists: watch::Receiver<Vec<Interface>>,
    /// The interface watcher ([`crate::interfaces::spawn_watcher`]), aborted and awaited on the way
    /// out like the seeding task.
    watcher: JoinHandle<()>,
    /// The blocklist loader's handle: where a load is asked for, and its state for the view.
    blocklist: crate::blocklist::Blocklist,
    /// The blocklist loader ([`crate::blocklist::Blocklist::spawn`]), aborted and awaited on the way out
    /// like the watcher.
    blocklist_task: JoinHandle<()>,
    /// The loader's progress, so a finished load publishes a snapshot at once.
    blocklist_progress: watch::Receiver<crate::blocklist::Progress>,
    /// The update checker's handle: its switch, and the newer release it knows for the view.
    checker: Checker,
    /// The checker's task ([`Checker::spawn`]), aborted and awaited on the way out like the
    /// blocklist loader.
    checker_task: JoinHandle<()>,
    /// The checker's news, so a found or forgotten update publishes a snapshot at once.
    updates: watch::Receiver<Option<Available>>,
    /// What the run started with, its download folder already rooted in the library
    /// (see [`Config::resolve`]), kept current so a missing config file has something
    /// sensible to fall back to.
    config: Config,
    /// Where `config.yaml` and `session.state` are.
    paths: Paths,
    /// The pane to keep fresh, and for which torrent.
    watching: Option<(TorrentId, DetailTab)>,
    /// The last folder listing that was asked for, kept so that every snapshot after it still carries
    /// an answer the picker is drawn from: a screen reads snapshots, not replies to its own commands.
    /// `None` until one is asked for.
    dirs: Option<DirListing>,
    /// When each torrent's stalled count last started running: while it is downloading and
    /// taking nothing. See [`map::stalled_clock`].
    stalled: HashMap<TorrentId, Instant>,
    /// The loopback stream endpoint, started on the first `Stream` command that
    /// needs it and reused after that; shut down before the engine on `Shutdown`.
    stream: Option<LocalEndpoint>,
    /// Whether a screen has asked for the settings, after which every snapshot carries them (a screen
    /// draws snapshots rather than replies, and the two complaints in the view change by themselves).
    settings_loaded: bool,
    /// The unfinished folder, the watch folder and the completion program, running beside the engine.
    /// It reports on this task's notice queue, and it is stopped before the engine is: it should not be
    /// asking a session to move files while that session is being saved and closed.
    automation: AutomationHandle,
    /// The alt-speed scheduler, started beside the engine and stopped before it for the same reason
    /// (see [`crate::alt_speed`]). Aborted on the way out: a loop that flips limits must not get one
    /// last flip in while the session is being saved and closed, and a start recomputes the window's
    /// answer from the clock on its first reading anyway.
    alt_speed: JoinHandle<()>,
    /// The seeding action, started beside the automation and stopped before the engine for the same
    /// reason (see [`crate::seeding`]). Aborted on the way out: a task that removes a torrent must
    /// not get one last removal in while the session is being saved and closed.
    seeding: JoinHandle<()>,
    /// The channel the task reads the action from: the section this run has in force, written by
    /// every save that succeeds. `None` from the moment the run is stopping: dropping the sender
    /// is how the task hears that, before the abort lands.
    seeding_tx: Option<watch::Sender<SeedingConfig>>,
    /// Edges the scheduler computed, drained in [`run`](Self::run) and applied as the very command a
    /// hand on the switch sends. When this closes the loop is gone, and the branch stops too.
    alt_edges: mpsc::UnboundedReceiver<bool>,
    /// Where a schedule that a save changed goes, together with the switch as the file has it, so
    /// the loop judges its next reading by the window the file now has - and can re-seed itself
    /// when a save enables the schedule (see [`crate::alt_speed::spawn`]). `None` from the moment
    /// the run is stopping: dropping the sender is how the loop hears that, before the abort lands.
    alt_updates: Option<mpsc::UnboundedSender<(Schedule, bool)>>,
    /// The snapshot the screen is looking at, so that only a change publishes.
    published: Arc<Snapshot>,
    /// Where snapshots go out.
    snapshot_tx: watch::Sender<Arc<Snapshot>>,
    /// Where one-line feedback goes out. The engine holds its own handle on the same queue (see
    /// [`Engine::report_to`]), so a torrent left out of a save reaches the screen too.
    notices: mpsc::Sender<Notice>,
}

impl Backend {
    /// Answers commands and keeps the snapshot fresh until asked to stop, then saves and releases
    /// the library. The lock goes with the engine at the end of that save, whatever path got here.
    ///
    /// The `Err` is one line about a final save that did not happen. Nothing in this process
    /// can fix that - the library on disk is the one from before this run - so it travels out
    /// of the task for the binary to print after restoring the terminal.
    async fn run(mut self, mut commands: mpsc::Receiver<Command>) -> Result<(), String> {
        // Both intervals are ready at once on their first tick. The snapshot's goes with
        // it; the save's would write a file that has not changed since it was read, so
        // that one is spent before the loop starts.
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut save = tokio::time::interval(SAVE_EVERY);
        save.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        save.tick().await;

        loop {
            // Which thing woke the task. A command and a tick do the same work afterwards
            // (rebuild the snapshot), so only the two kinds of work get names.
            enum Wake {
                Command(Command),
                Tick,
                Save,
                /// The schedule window opened (`true`) or closed (`false`): the scheduler's one
                /// piece of news, and it takes the same path a hand on the switch takes (see
                /// [`Backend::set_alt_speed`]).
                AltSpeed(bool),
                /// The watcher listed the interfaces again.
                Interfaces,
                /// The blocklist loader answered a load: only a new snapshot to publish.
                Blocklist,
                /// The update checker found or forgot an update: only a new snapshot to publish.
                Updates,
            }
            let wake = tokio::select! {
                command = commands.recv() => match command {
                    // Every client gone is the same as one asking to stop: nobody is
                    // watching any more, and the library should be left tidy.
                    Some(command) => Wake::Command(command),
                    None => Wake::Command(Command::Shutdown),
                },
                // An edge from the scheduler. When the loop has stopped for good its sender is
                // gone and this branch closes itself; nothing else ever sends here.
                Some(active) = self.alt_edges.recv() => Wake::AltSpeed(active),
                // A list from the watcher. Once the watcher is gone its sender is too, `changed`
                // answers an error at once, and the branch is switched off rather than spun on.
                changed = self.interface_lists.changed(), if !self.watcher.is_finished() => {
                    match changed {
                        Ok(()) => Wake::Interfaces,
                        Err(_) => Wake::Tick,
                    }
                }
                // A load finished. Once the loader is gone its sender is too, and the branch is switched
                // off rather than spun on.
                changed = self.blocklist_progress.changed(), if !self.blocklist_task.is_finished() => {
                    match changed {
                        Ok(()) => Wake::Blocklist,
                        Err(_) => Wake::Tick,
                    }
                }
                // A check finished. Once the checker's task is gone its sender is too, and the
                // branch is switched off rather than spun on.
                changed = self.updates.changed(), if !self.checker_task.is_finished() => {
                    match changed {
                        Ok(()) => Wake::Updates,
                        Err(_) => Wake::Tick,
                    }
                }
                _ = tick.tick() => Wake::Tick,
                _ = save.tick() => Wake::Save,
            };
            match wake {
                // The engine consumes itself here: the session goes with it, and so does the lock,
                // after the state file was written or failed to be. Another featherbittorrent may
                // start on the new state from that moment, never beside a half-written one. The
                // stream endpoint goes first: its streams read through the engine's session, so the
                // endpoint must be done before the session is.
                Wake::Command(Command::Shutdown) => {
                    // Put off any move or watch add that has not started yet: this task's handle goes
                    // with the engine's, and the automation must not be asking for a move while its
                    // session is being saved and closed. A pass already in flight is answered by the
                    // session's own "shut down", which the automation does not retry.
                    self.automation.shutdown();
                    // The scheduler goes the same way and for the same reason - it flips the limits
                    // of this session, so it must not get one last flip in while the session is
                    // being saved and closed - and aborting it does not need its cooperation: an
                    // edge it was about to send would only have asked for what the next run's first
                    // reading of the clock asks for again anyway (see `crate::alt_speed::spawn`).
                    // Dropping the updates sender is the same stop from the loop's side: its
                    // `recv` answers `None`, it returns on its own, and the abort below catches any
                    // tick that had already woken.
                    self.alt_updates = None;
                    self.alt_speed.abort();
                    // The abort stops the task; awaiting it makes sure the task has stopped before the engine saves.
                    self.seeding_tx = None;
                    self.seeding.abort();
                    let _ = (&mut self.seeding).await;
                    // The watcher goes the same way: nothing rebinds a session being saved and closed.
                    self.watcher.abort();
                    let _ = (&mut self.watcher).await;
                    // The blocklist loader too: no filter lands on a session being saved and closed.
                    self.blocklist_task.abort();
                    let _ = (&mut self.blocklist_task).await;
                    // The update checker too: a check in flight must not land on a session being
                    // saved and closed, and the next start asks the switch's answer again anyway.
                    self.checker_task.abort();
                    let _ = (&mut self.checker_task).await;
                    if let Some(endpoint) = self.stream.take() {
                        endpoint.shutdown().await;
                    }
                    return self.engine.shutdown().await;
                }
                Wake::Command(command) => self.handle(command).await,
                Wake::AltSpeed(active) => self.set_alt_speed(active).await,
                Wake::Interfaces => self.rebind().await,
                Wake::Blocklist | Wake::Updates | Wake::Tick => {}
                Wake::Save => {
                    if let Some(problem) = self.engine.save_periodic().await {
                        self.notify(problem);
                    }
                }
            }
            self.publish().await;
        }
    }

    /// Rebuilds the snapshot and publishes it only when it differs from what is out
    /// there, so a screen woken by `changed()` always has something new to draw.
    async fn publish(&mut self) {
        let (torrents, totals) = rows(self.engine.session(), Instant::now(), &mut self.stalled);
        let detail = match self.watching.clone() {
            Some((id, tab)) => self.detail_for(&id, tab).await.map(|detail| (id, detail)),
            None => None,
        };
        let next = Arc::new(Snapshot {
            connection: Connection::Local,
            torrents,
            totals,
            limits: map::limits(self.engine.session()),
            detail,
            default_dir: self.config.download_dir.clone(),
            // The last listing stays with the snapshot until another one replaces it, and a library that
            // runs its own engine has no device list to publish: `Devices` answers that with a notice.
            dirs: self.dirs.clone(),
            devices: None,
            settings: if self.settings_loaded {
                SettingsState::Loaded(self.settings_view())
            } else {
                SettingsState::NotLoaded
            },
            // The switch as this task last set or saved it. A local backend always knows its own
            // library's state, so this is never the `None` a remote screen has to meet while its
            // settings load or when its server predates the switch (see [`Snapshot::alt_speed`]).
            alt_speed: Some(self.config.alt_speed.active),
            // Read off the engine at every tick: this is a field read, never the network, and the
            // reason loses the proxy's address and login before it reaches a screen.
            proxy: crate::proxy::health(self.engine.session()).redacted(self.config.proxy.as_ref()),
            // The player as this run last saved it, or as the run started with it: what the next
            // play starts.
            player: self.config.player.clone(),
        });
        if next == self.published {
            return;
        }
        self.published = Arc::clone(&next);
        // Fails only when every client is gone, which the closed command queue answers.
        let _ = self.snapshot_tx.send(next);
    }

    /// One command, answered. `Shutdown` never reaches here: the loop stops on it before
    /// doing any work.
    async fn handle(&mut self, command: Command) {
        match command {
            Command::Add { source, dir } => self.add(source, dir).await,
            Command::Pause(id) => match self.torrent(&id) {
                Some(torrent) => self.report(torrent.pause().await),
                None => self.no_torrent(),
            },
            Command::Resume(id) => match self.torrent(&id) {
                Some(torrent) => self.report(torrent.resume().await),
                None => self.no_torrent(),
            },
            Command::Remove { id, delete_files } => match self.torrent(&id) {
                Some(torrent) => {
                    let mode = if delete_files {
                        RemoveMode::DeleteData
                    } else {
                        RemoveMode::KeepData
                    };
                    self.report(torrent.remove(mode).await);
                }
                None => self.no_torrent(),
            },
            Command::SetFilePriority { id, file, priority } => {
                self.set_file_priority(&id, file, priority).await;
            }
            Command::SetLimits(limits) => {
                self.set_limits(limits).await;
            }
            // The alternative pair, on or off: one path with the scheduler's edges (see
            // [`Backend::set_alt_speed`]).
            Command::SetAltSpeed(active) => {
                self.set_alt_speed(active).await;
            }
            Command::Settings(command) => self.settings(command).await,
            Command::SavePlayer(player) => self.save_player(player).await,
            Command::UpdateBlocklist => {
                // The view carries the result, so the next snapshots carry the view.
                self.settings_loaded = true;
                self.load_blocklist();
            }
            // The next publish brings this pane, so the answer is already on its way.
            Command::Watch(target) => self.watching = target,
            // The listing is the answer, and it goes where a picker reads it: see [`Self::list_dirs`].
            Command::ListDirs(path) => self.list_dirs(path).await,
            // Which keys may sign in to a server is that server's `config.yaml` to hold. A library
            // running its own engine has no device list to change, and says so rather than pretending
            // to have an empty one.
            Command::Devices(_) => self.notify(Notice::Error(DEVICES_ON_A_SERVER.to_owned())),
            // Playing a file: a path when the file is whole on disk, a loopback stream
            // otherwise.
            Command::Stream { id, file } => self.stream(&id, file).await,
            Command::Shutdown => {}
        }
    }

    /// Adds a torrent, into `dir` or into the directory the config sends downloads to.
    /// Whatever went wrong - a magnet that is not one, a `.torrent` that does not parse,
    /// a torrent already here - comes back as a notice rather than stopping anything.
    async fn add(&mut self, source: AddSource, dir: Option<PathBuf>) {
        let save_path = dir.unwrap_or_else(|| self.config.download_dir.clone());
        let params = match source {
            AddSource::Magnet(uri) => Magnet::parse(&uri)
                .map(|magnet| AddTorrent::magnet(magnet, save_path))
                .map_err(|error| error.to_string()),
            AddSource::File(bytes) => Metainfo::from_bytes(&bytes)
                .map(|metainfo| AddTorrent::new(metainfo, save_path))
                .map_err(|error| error.to_string()),
        };
        let mut params = match params {
            Ok(params) => params,
            Err(problem) => return self.notify(Notice::Error(map::clean(&problem))),
        };
        // `start_paused` is about how a torrent gets added, whichever way it got here: the watch folder
        // passes the same switch (see `crate::downloads`), and the Add dialog's own choice is that
        // dialog's to send once it has one.
        params.paused = self.config.downloads.start_paused;
        match self.engine.session().add_torrent(params).await {
            // The name is the engine's own: for a magnet its `dn`, until peers confirm
            // what the torrent actually is. A magnet with no `dn` has nothing to call it
            // by yet, so its hash stands in for the name.
            Ok(torrent) => {
                let name = map::clean(&torrent.status().name);
                let shown = if name.is_empty() {
                    TorrentId::from_wire_hash(torrent.info_hashes().wire_hash()).0
                } else {
                    name
                };
                self.notify(Notice::Info(format!("Added {shown}")));
            }
            Err(error) => self.notify(Notice::Error(map::clean(&error.to_string()))),
        }
    }

    /// One file's priority. The engine wants one entry per file, so the list is read
    /// back, the named entry changed, and the whole thing sent again. Pad files stay in
    /// it: their indices are what the pane names rows by.
    async fn set_file_priority(&self, id: &TorrentId, file: usize, priority: FilePriority) {
        let Some(torrent) = self.torrent(id) else {
            return self.no_torrent();
        };
        let files = match torrent.files().await {
            Ok(files) => files,
            // A magnet whose metadata has not arrived has no file list to change.
            Err(error) => return self.notify(Notice::Error(map::clean(&error.to_string()))),
        };
        let mut priorities: Vec<Priority> = vec![Priority::Normal; files.len()];
        for entry in &files {
            if let Some(slot) = priorities.get_mut(entry.index) {
                *slot = entry.priority;
            }
        }
        match priorities.get_mut(file) {
            Some(slot) => *slot = map::priority(priority),
            // Ids and indices both come from the screen, and a pane that has not caught up
            // with a removal names an index that is no longer there.
            None => return self.notify(Notice::Error(format!("no file with index {file}"))),
        }
        self.report(torrent.set_file_priorities(priorities).await);
    }

    /// Changes the running rates and queue counts, then writes them to `config.yaml` so
    /// the next run starts under the same limits. True when the engine took them and the file has them.
    ///
    /// The rates this command names are the *normal* pair - the pair the settings screen shows and
    /// edits, whatever the engine is under. While the alternative pair is in force the file takes the
    /// new rates and the engine keeps the old ones, because the engine follows the switch and not the
    /// form; the alternative pair's rates change only through its own section ([`Self::save_alt_speed`]).
    /// The queue counts have no alternative pair, so they apply whenever the engine takes them.
    async fn set_limits(&mut self, limits: LiveLimits) -> bool {
        // The file first, as every other save: a write that failed moves neither the engine nor this
        // run's view, so they never hold limits the file lacks.
        if !self
            .save_config(move |config| config.limits = Limits::from(limits))
            .await
        {
            return false;
        }
        self.config.limits = Limits::from(limits);
        let session = self.engine.session();
        if !self.config.alt_speed.active {
            session.set_rate_limit(RateLimit::new(
                map::rate_bytes(limits.download_kib),
                map::rate_bytes(limits.upload_kib),
            ));
        }
        let mut queue = session.queue_settings();
        queue.active_downloads = limits.active_downloads;
        queue.active_seeds = limits.active_seeds;
        queue.active_limit = limits.active_total;
        // The counts are the engine's own to refuse, so it answers rather than us guessing.
        let outcome = session.set_queue_settings(queue);
        let taken = outcome.is_ok();
        self.report(outcome);
        taken
    }

    /// Puts one of the two rate pairs in force, everywhere at once: the switch goes into the file
    /// through the same write path a save uses, the engine takes the pair the switch names
    /// ([`Config::engine_limits`], the same derivation the run started under), and the snapshot
    /// carries the answer on the publish that follows this command.
    ///
    /// One path for both hands on it - a [`Command::SetAltSpeed`] from a screen and a window edge
    /// from the scheduler - is the point: the file, the switch and the engine are kept together by
    /// the one task that owns the file, and the scheduler never writes anything itself. The file is
    /// written first, and one it refused moves neither this run's view nor its engine. `active` is
    /// idempotent, so a scheduler that repeats an answer the file already has costs nothing; a save
    /// of the schedule tells the loop about the new window through `alt_updates` instead (see
    /// [`Self::save_alt_speed`]), and a manual switch needs no such telling - the loop's memory is
    /// what *it* computed, never what the switch says now, which is the rule that keeps a switch
    /// between two edges standing.
    async fn set_alt_speed(&mut self, active: bool) {
        if self.config.alt_speed.active == active {
            return;
        }
        // The file first, and a switch it refused is not a switch at all: on a write that did
        // not happen neither this run's view nor its engine moves, so file, switch and the pair
        // in force stay one answer. A run that moved its engine onto a switch the file never got
        // would tell the next start - and every other reader of that file - a pair the record
        // knows nothing about, and the person's own edits would read an answer that was never
        // kept.
        if !self
            .save_config(move |config| config.alt_speed.active = active)
            .await
        {
            return;
        }
        self.config.alt_speed.active = active;
        // The engine follows the file: the pair the switch names, in the derivation every other
        // hand on these limits uses.
        self.engine
            .session()
            .set_rate_limit(self.config.engine_limits());
    }

    /// One [`Command::Settings`] answered.
    async fn settings(&mut self, command: SettingsCommand) {
        match command {
            SettingsCommand::Load => self.settings_loaded = true,
            SettingsCommand::Save(SettingsChange::Speed(limits)) => {
                // Loaded even when the save failed, so a refusal still leaves the screen a view to draw.
                self.settings_loaded = true;
                if self.set_limits(limits).await {
                    self.notify(Notice::Info(SAVED.to_owned()));
                }
            }
            SettingsCommand::Save(SettingsChange::Downloads(change)) => {
                self.settings_loaded = true;
                if self.save_downloads(change).await {
                    self.notify(Notice::Info(SAVED.to_owned()));
                }
            }
            SettingsCommand::Save(SettingsChange::Proxy(change)) => {
                self.settings_loaded = true;
                if self.save_proxy(change).await {
                    self.notify(Notice::Info(SAVED.to_owned()));
                }
            }
            SettingsCommand::Save(SettingsChange::AltSpeed(change)) => {
                self.settings_loaded = true;
                if self.save_alt_speed(change).await {
                    self.notify(Notice::Info(SAVED.to_owned()));
                }
            }
            SettingsCommand::Save(SettingsChange::Seeding(change)) => {
                self.settings_loaded = true;
                if self.save_seeding(change).await {
                    self.notify(Notice::Info(SAVED.to_owned()));
                }
            }
            SettingsCommand::Save(SettingsChange::Connection(change)) => {
                self.settings_loaded = true;
                if self.save_connection(change).await {
                    self.notify(Notice::Info(SAVED.to_owned()));
                }
            }
            SettingsCommand::Save(SettingsChange::Privacy(change)) => {
                self.settings_loaded = true;
                if self.save_privacy(change).await {
                    self.notify(Notice::Info(SAVED.to_owned()));
                }
            }
            SettingsCommand::Save(SettingsChange::Advanced(change)) => {
                self.settings_loaded = true;
                if self.save_advanced(change).await {
                    self.notify(Notice::Info(SAVED.to_owned()));
                }
            }
            SettingsCommand::Save(SettingsChange::Updates(change)) => {
                self.settings_loaded = true;
                if self.save_updates(change).await {
                    self.notify(Notice::Info(SAVED.to_owned()));
                }
            }
        }
    }

    /// An Advanced section saved: checked, written, then applied to the running engine, in that order
    /// and all inside this one task. The file holds the two places the section lives - the top-level
    /// `cache_size_mib` and the `advanced:` switches - and the write is one rename, so both land or
    /// neither.
    ///
    /// The engine takes the three as one value ([`fbt::Session::set_disk_settings`]): a smaller cache
    /// writes the dirty pieces before it answers, pre-allocation counts for torrents added after it,
    /// and the recheck is read when a download completes. Only then is the base stored, so a later
    /// proxy, connection or privacy save, which derive from the base, carry these disk settings with
    /// them. An engine that refuses puts the file and this run's view back to what they held, and the
    /// answer is the engine's own line.
    async fn save_advanced(&mut self, change: AdvancedChange) -> bool {
        if let Err(problem) = validate_advanced(&change) {
            self.notify(Notice::Error(problem.message().to_owned()));
            return false;
        }
        let previous = match self
            .write_config_with(move |config| {
                let previous = AdvancedView::of(config);
                change.apply_to(config);
                Ok(previous)
            })
            .await
        {
            Ok(previous) => previous,
            Err(problem) => {
                self.notify(Notice::Error(problem));
                return false;
            }
        };
        let running = AdvancedView::of(&self.config);
        change.apply_to(&mut self.config);
        let disk = self.config.disk_settings();
        match self.engine.session().set_disk_settings(disk).await {
            Ok(()) => {
                self.base_settings.set_disk(disk);
                true
            }
            Err(error) => {
                let line = map::clean(&error.to_string());
                tracing::warn!(error = %line, "the disk settings could not be applied to the engine");
                running.apply_to(&mut self.config);
                let rollback = self
                    .write_config_with(move |config| {
                        previous.apply_to(config);
                        Ok(())
                    })
                    .await;
                self.notify(Notice::Error(match rollback {
                    Ok(()) => line,
                    Err(reason) => format!("{line} The file could not be put back: {reason}"),
                }));
                false
            }
        }
    }

    /// An Updates section saved: the switch written into `config.yaml`, then the checker given the
    /// new switch and this run's network, in that order, so a save the file refused switches
    /// nothing. The answer to switching on does not wait for the check: the checker runs it on its
    /// own task, and `available` arrives with a later read - the publish that follows this save
    /// already carries the file's new switch.
    async fn save_updates(&mut self, change: UpdatesChange) -> bool {
        let check = change.check;
        if !self
            .save_config(move |config| config.check_updates = Some(check))
            .await
        {
            return false;
        }
        self.config.check_updates = Some(check);
        self.set_updates_network();
        true
    }

    /// The media player this TUI starts a file in, saved: checked with the same rule a file is read
    /// with, then written into this machine's `config.yaml` (only the `player:` key changes, through
    /// the same edit every save makes), and the next snapshot carries it, so the next play starts it.
    /// Nothing is started here: the program and its arguments are the person's own, on their own
    /// machine.
    async fn save_player(&mut self, player: PlayerConfig) {
        if let Some(problem) = player_problem(&player) {
            self.notify(Notice::Error(problem));
            return;
        }
        let saved = player.clone();
        if self
            .save_config(move |config| {
                config.player = saved;
            })
            .await
        {
            self.config.player = player;
            self.notify(Notice::Info(SAVED.to_owned()));
        }
    }

    /// A proxy section saved: resolved against the password the file holds, validated, written, then
    /// applied to the running engine, in that order and all inside this one task. A change the checks
    /// refuse writes nothing and leaves the engine as it was. Commands are answered one at a time, so
    /// two saves in quick succession leave the engine on the second.
    ///
    /// The resolve and the check happen on the file as it is read for the write, so `Keep` keeps the
    /// password actually stored (and only for the same address) and a SOCKS5 login is judged with it put
    /// back in.
    ///
    /// The engine can still refuse after the write: its new network stack may fail to build (a listen
    /// address that will not bind again, say), and it then stays on the previous setting. The file and
    /// this run's view are put back to that previous setting too, so nothing claims a proxy the engine
    /// is not using, and the person is told.
    ///
    /// `self.config.proxy` is the proxy the engine runs, and only this save changes it: the other saves
    /// write the file's own `proxy:` back as they found it, so a proxy somebody typed into the file by
    /// hand takes effect at the next start and the view never shows one the engine is not using. A
    /// rollback therefore puts back the proxy the engine kept, which a hand edit may have made different
    /// from the one the file is given back.
    async fn save_proxy(&mut self, change: ProxyChange) -> bool {
        let running = self.config.proxy.clone();
        let saved = self
            .save_config_with(move |config| {
                let previous = config.proxy.clone();
                let resolved = change
                    .resolve(config.proxy.as_ref())
                    .map_err(|problem| problem.message())?;
                if let Some(setting) = &resolved {
                    setting.validate().map_err(|problem| problem.message())?;
                }
                config.proxy = resolved.clone();
                Ok((resolved, previous))
            })
            .await;
        let Some((resolved, previous)) = saved else {
            return false;
        };
        self.config.proxy = resolved.clone();
        let session = self.engine.session().clone();
        let previous_network = session.network_settings();
        let asked = engine_network(
            &self.base_settings,
            &self.binding,
            resolved.as_ref(),
            self.offline,
        );
        let applied = apply_now(
            &session,
            resolved.as_ref(),
            &self.base_settings,
            &self.binding,
            self.offline,
        )
        .await;
        let Err(problem) = applied else {
            // The engine is on the new proxy: the checker's next check goes out the same way.
            self.set_updates_network();
            return true;
        };
        tracing::warn!(error = %problem, "the saved proxy could not be applied to the engine");
        if after_failure(
            FailedStep::Network,
            &asked,
            &session.network_settings(),
            &previous_network,
        ) == FailedSave::Stands
        {
            // Failed closed: the engine holds the new proxy under its binding and sends nothing until
            // it can build its network on it. That is the setting in force, so it stays saved.
            self.set_updates_network();
            self.notify(Notice::Error(saved_not_applied(&problem)));
            return false;
        }
        // The engine kept the previous setting; so do the file and this run's view.
        self.config.proxy = running;
        let line = match self
            .write_config_with(move |config| {
                config.proxy = previous;
                Ok(())
            })
            .await
        {
            Ok(()) => not_applied(&problem),
            Err(rollback) => not_rolled_back(&problem, &rollback),
        };
        self.notify(Notice::Error(line));
        false
    }

    /// An alternative-limits section saved: checked, then written, in that order, so a section the
    /// file could not take changes nothing in this run. Rates and schedule only - `active` is not
    /// this save's to move ([`crate::AltSpeedConfig::apply`]).
    ///
    /// The engine follows the switch, so it follows a save of the pair the switch is on: while the
    /// alternative pair is in force the rates this save wrote *are* the rates in force, and they go
    /// to the engine the moment the write lands; with the switch off the normal pair is what runs
    /// and this save moves nothing the engine is under. That is the same rule the server's own
    /// route runs, so a local run and a server answer a rates save alike.
    ///
    /// A schedule that differs from the one the file had is sent to the loop through `alt_updates`,
    /// which is the one way the loop learns what the file says now (see [`crate::alt_speed::spawn`]):
    /// an edit that moves an edge across now shows up as the loop's next reading, and the loop
    /// judges by the new window because the update arrives before the tick it lands with. The
    /// update carries the switch with it, which is what lets an update that enables a schedule
    /// re-seed the loop's memory the way a start seeds it.
    async fn save_alt_speed(&mut self, change: AltSpeedView) -> bool {
        if let Err(problem) = validate_alt_speed(&change) {
            self.notify(Notice::Error(problem.message().to_owned()));
            return false;
        }
        let schedule_changed = change.schedule != self.config.alt_speed.schedule;
        let mut section = self.config.alt_speed.clone();
        section.apply(&change);
        let written = {
            let section = section.clone();
            self.save_config(move |config| {
                config.alt_speed.apply(&section);
            })
            .await
        };
        if !written {
            return false;
        }
        self.config.alt_speed = section.clone();
        if schedule_changed {
            // A send only ever fails when the loop has stopped for good, which between here and
            // the run's own stop means a scheduler that died of its own accord. Its replacement -
            // if the run lives - starts from the file the same save just wrote (see
            // [`crate::alt_speed::spawn`]'s start rule), so the window is not lost either way.
            if let Some(updates) = &self.alt_updates {
                let _ = updates.send((section.schedule, self.config.alt_speed.active));
            }
        }
        if self.config.alt_speed.active {
            // The switch is on, so the pair this save just wrote is the pair in force: the engine
            // comes under it, through the derivation every other hand on these limits uses.
            self.engine
                .session()
                .set_rate_limit(self.config.engine_limits());
        }
        true
    }

    /// A seeding section saved: checked, then written, then applied, in that order, so a section
    /// the file could not take changes nothing in this run. The whole section is written - the
    /// ratio, the minutes and the action - and the limits go to the engine the moment the write
    /// lands, which is the same order the alternative pair's save runs in.
    ///
    /// The channel the seeding task reads is updated after the write, in the same place the engine
    /// is put under the new limits, so the file, the engine and the task cannot disagree: a save
    /// that is refused changes none of the three.
    async fn save_seeding(&mut self, change: SeedingView) -> bool {
        if let Err(problem) = validate_seeding(&change) {
            self.notify(Notice::Error(problem.message().to_owned()));
            return false;
        }
        let written = {
            let change = change.clone();
            self.save_config(move |config| {
                config.seeding = change;
            })
            .await
        };
        if !written {
            return false;
        }
        self.config.seeding = change.clone();
        self.report(self.engine.session().set_seed_limits(change.limits()));
        if let Some(sender) = &self.seeding_tx {
            let _ = sender.send_replace(change);
        }
        true
    }

    /// A connection section saved: checked, then written, then applied to the running engine, in that
    /// order and all inside this one task. The file holds the two keys the save moves - the port and
    /// the whole `connection:` section - and the write is one rename, so both land or neither.
    ///
    /// The engine is put under the network first (the port and the two forwarding switches), because
    /// that is the step that can fail and it changes nothing when it does; the limits and the
    /// encryption go in after, which is the step that closes peers on a lowered limit. A failure
    /// puts the file and this run's view back, and, when the network had already changed, the engine
    /// too. The port moves only when the switch is off and either the number moved or the run was on a
    /// drawn port: turning `random_port` on keeps the port the engine has until the next start, and the
    /// file keeps the number the person wrote.
    async fn save_connection(&mut self, change: ConnectionChange) -> bool {
        let running = self.config.clone();
        if let Err(problem) = validate_connection(&change) {
            self.notify(Notice::Error(problem.message().to_owned()));
            return false;
        }
        let saved = self
            .save_config_with(move |config| {
                let previous = (config.listen_port, config.connection);
                config.listen_port = change.listen_port;
                config.connection = change.config();
                Ok((change, previous))
            })
            .await;
        let Some((change, previous)) = saved else {
            return false;
        };
        self.config.listen_port = change.listen_port;
        self.config.connection = change.config();
        let session = self.engine.session().clone();
        // The engine's own connection settings, before the change, so a failed limits step can put
        // them back: the PEX switch lives in this value and is not this save's to move.
        let before = session.connection_settings();
        // The base the network settings are derived over: the run's own settings, with the switches
        // this save chose and the port this save moves, if any. The addresses keep their own IP -
        // loopback in a test, wildcards in a run - and only the port changes.
        let next = next_base(
            &self.base_settings,
            &change.config(),
            port_change(
                (running.listen_port, &running.connection),
                (change.listen_port, &change.config()),
            ),
        );
        let previous_network = session.network_settings();
        let asked = engine_network(
            &next,
            &self.binding,
            self.config.proxy.as_ref(),
            self.offline,
        );
        let network_applied = session.set_network_settings(asked.clone()).await;
        // The limits, the encryption and PEX (the privacy section's: the run's own value, never reset
        // by this save), over the engine's own connection settings.
        let connection_for = |mut connection: fbt::ConnectionSettings| {
            connection.max_peers_global = change.max_connections;
            connection.max_peers_per_torrent = change.max_connections_per_torrent;
            connection.encryption = change.encryption.policy();
            connection.pex_enabled = self.config.privacy.pex;
            connection
        };
        let mut error_line = String::new();
        if let Err(error) = network_applied {
            let reason = map::clean(&error.to_string());
            tracing::warn!(error = %reason, "the connection settings could not be applied to the engine");
            if after_failure(
                FailedStep::Network,
                &asked,
                &session.network_settings(),
                &previous_network,
            ) == FailedSave::Stands
            {
                // Failed closed: the engine holds the new network under its binding and sends nothing
                // until it can build it. That is the setting in force, so it stays saved, and the
                // limits go in beside it.
                self.base_settings = next;
                if let Err(e) = session
                    .set_connection_settings(connection_for(session.connection_settings()))
                    .await
                {
                    tracing::warn!(error = %e, "the connection limits could not be applied");
                }
                self.notify(Notice::Error(saved_not_applied(&reason)));
                return false;
            }
            error_line = match error {
                // The port the engine was asked to bind, which is the saved one when the port
                // moves and the run's own (a drawn one, say) when only a switch changed.
                SessionError::Bind(io) => port_not_free(
                    next.listen_addrs
                        .first()
                        .map_or(change.listen_port, |a| a.port()),
                    &io.to_string(),
                ),
                _ => reason,
            };
        } else if let Err(error) = session
            .set_connection_settings(connection_for(session.connection_settings()))
            .await
        {
            error_line = map::clean(&error.to_string());
            if after_failure(
                FailedStep::AfterNetwork,
                &asked,
                &session.network_settings(),
                &previous_network,
            ) == FailedSave::Stands
            {
                // Rolling the network back would unbind the engine: the save stands, bound.
                self.base_settings = next;
                self.notify(Notice::Error(saved_partly(&error_line)));
                return false;
            }
            // The network step succeeded and the engine is on the new network: put it back, best
            // effort, alongside the connection settings read before the change.
            if let Err(e) = session.set_network_settings(previous_network).await {
                tracing::warn!(error = %e, "the connection rollback could not restore the engine");
            }
            if let Err(e) = session.set_connection_settings(before).await {
                tracing::warn!(error = %e, "the connection rollback could not restore the engine");
            }
        }
        if error_line.is_empty() {
            self.base_settings = next;
            return true;
        }
        // A failure after the write: the file and this run's view go back to what they were, and the
        // line says what happened. The file's own previous values are restored, which may differ
        // from this run's after a hand edit.
        self.config.listen_port = running.listen_port;
        self.config.connection = running.connection;
        let rollback = self
            .write_config_with(move |config| {
                config.listen_port = previous.0;
                config.connection = previous.1;
                Ok(())
            })
            .await;
        let line = match rollback {
            Ok(()) => error_line,
            Err(reason) => format!("{error_line} The file could not be put back: {reason}"),
        };
        self.notify(Notice::Error(line));
        false
    }

    /// A privacy section saved: checked against the interfaces the machine has now, written, then
    /// applied to the running engine - the network first (the DHT and local peer discovery switches,
    /// the interface binding and the listen addresses it implies), then PEX - and only then stored as
    /// what this run is on. The overrides go on in the one order ([`engine_network`]), so a proxy or
    /// `--offline` still keeps off what they keep off. Limits and encryption are not touched.
    ///
    /// The network step is the one that can fail. When it fails and the engine kept what it had (a
    /// refusal before anything changed), the file and this run's view go back, as for any refused save.
    /// A change that binds to an interface fails closed instead: the engine keeps the value it was
    /// asked for and sends nothing until it can build its network on it, so the save stands - the file
    /// says what the engine holds - and the line says that nothing goes out until then. Which of the two
    /// happened is read back from the engine, never assumed.
    async fn save_privacy(&mut self, change: PrivacyConfig) -> bool {
        let list = list_now(&self.interfaces).await;
        if let Err(problem) = validate_privacy(&change, &list, self.binding.name.as_deref()) {
            self.notify(Notice::Error(problem.message().to_owned()));
            return false;
        }
        let running = self.config.privacy.clone();
        // A source that changed is loaded once the save stands (never while it is answered: the load runs
        // on the loader's own task).
        let reload = running.blocklist != change.blocklist;
        let saved = {
            let change = change.clone();
            self.save_config_with(move |config| {
                let previous = config.privacy.clone();
                config.privacy = change;
                Ok(previous)
            })
            .await
        };
        let Some(previous) = saved else {
            return false;
        };
        self.config.privacy = change.clone();
        let session = self.engine.session().clone();
        let next = privacy_base(&self.base_settings, &change);
        let binding = Binding::resolve(change.interface.as_deref(), &list);
        let asked = engine_network(&next, &binding, self.config.proxy.as_ref(), self.offline);
        let before = session.connection_settings();
        let previous_network = session.network_settings();
        let with_pex = |mut connection: fbt::ConnectionSettings| {
            connection.pex_enabled = change.pex;
            connection
        };
        let mut error_line = None;
        if let Err(error) = session.set_network_settings(asked.clone()).await {
            let reason = map::clean(&error.to_string());
            tracing::warn!(error = %reason, "the privacy settings could not be applied to the engine");
            if after_failure(
                FailedStep::Network,
                &asked,
                &session.network_settings(),
                &previous_network,
            ) == FailedSave::Stands
            {
                // Failed closed: the engine holds the binding it was asked for and sends nothing until
                // it can build its network on it. That is the setting in force, so it stays saved.
                self.base_settings = next;
                self.binding = binding;
                if let Err(e) = session
                    .set_connection_settings(with_pex(session.connection_settings()))
                    .await
                {
                    tracing::warn!(error = %e, "the PEX switch could not be applied");
                }
                if reload {
                    self.load_blocklist();
                }
                // Failed closed: the engine holds the new binding, so the checker's next check
                // goes out the same way.
                self.set_updates_network();
                self.notify(Notice::Error(saved_not_applied(&reason)));
                return false;
            }
            error_line = Some(reason);
        } else if let Err(error) = session
            .set_connection_settings(with_pex(session.connection_settings()))
            .await
        {
            let reason = map::clean(&error.to_string());
            tracing::warn!(error = %reason, "the PEX switch could not be applied");
            if after_failure(
                FailedStep::AfterNetwork,
                &asked,
                &session.network_settings(),
                &previous_network,
            ) == FailedSave::Stands
            {
                // Putting the network back would unbind the engine: the save stands, bound, and the
                // line says what the engine did not take.
                self.base_settings = next;
                self.binding = binding;
                if reload {
                    self.load_blocklist();
                }
                // The engine is on the new binding: the checker's next check goes out the same
                // way.
                self.set_updates_network();
                self.notify(Notice::Error(saved_partly(&reason)));
                return false;
            }
            error_line = Some(reason);
            // The network had changed: put it back, best effort, as it was.
            if let Err(e) = session.set_network_settings(previous_network).await {
                tracing::warn!(error = %e, "the privacy rollback could not restore the engine");
            }
            if let Err(e) = session.set_connection_settings(before).await {
                tracing::warn!(error = %e, "the privacy rollback could not restore the engine");
            }
        }
        let Some(error_line) = error_line else {
            self.base_settings = next;
            // Logged, not sent: the save stands and its answer is `Saved.`, and the view already says
            // the run is waiting (`interface_up`). An error notice here would read as the save's answer.
            if let Some(name) = binding.name.as_deref()
                && !binding.up()
            {
                tracing::info!("{}", waiting_for(name));
            }
            self.binding = binding;
            if reload {
                self.load_blocklist();
            }
            // The engine is on the new network: the checker's next check goes out the same way.
            self.set_updates_network();
            return true;
        };
        // The engine kept what it had: so do the file and this run's view.
        self.config.privacy = running;
        let rollback = self
            .write_config_with(move |config| {
                config.privacy = previous;
                Ok(())
            })
            .await;
        let line = match rollback {
            Ok(()) => error_line,
            Err(reason) => format!("{error_line} The file could not be put back: {reason}"),
        };
        self.notify(Notice::Error(line));
        false
    }

    /// The watcher listed the interfaces: when the configured interface's addresses are not the ones
    /// the engine holds, the engine is moved onto them - only `bind` and the listen addresses, nothing
    /// else - and while it is missing, onto none. Runs in this task, between commands, and reads the
    /// configured name now, so it never races a save. A change the engine could not take is tried again
    /// with the next list, because the comparison is with what the engine holds.
    async fn rebind(&mut self) {
        let list = self.interface_lists.borrow_and_update().clone();
        let next = Binding::resolve(self.config.privacy.interface.as_deref(), &list);
        let Some(name) = next.name.clone() else {
            let moved = self.binding != next;
            self.binding = next;
            // The binding moved: the checker's next check goes out on the new one, the same
            // handover a privacy save makes.
            if moved {
                self.set_updates_network();
            }
            return;
        };
        let session = self.engine.session().clone();
        let current = session.network_settings();
        let wanted = rebound(&current, &self.base_settings, &next, self.offline);
        let went_away = self.binding.up() && !next.up();
        let moved = self.binding != next;
        self.binding = next;
        // The binding moved: the checker's next check goes out on the new one, the same
        // handover a privacy save makes.
        if moved {
            self.set_updates_network();
        }
        if wanted == current {
            // The engine is where it should be (a save or its own retry got it there): a later
            // failure with the same words is news again.
            self.rebind_problem = None;
            return;
        }
        match session.set_network_settings(wanted).await {
            Err(e) => {
                let text = e.to_string();
                if self.rebind_problem.as_deref() != Some(text.as_str()) {
                    tracing::warn!(error = %text, "the engine could not move to the interface's new addresses");
                }
                self.rebind_problem = Some(text);
            }
            Ok(()) => {
                if self.rebind_problem.take().is_some() {
                    tracing::info!("the engine moved to the interface's addresses");
                }
            }
        }
        if went_away {
            self.notify(Notice::Error(waiting_for(&name)));
        }
    }

    /// A downloads section saved: validated, then written, then applied, in that order, so a section the
    /// file could not take changes nothing in this run. A run driving its own engine serves no folders to
    /// anybody else, so it is confined to nothing (`roots` is `None`) and may name the program.
    async fn save_downloads(&mut self, change: DownloadsChange) -> bool {
        if let Err(problem) = validate_downloads(&change, None) {
            self.notify(Notice::Error(problem.message().to_owned()));
            return false;
        }
        let default_dir = change.default_dir.clone();
        let mut downloads = self.config.downloads.clone();
        downloads.apply(&change);
        let written = {
            let default_dir = default_dir.clone();
            let downloads = downloads.clone();
            self.save_config(move |config| {
                config.download_dir = default_dir;
                config.downloads = downloads;
            })
            .await
        };
        if !written {
            return false;
        }
        self.config.download_dir = default_dir.clone();
        self.config.downloads = downloads.clone();
        self.automation.update(default_dir, downloads);
        true
    }

    /// The settings as a screen reads them: the normal pair as the file holds it, this run's
    /// downloads section, the alternative pair with its window, and the two complaints the
    /// automation last filed. The program is editable because the engine runs here.
    ///
    /// `speed` is the config's `limits:`, not whatever the engine is under: while the alternative
    /// pair is in force the two differ, and a screen that read the engine would show the
    /// alternative rates under a heading that edits the normal ones - and then submit them back as
    /// if the person had meant them (see [`SettingsView::speed`]).
    fn settings_view(&self) -> SettingsView {
        let (watch_problem, on_complete_problem) = self.automation.problems();
        let downloads = &self.config.downloads;
        SettingsView {
            speed: self.config.limits.into(),
            downloads: DownloadsView {
                default_dir: self.config.download_dir.clone(),
                unfinished_dir: downloads.unfinished_dir.clone(),
                start_paused: downloads.start_paused,
                watch_dir: downloads.watch_dir.clone(),
                on_complete: OnCompleteView {
                    program: downloads.on_complete.clone(),
                    editable: true,
                },
                watch_problem,
                on_complete_problem,
            },
            // The CLI keeps the proxy password in `config.yaml`; the view says only whether there is one.
            proxy: ProxyView::of(self.config.proxy.as_ref(), PasswordStorage::ConfigFile),
            alt_speed: self.config.alt_speed.clone(),
            seeding: self.config.seeding.clone(),
            connection: ConnectionView {
                listen_port: self.config.listen_port,
                port_in_use: self
                    .engine
                    .session()
                    .local_addrs()
                    .first()
                    .map(|addr| addr.port()),
                random_port: self.config.connection.random_port,
                upnp: self.config.connection.upnp,
                natpmp: self.config.connection.natpmp,
                max_connections: self.config.connection.max_connections,
                max_connections_per_torrent: self.config.connection.max_connections_per_torrent,
                encryption: self.config.connection.encryption,
                incoming_off_for_proxy: self
                    .config
                    .proxy
                    .as_ref()
                    .is_some_and(|proxy| proxy.is_set()),
            },
            privacy: PrivacyView {
                blocklist_state: self.blocklist.state(),
                ..PrivacyView::read(
                    &self.config.privacy,
                    self.engine.session(),
                    &self.binding,
                    &self.interface_lists.borrow(),
                )
            },
            advanced: AdvancedView::of(&self.config),
            updates: Some(UpdatesView {
                check: self.config.check_updates,
                version: crate::update::running_version().into(),
                available: self.checker.available(),
            }),
        }
    }

    /// Asks the loader for the blocklist the running privacy section names (or for an empty filter when
    /// it names none), reached the way the engine is: through its proxy and on its interface. The load
    /// runs on the loader's task; its result reaches the view through [`Self::blocklist`]'s state.
    fn load_blocklist(&self) {
        self.blocklist.request(
            self.config.privacy.blocklist.clone(),
            crate::blocklist::Network {
                proxy: self.config.proxy.clone(),
                binding: self.binding.clone(),
                offline: self.offline,
            },
        );
    }

    /// How the update check reaches the network now: the proxy this run's engine is on, the
    /// interface binding it holds and `--offline` - the same network the blocklist fetch goes out
    /// on.
    fn updates_network(&self) -> crate::blocklist::Network {
        crate::blocklist::Network {
            proxy: self.config.proxy.clone(),
            binding: self.binding.clone(),
            offline: self.offline,
        }
    }

    /// Gives the checker the network the blocklist fetches go out on, with the switch as this run's
    /// file has it: called after every save that moves that network - a proxy or a privacy save -
    /// so the next check goes out the way the engine does.
    fn set_updates_network(&self) {
        let on = self.config.check_updates == Some(true);
        self.checker.set(on, self.updates_network());
    }

    /// Writes the config file after `change` has been made to it, leaving everything else in it alone: it
    /// is read first, only what `change` touches differs. The write goes through a blocking thread
    /// because this task answers commands and should not wait on a disk. True when the file was written;
    /// otherwise the reason is already a notice.
    async fn save_config(&self, change: impl FnOnce(&mut Config) + Send + 'static) -> bool {
        self.save_config_with(move |config| {
            change(config);
            Ok(())
        })
        .await
        .is_some()
    }

    /// [`save_config`](Self::save_config) with a change that may refuse: `change` sees the config as
    /// read for the write and either alters it and returns a value, or returns the one line to show,
    /// in which case nothing is written. `Some` with that value when the file was written; otherwise the
    /// reason is already a notice.
    async fn save_config_with<T: Send + 'static>(
        &self,
        change: impl FnOnce(&mut Config) -> Result<T, String> + Send + 'static,
    ) -> Option<T> {
        match self.write_config_with(change).await {
            Ok(value) => Some(value),
            Err(problem) => {
                self.notify(Notice::Error(problem));
                None
            }
        }
    }

    /// The body of [`save_config_with`](Self::save_config_with): the same read, change and write, with
    /// the reason it did not happen handed back (display-safe) instead of sent as a notice, for a caller
    /// that has more to say around it.
    async fn write_config_with<T: Send + 'static>(
        &self,
        change: impl FnOnce(&mut Config) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let paths = self.paths.clone();
        let fallback = self.config.clone();
        // The one edit every save makes ([`Config::edit_file`]): the file as it is now, changed only
        // where `change` changes it. No file yet, or one that could not be opened at all: what this run
        // started with, which is what the file would have said - its download folder included, already
        // rooted in the library.
        let outcome =
            tokio::task::spawn_blocking(move || Config::edit_file(&paths, Some(fallback), change))
                .await;
        match outcome {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(problem)) => Err(map::clean(&problem)),
            Err(joined) => Err(map::clean(&format!(
                "the config could not be written: {joined}"
            ))),
        }
    }

    /// One [`Command::ListDirs`] answered, on the blocking pool where reading directories belongs: this
    /// task answers commands and does not wait on a disk for any of them (see [`save_config`](Self::save_config)
    /// for the same arrangement). The answer is kept in `self.dirs` so the publish that follows this
    /// command carries it, and every publish after that keeps carrying it until another listing replaces
    /// it - a screen draws snapshots rather than replies.
    ///
    /// A folder that could not be listed is still an answer: its reason goes in the listing and nothing
    /// is sent to the notice queue, because a picker shows that reason beside the folder it failed on.
    async fn list_dirs(&mut self, path: Option<PathBuf>) {
        let asked = path.clone();
        // Which folders may be named at all is this backend's own rule, and reading it costs no directory
        // reads (see `browse_paths`); the task below does all of those.
        let browsable = browse_paths(&self.config.download_dir);
        let roots = browsable.clone();
        let outcome = tokio::task::spawn_blocking(move || listing_of(browsable, path)).await;
        self.dirs = Some(match outcome {
            Ok(listing) => listing,
            // A blocking task that was dropped takes its answer with it, which is the only way this
            // command fails outright. The reason goes where a picker reads reasons, and the root list
            // comes from the same rule the answer would have used.
            Err(joined) => DirListing {
                path: asked,
                roots,
                dirs: Vec::new(),
                error: Some(format!("the folder could not be listed: {joined}")),
            },
        });
    }

    /// The watched pane, or `None` when there is nothing to show for it: the torrent went
    /// away, or its detail cannot be taken yet (a magnet whose metadata has not arrived).
    async fn detail_for(&self, id: &TorrentId, tab: DetailTab) -> Option<Detail> {
        let torrent = self.torrent(id)?;
        match tab {
            DetailTab::Files => torrent
                .files()
                .await
                .ok()
                .map(|files| Detail::Files(map::file_rows(files))),
            DetailTab::Peers => torrent
                .peers()
                .await
                .ok()
                .map(|peers| Detail::Peers(map::peer_rows(peers))),
            DetailTab::Trackers => torrent
                .trackers()
                .await
                .ok()
                .map(|trackers| Detail::Trackers(map::tracker_rows(trackers))),
            // `pieces()` is the verified bitmap, which is exactly the row of squares.
            DetailTab::Pieces => torrent.pieces().await.ok().map(|pieces| Detail::Pieces {
                have: (0..pieces.len()).map(|piece| pieces.get(piece)).collect(),
            }),
        }
    }

    /// One [`Command::Stream`] answered: a path when the file is whole on disk
    /// (decision 4), a loopback stream URL otherwise. The endpoint starts on the
    /// first stream it is asked for and is kept for the run, shut down with the
    /// engine. A paused torrent whose data is missing says so beside the play
    /// target, because playback will stop where the download does.
    async fn stream(&mut self, id: &TorrentId, wanted: Option<usize>) {
        let Some(torrent) = self.torrent(id) else {
            return self.no_torrent();
        };
        let status = torrent.status();
        // The file list to pick from. A torrent that has no metadata has no
        // file list yet; a `files()` failure for any other reason is reported
        // with its own reason rather than as "no metadata yet".
        let files = match torrent.files().await {
            Ok(files) => files,
            Err(fbt::SessionError::NoMetadata) => {
                return self.notify(Notice::Error("the torrent has no metadata yet".to_owned()));
            }
            Err(error) => return self.notify(Notice::Error(map::clean(&error.to_string()))),
        };
        // The file to play: the wanted one, or the largest non-pad file. A
        // torrent whose files are all pads has no playable file.
        let Some(index) = choose_file(&files, wanted) else {
            return self.notify(Notice::Error("the torrent has no playable file".to_owned()));
        };
        let Some(file) = files.get(index) else {
            return self.notify(Notice::Error(
                "the file index is not a playable file".to_owned(),
            ));
        };
        // Playing a file is the person asking for that file now: it goes to High priority if it is below
        // it and its pieces are asked for in order, and the torrent's other files keep what they had. The
        // server's two play routes do the same thing for the same reason
        // ([`crate::engine::prefer_for_playback`]). Asked for before the source is chosen, so the file the
        // player is about to read is the one this run is already pulling by the time the answer is on its
        // way.
        prefer_for_playback(&torrent, index).await;
        // The length of what is on disk, read off the blocking pool: this task
        // answers commands and does not wait on a disk (see `save_config`).
        let path = status.save_path.join(&file.path);
        let stat = path.clone();
        let on_disk_len = tokio::task::spawn_blocking(move || {
            std::fs::metadata(&stat)
                .ok()
                .and_then(|meta| meta.len().into())
        })
        .await
        .ok()
        .flatten();
        let choice = local_source(status.state, file, on_disk_len);
        let title = file_name(file);
        match choice {
            Choice::Path => {
                self.notify(Notice::Play(crate::client::PlayTarget::new(
                    &title,
                    PlaySource::Path(path),
                )));
            }
            Choice::Stream => {
                // The endpoint starts on the first stream and is kept: a player
                // re-requests the URL on every seek, and the tokens outlive this
                // command.
                let endpoint = match self.stream.as_ref() {
                    Some(endpoint) => endpoint,
                    None => {
                        let session = self.engine.session().clone();
                        match LocalEndpoint::start(session).await {
                            Ok(endpoint) => {
                                self.stream = Some(endpoint);
                                self.stream.as_ref().expect("the endpoint just started")
                            }
                            Err(problem) => {
                                return self.notify(Notice::Error(map::clean(&problem)));
                            }
                        }
                    }
                };
                // A paused torrent with missing data will not finish, and playback
                // stops where the download does: say so beside the play target.
                if status.state == fbt::TorrentState::Paused && file.downloaded < file.len {
                    self.notify(Notice::Info(
                        "The torrent is paused: playback stops where the download does".to_owned(),
                    ));
                }
                self.notify(Notice::Play(crate::client::PlayTarget::new(
                    &title,
                    PlaySource::Url(endpoint.url_for(id, index)),
                )));
            }
        }
    }

    /// The session's handle for a row id. A row id is the v1 hash, or the first twenty
    /// bytes of a v2-only torrent's, and the session finds either by its wire hashes.
    fn torrent(&self, id: &TorrentId) -> Option<TorrentHandle> {
        let v1: InfoHashV1 = id.0.parse().ok()?;
        self.engine.session().torrent(&InfoHashes::from_v1(v1))
    }

    /// One line for the screen. It is dropped when the queue is full: a backend must not
    /// wait on a screen that has stopped reading.
    fn notify(&self, notice: Notice) {
        let _ = self.notices.try_send(notice);
    }

    /// Reports a command that the engine refused. Success needs no line: the snapshot it
    /// changes is the answer.
    fn report(&self, result: Result<(), SessionError>) {
        if let Err(error) = result {
            self.notify(Notice::Error(map::clean(&error.to_string())));
        }
    }

    fn no_torrent(&self) {
        self.notify(Notice::Error(NO_TORRENT.to_owned()));
    }
}

/// The file's name, its last path component: what a play target is called.
fn file_name(file: &fbt::FileStatus) -> String {
    file.path.file_name().map_or_else(
        || "file".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}
