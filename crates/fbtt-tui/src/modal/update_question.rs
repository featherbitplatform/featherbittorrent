//! The question asked once a run: whether to check GitHub once a day for a newer version.
//!
//! The settings answer says nobody has answered it (`updates.check` is `null`), and the design
//! asks the question once per server: the model opens this box when no other dialog is up, and
//! it is asked once a run whatever happens to it afterwards - a refused save or an answer through
//! the Settings section does not ask it again.
//!
//! Two choices on one line, the first selected at the start: Left, Right and Tab move between
//! them, Enter confirms the selected one, and Esc answers `Not now`. Either way the model sends
//! the section's own save - `SettingsChange::Updates` - and the box comes down; the answer's
//! notice and the next snapshot are what the screen shows afterwards.
//!
//! The copy is the design's, word for word, wrapped here because a question box does not wrap on
//! its own (the same shape as the player's question in [`play_gate`](super::play_gate)). On a
//! server reached over the network the first sentence says who does the asking: `This server can
//! ask GitHub`, because the server's own engine runs the check, not this client.

use crossterm::event::{KeyCode, KeyEvent};
use fbtt_core::{Command, SettingsChange, SettingsCommand, UpdatesChange};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::play_gate::wrap;
use crate::modal::{Action, Answer, keys_hint};
use crate::theme;

/// The box's title, as the design words the question.
pub(crate) const TITLE: &str = "Check for updates?";

/// How wide the copy may be, the same measure the player's question uses: the box is as wide as
/// its widest line, so this is what keeps the sentence in shape on a narrow terminal.
const WIDTH: usize = 56;

/// One of the question's two choices, in the order the question lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// `Not now`: the check stays off and nothing is asked. The first choice, and what Esc
    /// answers.
    NotNow,
    /// `Check automatically`: the check goes on and runs at once.
    CheckAutomatically,
}

impl Choice {
    /// The other choice: with two, moving the selection always goes to the other one, which is
    /// what Left, Right and Tab all do here.
    fn other(self) -> Choice {
        match self {
            Choice::NotNow => Choice::CheckAutomatically,
            Choice::CheckAutomatically => Choice::NotNow,
        }
    }

    /// The switch value this choice saves: on for `Check automatically`, off for `Not now`.
    fn check(self) -> bool {
        self == Choice::CheckAutomatically
    }

    /// The choice's own words, as the question lists them.
    fn label(self) -> &'static str {
        match self {
            Choice::NotNow => "Not now",
            Choice::CheckAutomatically => "Check automatically",
        }
    }
}

/// The question's body, as the design words it: what the check does, that nothing is downloaded
/// or installed, and that the answer can be changed later. The first sentence names who asks -
/// this program on its own library, or a server reached over the network, whose own engine runs
/// the check.
pub(crate) fn body(remote: bool) -> String {
    let who = if remote {
        "This server"
    } else {
        "featherbittorrent"
    };
    format!(
        "{who} can ask GitHub once a day for a newer version and tell you in Settings when one \
         is out. Nothing is downloaded or installed. You can change this later in Settings."
    )
}

/// The two choices on one line: the selected one inverted, the way a row Left and Right change is
/// drawn everywhere else, which is what says the arrows do something here.
fn choice_line(selected: Choice) -> Line<'static> {
    let off = Style::new().fg(theme::INK_300);
    let on = Style::new().fg(theme::INK_950).bg(theme::INK_50);
    let style = |choice: Choice| if choice == selected { on } else { off };
    Line::from(vec![
        Span::styled(
            format!(" {} ", Choice::NotNow.label()),
            style(Choice::NotNow),
        ),
        Span::raw("   "),
        Span::styled(
            format!(" {} ", Choice::CheckAutomatically.label()),
            style(Choice::CheckAutomatically),
        ),
    ])
}

/// The question: the copy wrapped to [`WIDTH`], the two choices, and the keys that answer it. The
/// box does not wrap, so the copy is wrapped here, the way the player's question does.
pub(crate) fn lines(remote: bool, selected: Choice) -> Vec<Line<'static>> {
    let text = Style::new().fg(theme::INK_300);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for line in wrap(&body(remote), WIDTH) {
        lines.push(Line::from(Span::styled(line, text)));
    }
    lines.push(Line::default());
    lines.push(choice_line(selected));
    lines.push(Line::default());
    lines.push(keys_hint(&[
        ("Left/Right", "move"),
        ("Enter", "choose"),
        ("Esc", "Not now"),
    ]));
    lines
}

/// The three answers this question takes. Left, Right and Tab move between the two choices; Enter
/// confirms the selected one; Esc answers `Not now`, whatever is selected. Any other key is not
/// an answer: the question stays until one of these is pressed.
pub(crate) fn on_key(key: KeyEvent, selected: &mut Choice) -> Answer {
    match key.code {
        KeyCode::Left | KeyCode::Right | KeyCode::Tab => {
            *selected = selected.other();
            Answer::Stay
        }
        KeyCode::Enter => Answer::Close(vec![Action::Command(save(selected.check()))]),
        KeyCode::Esc => Answer::Close(vec![Action::Command(save(false))]),
        _ => Answer::Stay,
    }
}

/// The answer as the section's own save: the switch on or off, and nothing else.
fn save(check: bool) -> Command {
    Command::Settings(SettingsCommand::Save(SettingsChange::Updates(
        UpdatesChange { check },
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// The copy is the design's, word for word, on a library and on a server; and the wrapping
    /// keeps every word of it, the way the player's question's copy is checked.
    #[test]
    fn the_copy_is_the_design_copy() {
        assert_eq!(
            body(false),
            "featherbittorrent can ask GitHub once a day for a newer version and tell you in \
             Settings when one is out. Nothing is downloaded or installed. You can change this \
             later in Settings.",
            "the body is not the design's"
        );
        assert!(
            body(true).starts_with("This server can ask GitHub"),
            "a server's question does not say who asks: {}",
            body(true)
        );
        let wrapped = wrap(&body(false), WIDTH);
        assert_eq!(
            wrapped.join(" "),
            body(false),
            "wrapping the copy changed the words it is made of"
        );
        for line in &wrapped {
            assert!(
                line.chars().count() <= WIDTH,
                "a wrapped line is wider than the box: {line:?}"
            );
        }
    }

    /// The two choices, in the order the question lists them: moving goes to the other one, Enter
    /// confirms the selected one, and Esc answers `Not now` whatever is selected.
    #[test]
    fn the_choices_and_their_answers() {
        let mut selected = Choice::NotNow;
        assert!(
            matches!(
                on_key(press(KeyCode::Char('x')), &mut selected),
                Answer::Stay
            ),
            "a key that is not an answer was taken as one"
        );
        // Left, Right and Tab move between the two; with two, any move goes to the other one.
        for (code, want) in [
            (KeyCode::Right, Choice::CheckAutomatically),
            (KeyCode::Left, Choice::NotNow),
            (KeyCode::Tab, Choice::CheckAutomatically),
            (KeyCode::Tab, Choice::NotNow),
        ] {
            let Answer::Stay = on_key(press(code), &mut selected) else {
                panic!("{code:?} moved and answered at once");
            };
            assert_eq!(selected, want, "{code:?} did not move the selection");
        }

        // Enter confirms the selected one: `true` for `Check automatically`.
        let Answer::Stay = on_key(press(KeyCode::Right), &mut selected) else {
            panic!("Right stayed");
        };
        assert_eq!(selected, Choice::CheckAutomatically);
        let Answer::Close(actions) = on_key(press(KeyCode::Enter), &mut selected) else {
            panic!("Enter did not answer the question");
        };
        assert_eq!(
            actions,
            vec![Action::Command(save(true))],
            "Enter did not save the selected choice"
        );

        // Esc answers `Not now`, even with the second choice selected.
        let mut selected = Choice::CheckAutomatically;
        let Answer::Close(actions) = on_key(press(KeyCode::Esc), &mut selected) else {
            panic!("Esc did not answer the question");
        };
        assert_eq!(
            actions,
            vec![Action::Command(save(false))],
            "Esc did not answer Not now"
        );
    }

    /// The choices are drawn on one line, and the selected one is the inverted one: that is what
    /// says Left and Right do something here.
    #[test]
    fn the_selected_choice_is_the_inverted_one() {
        let line = choice_line(Choice::NotNow);
        let text = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert_eq!(text, " Not now     Check automatically ", "{text:?}");
        assert_eq!(
            line.spans[0].style.bg,
            Some(theme::INK_50),
            "the first choice is not the selected one"
        );
        assert_eq!(
            line.spans[2].style.bg, None,
            "the second choice is selected too"
        );
    }
}
