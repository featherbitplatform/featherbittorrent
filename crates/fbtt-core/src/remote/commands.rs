//! What a remote backend does with one command: which route to call, and what to remember from the answer.
//!
//! Every one of these is an answer to a [`Command`] a screen sent, and every one of them publishes a
//! snapshot rather than replying directly - success needs no line, because the table changing is the
//! answer. What a command cost when it failed is reported by [`Backend::report`], not here.

use std::path::PathBuf;

use crate::client::{
    AddSource, Command, DeviceCommand, DirListing, FilePriority, LiveLimits, Notice,
    SettingsChange, SettingsCommand, SettingsState, TorrentId,
};
use crate::engine::map::{clean, rate_bytes};
use crate::remote::bodies::ApiError;
use crate::remote::routes::{encode, torrent_route};
use crate::remote::{Backend, map};

impl Backend {
    /// One command, answered. `Shutdown` never reaches here: the loop stops on it before doing any work.
    pub(crate) async fn handle(&mut self, command: Command) {
        match command {
            Command::Add { source, dir } => self.add(source, dir).await,
            Command::Pause(id) => {
                let path = torrent_route(&id.0, "/pause");
                self.report(self.api.empty(self.api.post(&path)).await);
            }
            Command::Resume(id) => {
                let path = torrent_route(&id.0, "/resume");
                self.report(self.api.empty(self.api.post(&path)).await);
            }
            Command::Remove { id, delete_files } => {
                let path = format!("{}?delete_files={}", torrent_route(&id.0, ""), delete_files);
                self.report(self.api.empty(self.api.delete(&path)).await);
            }
            Command::SetFilePriority { id, file, priority } => {
                self.set_file_priority(&id, file, priority).await;
            }
            Command::SetLimits(limits) => self.set_limits(limits).await,
            // The switch on the alternative pair, flipped by hand: the route's answer is the whole
            // view, so the snapshot's switch moves with the server's answer (see [`Self::alt_speed`]).
            Command::SetAltSpeed(active) => self.alt_speed(active).await,
            // The pane the screen just chose is answered by the read that follows it, so it appears now
            // rather than on the next tick.
            Command::Watch(target) => {
                self.watching = target;
                self.refresh().await;
            }
            Command::ListDirs(path) => self.dirs = Some(self.list_dirs(path).await),
            Command::Devices(command) => self.devices(command).await,
            Command::Settings(command) => self.settings(command).await,
            Command::UpdateBlocklist => self.update_blocklist().await,
            // The player is this machine's, not the server's: written here, never sent.
            Command::SavePlayer(player) => self.save_player(player).await,
            // Playing a file: a stream address from the server's token route, checked
            // before it reaches a player, through the relay for a gateway target.
            Command::Stream { id, file } => self.stream(&id, file).await,
            Command::Shutdown => {}
        }
    }

    /// Adds a torrent: a magnet as JSON, the bytes of a `.torrent` as themselves. The server names the
    /// torrent it took in its answer, which is the name to repeat back - for a magnet its `dn`, until
    /// peers confirm what the torrent actually is.
    pub(crate) async fn add(&mut self, source: AddSource, dir: Option<PathBuf>) {
        let save_path = dir.unwrap_or_else(|| self.default_dir.clone());
        let request = match source {
            AddSource::Magnet(uri) => self.api.post("/api/v1/torrents").json(&map::MagnetBody {
                magnet: &uri,
                save_path: &save_path.to_string_lossy(),
            }),
            // The body *is* the torrent file, with its own content type; where it goes is a query
            // parameter because there is no JSON body left to put it in.
            AddSource::File(bytes) => self
                .api
                .post(&format!(
                    "/api/v1/torrents?save_path={}",
                    encode(save_path.to_string_lossy().as_ref())
                ))
                .header(reqwest::header::CONTENT_TYPE, "application/x-bittorrent")
                .body(bytes),
        };
        match self.api.json::<map::TorrentDto>(request).await {
            Ok(dto) => {
                let name = clean(&dto.name);
                // A magnet whose metadata has not arrived is named by its hash, which is server text too and
                // gets the same cut as everything else this client repeats back.
                let shown = if name.is_empty() {
                    clean(&dto.id)
                } else {
                    name
                };
                self.notify(Notice::Info(format!("Added {shown}")));
            }
            Err(problem) => self.notify(problem.notice()),
        }
    }

    /// One file's priority. The server wants one entry per file including pads, so its own list is read
    /// back, the named entry changed, and the whole thing sent again - as the local backend does.
    pub(crate) async fn set_file_priority(
        &mut self,
        id: &TorrentId,
        file: usize,
        priority: FilePriority,
    ) {
        let path = torrent_route(&id.0, "/files");
        let files = match self
            .api
            .json::<Vec<map::FileDto>>(self.api.get(&path))
            .await
        {
            Ok(files) => files,
            Err(problem) => return self.report(Err(problem)),
        };
        let body = match map::priorities_with(&files, file, priority) {
            Some(body) => body,
            // Ids and indices both come from the screen, and a pane that has not caught up with a removal
            // names an index that is no longer there.
            None => {
                return self.notify(Notice::Error(format!("no file with index {file}")));
            }
        };
        let path = torrent_route(&id.0, "/file-priorities");
        self.report(self.api.empty(self.api.put_json(&path, &body)).await);
    }

    /// Changes the running rates and queue counts. The rates have their own route; the counts are read
    /// back first because a `PUT` replaces all eight of them together.
    pub(crate) async fn set_limits(&mut self, limits: LiveLimits) {
        let path = "/api/v1/session/limits";
        let body = map::LimitsBody {
            // The server counts bytes per second; the screen states KiB/s.
            download: rate_bytes(limits.download_kib),
            upload: rate_bytes(limits.upload_kib),
        };
        if let Err(problem) = self.api.empty(self.api.put_json(path, &body)).await {
            return self.report(Err(problem));
        }
        let mut queue = match self.queue.clone() {
            Some(queue) => queue,
            None => {
                match self
                    .api
                    .json::<map::QueueDto>(self.api.get("/api/v1/session/queue"))
                    .await
                {
                    Ok(queue) => queue,
                    Err(problem) => return self.report(Err(problem)),
                }
            }
        };
        queue.active_downloads = limits.active_downloads;
        queue.active_seeds = limits.active_seeds;
        queue.active_limit = limits.active_total;
        let path = "/api/v1/session/queue";
        match self.api.empty(self.api.put_json(path, &queue)).await {
            Ok(()) => {
                // Take the new counts back in so the next read of the limits says what we just set, and a
                // later change starts from the same numbers rather than a stale copy.
                self.queue = Some(queue);
                self.limits = LiveLimits {
                    download_kib: limits.download_kib,
                    upload_kib: limits.upload_kib,
                    active_downloads: limits.active_downloads,
                    active_seeds: limits.active_seeds,
                    active_total: limits.active_total,
                };
            }
            Err(problem) => self.report(Err(problem)),
        }
    }

    /// Which folders may be named as a destination: the roots when none was asked about, and otherwise
    /// what is directly inside the one that was. A folder this server will not list says so inside the
    /// listing rather than as a notice, because a picker shows that line beside the folder it failed on.
    pub(crate) async fn list_dirs(&mut self, path: Option<PathBuf>) -> DirListing {
        let roots = self.roots.clone();
        let Some(path) = path else {
            return DirListing {
                path: None,
                roots,
                dirs: Vec::new(),
                error: None,
            };
        };
        let url = format!(
            "/api/v1/fs/list?path={}",
            encode(path.to_string_lossy().as_ref())
        );
        match self.api.json::<map::ListingDto>(self.api.get(&url)).await {
            Ok(listing) => DirListing {
                path: Some(path),
                roots,
                // Folder names are the server's text about somebody's disk, so they get the same cut and
                // clean as every other string a screen draws.
                dirs: listing.dirs.into_iter().map(|dir| clean(&dir)).collect(),
                error: None,
            },
            Err(problem) => DirListing {
                path: Some(path),
                roots,
                dirs: Vec::new(),
                error: Some(clean(&problem.line())),
            },
        }
    }

    /// The devices this server lets sign in, and what the screen asked to do with one. After an add or a
    /// removal the list is read again rather than patched by hand: the server keeps names unique and trims
    /// them, so its answer is the one to show.
    pub(crate) async fn devices(&mut self, command: DeviceCommand) {
        match command {
            DeviceCommand::List => self.refresh_devices().await,
            DeviceCommand::Add { name, public_key } => {
                let body = map::NewDeviceBody {
                    name: &name,
                    public_key: &public_key,
                };
                match self
                    .api
                    .empty(self.api.post_json("/api/v1/auth/devices", &body))
                    .await
                {
                    Ok(()) => self.refresh_devices().await,
                    Err(problem) => self.notify(problem.notice()),
                }
            }
            DeviceCommand::Remove(name) => {
                let path = format!("/api/v1/auth/devices/{}", encode(&name));
                match self.api.empty(self.api.delete(&path)).await {
                    Ok(()) => self.refresh_devices().await,
                    Err(problem) => self.notify(problem.notice()),
                }
            }
        }
    }

    /// `GET /api/v1/auth/devices`, taken in as the answer the next snapshot carries.
    pub(crate) async fn refresh_devices(&mut self) {
        match self
            .api
            .json::<Vec<map::DeviceDto>>(self.api.get("/api/v1/auth/devices"))
            .await
        {
            Ok(devices) => self.devices = Some(map::device_rows(devices)),
            Err(problem) => {
                // A server with authentication off has no device list to give at all, which is worth
                // saying; a server that is down is already being reported by the refresh loop.
                self.notify(problem.notice());
            }
        }
    }

    /// One [`Command::Settings`]: `GET /api/v1/settings` to load, and the matching `PUT` to save. The
    /// server's answer to either is the whole view, which is what the next snapshot carries. A server
    /// older than these routes answers `404`, which is [`SettingsState::Unsupported`] and nothing worse:
    /// its limits still save through [`Command::SetLimits`].
    pub(crate) async fn settings(&mut self, command: SettingsCommand) {
        self.settings_round(command, false).await;
    }

    /// The same, and with `quiet` an answer that is an error says nothing: the read made on connecting
    /// is for learning the default folder, not something a person asked for.
    ///
    /// The view's paths are the server's own text and are kept raw, because they are values that go back
    /// to the server; a surface must pass them through [`fbt::display_safe`] when it draws them.
    pub(crate) async fn settings_round(&mut self, command: SettingsCommand, quiet: bool) {
        let saving = !matches!(command, SettingsCommand::Load);
        // A `404` on the alt-speed save names only that route: the switch route beside it answers a
        // `404` the same way for itself (see [`Self::alt_speed`]), and neither may report Speed,
        // Downloads and Proxy as "too old" on a server from before the alternative pair, which has
        // all of those and answers their view without the section.
        let alt_speed_only = matches!(
            command,
            SettingsCommand::Save(
                SettingsChange::AltSpeed(_)
                    | SettingsChange::Seeding(_)
                    | SettingsChange::Connection(_)
                    | SettingsChange::Privacy(_)
                    | SettingsChange::Advanced(_)
                    | SettingsChange::Updates(_)
            )
        );
        // A seeding section that is not a section the app may write is refused before the request is
        // built: a NaN ratio would go out as `null`, the server would read it as no limit and
        // answer "Saved.", and the file would lose the limit.
        if let SettingsCommand::Save(SettingsChange::Seeding(section)) = &command
            && let Err(problem) = crate::settings::validate_seeding(section)
        {
            self.notify(Notice::Error(problem.message().to_owned()));
            return;
        }
        // A connection change is checked the same way: the server refuses a bad one too, but the
        // answer should not depend on the server having the route, and nothing is sent that the
        // app may not write.
        if let SettingsCommand::Save(SettingsChange::Connection(change)) = &command
            && let Err(problem) = crate::settings::validate_connection(change)
        {
            self.notify(Notice::Error(problem.message().to_owned()));
            return;
        }
        // A privacy change can only be checked so far here: whether the interface exists is the
        // server's machine's question. A name that is empty is no interface on any machine, so it is
        // refused before it is sent.
        if let SettingsCommand::Save(SettingsChange::Privacy(change)) = &command
            && change
                .interface
                .as_deref()
                .is_some_and(|name| name.trim().is_empty())
        {
            self.notify(Notice::Error(
                crate::SettingsProblem::NoSuchInterface.message().to_owned(),
            ));
            return;
        }
        // The blocklist's source is checked for its shape here (an absolute path or an http or https
        // address, no login in it); whether a file is inside the allowed folders is the server's question.
        if let SettingsCommand::Save(SettingsChange::Privacy(change)) = &command
            && let Err(problem) =
                crate::settings::validate_blocklist_source(change.blocklist.as_deref())
        {
            self.notify(Notice::Error(problem.message().to_owned()));
            return;
        }
        // An Advanced section with a cache over the bound is refused here in the server's words, so the
        // answer does not depend on the server having the route.
        if let SettingsCommand::Save(SettingsChange::Advanced(change)) = &command
            && let Err(problem) = crate::settings::validate_advanced(change)
        {
            self.notify(Notice::Error(problem.message().to_owned()));
            return;
        }
        let request = match command {
            SettingsCommand::Load => self.api.get("/api/v1/settings"),
            SettingsCommand::Save(SettingsChange::Speed(limits)) => {
                self.api.put_json("/api/v1/settings/speed", &limits)
            }
            SettingsCommand::Save(SettingsChange::Downloads(mut change)) => {
                // The program is the server's own config file's to hold: a remote client never names it,
                // whatever the screen handed in, and an absent key keeps what the file has.
                change.on_complete = None;
                self.api.put_json("/api/v1/settings/downloads", &change)
            }
            // The password travels only when the person typed a new one (`{"set": ..}`); keeping or
            // clearing it says so instead, and the server's answer says only whether one is saved.
            SettingsCommand::Save(SettingsChange::Proxy(change)) => {
                self.api.put_json("/api/v1/settings/proxy", &change)
            }
            // Rates and schedule for the alternative pair, in the server's own section shape. The
            // `active` the body carries is the screen's copy of what it loaded; the route keeps the
            // server's answer for that, as the switch belongs to its own route (see [`Self::alt_speed`]).
            SettingsCommand::Save(SettingsChange::AltSpeed(section)) => {
                self.api.put_json("/api/v1/settings/alt-speed", &section)
            }
            // The seeding section, in the server's own shape: the ratio, the minutes and the
            // action. A server from before this route answers `404`, which the guard above keeps
            // from marking the whole settings state unsupported.
            SettingsCommand::Save(SettingsChange::Seeding(section)) => {
                self.api.put_json("/api/v1/settings/seeding", &section)
            }
            // The connection settings, in the server's own shape: the port and the section. A server
            // from before this route answers `404`, which the guard above keeps from marking the whole
            // settings state unsupported.
            SettingsCommand::Save(SettingsChange::Connection(change)) => {
                self.api.put_json("/api/v1/settings/connection", &change)
            }
            // The privacy section, in the server's own shape. A server from before this route answers
            // `404`, which the guard above keeps from marking the whole settings state unsupported.
            SettingsCommand::Save(SettingsChange::Privacy(change)) => {
                self.api.put_json("/api/v1/settings/privacy", &change)
            }
            // The Advanced section, in the server's own shape: the cache size and the two switches.
            // A server from before this route answers `404`, which the guard above keeps from marking
            // the whole settings state unsupported.
            SettingsCommand::Save(SettingsChange::Advanced(change)) => {
                self.api.put_json("/api/v1/settings/advanced", &change)
            }
            // The Updates section, in the server's own shape: the switch. A server from before this
            // route answers `404`, which the guard above keeps from marking the whole settings
            // state unsupported.
            SettingsCommand::Save(SettingsChange::Updates(change)) => {
                self.api.put_json("/api/v1/settings/updates", &change)
            }
        };
        match self.api.json::<map::SettingsDto>(request).await {
            Ok(dto) => {
                self.loaded_view(dto);
                if saving {
                    // The rates this view carries are the file's normal pair, not what the server
                    // is running under: while the alternative pair is in force the two differ, and
                    // the live header must show what the engine is under (see
                    // [`Snapshot::alt_speed`]). A save changes the file, so the next round re-reads
                    // the live pair from the engine rather than trusting the view's.
                    self.want_limits = true;
                    self.notify(Notice::Info("Saved.".to_owned()));
                }
                // Where a torrent goes when the add names no folder, and what the snapshot shows as the
                // default, are the server's own answer, stored by [`Self::loaded_view`].
            }
            Err(ApiError::NotFound(_)) => {
                // The settings routes are absent altogether on a server that predates them; on the
                // alternative pair's two routes only, this state stays exactly as it was (see the
                // note on `alt_speed_only` above).
                if !alt_speed_only {
                    self.settings = SettingsState::Unsupported;
                }
                if saving && !quiet {
                    self.notify(Notice::Error(TOO_OLD.to_owned()));
                }
            }
            Err(_) if quiet => {}
            Err(problem) => {
                // Only an answer of the server's can be a save that stands: a lost link or a refused
                // credential gets no second request, which would only make the next command wait.
                let answered = matches!(problem, ApiError::Answer(_));
                self.notify(problem.notice());
                // A save the server answered with an error may still stand (`interface_not_applied`,
                // a `saved_partly` line: file, memory and engine all moved). A quiet read follows, so
                // this view is the server's own, as the local backend's is; a failed read says nothing.
                if saving
                    && answered
                    && let Ok(dto) = self
                        .api
                        .json::<map::SettingsDto>(self.api.get("/api/v1/settings"))
                        .await
                {
                    self.loaded_view(dto);
                    self.want_limits = true;
                }
            }
        }
    }

    /// Stores one answer of the settings routes: both complaint lines are the server's text about
    /// its own disk and get cleaned, the answer about the alternative pair's key decides whether
    /// this server knows the switch at all (see [`Snapshot::alt_speed`]), and the view's default
    /// folder becomes what this client adds to. Every read or save whose reply is the whole view
    /// ends here ([`Self::settings_round`], [`Self::alt_speed`]).
    fn loaded_view(&mut self, dto: map::SettingsDto) {
        let mut view = dto.view;
        view.downloads.watch_problem = view.downloads.watch_problem.map(|line| clean(&line));
        view.downloads.on_complete_problem =
            view.downloads.on_complete_problem.map(|line| clean(&line));
        // The interface names and the blocklist's complaint are the server's machine's text. The
        // configured name is cleaned the same way as the list's, so it is found in it.
        view.privacy.interface = view.privacy.interface.map(|name| clean(&name));
        view.privacy.interfaces = view
            .privacy
            .interfaces
            .iter()
            .map(|name| clean(name))
            .collect();
        view.privacy.blocklist_state.problem = view
            .privacy
            .blocklist_state
            .problem
            .map(|line| clean(&line));
        // An absent key means this server's view has no alternative pair, so the switch is not
        // known here - not off, and not to be guessed - and the 60 s watch has nothing to keep
        // current on such a server (see [`Self::poll_alt_speed`]).
        self.alt_speed_known = dto.alt_speed.is_some();
        view.alt_speed = dto.alt_speed.unwrap_or_default();
        // The Updates section is the server's answer about its own check, and remote input like
        // any other: the link is checked against the releases prefix and each version is printed
        // from its parsed value, an unparseable one dropping the notice (see
        // [`crate::update::cleaned`]).
        view.updates = view.updates.map(crate::update::cleaned);
        self.default_dir = view.downloads.default_dir.clone();
        self.settings = SettingsState::Loaded(view);
    }

    /// The media player this TUI starts a file in, saved into this machine's own `config.yaml`: checked
    /// with the rule a file is read with, written on the blocking pool through the same edit every
    /// save makes, and carried by the next snapshot. Only `player:` changes: every key the file had is
    /// kept, keys it did not have and that are at their default are not added (so a machine with no
    /// file yet gets one holding only the player, and it stays that small), and a file that cannot be
    /// read is left as it is with its problem as the answer. The server is never asked
    /// anything: a player is the machine's that runs it, not the library's.
    pub(crate) async fn save_player(&mut self, player: crate::config::PlayerConfig) {
        if let Some(problem) = crate::config::player_problem(&player) {
            self.notify(Notice::Error(problem));
            return;
        }
        let Some(paths) = self.paths.clone() else {
            self.notify(Notice::Error(NO_CONFIG_HERE.to_owned()));
            return;
        };
        let saved = player.clone();
        let written = tokio::task::spawn_blocking(move || {
            crate::Config::edit_file(&paths, None, move |config| {
                config.player = saved;
                Ok(())
            })
        })
        .await;
        match written {
            Ok(Ok(())) => {
                self.player = player;
                self.notify(Notice::Info("Saved.".to_owned()));
            }
            Ok(Err(problem)) => self.notify(Notice::Error(clean(&problem))),
            Err(joined) => self.notify(Notice::Error(clean(&format!(
                "the config could not be written: {joined}"
            )))),
        }
    }

    /// Update now: `POST /api/v1/settings/blocklist/update`, whose answer is the whole view with the
    /// load's result in `privacy.blocklist_state` (or the state before it, when the load outlasts the
    /// route's wait; the next settings read carries it then). A `404` names only this route: a server
    /// from before the blocklist says so, and the settings state stays as it is.
    pub(crate) async fn update_blocklist(&mut self) {
        let request = self.api.post("/api/v1/settings/blocklist/update");
        match self.api.json::<map::SettingsDto>(request).await {
            Ok(dto) => self.loaded_view(dto),
            Err(ApiError::NotFound(_)) => {
                self.notify(Notice::Error(crate::blocklist::update_failed(TOO_OLD)))
            }
            Err(problem) => self.notify(match problem.notice() {
                Notice::Error(line) => Notice::Error(crate::blocklist::update_failed(&line)),
                // A refused sign-in is about the connection, not the update: it goes on as it is.
                other => other,
            }),
        }
    }

    /// Turn the server's alternative pair on or off: `PUT /api/v1/settings/alt-speed/active`, a
    /// body that is just the answer, and whose reply is the whole view like every other save on
    /// this server - so the switch on the snapshot and the copy of the section on the screen land
    /// on the server's answer together, the same event a hand on a local run produces. The engine
    /// moves under the other pair with the switch, and that is not what the view's `speed` says,
    /// so this asks the next round to re-read it (see [`Self::settings_round`]'s save arm).
    ///
    /// A `404` here names only this route: the settings routes it sits beside may well be there -
    /// a server from before the switch has all of them and answers their view without the
    /// section - so the settings state stays as it is and the line is the plain complaint.
    pub(crate) async fn alt_speed(&mut self, active: bool) {
        let request = self.api.put_json(
            "/api/v1/settings/alt-speed/active",
            &map::AltSpeedActive { active },
        );
        match self.api.json::<map::SettingsDto>(request).await {
            Ok(dto) => {
                self.loaded_view(dto);
                self.want_limits = true;
            }
            Err(ApiError::NotFound(_)) => self.notify(Notice::Error(TOO_OLD.to_owned())),
            Err(problem) => self.notify(problem.notice()),
        }
    }
}

/// What a save answers when the route it asked for is not on this server: said in the plan's own
/// words.
const TOO_OLD: &str =
    "This server is too old to change its settings here. Update it to change them.";

/// What a player save answers on a connection started without this machine's paths
/// ([`crate::RemoteBackend::start`]): there is no `config.yaml` here to write it into.
const NO_CONFIG_HERE: &str =
    "This connection has no config file on this machine to save the player in.";
