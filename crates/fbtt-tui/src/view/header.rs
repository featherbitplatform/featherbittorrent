//! The lines above the table: what this is, what is running the torrents, and what is
//! moving right now.

use std::sync::Arc;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use fbtt_core::{Connection, LinkState, SettingsState, Snapshot};

use crate::format;
use crate::graphics::{LogoSize, LogoView, Placement};
use crate::theme;

/// What the program calls itself, which is also the name of the binary.
const APP_NAME: &str = "featherbittorrent";

/// The title and its version, for the first line of the full view.
fn title_line() -> Line<'static> {
    Line::from(vec![
        title_span(),
        Span::styled(
            format!(" {}", env!("CARGO_PKG_VERSION")),
            Style::new().fg(theme::INK_400),
        ),
    ])
}

/// The title on its own, for the single line the minimal view has room for.
fn title_span() -> Span<'static> {
    Span::styled(
        APP_NAME,
        Style::new().fg(theme::INK_50).add_modifier(Modifier::BOLD),
    )
}

/// What is running the torrents: the engine in this process, or a server reached over the network with
/// milestone 2. The name came from that server, so it goes through `safe`.
///
/// A server's line also says which of the three things its link is doing, because the numbers under it are
/// worth different amounts depending on the answer: a table behind a held link is current, one behind a
/// link still dialling may not have arrived yet, and one behind a lost link is whatever was last good
/// while the client keeps trying. A person who cannot tell those apart reads a frozen figure as a slow one.
fn connection_line(snap: &Snapshot) -> Line<'static> {
    let mut line = link_line(snap);
    // A proxy that cannot be reached is said here, in the error colour, whatever the link to the
    // server is doing: nothing is moving through it, which is worth more than the name of the server.
    // The reason came from the engine or a server, so it is drawn through `safe`.
    if let Some(headline) = snap.proxy.headline() {
        line.spans.push(Span::raw("  "));
        line.spans.push(Span::styled(
            format::safe(&headline),
            Style::new().fg(theme::RED_500),
        ));
        line.spans
            .push(Span::styled("  S: Proxy", Style::new().fg(theme::INK_400)));
    }
    // The alternative limits, when they are in force, are said after the proxy: the header is
    // where the engine's state is read, and a narrow terminal keeps the error the person has to
    // act on. The state comes from the snapshot and never from a guess.
    if snap.alt_speed == Some(true) {
        line.spans.push(Span::raw("  "));
        line.spans.push(Span::styled(
            "Alternative limits on",
            Style::new().fg(theme::VIOLET_400),
        ));
    }
    line
}

/// The connection line without the proxy: which engine or server, and how its link stands.
fn link_line(snap: &Snapshot) -> Line<'static> {
    let muted = Style::new().fg(theme::INK_400);
    match snap.connection {
        Connection::Local => Line::from(vec![
            Span::styled("connected to ", muted),
            Span::styled("Local", Style::new().fg(theme::CYAN_400)),
        ]),
        Connection::Remote {
            ref name,
            secure,
            ref auth,
            state,
        } => {
            let scheme = if secure { "https" } else { "http" };
            // The method is the server's own word for how this client signs in, already fit to draw.
            let identity = format!(" ({scheme} · {})", format::safe(auth));
            let name = format::safe(name);
            match state {
                // The brief's words for this state, kept exactly: `connecting...`. They lead because the
                // state is the reason the numbers under this line are uncertain, and the name stays where
                // the connected line puts it - which server is still worth knowing while its link is up in
                // the air, and the two lines put the name in nearly the same column.
                LinkState::Connecting => Line::from(vec![
                    Span::styled("connecting... ", muted),
                    Span::styled(name, Style::new().fg(theme::CYAN_400)),
                    Span::styled(identity, muted),
                ]),
                LinkState::Connected => Line::from(vec![
                    Span::styled("connected to ", muted),
                    Span::styled(name, Style::new().fg(theme::CYAN_400)),
                    Span::styled(identity, muted),
                ]),
                // The amber is the only colour on the screen that means "this is not working", so it goes
                // on the fact rather than on the name: what changed is the link, not the server.
                LinkState::Lost { retry_in_secs } => Line::from(vec![
                    Span::styled(
                        format!("connection lost, retrying in {retry_in_secs}s"),
                        Style::new().fg(theme::AMBER_500),
                    ),
                    Span::styled(format!(" · {name}{identity}"), muted),
                ]),
            }
        }
    }
}

/// The total rates: the arrow and its unit muted, the number itself strong, so the eye
/// lands on the figure and not on the decoration around it.
fn rate_spans(snap: &Snapshot) -> Vec<Span<'static>> {
    let muted = Style::new().fg(theme::INK_400);
    let strong = Style::new().fg(theme::INK_50);
    vec![
        Span::styled("↓ ", muted),
        Span::styled(format::rate(snap.totals.down_rate), strong),
        Span::styled("  ↑ ", muted),
        Span::styled(format::rate(snap.totals.up_rate), strong),
    ]
}

/// The word the header shows while the loaded settings know a newer release: the marker is the
/// header's whole news about it, and the Settings section's notice is the rest.
const UPDATE_MARKER: &str = "update";
/// The cells the marker takes: the two-cell gap before it and the word itself.
const UPDATE_MARKER_CELLS: usize = 8;

/// Whether the loaded settings know a newer release: `updates.available` is set. A server from
/// before the check answers without the section, and nothing is shown for it.
fn update_known(snap: &Snapshot) -> bool {
    matches!(
        &snap.settings,
        SettingsState::Loaded(view)
            if view.updates.as_ref().is_some_and(|updates| updates.available.is_some())
    )
}

/// `line` with the update marker appended: the word `update` in the stalled colour, two cells
/// after the line's own text, when the settings know a newer release and the marker fits in
/// `width` cells. The marker is the last thing on the header's last line, so a narrow terminal
/// costs it first: the version and the rates sit before it or on another line and keep their
/// place, and the marker is dropped whole rather than cut in half. Nothing is shown otherwise.
fn with_update_marker(line: Line<'static>, snap: &Snapshot, width: u16) -> Line<'static> {
    if !update_known(snap) || line.width().saturating_add(UPDATE_MARKER_CELLS) > usize::from(width)
    {
        return line;
    }
    let mut line = line;
    line.spans.push(Span::raw("  "));
    line.spans.push(Span::styled(
        UPDATE_MARKER,
        Style::new().fg(theme::AMBER_500),
    ));
    line
}

/// The rates, plus how many DHT nodes are known and how many torrents the library holds.
/// A host with no DHT running gets no node count rather than a count of nothing. The update
/// marker, when the settings know one and there is room, is the last thing on this line.
fn totals_line(snap: &Snapshot, width: u16) -> Line<'static> {
    let muted = Style::new().fg(theme::INK_400);
    let mut spans = rate_spans(snap);
    let counts = match snap.totals.dht_nodes {
        Some(nodes) => format!("  DHT {nodes} nodes · {} torrents", snap.torrents.len()),
        None => format!("  {} torrents", snap.torrents.len()),
    };
    spans.push(Span::styled(counts, muted));
    with_update_marker(Line::from(spans), snap, width)
}

/// The full view's header: the design's three lines on a tall terminal, and on a short one
/// whatever of them still matters. A single line carries the name and the rates, because what
/// is moving says more than the words around it; two lines drop the connection, which nobody
/// changes from this screen.
///
/// With a small mark the terminal can draw, the mark takes the header's left - its columns
/// plus one blank one - and the three lines stand in what is left (decision 12). A header
/// shorter than three rows, or a terminal with no mark, draws exactly what it always did:
/// the text title.
///
/// The mark's placement is what comes back: the cells the view draws are the ones the
/// binary's placer writes the image over, and only this function knows which cells those are.
pub(crate) fn draw(
    frame: &mut Frame,
    area: Rect,
    snap: &Snapshot,
    logos: LogoView<'_>,
) -> Option<Placement> {
    // The mark's rect, when there is one to place: a three-row header, a prepared mark, and
    // room for it plus its blank column.
    let logo_rect = logos
        .logos
        .and_then(|logos| logos.small.as_ref())
        .filter(|_| area.height >= 3)
        .filter(|prepared| u32::from(prepared.dims.cols) + 1 < u32::from(area.width))
        .map(|prepared| Rect::new(area.x, area.y, prepared.dims.cols, 3));

    let lines: Vec<Line<'static>> = match (area.height, logo_rect) {
        (0, _) => return None,
        (1, _) => vec![fallback_line(snap, area.width)],
        (2, _) => vec![title_line(), totals_line(snap, area.width)],
        (_, Some(rect)) => {
            // The lines stand in the rest of the header, where their first column is what the
            // mark's blank column leaves behind.
            let rest = Rect::new(rect.right() + 1, area.y, area.right() - rect.right() - 1, 3);
            let lines = vec![
                title_line(),
                connection_line(snap),
                totals_line(snap, rest.width),
            ];
            frame.render_widget(Paragraph::new(lines), rest);
            let small = logos
                .logos
                .expect("a rect came from a prepared mark")
                .small
                .as_ref()
                .expect("the same mark")
                .clone();
            return Some(Placement {
                size: LogoSize::Small,
                rect,
                dims: small.dims,
                prepared: Some(Arc::new(small)),
            });
        }
        _ => vec![
            title_line(),
            connection_line(snap),
            totals_line(snap, area.width),
        ],
    };
    frame.render_widget(Paragraph::new(lines), area);
    None
}

/// The name and the rates on one line: the header both views fall back to. The update marker,
/// when the settings know one and there is room, is the last thing on it.
fn fallback_line(snap: &Snapshot, width: u16) -> Line<'static> {
    let mut spans = vec![title_span(), Span::raw("  ")];
    spans.extend(rate_spans(snap));
    with_update_marker(Line::from(spans), snap, width)
}

/// Below this many columns the minimal view drops its own title, because the rates are the
/// reason a person put a terminal in that corner and the name is what gets cut in half.
const MINIMAL_TITLE_WIDTH: u16 = 26;

/// The minimal view's header: one line, with the name left out where it would not fit. The update
/// marker, when the settings know one and there is room, is the last thing on it.
pub(crate) fn draw_minimal(frame: &mut Frame, area: Rect, snap: &Snapshot) {
    let line = if area.width >= MINIMAL_TITLE_WIDTH {
        fallback_line(snap, area.width)
    } else {
        Line::from(rate_spans(snap))
    };
    frame.render_widget(Paragraph::new(line), area);
}
