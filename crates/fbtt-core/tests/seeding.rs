//! The seeding limits end to end: the limits a config hands the engine at start, the save that
//! reaches the running engine, and the action the task takes when a torrent reaches the limit.
//! A library in a temporary directory, an engine on loopback with nothing that could leave the
//! machine, and one lone seeding torrent per test - ratio 0 is hit by any seeding torrent at its
//! next check, so no peer is needed to show the limit firing. The idle status interval is
//! shortened in the test's own settings, so a torrent with no peers ticks often enough for the
//! limit to be reached inside the deadline.

use std::path::PathBuf;
use std::time::Duration;

use fbtt_core::{
    AddSource, Client, Command, Config, LibraryLock, LocalBackend, RowState, SeedAction,
    SeedingConfig, SettingsChange, SettingsCommand, TorrentId,
};
use tokio::task::JoinHandle;

mod support;
use support::*;

/// A library with one complete torrent on disk, started on a loopback session with the idle
/// interval shortened. The torrent is added by the test that wants it: the action the task
/// reads is the watch value at the moment of the event, so a test that changes the action by
/// hand has to add the torrent after the save, never before it.
struct Started {
    // Held so the library outlives the test: dropping it deletes the scratch directory the
    // torrent and the engine write to.
    #[allow(dead_code)]
    lib: Library,
    client: Client,
    task: JoinHandle<Result<(), String>>,
    session: fbt::Session,
    id: TorrentId,
    file: PathBuf,
    /// The payload's own bytes: the file the torrent was made from, kept whole by a remove.
    content: Vec<u8>,
    /// The `.torrent` the torrent was added with.
    torrent: Vec<u8>,
}

/// Writes the payload, hashes it into a `.torrent`, starts the backend on the config given and
/// returns what the test needs to add the torrent itself. The config is the library's own with
/// the seeding section the test wants: its download folder is absolute, as a run works on.
async fn start(lib: Library, config: Config) -> Started {
    // The tag names the payload too: a library seeded under this tag holds a torrent nobody else's
    // hooks are armed for (see [`sample_for`]).
    let content = sample_for(MIB, "seed");
    let file = write_file(&lib.config.download_dir, "payload.bin", &content);
    let torrent = torrent_for(&file).await;
    let metainfo = fbt::Metainfo::from_bytes(&torrent).expect("the torrent we just made");
    let id = id_of(&metainfo.info_hashes);
    let mut settings = loopback(&config);
    // The idle tick is the one interval that stands between a lone seeding torrent and its limit
    // check; the 5 s default would leave every test waiting for one.
    settings.idle_status_interval = Duration::from_millis(100);
    let lock = LibraryLock::acquire(&lib.paths.lock_file()).expect("lock the library");
    let (client, task, session, _) = within(LocalBackend::start_for_test(
        settings, config, &lib.paths, lock,
    ))
    .await
    .expect("start the backend");
    Started {
        lib,
        client,
        task,
        session,
        id,
        file,
        content,
        torrent,
    }
}

/// Adds the torrent and waits for the notice that says it is in the library. A ratio-0 limit
/// can pause or remove the torrent in the same instant the check lands, so the wait stops at the
/// add and never at the state, which is then already gone.
async fn add_and_wait_seeding(started: &mut Started) {
    assert!(
        started.client.send(Command::Add {
            source: AddSource::File(started.torrent.clone()),
            dir: None,
        }),
        "the queue takes the torrent"
    );
    assert_eq!(
        info_text(notice(&mut started.client).await),
        "Added payload.bin"
    );
}

/// A config that names one seeding section, on top of the library's own.
fn seeding_config(
    lib: &Library,
    ratio: Option<f64>,
    minutes: Option<u64>,
    action: SeedAction,
) -> Config {
    Config {
        seeding: SeedingConfig {
            ratio,
            minutes,
            action,
        },
        ..lib.config.clone()
    }
}

/// The save a settings screen makes: the whole section, the way the route takes it, and the
/// notice that says it landed.
async fn save_seeding(client: &mut Client, section: SeedingConfig) {
    assert!(client.send(Command::Settings(SettingsCommand::Save(
        SettingsChange::Seeding(section),
    ))));
    assert_eq!(info_text(notice(client).await), "Saved.");
}

/// The limits a save writes reach the running engine, and a save with nothing to say clears them.
/// The engine reads the limits at the next status tick, so the assertion is on the session the
/// task drives - the save is synchronous, and the notice is what proves it landed.
#[tokio::test(flavor = "multi_thread")]
async fn a_saved_ratio_reaches_the_running_engine() {
    let lib = Library::new("seed_saved_ratio");
    let config = lib.config.clone();
    let mut started = start(lib, config).await;

    save_seeding(
        &mut started.client,
        SeedingConfig {
            ratio: Some(1.5),
            minutes: Some(90),
            action: SeedAction::Pause,
        },
    )
    .await;
    assert_eq!(
        started.session.seed_limits(),
        fbt::SeedLimits::new(Some(1.5), Some(Duration::from_secs(90 * 60))),
        "the save moved the engine under the limits the screen wrote"
    );

    save_seeding(
        &mut started.client,
        SeedingConfig {
            ratio: None,
            minutes: None,
            action: SeedAction::Pause,
        },
    )
    .await;
    assert_eq!(
        started.session.seed_limits(),
        fbt::SeedLimits::new(None, None),
        "a save that names no limits clears them"
    );

    shutdown(started.client, started.task).await;
}

/// A torrent that reaches the limit with the pause action is paused by the engine and the task
/// posts the line the plan gives, with the name the engine reported. The torrent is not called
/// anything twice: the engine already paused it, and the task only says so.
#[tokio::test(flavor = "multi_thread")]
async fn reaching_the_limit_with_pause_posts_the_message() {
    let lib = Library::new("seed_pause");
    let config = seeding_config(&lib, Some(0.0), None, SeedAction::Pause);
    let mut started = start(lib, config).await;
    add_and_wait_seeding(&mut started).await;

    assert_eq!(
        info_text(notice(&mut started.client).await),
        "Paused payload.bin: it reached the seeding limit.",
        "the task reported the limit the engine stopped the torrent for"
    );
    wait_for(&mut started.client, |snapshot| {
        row_of(snapshot, &started.id).is_some_and(|row| row.state == RowState::Paused)
    })
    .await;

    shutdown(started.client, started.task).await;
}

/// A torrent that reaches the limit with the remove action is removed keeping its files, and the
/// task posts the line the plan gives. The file stays where it was, whole, and the torrent is
/// gone from the list: a limit that only pauses is not this action.
#[tokio::test(flavor = "multi_thread")]
async fn reaching_the_limit_with_remove_removes_the_torrent_and_keeps_the_files() {
    let lib = Library::new("seed_remove");
    let config = seeding_config(&lib, Some(0.0), None, SeedAction::Remove);
    let mut started = start(lib, config).await;
    add_and_wait_seeding(&mut started).await;

    let notice = notice(&mut started.client).await;
    assert_eq!(
        info_text(notice),
        "Removed payload.bin: it reached the seeding limit. Its files were kept.",
        "the task reported the removal"
    );
    wait_for(&mut started.client, |snapshot| {
        row_of(snapshot, &started.id).is_none()
    })
    .await;
    let kept = std::fs::read(&started.file).expect("the kept file is still there");
    assert_eq!(kept, started.content, "and it is whole, byte for byte");

    shutdown(started.client, started.task).await;
}

/// The action the task acts on is the one in force at the moment the limit is reached, never a
/// copy taken when the task started. The config starts with the pause action; a save changes it
/// to remove before the torrent is added, and the torrent is then removed rather than paused.
#[tokio::test(flavor = "multi_thread")]
async fn the_action_is_read_at_the_moment_the_limit_is_reached() {
    let lib = Library::new("seed_live_action");
    let config = lib.config.clone();
    let mut started = start(lib, config).await;

    save_seeding(
        &mut started.client,
        SeedingConfig {
            ratio: Some(0.0),
            minutes: None,
            action: SeedAction::Remove,
        },
    )
    .await;
    add_and_wait_seeding(&mut started).await;

    assert_eq!(
        info_text(notice(&mut started.client).await),
        "Removed payload.bin: it reached the seeding limit. Its files were kept.",
        "the save changed the action the task reads at the moment of the event"
    );
    wait_for(&mut started.client, |snapshot| {
        row_of(snapshot, &started.id).is_none()
    })
    .await;

    shutdown(started.client, started.task).await;
}
