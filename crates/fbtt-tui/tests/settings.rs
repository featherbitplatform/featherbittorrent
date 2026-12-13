//! The full-screen settings view: keys in, commands out, and a buffer to read what a person sees.

use std::path::PathBuf;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use fbtt_core::proxy::ProxyHealth;
use fbtt_core::{
    Command, DownloadsChange, DownloadsView, LiveLimits, Notice, OnCompleteSet, OnCompleteView,
    PasswordChange, PasswordStorage, ProxyChange, ProxyType, ProxyView, SettingsChange,
    SettingsCommand, SettingsState, SettingsView, Snapshot,
};
use fbtt_tui::{Action, Model};

mod support;
use support::*;

/// A folder under the system temp dir: a path that is absolute on every platform CI runs on.
fn dir(name: &str) -> PathBuf {
    std::env::temp_dir().join("fbtt-a7-settings").join(name)
}

fn view(editable: bool) -> SettingsView {
    SettingsView {
        speed: LiveLimits {
            download_kib: 0,
            upload_kib: 0,
            active_downloads: None,
            active_seeds: None,
            active_total: None,
        },
        downloads: DownloadsView {
            default_dir: dir("downloads"),
            unfinished_dir: None,
            start_paused: false,
            watch_dir: None,
            on_complete: OnCompleteView {
                program: Some(dir("tools").join("done")),
                editable,
            },
            watch_problem: None,
            on_complete_problem: None,
        },
        proxy: fbtt_core::ProxyView::default(),
        alt_speed: fbtt_core::AltSpeedConfig::default(),
        seeding: fbtt_core::SeedingConfig::default(),
        connection: fbtt_core::ConnectionView::default(),
        privacy: fbtt_core::PrivacyView::default(),
        advanced: fbtt_core::AdvancedView::default(),
        updates: None,
    }
}

fn loaded(editable: bool) -> Snapshot {
    let mut snap = library();
    snap.settings = SettingsState::Loaded(view(editable));
    snap
}

fn ctrl_s() -> KeyEvent {
    KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL)
}

fn press(model: &mut Model, snap: &Snapshot, code: KeyCode) -> Vec<Action> {
    model.handle_key(key(code), snap)
}

fn type_text(model: &mut Model, snap: &Snapshot, text: &str) {
    for c in text.chars() {
        model.handle_key(letter(c), snap);
    }
}

/// `S`, then the section list is on screen with Downloads open.
fn open(snap: &Snapshot) -> Model {
    let mut model = model_of(snap);
    model.handle_key(letter('S'), snap);
    model
}

/// Opens Speed with the cursor on its first field.
fn open_speed(snap: &Snapshot) -> Model {
    let mut model = open(snap);
    press(&mut model, snap, KeyCode::Down);
    press(&mut model, snap, KeyCode::Tab);
    model
}

/// Types `text` into the field the cursor is on, replacing what is there.
fn replace_field(model: &mut Model, snap: &Snapshot, text: &str) {
    press(model, snap, KeyCode::Enter);
    for _ in 0..200 {
        press(model, snap, KeyCode::Backspace);
    }
    type_text(model, snap, text);
    press(model, snap, KeyCode::Enter);
}

#[test]
fn s_opens_full_screen_and_loads() {
    let snap = loaded(false);
    let mut model = model_of(&snap);
    let actions = model.handle_key(letter('S'), &snap);
    assert_eq!(
        actions,
        vec![Action::Command(Command::Settings(SettingsCommand::Load))]
    );
    assert!(model.settings.is_some());

    let screen = Screen::new(&model, &snap, 100, 30);
    let text = screen.text();
    assert!(text.contains("Downloads"), "no section list:\n{text}");
    assert!(text.contains("Speed"), "no section list:\n{text}");
    assert!(text.contains("Default folder"), "no fields:\n{text}");
    assert!(
        !text.contains("Name") && !text.contains("Big.Buck.Bunny"),
        "the torrent table is still drawn:\n{text}"
    );
}

#[test]
fn tab_moves_between_list_and_fields() {
    let snap = loaded(false);
    let mut model = open(&snap);
    // On the list, Down opens the next section and Up the one before.
    press(&mut model, &snap, KeyCode::Down);
    assert!(
        Screen::new(&model, &snap, 100, 30)
            .text()
            .contains("Download limit KiB/s")
    );
    press(&mut model, &snap, KeyCode::Up);
    assert!(
        Screen::new(&model, &snap, 100, 30)
            .text()
            .contains("Default folder")
    );

    // Tab goes to the fields, where Down moves between them and the list does not move.
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Down);
    assert!(
        Screen::new(&model, &snap, 100, 30)
            .text()
            .contains("Default folder")
    );
    let screen = Screen::new(&model, &snap, 100, 30);
    let (_, unfinished_row) = screen.find("Unfinished folder").expect("the field");
    assert!(
        screen.lines()[unfinished_row].contains("> "),
        "the cursor is not on the second field:\n{}",
        screen.text()
    );

    // Tab goes back to the list, where Down changes section again.
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Down);
    assert!(
        Screen::new(&model, &snap, 100, 30)
            .text()
            .contains("Download limit KiB/s")
    );
}

#[test]
fn save_speed_sends_the_change() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        actions,
        vec![Action::Command(Command::Settings(SettingsCommand::Save(
            SettingsChange::Speed(LiveLimits {
                download_kib: 64,
                upload_kib: 0,
                active_downloads: None,
                active_seeds: None,
                active_total: None,
            })
        )))]
    );

    // Not a number: nothing goes out and the field is marked.
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "abc");
    assert!(model.handle_key(ctrl_s(), &snap).is_empty());
}

#[test]
fn esc_with_unsaved_changes_asks_then_discards() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");

    // Esc asks instead of leaving.
    assert!(press(&mut model, &snap, KeyCode::Esc).is_empty());
    assert!(model.settings.is_some(), "Esc left with unsaved changes");
    let text = Screen::new(&model, &snap, 100, 30).text();
    assert!(
        text.contains("You have unsaved changes in Speed."),
        "{text}"
    );
    assert!(text.contains("Save changes") && text.contains("Discard changes"));

    // Esc again keeps editing.
    press(&mut model, &snap, KeyCode::Esc);
    assert!(model.settings.is_some());
    assert!(
        !Screen::new(&model, &snap, 100, 30)
            .text()
            .contains("You have unsaved")
    );

    // `d` throws the change away and goes back to the torrents.
    press(&mut model, &snap, KeyCode::Esc);
    assert!(model.handle_key(letter('d'), &snap).is_empty());
    assert!(model.settings.is_none());

    // Reopening shows the saved value again, and Esc leaves at once.
    let mut model = open_speed(&snap);
    assert!(
        Screen::new(&model, &snap, 100, 30)
            .text()
            .contains("Download limit KiB/s")
    );
    press(&mut model, &snap, KeyCode::Esc);
    assert!(model.settings.is_none());
}

#[test]
fn switching_section_with_unsaved_changes_asks_and_save_goes_out() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Up);
    assert!(
        Screen::new(&model, &snap, 100, 30)
            .text()
            .contains("You have unsaved changes in Speed.")
    );
    let actions = model.handle_key(letter('s'), &snap);
    assert!(matches!(
        actions.as_slice(),
        [Action::Command(Command::Settings(SettingsCommand::Save(
            SettingsChange::Speed(_)
        )))]
    ));
    // The save is answered well: the section is saved and the one asked for opens.
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(
        Screen::new(&model, &snap, 100, 30)
            .text()
            .contains("Default folder")
    );
}

#[test]
fn remote_settings_show_set_in_server_config_file_for_run_a_program() {
    let snap = loaded(false);
    let mut model = open(&snap);
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(text.contains("Set in the server's config file"), "{text}");

    // The cursor never lands on the program: Default, Unfinished, Paused, Watch, Save.
    press(&mut model, &snap, KeyCode::Tab);
    for _ in 0..10 {
        press(&mut model, &snap, KeyCode::Down);
    }
    // Change another field so the save carries something, then save.
    press(&mut model, &snap, KeyCode::Up);
    press(&mut model, &snap, KeyCode::Up);
    press(&mut model, &snap, KeyCode::Char(' ')); // Start torrents paused
    let actions = model.handle_key(ctrl_s(), &snap);
    let [
        Action::Command(Command::Settings(SettingsCommand::Save(SettingsChange::Downloads(
            change,
        )))),
    ] = actions.as_slice()
    else {
        panic!("not a downloads save: {actions:?}");
    };
    assert!(change.start_paused);
    assert_eq!(
        change.on_complete, None,
        "a program was sent from a surface that may not change it"
    );
}

#[test]
fn local_program_is_editable_and_sent() {
    let snap = loaded(true);
    let mut model = open(&snap);
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(!text.contains("Set in the server's config file"), "{text}");

    // Saving without touching the program leaves it out, which keeps the one the file has.
    press(&mut model, &snap, KeyCode::Tab);
    let actions = model.handle_key(ctrl_s(), &snap);
    let [
        Action::Command(Command::Settings(SettingsCommand::Save(SettingsChange::Downloads(
            change,
        )))),
    ] = actions.as_slice()
    else {
        panic!("not a downloads save: {actions:?}");
    };
    assert_eq!(change.on_complete, None);
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());

    // Typing a new program names it.
    let program = dir("tools").join("other");
    for _ in 0..4 {
        press(&mut model, &snap, KeyCode::Down);
    }
    replace_field(&mut model, &snap, &program.to_string_lossy());
    let actions = model.handle_key(ctrl_s(), &snap);
    let [
        Action::Command(Command::Settings(SettingsCommand::Save(SettingsChange::Downloads(
            change,
        )))),
    ] = actions.as_slice()
    else {
        panic!("not a downloads save: {actions:?}");
    };
    assert_eq!(
        *change,
        DownloadsChange {
            default_dir: dir("downloads"),
            unfinished_dir: None,
            start_paused: false,
            watch_dir: None,
            on_complete: Some(OnCompleteSet {
                program: Some(program)
            }),
        }
    );
}

#[test]
fn unsupported_server_shows_too_old_and_speed_uses_set_limits() {
    let mut snap = library();
    snap.settings = SettingsState::Unsupported;
    snap.limits.download_kib = 100;
    let mut model = open(&snap);
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(
        text.contains(
            "This server is too old to change its settings here. Update it to change them."
        ),
        "{text}"
    );

    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    assert!(Screen::new(&model, &snap, 120, 30).text().contains("100"));
    replace_field(&mut model, &snap, "64");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        actions,
        vec![Action::Command(Command::SetLimits(LiveLimits {
            download_kib: 64,
            ..snap.limits
        }))]
    );
}

#[test]
fn refresh_does_not_overwrite_a_dirty_form() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");

    // The server's numbers changed under us; the typed value stays.
    let mut newer = loaded(false);
    if let SettingsState::Loaded(view) = &mut newer.settings {
        view.speed.download_kib = 999;
        view.speed.upload_kib = 7;
    }
    model.sync_selection(&newer);
    let text = Screen::new(&model, &newer, 120, 30).text();
    assert!(text.contains("64") && !text.contains("999"), "{text}");

    // A clean form does follow the server.
    let mut model = open_speed(&snap);
    model.sync_selection(&newer);
    let text = Screen::new(&model, &newer, 120, 30).text();
    assert!(text.contains("999"), "{text}");
}

#[test]
fn a_refused_save_stays_on_screen_with_the_line() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    model.handle_key(ctrl_s(), &snap);
    let _ = model.push_notice(
        Notice::Error("Choose a folder inside the server's allowed folders.".to_string()),
        Instant::now(),
    );
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(
        text.contains("Choose a folder inside the server's allowed folders."),
        "{text}"
    );
    // What was typed is still there, and still unsaved.
    assert!(text.contains("64"));
    press(&mut model, &snap, KeyCode::Esc);
    assert!(model.settings.is_some());
}

#[test]
fn paths_are_drawn_through_display_safe() {
    let mut snap = loaded(false);
    if let SettingsState::Loaded(view) = &mut snap.settings {
        view.downloads.default_dir =
            PathBuf::from(format!("{}\u{1b}[31mEVIL   TAIL", dir("d").display()));
        view.downloads.watch_problem = Some("watch   problem".to_string());
        view.downloads.on_complete_problem = Some("program   problem".to_string());
        view.downloads.on_complete.program = Some(PathBuf::from("run\u{1b}   this"));
    }
    let model = open(&snap);
    let text = Screen::new(&model, &snap, 140, 30).text();
    // Display-safe text has its control characters gone and its runs of spaces collapsed, which is
    // what tells a path drawn through `display_safe` from one drawn raw. Each of the four lines
    // carries its own marker, so dropping the call from any one of them fails here.
    for marker in ["EVIL TAIL", "watch problem", "program problem", "run this"] {
        assert!(
            text.contains(marker),
            "{marker:?} was not drawn safely:\n{text}"
        );
    }
    assert!(
        !text.contains('\u{1b}'),
        "a control character reached the screen"
    );
}

fn unsupported() -> Snapshot {
    let mut snap = library();
    snap.settings = SettingsState::Unsupported;
    snap.limits.download_kib = 100;
    snap
}

/// Esc asks when the open section has unsaved changes and leaves at once when it has none.
fn is_dirty(model: &mut Model, snap: &Snapshot) -> bool {
    press(model, snap, KeyCode::Esc);
    let stayed = model.settings.is_some();
    if stayed {
        // Put the question away again.
        press(model, snap, KeyCode::Esc);
    }
    stayed
}

#[test]
fn unsupported_set_limits_failure_is_shown_and_form_stays_dirty() {
    let snap = unsupported();
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    model.handle_key(ctrl_s(), &snap);
    let _ = model.push_notice(
        Notice::Error("the engine refused".to_string()),
        Instant::now(),
    );
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(text.contains("the engine refused"), "{text}");
    assert!(
        is_dirty(&mut model, &snap),
        "a refused save marked the form saved"
    );
    // The snapshot's old limits do not revert what was typed.
    model.sync_selection(&snap);
    assert!(Screen::new(&model, &snap, 120, 30).text().contains("64"));

    // A save with no answer but the limits showing up in the next snapshot is a good one.
    model.handle_key(ctrl_s(), &snap);
    assert!(
        is_dirty(&mut model, &snap),
        "saved before the limits arrived"
    );
    let mut newer = snap.clone();
    newer.limits.download_kib = 64;
    model.sync_selection(&newer);
    assert!(!is_dirty(&mut model, &newer));
}

#[test]
fn typing_during_a_save_keeps_the_form_dirty() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    model.handle_key(ctrl_s(), &snap);
    replace_field(&mut model, &snap, "65");
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(
        is_dirty(&mut model, &snap),
        "an edit made during the save was marked saved"
    );
}

#[test]
fn an_unrelated_notice_does_not_answer_the_save() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    model.handle_key(ctrl_s(), &snap);
    let _ = model.push_notice(Notice::Info("Torrent added".to_string()), Instant::now());
    assert!(
        is_dirty(&mut model, &snap),
        "another line answered the save"
    );
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(!is_dirty(&mut model, &snap));
}

#[test]
fn ctrl_s_while_saving_sends_once() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    assert_eq!(model.handle_key(ctrl_s(), &snap).len(), 1);
    assert!(
        model.handle_key(ctrl_s(), &snap).is_empty(),
        "a second save went out"
    );
    assert!(
        Screen::new(&model, &snap, 120, 30)
            .text()
            .contains("saving")
    );
    // A refusal frees the Save row again.
    let _ = model.push_notice(Notice::Error("no".to_string()), Instant::now());
    assert_eq!(model.handle_key(ctrl_s(), &snap).len(), 1);
}

#[test]
fn refused_load_is_shown() {
    let snap = library();
    let mut model = open(&snap);
    assert!(
        Screen::new(&model, &snap, 120, 30)
            .text()
            .contains("Loading settings.")
    );
    let _ = model.push_notice(
        Notice::Error("cannot read the settings".to_string()),
        Instant::now(),
    );
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(text.contains("cannot read the settings"), "{text}");
    assert!(!text.contains("Loading settings."));
    press(&mut model, &snap, KeyCode::Esc);
    assert!(model.settings.is_none(), "Esc did not leave");
}

#[test]
fn speed_fields_all_convert() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    for text in ["2048", "1024", "3", "", "5"] {
        replace_field(&mut model, &snap, text);
        press(&mut model, &snap, KeyCode::Down);
    }
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        actions,
        vec![Action::Command(Command::Settings(SettingsCommand::Save(
            SettingsChange::Speed(LiveLimits {
                download_kib: 2048,
                upload_kib: 1024,
                active_downloads: Some(3),
                active_seeds: None,
                active_total: Some(5),
            })
        )))]
    );

    // A field that is not a number is marked red and nothing goes out.
    let mut model = open_speed(&snap);
    press(&mut model, &snap, KeyCode::Enter);
    type_text(&mut model, &snap, "abc");
    press(&mut model, &snap, KeyCode::Enter);
    assert!(model.handle_key(ctrl_s(), &snap).is_empty());
    let screen = Screen::new(&model, &snap, 120, 30);
    let (x, y) = screen.find("0abc").expect("the field was not drawn");
    assert_eq!(
        screen.fg(x, y),
        ratatui::style::Color::Rgb(0xed, 0x4a, 0x49)
    );
}

#[test]
fn a_long_value_keeps_the_caret_in_view() {
    let snap = loaded(false);
    let mut model = open(&snap);
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Enter);
    type_text(&mut model, &snap, &"z".repeat(200));
    type_text(&mut model, &snap, "END");
    let text = Screen::new(&model, &snap, 80, 20).text();
    assert!(
        text.contains("zzEND"),
        "the end of a long value is not in view:\n{text}"
    );
}

/// Edits Speed, sends it, edits again, and discards the change by moving to Downloads: the first
/// send is then given up on and the screen is on Downloads.
fn discard_with_a_save_out(model: &mut Model, snap: &Snapshot) {
    replace_field(model, snap, "64");
    assert_eq!(model.handle_key(ctrl_s(), snap).len(), 1);
    replace_field(model, snap, "65");
    press(model, snap, KeyCode::Tab);
    press(model, snap, KeyCode::Up);
    model.handle_key(letter('d'), snap);
}

#[test]
fn discard_during_a_save_then_save_again_sends() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    discard_with_a_save_out(&mut model, &snap);
    assert!(
        Screen::new(&model, &snap, 120, 30)
            .text()
            .contains("Default folder")
    );
    press(&mut model, &snap, KeyCode::Tab);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(actions.len(), 1, "Ctrl+S stayed dead after a discard");
}

#[test]
fn a_late_answer_to_a_discarded_save_is_ignored() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    discard_with_a_save_out(&mut model, &snap);
    // Back to Speed and a second save.
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    replace_field(&mut model, &snap, "66");
    assert_eq!(model.handle_key(ctrl_s(), &snap).len(), 1);
    // The first save's answer arrives now: it is not the second's.
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(
        is_dirty(&mut model, &snap),
        "a late answer completed a newer save"
    );
    // The second's own answer does.
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(!is_dirty(&mut model, &snap));
}

#[test]
fn a_save_with_no_answer_times_out_and_can_be_retried() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    model.handle_key(ctrl_s(), &snap);
    let start = Instant::now();
    model.tick(start);
    model.tick(start + std::time::Duration::from_secs(34));
    assert!(
        model.handle_key(ctrl_s(), &snap).is_empty(),
        "timed out too early"
    );
    model.tick(start + std::time::Duration::from_secs(36));
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(text.contains("No answer from the server."), "{text}");
    assert!(
        is_dirty(&mut model, &snap),
        "a timeout marked the form saved"
    );
    assert_eq!(
        model.handle_key(ctrl_s(), &snap).len(),
        1,
        "Save stayed dead after the timeout"
    );
}

#[test]
fn a_save_answered_within_the_request_timeout_is_taken() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    assert_eq!(model.handle_key(ctrl_s(), &snap).len(), 1);
    let start = Instant::now();
    model.tick(start);
    model.tick(start + std::time::Duration::from_secs(29));
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(!text.contains("No answer from the server."), "{text}");
    let _ = model.push_notice(
        Notice::Info("Saved.".to_string()),
        start + std::time::Duration::from_secs(30),
    );
    assert!(
        !is_dirty(&mut model, &snap),
        "a save answered at 30 seconds was left unsaved"
    );
}

#[test]
fn s_while_a_save_is_out_waits_and_then_leaves() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    assert_eq!(model.handle_key(ctrl_s(), &snap).len(), 1);
    // Back out while it is out: the form still differs from what was saved.
    press(&mut model, &snap, KeyCode::Esc);
    assert!(
        model.handle_key(letter('s'), &snap).is_empty(),
        "a second save went out"
    );
    assert!(model.settings.is_some());
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(model.settings.is_none(), "the leave was forgotten");

    // A refusal keeps the screen and shows the line.
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    model.handle_key(ctrl_s(), &snap);
    press(&mut model, &snap, KeyCode::Esc);
    model.handle_key(letter('s'), &snap);
    let _ = model.push_notice(Notice::Error("refused".to_string()), Instant::now());
    assert!(model.settings.is_some());
    assert!(
        Screen::new(&model, &snap, 120, 30)
            .text()
            .contains("refused")
    );
}

#[test]
fn a_wide_value_keeps_the_caret_in_view() {
    let snap = loaded(false);
    let mut model = open(&snap);
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Enter);
    type_text(&mut model, &snap, &"\u{6f22}".repeat(60));
    type_text(&mut model, &snap, "END");
    let text = Screen::new(&model, &snap, 80, 20).text();
    assert!(
        text.contains("END"),
        "the end of a wide value is not in view:\n{text}"
    );
}

#[test]
fn a_timed_out_save_then_a_retry_is_confirmed() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    model.handle_key(ctrl_s(), &snap);
    let start = Instant::now();
    model.tick(start);
    model.tick(start + std::time::Duration::from_secs(36));
    assert_eq!(
        model.handle_key(ctrl_s(), &snap).len(),
        1,
        "the retry did not go out"
    );
    // Answers come in send order: the first is the timed-out send's late one, and the next is the
    // retry's.
    let _ = model.push_notice(
        Notice::Info("Saved.".to_string()),
        start + std::time::Duration::from_secs(37),
    );
    let _ = model.push_notice(
        Notice::Info("Saved.".to_string()),
        start + std::time::Duration::from_secs(38),
    );
    assert!(
        !is_dirty(&mut model, &snap),
        "the retry's answer was swallowed"
    );
}

#[test]
fn a_discarded_save_answer_after_its_deadline_is_not_swallowed() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    discard_with_a_save_out(&mut model, &snap);
    let start = Instant::now();
    model.tick(start);
    model.tick(start + std::time::Duration::from_secs(36));
    // A new save, answered well after the discarded one could still be answered.
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    replace_field(&mut model, &snap, "66");
    assert_eq!(model.handle_key(ctrl_s(), &snap).len(), 1);
    let _ = model.push_notice(
        Notice::Info("Saved.".to_string()),
        start + std::time::Duration::from_secs(37),
    );
    assert!(
        !is_dirty(&mut model, &snap),
        "an expired stale entry swallowed the answer"
    );
}

// The proxy section.

fn proxy_view(storage: PasswordStorage) -> ProxyView {
    ProxyView {
        kind: ProxyType::Socks5,
        host: "proxy.example".to_string(),
        port: 1080,
        username: Some("ana".to_string()),
        password_saved: true,
        password_storage: storage,
    }
}

fn with_proxy(view: ProxyView) -> Snapshot {
    let mut snap = loaded(false);
    if let SettingsState::Loaded(settings) = &mut snap.settings {
        settings.proxy = view;
    }
    snap
}

/// The proxy section open with the cursor on its type. The screen may open on Proxy already
/// (the header says the proxy is down), so the downs land on it wherever it opened.
fn open_proxy(snap: &Snapshot) -> Model {
    let mut model = open(snap);
    for _ in 0..3 {
        if Screen::new(&model, snap, 100, 30)
            .text()
            .contains("Proxy type")
        {
            break;
        }
        press(&mut model, snap, KeyCode::Down);
    }
    let text = Screen::new(&model, snap, 100, 30).text();
    assert!(
        text.contains("Proxy type"),
        "the Proxy section is not open:\n{text}"
    );
    press(&mut model, snap, KeyCode::Tab);
    model
}

fn down(model: &mut Model, snap: &Snapshot, times: usize) {
    for _ in 0..times {
        press(model, snap, KeyCode::Down);
    }
}

fn saved_proxy(actions: &[Action]) -> ProxyChange {
    match actions {
        [
            Action::Command(Command::Settings(SettingsCommand::Save(SettingsChange::Proxy(
                change,
            )))),
        ] => change.clone(),
        other => panic!("expected one proxy save, got {other:?}"),
    }
}

#[test]
fn proxy_section_saves_change() {
    let snap = with_proxy(proxy_view(PasswordStorage::ConfigFile));
    let mut model = open_proxy(&snap);
    // Host is the second row: change only the user name, so the password is untouched.
    down(&mut model, &snap, 3);
    replace_field(&mut model, &snap, "bob");
    let change = saved_proxy(&model.handle_key(ctrl_s(), &snap));
    assert_eq!(
        change,
        ProxyChange {
            kind: ProxyType::Socks5,
            host: "proxy.example".to_string(),
            port: 1080,
            username: Some("bob".to_string()),
            password: PasswordChange::Keep,
        }
    );
}

#[test]
fn proxy_section_shows_udp_line() {
    let mut snap = with_proxy(proxy_view(PasswordStorage::ConfigFile));
    snap.proxy = ProxyHealth::UdpNotRelayed;
    let model = open_proxy(&snap);
    let text = Screen::new(&model, &snap, 140, 40).text();
    assert!(
        text.contains("This proxy does not relay UDP, so the DHT and UDP trackers are off"),
        "{text}"
    );
}

#[test]
fn proxy_section_shows_the_headline_and_the_help() {
    let mut snap = with_proxy(proxy_view(PasswordStorage::ConfigFile));
    snap.proxy = ProxyHealth::LoginRefused;
    let model = open_proxy(&snap);
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(
        text.contains("Can't reach the proxy: it refused the login"),
        "{text}"
    );
    assert!(
        text.contains("While a proxy is set, every connection goes through it."),
        "{text}"
    );
    assert!(!text.contains("carries TCP only"), "{text}");
}

#[test]
fn proxy_http_shows_the_tcp_only_line() {
    let mut view = proxy_view(PasswordStorage::ConfigFile);
    view.kind = ProxyType::Http;
    let snap = with_proxy(view);
    let model = open_proxy(&snap);
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(
        text.contains(
            "An HTTP proxy carries TCP only, so the DHT, uTP and UDP trackers are off too."
        ),
        "{text}"
    );
}

#[test]
fn a_typed_password_is_sent_as_set_and_never_drawn() {
    let snap = with_proxy(proxy_view(PasswordStorage::ConfigFile));
    let mut model = open_proxy(&snap);
    down(&mut model, &snap, 4);
    let before = Screen::new(&model, &snap, 140, 40).text();
    assert!(before.contains("saved"), "no placeholder:\n{before}");
    press(&mut model, &snap, KeyCode::Enter);
    type_text(&mut model, &snap, "hunter2");
    let editing = Screen::new(&model, &snap, 140, 40).text();
    assert!(
        !editing.contains("hunter2"),
        "the password was drawn:\n{editing}"
    );
    assert!(editing.contains("*******"), "{editing}");
    press(&mut model, &snap, KeyCode::Enter);
    let after = Screen::new(&model, &snap, 140, 40).text();
    assert!(!after.contains("hunter2"), "{after}");
    let change = saved_proxy(&model.handle_key(ctrl_s(), &snap));
    assert_eq!(change.password, PasswordChange::Set("hunter2".to_string()));
    assert!(
        !format!("{model:?}").contains("hunter2"),
        "Debug printed the password"
    );
}

#[test]
fn clear_password_sends_clear() {
    let snap = with_proxy(proxy_view(PasswordStorage::ConfigFile));
    let mut model = open_proxy(&snap);
    // Type, user, ... the row after Password is Clear password.
    down(&mut model, &snap, 5);
    press(&mut model, &snap, KeyCode::Enter);
    let change = saved_proxy(&model.handle_key(ctrl_s(), &snap));
    assert_eq!(change.password, PasswordChange::Clear);
}

#[test]
fn changing_the_address_asks_for_the_password_again() {
    let snap = with_proxy(proxy_view(PasswordStorage::ConfigFile));
    let mut model = open_proxy(&snap);
    down(&mut model, &snap, 2);
    replace_field(&mut model, &snap, "1081");
    let text = Screen::new(&model, &snap, 140, 40).text();
    assert!(
        text.contains("Enter the password again when the proxy's host or port changes."),
        "{text}"
    );
    assert!(!text.contains("saved"), "the placeholder stayed:\n{text}");
    // Save is off.
    assert!(model.handle_key(ctrl_s(), &snap).is_empty());
    // Typing the password turns it on.
    down(&mut model, &snap, 2);
    press(&mut model, &snap, KeyCode::Enter);
    type_text(&mut model, &snap, "again");
    press(&mut model, &snap, KeyCode::Enter);
    let change = saved_proxy(&model.handle_key(ctrl_s(), &snap));
    assert_eq!(change.port, 1081);
    assert_eq!(change.password, PasswordChange::Set("again".to_string()));
}

#[test]
fn changing_the_address_can_be_saved_with_clear() {
    let snap = with_proxy(proxy_view(PasswordStorage::ConfigFile));
    let mut model = open_proxy(&snap);
    down(&mut model, &snap, 1);
    replace_field(&mut model, &snap, "other.example");
    down(&mut model, &snap, 4);
    press(&mut model, &snap, KeyCode::Enter);
    let change = saved_proxy(&model.handle_key(ctrl_s(), &snap));
    assert_eq!(change.host, "other.example");
    assert_eq!(change.password, PasswordChange::Clear);
}

#[test]
fn none_removes_the_proxy_and_hides_the_fields() {
    let snap = with_proxy(proxy_view(PasswordStorage::ConfigFile));
    let mut model = open_proxy(&snap);
    // Socks5 -> None is one step forward.
    press(&mut model, &snap, KeyCode::Right);
    let text = Screen::new(&model, &snap, 140, 40).text();
    assert!(!text.contains("User name"), "{text}");
    assert!(!text.contains("While a proxy is set"), "{text}");
    let change = saved_proxy(&model.handle_key(ctrl_s(), &snap));
    assert_eq!(change.kind, ProxyType::None);
}

#[test]
fn an_invalid_port_or_host_is_refused_with_nothing_sent() {
    let snap = with_proxy(proxy_view(PasswordStorage::ConfigFile));
    let mut model = open_proxy(&snap);
    down(&mut model, &snap, 2);
    replace_field(&mut model, &snap, "70000");
    // A new port also needs the password again, so clear it to turn Save on.
    down(&mut model, &snap, 3);
    press(&mut model, &snap, KeyCode::Enter);
    assert!(model.handle_key(ctrl_s(), &snap).is_empty());
    let text = Screen::new(&model, &snap, 140, 40).text();
    assert!(
        text.contains("The port must be a number from 1 to 65535."),
        "{text}"
    );

    let mut model = open_proxy(&snap);
    down(&mut model, &snap, 1);
    replace_field(&mut model, &snap, "");
    // An empty host with a stored password also needs the password again, so clear it first.
    down(&mut model, &snap, 4);
    press(&mut model, &snap, KeyCode::Enter);
    assert!(model.handle_key(ctrl_s(), &snap).is_empty());
    let text = Screen::new(&model, &snap, 140, 40).text();
    assert!(
        text.contains("Enter the proxy's host name or address."),
        "{text}"
    );
}

#[test]
fn no_keychain_shows_the_kept_in_config_line() {
    let snap = with_proxy(proxy_view(PasswordStorage::Unavailable));
    let model = open_proxy(&snap);
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(
        text.contains("This system has no keychain, so the proxy password is kept in config.yaml."),
        "{text}"
    );
    let snap = with_proxy(proxy_view(PasswordStorage::Keychain));
    let model = open_proxy(&snap);
    assert!(
        !Screen::new(&model, &snap, 160, 40)
            .text()
            .contains("no keychain")
    );
}

#[test]
fn a_refused_proxy_save_is_shown_with_the_fields_kept() {
    let snap = with_proxy(proxy_view(PasswordStorage::ConfigFile));
    let mut model = open_proxy(&snap);
    down(&mut model, &snap, 3);
    replace_field(&mut model, &snap, "bob");
    model.handle_key(ctrl_s(), &snap);
    let _ = model.push_notice(
        Notice::Error("The keychain did not save the   proxy password.\u{7}".to_string()),
        Instant::now(),
    );
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(
        text.contains("The keychain did not save the proxy password."),
        "{text}"
    );
    assert!(text.contains("bob"), "{text}");
}

#[test]
fn s_opens_proxy_while_the_header_says_the_proxy_is_down() {
    let mut snap = with_proxy(proxy_view(PasswordStorage::ConfigFile));
    snap.proxy = ProxyHealth::Unreachable {
        reason: "Connection refused".to_string(),
    };
    let mut model = model_of(&snap);
    model.handle_key(letter('S'), &snap);
    let text = Screen::new(&model, &snap, 140, 40).text();
    assert!(text.contains("Proxy type"), "{text}");
    // And without the hint the first section opens as before.
    snap.proxy = ProxyHealth::Ok;
    let mut model = model_of(&snap);
    model.handle_key(letter('S'), &snap);
    assert!(
        Screen::new(&model, &snap, 140, 40)
            .text()
            .contains("Default folder")
    );
}

#[test]
fn proxy_edits_are_unsaved_changes() {
    let snap = with_proxy(proxy_view(PasswordStorage::ConfigFile));
    let mut model = open_proxy(&snap);
    down(&mut model, &snap, 3);
    replace_field(&mut model, &snap, "bob");
    press(&mut model, &snap, KeyCode::Esc);
    let text = Screen::new(&model, &snap, 140, 40).text();
    assert!(
        text.contains("You have unsaved changes in Proxy."),
        "{text}"
    );
}

// The alternative limits half of the Speed section.

/// The library with the settings view filled with an alternative pair and its schedule: the
/// alternative rows show and save as their own change.
fn alt_snapshot() -> Snapshot {
    let mut snap = loaded(false);
    snap.alt_speed = Some(true);
    if let SettingsState::Loaded(view) = &mut snap.settings {
        view.alt_speed = fbtt_core::AltSpeedConfig {
            download_kib: 100,
            upload_kib: 50,
            active: true,
            schedule: fbtt_core::Schedule {
                enabled: true,
                from: fbtt_core::ClockTime { hour: 8, minute: 0 },
                to: fbtt_core::ClockTime {
                    hour: 20,
                    minute: 0,
                },
                days: vec![
                    fbtt_core::Day::Mon,
                    fbtt_core::Day::Wed,
                    fbtt_core::Day::Fri,
                ],
            },
        };
    }
    snap
}

#[test]
fn speed_form_saves_alternative_limits_as_their_own_change() {
    let snap = alt_snapshot();
    let mut model = open_speed(&snap);
    // The alternative download row is five rows below the first field.
    down(&mut model, &snap, 5);
    replace_field(&mut model, &snap, "200");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        actions,
        vec![Action::Command(Command::Settings(SettingsCommand::Save(
            SettingsChange::AltSpeed(fbtt_core::AltSpeedConfig {
                download_kib: 200,
                upload_kib: 50,
                active: true,
                schedule: fbtt_core::Schedule {
                    enabled: true,
                    from: fbtt_core::ClockTime { hour: 8, minute: 0 },
                    to: fbtt_core::ClockTime {
                        hour: 20,
                        minute: 0
                    },
                    days: vec![
                        fbtt_core::Day::Mon,
                        fbtt_core::Day::Wed,
                        fbtt_core::Day::Fri,
                    ],
                },
            })
        )))],
        "the alternative half went out as its own change, with the normal half untouched"
    );
}

#[test]
fn a_bad_time_shows_the_refusal_and_sends_nothing() {
    let snap = alt_snapshot();
    let mut model = open_speed(&snap);
    down(&mut model, &snap, 8);
    replace_field(&mut model, &snap, "8:00");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(actions.is_empty(), "a bad time sent a change: {actions:?}");
    let screen = Screen::new(&model, &snap, 120, 30);
    let text = screen.text();
    assert!(
        text.contains("Write the time as HH:MM, from 00:00 to 23:59."),
        "{text}"
    );
    let (x, y) = screen.find("8:00").expect("the From field was not drawn");
    assert_eq!(
        screen.fg(x, y),
        ratatui::style::Color::Rgb(0xed, 0x4a, 0x49),
        "the field with the bad time is not marked:\n{text}"
    );
}

#[test]
fn both_halves_changed_speed_goes_first_and_alt_speed_after_success() {
    let snap = alt_snapshot();
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    down(&mut model, &snap, 5);
    replace_field(&mut model, &snap, "200");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(actions.len(), 1, "one save goes out: {actions:?}");
    assert!(
        matches!(
            actions[0],
            Action::Command(Command::Settings(SettingsCommand::Save(
                SettingsChange::Speed(_)
            )))
        ),
        "the normal half goes first: {actions:?}"
    );
    // The answer sends the alternative change, and the answer to that sends nothing.
    let actions = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert_eq!(
        actions.len(),
        1,
        "the alternative change went out: {actions:?}"
    );
    assert!(
        matches!(
            actions[0],
            Action::Command(Command::Settings(SettingsCommand::Save(
                SettingsChange::AltSpeed(_)
            )))
        ),
        "and it is the alternative change: {actions:?}"
    );
    let actions = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(actions.is_empty(), "nothing was left to send: {actions:?}");
}

#[test]
fn speed_refused_alt_speed_is_not_sent() {
    let snap = alt_snapshot();
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    down(&mut model, &snap, 5);
    replace_field(&mut model, &snap, "200");
    model.handle_key(ctrl_s(), &snap);
    let actions = model.push_notice(
        Notice::Error("the engine refused".to_string()),
        Instant::now(),
    );
    assert!(
        actions.is_empty(),
        "the alternative change went out after a refused speed save: {actions:?}"
    );
    let screen = Screen::new(&model, &snap, 120, 30);
    let text = screen.text();
    assert!(text.contains("the engine refused"), "{text}");
    // The typed values are on their own lines, not merely somewhere on the screen.
    let (_, speed_row) = screen.find("Download limit KiB/s").expect("the field");
    assert!(
        screen.lines()[speed_row].contains("64"),
        "the normal value was lost:\n{text}"
    );
    let (_, alt_row) = screen
        .find("Alternative download limit KiB/s")
        .expect("the field");
    assert!(
        screen.lines()[alt_row].contains("200"),
        "the alternative value was lost:\n{text}"
    );
}

#[test]
fn no_day_selected_shows_the_refusal_and_sends_nothing() {
    let snap = alt_snapshot();
    let mut model = open_speed(&snap);
    // The view has Monday, Wednesday and Friday checked: uncheck all three.
    down(&mut model, &snap, 10);
    press(&mut model, &snap, KeyCode::Char(' '));
    down(&mut model, &snap, 2);
    press(&mut model, &snap, KeyCode::Char(' '));
    down(&mut model, &snap, 2);
    press(&mut model, &snap, KeyCode::Char(' '));
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(
        actions.is_empty(),
        "a change went out with no day selected: {actions:?}"
    );
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(text.contains("Choose at least one day."), "{text}");
}

#[test]
fn alternative_rows_are_hidden_when_the_state_is_unknown() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(text.contains("Download limit KiB/s"), "{text}");
    assert!(!text.contains("Alternative limits"), "{text}");
    assert!(!text.contains("Schedule"), "{text}");
    assert!(!text.contains("Alternative download limit KiB/s"), "{text}");

    // Speed saves as it does today: the normal change only.
    replace_field(&mut model, &snap, "64");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Command(Command::Settings(SettingsCommand::Save(
                SettingsChange::Speed(_)
            )))]
        ),
        "{actions:?}"
    );
}

// The review fixes: scrolling, the switch, the cursor, the refusal paths and the unsupported server.

#[test]
fn the_speed_section_scrolls_the_cursor_row_into_view() {
    let snap = alt_snapshot();
    let mut model = open_speed(&snap);
    // Move the cursor to Save: it is below the fold at 80x24.
    for _ in 0..20 {
        press(&mut model, &snap, KeyCode::Down);
    }
    let text = Screen::new(&model, &snap, 80, 24).text();
    assert!(text.contains(" Save "), "Save is not drawn:\n{text}");
    // Move back to the first row: the top is drawn again.
    for _ in 0..20 {
        press(&mut model, &snap, KeyCode::Up);
    }
    let text = Screen::new(&model, &snap, 80, 24).text();
    assert!(
        text.contains("Download limit KiB/s"),
        "the first row is not drawn:\n{text}"
    );
}

#[test]
fn the_active_switch_follows_the_snapshot_when_the_form_is_dirty() {
    let snap = alt_snapshot();
    let mut model = open_speed(&snap);
    down(&mut model, &snap, 5);
    replace_field(&mut model, &snap, "200");
    // Another hand on the switch - the schedule, a server - moves it while the form is dirty.
    let mut newer = snap.clone();
    if let SettingsState::Loaded(view) = &mut newer.settings {
        view.alt_speed.active = false;
    }
    newer.alt_speed = Some(false);
    model.sync_selection(&newer);
    let actions = model.handle_key(ctrl_s(), &newer);
    let [
        Action::Command(Command::Settings(SettingsCommand::Save(SettingsChange::AltSpeed(config)))),
    ] = actions.as_slice()
    else {
        panic!("expected one alt-speed save, got {actions:?}");
    };
    assert!(
        !config.active,
        "the saved section carried the switch the form was filled with: {config:?}"
    );
}

#[test]
fn the_cursor_follows_the_rows_when_the_alternative_half_hides() {
    let snap = alt_snapshot();
    let mut model = open_speed(&snap);
    // Move the cursor onto an alternative row (Monday, row 10).
    for _ in 0..10 {
        press(&mut model, &snap, KeyCode::Down);
    }
    // The switch goes unknown in a new snapshot: the rows hide.
    let mut hidden = snap.clone();
    hidden.alt_speed = None;
    press(&mut model, &hidden, KeyCode::Up);
    // One Up from there lands on the last normal field.
    let screen = Screen::new(&model, &hidden, 100, 30);
    let (_, row) = screen.find("Active total").expect("the field");
    assert!(
        screen.lines()[row].contains("> "),
        "the cursor is not on the last normal field:\n{}",
        screen.text()
    );
}

#[test]
fn an_alt_speed_refusal_after_a_speed_success_is_shown_and_a_retry_sends_only_alt_speed() {
    let snap = alt_snapshot();
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    down(&mut model, &snap, 5);
    replace_field(&mut model, &snap, "200");
    model.handle_key(ctrl_s(), &snap);
    // The speed save is answered well: the alternative change goes out.
    let actions = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert_eq!(actions.len(), 1, "{actions:?}");
    // The alternative save is refused: the refusal shows and the normal half stays clean.
    let actions = model.push_notice(
        Notice::Error("the schedule is not what the file can take".to_string()),
        Instant::now(),
    );
    assert!(actions.is_empty(), "{actions:?}");
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(
        text.contains("the schedule is not what the file can take"),
        "{text}"
    );
    // A retry sends only the alternative change.
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(
        matches!(
            actions.as_slice(),
            [Action::Command(Command::Settings(SettingsCommand::Save(
                SettingsChange::AltSpeed(_)
            )))]
        ),
        "{actions:?}"
    );
}

#[test]
fn leaving_with_both_halves_dirty_closes_after_the_second_answer() {
    let snap = alt_snapshot();
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    down(&mut model, &snap, 5);
    replace_field(&mut model, &snap, "200");
    press(&mut model, &snap, KeyCode::Esc);
    assert!(model.settings.is_some(), "Esc left without asking");
    let actions = model.handle_key(letter('s'), &snap);
    assert_eq!(actions.len(), 1, "the normal change went out: {actions:?}");
    // The first answer sends the alternative change and leaves the screen up.
    let actions = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert_eq!(actions.len(), 1, "{actions:?}");
    assert!(
        model.settings.is_some(),
        "the screen closed after the first answer"
    );
    // The second answer leaves the screen, once.
    let actions = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(actions.is_empty(), "{actions:?}");
    assert!(model.settings.is_none(), "the screen did not leave");
}

#[test]
fn a_section_switch_with_both_halves_dirty_waits_for_the_second_answer() {
    let snap = alt_snapshot();
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    down(&mut model, &snap, 5);
    replace_field(&mut model, &snap, "200");
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Up);
    // The prompt asks; `s` saves the section.
    let actions = model.handle_key(letter('s'), &snap);
    assert_eq!(actions.len(), 1, "the normal change went out: {actions:?}");
    let actions = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert_eq!(actions.len(), 1, "{actions:?}");
    assert!(
        model.settings.is_some(),
        "the section switched after the first answer"
    );
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(text.contains("Alternative limits"), "{text}");
    // The second answer switches the section.
    let actions = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(actions.is_empty(), "{actions:?}");
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(text.contains("Default folder"), "{text}");
}

#[test]
fn both_halves_dirty_with_a_bad_time_sends_nothing() {
    let snap = alt_snapshot();
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    down(&mut model, &snap, 8);
    replace_field(&mut model, &snap, "8:00");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(actions.is_empty(), "something went out: {actions:?}");
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(
        text.contains("Write the time as HH:MM, from 00:00 to 23:59."),
        "{text}"
    );
}

#[test]
fn a_non_numeric_alternative_rate_marks_the_field_and_moves_the_cursor_to_it() {
    let snap = alt_snapshot();
    let mut model = open_speed(&snap);
    down(&mut model, &snap, 5);
    replace_field(&mut model, &snap, "abc");
    // Leave the field before saving: the save has to find the bad rate again.
    down(&mut model, &snap, 4);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(actions.is_empty(), "something went out: {actions:?}");
    let screen = Screen::new(&model, &snap, 120, 30);
    let (_, row) = screen
        .find("Alternative download limit KiB/s")
        .expect("the field");
    assert!(
        screen.lines()[row].contains("> "),
        "the cursor is not on the refused field:\n{}",
        screen.text()
    );
    let (x, y) = screen.find("abc").expect("the field was not drawn");
    assert_eq!(
        screen.fg(x, y),
        ratatui::style::Color::Rgb(0xed, 0x4a, 0x49),
        "the field is not marked:\n{}",
        screen.text()
    );
}

#[test]
fn an_unsupported_server_hides_the_alternative_rows_even_with_the_switch_known() {
    let mut snap = unsupported();
    snap.alt_speed = Some(false);
    let mut model = open_speed(&snap);
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(!text.contains("Alternative limits"), "{text}");
    assert!(!text.contains("Schedule"), "{text}");
    // The normal half saves as it always did: nothing alternative goes out.
    replace_field(&mut model, &snap, "64");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(
        matches!(actions.as_slice(), [Action::Command(Command::SetLimits(_))]),
        "{actions:?}"
    );
}

#[test]
fn the_alternative_rows_align_with_the_normal_rows() {
    let snap = alt_snapshot();
    let model = open_speed(&snap);
    let screen = Screen::new(&model, &snap, 80, 24);
    let (_, y_normal) = screen
        .find("Download limit KiB/s")
        .expect("the normal field");
    let normal_line = screen.lines()[y_normal].clone();
    let x_normal = normal_line.find('0').expect("the normal field's value");
    let (_, y_alt) = screen
        .find("Alternative download limit KiB/s")
        .expect("the alternative field");
    let alt_line = screen.lines()[y_alt].clone();
    let x_alt = alt_line.find("100").expect("the alternative field's value");
    assert_eq!(
        x_normal, x_alt,
        "the fields are out of line:\n{normal_line}\n{alt_line}"
    );
}

/// The seeding section open with the cursor on its ratio field.
fn open_seeding(snap: &Snapshot) -> Model {
    let mut model = open(snap);
    press(&mut model, snap, KeyCode::Down);
    press(&mut model, snap, KeyCode::Down);
    press(&mut model, snap, KeyCode::Down);
    press(&mut model, snap, KeyCode::Tab);
    model
}

/// The library with the seeding section replaced, as the view holds it.
fn with_seeding(seeding: fbtt_core::SeedingConfig) -> Snapshot {
    let mut snap = loaded(false);
    if let SettingsState::Loaded(view) = &mut snap.settings {
        view.seeding = seeding;
    }
    snap
}

fn seeding_change(actions: &[Action]) -> fbtt_core::SeedingConfig {
    match actions {
        [
            Action::Command(Command::Settings(SettingsCommand::Save(SettingsChange::Seeding(
                config,
            )))),
        ] => config.clone(),
        other => panic!("expected one seeding save, got {other:?}"),
    }
}

#[test]
fn seeding_is_in_the_section_list() {
    let snap = loaded(false);
    let model = open(&snap);
    let text = Screen::new(&model, &snap, 100, 30).text();
    assert!(text.contains("Seeding"), "no Seeding section:\n{text}");
    assert!(text.contains("Proxy"), "no Proxy section:\n{text}");
    let mut model = model;
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Down);
    let text = Screen::new(&model, &snap, 100, 30).text();
    assert!(
        text.contains("Stop seeding at ratio"),
        "the seeding section is not open:\n{text}"
    );
}

#[test]
fn seeding_form_sends_its_change() {
    let snap = loaded(false);
    let mut model = open_seeding(&snap);
    replace_field(&mut model, &snap, "1.5");
    press(&mut model, &snap, KeyCode::Down);
    replace_field(&mut model, &snap, "60");
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Right);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        seeding_change(&actions),
        fbtt_core::SeedingConfig {
            ratio: Some(1.5),
            minutes: Some(60),
            action: fbtt_core::SeedAction::Remove,
        }
    );
}

#[test]
fn seeding_form_sends_no_limit_for_empty_fields() {
    let snap = loaded(false);
    let mut model = open_seeding(&snap);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        seeding_change(&actions),
        fbtt_core::SeedingConfig::default()
    );
}

#[test]
fn seeding_form_accepts_plain_numbers() {
    for (text, want) in [
        ("0", 0.0),
        ("2", 2.0),
        ("007", 7.0),
        ("1.50", 1.5),
        ("9999", 9999.0),
    ] {
        let snap = loaded(false);
        let mut model = open_seeding(&snap);
        replace_field(&mut model, &snap, text);
        let actions = model.handle_key(ctrl_s(), &snap);
        assert_eq!(
            seeding_change(&actions).ratio,
            Some(want),
            "{text}: wrong change"
        );
    }
}

#[test]
fn seeding_form_asks_before_leaving_with_changes() {
    let snap = with_seeding(fbtt_core::SeedingConfig {
        ratio: Some(2.0),
        minutes: None,
        action: fbtt_core::SeedAction::Pause,
    });
    let mut model = open_seeding(&snap);
    replace_field(&mut model, &snap, "3");
    assert!(press(&mut model, &snap, KeyCode::Esc).is_empty());
    assert!(model.settings.is_some(), "Esc left with unsaved changes");
    let text = Screen::new(&model, &snap, 100, 30).text();
    assert!(
        text.contains("You have unsaved changes in Seeding."),
        "{text}"
    );
    assert!(text.contains("Save changes") && text.contains("Discard changes"));
    assert!(model.handle_key(letter('d'), &snap).is_empty());
    assert!(model.settings.is_none());
    // Reopened on the same model, the loaded text is back.
    model.handle_key(letter('S'), &snap);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    let text = Screen::new(&model, &snap, 100, 30).text();
    assert!(!text.contains("You have unsaved"), "{text}");
    assert!(text.contains("Stop seeding at ratio"));
    let screen = Screen::new(&model, &snap, 100, 30);
    assert!(
        screen.find("2").is_some() && screen.find("3").is_none(),
        "{text}"
    );
}

#[test]
fn seeding_form_is_clean_after_a_save() {
    let snap = loaded(false);
    let mut model = open_seeding(&snap);
    replace_field(&mut model, &snap, "3");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(seeding_change(&actions).ratio, Some(3.0));
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    press(&mut model, &snap, KeyCode::Esc);
    assert!(
        model.settings.is_none(),
        "Esc asked about changes after a save"
    );
}

#[test]
fn a_negative_ratio_from_the_server_shows_as_empty() {
    for ratio in [-1.0, -0.0] {
        let snap = with_seeding(fbtt_core::SeedingConfig {
            ratio: Some(ratio),
            minutes: None,
            action: fbtt_core::SeedAction::Pause,
        });
        let model = open_seeding(&snap);
        // An untouched empty form sends no limit; a shown "-1" or "0" would send a number.
        let mut model = model;
        let actions = model.handle_key(ctrl_s(), &snap);
        assert_eq!(
            seeding_change(&actions).ratio,
            None,
            "{ratio}: the field is not empty"
        );
    }
}

#[test]
fn seeding_form_refuses_a_bad_ratio() {
    let long = "9".repeat(400);
    for bad in [
        "abc",
        "nan",
        "inf",
        "1e3",
        "-1",
        "10000",
        "1,5",
        "+1",
        "Infinity",
        ".",
        "5.",
        ".5",
        "9999.1",
        long.as_str(),
        "\u{663}",
    ] {
        let snap = loaded(false);
        let mut model = open_seeding(&snap);
        replace_field(&mut model, &snap, bad);
        let actions = model.handle_key(ctrl_s(), &snap);
        assert!(actions.is_empty(), "{bad}: a change went out: {actions:?}");
        let screen = Screen::new(&model, &snap, 120, 30);
        let text = screen.text();
        assert!(
            text.contains("The ratio must be a number from 0 to 9999."),
            "{bad}: {text}"
        );
        // A long text is drawn cut off: look for its start.
        let shown: String = bad.chars().take(20).collect();
        let (x, y) = screen.find(&shown).expect("the field was not drawn");
        assert_eq!(
            screen.fg(x, y),
            ratatui::style::Color::Rgb(0xed, 0x4a, 0x49),
            "{bad}: the field is not marked:\n{text}"
        );
    }
}

#[test]
fn cycling_the_seeding_action_keeps_the_error_of_another_row() {
    let snap = loaded(false);
    let mut model = open_seeding(&snap);
    replace_field(&mut model, &snap, "abc");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(actions.is_empty(), "a change went out: {actions:?}");
    // The refusal marked the ratio field and the cursor is on it: move to the action row.
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Down);
    let pause = "Pause the torrent";
    let remove = "Remove the torrent, keep its files";
    let before = Screen::new(&model, &snap, 120, 30).text();
    let (from, to) = if before.contains(pause) {
        (pause, remove)
    } else {
        (remove, pause)
    };
    assert!(
        before.contains(from),
        "the action row is not drawn:\n{before}"
    );
    // The cycle really happens.
    let _ = press(&mut model, &snap, KeyCode::Right);
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(
        text.contains(to),
        "the action did not change:\n{before}\n{text}"
    );
    assert!(
        text.contains("The ratio must be a number from 0 to 9999."),
        "the error line of the marked field went away:\n{text}"
    );
    let screen = Screen::new(&model, &snap, 120, 30);
    let (x, y) = screen.find("abc").expect("the field was not drawn");
    assert_eq!(
        screen.fg(x, y),
        ratatui::style::Color::Rgb(0xed, 0x4a, 0x49),
        "the field is not marked:\n{text}"
    );
}

#[test]
fn toggling_the_seeding_action_keeps_the_error_of_another_row() {
    let snap = loaded(false);
    let mut model = open_seeding(&snap);
    replace_field(&mut model, &snap, "abc");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(actions.is_empty(), "a change went out: {actions:?}");
    // The refusal marked the ratio field and the cursor is on it: move to the action row.
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Down);
    let pause = "Pause the torrent";
    let remove = "Remove the torrent, keep its files";
    let before = Screen::new(&model, &snap, 120, 30).text();
    let (from, to) = if before.contains(pause) {
        (pause, remove)
    } else {
        (remove, pause)
    };
    assert!(
        before.contains(from),
        "the action row is not drawn:\n{before}"
    );
    // The toggle really happens.
    let _ = press(&mut model, &snap, KeyCode::Char(' '));
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(
        text.contains(to),
        "the action did not change:\n{before}\n{text}"
    );
    assert!(
        text.contains("The ratio must be a number from 0 to 9999."),
        "the error line of the marked field went away:\n{text}"
    );
    let screen = Screen::new(&model, &snap, 120, 30);
    let (x, y) = screen.find("abc").expect("the field was not drawn");
    assert_eq!(
        screen.fg(x, y),
        ratatui::style::Color::Rgb(0xed, 0x4a, 0x49),
        "the field is not marked:\n{text}"
    );
}

#[test]
fn seeding_form_refuses_a_bad_minutes() {
    for bad in [
        "0",
        "1.5",
        "-1",
        "525601",
        "99999999999999999999",
        "\u{663}",
    ] {
        let snap = loaded(false);
        let mut model = open_seeding(&snap);
        press(&mut model, &snap, KeyCode::Down);
        replace_field(&mut model, &snap, bad);
        let actions = model.handle_key(ctrl_s(), &snap);
        assert!(actions.is_empty(), "{bad}: a change went out: {actions:?}");
        let screen = Screen::new(&model, &snap, 120, 30);
        let text = screen.text();
        assert!(
            text.contains("The seeding time must be from 1 to 525600 minutes."),
            "{bad}: {text}"
        );
        let (x, y) = screen.find(bad).expect("the field was not drawn");
        assert_eq!(
            screen.fg(x, y),
            ratatui::style::Color::Rgb(0xed, 0x4a, 0x49),
            "{bad}: the field is not marked:\n{text}"
        );
    }
}

#[test]
fn seeding_section_shows_too_old_when_unsupported() {
    let mut snap = library();
    snap.settings = SettingsState::Unsupported;
    let mut model = open(&snap);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Down);
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(
        text.contains(
            "This server is too old to change its settings here. Update it to change them."
        ),
        "{text}"
    );
}

#[test]
fn seeding_form_sends_the_action_from_the_server() {
    let snap = with_seeding(fbtt_core::SeedingConfig {
        ratio: Some(2.5),
        minutes: None,
        action: fbtt_core::SeedAction::Remove,
    });
    let mut model = open_seeding(&snap);
    // The form holds the server's values: the ratio and the action.
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(text.contains("2.5"), "{text}");
    assert!(
        text.contains("Remove the torrent, keep its files"),
        "{text}"
    );
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        seeding_change(&actions),
        fbtt_core::SeedingConfig {
            ratio: Some(2.5),
            minutes: None,
            action: fbtt_core::SeedAction::Remove,
        }
    );
}

// ---------------------------------------------------------------------------------------------
// Connection and Privacy.

const RED: ratatui::style::Color = ratatui::style::Color::Rgb(0xed, 0x4a, 0x49);
const TOO_OLD: &str =
    "This server is too old to change its settings here. Update it to change them.";
const BAD_PORT: &str = "The port must be a number from 1 to 65535.";
const BAD_MAX: &str = "Maximum connections must be from 2 to 10000.";
const BAD_PER: &str = "Connections per torrent must be from 1 to the maximum connections.";
const BAD_SOURCE: &str = "Write a file path or an http or https address.";

/// A connection section with numbers no default has, so a test can tell loaded values apart.
fn connection_view() -> fbtt_core::ConnectionView {
    fbtt_core::ConnectionView {
        listen_port: 6881,
        port_in_use: Some(6881),
        random_port: false,
        upnp: true,
        natpmp: false,
        max_connections: 300,
        max_connections_per_torrent: 40,
        encryption: fbtt_core::Encryption::Preferred,
        incoming_off_for_proxy: false,
    }
}

fn with_connection(connection: fbtt_core::ConnectionView) -> Snapshot {
    let mut snap = loaded(false);
    if let SettingsState::Loaded(view) = &mut snap.settings {
        view.connection = connection;
    }
    snap
}

/// A privacy section with two interfaces on the machine and a blocklist file.
fn privacy_view() -> fbtt_core::PrivacyView {
    fbtt_core::PrivacyView {
        dht: true,
        pex: true,
        lsd: false,
        interface: None,
        blocklist: Some(dir("block.p2p").display().to_string()),
        forced_off: fbtt_core::ForcedOff::default(),
        interface_up: None,
        interfaces: vec!["eth0".to_string(), "wg0".to_string()],
        blocklist_state: fbtt_core::BlocklistState::default(),
    }
}

fn with_privacy(privacy: fbtt_core::PrivacyView) -> Snapshot {
    let mut snap = loaded(false);
    if let SettingsState::Loaded(view) = &mut snap.settings {
        view.connection = connection_view();
        view.privacy = privacy;
    }
    snap
}

/// The section `downs` presses below Downloads, with the cursor on its first row. Checks that the
/// heading is the one asked for, so a helper cannot pass while it stands on another section.
fn open_at(snap: &Snapshot, downs: usize, heading: &str) -> Model {
    let mut model = open(snap);
    down(&mut model, snap, downs);
    let text = Screen::new(&model, snap, 120, 40).text();
    assert!(
        text.contains(heading),
        "the section with {heading:?} is not open:\n{text}"
    );
    press(&mut model, snap, KeyCode::Tab);
    model
}

fn open_connection(snap: &Snapshot) -> Model {
    open_at(snap, 4, "Listening port")
}

fn open_privacy(snap: &Snapshot) -> Model {
    open_at(snap, 5, "Peer exchange")
}

/// Reopens Settings on the same model and goes to a section's fields.
fn reopen_at(model: &mut Model, snap: &Snapshot, downs: usize) {
    model.handle_key(letter('S'), snap);
    down(model, snap, downs);
    press(model, snap, KeyCode::Tab);
}

fn connection_change(actions: &[Action]) -> fbtt_core::ConnectionChange {
    match actions {
        [
            Action::Command(Command::Settings(SettingsCommand::Save(SettingsChange::Connection(
                change,
            )))),
        ] => change.clone(),
        other => panic!("expected one connection save, got {other:?}"),
    }
}

fn privacy_change(actions: &[Action]) -> fbtt_core::PrivacyConfig {
    match actions {
        [
            Action::Command(Command::Settings(SettingsCommand::Save(SettingsChange::Privacy(
                change,
            )))),
        ] => change.clone(),
        other => panic!("expected one privacy save, got {other:?}"),
    }
}

/// The colour of the value drawn after a label: the marker, the label padded to 32 cells, and the gap.
fn value_fg(screen: &Screen, label: &str) -> ratatui::style::Color {
    let (x, y) = screen.find(label).expect("the label was not drawn");
    screen.fg(x + 34, y)
}

#[test]
fn connection_and_privacy_are_listed_after_seeding() {
    let snap = with_privacy(privacy_view());
    let model = open(&snap);
    let lines = Screen::new(&model, &snap, 120, 40).lines();
    let row = |name: &str| {
        lines
            .iter()
            .position(|line| line.contains(&format!("  {name}")))
            .unwrap_or_else(|| panic!("{name} is not listed"))
    };
    assert!(row("Seeding") < row("Connection"));
    assert!(row("Connection") < row("Privacy"));
    open_connection(&snap);
    open_privacy(&snap);
}

#[test]
fn connection_form_sends_its_change() {
    let snap = with_connection(connection_view());
    let mut model = open_connection(&snap);
    replace_field(&mut model, &snap, "51413");
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Char(' '));
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Char(' '));
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Char(' '));
    press(&mut model, &snap, KeyCode::Down);
    replace_field(&mut model, &snap, "500");
    press(&mut model, &snap, KeyCode::Down);
    replace_field(&mut model, &snap, "80");
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Right);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("Forced"), "{text}");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        connection_change(&actions),
        fbtt_core::ConnectionChange {
            listen_port: 51413,
            random_port: true,
            upnp: false,
            natpmp: true,
            max_connections: 500,
            max_connections_per_torrent: 80,
            encryption: fbtt_core::Encryption::Forced,
        }
    );
}

#[test]
fn an_untouched_connection_form_sends_what_was_loaded() {
    let view = fbtt_core::ConnectionView {
        random_port: true,
        natpmp: true,
        encryption: fbtt_core::Encryption::Disabled,
        ..connection_view()
    };
    let snap = with_connection(view.clone());
    let mut model = open_connection(&snap);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        connection_change(&actions),
        fbtt_core::ConnectionChange {
            listen_port: view.listen_port,
            random_port: true,
            upnp: view.upnp,
            natpmp: true,
            max_connections: view.max_connections,
            max_connections_per_torrent: view.max_connections_per_torrent,
            encryption: fbtt_core::Encryption::Disabled,
        }
    );
}

#[test]
fn encryption_cycles_through_the_three_choices() {
    let snap = with_connection(connection_view());
    let mut seen = Vec::new();
    for presses in 1..=3 {
        let mut model = open_connection(&snap);
        down(&mut model, &snap, 6);
        for _ in 0..presses {
            press(&mut model, &snap, KeyCode::Right);
        }
        let actions = model.handle_key(ctrl_s(), &snap);
        seen.push(connection_change(&actions).encryption);
    }
    assert_eq!(
        seen,
        vec![
            fbtt_core::Encryption::Forced,
            fbtt_core::Encryption::Disabled,
            fbtt_core::Encryption::Preferred,
        ]
    );
}

#[test]
fn connection_form_refuses_a_bad_port() {
    let long = "9".repeat(400);
    for bad in [
        "0",
        "65536",
        "abc",
        "-1",
        "+1",
        "1.5",
        "1e3",
        "99999999999999999999",
        long.as_str(),
        "\u{663}",
        "",
    ] {
        let snap = with_connection(connection_view());
        let mut model = open_connection(&snap);
        replace_field(&mut model, &snap, bad);
        let actions = model.handle_key(ctrl_s(), &snap);
        assert!(
            actions.is_empty(),
            "{bad:?}: a change went out: {actions:?}"
        );
        let screen = Screen::new(&model, &snap, 120, 40);
        let text = screen.text();
        assert!(text.contains(BAD_PORT), "{bad:?}: {text}");
        if !bad.is_empty() {
            assert_eq!(
                value_fg(&screen, "Listening port"),
                RED,
                "{bad:?}: the port is not marked:\n{text}"
            );
        }
    }
}

#[test]
fn connection_form_refuses_bad_limits() {
    let long = "9".repeat(400);
    for bad in [
        "1",
        "10001",
        "abc",
        "+5",
        "1e3",
        "2.5",
        "-3",
        long.as_str(),
        "\u{663}",
        "",
    ] {
        let snap = with_connection(connection_view());
        let mut model = open_connection(&snap);
        down(&mut model, &snap, 4);
        replace_field(&mut model, &snap, bad);
        let actions = model.handle_key(ctrl_s(), &snap);
        assert!(
            actions.is_empty(),
            "{bad:?}: a change went out: {actions:?}"
        );
        let screen = Screen::new(&model, &snap, 120, 40);
        let text = screen.text();
        assert!(text.contains(BAD_MAX), "{bad:?}: {text}");
        if !bad.is_empty() {
            assert_eq!(value_fg(&screen, "Maximum connections "), RED, "{bad:?}");
        }
    }
    // The per-torrent limit: 0, above the maximum (300), and text that is not a plain number.
    for bad in ["0", "301", "abc", "+5", "1e1", long.as_str(), "\u{663}", ""] {
        let snap = with_connection(connection_view());
        let mut model = open_connection(&snap);
        down(&mut model, &snap, 5);
        replace_field(&mut model, &snap, bad);
        let actions = model.handle_key(ctrl_s(), &snap);
        assert!(
            actions.is_empty(),
            "{bad:?}: a change went out: {actions:?}"
        );
        let screen = Screen::new(&model, &snap, 120, 40);
        let text = screen.text();
        assert!(text.contains(BAD_PER), "{bad:?}: {text}");
        if !bad.is_empty() {
            assert_eq!(
                value_fg(&screen, "Maximum connections per torrent"),
                RED,
                "{bad:?}"
            );
        }
    }
}

#[test]
fn connection_form_accepts_plain_numbers() {
    for (port, max, per, want) in [
        ("1", "2", "1", (1, 2, 1)),
        ("007", "0050", "007", (7, 50, 7)),
        ("65535", "10000", "10000", (65535, 10000, 10000)),
    ] {
        let snap = with_connection(connection_view());
        let mut model = open_connection(&snap);
        replace_field(&mut model, &snap, port);
        down(&mut model, &snap, 4);
        replace_field(&mut model, &snap, max);
        press(&mut model, &snap, KeyCode::Down);
        replace_field(&mut model, &snap, per);
        let actions = model.handle_key(ctrl_s(), &snap);
        let change = connection_change(&actions);
        assert_eq!(
            (
                change.listen_port,
                change.max_connections,
                change.max_connections_per_torrent
            ),
            want,
            "{port} {max} {per}"
        );
    }
}

#[test]
fn a_mark_is_cleared_only_by_editing_its_own_row() {
    let snap = with_connection(connection_view());
    let mut model = open_connection(&snap);
    replace_field(&mut model, &snap, "0");
    assert!(model.handle_key(ctrl_s(), &snap).is_empty());
    // A switch flipped elsewhere leaves the port red.
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Char(' '));
    down(&mut model, &snap, 5);
    press(&mut model, &snap, KeyCode::Right);
    let screen = Screen::new(&model, &snap, 120, 40);
    assert_eq!(value_fg(&screen, "Listening port"), RED);
    // Typing into the port takes it away.
    for _ in 0..6 {
        press(&mut model, &snap, KeyCode::Up);
    }
    replace_field(&mut model, &snap, "1");
    let screen = Screen::new(&model, &snap, 120, 40);
    assert_ne!(value_fg(&screen, "Listening port"), RED);
}

#[test]
fn connection_form_asks_before_leaving_with_changes() {
    let snap = with_connection(connection_view());
    let mut model = open_connection(&snap);
    replace_field(&mut model, &snap, "7777");
    assert!(press(&mut model, &snap, KeyCode::Esc).is_empty());
    assert!(model.settings.is_some(), "Esc left with unsaved changes");
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("You have unsaved changes in Connection."),
        "{text}"
    );
    assert!(model.handle_key(letter('d'), &snap).is_empty());
    assert!(model.settings.is_none());
    reopen_at(&mut model, &snap, 4);
    let screen = Screen::new(&model, &snap, 120, 40);
    let text = screen.text();
    assert!(text.contains("Listening port"), "{text}");
    assert!(
        screen.find("6881").is_some() && screen.find("7777").is_none(),
        "{text}"
    );

    // Discarded on the way to another section, the screen stays up and the form holds the loaded
    // values again when it comes back.
    replace_field(&mut model, &snap, "7777");
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Up);
    assert!(model.handle_key(letter('d'), &snap).is_empty());
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(connection_change(&actions).listen_port, 6881);
}

#[test]
fn connection_form_is_clean_after_a_save() {
    let snap = with_connection(connection_view());
    let mut model = open_connection(&snap);
    replace_field(&mut model, &snap, "7777");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(connection_change(&actions).listen_port, 7777);
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    press(&mut model, &snap, KeyCode::Esc);
    assert!(
        model.settings.is_none(),
        "Esc asked about changes after a save"
    );
}

#[test]
fn a_refused_connection_save_keeps_what_was_typed() {
    let snap = with_connection(connection_view());
    let mut model = open_connection(&snap);
    replace_field(&mut model, &snap, "7777");
    let _ = model.handle_key(ctrl_s(), &snap);
    let line = "Can't listen on port 7777: address in use";
    let _ = model.push_notice(Notice::Error(line.to_string()), Instant::now());
    let screen = Screen::new(&model, &snap, 120, 40);
    let text = screen.text();
    assert!(text.contains(line), "{text}");
    assert!(screen.find("7777").is_some(), "{text}");
    assert!(is_dirty(&mut model, &snap));
}

#[test]
fn a_connection_save_that_stands_unapplied_is_saved() {
    let snap = with_connection(connection_view());
    let mut model = open_connection(&snap);
    replace_field(&mut model, &snap, "7777");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(connection_change(&actions).listen_port, 7777);
    let line = fbtt_core::interfaces::saved_not_applied("no address");
    let _ = model.push_notice(Notice::Error(line), Instant::now());
    let text = Screen::new(&model, &snap, 200, 40).text();
    assert!(
        text.contains("Saved, but the engine could not apply it yet"),
        "{text}"
    );
    assert!(
        !is_dirty(&mut model, &snap),
        "a save that stands was left unsaved"
    );
}

#[test]
fn a_privacy_save_that_stands_keeps_the_screen_open_with_its_line() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    press(&mut model, &snap, KeyCode::Char(' '));
    press(&mut model, &snap, KeyCode::Esc);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("You have unsaved changes in Privacy."),
        "{text}"
    );
    let actions = model.handle_key(letter('s'), &snap);
    assert!(!privacy_change(&actions).dht);
    let _ = model.push_notice(
        Notice::Error(fbtt_core::interfaces::saved_partly("pex")),
        Instant::now(),
    );
    assert!(model.settings.is_some(), "the screen closed over the line");
    let text = Screen::new(&model, &snap, 200, 40).text();
    assert!(
        text.contains("Saved and bound, but the engine did not take all of it: pex"),
        "{text}"
    );
    assert!(!text.contains("You have unsaved changes"), "{text}");
    press(&mut model, &snap, KeyCode::Esc);
    assert!(
        model.settings.is_none(),
        "Esc asked about changes after a save that stands"
    );
}

#[test]
fn the_port_in_use_line_and_the_proxy_note_are_drawn() {
    let note = "While a proxy is set, incoming connections and port forwarding are off.";
    let snap = with_connection(connection_view());
    let model = open_connection(&snap);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(!text.contains("Port in use now"), "{text}");
    assert!(!text.contains("While a proxy is set"), "{text}");

    let snap = with_connection(fbtt_core::ConnectionView {
        port_in_use: Some(51234),
        incoming_off_for_proxy: true,
        ..connection_view()
    });
    let model = open_connection(&snap);
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(text.contains("Port in use now: 51234"), "{text}");
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains(note), "{text}");
}

#[test]
fn connection_and_privacy_show_too_old_when_unsupported() {
    let mut snap = library();
    snap.settings = SettingsState::Unsupported;
    for (downs, name) in [(4, "> Connection"), (5, "> Privacy")] {
        let mut model = open(&snap);
        down(&mut model, &snap, downs);
        let text = Screen::new(&model, &snap, 120, 40).text();
        assert!(text.contains(name), "{name} is not open: {text}");
        assert!(text.contains(TOO_OLD), "{downs}: {text}");
        assert!(!is_dirty(&mut model, &snap));
    }
}

#[test]
fn a_too_old_answer_hides_only_that_section_and_leaves_nothing_unsaved() {
    // Connection answered 404: that section says so and has nothing unsaved; Privacy still works.
    let snap = with_privacy(privacy_view());
    let mut model = open_connection(&snap);
    replace_field(&mut model, &snap, "7777");
    let _ = model.handle_key(ctrl_s(), &snap);
    let _ = model.push_notice(Notice::Error(TOO_OLD.to_string()), Instant::now());
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains(TOO_OLD), "{text}");
    assert!(!text.contains("Listening port"), "{text}");
    assert!(!is_dirty(&mut model, &snap), "a too-old section is dirty");
    // Esc left; open again on the same model and go to Privacy.
    reopen_at(&mut model, &snap, 5);
    let actions = model.handle_key(ctrl_s(), &snap);
    privacy_change(&actions);

    // And the other way around.
    let mut model = open_privacy(&snap);
    press(&mut model, &snap, KeyCode::Char(' '));
    let _ = model.handle_key(ctrl_s(), &snap);
    let _ = model.push_notice(Notice::Error(TOO_OLD.to_string()), Instant::now());
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains(TOO_OLD) && !text.contains("Peer exchange"),
        "{text}"
    );
    assert!(!is_dirty(&mut model, &snap));
    reopen_at(&mut model, &snap, 4);
    let actions = model.handle_key(ctrl_s(), &snap);
    connection_change(&actions);
}

#[test]
fn privacy_form_sends_its_change() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    press(&mut model, &snap, KeyCode::Char(' '));
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Char(' '));
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Char(' '));
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Right);
    press(&mut model, &snap, KeyCode::Right);
    press(&mut model, &snap, KeyCode::Down);
    let source = "https://lists.example/level1.gz";
    replace_field(&mut model, &snap, source);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        privacy_change(&actions),
        fbtt_core::PrivacyConfig {
            dht: false,
            pex: false,
            lsd: true,
            interface: Some("wg0".to_string()),
            blocklist: Some(source.to_string()),
        }
    );
}

#[test]
fn an_untouched_privacy_form_sends_what_was_loaded() {
    let view = fbtt_core::PrivacyView {
        interface: Some("eth0".to_string()),
        interface_up: Some(true),
        ..privacy_view()
    };
    let snap = with_privacy(view.clone());
    let mut model = open_privacy(&snap);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        privacy_change(&actions),
        fbtt_core::PrivacyConfig {
            dht: view.dht,
            pex: view.pex,
            lsd: view.lsd,
            interface: view.interface,
            blocklist: view.blocklist,
        }
    );
}

#[test]
fn a_privacy_change_carries_every_field() {
    let view = fbtt_core::PrivacyView {
        dht: false,
        pex: true,
        lsd: true,
        interface: Some("eth0".to_string()),
        interface_up: Some(true),
        ..privacy_view()
    };
    let snap = with_privacy(view.clone());
    let mut model = open_privacy(&snap);
    // Only the DHT switch is flipped.
    press(&mut model, &snap, KeyCode::Char(' '));
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        privacy_change(&actions),
        fbtt_core::PrivacyConfig {
            dht: true,
            pex: true,
            lsd: true,
            interface: Some("eth0".to_string()),
            blocklist: view.blocklist,
        }
    );
    // Clearing the blocklist field sends no source and keeps the rest.
    let mut model = open_privacy(&snap);
    down(&mut model, &snap, 4);
    replace_field(&mut model, &snap, "");
    let actions = model.handle_key(ctrl_s(), &snap);
    let change = privacy_change(&actions);
    assert_eq!(change.blocklist, None);
    assert_eq!(change.interface, Some("eth0".to_string()));
    assert!(!change.dht && change.pex && change.lsd);
}

#[test]
fn the_interface_row_offers_any_and_the_names() {
    let snap = with_privacy(privacy_view());
    let mut seen = Vec::new();
    for presses in 1..=3 {
        let mut model = open_privacy(&snap);
        down(&mut model, &snap, 3);
        for _ in 0..presses {
            press(&mut model, &snap, KeyCode::Right);
        }
        let actions = model.handle_key(ctrl_s(), &snap);
        seen.push(privacy_change(&actions).interface);
    }
    assert_eq!(
        seen,
        vec![Some("eth0".to_string()), Some("wg0".to_string()), None]
    );
    let model = open_privacy(&snap);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("Network interface") && text.contains(" Any "),
        "{text}"
    );
}

#[test]
fn the_away_interface_stays_selected() {
    let snap = with_privacy(fbtt_core::PrivacyView {
        interface: Some("tun9".to_string()),
        interface_up: Some(false),
        interfaces: vec!["eth0".to_string()],
        ..privacy_view()
    });
    let mut model = open_privacy(&snap);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains(" tun9 "), "{text}");
    // Saved untouched, the binding stays.
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(privacy_change(&actions).interface, Some("tun9".to_string()));
    // It is one of the choices: Any, eth0, then the away one again.
    let mut seen = Vec::new();
    for presses in 1..=3 {
        let mut model = open_privacy(&snap);
        down(&mut model, &snap, 3);
        for _ in 0..presses {
            press(&mut model, &snap, KeyCode::Right);
        }
        let actions = model.handle_key(ctrl_s(), &snap);
        seen.push(privacy_change(&actions).interface);
    }
    assert_eq!(
        seen,
        vec![None, Some("eth0".to_string()), Some("tun9".to_string())]
    );
}

#[test]
fn a_forced_off_switch_cannot_be_toggled_and_says_why() {
    let mut snap = with_privacy(fbtt_core::PrivacyView {
        forced_off: fbtt_core::ForcedOff {
            dht: true,
            pex: false,
            lsd: false,
        },
        ..privacy_view()
    });
    if let SettingsState::Loaded(view) = &mut snap.settings {
        view.proxy = proxy_view(PasswordStorage::ConfigFile);
    }
    // A SOCKS5 proxy keeps the DHT off only when it does not relay UDP.
    snap.proxy = ProxyHealth::UdpNotRelayed;
    let mut model = open_privacy(&snap);
    let screen = Screen::new(&model, &snap, 120, 40);
    let text = screen.text();
    let (_, y) = screen.find("DHT").expect("the DHT row");
    let line = &screen.lines()[y];
    assert!(line.contains("[ ]"), "a forced-off switch shows on: {line}");
    assert!(text.contains("Off while a proxy is set"), "{text}");
    // Space on it changes nothing: the stored value goes out as it was, and the form is clean.
    press(&mut model, &snap, KeyCode::Char(' '));
    assert!(!is_dirty(&mut model, &snap), "a forced switch was toggled");
    // Not dirty, so Esc left: open it again on the same model.
    reopen_at(&mut model, &snap, 5);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(privacy_change(&actions).dht);
    // PEX beside it is not forced and still flips.
    let mut model = open_privacy(&snap);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Char(' '));
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(!privacy_change(&actions).pex);
}

#[test]
fn a_forced_off_switch_without_a_proxy_does_not_claim_one() {
    // `serve --offline` or an interface binding: no proxy is set, so the line must not say there is.
    let snap = with_privacy(fbtt_core::PrivacyView {
        forced_off: fbtt_core::ForcedOff {
            dht: true,
            pex: false,
            lsd: false,
        },
        ..privacy_view()
    });
    let mut model = open_privacy(&snap);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(!text.contains("proxy"), "{text}");
    press(&mut model, &snap, KeyCode::Char(' '));
    assert!(!is_dirty(&mut model, &snap), "a forced switch was toggled");
}

#[test]
fn update_now_sends_the_command() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    // An edit that is not saved by Update now.
    press(&mut model, &snap, KeyCode::Char(' '));
    down(&mut model, &snap, 5);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("Update now"), "{text}");
    let actions = press(&mut model, &snap, KeyCode::Enter);
    assert_eq!(actions, vec![Action::Command(Command::UpdateBlocklist)]);
    // The form still has its unsaved switch, and a save goes out at once.
    assert!(is_dirty(&mut model, &snap));
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(!privacy_change(&actions).dht);
}

#[test]
fn the_waiting_interface_line_is_drawn() {
    let snap = with_privacy(fbtt_core::PrivacyView {
        interface: Some("wg0".to_string()),
        interface_up: Some(false),
        ..privacy_view()
    });
    let model = open_privacy(&snap);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("Waiting for wg0: no traffic until it is back"),
        "{text}"
    );
    let snap = with_privacy(fbtt_core::PrivacyView {
        interface: Some("wg0".to_string()),
        interface_up: Some(true),
        ..privacy_view()
    });
    let model = open_privacy(&snap);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(!text.contains("Waiting for"), "{text}");
}

#[test]
fn the_blocklist_counts_and_problem_are_drawn_safely() {
    let snap = with_privacy(fbtt_core::PrivacyView {
        blocklist_state: fbtt_core::BlocklistState {
            ranges: 1200,
            skipped: 3,
            updated_unix: Some(1_764_590_400),
            problem: Some("Can't load the blocklist: \u{1b}[31mtimed   out".to_string()),
        },
        interfaces: vec!["eth\u{1b}[0m0".to_string()],
        ..privacy_view()
    });
    let mut model = open_privacy(&snap);
    down(&mut model, &snap, 3);
    press(&mut model, &snap, KeyCode::Right);
    let text = Screen::new(&model, &snap, 140, 40).text();
    assert!(text.contains("1200 ranges blocked"), "{text}");
    assert!(text.contains("3 lines skipped"), "{text}");
    assert!(text.contains("2025-12-01 12:00 UTC"), "{text}");
    assert!(
        text.contains("Can't load the blocklist: [31mtimed out"),
        "{text}"
    );
    assert!(!text.contains('\u{1b}'), "a control character was drawn");
}

#[test]
fn a_bad_blocklist_source_is_refused() {
    for bad in [
        "relative/list.p2p",
        "ftp://lists.example/x",
        "https://user:pw@lists.example/x",
    ] {
        let snap = with_privacy(privacy_view());
        let mut model = open_privacy(&snap);
        down(&mut model, &snap, 4);
        replace_field(&mut model, &snap, bad);
        let actions = model.handle_key(ctrl_s(), &snap);
        assert!(actions.is_empty(), "{bad}: a change went out: {actions:?}");
        let screen = Screen::new(&model, &snap, 140, 40);
        let text = screen.text();
        assert!(text.contains(BAD_SOURCE), "{bad}: {text}");
        assert_eq!(value_fg(&screen, "File or web address"), RED, "{bad}");
    }
}

#[test]
fn privacy_form_asks_before_leaving_with_changes() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    press(&mut model, &snap, KeyCode::Char(' '));
    assert!(press(&mut model, &snap, KeyCode::Esc).is_empty());
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("You have unsaved changes in Privacy."),
        "{text}"
    );
    assert!(model.handle_key(letter('d'), &snap).is_empty());
    assert!(model.settings.is_none());
    reopen_at(&mut model, &snap, 5);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(privacy_change(&actions).dht, "discard did not restore DHT");

    // Discarded on the way to another section, without leaving the screen.
    let mut model = open_privacy(&snap);
    press(&mut model, &snap, KeyCode::Char(' '));
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Up);
    assert!(model.handle_key(letter('d'), &snap).is_empty());
    assert!(model.settings.is_some());
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(
        privacy_change(&actions).dht,
        "discard did not restore DHT on the open screen"
    );
}

#[test]
fn privacy_form_is_clean_after_a_save() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    press(&mut model, &snap, KeyCode::Char(' '));
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(!privacy_change(&actions).dht);
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    press(&mut model, &snap, KeyCode::Esc);
    assert!(
        model.settings.is_none(),
        "Esc asked about changes after a save"
    );
}

#[test]
fn an_open_form_follows_what_the_engine_says() {
    // The saved values stay the same; only what the engine reports moves, as after Update now.
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    let newer = with_privacy(fbtt_core::PrivacyView {
        interface_up: Some(false),
        interface: None,
        blocklist_state: fbtt_core::BlocklistState {
            ranges: 77,
            skipped: 0,
            updated_unix: Some(0),
            problem: None,
        },
        forced_off: fbtt_core::ForcedOff {
            dht: true,
            pex: false,
            lsd: false,
        },
        ..privacy_view()
    });
    model.sync_selection(&newer);
    let text = Screen::new(&model, &newer, 140, 40).text();
    assert!(text.contains("77 ranges blocked"), "{text}");
    assert!(text.contains("Off for this run"), "{text}");
    // The same while something is typed: a toggled switch, a chosen interface and a typed source,
    // with the cursor left on the blocklist field.
    press(&mut model, &newer, KeyCode::Down);
    press(&mut model, &newer, KeyCode::Char(' '));
    down(&mut model, &newer, 2);
    press(&mut model, &newer, KeyCode::Right);
    press(&mut model, &newer, KeyCode::Down);
    let typed = "https://lists.example/typed.gz";
    replace_field(&mut model, &newer, typed);
    let newest = with_privacy(fbtt_core::PrivacyView {
        blocklist_state: fbtt_core::BlocklistState {
            ranges: 88,
            ..Default::default()
        },
        ..privacy_view()
    });
    model.sync_selection(&newest);
    let screen = Screen::new(&model, &newest, 140, 40);
    let text = screen.text();
    assert!(text.contains("88 ranges blocked"), "{text}");
    let (_, y) = screen
        .find("File or web address")
        .expect("the blocklist row");
    assert!(
        screen.lines()[y].contains("> File or web address"),
        "the cursor moved off the blocklist row:\n{text}"
    );
    assert!(
        text.contains(" eth0 "),
        "the chosen interface is gone:\n{text}"
    );
    assert!(text.contains(typed), "the typed source is gone:\n{text}");
    let actions = model.handle_key(ctrl_s(), &newest);
    let change = privacy_change(&actions);
    assert!(!change.pex, "the toggled switch was reset");
    assert!(change.dht, "a switch nobody touched moved");
    assert_eq!(change.interface, Some("eth0".to_string()));
    assert_eq!(change.blocklist.as_deref(), Some(typed));

    let snap = with_connection(connection_view());
    let mut model = open_connection(&snap);
    let newer = with_connection(fbtt_core::ConnectionView {
        port_in_use: Some(50001),
        incoming_off_for_proxy: true,
        ..connection_view()
    });
    model.sync_selection(&newer);
    let text = Screen::new(&model, &newer, 160, 40).text();
    assert!(text.contains("Port in use now: 50001"), "{text}");
    assert!(text.contains("While a proxy is set"), "{text}");
}

/// The privacy section with one switch forced off, behind a proxy of `kind` doing `health`, with
/// `interface` saved; the text drawn beside that switch.
fn forced_line(row: &str, kind: ProxyType, health: ProxyHealth, interface: Option<&str>) -> String {
    let forced = fbtt_core::ForcedOff {
        dht: row == "DHT",
        pex: row == "Peer exchange",
        lsd: row == "Local peer discovery",
    };
    let mut snap = with_privacy(fbtt_core::PrivacyView {
        dht: true,
        pex: true,
        lsd: true,
        forced_off: forced,
        interface: interface.map(str::to_string),
        interface_up: interface.map(|_| true),
        ..privacy_view()
    });
    if let SettingsState::Loaded(view) = &mut snap.settings {
        view.proxy = ProxyView {
            kind,
            ..proxy_view(PasswordStorage::ConfigFile)
        };
    }
    snap.proxy = health;
    let model = open_privacy(&snap);
    let screen = Screen::new(&model, &snap, 140, 40);
    let (_, y) = screen.find(row).expect("the switch row");
    screen.lines()[y].clone()
}

#[test]
fn the_forced_off_reason_names_what_forced_it() {
    const PROXY: &str = "Off while a proxy is set";
    const INTERFACE: &str = "Off while a network interface is set";
    const RUN: &str = "Off for this run";
    // Peer exchange is never the proxy's doing.
    let line = forced_line("Peer exchange", ProxyType::Http, ProxyHealth::Ok, None);
    assert!(line.contains(RUN) && !line.contains(PROXY), "{line}");
    // The DHT: an HTTP proxy turns it off.
    let line = forced_line("DHT", ProxyType::Http, ProxyHealth::Ok, None);
    assert!(line.contains(PROXY), "{line}");
    // A SOCKS5 proxy that does not relay UDP turns it off.
    let line = forced_line("DHT", ProxyType::Socks5, ProxyHealth::UdpNotRelayed, None);
    assert!(line.contains(PROXY), "{line}");
    // A SOCKS5 proxy that relays UDP does not: something else did.
    let line = forced_line("DHT", ProxyType::Socks5, ProxyHealth::Ok, None);
    assert!(line.contains(RUN) && !line.contains(PROXY), "{line}");
    // Local peer discovery: any proxy turns it off, before an interface would.
    let line = forced_line(
        "Local peer discovery",
        ProxyType::Socks5,
        ProxyHealth::Ok,
        Some("eth0"),
    );
    assert!(line.contains(PROXY), "{line}");
    // No proxy, an interface saved: the interface.
    let line = forced_line(
        "Local peer discovery",
        ProxyType::None,
        ProxyHealth::Off,
        Some("eth0"),
    );
    assert!(line.contains(INTERFACE), "{line}");
    // Neither: this run.
    let line = forced_line(
        "Local peer discovery",
        ProxyType::None,
        ProxyHealth::Off,
        None,
    );
    assert!(
        line.contains(RUN) && !line.contains(PROXY) && !line.contains(INTERFACE),
        "{line}"
    );
}

#[test]
fn update_now_does_nothing_while_a_save_is_out() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    press(&mut model, &snap, KeyCode::Char(' '));
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(!privacy_change(&actions).dht);
    down(&mut model, &snap, 5);
    assert!(
        press(&mut model, &snap, KeyCode::Enter).is_empty(),
        "Enter sent Update now while a save was out"
    );
    assert!(
        press(&mut model, &snap, KeyCode::Char(' ')).is_empty(),
        "Space sent Update now while a save was out"
    );
    // Once the save is answered, Update now goes out again.
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    let actions = press(&mut model, &snap, KeyCode::Enter);
    assert_eq!(actions, vec![Action::Command(Command::UpdateBlocklist)]);
}

#[test]
fn a_too_old_update_does_not_hide_the_section() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    // Two edits: the DHT switch and the blocklist source.
    press(&mut model, &snap, KeyCode::Char(' '));
    down(&mut model, &snap, 4);
    let source = "https://lists.example/typed.gz";
    replace_field(&mut model, &snap, source);
    press(&mut model, &snap, KeyCode::Down);
    let actions = press(&mut model, &snap, KeyCode::Enter);
    assert_eq!(actions, vec![Action::Command(Command::UpdateBlocklist)]);
    let _ = model.push_notice(Notice::Error(TOO_OLD.to_string()), Instant::now());
    let text = Screen::new(&model, &snap, 140, 40).text();
    assert!(
        text.contains(TOO_OLD),
        "the update's line is not shown:\n{text}"
    );
    assert!(
        text.contains("Peer exchange") && text.contains("Update now"),
        "the section was hidden:\n{text}"
    );
    assert!(is_dirty(&mut model, &snap), "the edits were discarded");
    let actions = model.handle_key(ctrl_s(), &snap);
    let change = privacy_change(&actions);
    assert!(!change.dht, "the DHT edit was lost");
    assert_eq!(change.blocklist.as_deref(), Some(source));
}

#[test]
fn a_too_old_marked_update_does_not_hide_the_section() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    // Two edits: the DHT switch and the blocklist source.
    press(&mut model, &snap, KeyCode::Char(' '));
    down(&mut model, &snap, 4);
    let source = "https://lists.example/typed.gz";
    replace_field(&mut model, &snap, source);
    press(&mut model, &snap, KeyCode::Down);
    let actions = press(&mut model, &snap, KeyCode::Enter);
    assert_eq!(actions, vec![Action::Command(Command::UpdateBlocklist)]);
    let line = fbtt_core::blocklist::update_failed(TOO_OLD);
    let _ = model.push_notice(Notice::Error(line.clone()), Instant::now());
    let text = Screen::new(&model, &snap, 140, 40).text();
    assert!(
        text.contains(&line),
        "the update's line is not shown:\n{text}"
    );
    assert!(
        text.contains("Peer exchange") && text.contains("Update now"),
        "the section was hidden:\n{text}"
    );
    assert!(is_dirty(&mut model, &snap), "the edits were discarded");
    let actions = model.handle_key(ctrl_s(), &snap);
    let change = privacy_change(&actions);
    assert!(!change.dht, "the DHT edit was lost");
    assert_eq!(change.blocklist.as_deref(), Some(source));
}

#[test]
fn a_failed_update_shows_its_error() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    down(&mut model, &snap, 5);
    let actions = press(&mut model, &snap, KeyCode::Char(' '));
    assert_eq!(actions, vec![Action::Command(Command::UpdateBlocklist)]);
    let line = "Can't reach the server.";
    let _ = model.push_notice(Notice::Error(line.to_string()), Instant::now());
    let screen = Screen::new(&model, &snap, 140, 40);
    let (x, y) = screen.find(line).expect("the update's error is not shown");
    assert_eq!(screen.fg(x, y), RED);
    assert!(screen.text().contains("Peer exchange"));
}

#[test]
fn an_update_that_went_through_is_not_waited_on() {
    // A load that works answers with no notice, only with a new blocklist state: a refusal after
    // that is the save's.
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    press(&mut model, &snap, KeyCode::Char(' '));
    down(&mut model, &snap, 5);
    let actions = press(&mut model, &snap, KeyCode::Enter);
    assert_eq!(actions, vec![Action::Command(Command::UpdateBlocklist)]);
    let loaded = with_privacy(fbtt_core::PrivacyView {
        blocklist_state: fbtt_core::BlocklistState {
            ranges: 5,
            skipped: 0,
            updated_unix: Some(1_764_590_400),
            problem: None,
        },
        ..privacy_view()
    });
    model.sync_selection(&loaded);
    let actions = model.handle_key(ctrl_s(), &loaded);
    assert!(!privacy_change(&actions).dht);
    let _ = model.push_notice(
        Notice::Error("The server refused it.".to_string()),
        Instant::now(),
    );
    // The refusal answered the save, so another save goes out.
    let actions = model.handle_key(ctrl_s(), &loaded);
    assert!(
        !privacy_change(&actions).dht,
        "the save was still waiting: the refusal was taken for the update's"
    );
}

#[test]
fn seeding_is_not_dirty_after_a_too_old_save() {
    let snap = loaded(false);
    let mut model = open_seeding(&snap);
    replace_field(&mut model, &snap, "3");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(seeding_change(&actions).ratio, Some(3.0));
    let _ = model.push_notice(Notice::Error(TOO_OLD.to_string()), Instant::now());
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains(TOO_OLD), "{text}");
    assert!(
        !text.contains("Stop seeding at ratio"),
        "the fields are still shown:\n{text}"
    );
    assert!(!is_dirty(&mut model, &snap), "a too-old Seeding is dirty");
}

/// The privacy section open with `wg0` chosen (two presses of Right from `Any`), so the form is dirty.
fn wg0_chosen(snap: &Snapshot) -> Model {
    let mut model = open_privacy(snap);
    down(&mut model, snap, 3);
    press(&mut model, snap, KeyCode::Right);
    press(&mut model, snap, KeyCode::Right);
    let text = Screen::new(&model, snap, 140, 40).text();
    assert!(text.contains(" wg0 "), "{text}");
    model
}

#[test]
fn a_changed_interface_list_keeps_the_chosen_name() {
    let snap = with_privacy(privacy_view());
    let mut model = wg0_chosen(&snap);
    // eth0 goes; names appear before and after wg0.
    let moved = with_privacy(fbtt_core::PrivacyView {
        interfaces: vec!["aa0".to_string(), "wg0".to_string(), "zz9".to_string()],
        ..privacy_view()
    });
    model.sync_selection(&moved);
    let text = Screen::new(&model, &moved, 140, 40).text();
    assert!(text.contains(" wg0 "), "the choice moved:\n{text}");
    let actions = model.handle_key(ctrl_s(), &moved);
    assert_eq!(privacy_change(&actions).interface, Some("wg0".to_string()));
}

#[test]
fn a_chosen_interface_that_leaves_the_list_stays_chosen() {
    let snap = with_privacy(privacy_view());
    let mut model = wg0_chosen(&snap);
    let gone = with_privacy(fbtt_core::PrivacyView {
        interfaces: vec!["eth0".to_string()],
        ..privacy_view()
    });
    model.sync_selection(&gone);
    let text = Screen::new(&model, &gone, 140, 40).text();
    assert!(
        text.contains(" wg0 "),
        "the away choice was dropped:\n{text}"
    );
    let actions = model.handle_key(ctrl_s(), &gone);
    assert_eq!(privacy_change(&actions).interface, Some("wg0".to_string()));
}

/// Draws the whole UI into a `width` by `height` area that does not start at the terminal's corner,
/// and checks that it is drawn where the area is and that no cell outside the area was touched. The
/// frame's buffer clips to the area, so what this catches is drawing placed by the terminal's corner
/// rather than the area's (it is then cut away), and any panic.
fn draw_inside(model: &Model, snap: &Snapshot, width: u16, height: u16) {
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use ratatui::{Terminal, TerminalOptions, Viewport};
    let area = Rect::new(4, 3, width, height);
    let backend = TestBackend::new(width + 9, height + 7);
    let mut terminal = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )
    .expect("a test terminal");
    terminal
        .draw(|frame| fbtt_tui::draw(frame, model, snap))
        .expect("a drawn frame");
    let buffer = terminal.backend().buffer();
    let top: String = (area.x..area.x + width)
        .map(|x| buffer[(x, area.y)].symbol().to_string())
        .collect();
    assert!(
        top.starts_with(" Settings"),
        "the title is not on the area's first row at {width}x{height}: {top:?}"
    );
    let blank = ratatui::buffer::Cell::default();
    for y in 0..buffer.area().height {
        for x in 0..buffer.area().width {
            if area.contains(ratatui::layout::Position::new(x, y)) {
                continue;
            }
            assert_eq!(
                buffer[(x, y)],
                blank,
                "a cell outside the {width}x{height} area was drawn at {x},{y}"
            );
        }
    }
}

#[test]
fn the_privacy_section_draws_in_small_and_crowded_terminals() {
    let many: Vec<String> = (0..500).map(|n| format!("if{n}")).collect();
    let long = "n".repeat(200);
    let views = [
        fbtt_core::PrivacyView {
            interface: Some("if250".to_string()),
            interface_up: Some(true),
            interfaces: many,
            ..privacy_view()
        },
        fbtt_core::PrivacyView {
            interface: None,
            interfaces: Vec::new(),
            ..privacy_view()
        },
        fbtt_core::PrivacyView {
            interface: Some(long.clone()),
            interface_up: Some(false),
            interfaces: vec![long.clone()],
            forced_off: fbtt_core::ForcedOff {
                dht: true,
                pex: true,
                lsd: true,
            },
            ..privacy_view()
        },
    ];
    for view in views {
        let snap = with_privacy(view);
        let mut model = open_privacy(&snap);
        // Every row of the section in turn, at every size, plus one press of Right on the interface.
        for row in 0..7 {
            if row == 3 {
                press(&mut model, &snap, KeyCode::Right);
            }
            for width in [30, 60] {
                draw_inside(&model, &snap, width, 10);
            }
            press(&mut model, &snap, KeyCode::Down);
        }
    }
}

/// The key line at the bottom of the screen.
fn footer(model: &Model, snap: &Snapshot) -> String {
    let screen = Screen::new(model, snap, 140, 40);
    screen.lines().last().cloned().unwrap_or_default()
}

#[test]
fn the_footer_names_the_keys_of_the_row() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    down(&mut model, &snap, 3);
    let line = footer(&model, &snap);
    assert!(line.contains("Left/Right choose"), "interface row: {line}");
    assert!(!line.contains("Enter edit"), "interface row: {line}");
    press(&mut model, &snap, KeyCode::Down);
    let line = footer(&model, &snap);
    assert!(line.contains("Enter edit"), "blocklist row: {line}");
    assert!(!line.contains("Left/Right"), "blocklist row: {line}");
    press(&mut model, &snap, KeyCode::Down);
    let line = footer(&model, &snap);
    assert!(line.contains("Enter update now"), "Update now row: {line}");
    // The other choice rows say the same: the encryption policy and the proxy type.
    let snap = with_connection(connection_view());
    let mut model = open_connection(&snap);
    down(&mut model, &snap, 6);
    let text = Screen::new(&model, &snap, 140, 40).text();
    assert!(text.contains("> Encryption"), "{text}");
    let line = footer(&model, &snap);
    assert!(line.contains("Left/Right choose"), "encryption row: {line}");
}

#[test]
fn the_blocklist_source_is_trimmed() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    down(&mut model, &snap, 4);
    replace_field(&mut model, &snap, "  https://lists.example/level1.gz  ");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        privacy_change(&actions).blocklist.as_deref(),
        Some("https://lists.example/level1.gz")
    );
    // Nothing but spaces is no blocklist, not a refusal.
    let mut model = open_privacy(&snap);
    down(&mut model, &snap, 4);
    replace_field(&mut model, &snap, "   ");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(privacy_change(&actions).blocklist, None);
}

#[test]
fn a_silent_update_stops_being_waited_on_after_the_timeout() {
    // The update went through with no notice and left the blocklist state as it was.
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    press(&mut model, &snap, KeyCode::Char(' '));
    down(&mut model, &snap, 5);
    let actions = press(&mut model, &snap, KeyCode::Enter);
    assert_eq!(actions, vec![Action::Command(Command::UpdateBlocklist)]);
    let start = Instant::now();
    model.tick(start);
    model.tick(start + std::time::Duration::from_secs(10));
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(!privacy_change(&actions).dht);
    let line = "The server refused it.";
    let _ = model.push_notice(
        Notice::Error(line.to_string()),
        start + std::time::Duration::from_secs(11),
    );
    // A tick past the save's own timeout: had the save still been waiting, the line would go.
    model.tick(start + std::time::Duration::from_secs(12));
    model.tick(start + std::time::Duration::from_secs(50));
    let screen = Screen::new(&model, &snap, 140, 40);
    let text = screen.text();
    assert!(
        text.contains(line) && !text.contains("No answer from the server."),
        "the save's refusal is not shown:\n{text}"
    );
    // The save is no longer out, and the form still holds what was typed.
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(
        !privacy_change(&actions).dht,
        "the save was still waiting, or the edit was lost"
    );
}

#[test]
fn an_unrelated_info_does_not_end_the_wait_for_an_update() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    press(&mut model, &snap, KeyCode::Char(' '));
    down(&mut model, &snap, 5);
    let actions = press(&mut model, &snap, KeyCode::Enter);
    assert_eq!(actions, vec![Action::Command(Command::UpdateBlocklist)]);
    let _ = model.push_notice(
        Notice::Info("Added Big.Buck.Bunny.".to_string()),
        Instant::now(),
    );
    let _ = model.push_notice(Notice::Error(TOO_OLD.to_string()), Instant::now());
    let screen = Screen::new(&model, &snap, 140, 40);
    let text = screen.text();
    assert!(
        text.contains(TOO_OLD) && text.contains("Peer exchange"),
        "the update's refusal was taken for the save's:\n{text}"
    );
    let (_, y) = screen.find("DHT").expect("the DHT row");
    assert!(
        screen.lines()[y].contains("[ ]"),
        "the DHT edit was discarded:\n{text}"
    );
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(!privacy_change(&actions).dht);
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    press(&mut model, &snap, KeyCode::Esc);
    assert!(
        model.settings.is_none(),
        "the save's Saved. was not taken: Esc asked about changes"
    );
}

// The Advanced section: the disk cache and the two disk switches with one Save, and under `Player` the
// program and arguments of this machine's player with their own Save.

const BAD_CACHE: &str = "The disk cache must be from 0 to 16384 MiB.";

fn advanced_view() -> fbtt_core::AdvancedView {
    fbtt_core::AdvancedView {
        cache_size_mib: 32,
        recheck_on_completion: false,
        preallocate: true,
    }
}

fn player(program: &str, args: &[&str]) -> fbtt_core::PlayerConfig {
    fbtt_core::PlayerConfig {
        program: program.to_string(),
        args: args.iter().map(|arg| arg.to_string()).collect(),
    }
}

fn with_advanced(advanced: fbtt_core::AdvancedView, player: fbtt_core::PlayerConfig) -> Snapshot {
    let mut snap = loaded(false);
    if let SettingsState::Loaded(view) = &mut snap.settings {
        view.advanced = advanced;
    }
    snap.player = player;
    snap
}

fn advanced_snap() -> Snapshot {
    with_advanced(advanced_view(), player("mpv", &["--fs"]))
}

fn open_advanced(snap: &Snapshot) -> Model {
    open_at(snap, 6, "Disk cache MiB")
}

/// The Advanced section with the cursor on `Player program`.
fn open_player(snap: &Snapshot) -> Model {
    let mut model = open_advanced(snap);
    down(&mut model, snap, 4);
    let text = Screen::new(&model, snap, 120, 40).text();
    assert!(text.contains("> Player program"), "{text}");
    model
}

/// Replaces the text of the field the cursor is on with `text`, where a line break is a press of Enter,
/// and stops editing with Esc.
fn replace_lines(model: &mut Model, snap: &Snapshot, text: &str) {
    press(model, snap, KeyCode::Enter);
    for _ in 0..400 {
        press(model, snap, KeyCode::Backspace);
    }
    for c in text.chars() {
        if c == '\n' {
            press(model, snap, KeyCode::Enter);
        } else {
            model.handle_key(letter(c), snap);
        }
    }
    press(model, snap, KeyCode::Esc);
}

fn advanced_change(actions: &[Action]) -> fbtt_core::AdvancedChange {
    match actions {
        [
            Action::Command(Command::Settings(SettingsCommand::Save(SettingsChange::Advanced(
                change,
            )))),
        ] => *change,
        other => panic!("expected one advanced save, got {other:?}"),
    }
}

fn saved_player(actions: &[Action]) -> fbtt_core::PlayerConfig {
    match actions {
        [Action::Command(Command::SavePlayer(player))] => player.clone(),
        other => panic!("expected one player save, got {other:?}"),
    }
}

fn saved(model: &mut Model) -> Vec<Action> {
    model.push_notice(Notice::Info("Saved.".to_string()), Instant::now())
}

#[test]
fn advanced_is_listed_last() {
    let snap = advanced_snap();
    let mut model = open(&snap);
    let screen = Screen::new(&model, &snap, 120, 40);
    let (_, privacy) = screen.find("Privacy").expect("Privacy is listed");
    let (_, advanced) = screen.find("Advanced").expect("Advanced is listed");
    assert_eq!(advanced, privacy + 1, "{}", screen.text());
    down(&mut model, &snap, 6);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("> Advanced"), "{text}");
    // Down on the last section stays on it.
    press(&mut model, &snap, KeyCode::Down);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("> Advanced"), "{text}");
}

#[test]
fn advanced_form_sends_its_change() {
    let snap = advanced_snap();
    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "256");
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Char(' '));
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Char(' '));
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        advanced_change(&actions),
        fbtt_core::AdvancedChange {
            cache_size_mib: 256,
            recheck_on_completion: true,
            preallocate: false,
        }
    );

    // Enter on the disk Save row sends the same change.
    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "64");
    down(&mut model, &snap, 3);
    let actions = press(&mut model, &snap, KeyCode::Enter);
    assert_eq!(advanced_change(&actions).cache_size_mib, 64);
}

#[test]
fn an_untouched_advanced_form_sends_what_was_loaded() {
    let snap = with_advanced(
        fbtt_core::AdvancedView {
            cache_size_mib: 0,
            recheck_on_completion: true,
            preallocate: false,
        },
        player("mpv", &[]),
    );
    let mut model = open_advanced(&snap);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        advanced_change(&actions),
        fbtt_core::AdvancedChange {
            cache_size_mib: 0,
            recheck_on_completion: true,
            preallocate: false,
        }
    );
}

#[test]
fn advanced_form_refuses_a_bad_cache() {
    let long = "9".repeat(400);
    let twenty = "9".repeat(20);
    for bad in [
        "16385",
        "-1",
        "+1",
        "1.5",
        "1e3",
        "abc",
        "0x10",
        twenty.as_str(),
        long.as_str(),
        "\u{663}",
    ] {
        let snap = advanced_snap();
        let mut model = open_advanced(&snap);
        replace_field(&mut model, &snap, bad);
        let actions = model.handle_key(ctrl_s(), &snap);
        assert!(actions.is_empty(), "{bad}: a change went out: {actions:?}");
        let screen = Screen::new(&model, &snap, 120, 40);
        let text = screen.text();
        assert!(text.contains(BAD_CACHE), "{bad}: {text}");
        let shown: String = bad.chars().take(20).collect();
        let (x, y) = screen.find(&shown).expect("the field was not drawn");
        assert_eq!(
            screen.fg(x, y),
            RED,
            "{bad}: the field is not marked:\n{text}"
        );
    }
    // Nothing at all is no number either.
    let snap = advanced_snap();
    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "");
    assert!(model.handle_key(ctrl_s(), &snap).is_empty());
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains(BAD_CACHE), "{text}");
}

#[test]
fn advanced_form_accepts_plain_numbers() {
    for (typed, want) in [("0", 0), ("007", 7), (" 64 ", 64), ("16384", 16384)] {
        let snap = advanced_snap();
        let mut model = open_advanced(&snap);
        replace_field(&mut model, &snap, typed);
        let actions = model.handle_key(ctrl_s(), &snap);
        assert_eq!(advanced_change(&actions).cache_size_mib, want, "{typed:?}");
    }
}

#[test]
fn the_player_rows_send_save_player() {
    let snap = advanced_snap();
    let mut model = open_player(&snap);
    replace_field(&mut model, &snap, "vlc");
    press(&mut model, &snap, KeyCode::Down);
    replace_lines(&mut model, &snap, "--fullscreen");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(saved_player(&actions), player("vlc", &["--fullscreen"]));

    // Enter on the player's Save row sends the same, and an untouched player goes out as loaded.
    let mut model = open_player(&snap);
    down(&mut model, &snap, 2);
    let text = Screen::new(&model, &snap, 120, 40).text();
    let actions = press(&mut model, &snap, KeyCode::Enter);
    assert_eq!(saved_player(&actions), player("mpv", &["--fs"]), "{text}");
}

#[test]
fn arguments_are_split_one_per_line() {
    let snap = advanced_snap();
    let mut model = open_player(&snap);
    press(&mut model, &snap, KeyCode::Down);
    replace_lines(
        &mut model,
        &snap,
        "--fs\n\n--title=a b  c\n   \n$(touch x); echo 'y'\n--volume=50\n",
    );
    let actions = model.handle_key(ctrl_s(), &snap);
    let sent = saved_player(&actions);
    assert_eq!(
        sent.args,
        vec![
            "--fs".to_string(),
            "--title=a b  c".to_string(),
            "$(touch x); echo 'y'".to_string(),
            "--volume=50".to_string(),
        ],
        "empty lines dropped, nothing split on spaces, nothing touched by a shell"
    );
    let _ = saved(&mut model);

    // The next snapshot carries the saved player: the field shows it again, one argument a line.
    let after = with_advanced(advanced_view(), sent.clone());
    model.sync_selection(&after);
    let screen = Screen::new(&model, &after, 120, 40);
    let lines = screen.lines();
    let (x, first) = screen.find("--fs").expect("the first argument is drawn");
    for (offset, arg) in sent.args.iter().enumerate() {
        // Drawn display-safe: a run of spaces is drawn as one.
        let drawn = arg.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            lines[first + offset]
                .chars()
                .skip(x)
                .collect::<String>()
                .starts_with(drawn.as_str()),
            "argument {offset} is not on its own line:\n{}",
            screen.text()
        );
    }
    // Saved again untouched, it goes out exactly as it was saved.
    let actions = model.handle_key(ctrl_s(), &after);
    assert_eq!(saved_player(&actions), sent);
}

#[test]
fn the_player_is_loaded_from_the_snapshot() {
    let snap = with_advanced(
        advanced_view(),
        player("/opt/vlc/vlc", &["--one", "--two words"]),
    );
    let model = open_player(&snap);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("/opt/vlc/vlc"), "{text}");
    assert!(text.contains("--one"), "{text}");
    assert!(text.contains("--two words"), "{text}");
    // The plan's words: the player is this machine's.
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("The player belongs to the machine the TUI runs on."),
        "{text}"
    );
    assert!(text.contains("Player"), "{text}");
}

#[test]
fn a_bad_player_is_refused_with_the_core_line() {
    let snap = advanced_snap();
    let mut model = open_player(&snap);
    replace_field(&mut model, &snap, "");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(actions.is_empty(), "{actions:?}");
    let line = fbtt_core::config::player_problem(&player("", &[])).expect("a problem");
    let text = Screen::new(&model, &snap, 200, 40).text();
    assert!(text.contains(&line), "{text}");

    // Too many arguments: the core's line again.
    let mut model = open_player(&snap);
    press(&mut model, &snap, KeyCode::Down);
    let many = (0..33).map(|n| format!("-{n}")).collect::<Vec<_>>();
    replace_lines(&mut model, &snap, &many.join("\n"));
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(actions.is_empty(), "{actions:?}");
    let refs = many.iter().map(String::as_str).collect::<Vec<_>>();
    let line = fbtt_core::config::player_problem(&player("mpv", &refs)).expect("a problem");
    let text = Screen::new(&model, &snap, 200, 60).text();
    assert!(text.contains(&line), "{text}");
}

#[test]
fn the_two_saves_are_independent() {
    let snap = advanced_snap();
    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "128");
    down(&mut model, &snap, 4);
    replace_field(&mut model, &snap, "vlc");
    // On a player row, the save is the player's alone.
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(saved_player(&actions), player("vlc", &["--fs"]));
    let _ = saved(&mut model);
    // The disk edit is still there and still unsaved.
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("128"), "{text}");
    assert!(
        is_dirty(&mut model, &snap),
        "the disk edit was taken as saved"
    );
    // On a disk row, the save is the disk section's alone.
    for _ in 0..6 {
        press(&mut model, &snap, KeyCode::Up);
    }
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(advanced_change(&actions).cache_size_mib, 128);
    let _ = saved(&mut model);
    assert!(!is_dirty(&mut model, &snap));

    // The other way around: a disk save leaves the typed player alone and unsent.
    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "128");
    down(&mut model, &snap, 4);
    replace_field(&mut model, &snap, "vlc");
    for _ in 0..4 {
        press(&mut model, &snap, KeyCode::Up);
    }
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(advanced_change(&actions).cache_size_mib, 128);
    assert!(
        saved(&mut model).is_empty(),
        "the player went out with the disk save"
    );
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("vlc"), "{text}");
    assert!(
        is_dirty(&mut model, &snap),
        "the player edit was taken as saved"
    );
}

#[test]
fn an_answer_is_attributed_to_the_save_that_was_sent() {
    let snap = advanced_snap();
    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "128");
    down(&mut model, &snap, 4);
    replace_field(&mut model, &snap, "vlc");
    let actions = model.handle_key(ctrl_s(), &snap);
    saved_player(&actions);
    // While the player save is out, the disk Save sends nothing.
    for _ in 0..4 {
        press(&mut model, &snap, KeyCode::Up);
    }
    assert!(model.handle_key(ctrl_s(), &snap).is_empty());
    // The refusal is the player's: shown, and nothing typed is lost.
    let line = "the config could not be written: disk full";
    let _ = model.push_notice(Notice::Error(line.to_string()), Instant::now());
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains(line), "{text}");
    assert!(text.contains("128") && text.contains("vlc"), "{text}");
    // The disk save goes now, and its Saved. leaves the player unsaved.
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(advanced_change(&actions).cache_size_mib, 128);
    let _ = saved(&mut model);
    assert!(is_dirty(&mut model, &snap), "the player was taken as saved");
    down(&mut model, &snap, 4);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(saved_player(&actions).program, "vlc");
    let _ = saved(&mut model);
    assert!(!is_dirty(&mut model, &snap));

    // A too-old line answering the player save is the player's refusal: the disk rows stay.
    let mut model = open_player(&snap);
    replace_field(&mut model, &snap, "vlc");
    let _ = model.handle_key(ctrl_s(), &snap);
    let _ = model.push_notice(Notice::Error(TOO_OLD.to_string()), Instant::now());
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("Disk cache MiB"), "{text}");
}

#[test]
fn advanced_form_asks_before_leaving_with_changes() {
    let snap = advanced_snap();
    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "777");
    assert!(press(&mut model, &snap, KeyCode::Esc).is_empty());
    assert!(model.settings.is_some(), "Esc left with unsaved changes");
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("You have unsaved changes in Advanced."),
        "{text}"
    );
    assert!(model.handle_key(letter('d'), &snap).is_empty());
    assert!(model.settings.is_none());
    reopen_at(&mut model, &snap, 6);
    let screen = Screen::new(&model, &snap, 120, 40);
    assert!(screen.find("777").is_none(), "{}", screen.text());
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(advanced_change(&actions).cache_size_mib, 32);

    // Discarded on the way to another section, the screen stays up and the form holds the loaded
    // values again when it comes back.
    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "777");
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Char(' '));
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Up);
    assert!(model.handle_key(letter('d'), &snap).is_empty());
    assert!(model.settings.is_some());
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(advanced_change(&actions), advanced_view());
}

#[test]
fn player_form_asks_before_leaving_with_changes() {
    let snap = advanced_snap();
    let mut model = open_player(&snap);
    replace_field(&mut model, &snap, "vlc");
    assert!(press(&mut model, &snap, KeyCode::Esc).is_empty());
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("You have unsaved changes in Advanced."),
        "{text}"
    );
    assert!(model.handle_key(letter('d'), &snap).is_empty());
    assert!(model.settings.is_none());
    reopen_at(&mut model, &snap, 6);
    down(&mut model, &snap, 4);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(!text.contains("vlc"), "{text}");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(saved_player(&actions), player("mpv", &["--fs"]));

    // On the way to another section: discard, and the arguments come back as loaded too.
    let mut model = open_player(&snap);
    press(&mut model, &snap, KeyCode::Down);
    replace_lines(&mut model, &snap, "--other");
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Up);
    assert!(model.handle_key(letter('d'), &snap).is_empty());
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    down(&mut model, &snap, 4);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(saved_player(&actions), player("mpv", &["--fs"]));
}

#[test]
fn advanced_form_is_clean_after_a_save() {
    let snap = advanced_snap();
    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "777");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(advanced_change(&actions).cache_size_mib, 777);
    let _ = saved(&mut model);
    press(&mut model, &snap, KeyCode::Esc);
    assert!(
        model.settings.is_none(),
        "Esc asked about changes after a save"
    );
}

#[test]
fn player_form_is_clean_after_a_save() {
    let snap = advanced_snap();
    let mut model = open_player(&snap);
    replace_field(&mut model, &snap, "vlc");
    press(&mut model, &snap, KeyCode::Down);
    replace_lines(&mut model, &snap, "--a\n\n--b");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(saved_player(&actions), player("vlc", &["--a", "--b"]));
    let _ = saved(&mut model);
    press(&mut model, &snap, KeyCode::Esc);
    assert!(
        model.settings.is_none(),
        "Esc asked about changes after a save"
    );
}

#[test]
fn a_key_after_a_player_save_does_not_put_the_old_player_back() {
    let snap = advanced_snap();
    let mut model = open_player(&snap);
    replace_field(&mut model, &snap, "vlc");
    assert_eq!(
        saved_player(&model.handle_key(ctrl_s(), &snap)).program,
        "vlc"
    );
    let _ = saved(&mut model);
    // A key arrives before the snapshot that carries the save: it must not put the old player back.
    press(&mut model, &snap, KeyCode::Enter);
    type_text(&mut model, &snap, "x");
    press(&mut model, &snap, KeyCode::Enter);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("vlcx"), "{text}");
    assert!(!text.contains("mpvx"), "{text}");
    assert_eq!(
        saved_player(&model.handle_key(ctrl_s(), &snap)).program,
        "vlcx"
    );
}

#[test]
fn the_player_follows_the_snapshot_again_once_it_carries_the_save() {
    let snap = advanced_snap();
    let mut model = open_player(&snap);
    replace_field(&mut model, &snap, "vlc");
    assert_eq!(
        saved_player(&model.handle_key(ctrl_s(), &snap)).program,
        "vlc"
    );
    let _ = saved(&mut model);
    let caught_up = with_advanced(advanced_view(), player("vlc", &["--fs"]));
    press(&mut model, &caught_up, KeyCode::Down);
    let later = with_advanced(advanced_view(), player("mplayer", &["--fs"]));
    press(&mut model, &later, KeyCode::Up);
    let text = Screen::new(&model, &later, 120, 40).text();
    assert!(
        text.contains("mplayer"),
        "a player changed elsewhere was not shown after the save was caught up with:\n{text}"
    );
}

#[test]
fn the_leave_question_saves_both_forms_then_leaves() {
    let snap = advanced_snap();
    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "128");
    down(&mut model, &snap, 4);
    replace_field(&mut model, &snap, "vlc");
    press(&mut model, &snap, KeyCode::Esc);
    let actions = model.handle_key(letter('s'), &snap);
    assert_eq!(advanced_change(&actions).cache_size_mib, 128);
    let actions = saved(&mut model);
    assert_eq!(saved_player(&actions).program, "vlc");
    assert!(model.settings.is_some(), "left before the player was saved");
    let _ = saved(&mut model);
    assert!(
        model.settings.is_none(),
        "did not leave once both were saved"
    );
}

#[test]
fn advanced_shows_too_old_when_unsupported_and_the_player_still_works() {
    let mut snap = library();
    snap.settings = SettingsState::Unsupported;
    snap.player = player("mpv", &[]);
    let mut model = open(&snap);
    down(&mut model, &snap, 6);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("> Advanced"), "{text}");
    assert!(text.contains(TOO_OLD), "{text}");
    assert!(!text.contains("Disk cache MiB"), "{text}");
    assert!(text.contains("Player program"), "{text}");
    press(&mut model, &snap, KeyCode::Tab);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("> Player program"), "{text}");
    replace_field(&mut model, &snap, "vlc");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(saved_player(&actions), player("vlc", &[]));
    let _ = saved(&mut model);
    assert!(!is_dirty(&mut model, &snap));
    // Untouched, it holds nothing unsaved either.
    let mut model = open(&snap);
    down(&mut model, &snap, 6);
    assert!(!is_dirty(&mut model, &snap));
}

#[test]
fn a_too_old_advanced_answer_keeps_the_player_rows() {
    let snap = advanced_snap();
    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "128");
    down(&mut model, &snap, 4);
    replace_field(&mut model, &snap, "vlc");
    for _ in 0..4 {
        press(&mut model, &snap, KeyCode::Up);
    }
    let actions = model.handle_key(ctrl_s(), &snap);
    advanced_change(&actions);
    let _ = model.push_notice(Notice::Error(TOO_OLD.to_string()), Instant::now());
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains(TOO_OLD), "{text}");
    assert!(!text.contains("Disk cache MiB"), "{text}");
    assert!(text.contains("vlc"), "the typed player was lost: {text}");
    // The player is still unsaved, and still saves.
    assert!(is_dirty(&mut model, &snap));
    press(&mut model, &snap, KeyCode::Tab);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("> Player program"), "{text}");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(saved_player(&actions).program, "vlc");
    let _ = saved(&mut model);
    assert!(!is_dirty(&mut model, &snap), "a too-old disk half is dirty");
}

#[test]
fn the_player_is_drawn_through_display_safe() {
    let snap = with_advanced(
        advanced_view(),
        player(
            "evil\u{1b}[31mred",
            &["--a\u{7}b", "--wide    gap", "\u{202e}gnp.exe"],
        ),
    );
    let model = open_player(&snap);
    let text = Screen::new(&model, &snap, 120, 40).text();
    // Every line is drawn through `display_safe`, the second argument's line too.
    assert!(
        text.contains("evil [31mred") || text.contains("evil[31mred"),
        "{text:?}"
    );
    assert!(text.contains("--wide gap"), "{text:?}");
    assert!(!text.contains("--wide    gap"), "{text:?}");
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert!(!text.contains('\u{7}'), "{text:?}");
    assert!(!text.contains('\u{202e}'), "{text:?}");
}

#[test]
fn the_advanced_section_draws_in_small_and_crowded_terminals() {
    let long_arg = "a".repeat(1024);
    let args: Vec<&str> = (0..32).map(|_| long_arg.as_str()).collect();
    let long_program = "p".repeat(300);
    let players = [
        player(&long_program, &args),
        player("mpv", &[]),
        player("\u{1b}[2J", &["\u{0}", "\u{fffd}\u{fffd}"]),
    ];
    for player in players {
        let snap = with_advanced(advanced_view(), player);
        let mut model = open_advanced(&snap);
        for row in 0..7 {
            for width in [30, 60] {
                draw_inside(&model, &snap, width, 10);
            }
            // The arguments row, while it is being edited.
            if row == 5 {
                press(&mut model, &snap, KeyCode::Enter);
                press(&mut model, &snap, KeyCode::Enter);
                for width in [30, 60] {
                    draw_inside(&model, &snap, width, 10);
                }
                press(&mut model, &snap, KeyCode::Esc);
            }
            press(&mut model, &snap, KeyCode::Down);
        }
    }
    // A server too old for the disk half: the player rows alone.
    let mut snap = library();
    snap.settings = SettingsState::Unsupported;
    let mut model = open(&snap);
    down(&mut model, &snap, 6);
    press(&mut model, &snap, KeyCode::Tab);
    for _ in 0..3 {
        for width in [30, 60] {
            draw_inside(&model, &snap, width, 10);
        }
        press(&mut model, &snap, KeyCode::Down);
    }
}

#[test]
fn the_footer_names_the_keys_of_the_advanced_rows() {
    let snap = advanced_snap();
    let mut model = open_advanced(&snap);
    let line = footer(&model, &snap);
    assert!(line.contains("Enter edit"), "cache row: {line}");
    press(&mut model, &snap, KeyCode::Down);
    let line = footer(&model, &snap);
    assert!(line.contains("Space toggle"), "recheck row: {line}");
    down(&mut model, &snap, 4);
    let text = Screen::new(&model, &snap, 140, 40).text();
    assert!(text.contains("> Player arguments"), "{text}");
    let line = footer(&model, &snap);
    assert!(line.contains("Enter edit"), "arguments row: {line}");
    // Editing the arguments: Enter starts a new line, Esc is done.
    press(&mut model, &snap, KeyCode::Enter);
    let line = footer(&model, &snap);
    assert!(
        line.contains("Enter new line"),
        "editing the arguments: {line}"
    );
    assert!(line.contains("Esc done"), "editing the arguments: {line}");
    assert!(
        line.contains("Up/Down line"),
        "editing the arguments: {line}"
    );
    // A one-line field keeps Enter for done.
    press(&mut model, &snap, KeyCode::Esc);
    press(&mut model, &snap, KeyCode::Up);
    press(&mut model, &snap, KeyCode::Enter);
    let line = footer(&model, &snap);
    assert!(line.contains("Enter done"), "editing the program: {line}");
}

// Fix round 1: the untouched player, the leave question's chain both ways, line moves in the arguments,
// the saving state on both Save rows, and snapshots and Esc while either half is being edited.

const ARGS_REWRITTEN: &str = "Some arguments contain a line break or are blank. Saving any change to the player puts each line in its own argument and drops blank ones.";

const PROGRAM_TRIMMED: &str =
    "The program has spaces around it. Saving any change to the player removes them.";

/// The screen as one line of words, without the frame, so a sentence wrapped over two rows still reads.
fn flat(text: &str) -> String {
    text.split_whitespace()
        .filter(|word| *word != "│")
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn an_untouched_player_form_sends_exactly_what_was_loaded() {
    let loaded = player("mpv ", &["--title=a\nb", "", "  "]);
    let snap = with_advanced(advanced_view(), loaded.clone());
    let mut model = open_player(&snap);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(flat(&text).contains(ARGS_REWRITTEN), "{text}");
    assert!(flat(&text).contains(PROGRAM_TRIMMED), "{text}");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        saved_player(&actions),
        loaded,
        "an untouched save rewrote it"
    );
    let _ = saved(&mut model);
    // Saved untouched again, after its answer, it is still exactly what was loaded.
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(saved_player(&actions), loaded);
    let _ = saved(&mut model);
    // Edited, it is saved one a line, with the program trimmed.
    replace_field(&mut model, &snap, "vlc ");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(saved_player(&actions), player("vlc", &["--title=a", "b"]));

    // Arguments that show one a line need no such line.
    let snap = advanced_snap();
    let model = open_player(&snap);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(!flat(&text).contains(ARGS_REWRITTEN), "{text}");
}

#[test]
fn a_program_with_spaces_around_it_says_it_will_be_trimmed() {
    let loaded = player(" mpv ", &["--fs"]);
    let snap = with_advanced(advanced_view(), loaded.clone());
    let mut model = open_player(&snap);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(flat(&text).contains(PROGRAM_TRIMMED), "{text}");
    assert!(!flat(&text).contains(ARGS_REWRITTEN), "{text}");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        saved_player(&actions),
        loaded,
        "an untouched save trimmed the program"
    );
    let _ = saved(&mut model);
    // Any change to the player saves the program trimmed.
    press(&mut model, &snap, KeyCode::Down);
    replace_lines(&mut model, &snap, "--fs\n--mute");
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(saved_player(&actions), player("mpv", &["--fs", "--mute"]));

    // A program without spaces around it says nothing.
    let snap = advanced_snap();
    let model = open_player(&snap);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(!flat(&text).contains(PROGRAM_TRIMMED), "{text}");
}

/// The cache and the program changed, the player saved first with Ctrl+S on its row, then Esc and `s`
/// while that save is out.
fn leave_after_a_player_save(snap: &Snapshot) -> Model {
    let mut model = open_advanced(snap);
    replace_field(&mut model, snap, "128");
    down(&mut model, snap, 4);
    replace_field(&mut model, snap, "vlc");
    let actions = model.handle_key(ctrl_s(), snap);
    assert_eq!(saved_player(&actions).program, "vlc");
    press(&mut model, snap, KeyCode::Esc);
    assert!(
        model.handle_key(letter('s'), snap).is_empty(),
        "a second save went out while the player's was out"
    );
    model
}

#[test]
fn save_changes_after_a_player_save_sends_the_disk_half() {
    let snap = advanced_snap();
    let mut model = leave_after_a_player_save(&snap);
    let actions = saved(&mut model);
    assert_eq!(advanced_change(&actions).cache_size_mib, 128);
    assert!(
        model.settings.is_some(),
        "left before the disk half was saved"
    );
    assert!(saved(&mut model).is_empty());
    assert!(
        model.settings.is_none(),
        "did not leave once both were saved"
    );
}

#[test]
fn save_changes_stops_when_the_disk_save_is_refused() {
    let snap = advanced_snap();
    let line = "the engine did not take it";
    // The disk half first: refused, the player is not sent.
    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "128");
    down(&mut model, &snap, 4);
    replace_field(&mut model, &snap, "vlc");
    press(&mut model, &snap, KeyCode::Esc);
    let actions = model.handle_key(letter('s'), &snap);
    assert_eq!(advanced_change(&actions).cache_size_mib, 128);
    let actions = model.push_notice(Notice::Error(line.to_string()), Instant::now());
    assert!(actions.is_empty(), "the chain went on: {actions:?}");
    assert!(model.settings.is_some(), "the screen closed");
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains(line), "{text}");
    assert!(text.contains("128") && text.contains("vlc"), "{text}");

    // The player first: the disk half sent after it is refused, and the screen stays.
    let mut model = leave_after_a_player_save(&snap);
    advanced_change(&saved(&mut model));
    let actions = model.push_notice(Notice::Error(line.to_string()), Instant::now());
    assert!(actions.is_empty(), "{actions:?}");
    assert!(model.settings.is_some(), "the screen closed");
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains(line), "{text}");
    assert!(text.contains("128"), "{text}");
}

#[test]
fn save_changes_stops_when_the_disk_save_times_out() {
    let snap = advanced_snap();
    let start = Instant::now();
    let late = start + std::time::Duration::from_secs(36);
    // The disk half first: no answer, the player is not sent, a late answer sends nothing.
    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "128");
    down(&mut model, &snap, 4);
    replace_field(&mut model, &snap, "vlc");
    press(&mut model, &snap, KeyCode::Esc);
    advanced_change(&model.handle_key(letter('s'), &snap));
    model.tick(start);
    model.tick(late);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("No answer from the server."), "{text}");
    let actions = model.push_notice(Notice::Info("Saved.".to_string()), late);
    assert!(actions.is_empty(), "the chain went on: {actions:?}");
    assert!(model.settings.is_some(), "the screen closed");

    // The player first: the disk half sent after it times out, and the screen stays.
    let mut model = leave_after_a_player_save(&snap);
    advanced_change(&saved(&mut model));
    model.tick(start);
    model.tick(late);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("No answer from the server."), "{text}");
    assert!(
        model
            .push_notice(Notice::Info("Saved.".to_string()), late)
            .is_empty()
    );
    assert!(model.settings.is_some(), "the screen closed");
}

#[test]
fn up_and_down_move_between_the_argument_lines() {
    let snap = advanced_snap();
    let mut model = open_player(&snap);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Enter);
    for _ in 0..10 {
        press(&mut model, &snap, KeyCode::Backspace);
    }
    for c in "日本語".chars() {
        model.handle_key(letter(c), &snap);
    }
    press(&mut model, &snap, KeyCode::Enter);
    model.handle_key(letter('é'), &snap);
    press(&mut model, &snap, KeyCode::Enter);
    for c in "--long".chars() {
        model.handle_key(letter(c), &snap);
    }
    // Up from column 6 lands at the end of the shorter line above.
    press(&mut model, &snap, KeyCode::Up);
    model.handle_key(letter('X'), &snap);
    // Up again keeps the column, 2, inside a line of wide characters.
    press(&mut model, &snap, KeyCode::Up);
    model.handle_key(letter('Y'), &snap);
    // Down twice: the column, 3, is cut to 2 on the shorter line between, and stays 2 below it.
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Down);
    model.handle_key(letter('Z'), &snap);
    // Home and End act on the line the caret is on.
    press(&mut model, &snap, KeyCode::Home);
    model.handle_key(letter('H'), &snap);
    press(&mut model, &snap, KeyCode::End);
    model.handle_key(letter('E'), &snap);
    press(&mut model, &snap, KeyCode::Esc);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        saved_player(&actions).args,
        vec![
            "日本Y語".to_string(),
            "éX".to_string(),
            "H--ZlongE".to_string()
        ]
    );

    // Up on the first line leaves the field for the row above, as on any other row.
    let mut model = open_player(&snap);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Enter);
    press(&mut model, &snap, KeyCode::Up);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("> Player program"), "{text}");
}

#[test]
fn both_save_rows_say_saving_while_either_save_is_out() {
    let snap = advanced_snap();
    let mut model = open_player(&snap);
    replace_field(&mut model, &snap, "vlc");
    saved_player(&model.handle_key(ctrl_s(), &snap));
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert_eq!(text.matches("saving").count(), 2, "{text}");
    let _ = saved(&mut model);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert_eq!(text.matches("saving").count(), 0, "{text}");

    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "64");
    advanced_change(&model.handle_key(ctrl_s(), &snap));
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert_eq!(text.matches("saving").count(), 2, "{text}");
}

#[test]
fn a_snapshot_does_not_overwrite_what_is_typed_in_either_half() {
    let snap = advanced_snap();
    let mut model = open_player(&snap);
    replace_field(&mut model, &snap, "vlc");
    let newer = with_advanced(
        fbtt_core::AdvancedView {
            cache_size_mib: 64,
            ..advanced_view()
        },
        player("other", &["--new"]),
    );
    model.sync_selection(&newer);
    let text = Screen::new(&model, &newer, 120, 40).text();
    assert!(text.contains("vlc") && !text.contains("other"), "{text}");
    assert_eq!(
        saved_player(&model.handle_key(ctrl_s(), &newer)),
        player("vlc", &["--fs"])
    );

    let mut model = open_advanced(&snap);
    replace_field(&mut model, &snap, "128");
    model.sync_selection(&newer);
    let text = Screen::new(&model, &newer, 120, 40).text();
    assert!(text.contains("128"), "{text}");
    assert_eq!(
        advanced_change(&model.handle_key(ctrl_s(), &newer)).cache_size_mib,
        128
    );
}

#[test]
fn esc_inside_the_arguments_editor_does_not_ask() {
    let snap = advanced_snap();
    let mut model = open_player(&snap);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Enter);
    model.handle_key(letter('x'), &snap);
    assert!(press(&mut model, &snap, KeyCode::Esc).is_empty());
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(model.settings.is_some());
    assert!(!text.contains("You have unsaved changes"), "{text}");
    // The next Esc is the one that asks.
    press(&mut model, &snap, KeyCode::Esc);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("You have unsaved changes in Advanced."),
        "{text}"
    );
}

#[test]
fn wide_arguments_edited_across_line_breaks_draw() {
    let snap = advanced_snap();
    let mut model = open_player(&snap);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Enter);
    for c in "\n日本語の字幕\né\u{301}ü\n\n界".chars() {
        if c == '\n' {
            press(&mut model, &snap, KeyCode::Enter);
        } else {
            model.handle_key(letter(c), &snap);
        }
    }
    for step in 0..20 {
        for width in [30, 60] {
            draw_inside(&model, &snap, width, 10);
        }
        let _ = Screen::new(&model, &snap, 120, 40).text();
        match step % 4 {
            0 => press(&mut model, &snap, KeyCode::Up),
            1 => press(&mut model, &snap, KeyCode::Right),
            2 => press(&mut model, &snap, KeyCode::Down),
            _ => press(&mut model, &snap, KeyCode::Backspace),
        };
        if !footer(&model, &snap).contains("new line") {
            // Up on the first line left the field: back in.
            press(&mut model, &snap, KeyCode::Down);
            press(&mut model, &snap, KeyCode::Enter);
        }
    }
    for _ in 0..40 {
        press(&mut model, &snap, KeyCode::Backspace);
        for width in [30, 45] {
            draw_inside(&model, &snap, width, 10);
        }
    }
}

// Answers that arrive for a section other than the open one, or after the screen stopped waiting.

#[test]
fn save_changes_does_not_ride_on_another_sections_save() {
    let snap = loaded(false);
    // Speed is saved as loaded, so it is not dirty while its save is out.
    let mut model = open_speed(&snap);
    assert_eq!(model.handle_key(ctrl_s(), &snap).len(), 1);
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Up);
    press(&mut model, &snap, KeyCode::Tab);
    let typed = dir("elsewhere").display().to_string();
    replace_field(&mut model, &snap, &typed);
    press(&mut model, &snap, KeyCode::Esc);
    assert!(
        model.handle_key(letter('s'), &snap).is_empty(),
        "a save went out while another was out"
    );
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(
        text.contains("You have unsaved changes in Downloads."),
        "the question went away with nothing saved:\n{text}"
    );
    // Speed's answer leaves the screen open with what was typed in Downloads.
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(model.settings.is_some(), "the edits in Downloads were lost");
    // The question is still up, and now it saves Downloads.
    let actions = model.handle_key(letter('s'), &snap);
    match actions.as_slice() {
        [
            Action::Command(Command::Settings(SettingsCommand::Save(SettingsChange::Downloads(
                change,
            )))),
        ] => assert_eq!(change.default_dir, PathBuf::from(&typed)),
        other => panic!("expected the downloads save, got {other:?}"),
    }
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(model.settings.is_none(), "did not leave once saved");
}

#[test]
fn the_leave_question_says_another_sections_save_is_still_out() {
    let snap = loaded(false);
    // Speed is saved as loaded, so it is not dirty while its save is out.
    let mut model = open_speed(&snap);
    assert_eq!(model.handle_key(ctrl_s(), &snap).len(), 1);
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Up);
    press(&mut model, &snap, KeyCode::Tab);
    replace_field(&mut model, &snap, &dir("elsewhere").display().to_string());
    press(&mut model, &snap, KeyCode::Esc);
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(
        text.contains(
            "You have unsaved changes in Downloads. The save in Speed is still waiting for its answer."
        ),
        "{text}"
    );
    // `s` sends nothing while Speed's save is out, and the line says why.
    assert!(model.handle_key(letter('s'), &snap).is_empty());
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(
        text.contains(
            "You have unsaved changes in Downloads. The save in Speed is still waiting for its answer."
        ),
        "{text}"
    );
    // Speed's answer ends the wait: the line loses its second sentence.
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(
        text.contains("You have unsaved changes in Downloads."),
        "{text}"
    );
    assert!(!text.contains("still waiting"), "{text}");
    // And `s` now saves Downloads.
    let actions = model.handle_key(letter('s'), &snap);
    match actions.as_slice() {
        [
            Action::Command(Command::Settings(SettingsCommand::Save(SettingsChange::Downloads(_)))),
        ] => {}
        other => panic!("expected the downloads save, got {other:?}"),
    }
}

#[test]
fn the_leave_question_for_the_sections_own_save_says_nothing_more() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    assert_eq!(model.handle_key(ctrl_s(), &snap).len(), 1);
    press(&mut model, &snap, KeyCode::Esc);
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(
        text.contains("You have unsaved changes in Speed."),
        "{text}"
    );
    assert!(!text.contains("still waiting"), "{text}");
}

#[test]
fn a_late_answer_after_the_timeout_is_not_taken_for_the_next_save() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    replace_field(&mut model, &snap, "64");
    assert_eq!(model.handle_key(ctrl_s(), &snap).len(), 1);
    let start = Instant::now();
    model.tick(start);
    model.tick(start + std::time::Duration::from_secs(36));
    replace_field(&mut model, &snap, "65");
    assert_eq!(model.handle_key(ctrl_s(), &snap).len(), 1);
    // The timed-out send's answer arrives late, inside the remote request timeout.
    let _ = model.push_notice(
        Notice::Info("Saved.".to_string()),
        start + std::time::Duration::from_secs(50),
    );
    assert!(
        model.handle_key(ctrl_s(), &snap).is_empty(),
        "the late answer was taken for the retry's"
    );
    // The retry's own refusal is shown.
    let line = "the engine did not take it";
    let _ = model.push_notice(
        Notice::Error(line.to_string()),
        start + std::time::Duration::from_secs(51),
    );
    let text = Screen::new(&model, &snap, 120, 30).text();
    assert!(text.contains(line), "{text}");
    assert!(is_dirty(&mut model, &snap));
}

#[test]
fn a_refusal_while_a_save_and_an_update_are_out_is_the_saves() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    press(&mut model, &snap, KeyCode::Char(' '));
    down(&mut model, &snap, 5);
    let actions = press(&mut model, &snap, KeyCode::Enter);
    assert_eq!(actions, vec![Action::Command(Command::UpdateBlocklist)]);
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(!privacy_change(&actions).dht);
    let start = Instant::now();
    model.tick(start);
    let line = "The server refused it.";
    let _ = model.push_notice(Notice::Error(line.to_string()), start);
    // The save is no longer out: Save goes out again at once.
    let actions = model.handle_key(ctrl_s(), &snap);
    assert!(
        !privacy_change(&actions).dht,
        "the save was still waiting: its refusal was taken for the update's"
    );
    let _ = model.push_notice(Notice::Error(line.to_string()), start);
    model.tick(start + std::time::Duration::from_secs(36));
    let text = Screen::new(&model, &snap, 140, 40).text();
    assert!(
        text.contains(line) && !text.contains("No answer from the server."),
        "{text}"
    );
}

#[test]
fn an_update_failure_while_a_save_is_out_is_not_the_saves() {
    let snap = with_privacy(privacy_view());
    let mut model = open_privacy(&snap);
    press(&mut model, &snap, KeyCode::Char(' '));
    down(&mut model, &snap, 5);
    let actions = press(&mut model, &snap, KeyCode::Enter);
    assert_eq!(actions, vec![Action::Command(Command::UpdateBlocklist)]);
    assert!(!privacy_change(&model.handle_key(ctrl_s(), &snap)).dht);
    let line = fbtt_core::blocklist::update_failed("the list could not be read");
    let _ = model.push_notice(Notice::Error(line.clone()), Instant::now());
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(text.contains(&line), "{text}");
    assert!(text.contains("Peer exchange"), "{text}");
    assert!(
        model.handle_key(ctrl_s(), &snap).is_empty(),
        "the update's failure ended the save"
    );
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(
        !is_dirty(&mut model, &snap),
        "the save's own answer was not taken"
    );
}

#[test]
fn an_update_failure_is_not_the_answer_of_a_discarded_save() {
    let snap = loaded(false);
    let mut model = open_speed(&snap);
    discard_with_a_save_out(&mut model, &snap);
    let _ = model.push_notice(
        Notice::Error(fbtt_core::blocklist::update_failed("x")),
        Instant::now(),
    );
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    replace_field(&mut model, &snap, "66");
    assert_eq!(model.handle_key(ctrl_s(), &snap).len(), 1);
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(
        is_dirty(&mut model, &snap),
        "the update's failure used up the discarded save's place"
    );
    let _ = model.push_notice(Notice::Info("Saved.".to_string()), Instant::now());
    assert!(!is_dirty(&mut model, &snap));
}

#[test]
fn a_too_old_answer_for_another_section_does_not_stop_the_typing() {
    let snap = with_privacy(privacy_view());
    // Connection is saved as loaded, so the cursor can leave it while the save is out.
    let mut model = open_connection(&snap);
    connection_change(&model.handle_key(ctrl_s(), &snap));
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    down(&mut model, &snap, 4);
    press(&mut model, &snap, KeyCode::Enter);
    type_text(&mut model, &snap, "abc");
    let _ = model.push_notice(Notice::Error(TOO_OLD.to_string()), Instant::now());
    type_text(&mut model, &snap, "def");
    press(&mut model, &snap, KeyCode::Enter);
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(
        text.contains("abcdef"),
        "the typing in Privacy was stopped:\n{text}"
    );
    assert!(!text.contains(TOO_OLD), "{text}");
}

#[test]
fn a_refusal_is_shown_on_the_section_it_was_for() {
    let snap = with_privacy(privacy_view());
    let mut model = open_connection(&snap);
    connection_change(&model.handle_key(ctrl_s(), &snap));
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Down);
    let line = "the engine did not take it";
    let _ = model.push_notice(Notice::Error(line.to_string()), Instant::now());
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(text.contains("Peer exchange"), "{text}");
    assert!(
        !text.contains(line),
        "Connection's refusal is shown on Privacy:\n{text}"
    );
    press(&mut model, &snap, KeyCode::Up);
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(text.contains("Listening port"), "{text}");
    assert!(text.contains(line), "Connection's refusal is lost:\n{text}");
}

#[test]
fn discarding_one_section_keeps_another_sections_save() {
    let snap = with_privacy(privacy_view());
    let mut model = open_connection(&snap);
    connection_change(&model.handle_key(ctrl_s(), &snap));
    // Back to the list, into Privacy, flip DHT, and back up to Connection.
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Char(' '));
    press(&mut model, &snap, KeyCode::Tab);
    press(&mut model, &snap, KeyCode::Up);
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(
        text.contains("You have unsaved changes in Privacy."),
        "{text}"
    );
    // Discarding Privacy's edits must not give up on Connection's save.
    assert!(model.handle_key(letter('d'), &snap).is_empty());
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(text.contains("Listening port"), "{text}");
    let line = "the engine did not take it";
    let _ = model.push_notice(Notice::Error(line.to_string()), Instant::now());
    let text = Screen::new(&model, &snap, 160, 40).text();
    assert!(
        text.contains(line),
        "Connection's refusal was dropped with Privacy's edits:\n{text}"
    );
    // The save is no longer out: Save goes out again at once.
    press(&mut model, &snap, KeyCode::Tab);
    connection_change(&model.handle_key(ctrl_s(), &snap));
}

#[test]
fn a_too_old_seeding_sends_nothing() {
    let snap = loaded(false);
    let mut model = open_seeding(&snap);
    replace_field(&mut model, &snap, "3");
    seeding_change(&model.handle_key(ctrl_s(), &snap));
    let _ = model.push_notice(Notice::Error(TOO_OLD.to_string()), Instant::now());
    assert!(
        model.handle_key(ctrl_s(), &snap).is_empty(),
        "a too-old Seeding still saves"
    );
}

#[test]
fn every_key_description_starts_in_lower_case() {
    for (key, action) in fbtt_tui::keys::KEYS {
        assert!(
            !action.starts_with(char::is_uppercase),
            "{key}: {action:?} starts with a capital"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// The Updates section: the switch, the running version, and the notice with the release address.

/// The library with the settings loaded carrying `updates`.
fn with_updates(updates: Option<fbtt_core::UpdatesView>) -> Snapshot {
    let mut snap = loaded(false);
    if let SettingsState::Loaded(view) = &mut snap.settings {
        view.updates = updates;
    }
    snap
}

fn updates_change(actions: &[Action]) -> fbtt_core::UpdatesChange {
    match actions {
        [
            Action::Command(Command::Settings(SettingsCommand::Save(SettingsChange::Updates(
                change,
            )))),
        ] => *change,
        other => panic!("expected one updates save, got {other:?}"),
    }
}

#[test]
fn the_updates_section_toggles_and_saves() {
    let snap = with_updates(Some(updates_view(Some(false), None)));
    let mut model = open_at(&snap, 7, "Check for updates automatically");
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("Check for updates automatically"),
        "the section does not show the switch:\n{text}"
    );
    assert!(
        text.contains("[ ]"),
        "the switch does not show off:\n{text}"
    );
    let version = env!("CARGO_PKG_VERSION");
    assert!(
        text.contains(&format!("Version {version}")),
        "the section does not show the running version:\n{text}"
    );
    assert!(
        text.contains("Asks GitHub once a day for a newer version; nothing is downloaded"),
        "the section does not explain the switch:\n{text}"
    );
    // Space on the switch row toggles it, and the save sends what it shows.
    press(&mut model, &snap, KeyCode::Char(' '));
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("[x]"),
        "Space did not toggle the switch:\n{text}"
    );
    let actions = model.handle_key(ctrl_s(), &snap);
    assert_eq!(
        updates_change(&actions),
        fbtt_core::UpdatesChange { check: true },
        "the save did not send the toggled switch"
    );

    // Enter on the switch toggles it too, and the section's own Save row sends the section.
    let mut model = open_at(&snap, 7, "Check for updates automatically");
    press(&mut model, &snap, KeyCode::Enter);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("[x]"),
        "Enter did not toggle the switch:\n{text}"
    );
    down(&mut model, &snap, 1);
    let actions = press(&mut model, &snap, KeyCode::Enter);
    assert_eq!(
        updates_change(&actions),
        fbtt_core::UpdatesChange { check: true },
        "the Save row did not send the section"
    );

    // A view that carries no version shows no `Version` line at all, rather than one with
    // nothing after it.
    let no_version = with_updates(Some(fbtt_core::UpdatesView {
        check: Some(false),
        version: String::new(),
        available: None,
    }));
    let model = open_at(&no_version, 7, "Check for updates automatically");
    let text = Screen::new(&model, &no_version, 120, 40).text();
    assert!(
        !text.contains("Version"),
        "an empty version still shows a Version line:\n{text}"
    );
}

#[test]
fn the_updates_section_is_hidden_for_an_older_server() {
    let snap = with_updates(None);
    let mut model = open(&snap);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("Advanced"), "Advanced is not listed:\n{text}");
    assert!(
        !text.contains("Updates"),
        "the older server lists the Updates section:\n{text}"
    );
    // Down walks the visible list and stops at the last of it: the hidden section is not below.
    down(&mut model, &snap, 7);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("> Advanced"),
        "Down walked off the list:\n{text}"
    );
    // And the section is not there to open either.
    press(&mut model, &snap, KeyCode::Tab);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        !text.contains("Check for updates automatically"),
        "the hidden section opened:\n{text}"
    );
}

#[test]
fn the_section_shows_a_found_update_display_safe() {
    // A server's version and address are remote text: control and format characters gone and
    // runs of spaces collapsed before they are drawn, the way every other remote string on this
    // screen is. Each of the three lines carries its own marker, so dropping the call from any
    // one of them fails here.
    let updates = fbtt_core::UpdatesView {
        check: Some(true),
        version: "\u{202e}0.5.8   EVIL".to_string(),
        available: Some(fbtt_core::Available {
            version: "0.6.0\u{7} FOUND   UPDATE".to_string(),
            url: "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0\u{202e} TAIL   END"
                .to_string(),
        }),
    };
    let snap = with_updates(Some(updates));
    let model = open_at(&snap, 7, "Check for updates automatically");
    let text = Screen::new(&model, &snap, 120, 40).text();
    // Each of the three lines carries its own marker and its own message, so a mutation that
    // drops the call from one line names that line.
    assert!(
        text.contains("Version 0.5.8 EVIL"),
        "the running version was not drawn safely:\n{text}"
    );
    assert!(
        text.contains("Version 0.6.0 FOUND UPDATE is available."),
        "the available version was not drawn safely:\n{text}"
    );
    assert!(
        text.contains(
            "https://github.com/featherbitplatform/featherbittorrent/releases/tag/v0.6.0 TAIL END"
        ),
        "the release address was not drawn safely:\n{text}"
    );
    assert!(
        !text.contains('\u{202e}') && !text.contains('\u{7}'),
        "a control or format character reached the screen:\n{text}"
    );
}

#[test]
fn a_too_old_updates_answer_says_so_in_place_of_the_section() {
    let snap = with_updates(Some(updates_view(Some(false), None)));
    let mut model = open_at(&snap, 7, "Check for updates automatically");
    press(&mut model, &snap, KeyCode::Char(' '));
    let _ = model.handle_key(ctrl_s(), &snap);
    let _ = model.push_notice(Notice::Error(TOO_OLD.to_string()), Instant::now());
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains(TOO_OLD), "{text}");
    assert!(
        !text.contains("Check for updates automatically"),
        "the too-old section still shows its fields:\n{text}"
    );
    assert!(!is_dirty(&mut model, &snap), "a too-old section is dirty");
}

#[test]
fn the_selection_leaves_a_section_that_went_away() {
    // A view without the Updates section, arriving while the section is open and holding
    // something unsaved: the section leaves the list, the selection moves to the last section
    // the list still has, and the keys go back to the list.
    let snap = with_updates(Some(updates_view(Some(false), None)));
    let mut model = open_at(&snap, 7, "Check for updates automatically");
    press(&mut model, &snap, KeyCode::Char(' '));
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(text.contains("[x]"), "the switch did not toggle:\n{text}");
    let without = with_updates(None);
    model.sync_selection(&without);
    let text = Screen::new(&model, &without, 120, 40).text();
    assert!(
        !text.contains("Updates"),
        "the section is still listed:\n{text}"
    );
    assert!(
        text.contains("> Advanced"),
        "the selection did not leave the section that went away:\n{text}"
    );
    // The view that carries the section again - the same one the run started on, switch off -
    // brings it back drawn off, and the screen holds nothing unsaved: the hidden form's toggle
    // was thrown away when the section went away, and a dirty form is left alone by `fill`, so
    // the stale toggle would come back with the section.
    model.sync_selection(&snap);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("Check for updates automatically"),
        "the section did not come back:\n{text}"
    );
    assert!(
        text.contains("[ ]"),
        "the hidden form kept its unsaved toggle:\n{text}"
    );
    assert!(
        !is_dirty(&mut model, &snap),
        "the screen still holds something unsaved"
    );

    // A server that turns out to have no settings routes at all does the same.
    let mut model = open_at(&snap, 7, "Check for updates automatically");
    press(&mut model, &snap, KeyCode::Char(' '));
    let mut unsupported = library();
    unsupported.settings = SettingsState::Unsupported;
    model.sync_selection(&unsupported);
    let text = Screen::new(&model, &unsupported, 120, 40).text();
    assert!(
        !text.contains("Updates"),
        "the section is still listed on a server with no settings routes:\n{text}"
    );
    assert!(
        text.contains("> Advanced"),
        "the selection did not leave the section on a server with no settings routes:\n{text}"
    );
    model.sync_selection(&snap);
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("[ ]"),
        "the hidden form kept its unsaved toggle:\n{text}"
    );
    assert!(
        !is_dirty(&mut model, &snap),
        "the screen still holds something unsaved"
    );
}

#[test]
fn the_toggled_updates_switch_is_an_unsaved_change() {
    let snap = with_updates(Some(updates_view(Some(false), None)));
    let mut model = open_at(&snap, 7, "Check for updates automatically");
    press(&mut model, &snap, KeyCode::Char(' '));
    // Esc asks instead of leaving: the toggled switch is an unsaved change like any other
    // section's, and the question names the section it is about.
    assert!(press(&mut model, &snap, KeyCode::Esc).is_empty());
    assert!(model.settings.is_some(), "Esc left with unsaved changes");
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("You have unsaved changes in Updates."),
        "the unsaved-changes question does not cover the switch:\n{text}"
    );
    // And `d` throws the toggle away and goes back to the torrents.
    assert!(model.handle_key(letter('d'), &snap).is_empty());
    assert!(model.settings.is_none());
}

#[test]
fn the_unsaved_question_goes_with_the_section() {
    let snap = with_updates(Some(updates_view(Some(false), None)));
    let mut model = open_at(&snap, 7, "Check for updates automatically");
    press(&mut model, &snap, KeyCode::Char(' '));
    // Esc asks about the toggled switch: the question is up while the section is open, and it
    // names that section.
    press(&mut model, &snap, KeyCode::Esc);
    let text = Screen::new(&model, &snap, 120, 40).text();
    assert!(
        text.contains("You have unsaved changes in Updates."),
        "the unsaved-changes question is not up:\n{text}"
    );
    // A view without the section takes it away: the question goes with the section it asks
    // about - the form it was asked of is clean now - and the screen is left on the list with
    // nothing asked, so Esc leaves at once.
    let without = with_updates(None);
    model.sync_selection(&without);
    let text = Screen::new(&model, &without, 120, 40).text();
    assert!(
        !text.contains("You have unsaved changes"),
        "the question outlived the section it asked about:\n{text}"
    );
    assert!(press(&mut model, &without, KeyCode::Esc).is_empty());
    assert!(
        model.settings.is_none(),
        "Esc did not leave the settings screen"
    );
}
