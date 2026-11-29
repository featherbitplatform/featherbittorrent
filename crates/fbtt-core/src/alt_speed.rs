//! The alternative speed limits' window: the arithmetic and the scheduler that acts on it.
//!
//! [`in_window`] answers one question about one moment, with no clock of its own and no state:
//! are the alternative limits in force at this weekday and this reading of the machine's clock?
//! The rules it implements are the plan's, and they are the whole of the schedule's meaning: a
//! window that ends before it starts belongs to the day it starts on, and equal times are the
//! whole day.
//!
//! [`spawn`] is the loop that acts on the answer. At start, and once every tick after that, it
//! asks [`in_window`] about the moment `clock()` names, and when the answer differs from the one
//! it gave last time - an edge - it calls its `on_edge` callback, which is the owner's way to
//! write `config.yaml` and re-derive the engine's limits through the same door a save goes
//! through. It never decides on its own that a minute looks like a switch flip: between two edges
//! it is silent, which is what lets a manual switch stand between them. The clock and the tick
//! are parameters, so a test drives a whole week in a few milliseconds and never sleeps a real
//! minute or reads a real wall; production passes [`clock_now`] and one minute.

use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;

use crate::config::{ClockTime, Day, Schedule};

/// How far apart the scheduler's two looks at the clock are, in a run: one minute.
///
/// A person sets a window to the minute, so a minute is the finest spacing that can matter, and
/// the loop's first look is at start rather than a minute in (see [`spawn`]). Production passes
/// this; a test passes something short so an edge lands on the next call rather than on the next
/// real minute.
pub const SCHEDULER_TICK: Duration = Duration::from_secs(60);

/// Whether the alternative limits are in force at `weekday` and `time`.
///
/// * `from < to`: the span from `from` (included) to `to` (excluded), on a listed day.
/// * `from > to`: the window belongs to the day it starts on. It covers `from` to the end of a
///   listed day, and midnight to `to` on the day after - whether or not that day is itself
///   listed, because it is the first window's tail, not a window of its own.
/// * `from == to`: the whole of a listed day.
///
/// The `enabled` flag is not this function's question: it decides whether anything asks the
/// question at all (see [`spawn`]), and a caller that flips the switch by hand asks regardless.
#[must_use]
pub fn in_window(schedule: &Schedule, weekday: Day, time: ClockTime) -> bool {
    if schedule.from == schedule.to {
        return schedule.days.contains(&weekday);
    }
    if schedule.from < schedule.to {
        // One day's span, both readings on the same day.
        return schedule.days.contains(&weekday) && schedule.from <= time && time < schedule.to;
    }
    // A window that ends before it starts: evening on the day it names, and morning on the one
    // that follows it. The morning half deliberately does not ask whether the next day is itself
    // listed - a Friday window running to Saturday's 06:00 owns Saturday's small hours even when
    // Saturday names no window.
    if schedule.days.contains(&weekday) && time >= schedule.from {
        return true;
    }
    time < schedule.to && schedule.days.contains(&previous_day(weekday))
}

/// The day before `day`, wrapping at the week's ends: a Saturday window's evening tail belongs to
/// Friday, and Monday's small hours belong to Sunday.
fn previous_day(day: Day) -> Day {
    match day {
        Day::Mon => Day::Sun,
        Day::Tue => Day::Mon,
        Day::Wed => Day::Tue,
        Day::Thu => Day::Wed,
        Day::Fri => Day::Thu,
        Day::Sat => Day::Fri,
        Day::Sun => Day::Sat,
    }
}

/// The machine's own weekday and minute of the hour, read fresh: what a schedule's hours mean.
///
/// The machine's own timezone, the way its person reads it: what 22:00 means on the box that
/// starts the loop, and what it means after that box has been carried somewhere else - a moved
/// laptop keeps the wall-clock window and moves with the wall, because the schedule is about when
/// the person is at the machine.
///
/// The production clock for [`spawn`]. jiff reads the system timezone the way the OS sees it; a
/// test injects its own `Fn` instead and never calls this.
pub fn clock_now() -> (Day, ClockTime) {
    let now = jiff::ZonedDateTime::now();
    // jiff's `Weekday` is the ISO one, Monday first, and its `hour` and `minute` are the civil
    // reading at that place: the numbers a person sees on the machine's own clock.
    let day = match now.weekday() {
        jiff::civil::Weekday::Monday => Day::Mon,
        jiff::civil::Weekday::Tuesday => Day::Tue,
        jiff::civil::Weekday::Wednesday => Day::Wed,
        jiff::civil::Weekday::Thursday => Day::Thu,
        jiff::civil::Weekday::Friday => Day::Fri,
        jiff::civil::Weekday::Saturday => Day::Sat,
        jiff::civil::Weekday::Sunday => Day::Sun,
    };
    let time = now.datetime().time();
    // In range by construction: jiff's hour is 0 to 23 and its minute 0 to 59, the exact ranges
    // `ClockTime`'s fields hold.
    (
        day,
        ClockTime {
            hour: time.hour() as u8,
            minute: time.minute() as u8,
        },
    )
}

/// The moment an edge changed things is about: which way the window moved.
pub type Edge = bool;

/// Starts the scheduler and hands back its handle.
///
/// The loop reads `clock` at start and then every `tick`, and whenever [`in_window`] for the
/// fresh reading differs from what it computed last, calls `on_edge` with the new answer - once
/// per edge. Its memory is only its own last answer, seeded with `active`, the file's switch
/// when the loop starts; a manual switch changes the file without telling the loop, the loop's
/// next answer then matches its last, and it says nothing - which is the rule that a manual
/// switch stands between two edges. With the schedule on, the first tick is now (tokio's
/// `interval` fires immediately), so a restart inside an open window makes the window's answer
/// differ from a file that says off, and the window wins from the first tick; if the file agreed
/// with the window, nothing is sent, because nothing changed.
///
/// `updates` is where a schedule edit arrives: the owner sends the schedule it just wrote together
/// with the switch as the file has it, the loop keeps the schedule for the next tick, and a tick
/// then judges the moment against the new window - which, if the edit moved an edge across now,
/// is itself an edge. An update that *enables* a schedule is a start for that window: while a
/// schedule is disabled the loop computes nothing, its memory has gone stale with respect to the
/// window the file is about to get, and a manual switch made in that time stands only until some
/// window starts mattering. So an update that moves `enabled` from false to true re-seeds the
/// loop's memory with the switch the update carries, exactly as a start does, and the very next
/// reading may correct a hand that turned the pair on for a window that is closed right now. An
/// update that leaves the schedule enabled - a window moved - deliberately does not re-seed: that
/// is the case where a manual switch between two edges must keep standing. A closed `updates` is
/// the owner saying it is done: the loop returns, and the last schedule it was given is still what
/// `updates` was fed.
///
/// `on_edge` runs on the loop's task and must not await or block on anything the backend waits
/// on: both backends hand it a channel send, and the backend that receives it is the one task
/// that writes the config file, so the loop never writes anything itself.
///
/// `tick` is the distance between readings: production passes one minute, a test passes something
/// short so an edge lands on the next call rather than on the next real minute. Aborting the
/// handle is how a run stops the loop before the engine it acts on shuts down.
pub fn spawn<C, F>(
    mut schedule: Schedule,
    active: bool,
    tick: Duration,
    clock: C,
    mut updates: UnboundedReceiver<(Schedule, bool)>,
    mut on_edge: F,
) -> JoinHandle<()>
where
    C: Fn() -> (Day, ClockTime) + Send + 'static,
    F: FnMut(Edge) + Send + 'static,
{
    tokio::spawn(async move {
        // What this loop computed last, seeded from the switch so that the first reading to
        // agree with the file is not an edge. Manual switches never touch this.
        let mut last = active;
        // `interval`'s first tick fires at once, which is the "at start" of the design: no window
        // holds a restarted run for a minute before the limits say what the window says.
        let mut ticker = tokio::time::interval(tick);
        loop {
            tokio::select! {
                // The owner's schedule edit first: a tick that arrives together with one is
                // judged against the new window, not the window being replaced.
                biased;
                update = updates.recv() => {
                    let Some((update, switch)) = update else {
                        // The owner dropped its end: it is shutting down, and there is nobody
                        // left to tell.
                        return;
                    };
                    if !schedule.enabled && update.enabled {
                        // The schedule was disabled, so every answer this loop holds comes from
                        // a window the file no longer has. Re-seed from the switch the update
                        // carries - the same seed a start takes - and the next reading is free to
                        // correct a switch a hand moved while nothing was asking (see the
                        // `updates` paragraph above).
                        last = switch;
                    }
                    schedule = update;
                }
                _ = ticker.tick() => {
                    if !schedule.enabled {
                        // Off is the absence of a question, not an answer: nothing is computed,
                        // and the switch is the file's alone until the schedule is on again.
                        continue;
                    }
                    let (weekday, time) = clock();
                    let now = in_window(&schedule, weekday, time);
                    if now != last {
                        last = now;
                        on_edge(now);
                    }
                }
            }
        }
    })
}

/// An `on_edge` for [`spawn`] that reports each edge as `active` on a channel.
///
/// Both backends pass this, because an edge and a hand on the switch are the same event to a
/// backend: the same command, applied in the backend's own task, by the task that writes the
/// config file. A failed send is a backend mid-shutdown that has stopped reading; the edge is
/// lost with everything else a shutdown loses, and the loop's memory has already moved, so a
/// lost edge is not repeated on the next tick.
pub fn edge_sender(sender: UnboundedSender<Edge>) -> impl FnMut(Edge) + Send + 'static {
    move |active| {
        let _ = sender.send(active);
    }
}

#[cfg(test)]
mod tests {
    use super::in_window;
    use crate::config::{ClockTime, Day, Schedule};

    /// The `HH:MM` reading a test states a moment in.
    fn time(s: &str) -> ClockTime {
        let (h, m) = s.split_once(':').expect("a test time is HH:MM");
        ClockTime {
            hour: h.parse().expect("an hour"),
            minute: m.parse().expect("a minute"),
        }
    }

    /// A window between two readings on some days, on, which is the only shape these four tests
    /// ask about: `enabled` decides who asks, not what the answer is (see [`super::spawn`]).
    fn window(from: &str, to: &str, days: Vec<Day>) -> Schedule {
        Schedule {
            enabled: true,
            from: time(from),
            to: time(to),
            days,
        }
    }

    #[test]
    fn window_inside_one_day() {
        // The everyday shape, and the plan's default window: 08:00 to 20:00, Monday to Friday.
        let weekdays = window(
            "08:00",
            "20:00",
            vec![Day::Mon, Day::Tue, Day::Wed, Day::Thu, Day::Fri],
        );
        // The middle of the window is inside it, at either listed end of the week.
        assert!(in_window(&weekdays, Day::Mon, time("12:00")));
        assert!(
            in_window(&weekdays, Day::Fri, time("08:00")),
            "the window covers its first minute"
        );
        assert!(
            in_window(&weekdays, Day::Thu, time("19:59")),
            "the minute before the window stops is inside it"
        );
        // The minute the window stops at is outside: the normal pair takes over exactly then.
        assert!(!in_window(&weekdays, Day::Fri, time("20:00")));
        assert!(
            !in_window(&weekdays, Day::Mon, time("07:59")),
            "the minute before the window opens is outside it"
        );
    }

    #[test]
    fn window_across_midnight_belongs_to_its_start_day() {
        // The plan's worked example, with Friday the only day listed: Saturday's small hours are
        // Friday's tail, and Saturday itself names no window.
        let late_night = window("22:00", "06:00", vec![Day::Fri]);
        assert!(
            in_window(&late_night, Day::Fri, time("23:00")),
            "Friday 23:00 is inside"
        );
        assert!(
            in_window(&late_night, Day::Sat, time("05:59")),
            "Saturday 05:59 is inside: the window's last minute, on the day after the day it starts on"
        );
        assert!(
            !in_window(&late_night, Day::Sat, time("06:00")),
            "Saturday 06:00 is outside: the window stops there"
        );
        assert!(
            !in_window(&late_night, Day::Sat, time("23:00")),
            "Saturday 23:00 is outside when Saturday is not listed"
        );
        // The edges are as exact on a crossing window as on a same-day one, and the days around
        // the listed day name no window: Thursday's evening precedes Friday's window rather than
        // starting one, and Sunday's small hours follow an unlisted Saturday.
        assert!(in_window(&late_night, Day::Fri, time("22:00")));
        assert!(!in_window(&late_night, Day::Thu, time("23:00")));
        assert!(!in_window(&late_night, Day::Sun, time("03:00")));
    }

    #[test]
    fn window_with_equal_times_is_the_whole_day() {
        // Equal readings can only sensibly mean the whole day - the other reading, no minutes at
        // all, is a schedule that silently does nothing, which no person means when they save.
        let all_day = window("03:00", "03:00", vec![Day::Tue]);
        assert!(
            in_window(&all_day, Day::Tue, time("00:00")),
            "the day's first minute is inside"
        );
        assert!(
            in_window(&all_day, Day::Tue, time("03:00")),
            "the reading both ends spell is inside"
        );
        assert!(
            in_window(&all_day, Day::Tue, time("23:59")),
            "the day's last minute is inside"
        );
        // Still only Tuesday, and a crossing window's "morning after" rule does not leak here:
        // Wednesday's midnight is the tail of a Tuesday window only for a window that crossed
        // midnight, and equal times do not cross.
        assert!(!in_window(&all_day, Day::Wed, time("00:00")));
        assert!(!in_window(&all_day, Day::Mon, time("23:59")));
    }

    #[test]
    fn window_on_a_day_not_listed_is_off() {
        // Inside the hours, on a day the schedule never named: the day list decides, not the
        // window's readings - for either shape of window.
        let mondays = window("08:00", "20:00", vec![Day::Mon]);
        assert!(in_window(&mondays, Day::Mon, time("09:00")));
        assert!(
            !in_window(&mondays, Day::Sat, time("09:00")),
            "Saturday is not a listed day"
        );
        // A whole-day window and a crossing window obey the same rule: all-day on Tuesday keeps
        // off every other day, and a crossing window lists its start day, not the mornings after.
        let all_tuesday = window("03:00", "03:00", vec![Day::Tue]);
        for day in [Day::Mon, Day::Wed, Day::Thu, Day::Fri, Day::Sat, Day::Sun] {
            assert!(
                !in_window(&all_tuesday, day, time("12:00")),
                "an all-Tuesday window is off {day:?}"
            );
        }
        let late_night = window("22:00", "06:00", vec![Day::Fri]);
        // Saturday morning is covered because Friday is listed; Saturday evening is not, because
        // Friday's window says nothing about the second evening.
        assert!(in_window(&late_night, Day::Sat, time("04:00")));
        assert!(!in_window(&late_night, Day::Sat, time("23:00")));
    }

    /// What [`super::clock_now`] can only do with a real zone database behind it: resolve an IANA
    /// zone by its name.
    ///
    /// With jiff's `tz-system` alone - no bundled and no zoneinfo database - a zone looked up by
    /// name is not found and the system zone falls back to one that behaves like UTC: on Windows
    /// always, and on Unix whenever `TZ` names a zone (common in containers), a wall-clock
    /// schedule then silently runs on UTC. `tzdb-bundle-platform` (the database jiff carries,
    /// used where the system has none) and `tzdb-zoneinfo` (reading the machine's zoneinfo on
    /// Unix) are what `Cargo.toml` asks jiff for to prevent that, and this test is the assertion
    /// that they are still asked for. For this test the mutation is the feature list itself:
    /// take either name out of the manifest and the zone database cannot answer "Europe/Rome"
    /// where the machine has no copy to read.
    #[test]
    fn a_named_time_zone_resolves() {
        assert!(
            jiff::tz::TimeZone::get("Europe/Rome").is_ok(),
            "a schedule's 22:00 means Rome's 22:00 on a box whose clock runs in Rome, so the \
             zone database has to answer that name"
        );
    }
}
