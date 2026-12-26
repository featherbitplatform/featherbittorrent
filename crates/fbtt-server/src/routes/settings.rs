//! The server's own settings, read and written over the API: the limits the engine is running under and
//! the downloads section, saved to the server's `config.yaml` so a change survives a restart.
//!
//! These are product routes, so they arrive behind [`FbttAuth`](crate::auth::FbttAuth) and the browser
//! session's CSRF check exactly like the device and folder routes: who may change a server's settings is
//! the same question as who may add a device. What is decided here is the shape of the answers and what
//! lands in the file.
//!
//! Two things are worth being explicit about.
//!
//! The limits a screen sees are the normal pair as `config.yaml` holds it, not the pair the session is
//! running under. The two come apart on purpose: with the alternative pair switched on, the engine is under
//! rates the person did not put there and a view built off the session would show them under the heading
//! that edits the normal ones - and take them back as the normal ones on the next save. So `speed` is the
//! file's `limits:` and the alternative pair comes along under `alt_speed` with the switch that says which
//! of the two is in force; what the engine is really under stays fbt-api's own `/api/v1/session/limits`.
//!
//! Every write is ordered the same way - validate, write `config.yaml`, apply - and a write that fails
//! applies nothing. The file is the promise; a limit the file does not have must not take hold in a run that
//! could not record it. A file the server cannot read is answered `500 config_unreadable` and left where it
//! is, with nothing written and the running session untouched; a file that cannot be written is
//! `500 config_unwritable`, saying what the operating system said - neither answer names the config's path
//! or file name, which is where the server's log comes in. The apply is the last step of
//! the same write rather than something that follows it: it runs with the config lock still held, so two
//! changes written in one order cannot take effect in the other.
//!
//! A folder in a submitted section is checked twice over: lexically against the folders this run serves, in
//! both the spelling `config.yaml` gives them and the one the file system resolves them to, and then for real
//! by resolving the deepest part of the path that exists and requiring it inside a root. A link inside the
//! roots that leads out is refused by the second check, and a folder this server does not serve by either.
//!
//! The program a finished torrent runs is the one setting a client may not name on a server: it lives in the
//! server's `config.yaml`, and a request that carries the desktop app's launch secret - and only as a bearer
//! header - is the one thing that may set it. A password or key session, a browser's cookie session, and the
//! secret arriving in a URL all get `403 set_in_config_file`, which is the same line a read-only screen
//! shows.
//!
//! The proxy is written the same way and then applied to the running engine inside the same save, so the
//! engine ends on the last proxy written. Its password never leaves this process: the view says only
//! whether one is stored, a change keeps, clears or replaces it without the form ever holding it, and no
//! answer or log line here carries it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, StatusCode};
use fbt::{RateLimit, Session, SessionError};
use fbtt_core::fs_list::inside_roots;
use fbtt_core::interfaces::{
    FailedSave, FailedStep, Interface, after_failure, list_now, saved_not_applied, saved_partly,
    waiting_for,
};
use fbtt_core::proxy::ProxyHealth;
use fbtt_core::{
    AdvancedChange, AdvancedView, AltSpeedConfig, Binding, Config, ConnectionChange,
    ConnectionView, DownloadsChange, DownloadsView, LiveLimits, OnCompleteView, PrivacyConfig,
    PrivacyView, ProxyChange, ProxyProblem, ProxySetting, ProxyType, ProxyView, SeedingConfig,
    SettingsProblem, SettingsView, UpdatesView, engine_network, next_base, port_change,
    port_not_free, privacy_base, validate_advanced, validate_alt_speed, validate_connection,
    validate_downloads, validate_privacy, validate_seeding,
};
use serde::Deserialize;

use super::{RouteError, Shared, clean};
use crate::auth::locked;
use crate::{KEYCHAIN_BUSY, KEYCHAIN_TIMED_OUT, KeychainCallError, KeychainWorker};

/// How large a settings body may be, in bytes. The two bodies are a handful of numbers and three paths, so
/// this is far more room than they need and far less than fbt-api's 32 MiB for a `.torrent`.
pub(super) const MAX_SETTINGS_BODY: usize = 8 * 1024;

/// How large the privacy body may be, in bytes. It carries the blocklist's source, which may be
/// [`fbtt_core::blocklist::MAX_SOURCE_CHARS`] characters, and a character may take 12 bytes in a JSON
/// body (a `\uXXXX` pair for one outside the BMP): 4096 x 12 = 49152 bytes, plus the interface name
/// and the switches. 64 KiB holds every body the checks would accept.
pub(super) const MAX_PRIVACY_BODY: usize = 64 * 1024;

/// One KiB, the unit the limits are stated in. The engine counts bytes per second.
const KIB: u64 = 1024;

/// `GET /api/v1/settings`: the limits the engine is running under and this run's downloads settings, in the
/// one shape every surface reads ([`SettingsView`]).
///
/// `downloads.on_complete.editable` answers about *this* request: whether it carries the launch secret. The
/// configured program is shown either way - the difference a screen draws is between "you cannot change
/// this" and "there is nothing here" - and the two problems the automation last filed are shown beside the
/// fields they are about.
pub(super) async fn get(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Result<Json<SettingsView>, RouteError> {
    let config = shared.current_config();
    Ok(Json(view(&shared, &config, &headers).await?))
}

/// `GET /api/v1/settings/proxy/state`: how the engine's proxy is doing, as the product's [`ProxyHealth`]
/// (`{"state": "off" | "ok" | "unreachable" | "login_refused" | "udp_not_relayed"}`, and a `reason` with
/// `unreachable`). It is read off the session, never probed here, and answers behind the same sign-in as
/// the other settings routes.
///
/// The reason leaves the process display-safe and without the proxy's address, user name or password
/// ([`safe_health`]): a screen shows the headline and that reason and nothing else.
pub(super) async fn get_proxy_state(State(shared): State<Arc<Shared>>) -> Json<ProxyHealth> {
    let config = shared.current_config();
    Json(
        safe_health_with_keychain(
            fbtt_core::proxy::health(shared.session()),
            config.proxy.as_ref(),
            shared.proxy_keychain().map(Arc::as_ref),
        )
        .await,
    )
}

/// [`safe_health`] on the desktop app's engine, whose `config.yaml` holds no proxy password: the password
/// the reason must not carry is the keychain's, asked through the one keychain worker. The keychain is
/// asked only when there is a reason to redact and the config has no password of its own. A worker still
/// busy with an earlier call is not queued behind, and one that does not answer within its deadline (or
/// cannot be asked) leaves no way to know what to take out, so the reason goes and the headline alone is
/// left.
async fn safe_health_with_keychain(
    health: ProxyHealth,
    proxy: Option<&ProxySetting>,
    keychain: Option<&KeychainWorker>,
) -> ProxyHealth {
    let asks = matches!(&health, ProxyHealth::Unreachable { reason } if !reason.is_empty());
    let (Some(store), Some(setting), true) = (keychain, proxy, asks) else {
        return safe_health(health, proxy);
    };
    if !setting.password.as_deref().is_none_or(str::is_empty) {
        return safe_health(health, proxy);
    }
    let headline_only = ProxyHealth::Unreachable {
        reason: String::new(),
    };
    if store.busy() {
        return headline_only;
    }
    match store.get().await {
        Ok(password) => {
            let mut setting = setting.clone();
            setting.password = password;
            safe_health(health, Some(&setting))
        }
        Err(_) => headline_only,
    }
}

/// `health` as it may leave this process: the proxy's address and login out of its reason, and what is
/// left made display-safe.
fn safe_health(health: ProxyHealth, proxy: Option<&ProxySetting>) -> ProxyHealth {
    match health.redacted(proxy) {
        ProxyHealth::Unreachable { reason } => ProxyHealth::Unreachable {
            reason: fbt::display_safe(&reason, fbt::MAX_DISPLAY_CHARS),
        },
        other => other,
    }
}

/// `PUT /api/v1/settings/speed`: the normal pair's rates and the queue counts, saved to `config.yaml` so
/// the next run starts under the same limits, answering the view the save left behind.
///
/// The order is the point: the file is written first, and only then is the engine put under the limits -
/// and only when the alternative pair is not in force, which [`apply_speed`] decides from the switch as the
/// write left it. A save that could not be recorded - a config this server cannot read - is answered and
/// applies nothing, so a run never comes up under limits the file does not hold.
pub(super) async fn put_speed(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    given: Result<Json<LiveLimits>, JsonRejection>,
) -> Result<Json<SettingsView>, RouteError> {
    // A body that is not JSON of this shape comes back in this API's error shape rather than axum's
    // plain-text one.
    let Json(limits) = given?;
    // The engine is put under the limits inside the same lock the file was written under, so a speed save
    // racing another one cannot land on the older limits after the newer save has already been written.
    // `LiveLimits` is `Copy`, so the same value goes to both halves.
    let session = shared.session().clone();
    let config = shared
        .write_config(
            move |config| {
                config.limits = limits.into();
                Ok(())
            },
            move |config| apply_speed(&session, limits, config.alt_speed.active),
        )
        .await
        .map_err(|error| error.named(CONFIG_UNREADABLE))?;
    Ok(Json(view(&shared, &config, &headers).await?))
}

/// `PUT /api/v1/settings/downloads`: the folders, the switch and, for the one client allowed to name it, the
/// program to run - saved to `config.yaml`, answering the view the save left behind.
///
/// The checks come before the write, in this order: the program may only be named by a request carrying the
/// launch secret (`403 set_in_config_file`); the section has to be one this server could run, every folder
/// inside the folders it serves (`403 outside_roots` for one that is not, `400 invalid_setting` with the
/// plan's own line for the rest); and every folder has to be somewhere this server may really write, checked
/// against the roots once the deepest part of the path that exists is resolved, so a link inside the roots
/// that leads out is refused the same way. Nothing is written for a refusal. Once it is written, the
/// downloads automation is put under the new settings, inside the same lock the write was made under.
pub(super) async fn put_downloads(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    given: Result<Json<DownloadsChange>, JsonRejection>,
) -> Result<Json<SettingsView>, RouteError> {
    let Json(change) = given?;
    // The program is the one setting a client may not name on a server, whatever account it signed in with:
    // it lives in the server's own `config.yaml`, and only the desktop app that started this engine may set
    // it, through its launch secret. Answered before anything else, so the file is exactly as it was.
    if change.on_complete.is_some() && !shared.program_is_editable(&headers) {
        return Err(RouteError::new(
            StatusCode::FORBIDDEN,
            "set_in_config_file",
            SettingsProblem::NotEditable.message(),
        ));
    }
    // What this server may name: the folders it serves, in both the spelling `config.yaml` gives them and the
    // one the file system resolves them to. The section has to be one this run could work in, and the three
    // folders have to be different places.
    let roots = shared.served_roots_for_validation();
    if let Err(problem) = validate_downloads(&change, Some(&roots)) {
        return Err(problem_error(problem));
    }
    // And every folder has to be really inside one of them, not only spelled that way: below a root as
    // spelled, and below a root again once the deepest part of it that exists is resolved, so a link inside
    // the roots that leads out - or a folder named past one - is refused rather than written through. This
    // asks the file system, so it runs on the blocking pool like every other disk call here.
    folders_are_inside(&shared, &change).await?;
    // The roots this run serves, as spelled: pinned into the file before a change moves the download folder,
    // so the allowed folders do not move with it. A window-only desktop engine has wide roots only in
    // memory, so pinning them would expose the whole disk to the next serving run.
    let roots = shared.served_roots();
    let pin_roots = !shared.auth.secret_only();
    let desktop_engine = shared.program_editable;
    let home = fbtt_core::fs_list::home_dir();
    // The automation is put under the settings the file now holds - inside the same lock the write was made
    // under - so the watch folder and the completion program follow a save without a restart, and two saves
    // racing cannot leave it on the older settings. This runs after the write: a write that failed changed
    // nothing and applies nothing.
    let applying = Arc::clone(&shared);
    let config = shared
        .write_config(
            move |config| {
                if pin_roots {
                    pin_roots_before_moving(
                        config,
                        &change,
                        &roots,
                        desktop_engine,
                        home.as_deref(),
                    );
                }
                config.download_dir = change.default_dir.clone();
                config.downloads.apply(&change);
                Ok(())
            },
            move |config| {
                applying
                    .automation()
                    .update(config.download_dir.clone(), config.downloads.clone());
            },
        )
        .await
        .map_err(|error| error.named(CONFIG_UNREADABLE))?;
    Ok(Json(view(&shared, &config, &headers).await?))
}

/// `PUT /api/v1/settings/proxy`: the proxy every connection goes through, saved to `config.yaml` and
/// applied to the running engine without a restart, answering the view the save left behind.
///
/// The change is resolved against the password the file holds as it is read for the write (`keep` keeps
/// it, `clear` removes it, `{"set": ..}` replaces it) and the setting that leaves is checked with the same
/// rules the engine starts under; one it refuses is `400 invalid_setting` with the line to show, and
/// neither the file nor the engine changes. Keeping a stored password while naming a new host or port is
/// refused the same way: the password is typed again for a new address. `type: none` removes the
/// `proxy:` key and puts back the switches this run started on. The engine is switched inside the same
/// save, so two saves in quick succession leave it on the second. A switch the engine refuses after the
/// write (its new network stack would not build, or the session is shutting down) leaves the engine on
/// the previous setting, so the previous setting is written back to the file and the view, and the
/// answer is `500 proxy_not_applied` with the engine's reason (and the write-back's, if that failed too):
/// never a quiet direct connection behind a file that names a proxy.
pub(super) async fn put_proxy(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    given: Result<Json<ProxyChange>, JsonRejection>,
) -> Result<Json<SettingsView>, RouteError> {
    let Json(change) = given?;
    // What the change step hands the apply step, both inside the same serialized save: the proxy the file
    // held and the password the keychain held before this change, so a failure can put both back, what
    // the keychain holds now, and the setting the engine is to switch to, password included (the file may
    // not hold it).
    let previous: Arc<Mutex<Previous>> = Arc::default();
    let before = Arc::clone(&previous);
    let keychain = shared.proxy_keychain().cloned();
    let applying = Arc::clone(&shared);
    let config = shared
        .write_config_then(
            move |mut config| async move {
                let invalid = |problem: ProxyProblem| {
                    RouteError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid_setting",
                        problem.message(),
                    )
                };
                // A keychain still working on an earlier request's call is not asked again: a save now
                // would queue behind a call nobody knows the outcome of. Refused before anything is
                // written.
                if keychain.as_ref().is_some_and(|store| store.busy()) {
                    return Err(RouteError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "keychain_busy",
                        KEYCHAIN_BUSY,
                    ));
                }
                // With a keychain, the stored password is the keychain's (or one the file still holds,
                // which the app's start could not move): `keep` keeps that one, under B3's same rules.
                let held = match &keychain {
                    Some(store) => store
                        .get()
                        .await
                        .map_err(|problem| keychain_error(&problem.message()))?,
                    None => None,
                };
                let mut stored = config.proxy.clone();
                if let Some(setting) = stored.as_mut()
                    && setting.password.as_deref().is_none_or(str::is_empty)
                {
                    setting.password.clone_from(&held);
                }
                let resolved = change.resolve(stored.as_ref()).map_err(invalid)?;
                if let Some(setting) = &resolved {
                    setting.validate().map_err(invalid)?;
                }
                // A password the keychain holds belongs to the address it was given for. When the address
                // changes, it leaves the keychain before the file names the new address, so a crash
                // between the two writes can leave no password but never the old one beside a new host.
                let moving = held.is_some()
                    && match (stored.as_ref(), resolved.as_ref()) {
                        (Some(old), Some(new)) => !old.same_address(new),
                        _ => true,
                    };
                let mut now = held.clone();
                if moving && let Some(store) = &keychain {
                    if let Err(problem) = store.put(None).await {
                        // Nothing is written yet: the file and the engine are as they were, and so is the
                        // keychain unless the call is still to land (which the answer then says).
                        tracing::warn!(problem = %clean(&problem.message()), "the old proxy password could not be removed");
                        return Err(not_saved(match problem {
                            KeychainCallError::TimedOut => KEYCHAIN_TIMED_OUT.to_string(),
                            other => password_not_saved(&clean(&other.message())),
                        }));
                    }
                    now = None;
                }
                let mut file = resolved.clone();
                if keychain.is_some()
                    && let Some(setting) = file.as_mut()
                {
                    // The keychain holds it; the file never does.
                    setting.password = None;
                }
                *locked(&before) = Previous {
                    file: config.proxy.clone(),
                    keychain: held,
                    now,
                    engine: resolved,
                };
                config.proxy = file;
                Ok(config)
            },
            move |config: &Config| {
                // The proxy as the file now holds it: what this run reports once the engine holds it.
                let saved_proxy = config.proxy.clone();
                // The switch as the file now holds it: the checker's next check goes out on the
                // proxy this save leaves the engine with, whichever way the save ends.
                let on = config.check_updates == Some(true);
                async move {
                let (engine, keychain_before, keychain_now) = {
                    let previous = locked(&previous);
                    (
                        previous.engine.clone(),
                        previous.keychain.clone(),
                        previous.now.clone(),
                    )
                };
                let wanted = engine.as_ref().and_then(|setting| setting.password.clone());
                let keychain = applying.proxy_keychain().cloned();
                // The keychain is written after the file and before the engine: a keychain that will not
                // take the password leaves the engine on the setting it has, and the file goes back.
                if let Some(store) = &keychain
                    && wanted != keychain_now
                    && let Err(problem) = store.put(wanted.as_deref()).await
                {
                        let timed_out = problem == KeychainCallError::TimedOut;
                        let problem = clean(&problem.message());
                        tracing::warn!(problem = %problem, "the proxy password could not be saved");
                        // The file first, and the previous password back only once the file names
                        // the previous address again (`roll_back`). A write that timed out may still
                        // land, so the previous password is queued behind it whatever the keychain
                        // held when this save began.
                        let changed = timed_out || keychain_now != keychain_before;
                        let rollback =
                            roll_back(&applying, &previous, Some(store), changed, keychain_before)
                                .await;
                        return Err(not_saved(if timed_out {
                            KEYCHAIN_TIMED_OUT.to_string()
                        } else {
                            keychain_refused(&problem, &rollback)
                        }));
                }
                // The setting just resolved, applied over the settings this run started on: the
                // change step ran under the same lock, so it is always the latest.
                let base = applying.base_settings();
                let binding = applying.binding();
                let offline = applying.offline();
                let previous_network = applying.session().network_settings();
                let asked = engine_network(&base, &binding, engine.as_ref(), offline);
                let Err(problem) = fbtt_core::proxy::apply_now(
                    applying.session(),
                    engine.as_ref(),
                    &base,
                    &binding,
                    offline,
                )
                .await
                else {
                    applying.set_engine_proxy(engine);
                    // The engine is on the new proxy: the checker's next check goes out the same way.
                    applying.set_updates(on);
                    return Ok(());
                };
                tracing::warn!(problem = %problem, "the saved proxy could not be applied");
                if after_failure(
                    FailedStep::Network,
                    &asked,
                    &applying.session().network_settings(),
                    &previous_network,
                ) == FailedSave::Stands
                {
                    // Failed closed: the engine holds the new proxy under its binding and sends
                    // nothing until it can build its network on it. That is the setting in force, so
                    // the file, the keychain and this run's view keep it.
                    applying.set_running_proxy(saved_proxy);
                    applying.set_engine_proxy(engine);
                    // The engine holds the new proxy: the checker's next check goes out the same way.
                    applying.set_updates(on);
                    return Err(RouteError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "interface_not_applied",
                        saved_not_applied(&problem),
                    ));
                }
                // The engine refused the new stack (a listen address that will not bind again, a session
                // shutting down) and stays on the previous setting. The file, the keychain and the view go
                // back to it too, still under the same lock, so nothing claims a proxy the engine is not
                // using and the engine is never on a password the keychain does not hold.
                let changed = wanted != keychain_before;
                let rollback = roll_back(
                    &applying,
                    &previous,
                    keychain.as_ref(),
                    changed,
                    keychain_before,
                )
                .await;
                // A keychain that did not answer in time is said exactly so: the call is still queued
                // and lands after everything before it.
                let message = if rollback.timed_out {
                    KEYCHAIN_TIMED_OUT.to_string()
                } else {
                    engine_refused(&problem, &rollback)
                };
                Err(RouteError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "proxy_not_applied",
                    message,
                ))
                }
            },
        )
        .await
        .map_err(|error| error.named(CONFIG_UNREADABLE))?;
    Ok(Json(view(&shared, &config, &headers).await?))
}

/// What a proxy save's change step hands its apply step. Its `Debug` is never asked for: it holds
/// passwords.
#[derive(Default)]
struct Previous {
    /// The `proxy:` section `config.yaml` held before the change, to write back on a failure.
    file: Option<ProxySetting>,
    /// The password the keychain held before the change, to put back on a failure. Always `None` with no
    /// keychain.
    keychain: Option<String>,
    /// The password the keychain holds once the change step is done: the old one, or none when the
    /// address changed and the old one was taken out before the save.
    now: Option<String>,
    /// The setting the engine is to switch to, with its password.
    engine: Option<ProxySetting>,
}

/// What a failed proxy save could not put back. Every reason is display-safe.
#[derive(Debug, Default, PartialEq, Eq)]
struct Rollback {
    /// Why `config.yaml` could not be written back, when it could not.
    file: Option<String>,
    /// Why the keychain would not take the previous password again, when it would not.
    keychain: Option<String>,
    /// The file could not go back, so the previous password was left out of the keychain, which now holds
    /// none: putting it back beside a file that names the new address would hand it to the new host.
    keychain_left_empty: bool,
    /// The keychain did not answer the restore in time; it is queued and lands after every earlier call.
    timed_out: bool,
}

/// Puts a failed proxy save back: `config.yaml` first, then (only once the file names the previous
/// address again, and only when `changed` says the keychain no longer holds it) the previous password
/// into the keychain, or nothing for none.
async fn roll_back(
    shared: &Shared,
    previous: &Mutex<Previous>,
    store: Option<&Arc<KeychainWorker>>,
    changed: bool,
    password: Option<String>,
) -> Rollback {
    let file = locked(previous).file.take();
    if let Err(problem) = shared
        .rewrite_from_apply(move |config| config.proxy = file)
        .await
    {
        return Rollback {
            file: Some(problem),
            keychain_left_empty: store.is_some() && changed && password.is_some(),
            ..Rollback::default()
        };
    }
    let Some(store) = store.filter(|_| changed) else {
        return Rollback::default();
    };
    match store.put(password.as_deref()).await {
        Ok(()) => Rollback::default(),
        Err(KeychainCallError::TimedOut) => {
            tracing::warn!("{KEYCHAIN_TIMED_OUT}");
            Rollback {
                keychain: Some(KEYCHAIN_TIMED_OUT.to_string()),
                timed_out: true,
                ..Rollback::default()
            }
        }
        Err(problem) => {
            let problem = clean(&problem.message());
            tracing::warn!(problem = %problem, "the previous proxy password could not be put back");
            Rollback {
                keychain: Some(problem),
                ..Rollback::default()
            }
        }
    }
}

/// The sentence a message ends with when the keychain was left without the previous password.
const KEYCHAIN_LEFT_EMPTY: &str = "The previous password was not put back in the keychain, so type it again in the Proxy section.";

/// A proxy save the keychain refused: `500 proxy_password_not_saved` with `message`.
fn not_saved(message: String) -> RouteError {
    RouteError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "proxy_password_not_saved",
        message,
    )
}

/// What a proxy save answers when the keychain would not take the new password (or let the old one
/// go) and nothing changed: `problem` is the keychain's display-safe reason.
fn password_not_saved(problem: &str) -> String {
    format!(
        "The keychain did not save the proxy password, so the previous setting is kept: {problem}"
    )
}

/// The answer to a keychain that refused the new password after the file was written: what failed, and
/// what could not be put back. The engine was never asked. Every reason is display-safe.
fn keychain_refused(problem: &str, rollback: &Rollback) -> String {
    match (&rollback.file, &rollback.keychain) {
        (Some(file), _) => {
            let mut message = format!(
                "The keychain did not save the proxy password, and config.yaml could not be put back \
                 and names the new proxy: {file}. The engine is still on the previous setting."
            );
            if rollback.keychain_left_empty {
                message.push(' ');
                message.push_str(KEYCHAIN_LEFT_EMPTY);
            }
            message.push_str(&format!(" The keychain's reason: {problem}"));
            message
        }
        (None, Some(keychain)) => format!(
            "The keychain did not save the proxy password, and it could not get the previous password \
             back: {keychain}. config.yaml names the previous proxy again and the engine is still on it. \
             The keychain's reason: {problem}"
        ),
        (None, None) => password_not_saved(problem),
    }
}

/// The answer to an engine that refused to switch: what was put back, and what could not be. Every reason
/// is display-safe.
fn engine_refused(problem: &str, rollback: &Rollback) -> String {
    match (&rollback.file, &rollback.keychain) {
        (Some(file), _) => {
            let message = fbtt_core::proxy::not_rolled_back(problem, file);
            if rollback.keychain_left_empty {
                format!("{message}. {KEYCHAIN_LEFT_EMPTY}")
            } else {
                message
            }
        }
        (None, Some(keychain)) => format!(
            "The engine could not switch to this proxy and is still on the previous setting, and \
             config.yaml names it again, but the keychain could not get the previous password back: \
             {keychain}. The engine's reason: {problem}"
        ),
        (None, None) => fbtt_core::proxy::not_applied(problem),
    }
}

/// Whether every folder a submitted section names is somewhere this server may really write: below a root as
/// spelled, and below a root again once the deepest part of the path that exists is resolved
/// ([`inside_roots`]). A folder outside every root is `403 outside_roots`.
///
/// The check asks the file system for each folder, so it runs on the blocking pool: a request waits on it,
/// and a config directory on a slow disk must not hold the connection's task while it does.
async fn folders_are_inside(
    shared: &Arc<Shared>,
    change: &DownloadsChange,
) -> Result<(), RouteError> {
    let roots = Arc::clone(&shared.roots);
    let folders: Vec<PathBuf> = submitted_folders(change).map(Path::to_path_buf).collect();
    let inside = tokio::task::spawn_blocking(move || {
        folders.iter().all(|folder| inside_roots(&roots, folder))
    })
    .await
    .map_err(|problem| {
        tracing::warn!(problem = %problem, "the downloads folders could not be checked");
        RouteError::internal("the downloads folder could not be checked")
    })?;
    if inside {
        Ok(())
    } else {
        Err(problem_error(SettingsProblem::OutsideRoots))
    }
}

/// The error code a settings write answers when `config.yaml` cannot be read for edit: the same `500` a
/// device add gives, under the name a client of these routes reads. A config that cannot be *written* keeps
/// its own `config_unwritable` ([`Shared::write_config`]).
const CONFIG_UNREADABLE: &str = "config_unreadable";

/// The view one request reads: the normal pair as the file holds it, the downloads section and the
/// alternative pair with its switch, with `editable` answering about this request's own credential. A
/// keychain that could not be asked whether it holds the proxy password is a `500`.
async fn view(
    shared: &Shared,
    config: &Config,
    headers: &HeaderMap,
) -> Result<SettingsView, RouteError> {
    let (watch_problem, on_complete_problem) = shared.automation().problems();
    Ok(SettingsView {
        speed: config.limits.into(),
        downloads: DownloadsView {
            default_dir: config.download_dir.clone(),
            unfinished_dir: config.downloads.unfinished_dir.clone(),
            start_paused: config.downloads.start_paused,
            watch_dir: config.downloads.watch_dir.clone(),
            on_complete: OnCompleteView {
                program: config.downloads.on_complete.clone(),
                editable: shared.program_is_editable(headers),
            },
            watch_problem,
            on_complete_problem,
        },
        proxy: proxy_view(shared, config).await?,
        alt_speed: config.alt_speed.clone(),
        seeding: config.seeding.clone(),
        connection: ConnectionView {
            listen_port: config.listen_port,
            port_in_use: shared
                .session()
                .local_addrs()
                .first()
                .map(|addr| addr.port()),
            random_port: config.connection.random_port,
            upnp: config.connection.upnp,
            natpmp: config.connection.natpmp,
            max_connections: config.connection.max_connections,
            max_connections_per_torrent: config.connection.max_connections_per_torrent,
            encryption: config.connection.encryption,
            incoming_off_for_proxy: config.proxy.as_ref().is_some_and(|proxy| proxy.is_set()),
        },
        privacy: PrivacyView {
            blocklist_state: shared.blocklist().state(),
            ..PrivacyView::read(
                &config.privacy,
                shared.session(),
                &shared.binding(),
                &list_now(shared.interfaces()).await,
            )
        },
        advanced: AdvancedView::of(config),
        updates: Some(UpdatesView {
            check: config.check_updates,
            version: fbtt_core::update::running_version().to_owned(),
            available: shared.checker().available(),
        }),
    })
}

/// How long `POST /api/v1/settings/blocklist/update` waits for its load before it answers with the load
/// still running. A file loads well within it; a slow web address answers later, in the state a
/// `GET /api/v1/settings` reads.
const UPDATE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// `POST /api/v1/settings/blocklist/update` (Update now): loads the blocklist the running privacy section
/// names again, and answers the view once that load is done, or after [`UPDATE_WAIT`] with it still
/// running. The result is in `privacy.blocklist_state`: a failed load keeps the list in force and says
/// why in its `problem`. With no source set the filter is emptied.
pub(super) async fn post_blocklist_update(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Result<Json<SettingsView>, RouteError> {
    let generation = shared.update_blocklist().await;
    shared.blocklist().settled(generation, UPDATE_WAIT).await;
    let config = shared.current_config();
    Ok(Json(view(&shared, &config, &headers).await?))
}

/// Whether a blocklist file a privacy save names is inside the folders this server serves: below a root
/// as written, and below one again once the deepest part of the path that exists is resolved
/// ([`inside_roots`], the check the downloads folders get), so a link inside the roots that leads out is
/// refused. A web address is not a file and passes. The load checks the file again, links followed.
async fn blocklist_is_inside(shared: &Arc<Shared>, source: Option<&str>) -> Result<(), RouteError> {
    let Some(Ok(fbtt_core::blocklist::Source::File(path))) =
        source.map(fbtt_core::blocklist::Source::parse)
    else {
        return Ok(());
    };
    // A desktop engine may keep the file it started with even when that file is outside the folder
    // roots. Its loader has a file-only exception; a different path still goes through the normal check.
    if shared.program_editable && shared.current_config().privacy.blocklist.as_deref() == source {
        return Ok(());
    }
    let roots = Arc::clone(&shared.roots);
    let inside = tokio::task::spawn_blocking(move || inside_roots(&roots, &path))
        .await
        .map_err(|problem| {
            tracing::warn!(problem = %problem, "the blocklist file could not be checked");
            RouteError::internal("the blocklist file could not be checked")
        })?;
    if inside {
        Ok(())
    } else {
        Err(problem_error(SettingsProblem::BlocklistOutsideRoots))
    }
}

/// The body of `PUT /api/v1/settings/alt-speed/active`: the switch, and nothing else. A body naming
/// anything beside it is refused rather than ignored, because the one field that is there is the whole
/// answer and a client that meant more than that is a client with a wrong idea of this route.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AltSpeedActive {
    /// Which of the server's two rate pairs this run is to be under.
    pub(super) active: bool,
}

/// `PUT /api/v1/settings/alt-speed`: the alternative pair's rates and its window, saved to `config.yaml`
/// and answered as the view the save left behind.
///
/// The switch is not this route's: the body carries the copy of it the screen loaded, and this write keeps
/// whatever the file says, so a screen that shows a switch somebody else moved cannot write its stale copy
/// over the truth on its way to saving a window. Rates and window go in; the engine follows only if the
/// switch is on, because then the pair it runs under is the pair just edited. A schedule that moved is
/// handed to this server's own scheduler together with the switch as the file has it, so the window that
/// takes hold at the next reading is the window just written and not the one this run started on - and a
/// save that *enables* a schedule lets the loop correct the switch at the next reading, the same way the
/// server's own start would ([`fbtt_core::alt_speed::spawn`]).
pub(super) async fn put_alt_speed(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    given: Result<Json<AltSpeedConfig>, JsonRejection>,
) -> Result<Json<SettingsView>, RouteError> {
    let Json(section) = given?;
    // The same two refusals the file and the TUI make, in the same words: a schedule that names no days can
    // never open, and a time that is not a minute of the day is not a window. Nothing is written for either.
    if let Err(problem) = validate_alt_speed(&section) {
        return Err(problem_error(problem));
    }
    // The engine and the scheduler are put under what the file now holds inside the same write the file
    // was written under, so two saves racing cannot leave the run under the older window. The schedule goes
    // over on every successful save, changed or not: it is what the loop judges its next reading by, and a
    // schedule the loop already has changes nothing about the answer.
    let updates = shared.alt_speed_updates();
    let session = shared.session().clone();
    let config = shared
        .write_config(
            move |config| {
                // Rates and schedule, never the switch (see [`AltSpeedConfig::apply`]).
                config.alt_speed.apply(&section);
                Ok(())
            },
            move |config| {
                let _ = updates.send((config.alt_speed.schedule.clone(), config.alt_speed.active));
                // The rates the person just saved are the rates in force exactly while the switch is on;
                // with it off this save changed no pair the engine is under, and the engine keeps whatever
                // it is under (see [`apply_speed`]'s rule for the other route).
                if config.alt_speed.active {
                    session.set_rate_limit(config.engine_limits());
                }
            },
        )
        .await
        .map_err(|error| error.named(CONFIG_UNREADABLE))?;
    Ok(Json(view(&shared, &config, &headers).await?))
}

/// `PUT /api/v1/settings/alt-speed/active`: the switch that decides which of the two pairs this run is
/// under, saved to `config.yaml` and put on the engine inside the same write, answered as the view the save
/// left behind.
///
/// This is the one route a hand on the switch uses and the one the server's own scheduler reaches for when
/// a window opens or closes, so a browser, the TUI and the schedule all move the same state through the same
/// write ([`set_alt_speed_active`]) and file, switch and engine cannot drift apart.
pub(super) async fn put_alt_speed_active(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    given: Result<Json<AltSpeedActive>, JsonRejection>,
) -> Result<Json<SettingsView>, RouteError> {
    let Json(AltSpeedActive { active }) = given?;
    let config = set_alt_speed_active(&shared, active)
        .await
        .map_err(|error| error.named(CONFIG_UNREADABLE))?;
    Ok(Json(view(&shared, &config, &headers).await?))
}

/// `PUT /api/v1/settings/seeding`: the seeding limits and the action taken when one is reached,
/// saved to `config.yaml` and answered as the view the save left behind.
///
/// The whole section is written - the ratio, the minutes and the action - and the engine is put
/// under the limits the file now holds inside the same write, so two saves racing cannot leave the
/// run under the older section. The task that acts on a limit is told through the channel the
/// server owns, so the file, the engine and the task cannot disagree: a save that is refused
/// changes none of the three.
pub(super) async fn put_seeding(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    given: Result<Json<SeedingConfig>, JsonRejection>,
) -> Result<Json<SettingsView>, RouteError> {
    let Json(section) = given?;
    // The same checks the file and the TUI make, in the same words: a ratio outside the plan's
    // range, or a minute count of zero or past the year, is refused before anything is written.
    if let Err(problem) = validate_seeding(&section) {
        return Err(problem_error(problem));
    }
    let updates = shared.seeding_updates();
    let session = shared.session().clone();
    let config = shared
        .write_config(
            move |config| {
                config.seeding = section;
                Ok(())
            },
            move |config| {
                // The limits the person just saved are the limits in force: the engine is put
                // under them the moment the write lands, in the same write the file was saved in.
                // A failure here cannot fail after the validation passed; the log line is the same
                // one the alternative pair's save logs.
                if let Err(error) = session.set_seed_limits(config.seeding.limits()) {
                    tracing::warn!(error = %error, "the seeding limits could not be applied");
                }
                let _ = updates.send_replace(config.seeding.clone());
            },
        )
        .await
        .map_err(|error| error.named(CONFIG_UNREADABLE))?;
    Ok(Json(view(&shared, &config, &headers).await?))
}

/// `PUT /api/v1/settings/connection`: the port, the two forwarding switches, the two peer limits and
/// the encryption policy, saved to `config.yaml` and applied to the running engine without a restart,
/// answering the view the save left behind.
///
/// The checks come first: the port is a number from 1 to 65535, the maximum is a number from 2 to
/// 10000, and the per-torrent limit is a number from 1 to the maximum. A refusal writes nothing and
/// changes nothing. The write is one rename for both keys - the port and the whole `connection:`
/// section - so both land or neither.
///
/// The engine is put under the network first: the port and the two switches, derived over the
/// settings this run started on ([`next_base`]), which is the step that can fail and the step that
/// changes nothing when it does. The limits and the encryption go in after, which is the step that
/// closes peers on a lowered limit. A bind failure answers `400 invalid_setting` with the one line
/// the TUI shows ([`port_not_free`]); any other engine failure answers `500` with the engine's own
/// reason. Either way the file and this run's view go back to what they were - the file's own
/// previous values, which may differ from the running ones after a hand edit - and, when the
/// network had already changed, the engine is put back too, best effort.
pub(super) async fn put_connection(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    given: Result<Json<ConnectionChange>, JsonRejection>,
) -> Result<Json<SettingsView>, RouteError> {
    let Json(change) = given?;
    if let Err(problem) = validate_connection(&change) {
        return Err(problem_error(problem));
    }
    // What the change step hands the apply step, both inside the same serialized save: the file's
    // previous two values, for the rollback.
    let previous: Arc<Mutex<Option<(u16, fbtt_core::ConnectionConfig)>>> = Arc::default();
    let applying = Arc::clone(&shared);
    let previous_for_change = Arc::clone(&previous);
    let previous_for_apply = Arc::clone(&previous);
    let applying_for_apply = Arc::clone(&applying);
    let config = shared
        .write_config_running(
            move |mut config| async move {
                let previous_file = (config.listen_port, config.connection);
                *locked(&previous_for_change) = Some(previous_file);
                config.listen_port = change.listen_port;
                config.connection = change.config();
                Ok(config)
            },
            move |config: &Config| {
                let connection = config.connection;
                // The proxy the engine holds, password included: the file's copy has none on the
                // desktop app's engine, and the engine would be handed a login without its password.
                let proxy = applying_for_apply.engine_proxy();
                let listen_port = config.listen_port;
                async move {
                    // What the engine was last given, not the file: every save of any section reads the
                    // file back into the current config, so after a hand edit of the port the file's
                    // number is one the engine never listened on.
                    let (old_port, old_connection) = applying_for_apply.running_connection();
                    let session = applying_for_apply.session().clone();
                    // The base the network settings are derived over: the run's own settings, with the
                    // switches this save chose and the port this save moves, if any. The addresses keep
                    // their own IP - loopback in a test, wildcards in a run - and only the port changes.
                    let next = next_base(
                        &applying_for_apply.base_settings(),
                        &connection,
                        port_change((old_port, &old_connection), (listen_port, &connection)),
                    );
                    // The engine's own connection settings, before the change, so a failed limits step can
                    // put them back: the PEX switch lives in this value and is not this save's to move.
                    let before = session.connection_settings();
                    // The overrides in the one order: the interface binding the engine is on, the proxy,
                    // then `--offline`, which keeps forwarding off whatever this save turned on.
                    let binding = applying_for_apply.binding();
                    let offline = applying_for_apply.offline();
                    let previous_network = session.network_settings();
                    let asked = engine_network(&next, &binding, proxy.as_ref(), offline);
                    let network_applied = session.set_network_settings(asked.clone()).await;
                    // The limits and the encryption, over the engine's own connection settings. PEX is in that value
                    // and is the privacy section's: it stays as the engine has it.
                    let connection_for = |mut current: fbt::ConnectionSettings| {
                        current.max_peers_global = connection.max_connections;
                        current.max_peers_per_torrent = connection.max_connections_per_torrent;
                        current.encryption = connection.encryption.policy();
                        current
                    };
                    let mut error_line = String::new();
                    // A bind failure is the one engine error that is a fact about the port, and the
                    // only one this route answers with a `400`: the line the TUI shows.
                    let mut bind_failure = false;
                    if let Err(error) = network_applied {
                        let reason = clean(&error.to_string());
                        tracing::warn!(error = %reason, "the connection settings could not be applied to the engine");
                        if after_failure(
                            FailedStep::Network,
                            &asked,
                            &session.network_settings(),
                            &previous_network,
                        ) == FailedSave::Stands
                        {
                            // Failed closed: the engine holds the new network under its binding and
                            // sends nothing until it can build it. That is the setting in force, so it
                            // stays saved, and the limits go in beside it.
                            applying_for_apply.set_base_settings(next);
                            applying_for_apply.set_running_connection(listen_port, connection);
                            if let Err(e) = session
                                .set_connection_settings(connection_for(session.connection_settings()))
                                .await
                            {
                                tracing::warn!(error = %e, "the connection limits could not be applied");
                            }
                            return Err(RouteError::new(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "interface_not_applied",
                                saved_not_applied(&reason),
                            ));
                        }
                        bind_failure = matches!(error, SessionError::Bind(_));
                        error_line = match error {
                            // The port the engine was asked to bind, which is the saved one when
                            // the port moves and the run's own (a drawn one, say) when only a
                            // switch changed.
                            SessionError::Bind(io) => port_not_free(
                                next.listen_addrs
                                    .first()
                                    .map_or(listen_port, |a| a.port()),
                                &io.to_string(),
                            ),
                            _ => reason,
                        };
                    } else if let Err(error) = session
                        .set_connection_settings(connection_for(session.connection_settings()))
                        .await
                    {
                        error_line = clean(&error.to_string());
                        if after_failure(
                            FailedStep::AfterNetwork,
                            &asked,
                            &session.network_settings(),
                            &previous_network,
                        ) == FailedSave::Stands
                        {
                            // Rolling the network back would unbind the engine: the save stands, bound.
                            applying_for_apply.set_base_settings(next);
                            applying_for_apply.set_running_connection(listen_port, connection);
                            return Err(RouteError::new(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "connection_not_applied",
                                saved_partly(&error_line),
                            ));
                        }
                        // The network step succeeded and the engine is on the new network: put it
                        // back, best effort, alongside the connection settings read before the change.
                        if let Err(e) = session.set_network_settings(previous_network).await {
                            tracing::warn!(error = %e, "the connection rollback could not restore the engine");
                        }
                        if let Err(e) = session.set_connection_settings(before).await {
                            tracing::warn!(error = %e, "the connection rollback could not restore the engine");
                        }
                    }
                    if error_line.is_empty() {
                        applying_for_apply.set_base_settings(next);
                        applying_for_apply.set_running_connection(listen_port, connection);
                        return Ok(());
                    }
                    // The file and this run's view go back to what they were. The file's own previous
                    // values are restored, which may differ from the running ones after a hand edit.
                    let (port, connection) = *locked(&previous_for_apply)
                        .as_ref()
                        .expect("the change step ran");
                    let rollback = applying_for_apply
                        .rewrite_from_apply(move |config| {
                            config.listen_port = port;
                            config.connection = connection;
                        })
                        .await;
                    let line = match rollback {
                        Ok(()) => error_line,
                        Err(reason) => {
                            format!("{error_line} The file could not be put back: {reason}")
                        }
                    };
                    let error = if bind_failure {
                        RouteError::new(StatusCode::BAD_REQUEST, "invalid_setting", line)
                    } else {
                        RouteError::new(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "connection_not_applied",
                            line,
                        )
                    };
                    Err(error)
                }
            },
        )
        .await
        .map_err(|error| error.named(CONFIG_UNREADABLE))?;
    Ok(Json(view(&shared, &config, &headers).await?))
}

/// The body `PUT /api/v1/settings/advanced` takes: every field named, and nothing else. A body that
/// leaves one out or carries one this route does not know is a badly shaped request, not a section
/// with a value guessed for it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AdvancedBody {
    cache_size_mib: u64,
    recheck_on_completion: bool,
    preallocate: bool,
}

impl From<AdvancedBody> for AdvancedChange {
    fn from(body: AdvancedBody) -> AdvancedChange {
        AdvancedChange {
            cache_size_mib: body.cache_size_mib,
            recheck_on_completion: body.recheck_on_completion,
            preallocate: body.preallocate,
        }
    }
}

/// `PUT /api/v1/settings/advanced`: the disk cache size and the two disk switches (the recheck on
/// completion and pre-allocation), saved to `config.yaml` and applied to the running engine without a
/// restart, answering the view the save left behind.
///
/// The cache is checked first (0 to 16384 MiB, `400 invalid_setting`), and a refusal writes nothing.
/// The write is one rename for both places the section lives - the top-level `cache_size_mib` and the
/// `advanced:` switches - so both land or neither. The engine then takes the three as one value; only
/// once it has are they stored in the base, so a later proxy, connection or privacy save, which derive
/// from the base, carry them. An engine that refuses puts the file and this run's view back to what
/// they held, and answers `500 advanced_not_applied` with the engine's own line.
pub(super) async fn put_advanced(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    given: Result<Json<AdvancedBody>, JsonRejection>,
) -> Result<Json<SettingsView>, RouteError> {
    let Json(body) = given?;
    let change = AdvancedChange::from(body);
    if let Err(problem) = validate_advanced(&change) {
        return Err(problem_error(problem));
    }
    // The file's previous section, from the change step to the apply step's rollback.
    let previous: Arc<Mutex<Option<AdvancedView>>> = Arc::default();
    let previous_for_change = Arc::clone(&previous);
    let applying = Arc::clone(&shared);
    let config = shared
        .write_config_running(
            move |mut config| async move {
                *locked(&previous_for_change) = Some(AdvancedView::of(&config));
                change.apply_to(&mut config);
                Ok(config)
            },
            move |config: &Config| {
                let disk = config.disk_settings();
                async move {
                    let session = applying.session().clone();
                    match session.set_disk_settings(disk).await {
                        Ok(()) => {
                            let mut base = applying.base_settings();
                            base.set_disk(disk);
                            applying.set_base_settings(base);
                            Ok(())
                        }
                        Err(error) => {
                            let line = clean(&error.to_string());
                            tracing::warn!(error = %line, "the disk settings could not be applied to the engine");
                            let previous = (*locked(&previous)).expect("the change step ran");
                            let rollback = applying
                                .rewrite_from_apply(move |config| previous.apply_to(config))
                                .await;
                            let line = match rollback {
                                Ok(()) => line,
                                Err(reason) => {
                                    format!("{line} The file could not be put back: {reason}")
                                }
                            };
                            Err(RouteError::new(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "advanced_not_applied",
                                line,
                            ))
                        }
                    }
                }
            },
        )
        .await
        .map_err(|error| error.named(CONFIG_UNREADABLE))?;
    Ok(Json(view(&shared, &config, &headers).await?))
}

/// The body `PUT /api/v1/settings/updates` takes: the switch, and nothing else. A body that leaves
/// it out or carries one this route does not know is a badly shaped request, not a section with a
/// value guessed for it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UpdatesBody {
    /// Whether this server asks GitHub once a day for a newer version.
    check: bool,
}

/// `PUT /api/v1/settings/updates`: the update check's switch, saved to `config.yaml` and handed to
/// this server's own checker, answering the view the save left behind.
///
/// The switch going on starts a check at once, but the answer does not wait for it: the checker
/// runs the check on its own task, and `available` arrives with a later read. The switch going off
/// stops the schedule and forgets a known update at once, inside the same write, so the answer
/// itself carries no update.
pub(super) async fn put_updates(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    given: Result<Json<UpdatesBody>, JsonRejection>,
) -> Result<Json<SettingsView>, RouteError> {
    let Json(body) = given?;
    let check = body.check;
    let applying = Arc::clone(&shared);
    let config = shared
        .write_config(
            move |config| {
                config.check_updates = Some(check);
                Ok(())
            },
            move |config| {
                // The checker follows the file: on, one check at once and then every day; off, no
                // more checks and a known update forgotten. The check itself runs on the
                // checker's own task, so this does not wait for it.
                applying.set_updates(config.check_updates == Some(true));
            },
        )
        .await
        .map_err(|error| error.named(CONFIG_UNREADABLE))?;
    Ok(Json(view(&shared, &config, &headers).await?))
}

/// `GET /api/v1/settings/interfaces`: the network interfaces the engine's machine has now, each with its
/// addresses (`[{"name": "...", "addresses": ["..."]}]`), names display-safe: what a surface offers
/// beside `Any` for the Privacy section's interface.
pub(super) async fn get_interfaces(State(shared): State<Arc<Shared>>) -> Json<Vec<Interface>> {
    Json(fbtt_core::interfaces::display_safe(
        list_now(shared.interfaces()).await,
    ))
}

/// The body `PUT /api/v1/settings/privacy` takes: the whole section, every key required and no other key
/// accepted. A partial body or a misspelt key is refused (`400 invalid_request`, as any body of the wrong
/// shape) instead of turning the switches it left out back to their defaults. `interface` and
/// `blocklist` are required keys whose value may be `null`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PrivacyBody {
    dht: bool,
    pex: bool,
    lsd: bool,
    #[serde(deserialize_with = "required")]
    interface: Option<String>,
    #[serde(deserialize_with = "required")]
    blocklist: Option<String>,
}

/// An `Option` that must be present in the body, `null` or not: serde lets a missing `Option` key read as
/// `None` unless the field is deserialised through a function of its own.
fn required<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)
}

impl From<PrivacyBody> for PrivacyConfig {
    fn from(body: PrivacyBody) -> PrivacyConfig {
        PrivacyConfig {
            dht: body.dht,
            pex: body.pex,
            lsd: body.lsd,
            interface: body.interface,
            blocklist: body.blocklist,
        }
    }
}

/// `PUT /api/v1/settings/privacy`: the DHT, PEX and local peer discovery switches, the network interface
/// and the blocklist's source, saved to `config.yaml` and applied to the running engine without a
/// restart, answered as the view the save left behind.
///
/// Checked first: an interface this machine does not have is `400 invalid_setting`
/// (`No such network interface on this machine.`), and nothing is written. Then, under the config lock:
/// the file; the network (the two discovery switches, the interface binding from the list the machine
/// has now and the listen addresses it implies, with the proxy rule and `--offline` applied after them,
/// so they win); PEX; and only then the base and the binding this run derives later changes over.
/// Limits and encryption are not touched.
///
/// The network step is the one that can fail. A refusal that left the engine as it was puts the file
/// back and answers `500 privacy_not_applied` with the engine's reason. A change that binds to an
/// interface fails closed instead: the engine keeps the value it was asked for and sends nothing until
/// it can build its network on it. The file then keeps the new section too, since that is what the
/// engine holds, and the answer is `500 interface_not_applied` saying no traffic goes out until then.
/// Which of the two happened is read back from the engine.
pub(super) async fn put_privacy(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    given: Result<Json<PrivacyBody>, JsonRejection>,
) -> Result<Json<SettingsView>, RouteError> {
    let Json(body) = given?;
    let change = PrivacyConfig::from(body);
    let list = list_now(shared.interfaces()).await;
    if let Err(problem) = validate_privacy(&change, &list, shared.binding().name.as_deref()) {
        return Err(problem_error(problem));
    }
    blocklist_is_inside(&shared, change.blocklist.as_deref()).await?;
    let previous: Arc<Mutex<Option<PrivacyConfig>>> = Arc::default();
    let previous_for_change = Arc::clone(&previous);
    let applying = Arc::clone(&shared);
    let saved = change.clone();
    let config = shared
        .write_config_running(
            move |mut config| async move {
                *locked(&previous_for_change) = Some(config.privacy.clone());
                config.privacy = saved;
                Ok(config)
            },
            move |config: &Config| {
                // The proxy the engine holds, password included: the file's copy has none on the
                // desktop app's engine, and the engine would be handed a login without its password.
                let proxy = applying.engine_proxy();
                // The switch as the file now holds it: the checker's next check goes out on the
                // binding this save leaves the engine with, whichever way the save ends.
                let on = config.check_updates == Some(true);
                async move {
                    // A source that changed is loaded once the save stands: asked for here, under the
                    // lock, and loaded on the loader's own task, so the answer does not wait for it.
                    let reload = locked(&previous)
                        .as_ref()
                        .is_none_or(|before| before.blocklist != change.blocklist);
                    let session = applying.session().clone();
                    // The list again, now that the lock is held: what the engine is bound to is the
                    // interface as it is at this moment.
                    let list = list_now(applying.interfaces()).await;
                    let binding = Binding::resolve(change.interface.as_deref(), &list);
                    let old_base = applying.base_settings();
                    let next = privacy_base(&old_base, &change);
                    let offline = applying.offline();
                    let asked = engine_network(&next, &binding, proxy.as_ref(), offline);
                    let before = session.connection_settings();
                    let previous_network = session.network_settings();
                    let with_pex = |mut connection: fbt::ConnectionSettings| {
                        connection.pex_enabled = change.pex;
                        connection
                    };
                    let mut error_line = None;
                    if let Err(error) = session.set_network_settings(asked.clone()).await {
                        let reason = clean(&error.to_string());
                        tracing::warn!(error = %reason, "the privacy settings could not be applied to the engine");
                        if after_failure(
                            FailedStep::Network,
                            &asked,
                            &session.network_settings(),
                            &previous_network,
                        ) == FailedSave::Stands
                        {
                            // Failed closed: the engine holds the binding it was asked for and sends
                            // nothing until it can build its network on it. That is the setting in
                            // force, so the file keeps it.
                            applying.set_base_settings(next);
                            applying.set_binding(binding);
                            if let Err(e) = session
                                .set_connection_settings(with_pex(session.connection_settings()))
                                .await
                            {
                                tracing::warn!(error = %e, "the PEX switch could not be applied");
                            }
                            if reload {
                                applying.request_blocklist(change.blocklist.clone());
                            }
                            // Failed closed: the engine holds the new binding, so the checker's
                            // next check goes out the same way.
                            applying.set_updates(on);
                            return Err(RouteError::new(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "interface_not_applied",
                                saved_not_applied(&reason),
                            ));
                        }
                        error_line = Some(reason);
                    } else if let Err(error) = session
                        .set_connection_settings(with_pex(session.connection_settings()))
                        .await
                    {
                        let reason = clean(&error.to_string());
                        tracing::warn!(error = %reason, "the PEX switch could not be applied");
                        if after_failure(
                            FailedStep::AfterNetwork,
                            &asked,
                            &session.network_settings(),
                            &previous_network,
                        ) == FailedSave::Stands
                        {
                            // Putting the network back would unbind the engine: the save stands, bound,
                            // and the answer says what the engine did not take.
                            applying.set_base_settings(next);
                            applying.set_binding(binding);
                            if reload {
                                applying.request_blocklist(change.blocklist.clone());
                            }
                            // The engine is on the new binding: the checker's next check goes out
                            // the same way.
                            applying.set_updates(on);
                            return Err(RouteError::new(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "privacy_not_applied",
                                saved_partly(&reason),
                            ));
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
                        if let Some(name) = binding.name.as_deref()
                            && !binding.up()
                        {
                            tracing::warn!("{}", waiting_for(name));
                        }
                        applying.set_base_settings(next);
                        applying.set_binding(binding);
                        if reload {
                            applying.request_blocklist(change.blocklist.clone());
                        }
                        // The engine is on the new network: the checker's next check goes out the
                        // same way.
                        applying.set_updates(on);
                        return Ok(());
                    };
                    // The engine kept what it had: so do the file and this run's view.
                    let privacy = locked(&previous)
                        .clone()
                        .expect("the change step ran");
                    let rollback = applying
                        .rewrite_from_apply(move |config| config.privacy = privacy)
                        .await;
                    let line = match rollback {
                        Ok(()) => error_line,
                        Err(reason) => {
                            format!("{error_line} The file could not be put back: {reason}")
                        }
                    };
                    Err(RouteError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "privacy_not_applied",
                        line,
                    ))
                }
            },
        )
        .await
        .map_err(|error| error.named(CONFIG_UNREADABLE))?;
    Ok(Json(view(&shared, &config, &headers).await?))
}

/// Puts the alternative pair in force, everywhere at once: the switch into `config.yaml` and the engine
/// under the pair the switch names ([`Config::engine_limits`], the same derivation the run started under),
/// inside the same write and the same lock every other change to this file goes through.
///
/// The one path for both hands on the switch - a request and an edge from this server's own scheduler
/// ([`crate::Server`]) - which is what keeps the file, the switch and the engine together: an edge is not
/// applied by the loop that computed it, it is applied here, by the same code a browser drives. Already
/// there is no change to make or apply, and a scheduler that repeats an answer the file has costs a read of
/// the file and nothing else.
pub(crate) async fn set_alt_speed_active(
    shared: &Arc<Shared>,
    active: bool,
) -> Result<Config, RouteError> {
    if shared.current_config().alt_speed.active == active {
        return Ok(shared.current_config());
    }
    let session = shared.session().clone();
    shared
        .write_config(
            move |config| {
                config.alt_speed.active = active;
                Ok(())
            },
            move |config| session.set_rate_limit(config.engine_limits()),
        )
        .await
}

/// The proxy section of the view: whether a password is stored, never the password, and where it is kept.
/// A server keeps it in `config.yaml`; the desktop app's engine in the keychain when the system has one.
async fn proxy_view(shared: &Shared, config: &Config) -> Result<ProxyView, RouteError> {
    let mut view = ProxyView::of(config.proxy.as_ref(), shared.proxy_password_storage());
    if view.kind != ProxyType::None
        && !view.password_saved
        && let Some(store) = shared.proxy_keychain()
    {
        // Never waits past the deadline, and never queues behind a call that is still running: while the
        // keychain is busy, or when it does not answer, the view says what the last answer said.
        view.password_saved = if store.busy() {
            store.last_known_saved()
        } else {
            match store.get().await {
                Ok(password) => password.is_some(),
                Err(_) => store.last_known_saved(),
            }
        };
    }
    Ok(view)
}

/// A keychain that could not be asked, or did not answer in time: `500` with the line to show.
fn keychain_error(problem: &str) -> RouteError {
    RouteError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "keychain_unavailable",
        clean(problem),
    )
}

/// Puts the engine under `limits`, the step that follows a successful write of the normal pair.
///
/// `alternative_is_on` is the switch's answer at the moment the write landed. The rates go in only with it
/// off: while the alternative pair is in force the engine is under the other pair and stays there - the
/// switch is the only thing that decides which pair runs, and a save of the normal one is the file's
/// business until the switch lets go ([`fbtt_core::Config::engine_limits`]). The queue counts belong to
/// neither pair, so they always go in. The engine validates them and answers about them, and nothing in a
/// request can wait on that answer, so a refusal is written where whoever runs this server reads such
/// things. `fbt::SessionError` is non-exhaustive, so it is reported rather than matched.
fn apply_speed(session: &Session, limits: LiveLimits, alternative_is_on: bool) {
    if !alternative_is_on {
        session.set_rate_limit(RateLimit::new(
            limits.download_kib.saturating_mul(KIB),
            limits.upload_kib.saturating_mul(KIB),
        ));
    }
    let mut queue = session.queue_settings();
    queue.active_downloads = limits.active_downloads;
    queue.active_seeds = limits.active_seeds;
    queue.active_limit = limits.active_total;
    if let Err(problem) = session.set_queue_settings(queue) {
        tracing::warn!(problem = %problem, "the queue settings could not be applied");
    }
}

/// The folders a submitted section names, so the canonical check can see each one.
fn submitted_folders(change: &DownloadsChange) -> impl Iterator<Item = &Path> {
    [
        Some(change.default_dir.as_path()),
        change.unfinished_dir.as_deref(),
        change.watch_dir.as_deref(),
    ]
    .into_iter()
    .flatten()
}

/// The config's own roots, pinned into the file before a change moves the download folder when doing so
/// is safe. On a desktop engine, home, an ancestor of home, and file system roots are never pinned;
/// leaving the list empty confines the next start to the new default folder. The CLI is unchanged.
///
/// An empty `server.allowed_roots` in the file means "the download folder", which [`Config::resolve`] fills
/// in at startup with the config's roots. Writing a new download folder without first naming the roots
/// would leave the next run with "the *new* download folder" as its allowed folders, so a change that moves
/// it pins the config's own roots into the file first. This is done only when the file already has a
/// `server` section: adding one where there was none would choose the defaults for an address this server
/// is not serving on, and a file that named its roots already keeps them. `home` is supplied by the caller
/// so tests can use scratch paths instead of the real home directory.
fn pin_roots_before_moving(
    config: &mut Config,
    change: &DownloadsChange,
    roots: &[PathBuf],
    desktop_engine: bool,
    home: Option<&Path>,
) {
    if config.download_dir == change.default_dir {
        return;
    }
    let Some(server) = config.server.as_mut() else {
        return;
    };
    if !server.allowed_roots.is_empty() {
        return;
    }
    if desktop_engine
        && roots
            .iter()
            .any(|root| root.parent().is_none() || home.is_some_and(|home| home.starts_with(root)))
    {
        return;
    }
    server.allowed_roots = roots.to_vec();
}

/// A refused downloads section in this API's error shape: `403 outside_roots` for a folder the server does
/// not serve, `400 invalid_setting` for anything else, each with the plan's own line for the problem.
fn problem_error(problem: SettingsProblem) -> RouteError {
    match problem {
        SettingsProblem::OutsideRoots | SettingsProblem::BlocklistOutsideRoots => {
            RouteError::new(StatusCode::FORBIDDEN, "outside_roots", problem.message())
        }
        _ => RouteError::new(
            StatusCode::BAD_REQUEST,
            "invalid_setting",
            problem.message(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Rollback, engine_refused, keychain_refused, pin_roots_before_moving, safe_health,
        safe_health_with_keychain,
    };
    use crate::{KeychainWorker, ProxyPasswordStore};
    use fbtt_core::ProxyType;
    use fbtt_core::proxy::ProxyHealth;
    use fbtt_core::scratch::ScratchDir;
    use fbtt_core::{Config, DownloadsChange, ProxySetting, ServerConfig};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::{Duration, Instant};

    const KEYCHAIN_PASSWORD: &str = "keychain-pass-hunter2";

    /// A desktop pin never makes the person's home folder a permanent serving root. The home path is
    /// a scratch argument, not the host's real home.
    #[test]
    fn desktop_pinning_leaves_home_roots_empty() {
        let dir = ScratchDir::new("settings-desktop-pin-home");
        let home = dir.path().join("home");
        let mut config = Config {
            download_dir: dir.path().join("downloads"),
            server: Some(ServerConfig::default()),
            ..Config::default()
        };
        let change = DownloadsChange {
            default_dir: dir.path().join("new-default"),
            unfinished_dir: None,
            start_paused: false,
            watch_dir: None,
            on_complete: None,
        };
        pin_roots_before_moving(
            &mut config,
            &change,
            std::slice::from_ref(&home),
            true,
            Some(&home),
        );
        assert!(
            config
                .server
                .expect("a server section")
                .allowed_roots
                .is_empty()
        );

        let mut ancestor_config = Config {
            download_dir: dir.path().join("downloads"),
            server: Some(ServerConfig::default()),
            ..Config::default()
        };
        pin_roots_before_moving(
            &mut ancestor_config,
            &change,
            &[dir.path().to_path_buf()],
            true,
            Some(&home),
        );
        assert!(
            ancestor_config
                .server
                .expect("a server section")
                .allowed_roots
                .is_empty(),
            "an ancestor of home is not pinned either"
        );
    }

    /// A desktop pin never makes `/` permanent. The home argument is scratch too; no real home is
    /// read or written by this test.
    #[cfg(unix)]
    #[test]
    fn desktop_pinning_leaves_filesystem_roots_empty() {
        let dir = ScratchDir::new("settings-desktop-pin-root");
        let home = dir.path().join("home");
        let mut config = Config {
            download_dir: dir.path().join("downloads"),
            server: Some(ServerConfig::default()),
            ..Config::default()
        };
        let change = DownloadsChange {
            default_dir: dir.path().join("new-default"),
            unfinished_dir: None,
            start_paused: false,
            watch_dir: None,
            on_complete: None,
        };
        pin_roots_before_moving(
            &mut config,
            &change,
            &[PathBuf::from("/")],
            true,
            Some(&home),
        );
        assert!(
            config
                .server
                .expect("a server section")
                .allowed_roots
                .is_empty()
        );
    }

    /// A keychain holding [`KEYCHAIN_PASSWORD`] that, when `hold` is set, keeps every `get` waiting until
    /// the test lets it go (or ten seconds pass).
    struct HeldKeychain {
        hold: Option<Mutex<mpsc::Receiver<()>>>,
    }

    impl ProxyPasswordStore for HeldKeychain {
        fn get(&self) -> Option<String> {
            if let Some(hold) = &self.hold {
                let hold = hold.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let _ = hold.recv_timeout(Duration::from_secs(10));
            }
            Some(KEYCHAIN_PASSWORD.to_string())
        }
        fn set(&self, _password: &str) -> Result<(), String> {
            Ok(())
        }
        fn clear(&self) -> Result<(), String> {
            Ok(())
        }
        fn available(&self) -> bool {
            true
        }
    }

    /// The proxy as This computer's `config.yaml` holds it: a login whose password is in the keychain.
    fn keychained_proxy() -> ProxySetting {
        ProxySetting {
            kind: ProxyType::Socks5,
            host: "proxy.internal".to_string(),
            port: 1080,
            username: Some("bob".to_string()),
            password: None,
        }
    }

    fn unreachable_with_the_password() -> ProxyHealth {
        ProxyHealth::Unreachable {
            reason: format!("refused bob/{KEYCHAIN_PASSWORD}"),
        }
    }

    /// On This computer the reason is redacted with the keychain's password, which the config never holds.
    #[tokio::test]
    async fn the_keychain_password_is_taken_out_of_a_reason() {
        let worker = KeychainWorker::new(Arc::new(HeldKeychain { hold: None }));
        let proxy = keychained_proxy();
        let health =
            safe_health_with_keychain(unreachable_with_the_password(), Some(&proxy), Some(&worker))
                .await;
        let line = health.headline().expect("a line");
        assert!(!line.contains(KEYCHAIN_PASSWORD), "{line}");
        assert!(line.starts_with("Can't reach the proxy: "), "{line}");
    }

    /// A keychain that does not answer in time leaves no way to know what to take out: the headline alone.
    #[tokio::test]
    async fn a_keychain_that_does_not_answer_leaves_the_headline_only() {
        let (_release, hold) = mpsc::channel();
        let worker = KeychainWorker::new(Arc::new(HeldKeychain {
            hold: Some(Mutex::new(hold)),
        }));
        let proxy = keychained_proxy();
        let health =
            safe_health_with_keychain(unreachable_with_the_password(), Some(&proxy), Some(&worker))
                .await;
        assert_eq!(health.headline().as_deref(), Some("Can't reach the proxy"));
    }

    /// A keychain busy with an earlier call is not queued behind: the headline alone, at once.
    #[tokio::test]
    async fn a_busy_keychain_leaves_the_headline_only_at_once() {
        let (release, hold) = mpsc::channel();
        let worker = KeychainWorker::new(Arc::new(HeldKeychain {
            hold: Some(Mutex::new(hold)),
        }));
        let earlier = Arc::clone(&worker);
        let waiting = std::thread::spawn(move || earlier.get_blocking());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !worker.busy() {
            assert!(Instant::now() < deadline, "the earlier call never started");
            std::thread::sleep(Duration::from_millis(10));
        }
        let proxy = keychained_proxy();
        let started = Instant::now();
        let health =
            safe_health_with_keychain(unreachable_with_the_password(), Some(&proxy), Some(&worker))
                .await;
        assert!(started.elapsed() < Duration::from_secs(1), "it waited");
        assert_eq!(health.headline().as_deref(), Some("Can't reach the proxy"));
        let _ = release.send(());
        let _ = release.send(());
        let _ = waiting.join();
    }

    /// The reason leaves the server display-safe: an escape sequence is gone, and so are the proxy's
    /// address and its login, which are never part of what a screen is shown.
    #[test]
    fn reason_is_display_safe() {
        let proxy = ProxySetting {
            kind: ProxyType::Socks5,
            host: "proxy.internal".to_string(),
            port: 1080,
            username: Some("bob".to_string()),
            password: Some("proxy-pass-hunter2".to_string()),
        };
        let health = safe_health(
            ProxyHealth::Unreachable {
                reason: "\u{1b}[31mdown\u{1b}[0m at proxy.internal:1080 as bob/proxy-pass-hunter2"
                    .to_string(),
            },
            Some(&proxy),
        );
        let line = health.headline().expect("a line");
        assert!(!line.contains('\u{1b}'), "{line:?}");
        for leaked in ["proxy.internal", "proxy-pass-hunter2", "bob", "1080"] {
            assert!(!line.contains(leaked), "{leaked} leaked: {line:?}");
        }
        assert!(line.starts_with("Can't reach the proxy: "), "{line}");
    }

    /// A keychain refusal says what failed and what could not be put back, never that the engine was
    /// asked.
    #[test]
    fn keychain_refused_says_what_failed() {
        assert_eq!(
            keychain_refused("locked", &Rollback::default()),
            "The keychain did not save the proxy password, so the previous setting is kept: locked"
        );
        let file = keychain_refused(
            "locked",
            &Rollback {
                file: Some("disk full".to_string()),
                keychain_left_empty: true,
                ..Rollback::default()
            },
        );
        assert_eq!(
            file,
            "The keychain did not save the proxy password, and config.yaml could not be put back and \
             names the new proxy: disk full. The engine is still on the previous setting. The previous \
             password was not put back in the keychain, so type it again in the Proxy section. The \
             keychain's reason: locked"
        );
        let keychain = keychain_refused(
            "locked",
            &Rollback {
                keychain: Some("still locked".to_string()),
                ..Rollback::default()
            },
        );
        assert!(keychain.contains("could not get the previous password back: still locked"));
        assert!(!keychain.contains("could not be put back"), "{keychain}");
        for message in [file, keychain] {
            assert!(!message.contains("engine could not switch"), "{message}");
        }
    }

    /// An engine refusal says what was put back and what was not.
    #[test]
    fn engine_refused_says_what_failed() {
        assert_eq!(
            engine_refused("port taken", &Rollback::default()),
            "The engine could not switch to this proxy, so the previous setting is kept: port taken"
        );
        let file = engine_refused(
            "port taken",
            &Rollback {
                file: Some("disk full".to_string()),
                keychain_left_empty: true,
                ..Rollback::default()
            },
        );
        assert!(
            file.contains("could not be put back and names the new one: disk full"),
            "{file}"
        );
        assert!(
            file.ends_with(
                "The previous password was not put back in the keychain, so type it again in the Proxy \
                 section."
            ),
            "{file}"
        );
        let kept = engine_refused(
            "port taken",
            &Rollback {
                file: Some("disk full".to_string()),
                ..Rollback::default()
            },
        );
        assert!(!kept.contains("keychain"), "{kept}");
        let keychain = engine_refused(
            "port taken",
            &Rollback {
                keychain: Some("locked".to_string()),
                ..Rollback::default()
            },
        );
        assert!(
            keychain.contains(
                "config.yaml names it again, but the keychain could not get the previous password back: \
                 locked"
            ),
            "{keychain}"
        );
    }

    /// What the remote backend sends for a privacy save (a `PrivacyConfig` serialised as it is) has
    /// every key the body requires, `null` ones included, and reads back as the same section.
    #[test]
    fn the_remote_backends_privacy_body_is_accepted() {
        for section in [
            fbtt_core::PrivacyConfig::default(),
            fbtt_core::PrivacyConfig {
                dht: false,
                pex: false,
                lsd: true,
                interface: Some("wg0".to_string()),
                blocklist: Some("https://example.invalid/list".to_string()),
            },
        ] {
            let sent = serde_json::to_value(&section).expect("serialises");
            let body: super::PrivacyBody =
                serde_json::from_value(sent).expect("every key is there");
            assert_eq!(fbtt_core::PrivacyConfig::from(body), section);
        }
    }
}
