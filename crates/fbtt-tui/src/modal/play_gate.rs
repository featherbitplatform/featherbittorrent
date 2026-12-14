//! The question in front of the player: play an unfinished file of a paused torrent as it is, or
//! resume the torrent first so the rest arrives while it plays.
//!
//! A paused torrent is not downloading, so a file that is not whole ends where the bytes already on
//! disk do. That is worth one question rather than a refusal: the person may want the rest to arrive
//! while they watch, may want what is here, or may not have meant to play it at all. The decision is
//! made at the `s` press and the question is stored with it, so nothing here reads the snapshot
//! again: a torrent that a resume flips back to running cannot close the box under the person's hand.

use crossterm::event::{KeyCode, KeyEvent};
use fbtt_core::{Command, TorrentId};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::format;
use crate::modal::{Action, Answer, keys_hint};
use crate::theme;

/// What the question says, in one sentence: why the picture stops, and what resuming would do. It is
/// the web UI's copy, word for word, so the two clients ask the same thing.
pub(crate) const ASK_COPY: &str = "This file has not finished downloading and the torrent is paused, so the player can only show the part that is already here. Resume the download so the rest arrives while it plays?";

/// How wide the name and the copy may be. The box is as wide as its widest line, so this is what
/// keeps a name from the swarm from pushing the sentence it belongs to out of shape.
const WIDTH: usize = 56;

/// The question: which file (or torrent) it is about, why it is being asked, and the three answers
/// each spelled out beside its key. The box does not wrap, so the copy is wrapped here.
pub(crate) fn lines(name: &str) -> Vec<Line<'static>> {
    let strong = Style::new().fg(theme::INK_50);
    let body = Style::new().fg(theme::INK_300);
    let mut lines = vec![Line::from(Span::styled(cut(name), strong))];
    lines.push(Line::default());
    for line in wrap(ASK_COPY, WIDTH) {
        lines.push(Line::from(Span::styled(line, body)));
    }
    lines.push(Line::default());
    lines.push(keys_hint(&[
        ("r", "Resume and play"),
        ("p", "Play anyway"),
        ("Esc", "Cancel"),
    ]));
    lines
}

/// `name` fit to draw: control and format characters gone, and cut to [`WIDTH`] characters with an
/// ellipsis past that, so a name of any length draws in the same box.
fn cut(name: &str) -> String {
    let safe = format::safe(name);
    if safe.chars().count() <= WIDTH {
        return safe;
    }
    let mut cut = safe.chars().take(WIDTH - 3).collect::<String>();
    cut.push_str("...");
    cut
}

/// `text` broken into lines of at most `width` characters, at word boundaries and never inside a
/// word: a word longer than the width gets a line of its own rather than being split. Only spaces
/// are dropped, and each one that survives becomes the single space the copy is written with, so
/// the lines joined by a space are `text` again. Shared with the update question, which wraps its
/// copy the same way: a question box does not wrap on its own, so every question wraps here.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![text.to_string()];
    }
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let used = line.chars().count();
        if line.is_empty() {
            line.push_str(word);
        } else if used + 1 + word.chars().count() <= width {
            line.push(' ');
            line.push_str(word);
        } else {
            lines.push(std::mem::take(&mut line));
            line.push_str(word);
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// The three answers this question takes. `r` resumes the torrent and then plays, in that order, so
/// the rest arrives while it plays; `p` plays what is already on disk; Esc sends nothing at all. Any
/// other key is not an answer: the question stays until one of these is pressed.
pub(crate) fn on_key(key: KeyEvent, id: &TorrentId, file: Option<usize>) -> Answer {
    match key.code {
        KeyCode::Char('r') => Answer::Close(vec![
            Action::Command(Command::Resume(id.clone())),
            Action::Command(Command::Stream {
                id: id.clone(),
                file,
            }),
        ]),
        KeyCode::Char('p') => Answer::Close(vec![Action::Command(Command::Stream {
            id: id.clone(),
            file,
        })]),
        KeyCode::Esc => Answer::Close(Vec::new()),
        _ => Answer::Stay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// A drawn line as plain text, for checking what the question is made of.
    fn text(line: &Line<'static>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn the_copy_is_the_web_copy() {
        let wrapped = wrap(ASK_COPY, WIDTH);
        assert_eq!(
            wrapped.join(" "),
            ASK_COPY,
            "wrapping the copy changed the words it is made of"
        );
        for line in &wrapped {
            assert!(
                line.chars().count() <= WIDTH,
                "a wrapped line is wider than the box: {line:?}"
            );
        }
        assert!(wrapped.len() > 1, "the copy was not wrapped at all");
    }

    #[test]
    fn choices_are_r_p_and_escape() {
        let id = TorrentId::from_wire_hash([0x11; 20]);
        let stream = Action::Command(Command::Stream {
            id: id.clone(),
            file: Some(2),
        });

        let Answer::Close(commands) = on_key(press(KeyCode::Char('r')), &id, Some(2)) else {
            panic!("r did not answer the question");
        };
        assert_eq!(
            commands,
            vec![Action::Command(Command::Resume(id.clone())), stream.clone()],
            "r did not resume and then play"
        );

        let Answer::Close(commands) = on_key(press(KeyCode::Char('p')), &id, Some(2)) else {
            panic!("p did not answer the question");
        };
        assert_eq!(commands, vec![stream], "p did not play what is here");

        assert!(
            matches!(on_key(press(KeyCode::Esc), &id, Some(2)), Answer::Close(commands) if commands.is_empty()),
            "escape sent something to the backend"
        );
        assert!(
            matches!(
                on_key(press(KeyCode::Char('x')), &id, Some(2)),
                Answer::Stay
            ),
            "a key that is not an answer was taken as one"
        );
    }

    #[test]
    fn wrap_never_panics_on_empty_or_long_words() {
        assert_eq!(wrap("", WIDTH), vec![String::new()]);
        // A word longer than the width is not split, and it does not run into the next one either.
        let long = "a".repeat(WIDTH + 10);
        assert_eq!(wrap(&long, WIDTH), vec![long.clone()]);
        assert_eq!(
            wrap(&format!("{long} b"), WIDTH),
            vec![long, "b".to_string()]
        );
        // A width of nothing still answers with the text rather than looping or panicking.
        assert_eq!(wrap("two words", 0), vec!["two words".to_string()]);
    }

    #[test]
    fn the_name_is_cut_to_the_width_of_the_box() {
        let long = "a".repeat(300);
        let line = text(&lines(&long)[0]);
        assert_eq!(line.chars().count(), WIDTH, "the name was not cut to 56");
        assert!(line.ends_with("..."), "a cut name does not say it was cut");

        // Control characters that came with a name from the swarm never reach a line.
        let evil = "\u{1b}[31mevil\u{7}.mkv";
        let line = text(&lines(evil)[0]);
        assert!(
            !line.contains('\u{1b}') && !line.contains('\u{7}'),
            "{line:?}"
        );
    }
}
