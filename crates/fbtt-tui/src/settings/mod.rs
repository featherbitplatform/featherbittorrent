//! The full-screen settings view: a list of sections on the left and one section's fields on the
//! right, as the web page lays it out.
//!
//! The screen holds what is being typed and nothing else of the engine's: it reads the settings out of
//! the snapshot ([`SettingsState`]) and answers with a [`Command`] for the runtime to send, so it never
//! waits on the network or the disk. Each section has its own `Save`. A form is dirty when what it holds
//! differs from the values it was filled with, and a dirty form is never refilled from a snapshot, so a
//! refresh cannot take away what somebody is in the middle of typing.
//!
//! Paths in a [`SettingsView`] are raw, because they go back to the server as they came. The forms keep
//! them raw; the drawing code in `view/settings.rs` passes every one through `fbt::display_safe`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use fbtt_core::config::player_problem;
use fbtt_core::proxy::ProxyHealth;
use fbtt_core::{
    AdvancedChange, AdvancedView, AltSpeedConfig, Available, BlocklistState, ClockTime, Command,
    ConnectionChange, ConnectionView, Day, DownloadsChange, DownloadsView, Encryption, ForcedOff,
    LiveLimits, Notice, OnCompleteSet, PasswordChange, PasswordStorage, PlayerConfig,
    PrivacyConfig, PrivacyView, ProxyChange, ProxyType, ProxyView, Schedule, SeedAction,
    SeedingConfig, SettingsChange, SettingsCommand, SettingsProblem, SettingsState, SettingsView,
    Snapshot, UpdatesChange, UpdatesView, validate_advanced, validate_alt_speed,
    validate_blocklist_source, validate_connection, validate_seeding,
};

use crate::modal::{Input, Masked, type_into, type_into_masked};

/// The refusal a server too old for the settings routes gets, in the plan's words.
pub(crate) const TOO_OLD: &str =
    "This server is too old to change its settings here. Update it to change them.";
/// Where the run-a-program setting lives when this screen may not change it.
pub(crate) const SET_IN_CONFIG: &str = "Set in the server's config file";

/// The sections the terminal has, in the order the web page lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiSection {
    /// Folders, the paused switch, the watch folder and the program run on completion.
    Downloads,
    /// The rates and the queue counts.
    Speed,
    /// The proxy: its type, address and login.
    Proxy,
    /// The seeding limits and the action taken when one is reached.
    Seeding,
    /// The listening port, port forwarding, the two peer limits and encryption.
    Connection,
    /// The discovery switches, the network interface and the blocklist.
    Privacy,
    /// The disk cache and the two disk switches, and this machine's player.
    Advanced,
    /// The update check's switch, the running version and the update known, if any. Not in the
    /// list while the settings know nothing about it: a server from before the check answers
    /// without the section, and then there is no question, no section and no marker anywhere.
    Updates,
}

/// Every section, top to bottom. Updates is last, and hidden while the settings know nothing
/// about it (see [`TuiSection::Updates`]); [`SettingsScreen::sections`] is where the list is
/// filtered, and everything that walks the sections reads it from there.
pub(crate) const SECTIONS: [TuiSection; 8] = [
    TuiSection::Downloads,
    TuiSection::Speed,
    TuiSection::Proxy,
    TuiSection::Seeding,
    TuiSection::Connection,
    TuiSection::Privacy,
    TuiSection::Advanced,
    TuiSection::Updates,
];

/// What the proxy section says when the host is empty.
pub(crate) const NO_HOST: &str = "Enter the proxy's host name or address.";
/// What it says when the port is not a number from 1 to 65535.
pub(crate) const BAD_PORT: &str = "The port must be a number from 1 to 65535.";
/// Shown under the password field when the host or port was edited while a password is saved.
pub(crate) const NEW_ADDRESS: &str =
    "Enter the password again when the proxy's host or port changes.";
/// What a set proxy turns off.
pub(crate) const PROXY_HELP: &str = "While a proxy is set, every connection goes through it. Incoming connections, port forwarding and local peer discovery are off, so you may see fewer peers.";
/// What an HTTP proxy turns off on top of that.
pub(crate) const HTTP_HELP: &str =
    "An HTTP proxy carries TCP only, so the DHT, uTP and UDP trackers are off too.";
/// Shown when the proxy answers TCP but will not relay UDP.
pub(crate) const UDP_LINE: &str =
    "This proxy does not relay UDP, so the DHT and UDP trackers are off";
/// What the seeding section says about the limits.
pub(crate) const SEEDING_HELP: &str =
    "Limits apply to queued torrents, not to ones you started by force.";
/// What the connection section says while a proxy keeps incoming connections off.
pub(crate) const INCOMING_OFF_NOTE: &str =
    "While a proxy is set, incoming connections and port forwarding are off.";
/// What the interface row says about the binding.
pub(crate) const INTERFACE_HELP: &str =
    "Traffic leaves only through this interface. Names are still looked up by the system.";
/// Beside a privacy switch the proxy rule keeps off.
pub(crate) const OFF_FOR_PROXY: &str = "Off while a proxy is set";
/// Beside local peer discovery while an interface binding keeps it off and no proxy is set.
pub(crate) const OFF_FOR_INTERFACE: &str = "Off while a network interface is set";
/// Beside a switch kept off by anything else (a `serve --offline` run), which names no proxy.
pub(crate) const OFF_THIS_RUN: &str = "Off for this run";
/// Under the `Player` sub-heading: the player is not the engine's but the terminal client's own, the
/// plan's words for it.
pub(crate) const PLAYER_HELP: &str = "The player belongs to the machine the TUI runs on.";
/// Under the Updates section's switch: what the check does, and the one thing it never does.
pub(crate) const UPDATES_HELP: &str =
    "Asks GitHub once a day for a newer version; nothing is downloaded";

impl TuiSection {
    /// The title the list and the section's heading show.
    pub fn title(self) -> &'static str {
        match self {
            TuiSection::Downloads => "Downloads",
            TuiSection::Speed => "Speed",
            TuiSection::Proxy => "Proxy",
            TuiSection::Seeding => "Seeding",
            TuiSection::Connection => "Connection",
            TuiSection::Privacy => "Privacy",
            TuiSection::Advanced => "Advanced",
            TuiSection::Updates => "Updates",
        }
    }
}

/// What a press asks of the model.
#[derive(Debug, PartialEq)]
pub(crate) enum ScreenAnswer {
    /// Nothing leaves the screen.
    Stay,
    /// Back to the torrents.
    Close,
    /// Something for the backend; the screen stays up for the answer.
    Send(Command),
}

/// Which half of the screen takes the keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// The section list.
    List,
    /// The fields of the open section.
    Fields,
}

/// What a person leaving with unsaved changes was about to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    /// Go back to the torrents.
    Leave,
    /// Open another section.
    Section(TuiSection),
}

/// The values a save carried, kept until its answer comes back. What the section holds as saved
/// afterwards is exactly this, whatever was typed since.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SentValues {
    /// The five speed texts, and the limits themselves when they went out through `SetLimits`, which
    /// the backend does not acknowledge: the next snapshot that carries them is the answer.
    Speed([String; 5], Option<LiveLimits>),
    /// The alternative half's values, the same way a Speed save carries the five.
    AltSpeed(AltValues),
    /// The downloads texts and the switch.
    Downloads([String; 4], bool),
    /// The proxy's texts, and what was done with the password. Never the password itself.
    Proxy(ProxyBase, PasswordSent),
    /// The seeding section's texts and the action.
    Seeding(SeedingBase),
    /// The connection section's texts, switches and encryption.
    Connection(ConnectionBase),
    /// The privacy section's switches, interface and blocklist text.
    Privacy(PrivacyBase),
    /// The Advanced section's disk half: the cache text and the two switches.
    Advanced(AdvancedBase),
    /// The update check's switch, as a save carried it.
    Updates(bool),
    /// The player's program and arguments, as typed. A `Command::SavePlayer` is answered the way a
    /// settings save is (`Saved.` or a refusal), so it goes out as a save of its own and only one
    /// save is ever out: an answer always belongs to the values this names. Beside them, the player as it
    /// went out, which is what the form saves again while it is left untouched.
    Player(PlayerBase, PlayerConfig),
}

/// What a notice did to the screen: whether the screen should close, and the command it owes
/// the backend. The command is the alternative change, sent once the normal change has been
/// answered well.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NoticeAnswer {
    /// The screen is closed.
    pub close: bool,
    /// The command the screen owes the backend.
    pub command: Option<Command>,
}

impl NoticeAnswer {
    fn stay() -> NoticeAnswer {
        NoticeAnswer {
            close: false,
            command: None,
        }
    }

    fn close() -> NoticeAnswer {
        NoticeAnswer {
            close: true,
            command: None,
        }
    }

    fn send(command: Command) -> NoticeAnswer {
        NoticeAnswer {
            close: false,
            command: Some(command),
        }
    }
}

/// The sections a server with the settings routes may still lack, newer than the routes themselves:
/// a save of one answered with [`TOO_OLD`] marks only that section too old.
const TOO_OLD_ROUTES: [TuiSection; 5] = [
    TuiSection::Seeding,
    TuiSection::Connection,
    TuiSection::Privacy,
    TuiSection::Advanced,
    TuiSection::Updates,
];

/// What a proxy save did with the password, without holding it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PasswordSent {
    Keep,
    Clear,
    Set,
}

/// A save that went out and has not been answered yet.
#[derive(Debug, Clone, PartialEq, Eq)]
struct InFlight {
    section: TuiSection,
    sent: SentValues,
    /// What to do once the save is answered well.
    pending: Option<Pending>,
    /// The first clock reading after the send, which the timeout counts from. The screen has no
    /// clock of its own: the model's tick is its time.
    started: Option<Instant>,
}

/// How long a save may go unanswered before the screen gives up waiting for it. A remote call gives
/// up after 30 seconds, so this covers one full request with room to spare: an ordinary slow answer
/// is not reported as missing. A save that waits behind other calls or a new sign-in can still take
/// longer, and then the screen says [`NO_ANSWER`] although the save may yet go through.
const SAVE_TIMEOUT: Duration = Duration::from_secs(35);
/// What the screen says when that happens.
const NO_ANSWER: &str = "No answer from the server.";
/// How long an answer to a save that was given up on is still taken for that save and not for a
/// newer one.
const LATE_ANSWER: Duration = Duration::from_secs(75);
/// How long `Update now` is waited on for a refusal. The server answers that route within 10 seconds.
const UPDATE_WAIT: Duration = Duration::from_secs(10);

/// The one notice a good save is answered with.
const SAVED: &str = "Saved.";

/// One row of the downloads section a cursor can stand on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DownloadsRow {
    Default,
    Unfinished,
    Paused,
    Watch,
    Program,
    Save,
}

/// One row of the Speed section a cursor can stand on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpeedRow {
    /// The five running-rate and queue-count fields.
    Download,
    Upload,
    ActiveDownloads,
    ActiveSeeds,
    ActiveTotal,
    /// The alternative pair, only when the snapshot knows the switch.
    AltDownload,
    AltUpload,
    /// The schedule's switch.
    ScheduleEnabled,
    /// The window's start, typed as `HH:MM`.
    From,
    /// The window's end, typed as `HH:MM`.
    To,
    /// A day, 0 is Monday to 6 is Sunday.
    Day(usize),
    Save,
}

/// The row of the five normal fields `index` holds.
pub(crate) fn normal_row(index: usize) -> SpeedRow {
    match index {
        0 => SpeedRow::Download,
        1 => SpeedRow::Upload,
        2 => SpeedRow::ActiveDownloads,
        3 => SpeedRow::ActiveSeeds,
        _ => SpeedRow::ActiveTotal,
    }
}

/// The seven days, Monday first, as the rows name them.
pub(crate) const DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
/// The seven days, Monday first, as the config names them.
const DAYS: [Day; 7] = [
    Day::Mon,
    Day::Tue,
    Day::Wed,
    Day::Thu,
    Day::Fri,
    Day::Sat,
    Day::Sun,
];

/// One row of the seeding section a cursor can stand on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SeedingRow {
    Ratio,
    Minutes,
    Action,
    Save,
}

/// The seeding section's texts and the action, as a form was filled with them and as a save carried them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SeedingBase {
    ratio: String,
    minutes: String,
    action: SeedAction,
}

/// The values of the alternative half as a form was filled with them, and as a save carried them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AltValues {
    download: String,
    upload: String,
    enabled: bool,
    from: String,
    to: String,
    days: [bool; 7],
}

/// The rates and queue counts, and the alternative pair and its schedule, as fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpeedForm {
    /// Download, upload, active downloads, active seeds, active total.
    pub(crate) fields: [Input; 5],
    /// The alternative rates, typed like the normal pair.
    pub(crate) alt_download: Input,
    pub(crate) alt_upload: Input,
    /// The schedule's switch.
    pub(crate) schedule_enabled: bool,
    /// The window's start, typed as `HH:MM`.
    pub(crate) from: Input,
    /// The window's end, typed as `HH:MM`.
    pub(crate) to: Input,
    /// The days the window covers, Monday first.
    pub(crate) days: [bool; 7],
    /// The switch the form was filled with: the saved section carries it.
    pub(crate) active: bool,
    /// Whether the alternative rows are shown: the snapshot knows the switch.
    pub(crate) alt_visible: bool,
    /// The texts the normal fields were filled with.
    base: [String; 5],
    /// The alternative values the form was filled with.
    alt_base: AltValues,
    /// The row refused last, drawn red.
    pub(crate) invalid: Option<SpeedRow>,
    /// The row the cursor is on, as an index into [`SpeedForm::rows`].
    pub(crate) row: usize,
}

impl SpeedForm {
    fn new(limits: &LiveLimits, alt: Option<&AltSpeedConfig>) -> SpeedForm {
        let count = |count: Option<usize>| count.map_or(String::new(), |count| count.to_string());
        let texts = [
            limits.download_kib.to_string(),
            limits.upload_kib.to_string(),
            count(limits.active_downloads),
            count(limits.active_seeds),
            count(limits.active_total),
        ];
        let default_alt = AltSpeedConfig::default();
        let alt = alt.unwrap_or(&default_alt);
        let from = clock_time_text(alt.schedule.from);
        let to = clock_time_text(alt.schedule.to);
        let days = days_to_bools(&alt.schedule.days);
        SpeedForm {
            fields: texts.clone().map(Input::new),
            alt_download: Input::new(alt.download_kib.to_string()),
            alt_upload: Input::new(alt.upload_kib.to_string()),
            schedule_enabled: alt.schedule.enabled,
            from: Input::new(from.clone()),
            to: Input::new(to.clone()),
            days,
            active: alt.active,
            alt_visible: false,
            base: texts,
            alt_base: AltValues {
                download: alt.download_kib.to_string(),
                upload: alt.upload_kib.to_string(),
                enabled: alt.schedule.enabled,
                from,
                to,
                days,
            },
            invalid: None,
            row: 0,
        }
    }

    /// The rows the cursor visits: the five normal fields, the alternative fields when the
    /// snapshot knows the switch, then `Save`.
    pub(crate) fn rows(&self) -> Vec<SpeedRow> {
        let mut rows = vec![
            SpeedRow::Download,
            SpeedRow::Upload,
            SpeedRow::ActiveDownloads,
            SpeedRow::ActiveSeeds,
            SpeedRow::ActiveTotal,
        ];
        if self.alt_visible {
            rows.push(SpeedRow::AltDownload);
            rows.push(SpeedRow::AltUpload);
            rows.push(SpeedRow::ScheduleEnabled);
            rows.push(SpeedRow::From);
            rows.push(SpeedRow::To);
            for day in 0..7 {
                rows.push(SpeedRow::Day(day));
            }
        }
        rows.push(SpeedRow::Save);
        rows
    }

    pub(crate) fn current(&self) -> SpeedRow {
        let rows = self.rows();
        rows[self.row.min(rows.len() - 1)]
    }

    fn input_mut(&mut self, row: SpeedRow) -> Option<&mut Input> {
        match row {
            SpeedRow::Download => Some(&mut self.fields[0]),
            SpeedRow::Upload => Some(&mut self.fields[1]),
            SpeedRow::ActiveDownloads => Some(&mut self.fields[2]),
            SpeedRow::ActiveSeeds => Some(&mut self.fields[3]),
            SpeedRow::ActiveTotal => Some(&mut self.fields[4]),
            SpeedRow::AltDownload => Some(&mut self.alt_download),
            SpeedRow::AltUpload => Some(&mut self.alt_upload),
            SpeedRow::From => Some(&mut self.from),
            SpeedRow::To => Some(&mut self.to),
            _ => None,
        }
    }

    fn values(&self) -> [String; 5] {
        self.fields.clone().map(|field| field.text)
    }

    fn alt_values(&self) -> AltValues {
        AltValues {
            download: self.alt_download.text.clone(),
            upload: self.alt_upload.text.clone(),
            enabled: self.schedule_enabled,
            from: self.from.text.clone(),
            to: self.to.text.clone(),
            days: self.days,
        }
    }

    fn normal_dirty(&self) -> bool {
        self.values() != self.base
    }

    fn alt_dirty(&self) -> bool {
        self.alt_visible && self.alt_values() != self.alt_base
    }

    fn dirty(&self) -> bool {
        self.normal_dirty() || self.alt_dirty()
    }

    fn discard(&mut self) {
        let row = self.row;
        for (field, base) in self.fields.iter_mut().zip(&self.base) {
            *field = Input::new(base.clone());
        }
        self.alt_download = Input::new(self.alt_base.download.clone());
        self.alt_upload = Input::new(self.alt_base.upload.clone());
        self.schedule_enabled = self.alt_base.enabled;
        self.from = Input::new(self.alt_base.from.clone());
        self.to = Input::new(self.alt_base.to.clone());
        self.days = self.alt_base.days;
        self.invalid = None;
        self.row = row;
    }

    /// The five numbers as one change, or `None` with the field that is not a number marked.
    fn limits(&mut self) -> Option<LiveLimits> {
        let mut values = [0u64; 5];
        for (index, field) in self.fields.iter().enumerate() {
            let Some(value) = number(&field.text) else {
                self.invalid = Some(normal_row(index));
                self.row = index;
                return None;
            };
            values[index] = value;
        }
        Some(LiveLimits {
            download_kib: values[0],
            upload_kib: values[1],
            active_downloads: queue_count(values[2]),
            active_seeds: queue_count(values[3]),
            active_total: queue_count(values[4]),
        })
    }

    /// The alternative section as a change, or the row it was refused on and the line to answer it
    /// with: the rates and the window are checked here, and the day list through the core's own
    /// check, so the line a person reads is the same one the backend would answer with. A refused
    /// field is marked and the cursor is moved to it, the same way the five normal fields are.
    fn alt_config(&mut self) -> Result<AltSpeedConfig, (Option<SpeedRow>, Option<&'static str>)> {
        let download = number(&self.alt_download.text);
        let upload = number(&self.alt_upload.text);
        if download.is_none() || upload.is_none() {
            let row = if download.is_none() {
                SpeedRow::AltDownload
            } else {
                SpeedRow::AltUpload
            };
            self.mark(row);
            return Err((Some(row), None));
        }
        let from = ClockTime::parse(&self.from.text);
        let to = ClockTime::parse(&self.to.text);
        if from.is_none() || to.is_none() {
            let row = if from.is_none() {
                SpeedRow::From
            } else {
                SpeedRow::To
            };
            self.mark(row);
            return Err((Some(row), Some(SettingsProblem::BadClockTime.message())));
        }
        let config = AltSpeedConfig {
            download_kib: download.unwrap(),
            upload_kib: upload.unwrap(),
            active: self.active,
            schedule: Schedule {
                enabled: self.schedule_enabled,
                from: from.unwrap(),
                to: to.unwrap(),
                days: days_from_bools(&self.days),
            },
        };
        // The day list has no field to mark: the line says why and the cursor stays where it is.
        validate_alt_speed(&config).map_err(|problem| (None, Some(problem.message())))?;
        Ok(config)
    }

    /// Marks the row and moves the cursor to it, the way the five normal fields are marked.
    fn mark(&mut self, row: SpeedRow) {
        self.invalid = Some(row);
        self.row = self.rows().iter().position(|r| *r == row).unwrap_or(0);
    }
}

/// The window's times, as the text fields hold them: two digits, a colon and two digits, the
/// way the core prints them.
fn clock_time_text(time: ClockTime) -> String {
    format!("{:02}:{:02}", time.hour, time.minute)
}

/// The days of a schedule as seven switches, Monday first.
fn days_to_bools(days: &[Day]) -> [bool; 7] {
    let mut bools = [false; 7];
    for &day in days {
        if let Some(index) = DAYS.iter().position(|d| *d == day) {
            bools[index] = true;
        }
    }
    bools
}

/// The seven switches as a day list, Monday to Sunday, whatever order they were switched in.
fn days_from_bools(bools: &[bool; 7]) -> Vec<Day> {
    DAYS.iter()
        .zip(bools)
        .filter(|(_, on)| **on)
        .map(|(day, _)| *day)
        .collect()
}

/// The downloads section: three folders, a switch and a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DownloadsForm {
    pub(crate) default_dir: Input,
    pub(crate) unfinished_dir: Input,
    pub(crate) watch_dir: Input,
    /// The program, as typed. Only a field when `editable`.
    pub(crate) program: Input,
    pub(crate) paused: bool,
    /// Whether this surface may change the program at all.
    pub(crate) editable: bool,
    /// The latest complaints about the watch folder and the program, for display.
    pub(crate) watch_problem: Option<String>,
    pub(crate) on_complete_problem: Option<String>,
    /// The values the form was filled with: default, unfinished, watch, program, paused.
    base: ([String; 4], bool),
    /// The row the cursor is on, as an index into [`DownloadsForm::rows`].
    pub(crate) row: usize,
}

fn raw(path: &Option<PathBuf>) -> String {
    path.as_ref()
        .map_or(String::new(), |path| path.to_string_lossy().into_owned())
}

/// A typed folder as a path: nothing typed is no folder.
fn typed_path(text: &str) -> Option<PathBuf> {
    let text = text.trim();
    (!text.is_empty()).then(|| PathBuf::from(text))
}

impl DownloadsForm {
    fn new(view: &DownloadsView) -> DownloadsForm {
        let texts = [
            view.default_dir.to_string_lossy().into_owned(),
            raw(&view.unfinished_dir),
            raw(&view.watch_dir),
            raw(&view.on_complete.program),
        ];
        DownloadsForm {
            default_dir: Input::new(texts[0].clone()),
            unfinished_dir: Input::new(texts[1].clone()),
            watch_dir: Input::new(texts[2].clone()),
            program: Input::new(texts[3].clone()),
            paused: view.start_paused,
            editable: view.on_complete.editable,
            watch_problem: view.watch_problem.clone(),
            on_complete_problem: view.on_complete_problem.clone(),
            base: (texts, view.start_paused),
            row: 0,
        }
    }

    /// The rows the cursor visits: the program is one only when it can be changed here.
    pub(crate) fn rows(&self) -> Vec<DownloadsRow> {
        let mut rows = vec![
            DownloadsRow::Default,
            DownloadsRow::Unfinished,
            DownloadsRow::Paused,
            DownloadsRow::Watch,
        ];
        if self.editable {
            rows.push(DownloadsRow::Program);
        }
        rows.push(DownloadsRow::Save);
        rows
    }

    fn current(&self) -> DownloadsRow {
        let rows = self.rows();
        rows[self.row.min(rows.len() - 1)]
    }

    fn input_mut(&mut self, row: DownloadsRow) -> Option<&mut Input> {
        match row {
            DownloadsRow::Default => Some(&mut self.default_dir),
            DownloadsRow::Unfinished => Some(&mut self.unfinished_dir),
            DownloadsRow::Watch => Some(&mut self.watch_dir),
            DownloadsRow::Program => Some(&mut self.program),
            DownloadsRow::Paused | DownloadsRow::Save => None,
        }
    }

    fn values(&self) -> ([String; 4], bool) {
        (
            [
                self.default_dir.text.clone(),
                self.unfinished_dir.text.clone(),
                self.watch_dir.text.clone(),
                self.program.text.clone(),
            ],
            self.paused,
        )
    }

    fn dirty(&self) -> bool {
        self.values() != self.base
    }

    fn discard(&mut self) {
        let row = self.row;
        let ([default, unfinished, watch, program], paused) = self.base.clone();
        self.default_dir = Input::new(default);
        self.unfinished_dir = Input::new(unfinished);
        self.watch_dir = Input::new(watch);
        self.program = Input::new(program);
        self.paused = paused;
        self.row = row;
    }

    /// The whole section as a change. The program is named only when this surface may change it and
    /// the person did: leaving it out keeps what the server has.
    fn change(&self) -> DownloadsChange {
        let on_complete = if self.editable && self.program.text != self.base.0[3] {
            Some(OnCompleteSet {
                program: typed_path(&self.program.text),
            })
        } else {
            None
        };
        DownloadsChange {
            default_dir: PathBuf::from(self.default_dir.text.trim()),
            unfinished_dir: typed_path(&self.unfinished_dir.text),
            start_paused: self.paused,
            watch_dir: typed_path(&self.watch_dir.text),
            on_complete,
        }
    }
}

/// The proxy fields as texts: what a form was filled with and what a save carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProxyBase {
    pub(crate) kind: ProxyType,
    pub(crate) host: String,
    pub(crate) port: String,
    pub(crate) username: String,
}

/// One row of the proxy section a cursor can stand on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProxyRow {
    Type,
    Host,
    Port,
    User,
    Password,
    ClearPassword,
    Save,
}

/// The proxy section: a type, an address, a login. The password lives only in a masked field and is
/// never filled in from a view: the view says whether one is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProxyForm {
    pub(crate) kind: ProxyType,
    pub(crate) host: Input,
    pub(crate) port: Input,
    pub(crate) username: Input,
    pub(crate) password: Masked,
    /// The stored password is to be removed with the next save.
    pub(crate) clear: bool,
    /// Whether a password is stored, and where it is kept.
    pub(crate) stored: bool,
    pub(crate) storage: PasswordStorage,
    base: ProxyBase,
    /// The field refused last, drawn red.
    pub(crate) invalid: Option<ProxyRow>,
    /// The row the cursor is on, as an index into [`ProxyForm::rows`].
    pub(crate) row: usize,
}

/// The proxy type after `kind`, in the order the form lists them.
fn next_kind(kind: &ProxyType) -> ProxyType {
    match kind {
        ProxyType::None => ProxyType::Http,
        ProxyType::Http => ProxyType::Socks5,
        _ => ProxyType::None,
    }
}

impl ProxyForm {
    fn new(view: &ProxyView) -> ProxyForm {
        let kind = match view.kind {
            ProxyType::Http => ProxyType::Http,
            ProxyType::Socks5 => ProxyType::Socks5,
            _ => ProxyType::None,
        };
        let set = kind != ProxyType::None;
        let base = ProxyBase {
            host: if set {
                view.host.clone()
            } else {
                String::new()
            },
            port: if set && view.port != 0 {
                view.port.to_string()
            } else {
                String::new()
            },
            username: if set {
                view.username.clone().unwrap_or_default()
            } else {
                String::new()
            },
            kind: kind.clone(),
        };
        ProxyForm {
            kind,
            host: Input::new(base.host.clone()),
            port: Input::new(base.port.clone()),
            username: Input::new(base.username.clone()),
            password: Masked::new(),
            clear: false,
            stored: set && view.password_saved,
            storage: view.password_storage,
            base,
            invalid: None,
            row: 0,
        }
    }

    /// The rows the cursor visits: with no proxy only the type and Save.
    pub(crate) fn rows(&self) -> Vec<ProxyRow> {
        let mut rows = vec![ProxyRow::Type];
        if self.kind != ProxyType::None {
            rows.extend([
                ProxyRow::Host,
                ProxyRow::Port,
                ProxyRow::User,
                ProxyRow::Password,
            ]);
            if self.stored && !self.clear {
                rows.push(ProxyRow::ClearPassword);
            }
        }
        rows.push(ProxyRow::Save);
        rows
    }

    fn current(&self) -> ProxyRow {
        let rows = self.rows();
        rows[self.row.min(rows.len() - 1)]
    }

    fn texts(&self) -> ProxyBase {
        ProxyBase {
            kind: self.kind.clone(),
            host: self.host.text.clone(),
            port: self.port.text.clone(),
            username: self.username.text.clone(),
        }
    }

    /// Whether the host or port differs from what the proxy was filled with.
    pub(crate) fn address_changed(&self) -> bool {
        self.host.text.trim() != self.base.host || self.port.text.trim() != self.base.port
    }

    /// The stored password cannot be kept for a new address: it has to be typed again or cleared.
    pub(crate) fn needs_password(&self) -> bool {
        self.stored
            && self.kind != ProxyType::None
            && self.address_changed()
            && self.password.is_empty()
            && !self.clear
    }

    /// Whether the placeholder `saved` belongs in the password field.
    pub(crate) fn shows_saved(&self) -> bool {
        self.stored && !self.clear && !self.address_changed()
    }

    fn dirty(&self) -> bool {
        self.texts() != self.base || !self.password.is_empty() || self.clear
    }

    fn discard(&mut self) {
        let row = self.row;
        let view_stored = self.stored;
        let storage = self.storage;
        let base = self.base.clone();
        *self = ProxyForm {
            kind: base.kind.clone(),
            host: Input::new(base.host.clone()),
            port: Input::new(base.port.clone()),
            username: Input::new(base.username.clone()),
            password: Masked::new(),
            clear: false,
            stored: view_stored,
            storage,
            base,
            invalid: None,
            row,
        };
    }

    fn cycle_kind(&mut self) {
        self.kind = next_kind(&self.kind);
        self.invalid = None;
    }

    /// The form as a change, or `None` with the refusal and the field it is about.
    fn change(&mut self) -> Result<(ProxyChange, PasswordSent), &'static str> {
        if self.kind == ProxyType::None {
            return Ok((
                ProxyChange {
                    kind: ProxyType::None,
                    host: String::new(),
                    port: 0,
                    username: None,
                    password: PasswordChange::Clear,
                },
                PasswordSent::Clear,
            ));
        }
        let host = self.host.text.trim().to_string();
        if host.is_empty() {
            self.invalid = Some(ProxyRow::Host);
            self.row = self
                .rows()
                .iter()
                .position(|r| *r == ProxyRow::Host)
                .unwrap_or(0);
            return Err(NO_HOST);
        }
        let port = self.port.text.trim();
        let port = if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) {
            port.parse::<u16>().ok().filter(|port| *port != 0)
        } else {
            None
        };
        let Some(port) = port else {
            self.invalid = Some(ProxyRow::Port);
            self.row = self
                .rows()
                .iter()
                .position(|r| *r == ProxyRow::Port)
                .unwrap_or(0);
            return Err(BAD_PORT);
        };
        let username = self.username.text.trim();
        let (password, sent) = if self.clear {
            (PasswordChange::Clear, PasswordSent::Clear)
        } else if !self.password.is_empty() {
            (
                PasswordChange::Set(self.password.text().to_string()),
                PasswordSent::Set,
            )
        } else {
            (PasswordChange::Keep, PasswordSent::Keep)
        };
        Ok((
            ProxyChange {
                kind: self.kind.clone(),
                host,
                port,
                username: (!username.is_empty()).then(|| username.to_string()),
                password,
            },
            sent,
        ))
    }
}

fn empty_proxy() -> ProxyView {
    ProxyView::default()
}

/// The Updates section before any view has carried it: never answered, no version read, nothing
/// known. The screen is hidden until a view says otherwise, so this only stands in for the form
/// until then.
fn empty_updates() -> UpdatesView {
    UpdatesView {
        check: None,
        version: String::new(),
        available: None,
    }
}

/// A decimal number as the seeding form types it: digits with an optional `.` and digits.
fn is_plain_ratio(text: &str) -> bool {
    let mut parts = text.split('.');
    let Some(whole) = parts.next() else {
        return false;
    };
    if whole.is_empty() || !whole.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(fraction) => {
            !fraction.is_empty()
                && fraction.chars().all(|c| c.is_ascii_digit())
                && parts.next().is_none()
        }
    }
}

/// The ratio field: empty is no limit; anything else is a plain decimal number.
fn parse_ratio(text: &str) -> Result<Option<f64>, ()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if !is_plain_ratio(text) {
        return Err(());
    }
    // The pattern above guarantees a finite decimal the parser accepts.
    let value: f64 = text.parse().map_err(|_| ())?;
    Ok(Some(value))
}

/// The minutes field: empty is no limit; anything else is digits only, a whole number.
fn parse_minutes(text: &str) -> Result<Option<u64>, ()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if !text.chars().all(|c| c.is_ascii_digit()) {
        return Err(());
    }
    let value: u64 = text.parse().map_err(|_| ())?;
    Ok(Some(value))
}

/// The seeding section: two optional limits and the action taken when one is reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SeedingForm {
    pub(crate) ratio: Input,
    pub(crate) minutes: Input,
    pub(crate) action: SeedAction,
    base: SeedingBase,
    /// The row refused last, drawn red.
    pub(crate) invalid: Option<SeedingRow>,
    /// The row the cursor is on, as an index into [`SeedingForm::rows`].
    pub(crate) row: usize,
}

impl SeedingForm {
    fn new(view: &SeedingConfig) -> SeedingForm {
        // A negative ratio or -0 (a hand-edited file) means no limit on the server: an empty field.
        let ratio = view
            .ratio
            .filter(|ratio| !ratio.is_sign_negative())
            .map(|ratio| ratio.to_string())
            .unwrap_or_default();
        let minutes = view
            .minutes
            .map(|minutes| minutes.to_string())
            .unwrap_or_default();
        let base = SeedingBase {
            ratio: ratio.clone(),
            minutes: minutes.clone(),
            action: view.action,
        };
        SeedingForm {
            ratio: Input::new(base.ratio.clone()),
            minutes: Input::new(base.minutes.clone()),
            action: view.action,
            base,
            invalid: None,
            row: 0,
        }
    }

    /// The rows the cursor visits: the two fields, the action, then `Save`.
    pub(crate) fn rows(&self) -> Vec<SeedingRow> {
        vec![
            SeedingRow::Ratio,
            SeedingRow::Minutes,
            SeedingRow::Action,
            SeedingRow::Save,
        ]
    }

    pub(crate) fn current(&self) -> SeedingRow {
        let rows = self.rows();
        rows[self.row.min(rows.len() - 1)]
    }

    fn input_mut(&mut self, row: SeedingRow) -> Option<&mut Input> {
        match row {
            SeedingRow::Ratio => Some(&mut self.ratio),
            SeedingRow::Minutes => Some(&mut self.minutes),
            _ => None,
        }
    }

    fn values(&self) -> SeedingBase {
        SeedingBase {
            ratio: self.ratio.text.clone(),
            minutes: self.minutes.text.clone(),
            action: self.action,
        }
    }

    fn dirty(&self) -> bool {
        self.values() != self.base
    }

    fn discard(&mut self) {
        let row = self.row;
        self.ratio = Input::new(self.base.ratio.clone());
        self.minutes = Input::new(self.base.minutes.clone());
        self.action = self.base.action;
        self.invalid = None;
        self.row = row;
    }

    /// The action flips between the two choices: the proxy form's Left and Right cycle.
    fn cycle_action(&mut self) {
        self.action = match self.action {
            SeedAction::Pause => SeedAction::Remove,
            SeedAction::Remove => SeedAction::Pause,
        };
        // Only the action row's own mark goes; a red field elsewhere stays red.
        if self.invalid == Some(SeedingRow::Action) {
            self.invalid = None;
        }
    }

    /// Marks the row and moves the cursor to it.
    fn mark(&mut self, row: SeedingRow) {
        self.invalid = Some(row);
        self.row = self.rows().iter().position(|r| *r == row).unwrap_or(0);
    }

    /// The section as a change, or the refusal and the row it is about. The syntax of the two
    /// fields is checked here, the ranges through the core's own check, so the line a person reads
    /// is the same one the backend would answer with.
    fn change(&mut self) -> Result<SeedingConfig, &'static str> {
        let ratio = match parse_ratio(&self.ratio.text) {
            Ok(ratio) => ratio,
            Err(()) => {
                self.mark(SeedingRow::Ratio);
                return Err(SettingsProblem::BadRatio.message());
            }
        };
        let minutes = match parse_minutes(&self.minutes.text) {
            Ok(minutes) => minutes,
            Err(()) => {
                self.mark(SeedingRow::Minutes);
                return Err(SettingsProblem::BadSeedMinutes.message());
            }
        };
        let config = SeedingConfig {
            ratio,
            minutes,
            action: self.action,
        };
        if let Err(problem) = validate_seeding(&config) {
            match problem {
                SettingsProblem::BadRatio => self.mark(SeedingRow::Ratio),
                SettingsProblem::BadSeedMinutes => self.mark(SeedingRow::Minutes),
                _ => {}
            }
            return Err(problem.message());
        }
        Ok(config)
    }
}

/// A whole number as the connection form types it: ASCII digits only, nothing else (no sign, no
/// point, no exponent). Spaces around it are ignored, as the seeding form ignores them. A number too
/// big for `u64` is no number.
fn plain_number(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// One row of the connection section a cursor can stand on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectionRow {
    Port,
    RandomPort,
    Upnp,
    Natpmp,
    MaxConnections,
    MaxPerTorrent,
    Encryption,
    Save,
}

const CONNECTION_ROWS: [ConnectionRow; 8] = [
    ConnectionRow::Port,
    ConnectionRow::RandomPort,
    ConnectionRow::Upnp,
    ConnectionRow::Natpmp,
    ConnectionRow::MaxConnections,
    ConnectionRow::MaxPerTorrent,
    ConnectionRow::Encryption,
    ConnectionRow::Save,
];

/// The connection section as a form was filled with it and as a save carried it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnectionBase {
    port: String,
    random_port: bool,
    upnp: bool,
    natpmp: bool,
    max: String,
    per: String,
    encryption: Encryption,
}

/// The connection section: the port, the forwarding switches, the two peer limits and encryption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnectionForm {
    pub(crate) port: Input,
    pub(crate) random_port: bool,
    pub(crate) upnp: bool,
    pub(crate) natpmp: bool,
    pub(crate) max: Input,
    pub(crate) per: Input,
    pub(crate) encryption: Encryption,
    base: ConnectionBase,
    /// The port the file holds, as the last view said: `Port in use now` is drawn against it.
    pub(crate) saved_port: u16,
    /// What the engine listens on now, as the last view said.
    pub(crate) port_in_use: Option<u16>,
    /// The proxy rule keeps incoming connections and forwarding off, as the last view said.
    pub(crate) incoming_off_for_proxy: bool,
    /// The row refused last, drawn red.
    pub(crate) invalid: Option<ConnectionRow>,
    /// The row the cursor is on, as an index into [`CONNECTION_ROWS`].
    pub(crate) row: usize,
}

impl ConnectionForm {
    fn new(view: &ConnectionView) -> ConnectionForm {
        let base = ConnectionBase {
            port: view.listen_port.to_string(),
            random_port: view.random_port,
            upnp: view.upnp,
            natpmp: view.natpmp,
            max: view.max_connections.to_string(),
            per: view.max_connections_per_torrent.to_string(),
            encryption: view.encryption,
        };
        ConnectionForm {
            port: Input::new(base.port.clone()),
            random_port: base.random_port,
            upnp: base.upnp,
            natpmp: base.natpmp,
            max: Input::new(base.max.clone()),
            per: Input::new(base.per.clone()),
            encryption: base.encryption,
            base,
            saved_port: view.listen_port,
            port_in_use: view.port_in_use,
            incoming_off_for_proxy: view.incoming_off_for_proxy,
            invalid: None,
            row: 0,
        }
    }

    pub(crate) fn current(&self) -> ConnectionRow {
        CONNECTION_ROWS[self.row.min(CONNECTION_ROWS.len() - 1)]
    }

    fn input_mut(&mut self, row: ConnectionRow) -> Option<&mut Input> {
        match row {
            ConnectionRow::Port => Some(&mut self.port),
            ConnectionRow::MaxConnections => Some(&mut self.max),
            ConnectionRow::MaxPerTorrent => Some(&mut self.per),
            _ => None,
        }
    }

    fn values(&self) -> ConnectionBase {
        ConnectionBase {
            port: self.port.text.clone(),
            random_port: self.random_port,
            upnp: self.upnp,
            natpmp: self.natpmp,
            max: self.max.text.clone(),
            per: self.per.text.clone(),
            encryption: self.encryption,
        }
    }

    fn dirty(&self) -> bool {
        self.values() != self.base
    }

    fn discard(&mut self) {
        let base = self.base.clone();
        self.port = Input::new(base.port);
        self.random_port = base.random_port;
        self.upnp = base.upnp;
        self.natpmp = base.natpmp;
        self.max = Input::new(base.max);
        self.per = Input::new(base.per);
        self.encryption = base.encryption;
        self.invalid = None;
    }

    /// The three policies in the order the plan names them, round and round.
    fn cycle_encryption(&mut self) {
        self.encryption = match self.encryption {
            Encryption::Preferred => Encryption::Forced,
            Encryption::Forced => Encryption::Disabled,
            Encryption::Disabled => Encryption::Preferred,
        };
    }

    fn mark(&mut self, row: ConnectionRow) {
        self.invalid = Some(row);
        self.row = CONNECTION_ROWS.iter().position(|r| *r == row).unwrap_or(0);
    }

    /// The section as a change, or the refusal. The texts must be plain numbers; the ranges are the
    /// core's own check, so the line is the one the backend would answer with.
    fn change(&mut self) -> Result<ConnectionChange, &'static str> {
        let Some(listen_port) = plain_number(&self.port.text).and_then(|n| u16::try_from(n).ok())
        else {
            self.mark(ConnectionRow::Port);
            return Err(SettingsProblem::BadPort.message());
        };
        let Some(max_connections) =
            plain_number(&self.max.text).and_then(|n| usize::try_from(n).ok())
        else {
            self.mark(ConnectionRow::MaxConnections);
            return Err(SettingsProblem::BadMaxConnections.message());
        };
        let Some(max_connections_per_torrent) =
            plain_number(&self.per.text).and_then(|n| usize::try_from(n).ok())
        else {
            self.mark(ConnectionRow::MaxPerTorrent);
            return Err(SettingsProblem::BadMaxPerTorrent.message());
        };
        let change = ConnectionChange {
            listen_port,
            random_port: self.random_port,
            upnp: self.upnp,
            natpmp: self.natpmp,
            max_connections,
            max_connections_per_torrent,
            encryption: self.encryption,
        };
        if let Err(problem) = validate_connection(&change) {
            match problem {
                SettingsProblem::BadPort => self.mark(ConnectionRow::Port),
                SettingsProblem::BadMaxConnections => self.mark(ConnectionRow::MaxConnections),
                SettingsProblem::BadMaxPerTorrent => self.mark(ConnectionRow::MaxPerTorrent),
                _ => {}
            }
            return Err(problem.message());
        }
        Ok(change)
    }
}

/// One row of the privacy section a cursor can stand on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrivacyRow {
    Dht,
    Pex,
    Lsd,
    Interface,
    Blocklist,
    UpdateNow,
    Save,
}

const PRIVACY_ROWS: [PrivacyRow; 7] = [
    PrivacyRow::Dht,
    PrivacyRow::Pex,
    PrivacyRow::Lsd,
    PrivacyRow::Interface,
    PrivacyRow::Blocklist,
    PrivacyRow::UpdateNow,
    PrivacyRow::Save,
];

/// The privacy section as a form was filled with it and as a save carried it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrivacyBase {
    dht: bool,
    pex: bool,
    lsd: bool,
    interface: Option<String>,
    blocklist: String,
}

/// The privacy section: the three discovery switches, the interface and the blocklist.
///
/// The switches hold the values the file holds; a switch an override keeps off is drawn off and is
/// not toggled, and its stored value goes back unchanged with the section, so it comes back when the
/// override goes away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrivacyForm {
    pub(crate) dht: bool,
    pub(crate) pex: bool,
    pub(crate) lsd: bool,
    /// The interface chosen: `None` is `Any`.
    pub(crate) interface: Option<String>,
    pub(crate) blocklist: Input,
    base: PrivacyBase,
    /// The switches an override keeps off, as the last view said.
    pub(crate) forced: ForcedOff,
    /// The proxy's type, as the last view said, and how it is doing, as the last snapshot said:
    /// together they say which forced switch the proxy is the reason for.
    pub(crate) proxy_kind: ProxyType,
    pub(crate) proxy_health: ProxyHealth,
    /// The interface the file holds, as the last view said.
    pub(crate) saved_interface: Option<String>,
    /// Whether traffic flows through it, as the last view said.
    pub(crate) interface_up: Option<bool>,
    /// The names the engine's machine has now.
    pub(crate) interfaces: Vec<String>,
    /// How the blocklist did when it was last loaded.
    pub(crate) state: BlocklistState,
    /// The row refused last, drawn red.
    pub(crate) invalid: Option<PrivacyRow>,
    /// The row the cursor is on, as an index into [`PRIVACY_ROWS`].
    pub(crate) row: usize,
}

impl PrivacyForm {
    fn new(view: &PrivacyView, proxy_kind: ProxyType, proxy_health: ProxyHealth) -> PrivacyForm {
        let base = PrivacyBase {
            dht: view.dht,
            pex: view.pex,
            lsd: view.lsd,
            interface: view.interface.clone(),
            blocklist: view.blocklist.clone().unwrap_or_default(),
        };
        PrivacyForm {
            dht: base.dht,
            pex: base.pex,
            lsd: base.lsd,
            interface: base.interface.clone(),
            blocklist: Input::new(base.blocklist.clone()),
            base,
            forced: view.forced_off,
            proxy_kind,
            proxy_health,
            saved_interface: view.interface.clone(),
            interface_up: view.interface_up,
            interfaces: view.interfaces.clone(),
            state: view.blocklist_state.clone(),
            invalid: None,
            row: 0,
        }
    }

    /// Takes what the engine says now without touching what is typed.
    fn follow(&mut self, fresh: &PrivacyForm) {
        self.forced = fresh.forced;
        self.proxy_kind = fresh.proxy_kind.clone();
        self.proxy_health = fresh.proxy_health.clone();
        self.saved_interface = fresh.saved_interface.clone();
        self.interface_up = fresh.interface_up;
        self.interfaces = fresh.interfaces.clone();
        self.state = fresh.state.clone();
    }

    pub(crate) fn current(&self) -> PrivacyRow {
        PRIVACY_ROWS[self.row.min(PRIVACY_ROWS.len() - 1)]
    }

    fn values(&self) -> PrivacyBase {
        PrivacyBase {
            dht: self.dht,
            pex: self.pex,
            lsd: self.lsd,
            interface: self.interface.clone(),
            blocklist: self.blocklist.text.clone(),
        }
    }

    fn dirty(&self) -> bool {
        self.values() != self.base
    }

    fn discard(&mut self) {
        let base = self.base.clone();
        self.dht = base.dht;
        self.pex = base.pex;
        self.lsd = base.lsd;
        self.interface = base.interface;
        self.blocklist = Input::new(base.blocklist);
        self.invalid = None;
    }

    /// The choices of the interface row: `Any`, the machine's names, and then the saved name and the
    /// chosen one when they are not on the machine now. An interface that is away stays a choice, so
    /// a save never unbinds by accident.
    pub(crate) fn choices(&self) -> Vec<Option<String>> {
        let mut choices: Vec<Option<String>> = vec![None];
        for name in self
            .interfaces
            .iter()
            .chain(self.base.interface.iter())
            .chain(self.interface.iter())
        {
            let choice = Some(name.clone());
            if !choices.contains(&choice) {
                choices.push(choice);
            }
        }
        choices
    }

    fn cycle_interface(&mut self) {
        let choices = self.choices();
        let at = choices
            .iter()
            .position(|choice| *choice == self.interface)
            .unwrap_or(0);
        self.interface = choices[(at + 1) % choices.len()].clone();
    }

    /// Whether the switch on `row` is kept off by an override.
    pub(crate) fn forced(&self, row: PrivacyRow) -> bool {
        match row {
            PrivacyRow::Dht => self.forced.dht,
            PrivacyRow::Pex => self.forced.pex,
            PrivacyRow::Lsd => self.forced.lsd,
            _ => false,
        }
    }

    /// Why the switch on `row` is off, by the core's proxy rule: any proxy turns local peer
    /// discovery off; the DHT goes off only behind an HTTP proxy or a SOCKS5 proxy that does not
    /// relay UDP (a type this version does not know runs as SOCKS5); peer exchange is never the
    /// proxy's doing. An interface binding turns local peer
    /// discovery off too, and anything else is this run's (`serve --offline`).
    pub(crate) fn forced_reason(&self, row: PrivacyRow) -> &'static str {
        let proxy_set = self.proxy_kind != ProxyType::None;
        match row {
            PrivacyRow::Dht
                if self.proxy_kind == ProxyType::Http
                    || (matches!(self.proxy_kind, ProxyType::Socks5 | ProxyType::Other(_))
                        && self.proxy_health == ProxyHealth::UdpNotRelayed) =>
            {
                OFF_FOR_PROXY
            }
            PrivacyRow::Lsd if proxy_set => OFF_FOR_PROXY,
            PrivacyRow::Lsd if self.saved_interface.is_some() => OFF_FOR_INTERFACE,
            _ => OFF_THIS_RUN,
        }
    }

    /// Flips the switch on the cursor's row, unless an override keeps it off.
    fn toggle(&mut self) {
        let row = self.current();
        if self.forced(row) {
            return;
        }
        match row {
            PrivacyRow::Dht => self.dht = !self.dht,
            PrivacyRow::Pex => self.pex = !self.pex,
            PrivacyRow::Lsd => self.lsd = !self.lsd,
            _ => {}
        }
    }

    fn mark(&mut self, row: PrivacyRow) {
        self.invalid = Some(row);
        self.row = PRIVACY_ROWS.iter().position(|r| *r == row).unwrap_or(0);
    }

    /// The whole section as a change: every field, so saving one never resets another. The
    /// blocklist field is trimmed, as the number fields are: nothing but spaces is no blocklist, and
    /// anything else must have a shape a load can use.
    fn change(&mut self) -> Result<PrivacyConfig, &'static str> {
        let source = self.blocklist.text.trim();
        let blocklist = if source.is_empty() {
            None
        } else {
            Some(source.to_string())
        };
        if let Err(problem) = validate_blocklist_source(blocklist.as_deref()) {
            self.mark(PrivacyRow::Blocklist);
            return Err(problem.message());
        }
        Ok(PrivacyConfig {
            dht: self.dht,
            pex: self.pex,
            lsd: self.lsd,
            interface: self.interface.clone(),
            blocklist,
        })
    }
}

/// One row of the Advanced section a cursor can stand on: the disk half, then the player's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AdvancedRow {
    Cache,
    Recheck,
    Preallocate,
    SaveDisk,
    Program,
    Arguments,
    SavePlayer,
}

impl AdvancedRow {
    /// Whether the row is the player's, whose Save is its own.
    pub(crate) fn is_player(self) -> bool {
        matches!(
            self,
            AdvancedRow::Program | AdvancedRow::Arguments | AdvancedRow::SavePlayer
        )
    }
}

const ADVANCED_ROWS: [AdvancedRow; 7] = [
    AdvancedRow::Cache,
    AdvancedRow::Recheck,
    AdvancedRow::Preallocate,
    AdvancedRow::SaveDisk,
    AdvancedRow::Program,
    AdvancedRow::Arguments,
    AdvancedRow::SavePlayer,
];

/// Where the player's rows start in [`ADVANCED_ROWS`]: the first row while the disk half is not shown.
const FIRST_PLAYER_ROW: usize = 4;

/// The Advanced section's disk half as a form was filled with it and as a save carried it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AdvancedBase {
    cache: String,
    recheck: bool,
    preallocate: bool,
}

/// The Advanced section's disk half: the cache in MiB and the two switches, with one Save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AdvancedForm {
    pub(crate) cache: Input,
    pub(crate) recheck: bool,
    pub(crate) preallocate: bool,
    base: AdvancedBase,
    /// The row refused last, drawn red.
    pub(crate) invalid: Option<AdvancedRow>,
    /// The row the cursor is on, as an index into [`ADVANCED_ROWS`]; the player's rows included, since
    /// the two halves are one section to move through.
    pub(crate) row: usize,
}

impl AdvancedForm {
    fn new(view: &AdvancedView) -> AdvancedForm {
        let base = AdvancedBase {
            cache: view.cache_size_mib.to_string(),
            recheck: view.recheck_on_completion,
            preallocate: view.preallocate,
        };
        AdvancedForm {
            cache: Input::new(base.cache.clone()),
            recheck: base.recheck,
            preallocate: base.preallocate,
            base,
            invalid: None,
            row: 0,
        }
    }

    fn values(&self) -> AdvancedBase {
        AdvancedBase {
            cache: self.cache.text.clone(),
            recheck: self.recheck,
            preallocate: self.preallocate,
        }
    }

    fn dirty(&self) -> bool {
        self.values() != self.base
    }

    fn discard(&mut self) {
        let base = self.base.clone();
        self.cache = Input::new(base.cache);
        self.recheck = base.recheck;
        self.preallocate = base.preallocate;
        self.invalid = None;
    }

    /// The disk half as a change, or the refusal. The cache must be a plain number (the connection
    /// form's rule); its range is the core's own check, so the line is the one the backend would answer
    /// with.
    fn change(&mut self) -> Result<AdvancedChange, &'static str> {
        let refused = |form: &mut AdvancedForm| {
            form.invalid = Some(AdvancedRow::Cache);
            form.row = 0;
            SettingsProblem::BadCacheSize.message()
        };
        let Some(cache_size_mib) = plain_number(&self.cache.text) else {
            return Err(refused(self));
        };
        let change = AdvancedChange {
            cache_size_mib,
            recheck_on_completion: self.recheck,
            preallocate: self.preallocate,
        };
        if let Err(problem) = validate_advanced(&change) {
            if problem == SettingsProblem::BadCacheSize {
                return Err(refused(self));
            }
            return Err(problem.message());
        }
        Ok(change)
    }
}

/// One row of the Updates section a cursor can stand on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdatesRow {
    /// The switch: whether the engine asks GitHub once a day for a newer version.
    Check,
    Save,
}

const UPDATES_ROWS: [UpdatesRow; 2] = [UpdatesRow::Check, UpdatesRow::Save];

/// The Updates section: the switch, and the version and the known update the section draws.
///
/// The switch is what a save sends, and it is dirty like every other section's values, so the
/// unsaved-changes question covers it and the section saves through its Save row like its
/// neighbours. The version and the update are the view's own - nobody types them - and they
/// follow the view whatever the form holds, the way the connection form's engine numbers do: a
/// check that finds an update while the switch is being toggled says so without waiting, and a
/// save that forgot the update takes the notice with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UpdatesForm {
    /// The switch: whether the engine asks GitHub once a day. `None` in the view - never
    /// answered - reads as off, which is what the config reads it as too.
    pub(crate) check: bool,
    /// The values the form was filled with: the switch as it was loaded.
    base: bool,
    /// The running version, as the last view said. Remote text: drawn through `display_safe`.
    pub(crate) version: String,
    /// The update known, as the last view said: the version and the release page. Remote text.
    pub(crate) available: Option<Available>,
    /// The row the cursor is on, as an index into [`UPDATES_ROWS`].
    pub(crate) row: usize,
}

impl UpdatesForm {
    fn new(view: &UpdatesView) -> UpdatesForm {
        UpdatesForm {
            check: view.check.unwrap_or(false),
            base: view.check.unwrap_or(false),
            version: view.version.clone(),
            available: view.available.clone(),
            row: 0,
        }
    }

    /// The rows the cursor visits: the switch, then `Save`.
    pub(crate) fn rows(&self) -> Vec<UpdatesRow> {
        vec![UpdatesRow::Check, UpdatesRow::Save]
    }

    pub(crate) fn current(&self) -> UpdatesRow {
        UPDATES_ROWS[self.row.min(UPDATES_ROWS.len() - 1)]
    }

    fn dirty(&self) -> bool {
        self.check != self.base
    }

    fn discard(&mut self) {
        let row = self.row;
        self.check = self.base;
        self.row = row;
    }

    /// Takes what the engine says now without touching the switch being toggled: the version and
    /// the known update are the view's own, and they are drawn whatever the form holds.
    fn follow(&mut self, fresh: &UpdatesForm) {
        self.version = fresh.version.clone();
        self.available = fresh.available.clone();
    }
}

/// The player as a form was filled with it and as a save carried it: the program and the arguments'
/// text, one argument a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlayerBase {
    program: String,
    args: String,
}

/// The player this terminal client starts with `s`: its program and its arguments, one argument a line.
/// It belongs to the machine the client runs on, also while it is connected to a server, so it is read
/// from the snapshot (`Snapshot::player`) and saved with `Command::SavePlayer`, never through the
/// server's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlayerForm {
    pub(crate) program: Input,
    /// The arguments, one a line: the text holds line breaks.
    pub(crate) args: Input,
    base: PlayerBase,
    /// The player exactly as it was loaded or last saved. An untouched form saves this, not what its
    /// text reads back as: a hand-edited argument holding a line break, or holding nothing but spaces,
    /// cannot be shown one a line, and a program with spaces around it would come back trimmed.
    loaded: PlayerConfig,
    /// The row refused last, drawn red.
    pub(crate) invalid: Option<AdvancedRow>,
}

/// What the Advanced section says under the arguments when the loaded ones cannot be shown one a line.
pub(crate) const ARGS_REWRITTEN: &str = "Some arguments contain a line break or are blank. Saving any change to the player puts each line in its own argument and drops blank ones.";

/// What the Advanced section says under the arguments when the loaded program has spaces around it.
pub(crate) const PROGRAM_TRIMMED: &str =
    "The program has spaces around it. Saving any change to the player removes them.";

/// The text of a field that holds line breaks, as characters, with the caret kept inside it.
fn caret_chars(input: &Input) -> (Vec<char>, usize) {
    let chars: Vec<char> = input.text.chars().collect();
    let at = input.cursor.min(chars.len());
    (chars, at)
}

/// Where the caret's line starts and ends, in characters: its first character, and the line break
/// after it (or the end of the text).
fn line_bounds(input: &Input) -> (usize, usize) {
    let (chars, at) = caret_chars(input);
    let start = chars[..at]
        .iter()
        .rposition(|c| *c == '\n')
        .map_or(0, |n| n + 1);
    let end = chars[at..]
        .iter()
        .position(|c| *c == '\n')
        .map_or(chars.len(), |n| at + n);
    (start, end)
}

/// Moves the caret to the line above, at the same column where that line is long enough and at its
/// end where it is not. False on the first line, which has none above.
fn line_up(input: &mut Input) -> bool {
    let (start, _) = line_bounds(input);
    if start == 0 {
        return false;
    }
    let column = input.cursor.min(input.text.chars().count()) - start;
    let (chars, _) = caret_chars(input);
    let above_end = start - 1;
    let above_start = chars[..above_end]
        .iter()
        .rposition(|c| *c == '\n')
        .map_or(0, |n| n + 1);
    input.cursor = above_start + column.min(above_end - above_start);
    true
}

/// Moves the caret to the line below, the same way. False on the last line.
fn line_down(input: &mut Input) -> bool {
    let (start, end) = line_bounds(input);
    let (chars, at) = caret_chars(input);
    if end == chars.len() {
        return false;
    }
    let column = at - start;
    let below_start = end + 1;
    let below_end = chars[below_start..]
        .iter()
        .position(|c| *c == '\n')
        .map_or(chars.len(), |n| below_start + n);
    input.cursor = below_start + column.min(below_end - below_start);
    true
}

/// The arguments the text holds: one a line, as typed. A line with nothing on it but spaces is dropped;
/// nothing is split on spaces and nothing is read the way a shell would, so `--title=a b` is one
/// argument and `$(x)` is those four characters.
pub(crate) fn arguments_of(text: &str) -> Vec<String> {
    text.split('\n')
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect()
}

impl PlayerForm {
    fn new(player: &PlayerConfig) -> PlayerForm {
        let base = PlayerBase {
            program: player.program.clone(),
            args: player.args.join("\n"),
        };
        PlayerForm {
            program: Input::new(base.program.clone()),
            args: Input::new(base.args.clone()),
            base,
            loaded: player.clone(),
            invalid: None,
        }
    }

    /// Whether the loaded arguments cannot be shown one a line: one holds a line break, or nothing but
    /// spaces. Saved untouched they go out as they are; any change to the player saves them one a line.
    pub(crate) fn rewrites_arguments(&self) -> bool {
        self.loaded
            .args
            .iter()
            .any(|arg| arg.contains('\n') || arg.trim().is_empty())
    }

    /// Whether the loaded program has spaces around it. Saved untouched it goes out as it is; any
    /// change to the player saves it trimmed.
    pub(crate) fn trims_program(&self) -> bool {
        self.loaded.program != self.loaded.program.trim()
    }

    fn values(&self) -> PlayerBase {
        PlayerBase {
            program: self.program.text.clone(),
            args: self.args.text.clone(),
        }
    }

    fn dirty(&self) -> bool {
        self.values() != self.base
    }

    fn discard(&mut self) {
        let base = self.base.clone();
        self.program = Input::new(base.program);
        self.args = Input::new(base.args);
        self.invalid = None;
    }

    /// The player to save, or the line the core's own check (`player_problem`) refuses it with. Left
    /// untouched, it is the player as it was loaded, exactly. Edited, the program is trimmed and the
    /// arguments are [`arguments_of`] the text.
    fn change(&mut self) -> Result<PlayerConfig, String> {
        if !self.dirty() {
            return Ok(self.loaded.clone());
        }
        let player = PlayerConfig {
            program: self.program.text.trim().to_string(),
            args: arguments_of(&self.args.text),
        };
        if let Some(problem) = player_problem(&player) {
            self.invalid = Some(if player.program.is_empty() {
                AdvancedRow::Program
            } else {
                AdvancedRow::Arguments
            });
            return Err(problem);
        }
        Ok(player)
    }
}

/// The settings screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsScreen {
    /// The open section.
    pub(crate) section: TuiSection,
    /// Which half takes the keys.
    pub(crate) focus: Focus,
    pub(crate) speed: SpeedForm,
    pub(crate) downloads: DownloadsForm,
    pub(crate) proxy: ProxyForm,
    pub(crate) seeding: SeedingForm,
    pub(crate) connection: ConnectionForm,
    pub(crate) privacy: PrivacyForm,
    pub(crate) advanced: AdvancedForm,
    pub(crate) player: PlayerForm,
    /// The Updates section: the switch, and the version and the update known the section draws.
    /// Hidden while the settings know nothing about it - see [`SettingsScreen::sections`].
    pub(crate) updates: UpdatesForm,
    /// How the proxy is doing, as the last snapshot said.
    pub(crate) health: ProxyHealth,
    /// Whether the proxy values have arrived.
    pub(crate) proxy_loaded: bool,
    /// Whether the seeding values have arrived.
    pub(crate) seeding_loaded: bool,
    /// Whether the connection values have arrived.
    pub(crate) connection_loaded: bool,
    /// Whether the privacy values have arrived.
    pub(crate) privacy_loaded: bool,
    /// Whether the advanced disk values have arrived.
    pub(crate) advanced_loaded: bool,
    /// Whether the Updates values have arrived: a view carrying the section has.
    pub(crate) updates_loaded: bool,
    /// Whether the Updates section is shown: the last view carries it. A server from before the
    /// check answers without it, and then the section is not in the list at all.
    updates_shown: bool,
    /// Whether a snapshot has said which player this machine has.
    pub(crate) player_loaded: bool,
    /// The player a save was answered well with, until a snapshot carries it. `Saved.` arrives before
    /// that snapshot, and until it does the snapshot's player is the old one and must not refill the
    /// form. Both backends keep exactly the player they were sent, so the snapshot does come to equal it.
    player_saved: Option<PlayerConfig>,
    /// The sections whose save was answered with the too-old line: this server has the settings
    /// routes but not that section's, so the section says so and holds nothing unsaved. Only
    /// sections newer than the settings routes are ever listed (see [`TOO_OLD_ROUTES`]).
    too_old_sections: Vec<TuiSection>,
    /// `Update now` went out and its answer, if it has one, has not come back: `Some`, holding the
    /// first clock reading after the send (`None` until the next tick or notice says what time it is),
    /// the way [`InFlight::started`] does. Only a failure is answered with a notice; a load that went
    /// through answers with none, and shows in the next snapshot's blocklist state when that state
    /// moves. When it does not move, the wait ends after [`UPDATE_WAIT`], so a refusal after that is
    /// never taken for the update's.
    update_sent: Option<Option<Instant>>,
    /// Whether the downloads values have arrived.
    pub(crate) downloads_loaded: bool,
    /// Whether the speed values have arrived.
    pub(crate) speed_loaded: bool,
    /// The server has no settings routes: Speed saves through `SetLimits`, the rest is read-only.
    pub(crate) unsupported: bool,
    /// A text field is taking typed characters.
    pub(crate) editing: bool,
    /// The question asked when leaving with unsaved changes, and what it was about.
    confirm: Option<Pending>,
    /// A save has gone out and its answer has not come back.
    in_flight: Option<InFlight>,
    /// The sends that were discarded or timed out and may still be answered, oldest first, each with
    /// the moment its answer stops being waited for (its send time plus [`SAVE_TIMEOUT`] for a discard,
    /// or plus [`LATE_ANSWER`] for a timeout; `None` until the next tick or notice says what time it
    /// is). Answers arrive in send order, so while one is inside its deadline the next answer is its
    /// and is ignored rather than taken for a newer save's.
    abandoned: Vec<Option<Instant>>,
    /// A save answered well on the way out: the model closes the screen.
    close_requested: bool,
    /// What a refused Load said, drawn in place of the loading line.
    pub(crate) load_error: Option<String>,
    /// The line the last refused save came back with.
    pub(crate) error: Option<String>,
    /// A refusal or `No answer` for a section that was not open when it came, with that section: it
    /// is shown once the section is opened again.
    held_error: Option<(TuiSection, String)>,
}

impl SettingsScreen {
    /// The screen as `S` opens it, from what the snapshot knows so far. It is on the list, with
    /// Downloads open.
    pub fn new(state: &SettingsState) -> SettingsScreen {
        let mut screen = SettingsScreen {
            section: TuiSection::Downloads,
            focus: Focus::List,
            speed: SpeedForm::new(&zero_limits(), None),
            downloads: DownloadsForm::new(&empty_downloads()),
            proxy: ProxyForm::new(&empty_proxy()),
            seeding: SeedingForm::new(&SeedingConfig::default()),
            connection: ConnectionForm::new(&ConnectionView::default()),
            privacy: PrivacyForm::new(&PrivacyView::default(), ProxyType::None, ProxyHealth::Off),
            advanced: AdvancedForm::new(&AdvancedView::default()),
            player: PlayerForm::new(&PlayerConfig::default()),
            updates: UpdatesForm::new(&empty_updates()),
            health: ProxyHealth::Off,
            proxy_loaded: false,
            seeding_loaded: false,
            connection_loaded: false,
            privacy_loaded: false,
            advanced_loaded: false,
            updates_loaded: false,
            updates_shown: false,
            player_loaded: false,
            player_saved: None,
            too_old_sections: Vec::new(),
            update_sent: None,
            downloads_loaded: false,
            speed_loaded: false,
            unsupported: false,
            editing: false,
            confirm: None,
            in_flight: None,
            abandoned: Vec::new(),
            close_requested: false,
            load_error: None,
            error: None,
            held_error: None,
        };
        screen.refresh(state);
        screen
    }

    /// The screen filled from a whole snapshot: what [`refresh`](Self::refresh) does, and the running
    /// limits for a server that has no settings routes.
    pub(crate) fn open(snap: &Snapshot) -> SettingsScreen {
        let mut screen = SettingsScreen::new(&snap.settings);
        screen.sync(snap);
        // The header's `S: Proxy` hint is shown while the proxy cannot be reached: that is the
        // section the key goes to then.
        if snap.proxy.headline().is_some() {
            screen.section = TuiSection::Proxy;
        }
        screen
    }

    /// Takes in a new snapshot: refreshes the settings, and fills Speed from the running limits when
    /// the server has no settings routes to read them from.
    pub(crate) fn sync(&mut self, snap: &Snapshot) {
        // The alternative rows show only while the server has settings routes and the snapshot
        // knows the switch; either way, Speed saves as it always did.
        let unsupported = matches!(snap.settings, SettingsState::Unsupported);
        let was_visible = self.speed.alt_visible;
        self.speed.alt_visible = !unsupported && snap.alt_speed.is_some();
        // A snapshot that hides the alternative rows leaves the cursor past the end of the rows
        // that remain: pull it back, or Up moves nothing for several presses.
        if was_visible != self.speed.alt_visible {
            let last = self.speed.rows().len() - 1;
            if self.speed.row > last {
                self.speed.row = last;
            }
        }
        self.refresh(&snap.settings);
        // The player is this machine's, so it comes with every snapshot, whatever the server has.
        // A save that was just answered is ahead of the snapshot until the snapshot carries it.
        if self
            .player_saved
            .as_ref()
            .is_some_and(|saved| *saved == snap.player)
        {
            self.player_saved = None;
        }
        let fresh = PlayerForm::new(&snap.player);
        if self.player_saved.is_none()
            && !self.player.dirty()
            && (!self.player_loaded
                || fresh.base != self.player.base
                || fresh.loaded != self.player.loaded)
        {
            self.player = fresh;
        }
        self.player_loaded = true;
        self.health = snap.proxy.clone();
        self.privacy.proxy_health = snap.proxy.clone();
        if self.unsupported {
            // `SetLimits` has no acknowledgement: the snapshot that carries the numbers sent is it.
            if let Some(InFlight {
                sent: SentValues::Speed(_, Some(limits)),
                ..
            }) = &self.in_flight
                && *limits == snap.limits
                && self.complete_save().close
            {
                self.close_requested = true;
            }
            self.fill_speed(&snap.limits, None);
        }
    }

    /// Whether a save is out and waiting for its answer.
    pub(crate) fn saving(&self) -> bool {
        self.in_flight.is_some()
    }

    /// Refills the sections that are not dirty from `state`. A form with unsaved changes keeps what
    /// is typed in it.
    pub(crate) fn refresh(&mut self, state: &SettingsState) {
        match state {
            SettingsState::NotLoaded => {}
            SettingsState::Unsupported => {
                self.unsupported = true;
                // A server with no settings routes has no Updates section either, whatever an
                // earlier answer said.
                self.updates_shown = false;
                if self.section == TuiSection::Updates {
                    self.leave_a_section_that_went_away();
                }
            }
            SettingsState::Loaded(view) => {
                self.unsupported = false;
                self.fill(view);
            }
        }
    }

    /// The Updates section went away while it was open - a view without it, or a server that
    /// turned out to have no settings routes at all. The selection leaves it for the last
    /// section the list still has, the keys go back to the list, and the hidden form holds
    /// nothing unsaved: Down from where it stands must not jump over a section the list no
    /// longer has, and a hidden form must not hold a toggle nobody can see.
    ///
    /// The unsaved-changes question goes with the section it asks about: the form it was asked
    /// of is clean now, and a question left up would name the section the selection moved to
    /// and say that section holds changes it does not hold.
    fn leave_a_section_that_went_away(&mut self) {
        if let Some(last) = self.sections().last() {
            self.section = *last;
        }
        self.updates.discard();
        self.confirm = None;
        self.editing = false;
        self.focus = Focus::List;
    }

    fn fill(&mut self, view: &SettingsView) {
        self.fill_speed(&view.speed, Some(&view.alt_speed));
        let fresh = DownloadsForm::new(&view.downloads);
        // Unchanged values leave the form alone, so a snapshot every second does not move the cursor
        // out from under somebody typing.
        let same = fresh.values() == self.downloads.base
            && fresh.editable == self.downloads.editable
            && fresh.watch_problem == self.downloads.watch_problem
            && fresh.on_complete_problem == self.downloads.on_complete_problem;
        if !self.downloads.dirty() && (!self.downloads_loaded || !same) {
            self.downloads = DownloadsForm {
                row: self.downloads.row,
                ..fresh
            };
        }
        self.downloads_loaded = true;
        let fresh = ProxyForm::new(&view.proxy);
        if !self.proxy.dirty()
            && (!self.proxy_loaded
                || fresh.base != self.proxy.base
                || fresh.stored != self.proxy.stored
                || fresh.storage != self.proxy.storage)
        {
            self.proxy = ProxyForm {
                row: self.proxy.row,
                ..fresh
            };
        }
        self.proxy_loaded = true;
        let fresh = SeedingForm::new(&view.seeding);
        if !self.seeding.dirty() && (!self.seeding_loaded || fresh.base != self.seeding.base) {
            self.seeding = SeedingForm {
                row: self.seeding.row,
                ..fresh
            };
        }
        self.seeding_loaded = true;
        let fresh = ConnectionForm::new(&view.connection);
        if !self.connection.dirty()
            && (!self.connection_loaded || fresh.base != self.connection.base)
        {
            self.connection = ConnectionForm {
                row: self.connection.row,
                ..fresh
            };
        } else {
            // What the engine says now is drawn whatever is being typed.
            self.connection.saved_port = fresh.saved_port;
            self.connection.port_in_use = fresh.port_in_use;
            self.connection.incoming_off_for_proxy = fresh.incoming_off_for_proxy;
        }
        self.connection_loaded = true;
        // A load that went through answers with no notice: the state it left is the answer.
        if self.privacy_loaded && view.privacy.blocklist_state != self.privacy.state {
            self.update_sent = None;
        }
        let fresh = PrivacyForm::new(
            &view.privacy,
            view.proxy.kind.clone(),
            self.privacy.proxy_health.clone(),
        );
        if !self.privacy.dirty() && (!self.privacy_loaded || fresh.base != self.privacy.base) {
            self.privacy = PrivacyForm {
                row: self.privacy.row,
                ..fresh
            };
        } else {
            self.privacy.follow(&fresh);
        }
        self.privacy_loaded = true;
        let fresh = AdvancedForm::new(&view.advanced);
        if !self.advanced.dirty() && (!self.advanced_loaded || fresh.base != self.advanced.base) {
            self.advanced = AdvancedForm {
                row: self.advanced.row,
                ..fresh
            };
        }
        self.advanced_loaded = true;
        // The Updates section only exists on a server that answers with it: an answer without it
        // is a server from before the check, and the section leaves the list until one carries
        // it again. A view with it fills the switch the way every clean form does, and the
        // version and the known update follow it whatever the form holds.
        self.updates_shown = view.updates.is_some();
        if !self.updates_shown && self.section == TuiSection::Updates {
            self.leave_a_section_that_went_away();
        }
        if let Some(updates) = &view.updates {
            let fresh = UpdatesForm::new(updates);
            if !self.updates.dirty() && (!self.updates_loaded || fresh.base != self.updates.base) {
                self.updates = UpdatesForm {
                    row: self.updates.row,
                    ..fresh
                };
            } else {
                self.updates.follow(&fresh);
            }
            self.updates_loaded = true;
        }
        self.load_error = None;
    }

    fn fill_speed(&mut self, limits: &LiveLimits, alt: Option<&AltSpeedConfig>) {
        let fresh = SpeedForm::new(limits, alt);
        if !self.speed.dirty()
            && (!self.speed_loaded
                || fresh.base != self.speed.base
                || fresh.alt_base != self.speed.alt_base)
        {
            let row = self.speed.row;
            let alt_visible = self.speed.alt_visible;
            self.speed = SpeedForm {
                row,
                alt_visible,
                ..fresh
            };
        }
        // The switch is not a row: it is never typed, and the form carries the switch the
        // snapshot says, not the one it was filled with.
        if let Some(alt) = alt {
            self.speed.active = alt.active;
        }
        self.speed_loaded = true;
        self.load_error = None;
    }

    /// Whether the open section has changes that were not saved.
    pub(crate) fn dirty(&self) -> bool {
        match self.section {
            TuiSection::Downloads => self.downloads.dirty(),
            TuiSection::Speed => self.speed.dirty(),
            TuiSection::Proxy => self.proxy.dirty(),
            TuiSection::Seeding => {
                !self.section_too_old(TuiSection::Seeding) && self.seeding.dirty()
            }
            TuiSection::Connection => {
                !self.section_too_old(TuiSection::Connection) && self.connection.dirty()
            }
            TuiSection::Privacy => {
                !self.section_too_old(TuiSection::Privacy) && self.privacy.dirty()
            }
            TuiSection::Advanced => self.advanced_dirty(),
            TuiSection::Updates => {
                !self.section_too_old(TuiSection::Updates) && self.updates.dirty()
            }
        }
    }

    /// Whether the Advanced section holds anything unsaved: the disk half while it is shown, or the
    /// player. One question on the way out covers both.
    fn advanced_dirty(&self) -> bool {
        self.advanced_disk_dirty() || self.player.dirty()
    }

    /// Whether the disk half is shown and holds something unsaved.
    fn advanced_disk_dirty(&self) -> bool {
        self.disk_shown() && self.advanced.dirty()
    }

    /// Whether the Advanced section's disk half has fields to show: its values arrived, and the server
    /// has the settings routes and did not answer its save with the too-old line. The player's rows do
    /// not depend on it.
    pub(crate) fn disk_shown(&self) -> bool {
        self.advanced_loaded && !self.unsupported && !self.section_too_old(TuiSection::Advanced)
    }

    /// The Advanced row the cursor is on. While the disk half is not shown, the player's rows are the
    /// only ones.
    pub(crate) fn advanced_row(&self) -> AdvancedRow {
        let first = if self.disk_shown() {
            0
        } else {
            FIRST_PLAYER_ROW
        };
        ADVANCED_ROWS[self.advanced.row.clamp(first, ADVANCED_ROWS.len() - 1)]
    }

    /// Whether the arguments field is being edited: Enter then starts a new line.
    pub(crate) fn editing_arguments(&self) -> bool {
        self.editing
            && self.section == TuiSection::Advanced
            && self.advanced_row() == AdvancedRow::Arguments
    }

    /// Whether the question about unsaved changes is on screen, and what it names.
    pub(crate) fn asking(&self) -> bool {
        self.confirm.is_some()
    }

    /// Whether the open section has fields to show.
    pub(crate) fn section_ready(&self) -> bool {
        match self.section {
            TuiSection::Downloads => self.downloads_loaded && !self.unsupported,
            TuiSection::Speed => self.speed_loaded,
            TuiSection::Proxy => self.proxy_loaded && !self.unsupported,
            TuiSection::Seeding => self.seeding_loaded && !self.too_old(),
            TuiSection::Connection => self.connection_loaded && !self.too_old(),
            TuiSection::Privacy => self.privacy_loaded && !self.too_old(),
            // The player's rows are there whatever the server is: the disk half says for itself.
            TuiSection::Advanced => self.player_loaded,
            // The section exists only on a server that answers with it, and a save answered with
            // the too-old line says so in place of its fields.
            TuiSection::Updates => self.updates_shown && !self.too_old(),
        }
    }

    /// Whether the open section says the server is too old for it: every section but Speed on a
    /// server with no settings routes, and Seeding, Connection, Privacy or Advanced on one that
    /// answered their save with the too-old line. For Advanced it is the disk half only.
    pub(crate) fn too_old(&self) -> bool {
        match self.section {
            TuiSection::Speed => false,
            section => self.unsupported || self.section_too_old(section),
        }
    }

    /// Whether `section`'s save was answered with the too-old line.
    fn section_too_old(&self, section: TuiSection) -> bool {
        self.too_old_sections.contains(&section)
    }

    /// `section`'s save was answered with the too-old line: the section says so in place of its
    /// fields and holds nothing unsaved, and the keys go back to the list.
    fn mark_too_old(&mut self, section: TuiSection) {
        if !self.section_too_old(section) {
            self.too_old_sections.push(section);
        }
        match section {
            TuiSection::Seeding => self.seeding.discard(),
            TuiSection::Connection => self.connection.discard(),
            TuiSection::Privacy => self.privacy.discard(),
            TuiSection::Updates => self.updates.discard(),
            // The disk half only: the player is this machine's and keeps what is typed in it.
            TuiSection::Advanced => self.advanced.discard(),
            TuiSection::Downloads | TuiSection::Speed | TuiSection::Proxy => {}
        }
        // Only when that section is open: what is being typed in another one goes on.
        if section == self.section {
            self.editing = false;
            self.focus = Focus::List;
        }
    }

    /// Shows the line an answer for `section` came back with: on the error row when that section is
    /// open, and otherwise kept until it is opened again, so it never lands on another section.
    fn refuse(&mut self, section: TuiSection, line: String) {
        if section == self.section {
            self.error = Some(line);
        } else {
            self.held_error = Some((section, line));
        }
    }

    /// Applies one press.
    pub(crate) fn on_key(&mut self, key: KeyEvent, snap: &Snapshot) -> ScreenAnswer {
        if key.kind != KeyEventKind::Press {
            return ScreenAnswer::Stay;
        }
        self.sync(snap);
        if self.take_close() {
            return ScreenAnswer::Close;
        }
        if self.confirm.is_some() {
            return self.confirm_key(key);
        }
        if key.modifiers == KeyModifiers::CONTROL {
            return match key.code {
                KeyCode::Char('s') => self.save(None),
                _ => ScreenAnswer::Stay,
            };
        }
        if !matches!(key.modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT) {
            return ScreenAnswer::Stay;
        }
        match self.focus {
            Focus::List => self.list_key(key),
            Focus::Fields if self.editing => self.editing_key(key),
            Focus::Fields => self.fields_key(key),
        }
    }

    /// The answer to the question about unsaved changes.
    fn confirm_key(&mut self, key: KeyEvent) -> ScreenAnswer {
        let Some(pending) = self.confirm else {
            return ScreenAnswer::Stay;
        };
        match key.code {
            KeyCode::Char('s') => {
                self.confirm = None;
                self.save(Some(pending))
            }
            KeyCode::Char('d') => {
                self.confirm = None;
                self.discard();
                self.proceed(pending)
            }
            KeyCode::Esc => {
                self.confirm = None;
                ScreenAnswer::Stay
            }
            _ => ScreenAnswer::Stay,
        }
    }

    /// Gives up on the save that is out, if any: its answer, when it comes, is not about what the form
    /// holds now.
    ///
    /// `timed_out` is false for a discard, whose answer is skipped until [`SAVE_TIMEOUT`] after its
    /// send, and true for a timeout, whose late answer is skipped until [`LATE_ANSWER`] after it.
    fn abandon_save(&mut self, timed_out: bool) {
        if let Some(flight) = self.in_flight.take() {
            // A send through `SetLimits` has no answer to wait for or to skip.
            if !matches!(flight.sent, SentValues::Speed(_, Some(_))) {
                let wait = if timed_out { LATE_ANSWER } else { SAVE_TIMEOUT };
                self.abandoned.push(flight.started.map(|at| at + wait));
            }
        }
    }

    /// Settles the abandoned sends against the clock: those with no deadline yet get one, and those
    /// past it are forgotten.
    fn settle_abandoned(&mut self, now: Instant) {
        for deadline in &mut self.abandoned {
            deadline.get_or_insert(now + SAVE_TIMEOUT);
        }
        self.abandoned
            .retain(|deadline| deadline.is_some_and(|at| at > now));
    }

    fn discard(&mut self) {
        // Only the open section's own save is given up on: its answer is about a form that was just put
        // back. A save of another section stays out, and its answer still goes to that section.
        if self
            .in_flight
            .as_ref()
            .is_some_and(|flight| flight.section == self.section)
        {
            self.abandon_save(false);
        }
        self.error = None;
        self.editing = false;
        match self.section {
            TuiSection::Downloads => self.downloads.discard(),
            TuiSection::Speed => self.speed.discard(),
            TuiSection::Proxy => self.proxy.discard(),
            TuiSection::Seeding => self.seeding.discard(),
            TuiSection::Connection => self.connection.discard(),
            TuiSection::Privacy => self.privacy.discard(),
            TuiSection::Updates => self.updates.discard(),
            TuiSection::Advanced => {
                self.advanced.discard();
                self.player.discard();
            }
        }
    }

    /// Does what was asked once nothing unsaved stands in the way.
    fn proceed(&mut self, pending: Pending) -> ScreenAnswer {
        match pending {
            Pending::Leave => ScreenAnswer::Close,
            Pending::Section(section) => {
                self.section = section;
                self.editing = false;
                self.error = None;
                if self
                    .held_error
                    .as_ref()
                    .is_some_and(|(held, _)| *held == section)
                {
                    self.error = self.held_error.take().map(|(_, line)| line);
                }
                ScreenAnswer::Stay
            }
        }
    }

    /// Asks first when there is something unsaved, and otherwise does it.
    fn request(&mut self, pending: Pending) -> ScreenAnswer {
        if self.dirty() {
            self.confirm = Some(pending);
            ScreenAnswer::Stay
        } else {
            self.proceed(pending)
        }
    }

    /// The sections the list shows, in order: every one of them, except Updates while the
    /// settings know nothing about it - a server from before the check has no answer to give,
    /// and the section has nothing to say. This is the one place the list is walked: the
    /// drawing and the Up and Down keys both read it from here, so a hidden section is out of
    /// the list and out of the walk at once.
    pub(crate) fn sections(&self) -> Vec<TuiSection> {
        SECTIONS
            .iter()
            .copied()
            .filter(|section| *section != TuiSection::Updates || self.updates_shown)
            .collect()
    }

    fn list_key(&mut self, key: KeyEvent) -> ScreenAnswer {
        let sections = self.sections();
        let at = sections
            .iter()
            .position(|section| *section == self.section)
            .unwrap_or(0);
        match key.code {
            KeyCode::Up if at > 0 => self.request(Pending::Section(sections[at - 1])),
            KeyCode::Down if at + 1 < sections.len() => {
                self.request(Pending::Section(sections[at + 1]))
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Enter | KeyCode::Right => {
                if self.section_ready() {
                    self.focus = Focus::Fields;
                }
                ScreenAnswer::Stay
            }
            KeyCode::Esc => self.request(Pending::Leave),
            _ => ScreenAnswer::Stay,
        }
    }

    /// How many rows the open section has.
    fn row_count(&self) -> usize {
        match self.section {
            TuiSection::Downloads => self.downloads.rows().len(),
            TuiSection::Speed => self.speed.rows().len(),
            TuiSection::Proxy => self.proxy.rows().len(),
            TuiSection::Seeding => self.seeding.rows().len(),
            TuiSection::Connection => CONNECTION_ROWS.len(),
            TuiSection::Privacy => PRIVACY_ROWS.len(),
            TuiSection::Advanced => ADVANCED_ROWS.len(),
            TuiSection::Updates => self.updates.rows().len(),
        }
    }

    fn row_mut(&mut self) -> &mut usize {
        match self.section {
            TuiSection::Downloads => &mut self.downloads.row,
            TuiSection::Speed => &mut self.speed.row,
            TuiSection::Proxy => &mut self.proxy.row,
            TuiSection::Seeding => &mut self.seeding.row,
            TuiSection::Connection => &mut self.connection.row,
            TuiSection::Privacy => &mut self.privacy.row,
            TuiSection::Advanced => &mut self.advanced.row,
            TuiSection::Updates => &mut self.updates.row,
        }
    }

    /// The first row the cursor may stand on: the player's first while the Advanced disk half is not
    /// shown, else the top.
    fn first_row(&self) -> usize {
        if self.section == TuiSection::Advanced && !self.disk_shown() {
            FIRST_PLAYER_ROW
        } else {
            0
        }
    }

    fn move_row(&mut self, delta: i32) {
        let first = self.first_row() as i64;
        let last = self.row_count() as i64 - 1;
        let row = self.row_mut();
        let from = i64::try_from(*row).unwrap_or(0).clamp(first, last);
        *row = (from + i64::from(delta)).clamp(first, last) as usize;
    }

    fn fields_key(&mut self, key: KeyEvent) -> ScreenAnswer {
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = Focus::List;
                ScreenAnswer::Stay
            }
            KeyCode::Up => {
                self.move_row(-1);
                ScreenAnswer::Stay
            }
            KeyCode::Down => {
                self.move_row(1);
                ScreenAnswer::Stay
            }
            KeyCode::Esc => self.request(Pending::Leave),
            KeyCode::Char(' ') if self.on_update_now() => self.update_now(),
            KeyCode::Char(' ') => {
                self.toggle();
                ScreenAnswer::Stay
            }
            KeyCode::Left | KeyCode::Right if self.on_choice() => {
                let mut clear_error = true;
                match self.section {
                    TuiSection::Proxy => self.proxy.cycle_kind(),
                    TuiSection::Seeding => {
                        // Only the action row's own mark goes; a red field elsewhere keeps its error line.
                        let action_marked = self.seeding.invalid == Some(SeedingRow::Action);
                        self.seeding.cycle_action();
                        clear_error = action_marked;
                    }
                    TuiSection::Connection => self.connection.cycle_encryption(),
                    TuiSection::Privacy => self.privacy.cycle_interface(),
                    TuiSection::Downloads | TuiSection::Speed | TuiSection::Advanced => {}
                    // The Updates section has no choice row: its one row is the switch.
                    TuiSection::Updates => {}
                }
                if clear_error {
                    self.error = None;
                }
                ScreenAnswer::Stay
            }
            KeyCode::Enter => self.activate(),
            _ => ScreenAnswer::Stay,
        }
    }

    /// Whether the cursor is on the proxy type.
    fn on_proxy_type(&self) -> bool {
        self.section == TuiSection::Proxy && self.proxy.current() == ProxyRow::Type
    }

    /// Whether the cursor is on the seeding action.
    fn on_seeding_action(&self) -> bool {
        self.section == TuiSection::Seeding && self.seeding.current() == SeedingRow::Action
    }

    /// Whether the cursor is on a row Left and Right cycle through: the proxy type, the seeding
    /// action, the encryption policy or the network interface.
    pub(crate) fn on_choice(&self) -> bool {
        self.on_proxy_type()
            || self.on_seeding_action()
            || (self.section == TuiSection::Connection
                && self.connection.current() == ConnectionRow::Encryption)
            || (self.section == TuiSection::Privacy
                && self.privacy.current() == PrivacyRow::Interface)
    }

    /// Whether the cursor is on `Update now`.
    pub(crate) fn on_update_now(&self) -> bool {
        self.section == TuiSection::Privacy && self.privacy.current() == PrivacyRow::UpdateNow
    }

    /// `Update now`: loads the saved blocklist source again. It does not save the form, and while a
    /// save is out it does nothing, so its answer can never be taken for the save's.
    fn update_now(&mut self) -> ScreenAnswer {
        if self.in_flight.is_some() {
            return ScreenAnswer::Stay;
        }
        self.update_sent = Some(None);
        ScreenAnswer::Send(Command::UpdateBlocklist)
    }

    /// Space: flips the switch when the cursor is on it, or the proxy type or `Clear password`.
    fn toggle(&mut self) {
        if self.section == TuiSection::Proxy {
            match self.proxy.current() {
                ProxyRow::Type => {
                    self.proxy.cycle_kind();
                    self.error = None;
                }
                ProxyRow::ClearPassword => self.clear_password(),
                _ => {}
            }
            return;
        }
        if self.section == TuiSection::Downloads && self.downloads.current() == DownloadsRow::Paused
        {
            self.downloads.paused = !self.downloads.paused;
            self.error = None;
            return;
        }
        if self.section == TuiSection::Speed {
            match self.speed.current() {
                SpeedRow::ScheduleEnabled => {
                    self.speed.schedule_enabled = !self.speed.schedule_enabled;
                    self.error = None;
                }
                SpeedRow::Day(day) => {
                    self.speed.days[day] = !self.speed.days[day];
                    self.error = None;
                }
                _ => {}
            }
        }
        if self.section == TuiSection::Seeding && self.seeding.current() == SeedingRow::Action {
            // Only the action row's own mark goes; a red field elsewhere keeps its error line.
            let action_marked = self.seeding.invalid == Some(SeedingRow::Action);
            self.seeding.cycle_action();
            if action_marked {
                self.error = None;
            }
        }
        if self.section == TuiSection::Connection {
            let form = &mut self.connection;
            match form.current() {
                ConnectionRow::RandomPort => form.random_port = !form.random_port,
                ConnectionRow::Upnp => form.upnp = !form.upnp,
                ConnectionRow::Natpmp => form.natpmp = !form.natpmp,
                ConnectionRow::Encryption => form.cycle_encryption(),
                _ => return,
            }
            self.error = None;
        }
        if self.section == TuiSection::Privacy {
            match self.privacy.current() {
                PrivacyRow::Dht | PrivacyRow::Pex | PrivacyRow::Lsd => self.privacy.toggle(),
                PrivacyRow::Interface => self.privacy.cycle_interface(),
                _ => return,
            }
            self.error = None;
        }
        if self.section == TuiSection::Advanced {
            match self.advanced_row() {
                AdvancedRow::Recheck => self.advanced.recheck = !self.advanced.recheck,
                AdvancedRow::Preallocate => self.advanced.preallocate = !self.advanced.preallocate,
                _ => return,
            }
            self.error = None;
        }
        if self.section == TuiSection::Updates {
            match self.updates.current() {
                UpdatesRow::Check => self.updates.check = !self.updates.check,
                _ => return,
            }
            self.error = None;
        }
    }

    /// Chooses `Clear password`: the stored password is removed with the next save.
    fn clear_password(&mut self) {
        self.proxy.clear = true;
        self.proxy.password.clear();
        self.error = None;
    }

    /// Enter: edits a text field, flips the switch, or saves, by the row it is on.
    fn activate(&mut self) -> ScreenAnswer {
        match self.section {
            TuiSection::Downloads => match self.downloads.current() {
                DownloadsRow::Save => return self.save(None),
                DownloadsRow::Paused => self.toggle(),
                _ => self.editing = true,
            },
            TuiSection::Speed => match self.speed.current() {
                SpeedRow::Save => return self.save(None),
                SpeedRow::ScheduleEnabled | SpeedRow::Day(_) => self.toggle(),
                _ => self.editing = true,
            },
            TuiSection::Proxy => match self.proxy.current() {
                ProxyRow::Save => return self.save(None),
                ProxyRow::Type | ProxyRow::ClearPassword => self.toggle(),
                _ => self.editing = true,
            },
            TuiSection::Seeding => match self.seeding.current() {
                SeedingRow::Save => return self.save(None),
                SeedingRow::Action => self.toggle(),
                _ => self.editing = true,
            },
            TuiSection::Connection => match self.connection.current() {
                ConnectionRow::Save => return self.save(None),
                ConnectionRow::Port
                | ConnectionRow::MaxConnections
                | ConnectionRow::MaxPerTorrent => self.editing = true,
                _ => self.toggle(),
            },
            TuiSection::Privacy => match self.privacy.current() {
                PrivacyRow::Save => return self.save(None),
                // Loads the saved source again; it does not save the form.
                PrivacyRow::UpdateNow => return self.update_now(),
                PrivacyRow::Blocklist => self.editing = true,
                _ => self.toggle(),
            },
            TuiSection::Advanced => match self.advanced_row() {
                AdvancedRow::SaveDisk | AdvancedRow::SavePlayer => return self.save(None),
                AdvancedRow::Recheck | AdvancedRow::Preallocate => self.toggle(),
                AdvancedRow::Cache | AdvancedRow::Program | AdvancedRow::Arguments => {
                    self.editing = true
                }
            },
            TuiSection::Updates => match self.updates.current() {
                UpdatesRow::Save => return self.save(None),
                UpdatesRow::Check => self.toggle(),
            },
        }
        ScreenAnswer::Stay
    }

    fn editing_key(&mut self, key: KeyEvent) -> ScreenAnswer {
        // The arguments are one a line: Enter starts the next one, and Esc is done.
        if key.code == KeyCode::Enter && self.editing_arguments() {
            self.player.args.insert('\n');
            if self.player.invalid == Some(AdvancedRow::Arguments) {
                self.player.invalid = None;
            }
            self.error = None;
            return ScreenAnswer::Stay;
        }
        // Up and Down move between the argument lines, and Home and End act on the line the caret is
        // on. Up on the first line and Down on the last leave the field, as on any other row.
        if self.editing_arguments() {
            let args = &mut self.player.args;
            let moved = match key.code {
                KeyCode::Up => line_up(args),
                KeyCode::Down => line_down(args),
                KeyCode::Home => {
                    args.cursor = line_bounds(args).0;
                    true
                }
                KeyCode::End => {
                    args.cursor = line_bounds(args).1;
                    true
                }
                _ => false,
            };
            if moved {
                return ScreenAnswer::Stay;
            }
        }
        match key.code {
            KeyCode::Enter | KeyCode::Esc => self.editing = false,
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                self.editing = false;
                return self.fields_key(key);
            }
            _ => {
                let section = self.section;
                let typed = match section {
                    TuiSection::Downloads => {
                        let row = self.downloads.current();
                        self.downloads
                            .input_mut(row)
                            .is_some_and(|field| type_into(field, key))
                    }
                    TuiSection::Speed => {
                        let row = self.speed.current();
                        let typed = self
                            .speed
                            .input_mut(row)
                            .is_some_and(|field| type_into(field, key));
                        if typed && self.speed.invalid == Some(row) {
                            self.speed.invalid = None;
                        }
                        typed
                    }
                    TuiSection::Proxy => {
                        let row = self.proxy.current();
                        let typed = match row {
                            ProxyRow::Host => type_into(&mut self.proxy.host, key),
                            ProxyRow::Port => type_into(&mut self.proxy.port, key),
                            ProxyRow::User => type_into(&mut self.proxy.username, key),
                            ProxyRow::Password => {
                                let typed = type_into_masked(&mut self.proxy.password, key);
                                if typed {
                                    // Typing a password replaces a request to clear it.
                                    self.proxy.clear = false;
                                }
                                typed
                            }
                            _ => false,
                        };
                        if typed && self.proxy.invalid == Some(row) {
                            self.proxy.invalid = None;
                        }
                        typed
                    }
                    TuiSection::Seeding => {
                        let row = self.seeding.current();
                        let typed = self
                            .seeding
                            .input_mut(row)
                            .is_some_and(|field| type_into(field, key));
                        if typed && self.seeding.invalid == Some(row) {
                            self.seeding.invalid = None;
                        }
                        typed
                    }
                    TuiSection::Connection => {
                        let row = self.connection.current();
                        let typed = self
                            .connection
                            .input_mut(row)
                            .is_some_and(|field| type_into(field, key));
                        if typed && self.connection.invalid == Some(row) {
                            self.connection.invalid = None;
                        }
                        typed
                    }
                    TuiSection::Privacy => {
                        let row = self.privacy.current();
                        let typed = row == PrivacyRow::Blocklist
                            && type_into(&mut self.privacy.blocklist, key);
                        if typed && self.privacy.invalid == Some(row) {
                            self.privacy.invalid = None;
                        }
                        typed
                    }
                    TuiSection::Advanced => {
                        let row = self.advanced_row();
                        let typed = match row {
                            AdvancedRow::Cache => type_into(&mut self.advanced.cache, key),
                            AdvancedRow::Program => type_into(&mut self.player.program, key),
                            AdvancedRow::Arguments => type_into(&mut self.player.args, key),
                            _ => false,
                        };
                        if typed && self.advanced.invalid == Some(row) {
                            self.advanced.invalid = None;
                        }
                        if typed && self.player.invalid == Some(row) {
                            self.player.invalid = None;
                        }
                        typed
                    }
                    // The Updates section has nothing to type: the switch toggles, and the
                    // version and the notice are the view's own.
                    TuiSection::Updates => false,
                };
                if typed {
                    self.error = None;
                }
            }
        }
        ScreenAnswer::Stay
    }

    /// Saves the open section. `then` is what to do once the save is answered well. While a save is
    /// out nothing is sent again.
    fn save(&mut self, then: Option<Pending>) -> ScreenAnswer {
        if let Some(flight) = self.in_flight.as_mut() {
            // The question's answer is for after this save when the save is the open section's: it
            // goes on waiting for it. A save of another section saves nothing here, so the question
            // stays up and nothing typed is lost.
            if then.is_some() {
                if flight.section == self.section {
                    flight.pending = then;
                } else {
                    self.confirm = then;
                }
            }
            return ScreenAnswer::Stay;
        }
        self.editing = false;
        self.error = None;
        let (command, sent) = match self.section {
            TuiSection::Downloads => {
                if self.unsupported || !self.downloads_loaded {
                    return ScreenAnswer::Stay;
                }
                let (texts, paused) = self.downloads.values();
                (
                    Command::Settings(SettingsCommand::Save(SettingsChange::Downloads(
                        self.downloads.change(),
                    ))),
                    SentValues::Downloads(texts, paused),
                )
            }
            TuiSection::Speed => {
                let Some(limits) = self.speed.limits() else {
                    return ScreenAnswer::Stay;
                };
                // The alternative half is checked here, before anything goes out: a rate that is
                // not a number, a time that is not `HH:MM`, or a day list with nothing in it
                // sends nothing and marks the field.
                let alt = if self.speed.alt_dirty() {
                    match self.speed.alt_config() {
                        Ok(config) => Some((config, self.speed.alt_values())),
                        Err((_, message)) => {
                            if let Some(line) = message {
                                self.error = Some(line.to_string());
                            }
                            return ScreenAnswer::Stay;
                        }
                    }
                } else {
                    None
                };
                if self.speed.normal_dirty() {
                    // The normal half goes first; the alternative half, when it is dirty, goes
                    // out after this save is answered well.
                    if self.unsupported {
                        // A server with no settings routes takes its limits the way it always did.
                        (
                            Command::SetLimits(limits),
                            SentValues::Speed(self.speed.values(), Some(limits)),
                        )
                    } else {
                        (
                            Command::Settings(SettingsCommand::Save(SettingsChange::Speed(limits))),
                            SentValues::Speed(self.speed.values(), None),
                        )
                    }
                } else if let Some((config, values)) = alt {
                    // Only the alternative half changed: it goes out as its own change.
                    (
                        Command::Settings(SettingsCommand::Save(SettingsChange::AltSpeed(config))),
                        SentValues::AltSpeed(values),
                    )
                } else {
                    // Nothing changed: as before, the normal change goes out.
                    if self.unsupported {
                        (
                            Command::SetLimits(limits),
                            SentValues::Speed(self.speed.values(), Some(limits)),
                        )
                    } else {
                        (
                            Command::Settings(SettingsCommand::Save(SettingsChange::Speed(limits))),
                            SentValues::Speed(self.speed.values(), None),
                        )
                    }
                }
            }
            TuiSection::Proxy => {
                if self.unsupported || !self.proxy_loaded {
                    return ScreenAnswer::Stay;
                }
                // Save stays off until the stored password is typed again or cleared.
                if self.proxy.needs_password() {
                    return ScreenAnswer::Stay;
                }
                match self.proxy.change() {
                    Ok((change, sent)) => (
                        Command::Settings(SettingsCommand::Save(SettingsChange::Proxy(change))),
                        SentValues::Proxy(self.proxy.texts(), sent),
                    ),
                    Err(refusal) => {
                        self.error = Some(refusal.to_string());
                        return ScreenAnswer::Stay;
                    }
                }
            }
            TuiSection::Seeding => {
                if !self.section_ready() {
                    return ScreenAnswer::Stay;
                }
                match self.seeding.change() {
                    Ok(config) => (
                        Command::Settings(SettingsCommand::Save(SettingsChange::Seeding(config))),
                        SentValues::Seeding(self.seeding.values()),
                    ),
                    Err(refusal) => {
                        self.error = Some(refusal.to_string());
                        return ScreenAnswer::Stay;
                    }
                }
            }
            TuiSection::Connection => {
                if !self.section_ready() {
                    return ScreenAnswer::Stay;
                }
                match self.connection.change() {
                    Ok(change) => (
                        Command::Settings(SettingsCommand::Save(SettingsChange::Connection(
                            change,
                        ))),
                        SentValues::Connection(self.connection.values()),
                    ),
                    Err(refusal) => {
                        self.error = Some(refusal.to_string());
                        return ScreenAnswer::Stay;
                    }
                }
            }
            TuiSection::Privacy => {
                if !self.section_ready() {
                    return ScreenAnswer::Stay;
                }
                match self.privacy.change() {
                    Ok(change) => (
                        Command::Settings(SettingsCommand::Save(SettingsChange::Privacy(change))),
                        SentValues::Privacy(self.privacy.values()),
                    ),
                    Err(refusal) => {
                        self.error = Some(refusal.to_string());
                        return ScreenAnswer::Stay;
                    }
                }
            }
            TuiSection::Advanced => {
                // Two saves, each of its own half: the cursor's half for a Save row or Ctrl+S. The
                // question asked on the way out saves the section, so it starts with the disk half
                // when that is unsaved and sends the player once the disk half is answered well.
                let player = if then.is_some() {
                    !self.advanced_disk_dirty()
                } else {
                    self.advanced_row().is_player()
                };
                if player {
                    match self.player_save() {
                        Some(save) => save,
                        None => return ScreenAnswer::Stay,
                    }
                } else {
                    match self.disk_save() {
                        Some(save) => save,
                        None => return ScreenAnswer::Stay,
                    }
                }
            }
            TuiSection::Updates => {
                if !self.section_ready() {
                    return ScreenAnswer::Stay;
                }
                (
                    Command::Settings(SettingsCommand::Save(SettingsChange::Updates(
                        UpdatesChange {
                            check: self.updates.check,
                        },
                    ))),
                    SentValues::Updates(self.updates.check),
                )
            }
        };
        self.in_flight = Some(InFlight {
            section: self.section,
            sent,
            pending: then,
            started: None,
        });
        ScreenAnswer::Send(command)
    }

    /// The player's save, or `None` with the refusal on the error line. It never reads the disk half.
    fn player_save(&mut self) -> Option<(Command, SentValues)> {
        if !self.player_loaded {
            return None;
        }
        match self.player.change() {
            Ok(player) => Some((
                Command::SavePlayer(player.clone()),
                SentValues::Player(self.player.values(), player),
            )),
            Err(refusal) => {
                self.error = Some(refusal);
                None
            }
        }
    }

    /// The disk half's save, or `None`: the half is not shown, or the form refused it, with the line on
    /// the error row. It never reads the player.
    fn disk_save(&mut self) -> Option<(Command, SentValues)> {
        if !self.disk_shown() {
            return None;
        }
        match self.advanced.change() {
            Ok(change) => Some((
                Command::Settings(SettingsCommand::Save(SettingsChange::Advanced(change))),
                SentValues::Advanced(self.advanced.values()),
            )),
            Err(refusal) => {
                self.error = Some(refusal.to_string());
                None
            }
        }
    }

    /// A save was answered well: what it carried is what the section has saved now, and the form stays
    /// dirty if it was edited since. The alternative change waits for the normal change's answer, and
    /// the screen closes only once nothing is left unsaved.
    fn complete_save(&mut self) -> NoticeAnswer {
        let Some(flight) = self.in_flight.take() else {
            return NoticeAnswer::stay();
        };
        let pending = flight.pending;
        let was_speed = matches!(flight.sent, SentValues::Speed(..));
        let was_disk = matches!(flight.sent, SentValues::Advanced(_));
        let was_player = matches!(flight.sent, SentValues::Player(..));
        self.adopt(flight.sent);
        // The question on the way out saves both halves, one after the other, whichever went first:
        // the other, if it is unsaved, goes out now, and the screen waits for its answer too. A refusal,
        // in the form or from the backend, or a timeout ends the chain with the line shown.
        let next = if pending.is_none() {
            None
        } else if was_disk && self.player.dirty() {
            Some(self.player_save())
        } else if was_player && self.advanced_disk_dirty() {
            Some(self.disk_save())
        } else {
            None
        };
        if let Some(next) = next {
            let Some((command, sent)) = next else {
                return NoticeAnswer::stay();
            };
            self.in_flight = Some(InFlight {
                section: TuiSection::Advanced,
                sent,
                pending,
                started: None,
            });
            return NoticeAnswer::send(command);
        }
        // The normal half was answered well: the alternative half, if it is still dirty, goes out
        // now, and the screen does not close until it has been answered too.
        if was_speed && self.speed.alt_visible && self.speed.alt_dirty() {
            match self.speed.alt_config() {
                Ok(config) => {
                    let command =
                        Command::Settings(SettingsCommand::Save(SettingsChange::AltSpeed(config)));
                    self.in_flight = Some(InFlight {
                        section: TuiSection::Speed,
                        sent: SentValues::AltSpeed(self.speed.alt_values()),
                        pending,
                        started: None,
                    });
                    return NoticeAnswer::send(command);
                }
                Err((_, message)) => {
                    // The field was edited while the save was out and is refused now: the
                    // alternative half stays as typed, and the line says why.
                    if let Some(line) = message {
                        self.refuse(TuiSection::Speed, line.to_string());
                    }
                    return NoticeAnswer::stay();
                }
            }
        }
        // Edited since: the section still has unsaved changes, so the question that was waiting on
        // this save is asked again rather than answered. The open section has to be saved too: what
        // is typed there is never closed or moved away from unasked.
        let clean = !self.dirty()
            && match flight.section {
                TuiSection::Downloads => !self.downloads.dirty(),
                TuiSection::Speed => !self.speed.dirty(),
                TuiSection::Proxy => !self.proxy.dirty(),
                TuiSection::Seeding => !self.seeding.dirty(),
                TuiSection::Connection => !self.connection.dirty(),
                TuiSection::Privacy => !self.privacy.dirty(),
                TuiSection::Advanced => !self.advanced_dirty(),
                TuiSection::Updates => !self.updates.dirty(),
            };
        match pending {
            Some(Pending::Leave) if clean => return NoticeAnswer::close(),
            Some(Pending::Section(section)) if clean => {
                self.proceed(Pending::Section(section));
            }
            _ => {}
        }
        NoticeAnswer::stay()
    }

    /// What a save carried is what its section has saved now: the form stays dirty only if it was
    /// edited since.
    fn adopt(&mut self, sent: SentValues) {
        match sent {
            SentValues::Speed(values, _) => self.speed.base = values,
            SentValues::AltSpeed(values) => self.speed.alt_base = values,
            SentValues::Downloads(texts, paused) => self.downloads.base = (texts, paused),
            SentValues::Proxy(base, password) => {
                self.proxy.base = base;
                match password {
                    PasswordSent::Keep => {}
                    PasswordSent::Set => {
                        self.proxy.stored = true;
                        self.proxy.password.clear();
                    }
                    PasswordSent::Clear => {
                        self.proxy.stored = false;
                        self.proxy.clear = false;
                        self.proxy.password.clear();
                    }
                }
            }
            SentValues::Seeding(base) => self.seeding.base = base,
            SentValues::Connection(base) => self.connection.base = base,
            SentValues::Privacy(base) => self.privacy.base = base,
            SentValues::Advanced(base) => self.advanced.base = base,
            SentValues::Updates(check) => self.updates.base = check,
            SentValues::Player(base, player) => {
                self.player_saved = Some(player.clone());
                self.player.base = base;
                self.player.loaded = player;
            }
        }
    }

    /// Counts the time a save has been waiting. After [`SAVE_TIMEOUT`] without an answer the screen
    /// says so and frees the Save row; the form stays as typed, still unsaved.
    pub(crate) fn tick(&mut self, now: Instant) {
        self.settle_abandoned(now);
        self.settle_update(now);
        let Some(flight) = self.in_flight.as_mut() else {
            return;
        };
        let started = *flight.started.get_or_insert(now);
        let section = flight.section;
        if now.saturating_duration_since(started) >= SAVE_TIMEOUT {
            self.abandon_save(true);
            self.refuse(section, NO_ANSWER.to_string());
        }
    }

    /// Starts the clock on an `Update now` that is waited on, and stops waiting once it has gone
    /// [`UPDATE_WAIT`] without a refusal: an update that went through silently is not waited on for
    /// ever.
    fn settle_update(&mut self, now: Instant) {
        if let Some(started) = self.update_sent.as_mut() {
            let started = *started.get_or_insert(now);
            if now.saturating_duration_since(started) >= UPDATE_WAIT {
                self.update_sent = None;
            }
        }
    }

    /// Whether a good save asked for the screen to close, and forgets it.
    pub(crate) fn take_close(&mut self) -> bool {
        std::mem::take(&mut self.close_requested)
    }

    /// What the backend said: whether the screen should close, and the command it owes.
    ///
    /// While a save is out, the first `Saved.` or the first error is its answer and nothing else is:
    /// a line about another torrent is not about this form. A refused Load is shown where the loading
    /// line was.
    pub(crate) fn on_notice(&mut self, notice: &Notice, now: Instant) -> NoticeAnswer {
        // A failed `Update now` says so itself. It is never a save's answer, whether a save is out, was
        // given up on, or neither: it goes to Privacy's line and nothing else moves.
        if let Notice::Error(text) = notice
            && fbtt_core::blocklist::is_update_failure(text)
        {
            self.update_sent = None;
            self.refuse(TuiSection::Privacy, text.clone());
            return NoticeAnswer::stay();
        }
        // An answer to a send that was given up on is not about the one that is out now.
        let answer = matches!(notice, Notice::Error(_) | Notice::SignInRefused(_))
            || matches!(notice, Notice::Info(text) if text == SAVED);
        self.settle_abandoned(now);
        if answer && !self.abandoned.is_empty() {
            self.abandoned.remove(0);
            return NoticeAnswer::stay();
        }
        // `Update now` is never sent while a save is out. While it waits and no save is out, the
        // first refusal is its. It is shown on the line a refusal goes to and nothing else: no section
        // is marked too old and no edit is lost.
        //
        // A save sent after it can be refused before the update is known to have gone through, which
        // answers with no notice at all: the refusal is then the save's, so the save's real reason is
        // shown at once rather than replaced by the timeout's line, and the update is not waited on.
        //
        // No line of information is ever the update's (neither backend sends one for it), so only a
        // refusal, the blocklist state moving, or the timeout in `tick` ends the wait.
        self.settle_update(now);
        if self.update_sent.is_some()
            && let Notice::Error(text) | Notice::SignInRefused(text) = notice
        {
            self.update_sent = None;
            if self.in_flight.is_none() {
                self.refuse(TuiSection::Privacy, text.clone());
                return NoticeAnswer::stay();
            }
        }
        if self.in_flight.is_none() {
            if let Notice::Error(text) = notice
                && !self.speed_loaded
                && !self.proxy_loaded
                && !self.downloads_loaded
                && !self.seeding_loaded
                && !self.connection_loaded
                && !self.privacy_loaded
                && !self.advanced_loaded
                && !self.unsupported
            {
                self.load_error = Some(text.clone());
            }
            return NoticeAnswer::stay();
        }
        match notice {
            Notice::Info(text) if text == SAVED => self.complete_save(),
            Notice::Error(text) | Notice::SignInRefused(text) => {
                let flight = self.in_flight.take();
                // A server with the settings routes but not this section's answers its save with the
                // too-old line: the section says so in place of its fields, and holds nothing unsaved.
                // A player save never went to the server, so its refusal is only a refusal.
                if let Some(flight) = &flight
                    && text == TOO_OLD
                    && TOO_OLD_ROUTES.contains(&flight.section)
                    && !matches!(flight.sent, SentValues::Player(..))
                {
                    self.mark_too_old(flight.section);
                    return NoticeAnswer::stay();
                }
                let Some(flight) = flight else {
                    self.refuse(self.section, text.clone());
                    return NoticeAnswer::stay();
                };
                // A save that stands: the file and the run hold what was sent, and the line says what the
                // engine did not take. The section is saved; the line is shown, and whatever was waiting on
                // this save (leaving, another section) is dropped so the line is read first.
                if matches!(notice, Notice::Error(_)) && fbtt_core::interfaces::save_stands(text) {
                    self.adopt(flight.sent);
                }
                self.refuse(flight.section, text.clone());
                NoticeAnswer::stay()
            }
            Notice::Info(_) | Notice::Play(_) => NoticeAnswer::stay(),
        }
    }

    /// The unsaved-changes question's text, when it is being asked. While a save of another section is
    /// out, `Save changes` sends nothing (see [`Self::save`]), and the line says so.
    pub(crate) fn question(&self) -> Option<String> {
        self.confirm?;
        let open = self.section.title();
        match &self.in_flight {
            Some(flight) if flight.section != self.section => Some(format!(
                "You have unsaved changes in {open}. The save in {} is still waiting for its answer.",
                flight.section.title()
            )),
            _ => Some(format!("You have unsaved changes in {open}.")),
        }
    }
}

fn zero_limits() -> LiveLimits {
    LiveLimits {
        download_kib: 0,
        upload_kib: 0,
        active_downloads: None,
        active_seeds: None,
        active_total: None,
    }
}

fn empty_downloads() -> DownloadsView {
    DownloadsView {
        default_dir: PathBuf::new(),
        unfinished_dir: None,
        start_paused: false,
        watch_dir: None,
        on_complete: fbtt_core::OnCompleteView {
            program: None,
            editable: false,
        },
        watch_problem: None,
        on_complete_problem: None,
    }
}

/// One field as a number: nothing typed, or only spaces, is the same as `0`, which every one of the
/// five means as "no limit". Anything else has to be digits and nothing more.
fn number(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return Some(0);
    }
    text.parse().ok()
}

/// A queue count: `0` is no limit at all, which [`LiveLimits`] spells `None`. A number too big for
/// this platform's `usize` is the biggest one it has rather than a wrapped-around small one.
fn queue_count(value: u64) -> Option<usize> {
    if value == 0 {
        return None;
    }
    Some(usize::try_from(value).unwrap_or(usize::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_and_zero_are_the_same_number() {
        assert_eq!(number(""), Some(0));
        assert_eq!(number(" 2048 "), Some(2048));
        assert_eq!(number("1.5"), None);
        assert_eq!(number("abc"), None);
        assert_eq!(number("-3"), None);
    }

    #[test]
    fn an_unlimited_queue_is_no_queue() {
        assert_eq!(queue_count(0), None);
        assert_eq!(queue_count(5), Some(5));
    }
}
