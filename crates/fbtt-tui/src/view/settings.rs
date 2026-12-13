//! Drawing the full-screen settings view: the section list on the left, the open section on the right.
//!
//! Every path drawn here goes through [`format::safe`] (`fbt::display_safe`), whether it came from the
//! snapshot or was typed: the forms keep the raw values, because those are what get sent back.

use fbtt_core::proxy::ProxyHealth;
use fbtt_core::{Notice, ProxyType};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthChar;

use crate::format;
use crate::modal::{Input, Masked, keys_hint};
use crate::model::Model;
use crate::settings::{
    ARGS_REWRITTEN, AdvancedRow, ConnectionRow, DAY_NAMES, DownloadsRow, Focus, HTTP_HELP,
    INCOMING_OFF_NOTE, INTERFACE_HELP, NEW_ADDRESS, PLAYER_HELP, PROGRAM_TRIMMED, PROXY_HELP,
    PrivacyRow, ProxyRow, SEEDING_HELP, SET_IN_CONFIG, SeedingRow, SettingsScreen, SpeedRow,
    TOO_OLD, TuiSection, UDP_LINE, UPDATES_HELP, UpdatesRow, normal_row,
};
use crate::theme;

/// Columns the section list takes, with its rule.
const LIST_WIDTH: u16 = 20;
/// Cells a label is padded to, which is the longest one.
const LABEL_WIDTH: usize = 32;

/// Draws the settings view over the whole of `area`.
pub(crate) fn draw(frame: &mut Frame, area: Rect, model: &Model, screen: &SettingsScreen) {
    if area.height < 4 || area.width < LIST_WIDTH + 4 {
        return;
    }
    let title = Rect::new(area.x, area.y, area.width, 1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" Settings", Style::new().fg(theme::INK_50)),
            Span::styled("   Back to torrents: Esc", Style::new().fg(theme::INK_400)),
        ])),
        title,
    );
    let rule = Rect::new(area.x, area.y + 1, area.width, 1);
    frame.render_widget(
        Paragraph::new("─".repeat(usize::from(area.width))).style(Style::new().fg(theme::INK_600)),
        rule,
    );

    let body_height = area.height - 4;
    let list = Rect::new(area.x, area.y + 2, LIST_WIDTH, body_height);
    frame.render_widget(Paragraph::new(list_lines(screen)), list);
    let divider = (0..body_height)
        .map(|_| Line::from("│"))
        .collect::<Vec<Line>>();
    frame.render_widget(
        Paragraph::new(divider).style(Style::new().fg(theme::INK_600)),
        Rect::new(area.x + LIST_WIDTH, area.y + 2, 1, body_height),
    );
    let content = Rect::new(
        area.x + LIST_WIDTH + 2,
        area.y + 2,
        area.width - LIST_WIDTH - 3,
        body_height,
    );
    let (lines, cursor_line) = section_lines(screen, usize::from(content.width));
    // The cursor's row is always in view: scroll only as far as needed, and never at all
    // when everything fits.
    let body = usize::from(content.height);
    let offset = if cursor_line >= body {
        u16::try_from(cursor_line + 1 - body).unwrap_or(u16::MAX)
    } else {
        0
    };
    frame.render_widget(Paragraph::new(lines).scroll((offset, 0)), content);

    // The line above the keys: what the last save was refused with, or what it said.
    let status = Rect::new(area.x + 1, area.y + area.height - 2, area.width - 1, 1);
    frame.render_widget(Paragraph::new(status_line(model, screen)), status);
    let footer = Rect::new(area.x + 1, area.y + area.height - 1, area.width - 1, 1);
    frame.render_widget(Paragraph::new(footer_line(screen)), footer);
}

fn status_line(model: &Model, screen: &SettingsScreen) -> Line<'static> {
    if let Some(question) = screen.question() {
        return Line::from(Span::styled(question, Style::new().fg(theme::AMBER_500)));
    }
    if let Some(error) = &screen.error {
        return Line::from(Span::styled(
            format::safe(error),
            Style::new().fg(theme::RED_500),
        ));
    }
    match model.notice() {
        Some(Notice::Info(text)) => Line::from(Span::styled(
            format::safe(text),
            Style::new().fg(theme::GREEN_500),
        )),
        _ => Line::default(),
    }
}

fn footer_line(screen: &SettingsScreen) -> Line<'static> {
    if screen.asking() {
        return keys_hint(&[
            ("s", "Save changes"),
            ("d", "Discard changes"),
            ("Esc", "keep editing"),
        ]);
    }
    match (screen.focus, screen.editing) {
        (Focus::List, _) => {
            keys_hint(&[("Up/Down", "section"), ("Tab", "fields"), ("Esc", "back")])
        }
        // The arguments are one a line: Enter starts the next one, so Esc is the way out.
        (Focus::Fields, true) if screen.editing_arguments() => keys_hint(&[
            ("Enter", "new line"),
            ("Up/Down", "line"),
            ("Esc", "done"),
            ("Ctrl+S", "save"),
        ]),
        (Focus::Fields, true) => keys_hint(&[("Enter", "done"), ("Ctrl+S", "save")]),
        // A choice row goes through its choices with Left and Right; it has no text to edit.
        (Focus::Fields, false) if screen.on_choice() => keys_hint(&[
            ("Tab", "list"),
            ("Up/Down", "field"),
            ("Left/Right", "choose"),
            ("Ctrl+S", "save"),
            ("Esc", "back"),
        ]),
        // `Update now` loads the saved source again; it does not save the section.
        (Focus::Fields, false) if screen.on_update_now() => keys_hint(&[
            ("Tab", "list"),
            ("Up/Down", "field"),
            ("Enter", "update now"),
            ("Ctrl+S", "save"),
            ("Esc", "back"),
        ]),
        (Focus::Fields, false) => keys_hint(&[
            ("Tab", "list"),
            ("Up/Down", "field"),
            ("Enter", "edit"),
            ("Space", "toggle"),
            ("Ctrl+S", "save"),
            ("Esc", "back"),
        ]),
    }
}

fn list_lines(screen: &SettingsScreen) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(Span::styled(" Torrents", Style::new().fg(theme::INK_400))),
        Line::default(),
    ];
    for section in screen.sections() {
        let selected = section == screen.section;
        let style = match (selected, screen.focus) {
            (true, Focus::List) => Style::new().fg(theme::VIOLET_400).bg(theme::INK_850),
            (true, Focus::Fields) => Style::new().fg(theme::INK_50),
            (false, _) => Style::new().fg(theme::INK_300),
        };
        let marker = if selected { "> " } else { "  " };
        lines.push(Line::from(Span::styled(
            format!(" {marker}{:<width$}", section.title(), width = 12),
            style,
        )));
    }
    lines
}

fn heading(text: &str) -> Line<'static> {
    Line::from(Span::styled(
        text.to_string(),
        Style::new().fg(theme::INK_50),
    ))
}

fn muted(text: &str) -> Line<'static> {
    Line::from(Span::styled(
        text.to_string(),
        Style::new().fg(theme::INK_400),
    ))
}

/// The label of a row, with the marker that says the cursor is on it.
fn label(text: &str, on_row: bool) -> Vec<Span<'static>> {
    let (marker, colour) = if on_row {
        ("> ", theme::INK_50)
    } else {
        ("  ", theme::INK_400)
    };
    vec![
        Span::styled(marker, Style::new().fg(theme::VIOLET_400)),
        Span::styled(format!("{text:<LABEL_WIDTH$}"), Style::new().fg(colour)),
        Span::raw("  "),
    ]
}

/// A text field's line. The text is drawn through `display_safe`, and the caret is drawn only while
/// the field is being edited.
fn field(
    text: &str,
    input: &Input,
    on_row: bool,
    editing: bool,
    invalid: bool,
    room: usize,
) -> Line<'static> {
    let colour = if invalid {
        theme::RED_500
    } else {
        theme::INK_300
    };
    let mut spans = label(text, on_row);
    spans.extend(value_spans(
        input,
        on_row && editing,
        Style::new().fg(colour),
        room,
    ));
    Line::from(spans)
}

/// A field's value: the text through `display_safe`, or, with `caret`, the text being edited with the
/// caret drawn where the next character lands.
fn value_spans(input: &Input, caret: bool, style: Style, room: usize) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    if caret {
        // The text being edited is drawn as it is, control characters aside: collapsing spaces here
        // would put the caret somewhere else than where the next character lands. A value longer
        // than the row scrolls so the caret stays in view.
        let caret = Style::new().fg(theme::INK_950).bg(theme::INK_50);
        let at = input.cursor.min(input.text.chars().count());
        let mut visible: Vec<char> = Vec::new();
        let mut caret_at = 0;
        for (index, c) in input.text.chars().enumerate() {
            if index == at {
                caret_at = visible.len();
            }
            if !c.is_control() {
                visible.push(c);
            }
        }
        if at >= input.text.chars().count() {
            caret_at = visible.len();
        }
        // Measured in terminal cells: a wide character takes two, so counting characters would
        // scroll too late and push the caret off the row.
        let width_of = |c: char| UnicodeWidthChar::width(c).unwrap_or(0);
        let room = room.max(2);
        let caret_width = visible.get(caret_at).map_or(1, |c| width_of(*c).max(1));
        let mut start = 0;
        let mut before_cells: usize = visible[..caret_at].iter().map(|c| width_of(*c)).sum();
        while start < caret_at && before_cells + caret_width > room {
            before_cells -= width_of(visible[start]);
            start += 1;
        }
        let mut used = 0;
        let mut shown: Vec<char> = Vec::new();
        for c in &visible[start..] {
            used += width_of(*c);
            if used > room {
                break;
            }
            shown.push(*c);
        }
        let local = caret_at - start;
        spans.push(Span::styled(
            shown[..local.min(shown.len())].iter().collect::<String>(),
            style,
        ));
        match shown.get(local) {
            Some(c) => {
                spans.push(Span::styled(c.to_string(), caret));
                spans.push(Span::styled(
                    shown[local + 1..].iter().collect::<String>(),
                    style,
                ));
            }
            None => spans.push(Span::styled(" ", caret)),
        }
    } else {
        spans.push(Span::styled(format::safe(&input.text), style));
    }
    spans
}

fn switch(text: &str, on: bool, on_row: bool) -> Line<'static> {
    let mut spans = label(text, on_row);
    spans.push(Span::styled(
        if on { "[x]" } else { "[ ]" },
        Style::new().fg(if on_row {
            theme::INK_50
        } else {
            theme::INK_300
        }),
    ));
    Line::from(spans)
}

fn save_row(on_row: bool, saving: bool) -> Line<'static> {
    let style = if on_row {
        Style::new().fg(theme::INK_950).bg(theme::INK_50)
    } else {
        Style::new().fg(theme::VIOLET_400)
    };
    let mut spans = vec![Span::raw("  "), Span::styled(" Save ", style)];
    if saving {
        spans.push(Span::styled("  saving", Style::new().fg(theme::INK_400)));
    }
    Line::from(spans)
}

fn problem(text: &str) -> Line<'static> {
    Line::from(vec![
        Span::raw("  "),
        Span::styled(format::safe(text), Style::new().fg(theme::RED_500)),
    ])
}

fn section_lines(screen: &SettingsScreen, width: usize) -> (Vec<Line<'static>>, usize) {
    // Cells a field's value may take: what is left of the row after the marker, the label and the gap.
    let room = width.saturating_sub(2 + LABEL_WIDTH + 2);
    let mut lines = vec![heading(screen.section.title()), Line::default()];
    // The line the cursor stands on, which is what the scroll is measured against.
    let mut cursor_line = 0;
    if !screen.section_ready() {
        let too_old = screen.too_old();
        let text = if too_old {
            TOO_OLD
        } else {
            "Loading settings."
        };
        lines.push(if let Some(error) = &screen.load_error {
            Line::from(Span::styled(
                format::safe(error),
                Style::new().fg(theme::RED_500),
            ))
        } else if too_old {
            Line::from(Span::styled(text, Style::new().fg(theme::AMBER_500)))
        } else {
            muted(text)
        });
        return (lines, cursor_line);
    }
    let fields = screen.focus == Focus::Fields;
    let editing = screen.editing;
    match screen.section {
        TuiSection::Downloads => {
            let form = &screen.downloads;
            let rows = form.rows();
            let at = rows[form.row.min(rows.len() - 1)];
            let on = |row: DownloadsRow| fields && at == row;
            if at == DownloadsRow::Default {
                cursor_line = lines.len();
            }
            lines.push(field(
                "Default folder",
                &form.default_dir,
                on(DownloadsRow::Default),
                editing,
                false,
                room,
            ));
            if at == DownloadsRow::Unfinished {
                cursor_line = lines.len();
            }
            lines.push(field(
                "Unfinished folder",
                &form.unfinished_dir,
                on(DownloadsRow::Unfinished),
                editing,
                false,
                room,
            ));
            if at == DownloadsRow::Paused {
                cursor_line = lines.len();
            }
            lines.push(switch(
                "Start torrents paused",
                form.paused,
                on(DownloadsRow::Paused),
            ));
            if at == DownloadsRow::Watch {
                cursor_line = lines.len();
            }
            lines.push(field(
                "Watch folder",
                &form.watch_dir,
                on(DownloadsRow::Watch),
                editing,
                false,
                room,
            ));
            if let Some(text) = &form.watch_problem {
                lines.push(problem(text));
            }
            if form.editable {
                if at == DownloadsRow::Program {
                    cursor_line = lines.len();
                }
                lines.push(field(
                    "Run a program on completion",
                    &form.program,
                    on(DownloadsRow::Program),
                    editing,
                    false,
                    room,
                ));
            } else {
                if at == DownloadsRow::Program {
                    cursor_line = lines.len();
                }
                let mut spans = label("Run a program on completion", false);
                let shown = if form.program.text.is_empty() {
                    "none".to_string()
                } else {
                    format::safe(&form.program.text)
                };
                spans.push(Span::styled(shown, Style::new().fg(theme::INK_300)));
                lines.push(Line::from(spans));
                lines.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(SET_IN_CONFIG, Style::new().fg(theme::INK_400)),
                ]));
            }
            if let Some(text) = &form.on_complete_problem {
                lines.push(problem(text));
            }
            lines.push(Line::default());
            if at == DownloadsRow::Save {
                cursor_line = lines.len();
            }
            lines.push(save_row(on(DownloadsRow::Save), screen.saving()));
        }
        TuiSection::Speed => {
            let form = &screen.speed;
            let at = form.current();
            let on = |row: SpeedRow| fields && at == row;
            let names = [
                "Download limit KiB/s",
                "Upload limit KiB/s",
                "Active downloads",
                "Active seeds",
                "Active total",
            ];
            for (index, name) in names.iter().enumerate() {
                let row = normal_row(index);
                if index == 2 {
                    lines.push(Line::default());
                    lines.push(heading("Queue"));
                }
                if at == row {
                    cursor_line = lines.len();
                }
                lines.push(field(
                    name,
                    &form.fields[index],
                    on(row),
                    editing,
                    form.invalid == Some(row),
                    room,
                ));
            }
            lines.push(muted("  0 or nothing means unlimited"));
            if form.alt_visible {
                lines.push(Line::default());
                lines.push(heading("Alternative limits"));
                if at == SpeedRow::AltDownload {
                    cursor_line = lines.len();
                }
                lines.push(field(
                    "Alternative download limit KiB/s",
                    &form.alt_download,
                    on(SpeedRow::AltDownload),
                    editing,
                    form.invalid == Some(SpeedRow::AltDownload),
                    room,
                ));
                if at == SpeedRow::AltUpload {
                    cursor_line = lines.len();
                }
                lines.push(field(
                    "Alternative upload limit KiB/s",
                    &form.alt_upload,
                    on(SpeedRow::AltUpload),
                    editing,
                    form.invalid == Some(SpeedRow::AltUpload),
                    room,
                ));
                lines.push(Line::default());
                lines.push(heading("Schedule"));
                if at == SpeedRow::ScheduleEnabled {
                    cursor_line = lines.len();
                }
                lines.push(switch(
                    "Switch on a schedule",
                    form.schedule_enabled,
                    on(SpeedRow::ScheduleEnabled),
                ));
                if at == SpeedRow::From {
                    cursor_line = lines.len();
                }
                lines.push(field(
                    "From",
                    &form.from,
                    on(SpeedRow::From),
                    editing,
                    form.invalid == Some(SpeedRow::From),
                    room,
                ));
                if at == SpeedRow::To {
                    cursor_line = lines.len();
                }
                lines.push(field(
                    "To",
                    &form.to,
                    on(SpeedRow::To),
                    editing,
                    form.invalid == Some(SpeedRow::To),
                    room,
                ));
                for (index, name) in DAY_NAMES.iter().enumerate() {
                    let row = SpeedRow::Day(index);
                    if at == row {
                        cursor_line = lines.len();
                    }
                    lines.push(switch(name, form.days[index], on(row)));
                }
            }
            lines.push(Line::default());
            if at == SpeedRow::Save {
                cursor_line = lines.len();
            }
            lines.push(save_row(on(SpeedRow::Save), screen.saving()));
        }
        TuiSection::Proxy => proxy_lines(&mut lines, screen, width, room, &mut cursor_line),
        TuiSection::Seeding => seeding_lines(&mut lines, screen, width, room, &mut cursor_line),
        TuiSection::Connection => {
            connection_lines(&mut lines, screen, width, room, &mut cursor_line)
        }
        TuiSection::Privacy => privacy_lines(&mut lines, screen, width, room, &mut cursor_line),
        TuiSection::Advanced => advanced_lines(&mut lines, screen, width, room, &mut cursor_line),
        TuiSection::Updates => updates_lines(&mut lines, screen, width, &mut cursor_line),
    }
    (lines, cursor_line)
}

/// `text` broken into muted lines no wider than `width`, each indented two cells.
fn wrapped(text: &str, width: usize, colour: ratatui::style::Color) -> Vec<Line<'static>> {
    let room = width.saturating_sub(2).max(10);
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        if !current.is_empty() && current.chars().count() + 1 + word.chars().count() > room {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
        .into_iter()
        .map(|line| {
            Line::from(vec![
                Span::raw("  "),
                Span::styled(line, Style::new().fg(colour)),
            ])
        })
        .collect()
}

/// A choice row: the value is inverted while the cursor is on it, which is what says Left and Right
/// change it.
fn choice_row(text: &str, value: &str, on_row: bool) -> Line<'static> {
    let style = if on_row {
        Style::new().fg(theme::INK_950).bg(theme::INK_50)
    } else {
        Style::new().fg(theme::INK_300)
    };
    let mut spans = label(text, on_row);
    spans.push(Span::styled(format!(" {value} "), style));
    Line::from(spans)
}

/// The password row: stars for what was typed (never the characters), the placeholder `saved` when a
/// password is stored and the field is untouched, and a caret while it is being edited.
fn password_row(form: &Masked, saved: bool, on_row: bool, editing: bool) -> Line<'static> {
    let text = Style::new().fg(theme::INK_300);
    let mut spans = label("Password", on_row);
    let (before, at_cursor) = form.split_at_cursor();
    if on_row && editing {
        let caret = Style::new().fg(theme::INK_950).bg(theme::INK_50);
        spans.push(Span::styled("*".repeat(before), text));
        if at_cursor > 0 {
            spans.push(Span::styled("*", caret));
            spans.push(Span::styled("*".repeat(at_cursor - 1), text));
        } else {
            spans.push(Span::styled(" ", caret));
        }
    } else if form.is_empty() {
        if saved {
            spans.push(Span::styled("saved", Style::new().fg(theme::INK_400)));
        }
    } else {
        spans.push(Span::styled("*".repeat(before + at_cursor), text));
    }
    Line::from(spans)
}

/// The seeding section: two optional limits and the action taken when one is reached.
fn seeding_lines(
    lines: &mut Vec<Line<'static>>,
    screen: &SettingsScreen,
    width: usize,
    room: usize,
    cursor_line: &mut usize,
) {
    let form = &screen.seeding;
    let fields = screen.focus == Focus::Fields;
    let editing = screen.editing;
    let at = form.current();
    let on = |row: SeedingRow| fields && at == row;

    if at == SeedingRow::Ratio {
        *cursor_line = lines.len();
    }
    lines.push(field(
        "Stop seeding at ratio",
        &form.ratio,
        on(SeedingRow::Ratio),
        editing,
        form.invalid == Some(SeedingRow::Ratio),
        room,
    ));
    if at == SeedingRow::Minutes {
        *cursor_line = lines.len();
    }
    lines.push(field(
        "Stop seeding after minutes",
        &form.minutes,
        on(SeedingRow::Minutes),
        editing,
        form.invalid == Some(SeedingRow::Minutes),
        room,
    ));
    if at == SeedingRow::Action {
        *cursor_line = lines.len();
    }
    let action = match form.action {
        fbtt_core::SeedAction::Pause => "Pause the torrent",
        fbtt_core::SeedAction::Remove => "Remove the torrent, keep its files",
    };
    lines.push(choice_row(
        "When a limit is reached",
        action,
        on(SeedingRow::Action),
    ));
    lines.push(Line::default());
    lines.extend(wrapped(SEEDING_HELP, width, theme::INK_400));
    lines.push(Line::default());
    if at == SeedingRow::Save {
        *cursor_line = lines.len();
    }
    lines.push(save_row(on(SeedingRow::Save), screen.saving()));
}

fn proxy_lines(
    lines: &mut Vec<Line<'static>>,
    screen: &SettingsScreen,
    width: usize,
    room: usize,
    cursor_line: &mut usize,
) {
    let form = &screen.proxy;
    let fields = screen.focus == Focus::Fields;
    let editing = screen.editing;
    let rows = form.rows();
    let at = rows[form.row.min(rows.len() - 1)];
    let on = |row: ProxyRow| fields && at == row;
    let set = form.kind != ProxyType::None;

    // What the proxy is doing now, for the proxy that is saved (not for one still being typed).
    if let Some(headline) = screen.health.headline() {
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(format::safe(&headline), Style::new().fg(theme::RED_500)),
        ]));
        lines.push(Line::default());
    } else if screen.health == ProxyHealth::UdpNotRelayed {
        lines.extend(wrapped(UDP_LINE, width, theme::AMBER_500));
        lines.push(Line::default());
    }

    let kind = match form.kind {
        ProxyType::Http => "HTTP",
        ProxyType::Socks5 => "SOCKS5",
        _ => "None",
    };
    if at == ProxyRow::Type {
        *cursor_line = lines.len();
    }
    lines.push(choice_row("Proxy type", kind, on(ProxyRow::Type)));
    if set {
        if at == ProxyRow::Host {
            *cursor_line = lines.len();
        }
        lines.push(field(
            "Host",
            &form.host,
            on(ProxyRow::Host),
            editing,
            form.invalid == Some(ProxyRow::Host),
            room,
        ));
        if at == ProxyRow::Port {
            *cursor_line = lines.len();
        }
        lines.push(field(
            "Port",
            &form.port,
            on(ProxyRow::Port),
            editing,
            form.invalid == Some(ProxyRow::Port),
            room,
        ));
        if at == ProxyRow::User {
            *cursor_line = lines.len();
        }
        lines.push(field(
            "User name",
            &form.username,
            on(ProxyRow::User),
            editing,
            false,
            room,
        ));
        if at == ProxyRow::Password {
            *cursor_line = lines.len();
        }
        lines.push(password_row(
            &form.password,
            form.shows_saved(),
            on(ProxyRow::Password),
            editing,
        ));
        if form.needs_password() {
            lines.extend(wrapped(NEW_ADDRESS, width, theme::AMBER_500));
        }
        if form.clear {
            lines.extend(wrapped(
                "The saved password is removed when you save.",
                width,
                theme::INK_400,
            ));
        }
        if let Some(explanation) = form.storage.explanation() {
            lines.extend(wrapped(explanation, width, theme::INK_400));
        }
        if rows.contains(&ProxyRow::ClearPassword) {
            if at == ProxyRow::ClearPassword {
                *cursor_line = lines.len();
            }
            let style = if on(ProxyRow::ClearPassword) {
                Style::new().fg(theme::INK_950).bg(theme::INK_50)
            } else {
                Style::new().fg(theme::VIOLET_400)
            };
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(" Clear password ", style),
            ]));
        }
        lines.push(Line::default());
        lines.extend(wrapped(PROXY_HELP, width, theme::INK_400));
        if form.kind == ProxyType::Http {
            lines.extend(wrapped(HTTP_HELP, width, theme::INK_400));
        }
    }
    lines.push(Line::default());
    if at == ProxyRow::Save {
        *cursor_line = lines.len();
    }
    let mut save = save_row(on(ProxyRow::Save), screen.saving());
    if form.needs_password() {
        // Save is off until the password is typed or cleared.
        save.spans[1].style = Style::new().fg(theme::INK_400);
    }
    lines.push(save);
}

/// The connection section: the port, the forwarding switches, the two peer limits and encryption.
fn connection_lines(
    lines: &mut Vec<Line<'static>>,
    screen: &SettingsScreen,
    width: usize,
    room: usize,
    cursor_line: &mut usize,
) {
    let form = &screen.connection;
    let fields = screen.focus == Focus::Fields;
    let editing = screen.editing;
    let at = form.current();
    let on = |row: ConnectionRow| fields && at == row;
    let mut mark = |lines: &Vec<Line<'static>>, row: ConnectionRow| {
        if at == row {
            *cursor_line = lines.len();
        }
    };

    mark(lines, ConnectionRow::Port);
    lines.push(field(
        "Listening port",
        &form.port,
        on(ConnectionRow::Port),
        editing,
        form.invalid == Some(ConnectionRow::Port),
        room,
    ));
    // The engine is on another port than the file holds: a drawn random port, most of the time.
    if let Some(port) = form.port_in_use.filter(|port| *port != form.saved_port) {
        lines.push(muted(&format!("  Port in use now: {port}")));
    }
    mark(lines, ConnectionRow::RandomPort);
    lines.push(switch(
        "Use a random port on each start",
        form.random_port,
        on(ConnectionRow::RandomPort),
    ));
    mark(lines, ConnectionRow::Upnp);
    lines.push(switch(
        "Forward the port with UPnP",
        form.upnp,
        on(ConnectionRow::Upnp),
    ));
    mark(lines, ConnectionRow::Natpmp);
    lines.push(switch(
        "Forward the port with NAT-PMP",
        form.natpmp,
        on(ConnectionRow::Natpmp),
    ));
    if form.incoming_off_for_proxy {
        lines.extend(wrapped(INCOMING_OFF_NOTE, width, theme::AMBER_500));
    }
    lines.push(Line::default());
    mark(lines, ConnectionRow::MaxConnections);
    lines.push(field(
        "Maximum connections",
        &form.max,
        on(ConnectionRow::MaxConnections),
        editing,
        form.invalid == Some(ConnectionRow::MaxConnections),
        room,
    ));
    mark(lines, ConnectionRow::MaxPerTorrent);
    lines.push(field(
        "Maximum connections per torrent",
        &form.per,
        on(ConnectionRow::MaxPerTorrent),
        editing,
        form.invalid == Some(ConnectionRow::MaxPerTorrent),
        room,
    ));
    mark(lines, ConnectionRow::Encryption);
    let encryption = match form.encryption {
        fbtt_core::Encryption::Preferred => "Preferred",
        fbtt_core::Encryption::Forced => "Forced",
        fbtt_core::Encryption::Disabled => "Disabled",
    };
    lines.push(choice_row(
        "Encryption",
        encryption,
        on(ConnectionRow::Encryption),
    ));
    lines.push(Line::default());
    mark(lines, ConnectionRow::Save);
    lines.push(save_row(on(ConnectionRow::Save), screen.saving()));
}

/// The Advanced section: the disk half (or the line that says why it is not there), then under
/// `Player` the program and the arguments, each half with its own Save.
fn advanced_lines(
    lines: &mut Vec<Line<'static>>,
    screen: &SettingsScreen,
    width: usize,
    room: usize,
    cursor_line: &mut usize,
) {
    let fields = screen.focus == Focus::Fields;
    let editing = screen.editing;
    let at = screen.advanced_row();
    let on = |row: AdvancedRow| fields && at == row;
    let mut mark = |lines: &Vec<Line<'static>>, row: AdvancedRow| {
        if at == row {
            *cursor_line = lines.len();
        }
    };

    if screen.disk_shown() {
        let form = &screen.advanced;
        mark(lines, AdvancedRow::Cache);
        lines.push(field(
            "Disk cache MiB",
            &form.cache,
            on(AdvancedRow::Cache),
            editing,
            form.invalid == Some(AdvancedRow::Cache),
            room,
        ));
        mark(lines, AdvancedRow::Recheck);
        lines.push(switch(
            "Check files again when a download completes",
            form.recheck,
            on(AdvancedRow::Recheck),
        ));
        mark(lines, AdvancedRow::Preallocate);
        lines.push(switch(
            "Reserve disk space for new torrents",
            form.preallocate,
            on(AdvancedRow::Preallocate),
        ));
        lines.push(Line::default());
        mark(lines, AdvancedRow::SaveDisk);
        // One save is out at a time, whichever half it is: both Save rows say so, since neither sends
        // until it is answered.
        lines.push(save_row(on(AdvancedRow::SaveDisk), screen.saving()));
    } else if let Some(error) = &screen.load_error {
        lines.push(Line::from(Span::styled(
            format::safe(error),
            Style::new().fg(theme::RED_500),
        )));
    } else if screen.too_old() {
        // The disk half only: the player below is this machine's and works whatever the server is.
        lines.extend(wrapped(TOO_OLD, width, theme::AMBER_500));
    } else {
        lines.push(muted("Loading settings."));
    }

    let form = &screen.player;
    lines.push(Line::default());
    lines.push(heading("Player"));
    lines.extend(wrapped(PLAYER_HELP, width, theme::INK_400));
    mark(lines, AdvancedRow::Program);
    lines.push(field(
        "Player program",
        &form.program,
        on(AdvancedRow::Program),
        editing,
        form.invalid == Some(AdvancedRow::Program),
        room,
    ));
    let start = lines.len();
    let (rows, caret_line) = argument_lines(
        &form.args,
        on(AdvancedRow::Arguments),
        editing,
        form.invalid == Some(AdvancedRow::Arguments),
        room,
    );
    lines.extend(rows);
    if at == AdvancedRow::Arguments {
        *cursor_line = start + caret_line;
    }
    if form.trims_program() {
        lines.extend(wrapped(PROGRAM_TRIMMED, width, theme::INK_400));
    }
    if form.rewrites_arguments() {
        lines.extend(wrapped(ARGS_REWRITTEN, width, theme::INK_400));
    }
    lines.push(Line::default());
    if at == AdvancedRow::SavePlayer {
        *cursor_line = lines.len();
    }
    lines.push(save_row(on(AdvancedRow::SavePlayer), screen.saving()));
}

/// The Updates section: the switch, the version the engine runs, and - when a check found a newer
/// release - the notice with the release page's address under it. Every string the view said is
/// remote text and goes through `display_safe`, the way every other remote string on this screen
/// does; the terminal opens nothing, so the address is printed as text and nothing more.
fn updates_lines(
    lines: &mut Vec<Line<'static>>,
    screen: &SettingsScreen,
    width: usize,
    cursor_line: &mut usize,
) {
    let form = &screen.updates;
    let fields = screen.focus == Focus::Fields;
    let at = form.current();
    let on = |row: UpdatesRow| fields && at == row;
    if on(UpdatesRow::Check) {
        *cursor_line = lines.len();
    }
    lines.push(switch(
        "Check for updates automatically",
        form.check,
        on(UpdatesRow::Check),
    ));
    lines.extend(wrapped(UPDATES_HELP, width, theme::INK_400));
    // A view that carries no version - an old server's answer, or a hand-written one - shows no
    // `Version` line at all, rather than one with nothing after it.
    let version = format::safe(&form.version);
    if !version.is_empty() {
        lines.push(muted(&format!("  Version {version}")));
    }
    if let Some(found) = &form.available {
        lines.push(Line::from(Span::styled(
            format!("  Version {} is available.", format::safe(&found.version)),
            Style::new().fg(theme::INK_300),
        )));
        lines.push(Line::from(Span::styled(
            format!("  {}", format::safe(&found.url)),
            Style::new().fg(theme::INK_300),
        )));
    }
    lines.push(Line::default());
    if on(UpdatesRow::Save) {
        *cursor_line = lines.len();
    }
    lines.push(save_row(on(UpdatesRow::Save), screen.saving()));
}

/// The arguments field: one argument a line, the first beside the label and the rest under it. Each
/// line is drawn through `display_safe`, but the one with the caret while it is being edited, which is
/// drawn as it is (control characters aside) so the caret is where the next character lands. Also
/// answers which of the lines has the caret.
fn argument_lines(
    input: &Input,
    on_row: bool,
    editing: bool,
    invalid: bool,
    room: usize,
) -> (Vec<Line<'static>>, usize) {
    let style = Style::new().fg(if invalid {
        theme::RED_500
    } else {
        theme::INK_300
    });
    let caret = on_row && editing;
    // The caret as a line and a column of that line, both counted in characters.
    let at = input.cursor.min(input.text.chars().count());
    let before: String = input.text.chars().take(at).collect();
    let caret_line = before.matches('\n').count();
    let caret_column = before
        .rsplit('\n')
        .next()
        .map_or(0, |line| line.chars().count());
    let mut lines = Vec::new();
    for (index, text) in input.text.split('\n').enumerate() {
        let mut spans = if index == 0 {
            label("Player arguments", on_row)
        } else {
            label("", false)
        };
        let line = Input {
            text: text.to_string(),
            cursor: if index == caret_line { caret_column } else { 0 },
        };
        spans.extend(value_spans(
            &line,
            caret && index == caret_line,
            style,
            room,
        ));
        lines.push(Line::from(spans));
    }
    (lines, caret_line)
}

/// A privacy switch: drawn off, with the reason beside it, while an override keeps it off.
fn privacy_switch(
    screen: &SettingsScreen,
    text: &str,
    row: PrivacyRow,
    on: bool,
    on_row: bool,
) -> Line<'static> {
    let form = &screen.privacy;
    if !form.forced(row) {
        return switch(text, on, on_row);
    }
    let mut line = switch(text, false, on_row);
    line.spans.push(Span::styled(
        format!("  {}", form.forced_reason(row)),
        Style::new().fg(theme::INK_400),
    ));
    line
}

/// The privacy section: the discovery switches, the network interface and the blocklist.
fn privacy_lines(
    lines: &mut Vec<Line<'static>>,
    screen: &SettingsScreen,
    width: usize,
    room: usize,
    cursor_line: &mut usize,
) {
    let form = &screen.privacy;
    let fields = screen.focus == Focus::Fields;
    let editing = screen.editing;
    let at = form.current();
    let on = |row: PrivacyRow| fields && at == row;
    let mut mark = |lines: &Vec<Line<'static>>, row: PrivacyRow| {
        if at == row {
            *cursor_line = lines.len();
        }
    };

    mark(lines, PrivacyRow::Dht);
    lines.push(privacy_switch(
        screen,
        "DHT",
        PrivacyRow::Dht,
        form.dht,
        on(PrivacyRow::Dht),
    ));
    mark(lines, PrivacyRow::Pex);
    lines.push(privacy_switch(
        screen,
        "Peer exchange",
        PrivacyRow::Pex,
        form.pex,
        on(PrivacyRow::Pex),
    ));
    mark(lines, PrivacyRow::Lsd);
    lines.push(privacy_switch(
        screen,
        "Local peer discovery",
        PrivacyRow::Lsd,
        form.lsd,
        on(PrivacyRow::Lsd),
    ));
    lines.push(Line::default());
    mark(lines, PrivacyRow::Interface);
    let interface = match &form.interface {
        None => "Any".to_string(),
        Some(name) => format::safe(name),
    };
    lines.push(choice_row(
        "Network interface",
        &interface,
        on(PrivacyRow::Interface),
    ));
    lines.extend(wrapped(INTERFACE_HELP, width, theme::INK_400));
    if form.interface_up == Some(false)
        && let Some(name) = &form.saved_interface
    {
        lines.extend(wrapped(
            &fbtt_core::interfaces::waiting_for(name),
            width,
            theme::AMBER_500,
        ));
    }
    lines.push(Line::default());
    lines.push(heading("Blocklist"));
    mark(lines, PrivacyRow::Blocklist);
    lines.push(field(
        "File or web address",
        &form.blocklist,
        on(PrivacyRow::Blocklist),
        editing,
        form.invalid == Some(PrivacyRow::Blocklist),
        room,
    ));
    mark(lines, PrivacyRow::UpdateNow);
    let style = if on(PrivacyRow::UpdateNow) {
        Style::new().fg(theme::INK_950).bg(theme::INK_50)
    } else {
        Style::new().fg(theme::VIOLET_400)
    };
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(" Update now ", style),
    ]));
    let state = &form.state;
    if state.updated_unix.is_some() || state.ranges > 0 {
        let mut text = format!(
            "  {} ranges blocked   {} lines skipped",
            state.ranges, state.skipped
        );
        if let Some(at) = state.updated_unix {
            text.push_str("   ");
            text.push_str(&utc_minute(at));
        }
        lines.push(muted(&text));
    }
    if let Some(text) = &state.problem {
        lines.push(problem(text));
    }
    lines.push(Line::default());
    mark(lines, PrivacyRow::Save);
    lines.push(save_row(on(PrivacyRow::Save), screen.saving()));
}

/// Seconds since the Unix epoch as `YYYY-MM-DD HH:MM UTC`. The terminal client has no time zone
/// database, so the time is said in UTC rather than guessed in a local zone.
fn utc_minute(unix: u64) -> String {
    let days = i64::try_from(unix / 86_400).unwrap_or(i64::MAX / 2);
    let minute_of_day = (unix % 86_400) / 60;
    // Howard Hinnant's days-to-civil: exact for every day after the epoch.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        minute_of_day / 60,
        minute_of_day % 60
    )
}

#[cfg(test)]
mod tests {
    use super::utc_minute;

    #[test]
    fn utc_minute_names_the_day_and_minute() {
        assert_eq!(utc_minute(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc_minute(951_782_400), "2000-02-29 00:00 UTC");
        assert_eq!(utc_minute(1_764_590_400 + 59), "2025-12-01 12:00 UTC");
        assert_eq!(utc_minute(4_102_444_799), "2099-12-31 23:59 UTC");
        // The largest value a server could send does not panic.
        let _ = utc_minute(u64::MAX);
    }
}
