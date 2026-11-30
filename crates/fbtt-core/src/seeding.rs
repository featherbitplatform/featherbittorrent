//! The seeding limits' action: the task that reads `Event::SeedLimitReached` and acts on the
//! action the config in force names.
//!
//! The engine pauses a torrent that reaches a limit and emits `SeedLimitReached` for it. What
//! the app does with that event is the action in the config: `Pause` says so and calls nothing
//! (the torrent is already paused and not auto-managed), and `Remove` removes the torrent keeping
//! its files, then says so. The action is read from the watch channel at the moment the event is
//! handled, never copied at spawn, so a save made while a torrent seeds moves the action the next
//! event is answered with.
//!
//! The task is spawned beside the downloads automation, which is how both backends work: it
//! subscribes to the engine's own status events, and notices go out on the same queue the engine
//! and the automation report on.

use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::client::Notice;
use crate::config::{SeedAction, SeedingConfig};

/// The line a pause posts: the plan's own words, with the name the engine reported.
pub(crate) fn pause_message(name: &str) -> String {
    format!("Paused {}: it reached the seeding limit.", clean(name))
}

/// The line a remove posts: the plan's own words, with the name the engine reported.
pub(crate) fn remove_message(name: &str) -> String {
    format!(
        "Removed {}: it reached the seeding limit. Its files were kept.",
        clean(name)
    )
}

/// Text from a torrent, cut and cleaned the way every remote string is before it is drawn.
fn clean(text: &str) -> String {
    fbt::display_safe(text, fbt::MAX_DISPLAY_CHARS)
}

/// Removes a torrent the engine paused at its seeding limit, keeping its files. Posts the
/// notice on success, the error on failure; a torrent that is not paused is left alone.
async fn remove(session: &fbt::Session, torrent: &fbt::InfoHashes, notices: &mpsc::Sender<Notice>) {
    let Some(handle) = session.torrent(torrent) else {
        // The user removed the torrent: nothing to do.
        return;
    };
    let status = handle.status();
    if status.state != fbt::TorrentState::Paused {
        return;
    }
    let name = status.name;
    match handle.remove(fbt::RemoveMode::KeepData).await {
        Ok(()) => {
            let _ = notices.try_send(Notice::Info(remove_message(&name)));
        }
        Err(error) => {
            let _ = notices.try_send(Notice::Error(clean(&error.to_string())));
        }
    }
}

/// Starts the seeding task: subscribes to the engine's status events and answers
/// `Event::SeedLimitReached` with the action the config in force names.
///
/// `config` is the channel the backend writes the section to after every successful save, so the
/// task reads the action at the moment the event is handled and never a copy taken here.
/// `notices` is the queue the backend's other tasks post through; a send that does not fit is
/// dropped, never awaited. The returned handle is aborted when the run stops.
pub fn spawn(
    session: fbt::Session,
    config: watch::Receiver<SeedingConfig>,
    notices: mpsc::Sender<Notice>,
) -> JoinHandle<()> {
    // Subscribed synchronously, before the task is spawned, so an event emitted between the
    // spawn and the first poll is not lost.
    let mut stream = session.subscribe(fbt::EventMask::STATUS);
    tokio::spawn(async move {
        // Torrents that reached the limit but whose pause the engine has not published yet.
        let mut pending: Vec<fbt::InfoHashes> = Vec::new();
        while let Some(event) = stream.recv().await {
            match event {
                fbt::Event::SeedLimitReached { torrent } => {
                    let Some(handle) = session.torrent(&torrent) else {
                        // A torrent the user removed before the event arrived: nothing to say,
                        // nothing to call, no error.
                        continue;
                    };
                    let name = handle.status().name;
                    // The action in force at this moment, never a copy taken at spawn.
                    let action = config.borrow().action;
                    match action {
                        SeedAction::Pause => {
                            // The engine already paused the torrent and closed its peers:
                            // the task only says so.
                            let _ = notices.try_send(Notice::Info(pause_message(&name)));
                        }
                        SeedAction::Remove => {
                            // The engine sends the limit event before it publishes the paused
                            // status, so the removal waits for the state change that follows; a
                            // torrent the user resumed in between is left alone.
                            if !pending.contains(&torrent) {
                                pending.push(torrent);
                            }
                        }
                    }
                }
                fbt::Event::StateChanged { torrent, state } => {
                    let Some(index) = pending.iter().position(|t| *t == torrent) else {
                        // Not one of ours: never touched by this arm.
                        continue;
                    };
                    pending.remove(index);
                    // Only the pause the engine published for the limit: a state change to
                    // anything else (the user resumed the torrent) leaves it alone.
                    if state != fbt::TorrentState::Paused {
                        continue;
                    }
                    remove(&session, &torrent, &notices).await;
                }
                fbt::Event::TorrentRemoved { torrent } => {
                    if let Some(index) = pending.iter().position(|t| *t == torrent) {
                        pending.remove(index);
                    }
                }
                fbt::Event::Lagged { missed } => {
                    tracing::warn!(
                        missed,
                        "the seeding task fell behind the session's events: a torrent that reached the seeding limit may have been paused without its action"
                    );
                    for torrent in pending.drain(..) {
                        remove(&session, &torrent, &notices).await;
                    }
                }
                _ => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The name a hostile file can put in front of a person: control characters, an escape
    /// sequence, a bidi mark and a newline. Nothing of the shape reaches the screen.
    #[test]
    fn a_hostile_torrent_name_is_display_safe_in_the_message() {
        let hostile = "a\u{202E}b\nc\u{1B}[31m\u{7F}d\u{0007}e";
        for message in [pause_message(hostile), remove_message(hostile)] {
            let name = message
                .split_once(": it reached")
                .map(|(name, _)| name)
                .expect("the message has the plan's shape");
            let name = name
                .strip_prefix("Paused ")
                .or_else(|| name.strip_prefix("Removed "))
                .expect("the message carries the plan's prefix");
            assert!(
                name.chars().all(|c| !c.is_control()),
                "the name is display-safe: {message:?}"
            );
            assert!(
                !name.contains("\u{202E}"),
                "the bidi mark is gone: {message:?}"
            );
            assert!(!name.contains("\n"), "the newline is gone: {message:?}");
            assert!(!name.contains('\u{1B}'), "the escape is gone: {message:?}");
        }

        // A very long name is cut to the cap the screen draws with.
        let long = "x".repeat(1000);
        for message in [pause_message(&long), remove_message(&long)] {
            let name = message
                .split_once(": it reached")
                .map(|(name, _)| name)
                .expect("the message has the plan's shape");
            let name = name
                .strip_prefix("Paused ")
                .or_else(|| name.strip_prefix("Removed "))
                .expect("the message carries the plan's prefix");
            assert!(
                name.chars().count() <= fbt::MAX_DISPLAY_CHARS,
                "the name is capped at the screen's limit: {} chars in {message:?}",
                name.chars().count()
            );
        }
    }
}
