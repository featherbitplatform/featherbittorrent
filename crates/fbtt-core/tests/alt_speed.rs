//! The alternative speed limits end to end: the switch, the schedule, and the file that records
//! both. A library in a temporary directory, an engine on loopback with nothing that could leave
//! the machine, and - for the scheduler - a clock the test moves by hand, so an edge lands on the
//! next reading rather than on the next real minute.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use fbtt_core::{
    AltSpeedConfig, ClientParts, ClockTime, Command, Config, ConfigLoad, Day, LiveLimits, Paths,
    Schedule, SettingsChange, SettingsCommand, SettingsState, Snapshot,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

mod support;
use support::*;

/// Read `config.yaml` back as the `Config` the next run would load.
fn saved_config(paths: &Paths) -> Config {
    match Config::load(paths).expect("read the config back") {
        ConfigLoad::Loaded(config) => config,
        other => panic!("the saved config reads back clean, got {other:?}"),
    }
}

/// The rates the engine is under, in the KiB/s the test set them in.
fn session_kib(session: &fbt::Session) -> (u64, u64) {
    let rate = session.rate_limit();
    (rate.download / 1024, rate.upload / 1024)
}

/// The normal pair the settings view carries, which must be the file's normal pair no matter
/// which pair the engine is under.
fn view_speed(snapshot: &Snapshot) -> LiveLimits {
    match &snapshot.settings {
        SettingsState::Loaded(view) => view.speed,
        other => panic!("expected loaded settings, got {other:?}"),
    }
}

/// A library whose config names the alternative pair, with a schedule its own loop will not act
/// on unless a test says so: these tests drive the switch themselves.
fn alt_config(lib: &Library, download_kib: u64, upload_kib: u64, active: bool) -> Config {
    Config {
        alt_speed: AltSpeedConfig {
            download_kib,
            upload_kib,
            active,
            schedule: Schedule::default(),
        },
        ..lib.config.clone()
    }
}

/// A `ClockTime` from the two numbers a test states a reading in.
fn clock(hour: u8, minute: u8) -> ClockTime {
    ClockTime { hour, minute }
}

/// Whether this snapshot has its settings loaded, which every view read below needs.
fn loaded(snapshot: &Snapshot) -> bool {
    matches!(&snapshot.settings, SettingsState::Loaded(_))
}

/// The switch, the engine and the file move together - and the file keeps the answer.
///
/// The whole manual switch at once: the snapshot says which pair is in force, the session runs
/// under the alternative rates, the saved file has `active: true` so the next run starts the same
/// way, and flipping back puts the normal pair everywhere at once. The settings view keeps both
/// numbers honest while this happens: `speed` is the normal pair the whole time, and
/// `alt_speed.active` is the switch.
#[tokio::test(flavor = "multi_thread")]
async fn the_manual_switch_changes_the_engine_limits_and_the_file() {
    let lib = Library::new("alt_manual_switch");
    let config = alt_config(&lib, 100, 50, false);
    let (mut client, task, session) = lib.start_on(config.clone()).await;

    assert!(client.send(Command::Settings(SettingsCommand::Load)));
    let snap = wait_for(&mut client, loaded).await;
    assert_eq!(
        session_kib(&session),
        (0, 0),
        "unlimited rates are the engine's own zero"
    );
    assert_eq!(
        snap.alt_speed,
        Some(false),
        "the file's answer is in the snapshot"
    );
    assert_eq!(
        view_speed(&snap),
        LiveLimits::from(config.limits),
        "and the view's normal pair is the file's"
    );

    // Flip the switch: the alternative pair takes the engine, the file and the snapshot, from
    // the same command a window edge arrives as.
    assert!(client.send(Command::SetAltSpeed(true)));
    let snap = wait_for(&mut client, |s| s.alt_speed == Some(true)).await;
    assert_eq!(
        session_kib(&session),
        (100, 50),
        "the engine runs under the alternative pair while the switch is on"
    );
    let saved = saved_config(&lib.paths);
    assert!(saved.alt_speed.active, "the file records the switch");
    assert_eq!(
        (saved.alt_speed.download_kib, saved.alt_speed.upload_kib),
        (100, 50),
        "the alternative rates are the ones the run started with"
    );
    match &snap.settings {
        SettingsState::Loaded(view) => {
            assert!(view.alt_speed.active, "and the view agrees with the switch");
            assert_eq!(
                view.speed,
                LiveLimits::from(config.limits),
                "while the view's rates stay the normal pair"
            );
        }
        other => panic!("expected loaded settings, got {other:?}"),
    }

    // Flip back, and every one of the three follows at once.
    assert!(client.send(Command::SetAltSpeed(false)));
    wait_for(&mut client, |s| s.alt_speed == Some(false)).await;
    assert_eq!(
        session_kib(&session),
        (0, 0),
        "the engine is back under the normal pair"
    );
    assert!(
        !saved_config(&lib.paths).alt_speed.active,
        "and so is the file"
    );

    shutdown(client, task).await;
}

/// The normal pair saves while the alternative one is in force, and the engine does not move.
///
/// Saving rates in the settings screen edits `limits:`, the pair the screen shows. While the
/// window holds the alternative pair that save writes the file and changes nothing the engine is
/// doing - the switch is the only thing that decides which pair runs - and the moment the switch
/// lets go, the pair just saved is what the engine takes.
#[tokio::test(flavor = "multi_thread")]
async fn saving_normal_limits_while_alternative_is_on_keeps_both() {
    let lib = Library::new("alt_save_normal_while_on");
    let mut config = alt_config(&lib, 100, 50, true);
    config.limits.download_kib = 300;
    config.limits.upload_kib = 200;
    let (mut client, task, session) = lib.start_on(config.clone()).await;

    // The run starts under the alternative pair the file named, without anyone asking.
    assert!(client.send(Command::Settings(SettingsCommand::Load)));
    let snap = wait_for(&mut client, loaded).await;
    assert_eq!(snap.alt_speed, Some(true));
    assert_eq!(
        session_kib(&session),
        (100, 50),
        "the engine started under the alternative pair the switch named"
    );
    assert_eq!(
        view_speed(&snap),
        config.limits.into(),
        "and the view still shows the normal pair, the whole one the file names"
    );

    // The screen's Save of the normal pair. The file takes the rates; the engine stays where
    // the window put it, because this save did not touch the switch.
    assert!(client.send(Command::Settings(SettingsCommand::Save(
        SettingsChange::Speed(LiveLimits {
            download_kib: 500,
            upload_kib: 400,
            active_downloads: None,
            active_seeds: None,
            active_total: None,
        }),
    ))));
    let snap = wait_for(
        &mut client,
        |s| matches!(&s.settings, SettingsState::Loaded(view) if view.speed.download_kib == 500),
    )
    .await;
    assert_eq!(view_speed(&snap).upload_kib, 400);
    assert_eq!(
        session_kib(&session),
        (100, 50),
        "the switch still holds the engine"
    );
    let saved = saved_config(&lib.paths);
    assert_eq!(
        (saved.limits.download_kib, saved.limits.upload_kib),
        (500, 400),
        "the file has the saved rates"
    );
    assert!(saved.alt_speed.active, "and still the switch the file had");
    assert_eq!(
        (saved.alt_speed.download_kib, saved.alt_speed.upload_kib),
        (100, 50),
        "and still the alternative pair the file had"
    );

    // The switch lets go: the pair the file names is what the engine takes, with no re-save.
    assert!(client.send(Command::SetAltSpeed(false)));
    wait_for(&mut client, |s| s.alt_speed == Some(false)).await;
    assert_eq!(
        session_kib(&session),
        (500, 400),
        "leaving the alternative pair takes the pair the file names"
    );

    shutdown(client, task).await;
}

/// A clock the test moves: the scheduler reads whatever reading is current, and nothing moves
/// until the test says so.
struct ScriptedClock {
    readings: Vec<(Day, ClockTime)>,
    step: Arc<AtomicUsize>,
}

impl ScriptedClock {
    fn new(readings: Vec<(Day, ClockTime)>) -> ScriptedClock {
        ScriptedClock {
            readings,
            step: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// The `Fn` to hand to a spawned scheduler: the reading at the current step, held at the
    /// last one once the list runs out.
    fn clock(&self) -> impl Fn() -> (Day, ClockTime) + Send + Sync + 'static {
        let step = Arc::clone(&self.step);
        let readings = self.readings.clone();
        move || {
            let i = step.load(Ordering::SeqCst).min(readings.len() - 1);
            readings[i]
        }
    }

    /// Move to the next reading.
    fn advance(&self) {
        self.step.fetch_add(1, Ordering::SeqCst);
    }
}

/// The window all four scripted readings below are about: Monday 09:00 to 17:00, Mondays only.
fn monday_window() -> Schedule {
    Schedule {
        enabled: true,
        from: clock(9, 0),
        to: clock(17, 0),
        days: vec![Day::Mon],
    }
}

/// Waits for a `ClientParts` snapshot matching `ready`, and fails if the backend stops first.
/// The [`wait_for`] the support module offers takes a `Client`, and this test splits its.
async fn wait_parts(parts: &mut ClientParts, ready: impl Fn(&Snapshot) -> bool) -> Arc<Snapshot> {
    within(async {
        loop {
            let snapshot = Arc::clone(&parts.snapshots.borrow_and_update());
            if ready(&snapshot) {
                return snapshot;
            }
            if parts.snapshots.changed().await.is_err() {
                panic!("the backend stopped before the snapshot said what we waited for");
            }
        }
    })
    .await
}

/// The scheduler flips the switch at the window's edges and says nothing between them.
///
/// The loop is the test's own - [`fbtt_core::alt_speed::spawn`] with an injected clock and a
/// short tick - and its edges arrive as the very command a hand on the switch sends, applied by
/// the backend the way a hand's is. The config's own schedule stays off so the backend's loop
/// asks nothing while this one drives. A manual switch inside the window stands until the
/// window itself moves; re-entering the window is what turns the alternative pair back on.
#[tokio::test(flavor = "multi_thread")]
async fn the_scheduler_flips_active_on_an_edge_and_leaves_a_manual_switch_alone() {
    let lib = Library::new("alt_scheduler_edges");
    // The file: switch off, schedule off. The loop below is what has the Monday window, and
    // the backend's own loop keeps quiet because its schedule is off (see [`fbtt_core::alt_speed`]).
    let config = alt_config(&lib, 100, 50, false);
    let (client, task, session) = lib.start_on(config.clone()).await;

    // The runtime's side of the client, so the loop's `on_edge` can hold the command queue.
    let mut parts = client.split();
    let commands = parts.commands.clone();
    let edge_commands = parts.commands.clone();

    assert!(commands.send(Command::Settings(SettingsCommand::Load)));
    let snap = wait_parts(&mut parts, loaded).await;
    assert_eq!(snap.alt_speed, Some(false));
    assert_eq!(session_kib(&session), (0, 0));

    // Inside, inside, outside, inside: the readings around Monday 17:00.
    let clock = ScriptedClock::new(vec![
        (Day::Mon, clock(10, 0)),
        (Day::Mon, clock(11, 0)),
        (Day::Mon, clock(17, 30)),
        (Day::Mon, clock(14, 0)),
    ]);
    let (updates_tx, updates_rx) = mpsc::unbounded_channel::<Schedule>();
    let scheduler: JoinHandle<()> = fbtt_core::alt_speed::spawn(
        monday_window(),
        config.alt_speed.active,
        Duration::from_millis(25),
        clock.clock(),
        updates_rx,
        move |active| {
            assert!(
                edge_commands.send(Command::SetAltSpeed(active)),
                "the queue takes the loop's edge"
            );
        },
    );

    // Step 0, inside: the loop's first answer is on, the file says off, so the window wins
    // from the first reading - and the engine and the file move with it.
    wait_parts(&mut parts, |s| s.alt_speed == Some(true)).await;
    assert_eq!(
        session_kib(&session),
        (100, 50),
        "the window took the engine"
    );
    assert!(
        saved_config(&lib.paths).alt_speed.active,
        "and wrote the file"
    );

    // A hand moves mid-window. The loop's next reading still says inside - it already said
    // inside, so it says nothing, and the hand stands.
    assert!(commands.send(Command::SetAltSpeed(false)));
    wait_parts(&mut parts, |s| s.alt_speed == Some(false)).await;
    assert_eq!(session_kib(&session), (0, 0));
    clock.advance();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let snap = Arc::clone(&parts.snapshots.borrow_and_update());
    assert_eq!(
        snap.alt_speed,
        Some(false),
        "still inside the window: the loop re-answers the same and a manual switch stands"
    );
    assert!(!saved_config(&lib.paths).alt_speed.active);

    // Step 2, 17:30: outside. The loop's answer changes, so it speaks - onto the answer the
    // hand already chose, so nothing visible moves, but its memory moved with it.
    clock.advance();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let snap = Arc::clone(&parts.snapshots.borrow_and_update());
    assert_eq!(
        snap.alt_speed,
        Some(false),
        "the window closed onto the same answer the hand had chosen"
    );

    // Step 3, 14:00: back inside. The answer changed, so the loop speaks, and the window wins:
    // leaving and re-entering is what turns the alternative pair back on.
    clock.advance();
    wait_parts(&mut parts, |s| s.alt_speed == Some(true)).await;
    assert_eq!(
        session_kib(&session),
        (100, 50),
        "the engine moved with the window"
    );
    assert!(
        saved_config(&lib.paths).alt_speed.active,
        "and the file keeps the answer"
    );

    // Let the loop hear that this test is done (a closed `updates` is its stop, see
    // [`fbtt_core::alt_speed::spawn`]), then stop the run.
    drop(updates_tx);
    within(scheduler)
        .await
        .expect("the loop stopped when its owner let go");
    assert!(commands.send(Command::Shutdown));
    within(task)
        .await
        .expect("the backend stopped clean")
        .expect("its last save reported no problem");
}

/// A restarted run that lands inside an open window starts active, from its first look at the
/// clock - and the next start reads that back from the file.
///
/// The window is 03:00 to 03:00 on every day, which is the whole of every day (see
/// [`fbtt_core::alt_speed::in_window`]), so no wall clock can be outside it and this test works
/// at any hour of any day on any machine. The config starts with the switch off: the run's own
/// loop must turn it on, write it, and hand the engine the alternative pair.
#[tokio::test(flavor = "multi_thread")]
async fn restart_inside_the_window_starts_active() {
    let lib = Library::new("alt_restart_inside");
    let mut config = alt_config(&lib, 100, 50, false);
    config.alt_speed.schedule = Schedule {
        enabled: true,
        from: clock(3, 0),
        to: clock(3, 0),
        days: vec![
            Day::Mon,
            Day::Tue,
            Day::Wed,
            Day::Thu,
            Day::Fri,
            Day::Sat,
            Day::Sun,
        ],
    };

    // The first run: the file says off, the window is open, and the window wins - the loop's
    // first reading is at start, not a minute in.
    let (mut client, task, session) = lib.start_on(config.clone()).await;
    wait_for(&mut client, |s| s.alt_speed == Some(true)).await;
    assert_eq!(
        session_kib(&session),
        (100, 50),
        "and the engine started under the alternative pair with it"
    );
    // The file follows the switch, because the switch is the file's and the loop writes through
    // it: this is exactly what a restart reads back.
    assert!(
        saved_config(&lib.paths).alt_speed.active,
        "the open window's answer is in the file"
    );
    shutdown(client, task).await;

    // The restart: same library, same file, which now says on, and the window is still open.
    // The first snapshot says on, the engine starts under 100/50, and the loop's first answer
    // matches the file, so it says nothing and writes nothing more.
    let on_disk = saved_config(&lib.paths);
    assert!(on_disk.alt_speed.active, "the first run left the switch on");
    let (mut client, task, session) = lib.start_on(on_disk.clone()).await;
    let snap = wait_for(&mut client, |s| s.alt_speed == Some(true)).await;
    assert_eq!(snap.alt_speed, Some(true));
    assert_eq!(session_kib(&session), (100, 50));
    assert!(client.send(Command::Settings(SettingsCommand::Load)));
    let snap = wait_for(&mut client, loaded).await;
    match &snap.settings {
        SettingsState::Loaded(view) => {
            assert!(view.alt_speed.active, "and the settings view agrees");
            assert_eq!(
                view.speed,
                LiveLimits::from(on_disk.limits),
                "the view's rates are the file's normal pair"
            );
        }
        other => panic!("expected loaded settings, got {other:?}"),
    }
    shutdown(client, task).await;
    assert!(
        saved_config(&lib.paths).alt_speed.active,
        "and the file stayed on"
    );
}
