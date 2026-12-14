# The terminal client

Plain `featherbittorrent` is a whole client, with the engine running in the same process, and it can also connect to a server with `c`. Run it from a terminal emulator: it takes the screen (raw mode plus the alternate screen) and gives it back when it quits.

![The terminal client connected to a server: the torrent list with progress, speeds, peers and state, and the files of the selected torrent below](images/terminal-client.png)

*The films in this sample library are Blender open movies, released by the Blender Foundation under Creative Commons licences that let anyone download and share them (see [Blender Studio's films](https://studio.blender.org/films/)). The other entries are Linux installation images, which are free to share as well.*

## Keys

| Key | What it does |
| --- | --- |
| `j` | next torrent |
| `k` | previous torrent |
| `g` | first torrent |
| `G` | last torrent |
| `End` | last torrent |
| `Page Down` | down a page |
| `Page Up` | up a page |
| `Tab` | next detail tab |
| `Shift+Tab` | previous detail tab |
| `o` | sort by the next column |
| `O` | reverse the sort |
| `p` | pause/resume |
| `s` | stream in mpv or VLC |
| `/` | filter |
| `m` | minimal |
| `a` | add |
| `d` | delete |
| `S` | settings (Downloads, Speed, Proxy, Seeding, Connection, Privacy, Advanced) |
| `A` | use alternative limits |
| `c` | connect |
| `K` | devices |
| `?` | help |
| `Enter` | focus the file list |
| `+` | raise the focused file's priority |
| `-` | lower the focused file's priority |
| `Ctrl+O` | pick a destination folder |
| `Esc` | close a dialog |
| `y` | confirm quit |
| `q` | quit |

The arrow keys do what `j` and `k` do, and Ctrl-C means the same as `q`. A key is an action, not a shortcut for whichever widget has focus: `p` stops or starts the torrent under the cursor wherever the cursor is. A dialog owns the keyboard while it is up, so a `q` typed into a magnet field adds a letter instead of quitting; `Esc` closes the dialog. `q` asks before leaving when something is still downloading: press `q` again or `y` to confirm, any other key to cancel.

## Settings

`S` opens a full-screen Settings view with a section list on the left (Downloads, Speed, Proxy, Seeding, Connection, Privacy, Advanced, Updates) and the open section's fields on the right: `Tab` moves between the two, `Enter` edits a field, `Space` flips `Start torrents paused`, `Ctrl+S` saves the section and `Esc` goes back, asking first when there are unsaved changes. Updates is the one section not always listed: it stands in only once the settings carry the update check, and a server from before the check answers without it, so then there is no question, no section and no marker anywhere. Saving applies the section to the running session and writes it back to this file, so it is still there next run; connected to a server, it writes that server's settings instead. On a server, `Run a program on completion` is read-only here and is set in the server's config file. Top-level keys this version does not know are kept when the app rewrites the file (keys inside a section it knows, such as `limits:`, are not). Comments are not kept, so an annotated file is worth keeping your own copy of.

### Speed

The Speed section also shows the alternative limits: the alternative download and upload caps, and the schedule underneath them (the switch on a schedule, the window it opens and closes at, and the days it covers). Saving the normal fields and the alternative fields sends two changes, the normal limits first and the alternative pair after it is answered. `A` switches the alternative limits on and off without opening Settings, and the header says `Alternative limits on` while they are in force.

### Proxy

In Settings (`S`) the Proxy section sets an HTTP or SOCKS5 proxy: `Left` and `Right` (or `Space`) change the type, `Enter` edits a field, the password is drawn as stars and never shown, `Clear password` removes a stored one, and `Ctrl+S` or the Save row saves. While a proxy is set, every connection goes through it; [server.md](server.md) says what that turns off. When the header says `Can't reach the proxy`, `S` opens this section.

### Connection

The Connection section holds the listening port, `Use a random port on each start`, UPnP and NAT-PMP forwarding, the two connection limits and `Encryption` (`Left` and `Right` choose `Preferred`, `Forced` or `Disabled`). It shows `Port in use now` when the engine listens on another port than the one saved, and says so when a proxy keeps incoming connections and forwarding off.

### Privacy

The Privacy section holds the DHT, peer exchange and local peer discovery switches, the `Network interface` (`Left` and `Right` go through `Any` and the machine's interfaces; a saved interface that is away stays chosen, and the section says nothing is sent until it is back) and the `Blocklist` source, a file path or an `http` or `https` address. `Update now` loads the saved source again without saving the section, and the counts and any problem with the last load are shown under it. A switch that a proxy or another override keeps off is shown off with the reason beside it and cannot be flipped; its saved value comes back when the override goes away.

### Advanced

The Advanced section holds `Disk cache MiB` (a whole number from 0 to 16384), `Check files again when a download completes` and `Reserve disk space for new torrents`, saved together with the section's first `Save`; [server.md](server.md) has what each one costs. Under `Player` are `Player program` (`auto` finds mpv or VLC, or name a program or give its path) and `Player arguments`, the arguments put before the media, one a line: while you edit them `Enter` starts a new line, `Up` and `Down` move between the lines, and `Esc` is done. When you edit the player, lines that are empty or hold only spaces are dropped, the program name is trimmed of spaces at either end, and each line goes to the player as one argument, spaces and all, with no shell in between. A player saved untouched is written exactly as it was loaded; arguments from a hand-edited `config.yaml` that hold a line break or only spaces cannot be shown one a line, so the section says that saving any change to the player rewrites them one a line. The player has a `Save` of its own and is written to `player:` in this machine's `config.yaml`, also while connected to a server, which is what the section's line `The player belongs to the machine the TUI runs on.` says; the next `s` starts it. Each of the two saves sends only its own fields, and leaving with unsaved changes in either asks first, and choosing `Save changes` there saves both. A server too old for the disk settings says so in place of those three fields, and the player rows still work.

### Updates

The Updates section (last in the list, once the settings carry the update check) holds the switch `Check for updates automatically` (Space or Enter toggles it, dirty like every other section's values), the muted line `Asks GitHub once a day for a newer version; nothing is downloaded`, the line `Version <version>` for the version the engine runs, and, when a check found a newer release, `Version X.Y.Z is available.` with the release page's address printed under it as text: the terminal opens nothing. The section has a `Save` row like its neighbours, and `Ctrl+S` or Enter on that row saves. While an update is known the header carries the short marker `update` at the end of its totals line, after the rates and counts, in the stalled colour; on the one-line header of a short terminal it sits at the end of that line. A terminal too narrow for it is left without the marker whole rather than half of it. The check runs in the process that owns the engine: this client's own on its library, or the server behind a remote connection, which asks GitHub and answers the section like any other. While the switch is on the engine checks when it is turned on, each time it starts with the switch on (no last-check time is stored, so starting this client on its own library is such a start), and once a day while it keeps running. On this client's own library it is this process that asks GitHub, through the proxy and interface the Proxy and Privacy sections set, never the system proxy; [web-ui.md](web-ui.md#updates) has the request and the two headers it sends. Nothing is downloaded or installed.

When the settings load saying nobody has answered the update question (`updates.check` null), a box asks `Check for updates?`, once per server: at start on this client's own library, and on connecting to a server, and it waits while another dialog or the Settings screen is open. On a server the first sentence starts `This server can ask GitHub` in place of `featherbittorrent can ask GitHub`, because the server's own engine runs the check. `Not now` is selected at the start; Left, Right and Tab move between `Not now` and `Check automatically`, Enter confirms the selected one, and Esc answers `Not now`. The answer is saved like any other section's save, and the switch can be changed later in the section.

## Streaming and the logo

`s` opens a file in mpv or VLC while it is still downloading: the file under the cursor with the file list focused, otherwise the selected torrent's largest file. A file that is already whole on this machine plays by its own path; anything else is streamed, over loopback from the local engine, or from a server through a short-lived token that opens exactly that one file. The player is handed a private playlist file rather than the address, so the token never shows in a process list, and mpv and VLC are found by themselves unless `player:` in `config.yaml` names one or adds arguments. Tokens, gateways and what keeps playing after you quit are in [streaming.md](streaming.md). The question a paused torrent asks before an unfinished file plays is there too.

The header and the help screen draw the featherbit mark as an image in terminals that speak the kitty graphics protocol, iTerm2 inline images or sixel, and keep the text title everywhere else; `logo: off` in `config.yaml` turns the image off ([streaming.md](streaming.md)).

## The config file

Nothing to set up before the first run. It writes its own defaults into `config.yaml` in the platform's config directory and downloads into the machine's Downloads folder, or into `<data dir>/downloads` on a system that has none.

| System | Config file | Data directory (`session.state`, `library.lock`) |
| --- | --- | --- |
| Linux | `~/.config/featherbittorrent/config.yaml`, or `$XDG_CONFIG_HOME/featherbittorrent/config.yaml` | `~/.local/share/featherbittorrent`, or `$XDG_DATA_HOME/featherbittorrent` |
| macOS | `~/Library/Application Support/io.featherbit.featherbittorrent/config.yaml` | the same folder |
| Windows | `%APPDATA%\featherbit\featherbittorrent\config\config.yaml` | `%APPDATA%\featherbit\featherbittorrent\data` |

The file is plain YAML, small enough to edit by hand. A file that names one setting keeps every other one at its default:

```yaml
download_dir: /Users/you/Downloads   # where torrent contents go
listen_port: 6881                    # both IPv4 and IPv6 listen on this port
limits:
  download_kib: 0                    # KiB/s, 0 is unlimited
  upload_kib: 0                      # KiB/s, 0 is unlimited
  active_downloads: 3                # torrents downloading at once
  active_seeds: 5                    # torrents seeding at once
  active_total: 500                  # torrents running at once, either kind
cache_size_mib: 32                   # the engine's write cache, in MiB
```

Rates are whole KiB/s and the cache whole MiB, because that is how people state them. A queue count left out of the file takes the number above (the engine's own); write `null` for no limit. Both address families listen on the one port, and `0` asks the operating system for one instead of claiming 6881; a run that gets no listener at all prints why it could not start and exits 1.

A `config.yaml` that is not valid YAML does not stop the app: it is moved aside as `config.yaml.bad`, the run starts on the defaults, and one line about what was wrong appears on screen. The state file follows the same rule. An unreadable `session.state` becomes `session.state.bad` rather than being overwritten, and resume data that cannot all be turned back into torrents is copied to `session.state.bak` first, so the missing ones are not lost to the next save.

A `server:` section in the same file is what `featherbittorrent serve` acts on: the address its API
listens on, which folders the API may name, which host names it answers when nobody signs in, and who
has to sign in. The TUI reads none of it; every field, default and rule is in
[server.md](server.md).

## Scratch directories

Two environment variables point the app at a different library, which is how you try it without touching your own:

```
FBTT_CONFIG_DIR=/tmp/fbtt-config FBTT_DATA_DIR=/tmp/fbtt-data cargo run -p featherbittorrent
```

Each one replaces one of the two directories above, and both together mean no home directory is needed at
all. That is also what services and containers use them for, not only experiments: the systemd system unit and
the LaunchDaemon variant in [autostart.md](autostart.md) keep a service's library under
`/var/lib/featherbittorrent`, and the [Dockerfile](https://github.com/featherbitplatform/featherbittorrent/blob/develop/Dockerfile)'s
run line points both directories at the `/data` volume. An
empty value counts as unset rather than as "use whatever directory the app happens to run in".

## One library, one run

One library is used by one run at a time: `library.lock` in the data directory says which. A second featherbittorrent pointed at the same library answers before it touches the terminal, so you can read the reason instead of watching a blank screen blink:

```
Another featherbittorrent is already using this library (/Users/you/Library/Application Support/io.featherbit.featherbittorrent). Close it first.
```

It exits with code 3 and changes nothing. Other failures print one line and exit 1; a run that quit cleanly exits 0. SIGTERM (and Ctrl-C where the terminal does not report it as a key) quits without asking, because a signal is nobody who can answer a confirmation.

When the busy run is `featherbittorrent serve` on this library and this TUI last used the library
locally, the second run asks instead of only failing: `A featherbittorrent server is running on this
library. Connect to it? y/n`. Answering `y` connects to that server rather than starting an engine,
and the sign-in you complete there is borrowed and never written down; answering `n` gives the exit-3
line above. The lock and the hand-off are spelled out in [server.md](server.md).
