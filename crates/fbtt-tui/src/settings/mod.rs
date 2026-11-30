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
use fbtt_core::proxy::ProxyHealth;
use fbtt_core::{
    AltSpeedConfig, ClockTime, Command, Day, DownloadsChange, DownloadsView, LiveLimits, Notice,
    OnCompleteSet, PasswordChange, PasswordStorage, ProxyChange, ProxyType, ProxyView, Schedule,
    SeedAction, SeedingConfig, SettingsChange, SettingsCommand, SettingsProblem, SettingsState,
    SettingsView, Snapshot, validate_alt_speed, validate_seeding,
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
}

/// Every section, top to bottom.
pub(crate) const SECTIONS: [TuiSection; 4] = [
    TuiSection::Downloads,
    TuiSection::Speed,
    TuiSection::Proxy,
    TuiSection::Seeding,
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

impl TuiSection {
    /// The title the list and the section's heading show.
    pub fn title(self) -> &'static str {
        match self {
            TuiSection::Downloads => "Downloads",
            TuiSection::Speed => "Speed",
            TuiSection::Proxy => "Proxy",
            TuiSection::Seeding => "Seeding",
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

/// How long a save may go unanswered before the screen gives up waiting for it.
const SAVE_TIMEOUT: Duration = Duration::from_secs(10);
/// What the screen says when that happens.
const NO_ANSWER: &str = "No answer from the server.";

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
    /// How the proxy is doing, as the last snapshot said.
    pub(crate) health: ProxyHealth,
    /// Whether the proxy values have arrived.
    pub(crate) proxy_loaded: bool,
    /// Whether the seeding values have arrived.
    pub(crate) seeding_loaded: bool,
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
    /// The sends that were discarded and may still be answered, oldest first, each with the moment its
    /// answer stops being waited for (its send time plus [`SAVE_TIMEOUT`]; `None` until the next tick
    /// or notice says what time it is). Answers arrive in send order, so while one is inside its
    /// deadline the next answer is its and is ignored rather than taken for a newer save's. A send
    /// that timed out is never listed: it is already past its deadline.
    abandoned: Vec<Option<Instant>>,
    /// A save answered well on the way out: the model closes the screen.
    close_requested: bool,
    /// What a refused Load said, drawn in place of the loading line.
    pub(crate) load_error: Option<String>,
    /// The line the last refused save came back with.
    pub(crate) error: Option<String>,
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
            health: ProxyHealth::Off,
            proxy_loaded: false,
            seeding_loaded: false,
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
        self.health = snap.proxy.clone();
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
            SettingsState::Unsupported => self.unsupported = true,
            SettingsState::Loaded(view) => {
                self.unsupported = false;
                self.fill(view);
            }
        }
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
            TuiSection::Seeding => self.seeding.dirty(),
        }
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
            TuiSection::Seeding => self.seeding_loaded && !self.unsupported,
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
    /// `may_answer` is true for a discard, whose answer can still arrive inside the deadline, and false
    /// for a timeout, whose deadline has passed.
    fn abandon_save(&mut self, may_answer: bool) {
        if let Some(flight) = self.in_flight.take() {
            // A send through `SetLimits` has no answer to wait for or to skip.
            if may_answer && !matches!(flight.sent, SentValues::Speed(_, Some(_))) {
                self.abandoned
                    .push(flight.started.map(|at| at + SAVE_TIMEOUT));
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
        self.abandon_save(true);
        self.error = None;
        self.editing = false;
        match self.section {
            TuiSection::Downloads => self.downloads.discard(),
            TuiSection::Speed => self.speed.discard(),
            TuiSection::Proxy => self.proxy.discard(),
            TuiSection::Seeding => self.seeding.discard(),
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

    fn list_key(&mut self, key: KeyEvent) -> ScreenAnswer {
        let at = SECTIONS
            .iter()
            .position(|section| *section == self.section)
            .unwrap_or(0);
        match key.code {
            KeyCode::Up if at > 0 => self.request(Pending::Section(SECTIONS[at - 1])),
            KeyCode::Down if at + 1 < SECTIONS.len() => {
                self.request(Pending::Section(SECTIONS[at + 1]))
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
        }
    }

    fn row_mut(&mut self) -> &mut usize {
        match self.section {
            TuiSection::Downloads => &mut self.downloads.row,
            TuiSection::Speed => &mut self.speed.row,
            TuiSection::Proxy => &mut self.proxy.row,
            TuiSection::Seeding => &mut self.seeding.row,
        }
    }

    fn move_row(&mut self, delta: i32) {
        let last = self.row_count() - 1;
        let row = self.row_mut();
        *row = (i64::try_from(*row).unwrap_or(0) + i64::from(delta)).clamp(0, last as i64) as usize;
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
            KeyCode::Char(' ') => {
                self.toggle();
                ScreenAnswer::Stay
            }
            KeyCode::Left | KeyCode::Right if self.on_proxy_type() || self.on_seeding_action() => {
                if self.section == TuiSection::Proxy {
                    self.proxy.cycle_kind();
                } else {
                    self.seeding.cycle_action();
                }
                self.error = None;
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
            self.seeding.cycle_action();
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
        }
        ScreenAnswer::Stay
    }

    fn editing_key(&mut self, key: KeyEvent) -> ScreenAnswer {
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
            // The question's answer is for after this save: it goes on waiting for it.
            if then.is_some() {
                flight.pending = then;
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
                if self.unsupported || !self.seeding_loaded {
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
        };
        self.in_flight = Some(InFlight {
            section: self.section,
            sent,
            pending: then,
            started: None,
        });
        ScreenAnswer::Send(command)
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
        match flight.sent {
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
                        self.error = Some(line.to_string());
                    }
                    return NoticeAnswer::stay();
                }
            }
        }
        // Edited since: the section still has unsaved changes, so the question that was waiting on
        // this save is asked again rather than answered.
        let clean = match flight.section {
            TuiSection::Downloads => !self.downloads.dirty(),
            TuiSection::Speed => !self.speed.dirty(),
            TuiSection::Proxy => !self.proxy.dirty(),
            TuiSection::Seeding => !self.seeding.dirty(),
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

    /// Counts the time a save has been waiting. After [`SAVE_TIMEOUT`] without an answer the screen
    /// says so and frees the Save row; the form stays as typed, still unsaved.
    pub(crate) fn tick(&mut self, now: Instant) {
        self.settle_abandoned(now);
        let Some(flight) = self.in_flight.as_mut() else {
            return;
        };
        let started = *flight.started.get_or_insert(now);
        if now.saturating_duration_since(started) >= SAVE_TIMEOUT {
            self.abandon_save(false);
            self.error = Some(NO_ANSWER.to_string());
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
        // An answer to a send that was given up on is not about the one that is out now.
        let answer = matches!(notice, Notice::Error(_) | Notice::SignInRefused(_))
            || matches!(notice, Notice::Info(text) if text == SAVED);
        self.settle_abandoned(now);
        if answer && !self.abandoned.is_empty() {
            self.abandoned.remove(0);
            return NoticeAnswer::stay();
        }
        if self.in_flight.is_none() {
            if let Notice::Error(text) = notice
                && !self.speed_loaded
                && !self.proxy_loaded
                && !self.downloads_loaded
                && !self.seeding_loaded
                && !self.unsupported
            {
                self.load_error = Some(text.clone());
            }
            return NoticeAnswer::stay();
        }
        match notice {
            Notice::Info(text) if text == SAVED => self.complete_save(),
            Notice::Error(text) | Notice::SignInRefused(text) => {
                self.in_flight = None;
                self.error = Some(text.clone());
                NoticeAnswer::stay()
            }
            Notice::Info(_) | Notice::Play(_) => NoticeAnswer::stay(),
        }
    }

    /// The unsaved-changes question's text, when it is being asked.
    pub(crate) fn question(&self) -> Option<String> {
        self.confirm
            .map(|_| format!("You have unsaved changes in {}.", self.section.title()))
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
