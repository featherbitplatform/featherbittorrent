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
    model.tick(start + std::time::Duration::from_secs(9));
    assert!(
        model.handle_key(ctrl_s(), &snap).is_empty(),
        "timed out too early"
    );
    model.tick(start + std::time::Duration::from_secs(11));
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
    model.tick(start + std::time::Duration::from_secs(11));
    assert_eq!(
        model.handle_key(ctrl_s(), &snap).len(),
        1,
        "the retry did not go out"
    );
    // The retry is answered: that answer is the retry's, not a leftover of the timed-out send.
    let _ = model.push_notice(
        Notice::Info("Saved.".to_string()),
        start + std::time::Duration::from_secs(12),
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
    model.tick(start + std::time::Duration::from_secs(11));
    // A new save, answered well after the discarded one could still be answered.
    press(&mut model, &snap, KeyCode::Down);
    press(&mut model, &snap, KeyCode::Tab);
    replace_field(&mut model, &snap, "66");
    assert_eq!(model.handle_key(ctrl_s(), &snap).len(), 1);
    let _ = model.push_notice(
        Notice::Info("Saved.".to_string()),
        start + std::time::Duration::from_secs(12),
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
