//! The alternative speed limits end to end: the switch, the schedule, and the file that records
//! both. A library in a temporary directory, an engine on loopback with nothing that could leave
//! the machine, and - for the scheduler - a clock the test moves by hand and a channel that says,
//! reading by reading, which one the loop has actually taken: an edge lands on the next reading
//! rather than on the next real minute, and no test sleeps to find out what the loop did.

use std::fs;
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

/// Saving the alternative pair's rates moves the engine too, exactly while that pair is what the
/// engine is under.
///
/// While the switch is on, the alternative rates are the rates in force, so a save of them has to
/// reach the running engine the way a switch flip does; while it is off the engine runs the normal
/// pair and an alternative-pair save moves nothing it is under. This is the same rule the
/// server's own route runs, on purpose: a local run and a server answer a rates save the same way.
#[tokio::test(flavor = "multi_thread")]
async fn saving_alternative_rates_while_on_moves_the_engine() {
    let lib = Library::new("alt_rates_save_on");
    let mut config = alt_config(&lib, 100, 50, true);
    config.limits.download_kib = 300;
    config.limits.upload_kib = 200;
    let (mut client, task, session) = lib.start_on(config.clone()).await;

    // The run comes up under the alternative pair the file names, and the view shows the normal
    // pair beside it.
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
        "and the view still shows the normal pair"
    );

    // The screen's save of the alternative pair. These are the rates the engine is under right
    // now, so the moment the save lands they are what it runs under.
    assert!(client.send(Command::Settings(SettingsCommand::Save(
        SettingsChange::AltSpeed(AltSpeedConfig {
            download_kib: 200,
            upload_kib: 80,
            active: true,
            schedule: Schedule::default(),
        }),
    ))));
    let snap = wait_for(
        &mut client,
        |s| matches!(&s.settings, SettingsState::Loaded(view) if view.alt_speed.download_kib == 200),
    )
    .await;
    assert_eq!(
        session_kib(&session),
        (200, 80),
        "the engine moved to the alternative pair the save wrote"
    );
    let saved = saved_config(&lib.paths);
    assert_eq!(
        (saved.alt_speed.download_kib, saved.alt_speed.upload_kib),
        (200, 80),
        "the file has the saved rates"
    );
    assert!(
        saved.alt_speed.active,
        "and the save left the switch where it was"
    );
    assert_eq!(
        view_speed(&snap),
        LiveLimits::from(config.limits),
        "and the view's normal pair is still the normal pair"
    );

    // Switching off hands the engine the normal pair, with no re-save of anything.
    assert!(client.send(Command::SetAltSpeed(false)));
    wait_for(&mut client, |s| s.alt_speed == Some(false)).await;
    assert_eq!(session_kib(&session), (300, 200));

    // The same save again with the switch off: the file takes the rates, and the engine, which is
    // under the normal pair, stays there until the switch itself moves.
    assert!(client.send(Command::Settings(SettingsCommand::Save(
        SettingsChange::AltSpeed(AltSpeedConfig {
            download_kib: 10,
            upload_kib: 10,
            active: false,
            schedule: Schedule::default(),
        }),
    ))));
    wait_for(
        &mut client,
        |s| matches!(&s.settings, SettingsState::Loaded(view) if view.alt_speed.download_kib == 10),
    )
    .await;
    assert_eq!(
        session_kib(&session),
        (300, 200),
        "with the switch off a rates save does not move the engine"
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

/// A switch the file could not record is not a switch at all: not for this run's view, and not
/// for the engine.
///
/// The file is written first, and a write that fails stops the flip there. A run that moved its
/// engine onto a switch its `config.yaml` never got would claim an alternative pair the next
/// start - and every other reader of that file - knows nothing about, which is the drift a switch
/// with exactly one owner exists to prevent. The same command is sent twice here: the second one
/// proves the first is fully handled (on a backend that applied a switch the file refused, the
/// second command finds the in-memory switch already moved and answers nothing), so every
/// assertion below reads the state after the failed flip, never beside it.
#[tokio::test(flavor = "multi_thread")]
async fn a_switch_the_file_cannot_record_moves_nothing() {
    let lib = Library::new("alt_switch_write_fails");
    let mut config = alt_config(&lib, 100, 50, false);
    config.limits.download_kib = 300;
    config.limits.upload_kib = 200;
    let (mut client, task, session) = lib.start_on(config.clone()).await;

    assert!(client.send(Command::Settings(SettingsCommand::Load)));
    let snap = wait_for(&mut client, loaded).await;
    assert_eq!(snap.alt_speed, Some(false));
    assert_eq!(
        session_kib(&session),
        (300, 200),
        "the run starts under the normal pair"
    );

    // Make the config impossible to write: the very path a save writes to is now a directory.
    // Nothing has saved yet, so the config dir may not exist; make it, then put a directory at
    // the file's path. A save writes `config.yaml.tmp` and renames it onto the target, and a
    // rename of a file onto a directory fails on every platform this project builds on.
    let config_path = lib.paths.config_file();
    fs::create_dir_all(config_path.parent().expect("a parent directory"))
        .expect("make the config dir");
    fs::create_dir(&config_path).expect("put a directory where the file was");

    assert!(client.send(Command::SetAltSpeed(true)));
    let problem = error_text(notice(&mut client).await);
    assert!(
        problem.contains("config.yaml"),
        "the run says the switch could not be written: {problem}"
    );
    // The same flip asked again: an announcement the backend already applied to itself would
    // answer with nothing here, so this notice is the proof the failed flip is fully behind the
    // backend - and on a backend that applied it anyway, its absence is what fails the test.
    assert!(client.send(Command::SetAltSpeed(true)));
    let problem = error_text(notice(&mut client).await);
    assert!(
        problem.contains("config.yaml"),
        "and it says the second one failed too: {problem}"
    );

    assert_eq!(
        client.snapshot().alt_speed,
        Some(false),
        "the switch stayed where the file has it"
    );
    assert_eq!(session_kib(&session), (300, 200), "and so did the engine");

    shutdown(client, task).await;
}

/// A clock the test moves: the scheduler reads whatever reading is current, and nothing moves
/// until the test says so. Each reading is announced on a channel as it is handed over, and
/// since the loop handles one reading from beginning to end before it asks for the next, the
/// *second* handover of a reading says the first one has been dealt with - its edge announced
/// and queued, or its silence chosen. That is how the tests below wait for what the loop did
/// without ever sleeping a real amount of time.
struct ScriptedClock {
    readings: Vec<(Day, ClockTime)>,
    step: Arc<AtomicUsize>,
    handovers: mpsc::UnboundedSender<usize>,
    seen: Option<mpsc::UnboundedReceiver<usize>>,
}

impl ScriptedClock {
    fn new(readings: Vec<(Day, ClockTime)>) -> ScriptedClock {
        let (handovers, seen) = mpsc::unbounded_channel();
        ScriptedClock {
            readings,
            step: Arc::new(AtomicUsize::new(0)),
            handovers,
            seen: Some(seen),
        }
    }

    /// The `Fn` to hand to a spawned scheduler: the reading at the current step, held at the
    /// last one once the list runs out, with a handover announced for every one given out.
    fn clock(&self) -> impl Fn() -> (Day, ClockTime) + Send + Sync + 'static {
        let step = Arc::clone(&self.step);
        let readings = self.readings.clone();
        let handovers = self.handovers.clone();
        move || {
            let i = step.load(Ordering::SeqCst).min(readings.len() - 1);
            let _ = handovers.send(i);
            readings[i]
        }
    }

    /// Move to the next reading.
    fn advance(&self) {
        self.step.fetch_add(1, Ordering::SeqCst);
    }

    /// Wait until the loop has been handed reading `index` `times` over. Waiting on handovers
    /// rather than on a clock is what makes every assertion after this one about a reading the
    /// loop has actually taken - and, with `times` 2, about one whose handling is already done.
    async fn wait_handover(&mut self, index: usize, times: usize) {
        let mut rx = self.seen.take().expect("the handovers are taken once");
        let mut handed = 0;
        while handed < times {
            let reading = within(rx.recv())
                .await
                .expect("the scheduler stopped before it took that reading");
            if reading == index {
                handed += 1;
            }
        }
        self.seen = Some(rx);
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

/// A `Save` of the normal pair at the two given rates, sent onto `commands`.
fn save_normal(commands: &fbtt_core::Commands, download_kib: u64, upload_kib: u64) {
    assert!(commands.send(Command::Settings(SettingsCommand::Save(
        SettingsChange::Speed(LiveLimits {
            download_kib,
            upload_kib,
            active_downloads: None,
            active_seeds: None,
            active_total: None,
        }),
    ))));
}

/// The scheduler flips the switch at the window's edges and says nothing between them.
///
/// The loop is the test's own - [`fbtt_core::alt_speed::spawn`] with an injected clock and a
/// short tick - and its edges arrive as the very command a hand on the switch sends, applied by
/// the backend the way a hand's is. The config's own schedule stays off so the backend's loop
/// asks nothing while this one drives. A manual switch inside the window stands until the
/// window itself moves; re-entering the window is what turns the alternative pair back on.
///
/// Every wait below is on a handover or a snapshot, never on a sleep. A "says nothing" check
/// waits for the reading to have been taken twice (its handling is then done, edge queued or
/// not) and then drains the command queue with a save: if the loop had announced anything for
/// that reading, the FIFO of the queue would have applied it before the save's answer arrived.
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

    // Inside, inside, outside, inside: the readings around Monday 09:00 to 17:00.
    let mut clock = ScriptedClock::new(vec![
        (Day::Mon, clock(10, 0)),
        (Day::Mon, clock(11, 0)),
        (Day::Mon, clock(17, 30)),
        (Day::Mon, clock(14, 0)),
    ]);
    let (updates_tx, updates_rx) = mpsc::unbounded_channel::<(Schedule, bool)>();
    let scheduler: JoinHandle<()> = fbtt_core::alt_speed::spawn(
        monday_window(),
        false,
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

    // Reading 0, inside: the loop's first answer is on, the file says off, so the window wins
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
    // inside, so it says nothing, and the hand stands. Prove it had its two readings of 11:00,
    // drain the queue with a save, and read the answer the drain leaves behind: an announcement
    // for reading 1 would have moved the switch before that save's snapshot was published.
    assert!(commands.send(Command::SetAltSpeed(false)));
    wait_parts(&mut parts, |s| s.alt_speed == Some(false)).await;
    clock.advance();
    clock.wait_handover(1, 2).await;
    save_normal(&commands, 640, 320);
    let snap = wait_parts(
        &mut parts,
        |s| matches!(&s.settings, SettingsState::Loaded(view) if view.speed.download_kib == 640),
    )
    .await;
    assert_eq!(
        snap.alt_speed,
        Some(false),
        "still inside the window: the loop re-answers the same and a manual switch stands"
    );
    assert_eq!(
        session_kib(&session),
        (640, 320),
        "the engine is under the normal pair the drain save wrote, not under the alternative one"
    );
    assert!(!saved_config(&lib.paths).alt_speed.active);

    // Reading 2, 17:30: outside. The loop's answer changes, so it speaks - onto the answer the
    // hand already chose, so nothing visible moves, but its memory moved with it. The drain
    // save again proves the queue is empty and the answer is the hand's.
    clock.advance();
    clock.wait_handover(2, 2).await;
    save_normal(&commands, 700, 350);
    let snap = wait_parts(
        &mut parts,
        |s| matches!(&s.settings, SettingsState::Loaded(view) if view.speed.download_kib == 700),
    )
    .await;
    assert_eq!(
        snap.alt_speed,
        Some(false),
        "the window closed onto the same answer the hand had chosen"
    );
    assert_eq!(session_kib(&session), (700, 350));

    // Reading 3, 14:00: back inside. The answer changed, so the loop speaks, and the window
    // wins: leaving and re-entering is what turns the alternative pair back on.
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

/// A schedule saved into a run whose clock it also holds takes the engine as soon as the next
/// reading falls inside it.
///
/// The save hands the new window to the loop (the `updates` channel), and because the switch was
/// off while this all-day Wednesday window is open right now, the window's answer differs from
/// the last one and arrives as an edge: the switch, the engine and the file move to the
/// alternative pair a tick later, without anybody touching the switch route. Without the save
/// telling the loop, the run would sit on the schedule it started with and never ask.
#[tokio::test(flavor = "multi_thread")]
async fn saving_a_schedule_while_off_comes_under_it_at_the_next_tick() {
    let lib = Library::new("alt_schedule_save_on");
    let config = alt_config(&lib, 100, 50, false);
    let wall = ScriptedClock::new(vec![(Day::Wed, clock(12, 0))]);
    let (mut client, task, session) = lib
        .start_with_clock(config.clone(), Duration::from_millis(25), wall.clock())
        .await;

    assert!(client.send(Command::Settings(SettingsCommand::Load)));
    let snap = wait_for(&mut client, loaded).await;
    assert_eq!(snap.alt_speed, Some(false));
    assert_eq!(session_kib(&session), (0, 0));

    // An all-Wednesday window - equal readings are the whole day - saved by the screen's path.
    // This clock is Wednesday noon, so the window the file just got is open already.
    assert!(client.send(Command::Settings(SettingsCommand::Save(
        SettingsChange::AltSpeed(AltSpeedConfig {
            download_kib: 100,
            upload_kib: 50,
            active: false,
            schedule: Schedule {
                enabled: true,
                from: clock(3, 0),
                to: clock(3, 0),
                days: vec![Day::Wed],
            },
        }),
    ))));
    let snap = wait_for(&mut client, |s| s.alt_speed == Some(true)).await;
    assert_eq!(
        session_kib(&session),
        (100, 50),
        "the open window's answer reaches the engine on its next reading"
    );
    let saved = saved_config(&lib.paths);
    assert!(
        saved.alt_speed.active && saved.alt_speed.schedule.enabled,
        "and the file records the window's answer"
    );
    assert_eq!(saved.alt_speed.schedule.days, vec![Day::Wed]);
    assert_eq!(
        view_speed(&snap),
        LiveLimits::from(config.limits),
        "while the view's normal pair stays the normal pair"
    );

    shutdown(client, task).await;
}

/// Enabling a schedule applies that window's current answer at the next reading, the same way a
/// start does - and a manual switch made while no schedule was asking anything does not survive
/// an enabling whose window is closed.
///
/// While a schedule is disabled the loop computes nothing, so its memory goes stale with
/// respect to the window the file is about to get. Re-seeding it from the switch at the moment a
/// save enables the schedule is what lets the very next reading correct a hand that turned the
/// pair on for no window at all - and turned it off for one that is open. Each half below
/// arranges memory and file to disagree in one direction and then enables a window whose answer
/// is the file's side: half 1 starts from the memory a fresh seed gives, a no against a hand
/// that said yes; the mirror first has an open window talk the memory into saying yes, then a
/// hand says no, and re-enables that same open window. A re-seed that only moved the memory one
/// way would leave the other half silent.
#[tokio::test(flavor = "multi_thread")]
async fn enabling_a_schedule_applies_its_answer_at_the_next_tick() {
    let lib = Library::new("alt_enable_schedule");
    let config = alt_config(&lib, 100, 50, false);
    let wall = ScriptedClock::new(vec![(Day::Wed, clock(12, 0))]);
    let (mut client, task, session) = lib
        .start_with_clock(config, Duration::from_millis(25), wall.clock())
        .await;

    assert!(client.send(Command::Settings(SettingsCommand::Load)));
    wait_for(&mut client, loaded).await;
    assert_eq!(session_kib(&session), (0, 0));

    // A hand turns the alternative pair on while no schedule is asking anything.
    assert!(client.send(Command::SetAltSpeed(true)));
    wait_for(&mut client, |s| s.alt_speed == Some(true)).await;
    assert_eq!(session_kib(&session), (100, 50));

    // Then a schedule is enabled whose window is closed right now: 14:00 to 16:00 on
    // Wednesdays, and this clock is Wednesday noon. Enabling a schedule is exactly when the
    // window's answer starts mattering, so the pair the hand turned on goes back off at once.
    assert!(client.send(Command::Settings(SettingsCommand::Save(
        SettingsChange::AltSpeed(AltSpeedConfig {
            download_kib: 100,
            upload_kib: 50,
            active: true,
            schedule: Schedule {
                enabled: true,
                from: clock(14, 0),
                to: clock(16, 0),
                days: vec![Day::Wed],
            },
        }),
    ))));
    wait_for(&mut client, |s| s.alt_speed == Some(false)).await;
    assert_eq!(
        session_kib(&session),
        (0, 0),
        "the closed window's answer arrives on the very next reading"
    );
    assert!(!saved_config(&lib.paths).alt_speed.active);

    // The mirror's first move: an open window enabled now answers the switch's own off, so it
    // announces on by itself, re-seed or not - that is not what the mirror is for. What it is
    // for is what this step leaves behind: the loop's memory now says yes, holding the open
    // window's answer while the file agrees, and the hand is about to disagree.
    assert!(client.send(Command::Settings(SettingsCommand::Save(
        SettingsChange::AltSpeed(AltSpeedConfig {
            download_kib: 100,
            upload_kib: 50,
            active: false,
            schedule: Schedule {
                enabled: true,
                from: clock(3, 0),
                to: clock(3, 0),
                days: vec![Day::Wed],
            },
        }),
    ))));
    wait_for(&mut client, |s| s.alt_speed == Some(true)).await;
    assert_eq!(
        session_kib(&session),
        (100, 50),
        "the open window's yes arrived, and the loop's memory moved with it"
    );

    // Then the mirror's setup: the schedule out of reach again - nothing computes while it is
    // off, so the memory keeps saying yes to a window the file no longer has - and a hand
    // turning the switch off in that silence. Memory and file now disagree in exactly the way
    // half 1 set up, from the other side.
    assert!(client.send(Command::Settings(SettingsCommand::Save(
        SettingsChange::AltSpeed(AltSpeedConfig {
            download_kib: 100,
            upload_kib: 50,
            active: true,
            schedule: Schedule::default(),
        }),
    ))));
    wait_for(&mut client, |s| {
        matches!(
            &s.settings,
            SettingsState::Loaded(view) if !view.alt_speed.schedule.enabled
        )
    })
    .await;
    assert!(client.send(Command::SetAltSpeed(false)));
    wait_for(&mut client, |s| s.alt_speed == Some(false)).await;
    assert_eq!(
        session_kib(&session),
        (0, 0),
        "and the engine came back with the hand"
    );

    // Enable the same open window again. The memory says yes, the hand just said no; only a
    // loop that re-seeds from the hand can hear the difference. Without it the first answer to
    // the new window equals the one already held - silence, and the switch would sit off under
    // a window that has been open the whole time.
    assert!(client.send(Command::Settings(SettingsCommand::Save(
        SettingsChange::AltSpeed(AltSpeedConfig {
            download_kib: 100,
            upload_kib: 50,
            active: false,
            schedule: Schedule {
                enabled: true,
                from: clock(3, 0),
                to: clock(3, 0),
                days: vec![Day::Wed],
            },
        }),
    ))));
    wait_for(&mut client, |s| s.alt_speed == Some(true)).await;
    assert_eq!(
        session_kib(&session),
        (100, 50),
        "the re-seeded loop hears the open window refuse its own stale yes"
    );
    assert!(saved_config(&lib.paths).alt_speed.active);

    shutdown(client, task).await;
}

/// A restarted run that lands inside an open window starts active, from its first look at the
/// clock - and the next start reads that back from the file.
///
/// The window is 03:00 to 03:00 on every day, which is the whole of every day (see
/// [`fbtt_core::in_window`]), so no wall clock can be outside it and this test works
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

/// A Speed save the file cannot record moves nothing: the file is written first, and a write that
/// failed leaves the engine's rates and queue counts, and the view, where they were.
#[tokio::test(flavor = "multi_thread")]
async fn a_speed_save_the_file_cannot_record_moves_nothing() {
    let lib = Library::new("speed_write_fails");
    let mut config = alt_config(&lib, 100, 50, false);
    config.limits.download_kib = 300;
    config.limits.upload_kib = 200;
    let (mut client, task, session) = lib.start_on(config.clone()).await;

    assert!(client.send(Command::Settings(SettingsCommand::Load)));
    wait_for(&mut client, loaded).await;
    assert_eq!(session_kib(&session), (300, 200));
    let queue_before = session.queue_settings();

    let config_path = lib.paths.config_file();
    fs::create_dir_all(config_path.parent().expect("a parent directory"))
        .expect("make the config dir");
    fs::create_dir(&config_path).expect("put a directory where the file was");

    assert!(client.send(Command::Settings(SettingsCommand::Save(
        SettingsChange::Speed(LiveLimits {
            download_kib: 500,
            upload_kib: 400,
            active_downloads: Some(1),
            active_seeds: Some(1),
            active_total: Some(1),
        }),
    ))));
    let problem = error_text(notice(&mut client).await);
    assert!(
        problem.contains("config.yaml"),
        "the run says the save could not be written: {problem}"
    );

    // A command after the save is answered after it, so this view is the one the failed save left.
    assert!(client.send(Command::Settings(SettingsCommand::Load)));
    let snap = wait_for(&mut client, loaded).await;
    assert_eq!(
        view_speed(&snap),
        config.limits.into(),
        "the view keeps the limits the file has"
    );
    drop(snap);
    assert_eq!(
        session_kib(&session),
        (300, 200),
        "the engine keeps its rates"
    );
    let queue_after = session.queue_settings();
    assert_eq!(
        (
            queue_after.active_downloads,
            queue_after.active_seeds,
            queue_after.active_limit
        ),
        (
            queue_before.active_downloads,
            queue_before.active_seeds,
            queue_before.active_limit
        ),
        "and its queue counts"
    );

    shutdown(client, task).await;
}
