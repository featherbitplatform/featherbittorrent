# The web UI in the full build

The full build of featherbittorrent serves a web UI in the browser beside the API. `serve` answers the
page on the API's own origin, so a browser pointed at the server's address signs in, sees the live torrent
table, and can pause, resume, remove and add torrents the way the TUI does. The headless build carries no
front end and answers no page: it is the build a server that only the TUI drives wants.

![The web UI: the torrent list with state filters on the left and the files of the selected torrent below](images/web-ui.png)

*The films in this sample library are Blender open movies, released by the Blender Foundation under Creative Commons licences that let anyone download and share them (see [Blender Studio's films](https://studio.blender.org/films/)). The other entries are Linux installation images, which are free to share as well.*

`featherbittorrent --version` says which build you have: `featherbittorrent <version> (full)` carries the
web UI, `featherbittorrent <version> (headless)` does not. A headless build that finds `server.web_ui` set
in its config logs one line and ignores it, because there is nothing to serve.

## The off switch

A full build serves the web UI by default. To turn it off for a run, set `server.web_ui: false` in
`config.yaml`, or set the environment variable `FBTT_WEB_UI` to one of the off words: `0`, `false`, `off`
or `no`. The environment wins over the file, and the on words (`1`, `true`, `on`, `yes`) work the other
way, so an environment set to `1` keeps the UI on even when the config says `false`. A value the switch
does not understand is treated as no answer, and the config is in charge.

## Browser sign-in

The browser signs in with a user name and password, the same accounts the TUI's password method uses
([docs/server.md](server.md)). A good sign-in answers with an `HttpOnly` cookie named `fbtt_session`
(`SameSite=Strict`, `Path=/`, a 7-day `Max-Age`) and a CSRF token the page sends back as `X-CSRF-Token` on
every state-changing request. The cookie never leaves the browser, and a request that changes something
without its CSRF token is refused. Sign out revokes the session and clears the cookie.

The cookie's `Secure` flag follows `server.cookie_secure` in `config.yaml`:

- `auto` (the default): the cookie is `Secure` only when the request arrived over https, which behind a
  proxy means when the proxy sends `X-Forwarded-Proto: https` (or `Forwarded: ...proto=https`).
- `always`: the cookie is `Secure` whatever the request says.

A proxy that terminates TLS but does not send `X-Forwarded-Proto` leaves the server believing the request
came over plain http, and under `auto` the cookie is then issued without `Secure`. That is not a sign-in
loop, because a browser sends a non-`Secure` cookie over https too; the cost is that the token is then
free to travel over plain http to this host as well, where anyone who can see that hop can read it.
Behind such a proxy, set `server.cookie_secure: always` so the cookie carries `Secure` whatever the
request says and the token travels on https alone.

The session behind the cookie is the server's own, and it outlives nothing the cookie promises: the
server forgets it after an hour without use (`SESSION_TTL` in `crates/fbtt-server/src/auth/sessions.rs`)
and on every restart, whatever the cookie's 7-day `Max-Age` says. A page that arrives with a cookie
whose session has gone simply asks for the password again.

## Where to serve it

Browsers do not scope cookies by port: two sites on the same host name but different ports share a cookie.
A server that runs the web UI on a port of its own on a host that also runs another application is telling
that other application the name of a cookie it can read, because the browser hands both of them the
`fbtt_session` cookie for that host. Serve the web UI on a host name of its own (its own domain, or a
subdomain), not on another application's host name, so the cookie belongs to one thing only.

## Behind the gateway

The web UI signs in at the server, so a gateway that stands in front of it must not put a credential of
its own in the way. The gateway-only setup in [docs/reverse-proxy.md](reverse-proxy.md) (its setup 3) is
the one for the browser: `server.auth.enabled` off, the server reachable only through the gateway, and
`server.allowed_hosts` holding the name the gateway rewrites the request to and the browser-facing
domain.

Setup 1 in that guide, a gateway that does TLS and rate limits and asks nothing of its own, serves the
web UI too: the page, its sign-in and its API calls all pass a gateway that authenticates nobody, and
the sign-in goes on answering at the server. The gateway rewrites `Host`, so the browser-facing domain
has to be in `server.allowed_hosts`. A browser that reaches the server at the server's own name, with
no rewriting proxy between, needs nothing listed: the sign-in and the cookie's changes accept an
`Origin` naming the very name the request arrived at, and with logins on that is safe because the
credential for a session is the password, not the name.

Setup 2 does not serve the web UI in this release. Its `/api/*` policy opens only to a gateway API key
or a bearer token, and the page sends neither, so every call the page makes, its own sign-in included,
is answered `401` at the gateway. For the browser that means setup 1 or setup 3.

A gateway that forwards its own `Authorization` header to featherbittorrent must run with
featherbittorrent's logins off. The server reads any `Authorization` header as its own credential, so a
gateway that sends the browser's bearer token onward would have the server try to check it as a login
and fail; the gateway-only setup is the one where the two do not collide. Setups 1 and 2 keep the TUI's
bearer and device-key logins working through the gateway. The web UI never signs in at the gateway:
where it is served, in setups 1 and 3, it signs in at the server.

## In the desktop app

The desktop app shows this same page, from its own bundle rather than from a server, in a native window: the
same React code and the same API client, with the desktop-only parts drawn onto it (its own title bar with
the instance switcher, the desktop settings, the editable shortcut list, the instance picker on the Add page)
loaded only when the page is running inside that window. A browser loads the same files and shows none of
them, and none of them costs it a byte more.

What the page does through the API it does the same way there. Only how it reaches the API differs, and only
in the credential. For `This computer`, the engine the app runs itself, the window calls a loopback address
with a secret made when the app launched. For an instance on another machine it signs in with a user name and
a password and keeps the bearer token that answers in memory: no cookie, no `X-CSRF-Token`, nothing written to
browser storage, so the cookie rules above do not apply to it and the session ends when the app closes.

A remote server has to allow that in two ways: its logins on, and the desktop app's origin in
`server.cors_origins`. A webview sends the origin of its own page on every call it makes to another address,
and the desktop app's is `tauri://localhost` on macOS and Linux and `http://tauri.localhost` on Windows. A
server with logins off answers those calls `403`, because with nobody signed in the name a request carries and
the origin it carries are the only credentials that server has. [docs/desktop.md](desktop.md) has both rules,
and what the app shows when a connection is refused for its origin.

`Serve the web UI` in the desktop app's settings puts this page on an address of its own for other machines,
where a phone signs in with the cookie session described above, while the app itself keeps using its private
loopback address. Video plays through the system's own webview, so where that webview cannot play a codec the
player shows the same `This browser cannot play` line and `Download` button it shows in a browser. In the
app, `Download` opens the system's save dialog and the app writes the file where you choose; the window
stays on the app.

## Playing media

The web UI plays video files in the browser, with no media player to install. Files that show a
`Play` button in the Files tab are those whose path ends with `.mkv`, `.mp4`, `.m4v`, `.webm` or
`.mov` (case-insensitive); padding files have no `Play` button. Pressing the button opens the
player modal and starts playback immediately; a torrent's pieces can still be downloading when
playback begins.

Pressing `Play` also puts that file first: it goes to High priority and its pieces download in order, so
playback can start sooner, while the torrent's other files keep their priorities; the `Priority` column
of the Files tab shows it, and changing it there changes it back.

Playing an unfinished file of a paused torrent asks first, because a paused torrent downloads
nothing and the player can only show the part that is already here. The answers are to resume the
download and play, to play what is already there, or to cancel.

A torrent that holds at least one file the player can open also has a `Play` button on its own row
in the list, before its name; on a phone, it is the first button in the toolbar of the torrent's
own view. Pressing it plays that torrent without selecting it, so the detail pane stays where it
was. A torrent with several playable files asks which one first, in a `Choose a file to play`
dialog that lists them in file order with each file's size and how much of it is done; choosing one
opens the player on it. The button appears once the torrent has its metadata, because until then
the server has no file list to read.

### How a file is played

The player tries one of three ways in the order listed below:

1. **Native**: a WebM file whose video track is VP8 or VP9, when the browser also reports it can
   play WebM video. The player does not show its own menus or draw its own controls; the browser's
   built-in controls are on screen.

2. **Remuxed**: every other file whose video the browser can play. The server repackages its
   tracks, and the player's own controls, menus and keys are used.

3. **Unplayable**: when the browser cannot play any codec of the video track, the player shows the
   sentence `This browser cannot play <codec> video.`, naming the video track's codec, and a
   `Download` button. A video-container file with no video track at all (for example an
   audio-only `.mkv`) is not played either: the player shows `This file has no video track to
   play.` and the same `Download` button. Audio files such as `.mp3` and `.flac` get no `Play`
   button.

### Controls

The remuxed player shows the following controls by their exact labels:

- `Seek`: a range input that moves the playhead to any point in the file. While you drag it, it
  shows where you are going, and the playhead moves once, when you let go.
- `Play` and `Pause`: a toggle that starts and stops playback.
- `Back 5 seconds` and `Forward 5 seconds`: icon buttons that move the playhead 5 seconds back and
  forward.
- `Mute` and `Unmute`: an icon button that toggles the audio on and off.
- `Volume`: a slider that sets the volume from quietest to loudest.
- `Audio`: a menu that lists the audio tracks; a track the browser will not play is listed
  disabled with the suffix `: not playable here`.
- `Subtitles`: a menu that lists the available subtitles; `Off` turns subtitles off, and image
  subtitles appear disabled with the text `<name>: Image subtitles cannot be shown here.`
- `Fullscreen`: an icon button that toggles fullscreen mode. On an iPhone, which has no
  fullscreen for the page, it opens the video in the browser's own fullscreen player; there, the
  player's own subtitles and menus are not shown. Before the video has loaded, the iPhone
  refuses it and the button does nothing.
- `Close player`: a button that closes the modal and stops playback.

`Audio` appears whenever the file has at least one audio track. `Subtitles` always appears and
always includes `Off`.

In fullscreen the title and the controls fade out after three seconds of playback with no input,
and come back on a pointer move, a pointer press or any key. They stay while the video is paused,
while a menu is open and while the pointer is over them. When they are hidden, `Enter` only brings
them back: the control that has focus is not activated. With a file the browser plays on its own,
the browser hides its own controls and only the title is ours to hide: it fades out and comes back
the same way.

### Keys

`Space` or `k` toggles play and pause; `ArrowLeft` or `ArrowRight` moves the playhead 5 seconds
back or forward; `ArrowUp` or `ArrowDown` changes the volume by 0.1; `m` toggles mute; `a` selects
the next playable audio track; `c` cycles through subtitles including `Off`; `f` toggles
fullscreen; `Escape` closes the player.

Play and pause, the arrow-key seek, `a` and `c` work only for a remuxed file; the volume keys,
`m` and `f` also work for a native file.

While an input, such as the `Seek` or `Volume` slider, has focus, the arrows still do work: they
seek, change the volume, or move the focus between the controls. `Escape` still closes the player
from any control. While the `Audio` or `Subtitles` menu is open, the keys are the
menu's: the arrows move through its choices, `Enter` or `Space` picks one, and `Escape` closes
only the menu, not the player. A press outside an open menu closes it too. For a native file, the
browser's own controls keep `Space` and the arrow keys when they have focus.

With a TV remote or the keyboard, the arrows walk the controls once one of them has the focus:
left and right move along the controls row, and left on the first control reaches the `Seek` bar;
up moves to the `Seek` bar and then to `Close player`; down comes back to the row. `Enter` or OK
presses the focused control. Left and right on the `Seek` bar seek five seconds per press, and up
and down on the `Volume` slider change the volume, as they always did. Every control shows a focus
ring when it has the focus.

The arrows walk the controls only while the page is in key navigation. A TV remote, which never
presses a pointer, is in that mode from its first press, and `Tab` brings the page back to it. A
mouse click takes the arrows out of it: with a mouse the arrows stay the seek and volume shortcuts
above, also right after clicking a control.

### Remembered position

For a remuxed file, the position is saved every 5 seconds and when the player closes, once
playback is at least 10 seconds into the file. It is cleared when the position is within 30
seconds of the end of the file. When you reopen the file, playback starts at the saved position,
provided it is before the end of the file or the file's length is unknown.

### Waiting and errors

- `Waiting for data...`: the part of the file you are watching has not arrived, the server is
  busy or the connection dropped; the player retries by itself.

- `Playback failed.`: the engine could not continue; changing the audio track restarts playback.

### Known limits

Seeking into the last part of a file that has no cue index (a live recording, for example) can give
an empty stream, so the player shows `Waiting for data...` there.

## File priorities

The Files tab has a `Priority` column. Each row's priority is a select with `skip`, `low`, `normal`
and `high`. `skip` means the file is not downloaded.

## Torrent actions

The `More` menu beside Pause and Remove holds the less common actions for the selected torrent:

- `Move up`, `Move down`, `Move to top` and `Move to bottom` change the torrent's place in the queue.
  They show only for a torrent the queue manages; a torrent that is not in the queue has no place to
  move.
- `Recheck` checks the files on disk against the torrent again.
- `Reannounce` asks the trackers for peers now.
- `Limits...` opens a dialog with a download limit and an upload limit in KiB/s. Both limits are set
  together, and 0 means unlimited.
- `Move files...` opens a folder picker and moves the torrent's files into the folder you choose. A
  move never overwrites: if the destination already holds a file of the same name, the server refuses
  the move and the page shows its reason. `Moving...` shows beside the menu while a move runs.

A refusal from `Limits...` is shown inside the Limits dialog. A refusal from the other actions, or from a
move, is shown in the page's banner, and on a phone also in the torrent's full-screen view, under its
actions. Either way it is the server's own words. The next action the server accepts clears it.

From the keyboard, `↓`, `Enter` or `Space` on `More` opens the menu, the arrows, `Home` and `End` move
through it, and `Escape` closes it. `Tab` leaves the menu and closes it, as does moving the focus
anywhere else.

## New folder

The folder picker, used when adding a torrent and when moving files, has a `New folder` button. It asks
for a `Folder name` and makes that folder inside the folder you have selected, then lists it. It never
creates parent folders, and a name that already exists is refused. The server also refuses these names:

- an empty name, `.` and `..`;
- a name with a slash or a backslash;
- a name with one of `<`, `>`, `:`, `"`, `|`, `?` or `*`;
- a name that starts with a dot;
- a name with control or invisible characters, or with leading, trailing or repeated spaces;
- a name that ends in a dot or a space;
- a Windows device name such as `CON`, `NUL`, `COM1` or `LPT1`, with or without an extension;
- a name over 255 bytes.

## Settings

The `Settings` button in the header opens the Settings page; `Back to torrents` stays at the top of it and
returns to the list, and so does the browser's back button or a phone's back gesture.

The page shows one section at a time. A list of sections is on the left, in groups: `Torrents` (Downloads, Speed, Proxy, Seeding, Connection, Privacy, Advanced, Updates),
`Access` (Devices, Keyboard shortcuts) and, in the desktop app only, `This app` (Window, Serve the web UI,
Instances). Pick a section with a click, `Enter` or `Space` and its heading is focused; the arrow keys (`Home` and
`End` go to the first and last) move through the list and open each section as they go, but keep the focus
on the list, so you can keep going. A section that is not built yet is not listed. The page opens on the
last section you used, and on Downloads the first time. On a phone the list becomes a `Jump to` menu at the top.

Each section has its own `Save`. If you leave a section that holds changes (by picking another section,
pressing `Back to torrents`, pressing the header's button that asks for the torrent list back, using the
browser's back button or closing the tab), the page asks `You have unsaved changes in <Section>.`:
`Save changes` saves them and goes on, `Discard changes` drops them, and `Escape` closes the question and
keeps you where you were.

### Downloads

The section has the settings that say what happens to a torrent once it is added: `Default folder` (where
finished files go), `Unfinished folder` (a folder a torrent works in until it is whole, switched on with `Use
an unfinished folder`), `Start torrents paused`, `Watch folder` (a folder whose `.torrent` files are picked
up as they land, switched on with `Use a watch folder`) and `Run a program on completion`. Each folder is
chosen with the same folder picker as the Add dialog, on the folders the server allows, so there is no box to
type a path into. `Save` writes the section to the server's `config.yaml`; when the server refuses it (the
unfinished folder is the same as the default folder, a folder outside the allowed ones) the reason is shown
under the form and everything you typed is kept. A watch folder or a program the server could not use shows
the server's reason under its field.

The program is the one setting a browser cannot change. On a server it is read only from `config.yaml`, so
the page shows the configured path (or `None`) with `Set in the server's config file` and has no field for
it. Only the desktop app's `This computer` view, which talks to its own engine with the secret it started
it with, can name the program, and there it is a text field. A save sends the program only when you changed
it. The program is started with the torrent's name and folder as two separate arguments and is not waited
for.

The Add dialog starts from the same section: `Start paused` is ticked when `Start torrents paused` is on,
and the folder tree starts in the `Default folder`; you can still change both for one torrent. On a server
older than the settings routes the dialog keeps its earlier start (unticked, and the first folder the server
allows).

### Speed

The five speed settings are `Download limit KiB/s` and `Upload limit KiB/s`, then, under `Queue`, `Active
downloads`, `Active seeds` and `Active total`. The rates are in KiB/s, and 0 or an empty field means
unlimited. `Save` applies them to the running server and writes them to the server's `config.yaml`, so they
are there again the next time it starts. While the alternative limits are on, the two rates are written to
`config.yaml` but the engine stays under the alternative pair until the limits are switched off; the queue
counts apply at once either way. A server older than this page answers without a settings route: the
section then says `This server is too old to change its settings here. Update it to change them.` and
still saves the same five numbers through the engine's own routes.

Under `Queue`, a server that has them carries a second pair of limits, under `Alternative limits`:
`Alternative download limit KiB/s` and `Alternative upload limit KiB/s`, in KiB/s with 0 or an empty field
meaning unlimited. Under `Schedule`, `Switch on a schedule` decides whether the window below it moves the
switch on its own, and the window is `From` and `To` (times of day, `HH:MM`) and the seven day checkboxes,
`Mon` to `Sun`. The times are the local time of the machine the engine runs on, and a window that ends
before it starts belongs to the day it starts on; equal times cover the whole listed day. `Save` sends only
what changed: the speed request when the normal half changed, the alternative request when the alternative
half changed, the speed request first when both changed. A `From` or `To` that is not a time from 00:00 to 23:59 is refused
in the form with `Write the time as HH:MM, from 00:00 to 23:59.`, and a schedule with no day checked with
`Choose at least one day.`, with nothing sent. The switch itself is not in the form: it is the
header's `Use alternative limits` button, which shows `Alternative limits on` while the alternative pair is
in force, and it is re-read every 60 seconds and after a click. A server without the alternative limits has
no `Alternative limits` and no `Schedule` block, and no toggle in the header; saving Speed works as before.

### Proxy

`Proxy type` is `None`, `HTTP` or `SOCKS5`. With a proxy, `Host`, `Port`, an optional `User name` and `Password` follow; with `None`
they are hidden and `Save` removes the proxy. While a proxy is set, every connection goes through it, so incoming connections,
port forwarding and local peer discovery are off, and an HTTP proxy also turns off the DHT, uTP and UDP trackers; the section says
so under the fields. `Save` switches the running engine to the new setting at once and writes it to the server's `config.yaml`.

The password is never shown or filled in. When one is stored the field says `saved`; leave it alone to keep it, type to replace it,
or press `Clear password` to remove it. The server keeps a stored password only for the same host and port, so after you edit
either one the field asks `Enter the password again when the proxy's host or port changes.` and `Save` stays off until you type
the password or choose `Clear password`. Changing only the type or the user name keeps `saved`. Where there is no system
keychain the section adds `This system has no keychain, so the proxy password is kept in config.yaml.`

A proxy that cannot be reached, or that refuses the login, is said at the top of the section (`Can't reach the proxy`, with the
reason) and in a button in the header of the torrent list that opens this section. `This proxy does not relay UDP, so the DHT and
UDP trackers are off` is shown when the proxy answers TCP only. When the server refuses a change, its reason is shown under the
form and what you typed is kept. On an engine bound to a network interface that cannot take the new proxy yet, the save is
kept: the section shows the server's line (`Saved, but ...`), the form shows what was saved, and nothing is sent until the
engine can apply it. A server older than the proxy setting says `This server is too old to change its settings
here. Update it to change them.`

### Seeding

`Stop seeding at ratio` is the share ratio at which a torrent stops seeding: a plain number from 0 to 9999, or an empty
field for no limit. `Stop seeding after minutes` is the seeding time in minutes at which a torrent stops seeding: a
whole number from 1 to 525600, or an empty field for no limit. `0` is not no limit for either one. `When a limit is
reached` says what happens: `Pause the torrent`, the engine pauses the torrent and nothing else is done, or `Remove the
torrent, keep its files`, the torrent is removed and its files are kept. The line under the fields says
`Limits apply to queued torrents, not to ones you started by force.`: Limits apply to torrents the queue manages. A torrent you start by force, or resume by hand after a limit paused it, seeds on past the limit. `Save` applies the limits to the running engine and writes them to the server's `config.yaml`, so the next run
starts under the same limits.

A field that is not a plain number is refused in the form, with nothing sent and the typed text kept: `The ratio must be
a number from 0 to 9999.` and `The seeding time must be from 1 to 525600 minutes.` A refusal the server gives is shown
under the form with the server's own words and what you typed is kept. A server older than the seeding setting says
`This server is too old to change its settings here. Update it to change them.`

### Connection

`Listening port` is the port the engine listens on for incoming peers, a number from 1 to 65535. With `Use a random port on each
start` on, each start draws a port from 49152 to 65535 instead and the field keeps the port you wrote; turning it on takes effect at
the next start, turning it off moves the engine to `Listening port` at once. When the engine listens on another port than the one
saved, the section says `Port in use now: <N>` under the field. `Forward the port with UPnP` and `Forward the port with NAT-PMP`
ask the router to forward that port. `Maximum connections` is the number of peers across all torrents, from 2 to 10000, and
`Maximum connections per torrent` the number for one torrent, from 1 to the maximum. `Encryption` is `Preferred` (try an encrypted
connection and fall back to a plain one), `Forced` (encrypted connections only) or `Disabled`. While a proxy is set the section
says `While a proxy is set, incoming connections and port forwarding are off.`, and they stay off whatever the switches say.

`Save` applies the section to the running engine without a restart and writes it to the server's `config.yaml`. A number that is
not a plain whole number in its range is refused in the form with nothing sent: `The port must be a number from 1 to 65535.`,
`Maximum connections must be from 2 to 10000.` or `Connections per torrent must be from 1 to the maximum connections.` A port
the engine cannot listen on is refused by the server with `Can't listen on port <N>: <reason>`, and the engine keeps the port it
had. A refusal the server gives is shown under the form with the server's own words and what you typed is kept. On an engine
bound to a network interface that cannot take the new settings yet, the save is kept: the section shows the server's line
(`Saved, but ...`), the form shows what was saved, and nothing is sent until the engine can apply it. The save is also kept when the
server answers that the section was saved and bound but the engine did not take all of it (`Saved and bound, but ...`). A server older
than the connection settings says `This server is too old to change its settings here. Update it to change them.`

### Privacy

`DHT`, `Peer exchange` and `Local peer discovery` are the three ways the engine finds peers besides trackers. A switch that
something else keeps off is shown off, cannot be changed, and says why beside it. `Off while a proxy is set` is said only for
a switch a proxy turns off: local peer discovery under any proxy, and the DHT under an HTTP proxy or a SOCKS5 proxy that does
not relay UDP; a proxy never turns off peer exchange. `Off while a network interface is set` is said for local peer discovery
with no proxy set, since it does not run while traffic is bound to an interface. Every other switch kept off says `Off for
this run`: the running engine has it off for another reason, a debug run started with `--offline` until the server stops,
any other reason until the section is saved again. What you saved comes back when the reason goes away, and
saving the section keeps it.

`Network interface` is `Any` or one of the interfaces the engine's machine has, for a VPN for example. The line under it says
`Traffic leaves only through this interface. Names are still looked up by the system.`: the engine sends only from that
interface's addresses, the system's routing still decides where a packet goes, and host names are still resolved by the system's
own resolver. While the interface is missing or down nothing is sent at all, never through another interface, and the section
says `Waiting for <interface>: no traffic until it is back`. A saved interface that is away stays selected: saving the other
privacy settings keeps it, and no traffic flows until it is back. Choosing `Any` and saving unbinds. A name that is not the
saved one and is not on the engine's machine is refused.

`Blocklist` takes `File or web address`: an absolute file path on the server (inside the folders it allows) or an `http` or
`https` address, or an empty field for none. Anything else is refused in the form with `Write a file path or an http or https
address.`, and a file outside the allowed folders by the server with `Choose a file inside the server's allowed folders.`
Peers whose address is in the list are refused. The section shows `<N> ranges blocked` and `<N> lines skipped` for the list in
force, and `Can't load the blocklist: <reason>` when the last load failed (the previous list then stays in force). The list is
loaded when the section is saved with a new source, which happens after the save answers, so the section reads the settings
again every 2 seconds until the counts change, for at most about a minute. `Update now` loads the saved source again. The
button answers once the load is done or after at most 10 seconds, so for a slow web address the counts can appear some seconds
after it answers: the section keeps reading the settings the same way until they change. [docs/server.md](server.md) has the
formats and limits a list may have.

`Save` applies the section to the running engine without a restart and writes it to the server's `config.yaml`. When the
engine cannot use a new interface yet, the save is kept, the section shows the server's line saying nothing is sent until it
can, and the form shows what was saved. The same holds when the server answers that the interface was bound and saved but the
engine did not take all of the change (its line starts with `Saved and bound`). A server older than the privacy settings says
`This server is too old to change its settings here. Update it to change them.`, and one older than `Update now` says it in
place of that button only.

### Advanced

`Disk cache MiB` is the engine's piece cache, up to this many MiB across all torrents: verified pieces wait in memory so
they reach the disk in fewer, larger writes, and written pieces are kept there to serve peers. Memory use goes up to this
size whenever the cache fills, while seeding as well as downloading, plus up to 4 pieces per downloading torrent. It is a
whole number from 0 to 16384. 0 writes every piece as soon as it is verified and turns off the read cache too, which can
slow downloads to what the disk's write latency allows, so keep it for testing or for a machine very short of memory. `Check files again when a download completes` reads a finished download's data again before it seeds;
pieces that fail are downloaded again. `Reserve disk space for new torrents` gives each wanted file of a torrent added
afterwards its full size on disk before the download starts, so a full disk shows then rather than in the middle of the
download. The recheck and the reserved space each have a cost, which [docs/server.md](server.md) describes with their
`config.yaml` keys. `Save` applies the section to the running engine without a restart and writes it to the server's
`config.yaml`.

A cache size that is not a plain whole number from 0 to 16384 is refused in the form, with nothing sent and the typed
text kept: `The disk cache must be from 0 to 16384 MiB.` A refusal the server gives is shown under the form with the
server's own words, and so is an engine that did not take the change (the server then puts the file back); either way
what you typed is kept. A server older than the advanced settings says `This server is too old to change its settings
here. Update it to change them.` The media player is not here: it belongs to the terminal client, which sets its own in
its Advanced section.

### Updates

The `Updates` section decides whether this server asks GitHub whether a newer featherbittorrent exists. The switch is
`Check for updates automatically`, with the line `Asks GitHub once a day for a newer version; nothing is downloaded`; it
is saved at once on change, a toggle with no Save button, and the section also shows the version the engine runs. While
a check knows a newer release the Settings button in the header carries a dot, its name `Settings, update available`,
and the section carries the notice `Version X.Y.Z is available.` with its `Download` button: in a browser it opens the
release page in a new tab, and in the desktop app the app opens the system browser instead (see
[docs/desktop.md](desktop.md)). Turning the switch off forgets a known update at once, and the dot and the notice leave
with it. A server from before the update check answers without the section: it is still listed, like its neighbours,
and says `This server is too old to change its settings here. Update it to change them.`

The check runs on the server, not in the browser: the server's own engine asks GitHub when the check is switched on,
and each time it starts while the switch is on (no last-check time is stored), and once a day after that while it keeps
running; the page only shows what the server answers. What is sent is one request to
`https://api.github.com/repos/featherbitplatform/featherbittorrent/releases/latest` with the two headers
`User-Agent: featherbittorrent/<version>` and `Accept: application/vnd.github+json`, and nothing else: no identifier,
no settings, no torrent data. It goes out the way the blocklist fetch does, through the proxy and the network interface
the Proxy and Privacy sections set, never through the system proxy, and does nothing under `serve --offline`. Nothing is
downloaded or installed: the notice links to the release page.

The question: after signing in to a server whose settings say nobody has answered yet (`updates.check: null`), the page
asks `Check for updates?` once. It waits while another dialog is open, while Settings covers the page and while the
player is full screen, and opens the moment the screen is free. `Check automatically` switches the check on; `Not now`,
`Escape` and the close button save the answer off (`check_updates: false`), so that server does not ask again. The
answer is saved on the server, so each server asks once; focus starts on `Not now`, and the dialog works with a keyboard
and a TV remote. A save the server refuses keeps the question open with the server's reason, and a second `Escape` or
the close button then walks away without saving; the question returns on the next load.

### Devices

Devices are the SSH keys the TUI signs in with. To add one, give it a `Name`, paste an `ssh-ed25519`
public key line into `Public key` and press `Add`; the new device is listed with its fingerprint. A
private key is refused in the page and never sent. Each device row has a `Remove` button, which asks
for confirmation in a `Remove device` dialog; a removed device can no longer sign in. Changes are saved in the server's `config.yaml`. With logins off, the section
says `Device logins need the server's logins on.` instead.

### Keyboard shortcuts

A read-only list of every shortcut, in groups. In the desktop app the same section is editable: `Change` on a
row waits for the next key you press, a key another action in the group holds is refused with `Already used by
<action>`, and `Reset to defaults` puts the shipped keys back, as [docs/desktop.md](desktop.md) describes.

**Player**

- Play or pause: `Space`, `K`
- Seek back: `←`
- Seek forward: `→`
- Volume up: `↑`
- Volume down: `↓`
- Full screen: `F`
- Mute or unmute: `M`
- Next audio track: `A`
- Next subtitle track: `C`

**Player controls**

- Next control: `→`
- Previous control: `←`
- Row above: `↑`
- Row below: `↓`

**Torrent list**

- Select the focused torrent: `Enter`, `Space`
- Move to the next torrent: `↓`
- Move to the previous torrent: `↑`

**Detail tabs**

- Next tab: `→`
- Previous tab: `←`
- First tab: `Home`
- Last tab: `End`

**Menus**

- Open the menu: `↓`, `Enter`, `Space`
- Choose the focused option: `Enter`, `Space`
- Next option: `↓`
- Previous option: `↑`
- First option: `Home`
- Last option: `End`
- Close the menu: `Escape`

**Dialogs**

- Close the dialog: `Escape`

## On a phone

At 640 px wide or less the torrent list is a list of cards. The state filters are a row of chips above
the cards, and under them are the same name filter and sort as the table: a sort choice (`Server order` or
a column) and a `Reverse` button. The filter and the sort are kept when the window is resized between the
cards and the table.

Tapping a card opens that torrent full screen, and the browser's back returns to the list. While it is
open, nothing behind it can be reached; closing it puts the focus back on the card you opened.
