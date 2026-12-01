//! The advanced settings on a live engine, and the media player a TUI saves for itself.
//!
//! The disk settings (cache size, the recheck on completion and pre-allocation) are the engine's: a
//! save writes `config.yaml` and reaches the running session through `set_disk_settings`, and a
//! refusal by the engine puts the file back. The player belongs to the machine the TUI runs on: both
//! backends write that machine's own `config.yaml`, the remote one without a word to its server, and
//! the next play starts the saved player. No test runs a real player: the one started here is
//! `fbtt-fake-player`, which writes down what it was handed and exits.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fbtt_core::player::{self, SystemLookup};
use fbtt_core::{
    AdvancedChange, AdvancedConfig, Client, ClientMachine, Command, Config, ConfigLoad,
    ConnectionChange, LoginMethod, Notice, PlayerConfig, RemoteBackend, RemoteTarget, Secret,
    SettingsChange, SettingsCommand, SettingsState,
};

mod support;
use support::{
    Library, error_text, info_text, notice, seeding_library, shutdown, wait_for, within,
};

/// The stand-in player this crate builds for these tests.
const FAKE: &str = env!("CARGO_BIN_EXE_fbtt-fake-player");
/// One MiB, the unit the cache is stated in.
const MIB: u64 = 1024 * 1024;

/// The player that starts the stand-in, writing what it was handed to `log`.
fn fake_player(log: &Path) -> PlayerConfig {
    PlayerConfig {
        program: FAKE.to_string(),
        args: vec!["--log".to_string(), log.display().to_string()],
    }
}

/// An advanced change that is not the default in any of its three fields.
fn changed() -> AdvancedChange {
    AdvancedChange {
        cache_size_mib: 8,
        recheck_on_completion: true,
        preallocate: true,
    }
}

/// The disk settings [`changed`] asks the engine for.
fn changed_disk() -> fbt::DiskSettings {
    fbt::DiskSettings::new(8 * MIB, fbt::AllocationMode::Full, true)
}

/// Sends one advanced save and returns the notice that answers it.
async fn save_advanced(client: &mut Client, change: AdvancedChange) -> Notice {
    assert!(
        client.send(Command::Settings(SettingsCommand::Save(
            SettingsChange::Advanced(change)
        ))),
        "the queue takes the save"
    );
    notice(client).await
}

/// Sends one player save on a connection and returns the notice that answers it.
async fn save_on_connection(client: &mut Client, player: PlayerConfig) -> Notice {
    assert!(
        client.send(Command::SavePlayer(player)),
        "the queue takes the save"
    );
    player_answer(client).await
}

/// Sends one player save and returns the notice that answers it.
async fn save_player(client: &mut Client, player: PlayerConfig) -> Notice {
    assert!(
        client.send(Command::SavePlayer(player)),
        "the queue takes the save"
    );
    notice(client).await
}

/// The answer to a player save on a connection: the next notice that is not the connection's own line
/// about the stand-in server refusing it.
async fn player_answer(client: &mut Client) -> Notice {
    loop {
        match notice(client).await {
            Notice::Error(line) if line.contains("503") => continue,
            other => return other,
        }
    }
}

/// The config file as a run reads it.
fn file_config(paths: &fbtt_core::Paths) -> Config {
    match Config::load(paths).expect("the config reads back") {
        ConfigLoad::Loaded(config) => config,
        other => panic!("the file does not read as a config: {other:?}"),
    }
}

/// The view the backend publishes once settings are loaded.
async fn loaded_view(client: &mut Client) -> fbtt_core::SettingsView {
    assert!(
        client.send(Command::Settings(SettingsCommand::Load)),
        "the queue takes the load"
    );
    let snapshot = wait_for(client, |snapshot| {
        matches!(&snapshot.settings, SettingsState::Loaded(_))
    })
    .await;
    let SettingsState::Loaded(view) = &snapshot.settings else {
        unreachable!("the wait above only returns a loaded view")
    };
    view.clone()
}

/// A save reaches the running engine: the session's disk settings are the ones the save named, the
/// file holds them, and the view shows them.
#[tokio::test(flavor = "multi_thread")]
async fn disk_settings_reach_the_engine() {
    let lib = Library::new("advanced_engine");
    let (mut client, task, session) = lib.start().await;
    assert_eq!(
        session.disk_settings(),
        lib.config.settings_before_proxy().disk(),
        "the run starts on the disk settings its config names"
    );

    assert_eq!(
        info_text(save_advanced(&mut client, changed()).await),
        "Saved."
    );
    assert_eq!(
        session.disk_settings(),
        changed_disk(),
        "the engine runs the disk settings the save named, without a restart"
    );

    let file = file_config(&lib.paths);
    assert_eq!(
        file.cache_size_mib, 8,
        "the cache size is the file's top-level key"
    );
    assert_eq!(
        file.advanced,
        AdvancedConfig {
            recheck_on_completion: true,
            preallocate: true,
        }
    );
    let view = loaded_view(&mut client).await;
    assert_eq!(view.advanced, changed(), "the view shows what was saved");

    shutdown(client, task).await;
}

/// The section is absent from a file while it is the engine's own default, round trips when it is not,
/// and a run started on it hands the engine those disk settings.
#[tokio::test(flavor = "multi_thread")]
async fn advanced_round_trips_and_is_absent_when_default() {
    let lib = Library::new("advanced_round_trip");
    let file = lib.paths.config_file();

    let defaults = Config::default();
    let engine = fbt::Settings::default();
    assert_eq!(
        defaults.advanced.recheck_on_completion, engine.recheck_on_completion,
        "the default recheck switch is the engine's"
    );
    assert_eq!(
        defaults.advanced.preallocate,
        engine.allocation == fbt::AllocationMode::Full,
        "the default allocation is the engine's"
    );
    defaults.save(&file).expect("save the defaults");
    let text = std::fs::read_to_string(&file).expect("read the file");
    assert!(
        !text.contains("advanced"),
        "a default section is left out of the file: {text}"
    );

    let chosen = Config {
        cache_size_mib: 8,
        advanced: AdvancedConfig {
            recheck_on_completion: true,
            preallocate: true,
        },
        ..Config::default()
    };
    chosen.save(&file).expect("save the chosen section");
    let text = std::fs::read_to_string(&file).expect("read the file");
    assert!(
        text.contains("advanced:"),
        "a chosen section is written: {text}"
    );
    let back = file_config(&lib.paths);
    assert_eq!(back.advanced, chosen.advanced, "the section round trips");
    assert_eq!(back.cache_size_mib, 8);
    assert_eq!(
        back.settings_before_proxy().disk(),
        changed_disk(),
        "a run on this file starts the engine on its disk settings"
    );

    // A file written before this section existed reads as the default section.
    std::fs::write(&file, "cache_size_mib: 16\n").expect("write an old file");
    let old = file_config(&lib.paths);
    assert_eq!(old.advanced, AdvancedConfig::default());
    assert_eq!(
        old.settings_before_proxy().disk(),
        fbt::DiskSettings::new(16 * MIB, engine.allocation, engine.recheck_on_completion),
    );
}

/// A cache over the bound is refused in the plan's words, with nothing written or applied.
#[tokio::test(flavor = "multi_thread")]
async fn a_cache_over_the_bound_is_refused_locally() {
    let lib = Library::new("advanced_bound");
    let (mut client, task, session) = lib.start().await;
    let before = session.disk_settings();
    lib.config
        .save(&lib.paths.config_file())
        .expect("a file to keep");
    let file_before = std::fs::read_to_string(lib.paths.config_file()).expect("read the file");

    let answer = save_advanced(
        &mut client,
        AdvancedChange {
            cache_size_mib: 16385,
            ..changed()
        },
    )
    .await;
    assert_eq!(
        error_text(answer),
        "The disk cache must be from 0 to 16384 MiB."
    );
    assert_eq!(
        session.disk_settings(),
        before,
        "nothing reached the engine"
    );
    assert_eq!(
        std::fs::read_to_string(lib.paths.config_file()).expect("read the file"),
        file_before,
        "nothing was written"
    );

    // The bound itself is a cache a person may choose.
    let answer = save_advanced(
        &mut client,
        AdvancedChange {
            cache_size_mib: 16384,
            ..changed()
        },
    )
    .await;
    assert_eq!(info_text(answer), "Saved.");
    assert_eq!(session.disk_settings().cache_size, 16384 * MIB);

    shutdown(client, task).await;
}

/// An engine that refuses the change leaves the file, the view and the engine as they were, and the
/// answer is the engine's own line.
#[tokio::test(flavor = "multi_thread")]
async fn an_engine_refusal_rolls_the_advanced_save_back() {
    let lib = Library::new("advanced_refused");
    let (mut client, task, session) = lib.start().await;
    lib.config
        .save(&lib.paths.config_file())
        .expect("a file to roll back to");
    let before = std::fs::read_to_string(lib.paths.config_file()).expect("read the file");

    // A session that has shut down refuses every change: the one engine refusal a test can cause.
    session.shutdown().await;
    let line = error_text(save_advanced(&mut client, changed()).await);
    assert!(
        line.contains("shut down"),
        "the answer is the engine's own line: {line}"
    );
    assert_eq!(
        std::fs::read_to_string(lib.paths.config_file()).expect("read the file"),
        before,
        "the file went back to what it held"
    );
    let view = loaded_view(&mut client).await;
    assert_eq!(
        view.advanced.cache_size_mib, lib.config.cache_size_mib,
        "the view went back too: {:?}",
        view.advanced
    );
    assert_eq!(
        view.advanced.recheck_on_completion,
        lib.config.advanced.recheck_on_completion
    );
    assert_eq!(view.advanced.preallocate, lib.config.advanced.preallocate);

    // The backend's last save fails on a session that is already gone; only the stop matters here.
    assert!(client.send(Command::Shutdown));
    let _ = within(task).await;
}

/// A connection save after an advanced one leaves the disk settings where the advanced save put them:
/// in the engine, in the file and in the view.
#[tokio::test(flavor = "multi_thread")]
async fn a_later_save_keeps_the_disk_settings() {
    let lib = Library::new("advanced_later_save");
    let (mut client, task, session) = lib.start().await;
    assert_eq!(
        info_text(save_advanced(&mut client, changed()).await),
        "Saved."
    );

    // The file's own port, so the save rebinds nothing.
    let connection = ConnectionChange {
        listen_port: lib.config.listen_port,
        random_port: false,
        upnp: false,
        natpmp: false,
        max_connections: 100,
        max_connections_per_torrent: 10,
        encryption: fbtt_core::Encryption::Preferred,
    };
    assert!(client.send(Command::Settings(SettingsCommand::Save(
        SettingsChange::Connection(connection)
    ))));
    assert_eq!(info_text(notice(&mut client).await), "Saved.");

    assert_eq!(
        session.disk_settings(),
        changed_disk(),
        "the connection save left the engine's disk settings alone"
    );
    let file = file_config(&lib.paths);
    assert_eq!(file.cache_size_mib, 8);
    assert!(file.advanced.preallocate && file.advanced.recheck_on_completion);
    assert_eq!(loaded_view(&mut client).await.advanced, changed());

    shutdown(client, task).await;
}

/// The player is written into this machine's `config.yaml`, only its key changes, the snapshot carries
/// it, and the next play starts it.
#[tokio::test(flavor = "multi_thread")]
async fn the_player_is_saved_locally_and_used_by_the_next_play() {
    let (lib, mut client, task, id, _file) = seeding_library("advanced_player").await;
    let log = lib.dir.path().join("player.log");
    let player = fake_player(&log);

    // Somebody else's edit of another section, made while this run is up: the save must keep it.
    let mut edited = lib.config.clone();
    edited.limits.download_kib = 77;
    edited.save(&lib.paths.config_file()).expect("hand edit");

    assert_eq!(
        info_text(save_player(&mut client, player.clone()).await),
        "Saved."
    );
    let file = file_config(&lib.paths);
    assert_eq!(file.player, player, "the file holds the saved player");
    assert_eq!(
        file.limits.download_kib, 77,
        "the other section's edit survived the player save"
    );
    let snapshot = wait_for(&mut client, |snapshot| snapshot.player == player).await;
    drop(snapshot);

    // The next play: the target the backend answers `Stream` with, started with the snapshot's player,
    // as the binary does it.
    assert!(client.send(Command::Stream {
        id: id.clone(),
        file: None,
    }));
    let target = match notice(&mut client).await {
        Notice::Play(target) => target,
        other => panic!("expected a play target, got {other:?}"),
    };
    let current = client.snapshot().player.clone();
    // Never hand a player to `play` that is not the stand-in: a regression here must fail the test,
    // not start a real mpv or VLC on the machine running it.
    assert_eq!(
        current, player,
        "the snapshot carries the saved stand-in player"
    );
    assert_eq!(current.program, FAKE);
    within(player::play(
        &current,
        target,
        &lib.paths.play_dir(),
        &SystemLookup,
    ))
    .await
    .expect("the saved player starts");
    let recorded = within(async {
        loop {
            if let Ok(text) = std::fs::read_to_string(&log)
                && !text.trim().is_empty()
            {
                return text;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        recorded.contains("payload.bin"),
        "the saved player was handed the file: {recorded}"
    );

    shutdown(client, task).await;
}

/// A player the run may not act on is refused with the line the file would have earned, and nothing
/// is written.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_player_is_refused_with_the_existing_message() {
    let lib = Library::new("advanced_bad_player");
    let (mut client, task, _session) = lib.start().await;
    lib.config
        .save(&lib.paths.config_file())
        .expect("a file to keep");
    let before = std::fs::read_to_string(lib.paths.config_file()).expect("read the file");

    let empty = PlayerConfig {
        program: String::new(),
        args: Vec::new(),
    };
    assert_eq!(
        error_text(save_player(&mut client, empty.clone()).await),
        fbtt_core::config::player_problem(&empty).expect("an empty program is a problem"),
    );
    let too_many = PlayerConfig {
        program: "mpv".to_string(),
        args: vec!["-v".to_string(); 33],
    };
    assert_eq!(
        error_text(save_player(&mut client, too_many.clone()).await),
        "player.args has 33 entries; at most 32 are allowed",
    );
    assert_eq!(
        std::fs::read_to_string(lib.paths.config_file()).expect("read the file"),
        before,
        "nothing was written"
    );
    assert_eq!(client.snapshot().player, lib.config.player);

    shutdown(client, task).await;
}

/// What a stand-in server was asked: each request's method, path and body.
type Asked = Arc<Mutex<Vec<(String, String, String)>>>;

/// A stand-in server on loopback that writes down every request and answers each with `503`, so a
/// remote backend keeps retrying it and never gets anywhere. Its thread lives as long as the test
/// process; nothing outside loopback is involved.
fn recording_server() -> (SocketAddr, Asked) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
    let addr = listener.local_addr().expect("its address");
    let asked: Asked = Arc::default();
    let record = Arc::clone(&asked);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let Ok(reader) = stream.try_clone() else {
                continue;
            };
            let mut reader = BufReader::new(reader);
            // One request per connection: the answer closes it.
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let mut parts = line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_string();
            let path = parts.next().unwrap_or_default().to_string();
            let mut length = 0usize;
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap_or(0).min(1 << 20);
                }
            }
            let mut body = vec![0u8; length];
            let _ = reader.read_exact(&mut body);
            record.lock().expect("the record").push((
                method,
                path,
                String::from_utf8_lossy(&body).into_owned(),
            ));
            let _ = stream.write_all(
                b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
        }
    });
    (addr, asked)
}

/// Connected to a server, the player is still this machine's: the save writes this machine's
/// `config.yaml` (created with only the player in it when there was none, and keeping every other key
/// when there was), the snapshot carries it, and the server is never asked anything about it.
#[tokio::test(flavor = "multi_thread")]
async fn connected_to_a_server_the_player_is_still_saved_locally() {
    let lib = Library::new("advanced_remote_player");
    let (addr, asked) = recording_server();
    let mut client = RemoteBackend::start_on(
        RemoteTarget {
            url: format!("http://{addr}"),
            login: LoginMethod::None,
            user: None,
            key_path: None,
            token_url: None,
            client_id: None,
            gateway_key_header: None,
        },
        Secret::None,
        None,
        ClientMachine {
            paths: lib.paths.clone(),
            player: PlayerConfig::default(),
        },
    );
    assert_eq!(client.snapshot().player, PlayerConfig::default());

    // No file yet: the save makes one with only what it needs.
    let first = fake_player(&lib.dir.path().join("first.log"));
    assert_eq!(
        info_text(save_on_connection(&mut client, first.clone()).await),
        "Saved."
    );
    let text = std::fs::read_to_string(lib.paths.config_file()).expect("the save made a file");
    let keys: Vec<String> = serde_norway::from_str::<serde_norway::Mapping>(&text)
        .expect("a YAML mapping")
        .keys()
        .map(|key| key.as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(keys, vec!["player".to_string()], "only the player: {text}");
    assert_eq!(file_config(&lib.paths).player, first);
    wait_for(&mut client, |snapshot| snapshot.player == first).await;

    // A second save into that file keeps it that small: the keys it had, and the player.
    let again = fake_player(&lib.dir.path().join("again.log"));
    assert_eq!(
        info_text(save_on_connection(&mut client, again.clone()).await),
        "Saved."
    );
    let text = std::fs::read_to_string(lib.paths.config_file()).expect("the file");
    let keys: Vec<String> = serde_norway::from_str::<serde_norway::Mapping>(&text)
        .expect("a YAML mapping")
        .keys()
        .map(|key| key.as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        keys,
        vec!["player".to_string()],
        "still only the player: {text}"
    );
    assert_eq!(file_config(&lib.paths).player, again);

    // A file with more in it: every other key survives the next save.
    let mut edited = file_config(&lib.paths);
    edited.limits.upload_kib = 55;
    edited.save(&lib.paths.config_file()).expect("hand edit");
    let second = fake_player(&lib.dir.path().join("second.log"));
    assert_eq!(
        info_text(save_on_connection(&mut client, second.clone()).await),
        "Saved."
    );
    let file = file_config(&lib.paths);
    assert_eq!(file.player, second);
    assert_eq!(file.limits.upload_kib, 55, "the other key survived");
    wait_for(&mut client, |snapshot| snapshot.player == second).await;

    // A bad one is refused here, before anything else.
    let bad = PlayerConfig {
        program: String::new(),
        args: Vec::new(),
    };
    assert_eq!(
        error_text(save_on_connection(&mut client, bad.clone()).await),
        fbtt_core::config::player_problem(&bad).expect("a problem"),
    );
    assert_eq!(file_config(&lib.paths).player, second);

    let asked = asked.lock().expect("the record").clone();
    for (method, path, body) in &asked {
        assert_eq!(
            method, "GET",
            "the server was only ever read from: {path} {body}"
        );
        assert!(
            !path.contains("player") && !body.contains(FAKE),
            "the server heard about the player: {path} {body}"
        );
    }

    assert!(client.send(Command::Shutdown));
}

/// A connection to a server started on `lib`'s machine, against the recording stand-in.
fn connect_on(lib: &Library, addr: SocketAddr) -> Client {
    RemoteBackend::start_on(
        RemoteTarget {
            url: format!("http://{addr}"),
            login: LoginMethod::None,
            user: None,
            key_path: None,
            token_url: None,
            client_id: None,
            gateway_key_header: None,
        },
        Secret::None,
        None,
        ClientMachine {
            paths: lib.paths.clone(),
            player: PlayerConfig::default(),
        },
    )
}

/// A client's `config.yaml` with a typo in it is not replaced by a player save: the save answers the
/// file's problem, the bytes stay exactly as they were, and nothing is set aside as `.bad`.
#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_client_config_is_never_overwritten_by_a_player_save() {
    let lib = Library::new("advanced_malformed_client");
    let file = lib.paths.config_file();
    std::fs::create_dir_all(&lib.paths.config_dir).expect("the config folder");
    let garbage = "listen_port: 7000\nlimits: [unclosed\n  download_kib: 5\n";
    std::fs::write(&file, garbage).expect("a hand edit with a typo");
    let (addr, _asked) = recording_server();
    let mut client = connect_on(&lib, addr);

    let player = fake_player(&lib.dir.path().join("never.log"));
    let answer = save_on_connection(&mut client, player).await;
    assert!(
        matches!(&answer, Notice::Error(_)),
        "a file that cannot be read is not saved over: {answer:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&file).expect("the file is still there"),
        garbage,
        "the bytes are exactly as the person left them"
    );
    let set_aside: Vec<_> = std::fs::read_dir(&lib.paths.config_dir)
        .expect("the config folder")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".bad"))
        .collect();
    assert!(set_aside.is_empty(), "nothing was set aside: {set_aside:?}");
    assert_eq!(client.snapshot().player, PlayerConfig::default());

    assert!(client.send(Command::Shutdown));
}

/// A file holding only the player keeps holding only the player after a save, on any machine: a key
/// left out reads as `Config::default()`'s value, so a save must not add `download_dir` (or anything
/// else) because this library would root its default somewhere else. A comparison against the
/// library-rooted default adds the key only on a host with no Downloads folder (a headless Linux
/// machine, CI's Linux runner), where that default is `<data_dir>/downloads`: this test catches it
/// there, and passes either way on a host that has the folder.
#[test]
fn a_player_only_file_stays_player_only_whatever_the_machine() {
    let lib = Library::new("advanced_player_only");
    std::fs::create_dir_all(&lib.paths.config_dir).expect("the config folder");
    let file = lib.paths.config_file();
    std::fs::write(&file, "player:\n  program: mpv\n  args: []\n").expect("a player-only file");
    let read = file_config(&lib.paths);
    assert_eq!(
        read.download_dir,
        Config::default().download_dir,
        "a key left out reads as the serde default"
    );

    let player = PlayerConfig {
        program: "vlc".to_string(),
        args: Vec::new(),
    };
    Config::edit_file(&lib.paths, None, |config| {
        config.player = player.clone();
        Ok(())
    })
    .expect("the save");
    let text = std::fs::read_to_string(&file).expect("the file");
    let keys: Vec<String> = serde_norway::from_str::<serde_norway::Mapping>(&text)
        .expect("a YAML mapping")
        .keys()
        .map(|key| key.as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        keys,
        vec!["player".to_string()],
        "still only the player: {text}"
    );
    assert_eq!(file_config(&lib.paths).player, player);
}
