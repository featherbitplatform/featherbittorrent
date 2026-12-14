# Running `featherbittorrent serve`

`serve` runs the library and its HTTP API with no screen. Everything it has to say goes to stderr as
logs, one line per event; the first line is exactly `listening on <address>`, which is what a script
or a container healthcheck waits for. Ctrl-C and SIGTERM both mean stop: the API closes, the last
save runs, and the library lock is released. Exit codes are the same as everywhere else in this
product: 0 stopped cleanly, 1 something went wrong (the line says what), 2 clap could not read the
command line, and 3 another featherbittorrent holds the library.

The API speaks plain HTTP. This server holds no certificate; TLS, throttling and any further
authentication on an untrusted network belong to a gateway or reverse proxy in front of it, as
[docs/reverse-proxy.md](reverse-proxy.md) explains. On the connecting side the same care runs the
other way: an address that starts with `https` is verified against the public root certificates, and
there is no setting yet for trusting a private certificate authority of your own.

To have `serve` running before anybody logs in, or restarting itself after a crash, put it under a service
manager: [docs/autostart.md](autostart.md) walks through systemd (a system unit and a user one), launchd and
Windows Task Scheduler one command at a time. Nothing this project ships installs or enables any of them; the
example files ship as documentation, in `/usr/share/doc/featherbittorrent/examples/` inside the Linux packages
and under `examples/` inside the archives, and the guide names the directory to copy each one to.

## The first run: the wizard

`serve` asks these before anything is on disk, and writes the answers to `config.yaml`:

```
Download folder [/home/you/Downloads]:
BitTorrent port [6881]:
API address [127.0.0.1:8090]:
Require username and password for non-local devices? [no]:
User name (empty for none):
```

An empty answer takes the bracketed default, which is what this library already does, so taking every
default changes nothing an existing run would not have done anyway. A bad answer is said out loud and
asked again, up to three times; then `serve` prints the complaint it last heard and exits 1 without
writing anything. Name a user and its password comes next (`Password [hidden]:`, then `Repeat password
[hidden]:`); leave the name empty and the wizard says so instead: `No login yet. Create one with:
featherbittorrent user set`.

The last question is asked whatever the answers above were, logins off included: `Add a device key now?
[no]:`. Say yes and paste an `ssh-ed25519 ... [comment]` line; the comment becomes the device's name when
it is usable, and when it is not (too long, or something invisible in it) you are asked for a name of your
own. Answering `no`, or pasting nothing, adds no device key.

The wizard runs only when there is no `config.yaml`, when the file has no `server:` section (one
written by the TUI never has), or when its bytes could not be read. A config that parses and names a
server is used as it stands. A config with no `server:` section is served on the defaults, which means
the API may name the folder `download_dir` points at and nothing else: moving the Default folder moves
what is browsable with it. The library lock comes first, before any of these questions: while another
run holds the library, `serve` neither asks anything nor writes anything, and exits 3 with the usual
"already using this library" line.

## The config file

Everything below is what `config.yaml` accepts; every field has a default, so naming one setting keeps
the rest as they are. Rates are whole KiB/s and the cache whole MiB because that is how people state
them. A file that cannot be parsed is moved aside as `config.yaml.bad` and the run starts on defaults,
with the problem logged after the first line; a file that cannot be read at all stops the run (exit 1).

Top-level keys this version does not know are kept when the app rewrites the file; a key it does not know
inside a section it does know (under `limits:`, say) is not. Comments are not kept. So a top-level section
a newer version wrote into this file survives a save made by this one, and a note you left
beside a setting is gone the first time the app saves it - keep your own copy of an annotated file, or
keep the annotations somewhere else.

| Field | Default | What it means |
| --- | --- | --- |
| `download_dir` | the machine's Downloads folder, or `<data dir>/downloads` where there is none | Where torrent contents go. A relative value like `dl` means below the library directory and is made absolute at startup. |
| `listen_port` | `6881` | The BitTorrent port, both address families on the one port. `0` asks the operating system for one. |
| `check_updates` | absent | Whether the server asks GitHub once a day for a newer featherbittorrent and says so in Settings (true or false). Nothing is downloaded or installed: the notice links to the release page. Left out, nobody has answered yet, which counts as off and every surface asks once: the web UI's question and the terminal client's box ask `Check for updates?` once per server, and the answer is written here when it is given. `PUT /api/v1/settings/updates` changes it; the check itself runs in this process through the blocklist's fetcher (the proxy and the interface binding the settings name, nothing under `serve --offline`), asking GitHub's latest-release address at once when the switch is turned on, each time the server starts while it is on (no last-check time is stored), and once a day after that. |
| `limits.download_kib` | `0` | Download rate in KiB/s; 0 is unlimited. |
| `limits.upload_kib` | `0` | Upload rate in KiB/s; 0 is unlimited. |
| `limits.active_downloads` | the engine's own count | Torrents downloading at once; `null` for no limit. |
| `limits.active_seeds` | the engine's own count | Torrents seeding at once; `null` for no limit. |
| `limits.active_total` | the engine's own count | Torrents running at once, either kind; `null` for no limit. |
| `cache_size_mib` | `32` | The engine's piece cache, in MiB, from 0 to 16384. Part of the Advanced settings, saved with `PUT /api/v1/settings/advanced` and applied without a restart. The cache is one bound for all torrents. It holds verified pieces not yet written, which reach the disk in fewer, larger writes, at the latest after 30 seconds; written pieces kept to serve peers; and the buffers of pieces being downloaded. Memory use goes up to the cache size whenever the cache fills, while seeding as well as downloading, plus up to 4 pieces per downloading torrent, which each torrent may hold beyond the cache so it never waits behind the others. With 0 every verified piece is written at once and there is no read cache either: a download then runs on those 4 pieces alone, so it can slow to what the disk's write latency allows. Keep 0 for testing or for a machine very short of memory. Lowering the cache writes the pieces it holds before the save is answered. |
| `downloads.unfinished_dir` | the download folder | Where a torrent's files live until it is whole, so a partial torrent is not mixed in with finished ones. A relative value means below the library directory, as `download_dir` does. It must be a different folder from `download_dir`. |
| `downloads.start_paused` | `false` | Whether a new torrent starts paused: nothing arrives until you start it. |
| `downloads.watch_dir` | none | A folder whose `.torrent` files are added as they appear. A relative value means below the library directory. It must be a different folder from `download_dir` and from `downloads.unfinished_dir`. |
| `downloads.on_complete` | none | A program to start when a torrent finishes, named by its whole path: a relative value or a bare name is not started, refused with a warning line, because which file either one means depends on where the server was started. It is handed the torrent's name and its folder as two separate arguments, and the app does not wait for it. |
| `alt_speed` | the whole section left out | The alternative speed limits: a second pair of rates, and the window that turns the switch on and off on its own. The whole section is left out of the file while it is the default (two unlimited rates, the switch off, and the default window), so a config from before this feature exists keeps its shape. |
| `alt_speed.download_kib` | `0` | Alternative download rate in KiB/s; 0 is unlimited. |
| `alt_speed.upload_kib` | `0` | Alternative upload rate in KiB/s; 0 is unlimited. |
| `alt_speed.active` | `false` | Whether the alternative pair is in force right now; `limits:` is what the engine runs under while it is `false`. |
| `alt_speed.schedule.enabled` | `false` | Whether the weekly window below moves the switch on and off on its own. Off is the same as never having a schedule. |
| `alt_speed.schedule.from` | `08:00` | The first minute of the window, `HH:MM`. |
| `alt_speed.schedule.to` | `20:00` | The minute the window stops at, `HH:MM`: the window includes `from` and stops before `to`. A window that ends before it starts belongs to the day it starts on; equal times cover the whole listed day. |
| `alt_speed.schedule.days` | all seven days | The days the window applies on, named lower case and three letters: `["mon","tue","wed","thu","fri","sat","sun"]`. At least one is required: a schedule that names no days can never open. |
| `seeding` | the whole section left out | The seeding limits: a share ratio and a seeding time in minutes, and the action taken when one is reached. The whole section is left out of the file while it is the default (no limits, the torrent paused), so a config from before this feature exists keeps its shape. |
| `seeding.ratio` | `null` | The share ratio at which a torrent stops seeding, `null` for no limit. Must be a finite number from 0 to 9999. A negative value in the file is treated as no limit. |
| `seeding.minutes` | `null` | The seeding time in minutes at which a torrent stops seeding, `null` for no limit. Must be a whole number from 1 to 525600. |
| `seeding.action` | `pause` | What happens to the torrent when a limit is reached: `pause`, the engine pauses the torrent and nothing else is done, or `remove`, the torrent is removed keeping its files. A torrent paused by the limit and then resumed by hand seeds on past the limit. |
| `connection` | the whole section left out | The connection settings: the port forwarding switches, the two peer limits and the encryption policy, plus the random-port switch. The whole section is left out of the file while it is the engine's own defaults (UPnP and NAT-PMP on, the engine's own limits and encryption, no random port), so a config from before this feature exists keeps its shape. |
| `connection.random_port` | `false` | Whether this run draws a port from the dynamic range (49152 to 65535) instead of listening on `listen_port`. The file keeps the port the person wrote; the drawn one is never saved. Turning the switch off applies `listen_port` at once. |
| `connection.upnp` | `true` | Whether the engine sets up a UPnP port mapping. While a proxy is set, and under `serve --offline`, it is off whatever the file says. |
| `connection.natpmp` | `true` | Whether the engine sets up a NAT-PMP port mapping. While a proxy is set, and under `serve --offline`, it is off whatever the file says. |
| `connection.max_connections` | the engine's own count | Connected peers across all torrents. Must be a number from 2 to 10000; a value of zero in the file is treated as the engine's own. |
| `connection.max_connections_per_torrent` | the engine's own count | Connected peers per torrent. Must be a number from 1 to `connection.max_connections`; a value of zero in the file is treated as the engine's own. |
| `connection.encryption` | `preferred` | How peer connections are encrypted: `forced`, `preferred` or `disabled`. `preferred` is what the engine does by default: outgoing connections try MSE and fall back to a plain handshake once per address; incoming connections may be either. |
| `privacy` | the whole section left out | The privacy settings: the DHT, PEX and local peer discovery switches, the network interface traffic is bound to, and the blocklist's source. The whole section is left out of the file while it is the default (the engine's own switches, any interface, no blocklist), so a config from before this feature keeps its shape. Overrides win over the switches in this order: the file, then the interface binding, then the proxy rule, then `serve --offline`. |
| `privacy.dht` | `true` | Whether the engine runs a DHT node. Off with an HTTP proxy, with a SOCKS5 proxy that does not relay UDP, and under `serve --offline`, whatever the file says. |
| `privacy.pex` | `true` | Whether the engine exchanges peers with the peers it is connected to (PEX). |
| `privacy.lsd` | `true` | Whether the engine looks for peers on the local network. Off while a proxy is set, while an interface is set, and under `serve --offline`, whatever the file says. |
| `privacy.interface` | none (any) | The network interface to send from, by name, for a VPN for example. The client sends only from that interface's addresses and listens only on them (link-local IPv6 addresses are left out). This sets the source address of every connection; the system's routing still decides which interface a packet leaves through, so the VPN must route all traffic (a full tunnel), not only some networks. Names (trackers, web seeds, the proxy host) are looked up by the system's resolver, which this setting does not bind. When the interface is missing or down, or has no usable address, nothing is sent until it is back, never through another interface, and the server logs `Waiting for <interface>: no traffic until it is back`; the interfaces are checked every 5 seconds and new addresses are used when they change. Some systems give an interface a new name on a new connection (`utunN` on macOS, a renamed adapter on Windows): the saved name then no longer matches and no traffic flows until the setting names the interface again. A save naming an interface this machine does not have is refused. |
| `privacy.blocklist` | none | Where the IP blocklist is loaded from: an absolute file path or an `http` or `https` address (with no user name or password in it). Peers in the list are refused. The list is loaded when the server starts, when the source is saved, and on Update now (`POST /api/v1/settings/blocklist/update`); a save answers at once and the load runs after it. Lines may mix these formats: P2P (`name:1.2.3.4-1.2.3.255`), DAT (`1.2.3.4 - 1.2.3.255 , 100 , name`, where a level above 127 means not blocked and the line is skipped), a CIDR block (`1.2.3.0/24`), a range or a single address, IPv4 or IPv6; lines starting with `#` or `//` are comments. A gzip file is recognised by its first two bytes. Bounds: 64 MiB read from the file or the address, 64 MiB once inflated, 1,000,000 ranges, 1024 bytes per line (a longer line, or one that is not UTF-8 or not an entry, is skipped and counted), and 60 seconds for the whole load. A file must be a regular file inside `server.allowed_roots` (links followed); a save naming one outside is refused with `403 outside_roots`. A web address is fetched through the proxy when one is set (SOCKS5 with the name resolved by the proxy, or HTTP), never directly; with an interface set, from that interface's address; without a proxy, never from a loopback, private, link-local or other non-public address, checked on every redirect (at most 5), and not at all under `serve --offline`. With a proxy set, the proxy looks the name up and makes the connection, so the check for non-public addresses applies only to an address written in the URL, and a proxy on this machine can reach services on the server's own machine. A load that fails, or finds no range, keeps the list in force and sets `blocklist_state.problem` to `Can't load the blocklist: <reason>`; clearing the source removes the list, and Update now with no source set clears the IP filter, including one set through `PUT /api/v1/session/ip-filter`. The blocklist replaces the engine's whole IP filter, so it and fbt-api's `PUT /api/v1/session/ip-filter` overwrite each other: whichever ran last is in force. |
| `advanced` | the whole section left out | The Advanced settings' two disk switches. The whole section is left out of the file while it is the default (the engine's own values), so a config from before this feature keeps its shape. The disk cache size beside them is `cache_size_mib`. |
| `advanced.recheck_on_completion` | `false` | Whether a finished download's data is checked again before it seeds; pieces that fail the check are downloaded again. The cost: the check reads the whole torrent from disk once more before it seeds, which takes a while on a large torrent and a slow disk, and it closes the torrent's peer connections, as a manual recheck does. A torrent added already complete is not checked, and one paused when its last piece is written finishes without the check. A disk that keeps returning bad data makes the torrent download and check again without end. |
| `advanced.preallocate` | `false` | Whether a new torrent's wanted files get their full size on disk on its first check, rather than growing as pieces arrive. Applies to torrents added after the setting is saved. The space is reserved before any piece is read, so a full disk fails then, with the system's message, rather than in the middle of the download. The cost depends on the system: Linux reserves the blocks at once (`fallocate`), Windows extends the files, and other systems, macOS among them, write zeros in 1 MiB blocks over the whole size, which takes as long as writing the files once before the torrent starts. Only the files wanted when the torrent is added are reserved; a file skipped then, and wanted later, grows as pieces arrive. On Linux a filesystem without `fallocate` (some network and FUSE mounts) puts the torrent in its error state. A torrent restored at startup from resume data that matches its files runs no check, so no space is reserved for it then: a reservation cut short by a shutdown is not picked up again in the next run. Left off, files grow as pieces arrive, with holes where the filesystem has them (on Windows the files are given their size anyway). |
| `proxy.type` | none | `http` or `socks5` to send every connection through a proxy, `none` (or no `proxy:` section) for none. While a proxy is set nothing connects directly: incoming connections, port forwarding and local peer discovery are off, and with an HTTP proxy the DHT, uTP and UDP trackers too. A `proxy:` section the app cannot use stops the run with one line saying what to fix, rather than starting without the proxy. Going back to a 0.4.x version removes the proxy: those versions ignore the key and connect directly. |
| `proxy.host`, `proxy.port` | none | The proxy's host name or address and its port. |
| `proxy.username`, `proxy.password` | none | The login, when the proxy wants one; a SOCKS5 login names both. The password is kept here in clear text, like the rest of this file's secrets, and the settings API never sends it back. |
| `server.bind` | `127.0.0.1:8090` | The address and port the API listens on, as `<ip>:<port>`. `0.0.0.0:8090` serves every interface this machine has. |
| `server.allowed_roots` | the download folder alone | The directories the API may name in a request: save paths, move targets, folders to browse through `/api/v1/fs/roots` and `/api/v1/fs/list`. An empty list means the download folder alone; entries are made absolute. |
| `server.allowed_hosts` | empty | Names this server answers, beside `localhost` and any literal address. With logins off these are the whole host-name defence, and every request's name is checked against them. With logins on they still decide one thing, the web UI: a browser that reaches the server at the server's own name needs nothing listed (its `Origin` is the name the request arrived at, and the sign-in and the cookie's changes accept that), but behind a proxy that rewrites `Host`, which the featherbit gateway does, the public name must be listed or the web UI's sign-in is refused. Spell each entry a bare name (`bit.local`, not `https://bit.local:8090`). At startup, an entry no request could ever carry is named in a warning line. |
| `server.auth.enabled` | on unless `server.bind` is a loopback address | Whether requests must carry a session token. Turning it off on a non-loopback bind takes an explicit `false`. |
| `server.auth.users` | empty | The accounts a password logs in to, as `{ name, password_hash }` pairs. The hash is Argon2id; the password never appears in the file. Empty means no password logins at all. |
| `server.auth.devices` | empty | Device keys that log in by signing a challenge instead of typing a password: `{ name, public_key }` pairs, the key in the one-line OpenSSH format. Only Ed25519 answers a featherbittorrent challenge; any other kind is refused at startup with a line naming it. Empty means none. |
| `server.web_ui` | on | Whether `serve` also serves the browser UI. Only `false` turns it off; a value the file does not name is on, and `FBTT_WEB_UI` in the environment replaces the file's answer when it holds a word the switch understands (`0`, `false`, `off`, `no`, or the on words `1`, `true`, `on`, `yes`). This key decides nothing in a headless build, which has no UI to serve: it accepts the key, ignores it, and logs one line when it is set. Which build you have is what `featherbittorrent --version` says. See [docs/web-ui.md](web-ui.md). |
| `server.cookie_secure` | `auto` | When the browser session cookie carries the `Secure` flag. `auto` adds it when the request arrived over https (which behind a proxy means when the proxy sends `X-Forwarded-Proto: https`); `always` adds it whatever the request says. A proxy that terminates TLS but does not send `X-Forwarded-Proto` needs `always`. See [docs/web-ui.md](web-ui.md). |
| `server.cors_origins` | empty | Origins of clients served from somewhere else that may call this API, answered by its CORS layer. This is for the featherbittorrent desktop app connecting to this server: list `tauri://localhost` (macOS and Linux) and `http://tauri.localhost` (Windows). Write each entry as a whole origin, scheme included. Listing an origin grants nothing by itself: a client from it still signs in with a password or a device key like any other, and the web UI's cookie session keeps its own origin rule. Empty means no cross-origin caller at all. |

The schedule's times are the local time of the machine the engine runs on, not UTC and not the browser's time zone.

### What the `downloads:` keys do

Two of these move a torrent's files, one starts a program, and none of them deletes anything. Everything
they run into is one warning line naming the torrent or file and what went wrong, and none of it fails a
download.

**`downloads.unfinished_dir`** is where a torrent works, and it gives the torrent up as soon as it is
whole: the engine is told to move the files to `download_dir` on the last piece. It moves the folder
rather than copying it, which is why a 200 GiB download changes folders as cheaply as a 200 MiB one and
leaves nothing behind in the folder it came from. Two cases move anything at all: a torrent still arriving
and saving in `download_dir` goes to the unfinished folder, and a torrent whole and sitting in the
unfinished folder comes back. A torrent you put somewhere else when you added it, a folder picked in the
Add dialog or a `save_path` named in the request, downloads there and stays there, because you chose it,
and a torrent whole in some other folder is left alone. A refusal of a move comes in two kinds. The engine
is still checking that torrent's data, which is ordinary just after an add: it is asked again at the next
look, within two seconds, and on until the move goes through. Anything else - a target that is somebody
else's file, a folder it cannot move into - is one warning line said once, and the files stay where they
are until the settings change, the torrent goes, or the torrent ends up somewhere else; after a restart
the asking starts fresh. A torrent that is whole runs its completion program even when its move failed,
for the folder the files are really in, because a finished torrent does not go without its program over a
move that could not be done.

What a run can ask of the torrents the library already holds, within its first two seconds: a torrent
still arriving into the download folder moves into the unfinished one, and a torrent whole and sitting in
the folder the setting names today comes back - so a torrent that finished while this server was stopped,
whole in that folder, is handed to `download_dir` and gets its completion program run then, once, because
it was never reported finished. An older unfinished folder is not fetched from: a torrent already working
there, or already whole there, stays there, because the setting says where unfinished torrents belong from
now on, not that everything ever filed there should be moved.

**`downloads.start_paused`** decides what a torrent this run brings in by itself does: on, it waits for you
to start it. Torrents the watch folder adds obey it, and so do the terminal client's own adds. An add over
the API is not covered by it. `POST /api/v1/torrents` starts whatever it adds unless the request itself
says otherwise: its `paused` field, in the JSON body or in the query string, means add it paused, and
leaving it out means start it.

**`downloads.watch_dir`** is looked at every two seconds, the first look within two seconds of the run
starting. Only its own files are candidates: a regular file sitting directly in it, whose name ends
`.torrent` in either case, and not one whose name starts with `.` (which is how the `._show.torrent` macOS
writes beside a downloaded file hides itself). A candidate is read only after two consecutive looks have
seen the same size and the same modification time, so a `.torrent` somebody is still copying in is not
added half-written; one that has stopped growing is added within about four seconds of arriving. Then it is
added and renamed `<name>.torrent.added`, or it is refused and gets the `.invalid` rename with a line
saying why: the file is bigger than 16 MiB, which is decided from its size alone without reading a byte of
it; the name answers to a different file than the two looks agreed on - a link or somebody else's file
swapped in between the look and the read, and the folder reads the file it looked at or nothing at all; a
file that grew past 16 MiB between those looks is judged by its size at the read, not by the size they
saw; its bytes are not a torrent; or the engine will not take it. What is added goes to `download_dir`,
paused or not per `start_paused`. A `.torrent` for a torrent the library already has puts nothing new in
the library: the file gets its `.added` name like any other, and nothing is said about it. Nothing is
copied and nothing is deleted, so what you put in that folder stays yours under a different name, and the
rename is also what keeps a file from being added a second time after a restart. A marker name that is
already taken comes back numbered, `<name>.torrent.added.2`, `.3` and on to `.999`, and a folder holding
all of those - or one that will not take the rename for any other reason - leaves the file where it is with
its one line said once, rather than replacing somebody's file or reading it again every two seconds for the
same answer. A watch folder that is not there, or that goes away while the server runs, is
named once rather than every two seconds; it is named again if it comes back and goes away again, and a
look that works clears the reason: what there is to say about this folder is what went wrong the last time
it was read.

**`downloads.on_complete`** starts a program when a torrent finishes, after the unfinished folder has given
it up, so the folder the program is handed is where the files ended up. It is started with two arguments
and nothing else: the torrent's name, and that folder. No shell is involved, so nothing is re-parsed on the
way and there is nothing to quote: a name carrying a space, a `;` or `$(...)` arrives as one argument and
cannot become a command. Its standard input, output and error are the null device, so it has nowhere to
print and nobody to answer, and the app does not wait for it to exit: one torrent finishing does not hold
up another, and a program that never returns is no trouble for the library. One finish is one run, and a
whole torrent whose move failed still gets its program, for the folder the files are really in. Arriving
whole is not finishing: a torrent the watch folder or the API brings in already whole and left where you
put it never finished here, and gets nothing for the add - a program is run for a finish, and for whole
files the unfinished folder hands back. A program this run will not start is one warning line beginning
`Could not start the program run on completion`, naming the program and the reason, and it is not retried.
The name must be the whole path to the program: a relative path means below whatever directory the server
was started in, and a bare name is looked up on `PATH`, which on a service is not the `PATH` of the person
who wrote the line, so anything that is not a whole path is refused before anything is tried. On Windows a
name ending `.bat` or `.cmd` - trailing dots and spaces count, capitalisation makes no difference - is
refused the same way, because Windows starts those through `cmd.exe`, where arguments are re-parsed and a
torrent's own name stops being safely one argument; so is a name carrying a `:` after the drive letter,
which to Windows names an alternate data stream of a file - bytes stored under a name, not a program to
start. The program runs on the machine this server is on, as
whoever this server runs as, with the server's own environment and the directory the server was started in
as its own: variables the server holds are the program's, and a path the program opens relatively is
opened against that directory. The torrent's name arrives as the first argument, and BitTorrent names can
begin with `-`, which to a program that takes options reads like one; programs written for this should
stop reading options at `--`. The two folder
keys and `download_dir` name places on that machine too, and the watch folder is scanned there: a folder
set on a LAN server is a folder on that server's disk, not on the machine you are browsing from.

A server reads `on_complete` from `config.yaml` and nowhere else. It belongs to the machine the program
would run on, so nothing over the API changes it: `PUT /api/v1/settings/downloads` refuses a body that
names one with `403 set_in_config_file`, and a program you change in the file takes effect when the
server is restarted, as a new or changed user does. The one exception is the desktop app's own engine,
whose app may name the program with the launch secret it made for that run. The desktop app's
`This computer` follows these same four keys in the `config.yaml` the app keeps for its own engine: see
[desktop.md](desktop.md).

A LAN server that anyone on the network signs in to:

```yaml
server:
  bind: 0.0.0.0:8090
  auth:
    users:
      - name: alice
        password_hash: '$argon2id$v=19$m=65536,t=3,p=4$...'
    devices:
      - name: laptop
        public_key: ssh-ed25519 AAAAC3NzaC1lZDI1NTE5... laptop
```

`featherbittorrent user set` and `device add` write these entries for you; the file above is what they
produce, shown so you can see it before editing by hand. Note that a non-loopback bind with password
logins prints one warning line at startup: this server speaks plain HTTP, so passwords cross the
network unencrypted unless something in front terminates TLS.

## Proxy

A `proxy:` section sends every connection through an HTTP or SOCKS5 proxy:

```yaml
proxy:
  type: socks5        # none | http | socks5
  host: proxy.example
  port: 1080
  username: ana       # optional
  password: secret    # optional
```

While a proxy is set it is the only way out. Nothing connects directly, so an address is never leaked
because a proxy was down: if the proxy cannot be reached, nothing moves and the clients say `Can't reach the
proxy`. What a proxy cannot carry is off, whatever the other settings say: incoming connections, port
forwarding and local peer discovery are off, so you may see fewer peers, and an HTTP proxy carries TCP only,
so the DHT, uTP and UDP trackers are off too. A SOCKS5 proxy that will not relay UDP turns off the DHT and UDP
trackers, and the clients say so (`This proxy does not relay UDP, so the DHT and UDP trackers are off`). A
SOCKS5 login names both a user name and a password.

The start is fail-closed. A `proxy:` section the app cannot use (an unknown `type` such as `socks4`, an empty
host, a port outside 1 to 65535) or a `config.yaml` that cannot be parsed while it has a `proxy:` key stops
the run with one line saying what to fix. It does not move the file aside and start on defaults, because that
would connect directly.

The password is kept in `config.yaml` in clear text, like the rest of this file's secrets, for the terminal
client and for a server. The desktop app keeps This computer's password in the system keychain instead (see
[docs/desktop.md](desktop.md)). The settings API never sends a password back: it says only whether one is
saved. The proxy can be changed while the app runs, from the Proxy section of the terminal client's Settings
(`S`), the web UI's Settings page or `PUT /api/v1/settings/proxy`, and takes effect without a restart.
Saving writes the section back to `config.yaml` and, as with every settings save, drops the file's comments.
A `proxy:` section you edit in `config.yaml` by hand takes effect at the next start. Until then the Proxy
section and the proxy health show the proxy the engine is running, and saving another section keeps your
edit in the file.

A saved password is kept only while the host and port stay the same: a change of either asks for the password
again (or `Clear password`), so a login is never sent to an address nobody typed it for.

Going back to a 0.4.x version removes the proxy: 0.4.x ignores `proxy:` and connects directly, and may drop
the key when it saves.

## Users and devices

```
featherbittorrent user set [name]      # create or replace one login; asks for the name when left out,
                                       # then the password twice (hidden on a terminal)
featherbittorrent user remove <name>
featherbittorrent user list            # name and password hash per line
featherbittorrent device add <name> [key]   # key: an ssh-ed25519 line, a file holding one, or stdin
featherbittorrent device remove <name>
featherbittorrent device list          # name and SHA256 fingerprint per line
```

These commands edit `config.yaml` where it already is; they do not start or stop a running server. A
running server reads logins from that file when it starts, so restart it for a new or changed user to
take effect. Devices are the exception: a signed-in client's devices screen (`K`) adds and removes them
through the API while the server runs, which is immediate. A device key names a machine that may sign
in without a password: the TUI signs the server's challenge with the matching private key (see the
connect screen's `key file` and `ssh-agent` methods). Fingerprints are safe to print; only the hash
beside a user name is a secret, and nothing prints it except `user list`, which you chose to run.

## Login rules

- **On by default away from loopback.** Left unnamed, `server.auth.enabled` is on for any bind that
  is not a loopback address: a port on loopback is already reachable only by someone sitting at this
  machine, who owns the library anyway. A non-loopback bind with logins left off must say so
  explicitly (`enabled: false`).
- **With logins on**, every request under `/api/v1/` carries the session token except `GET /api/v1/openapi.json`
  and CORS preflights; `GET /api/v1/events` and a file stream may put it in `?token=` instead of the
  header. Sign-in is `POST /api/v1/auth/challenge` then `POST /api/v1/auth/session`, for both methods:
  a password body, or a challenge signature for a device key. A session token lives an hour and the
  hour slides with each use; a challenge lives a minute. Failed sign-ins are rate limited per client
  address, keyed on the TCP peer, which behind a proxy means every visitor shares one budget (the
  reverse-proxy guide says what to do about that).
- **With logins off**, the server has no credential to say who a request came from. It then refuses any
  request whose `Host` is not `localhost`, a literal address, or one of `server.allowed_hosts`, and it
  checks an `Origin` header against the same list: that is what stands between a hostile web page and
  this library when nobody signs in (a DNS-rebound page cannot name an address, and cannot be trusted
  with the name either). Behind a gateway that rewrites `Host`, list both the name the gateway sends
  upstream and the browser-facing domain.
- A device key registered for gateway use is not a login here: gateway logins are settled by the
  gateway itself, and this server then runs with auth off. See the reverse-proxy guide.

## The API

The routes are [fbt-lib](https://github.com/featherbitplatform/fbt-lib)'s `fbt-api` surface (torrents,
files, trackers, peers, queue moves, the `/api/v1/events` server-sent-events stream, per-file streams,
and the OpenAPI document at `GET /api/v1/openapi.json`, which describes them all) plus what this
product adds:

| Route | What it is for |
| --- | --- |
| `POST /api/v1/auth/challenge` | First half of sign-in: asks a password body or answers a device-key challenge with the nonce to sign. |
| `POST /api/v1/auth/session` / `DELETE` | Turns a signed challenge or a good password into a session token; DELETE drops the token. |
| `GET /api/v1/auth/devices`, `POST`, `DELETE /api/v1/auth/devices/<name>` | A signed-in client manages device logins over the API, so the TUI's devices screen (`K`) works against a remote server. |
| `GET /api/v1/fs/roots`, `GET /api/v1/fs/list` | Browse inside `server.allowed_roots` while adding a torrent: the folder picker (`Ctrl+O`) and the add dialog read this instead of the client's own disk, which is not where the server saves. |
| `POST /api/v1/fs/mkdir` | Creates one folder, `{"parent": ..., "name": ...}`, directly inside a folder within `server.allowed_roots` (the web UI's folder picker, `New folder`). The name is one path component of at most 255 bytes that reads exactly as it is shown (no invisible characters, no leading, trailing or doubled spaces), does not start with a dot (the listing hides those), contains none of `< > : " | ? *`, does not end in a dot or a space and is not a Windows device name such as `CON`, `LPT1` or `CONIN$`; the parent is checked after links are resolved, so a link that leads out is refused. Answers `201 {"path": ...}`, or `400` for a bad name, `403` outside the allowed folders, `404` for a missing parent and `409` when the name is taken. Never creates intermediate folders. |
| `POST /api/v1/stream-tokens` | Asks for an address to stream one file from, for a media player that cannot send headers; its own section below. |
| `GET /api/v1/settings` | The server's own settings as it is running: `speed` is the normal pair and the queue counts as `config.yaml` holds them (`limits:`, in KiB/s), which the engine runs under while the alternative limits are off, `alt_speed` is the alternative pair and its schedule, `downloads` is the folders, the switch, the completion program and whether *this* request may change it, `proxy` is the proxy (`type`, `host`, `port`, `username`) with `password_saved` saying whether a password is stored and `password_storage` where (`config_file` on a server), `seeding` is the seeding limits and the action taken when one is reached, and `connection` is the connection section as `config.yaml` has it, plus `listen_port` (the port the file names), `port_in_use` (the port the engine is listening on, which can differ from `listen_port`, for example while the random port is on, and is `null` when nothing listens) and `incoming_off_for_proxy` (whether the running proxy has turned incoming connections off), and `privacy` is the privacy section with what the engine makes of it (described under `PUT /api/v1/settings/privacy`). The web UI and the desktop app set both sections in Settings (`Connection` and `Privacy`). `updates` is the update check's switch (`check`: `null`, `true` or `false`), the version the engine runs and the newer release a check found (`version` and `available`, described under `PUT /api/v1/settings/updates`). The password itself is never in an answer. |
| `PUT /api/v1/settings/speed` | Sets the running rates and queue counts (`{"download_kib": .., "upload_kib": .., "active_downloads": .., "active_seeds": .., "active_total": ..}`) and saves them to `config.yaml`, so the next run starts under the same limits. While the alternative limits are on, the two rates are written to the file but not applied: the engine stays under the alternative pair until the switch is turned off, and then runs under the rates saved here. The queue counts are applied either way. Answers the settings it made. |
| `PUT /api/v1/settings/alt-speed` | Sets the alternative pair and its window (`{"download_kib": 40, "upload_kib": 5, "active": false, "schedule": {"enabled": true, "from": "22:00", "to": "06:00", "days": ["mon", "fri"]}}`, rates in KiB/s with 0 unlimited) and saves them to `config.yaml` under `alt_speed:`; a key left out takes its default (the `alt_speed` rows above). `active` is not this route's: the file keeps the switch it has, so a page holding a stale copy never moves it. While the switch is on the engine is put under the new rates at once; while it is off nothing on the engine changes. The window goes to the server's own scheduler at once, so a schedule turned on here moves the switch at its next look at the clock (within a minute). `400 invalid_setting` with `Choose at least one day.` for a schedule with no days; a time that is not a minute of the day written `HH:MM`, or a body of another shape, is `400 invalid_request`, and for a time its message holds `Write the time as HH:MM, from 00:00 to 23:59.` Answers the settings it made. |
| `PUT /api/v1/settings/alt-speed/active` | Turns the alternative limits on or off (`{"active": true}`; no other key is accepted, `400 invalid_request`), saves the switch to `config.yaml` (`alt_speed.active`) and puts the engine under the pair it names at once: the alternative pair when on, the normal pair (`limits:`) when off. The server's schedule moves the same switch through the same write, so a switch moved here stays until the window's next edge. A switch already where the body puts it writes nothing. Answers the settings it made. The web UI's header toggle `Use alternative limits` is this route. |
| `PUT /api/v1/settings/downloads` | Sets the download folder, the unfinished folder, the start-paused switch and the watch folder (`{"default_dir": .., "unfinished_dir": .., "start_paused": .., "watch_dir": ..}`, with an optional `on_complete`) and saves them to `config.yaml`. Answers the settings it made. `400 invalid_setting` with the line to show for a section that cannot work, `403 outside_roots` for a folder outside the allowed folders and `403 set_in_config_file` when the body names `on_complete` without the launch secret. |
| `PUT /api/v1/settings/proxy` | Sets the proxy (`{"type": "socks5", "host": .., "port": .., "username": .., "password": "keep"}`), saves it to `config.yaml` and switches the running engine to it without a restart: connections made under the old setting are closed and nothing connects directly in between. `password` is `"keep"` (whatever is stored), `"clear"` or `{"set": "<new password>"}`; `"keep"` with a stored password is refused `400 invalid_setting` when the host or port changes, so a login is never sent to an address it was not typed for; `"type": "none"` removes the `proxy:` section and brings back what the proxy had turned off. Answers the settings it made. `400 invalid_setting` with the line to show for a setting that cannot work (checked with the stored password put back in), and `500 proxy_not_applied` if the engine could not switch after the file was written (its new network stack would not build): the engine stays on the previous setting, and the previous setting is written back to `config.yaml`. With a network interface set there is one exception, `500 interface_not_applied`: the engine has taken the new setting and sends nothing until it can use it, and the file keeps the new setting. The `proxy` in the settings is always the one the engine is running: a `proxy:` section edited in `config.yaml` by hand takes effect at the next start, and is shown from then on. |
| `PUT /api/v1/settings/seeding` | Sets the seeding limits and the action (`{"ratio": .., "minutes": .., "action": "pause"}`) and saves them to `config.yaml`, so the next run starts under the same limits and acts on them the same way. `ratio` and `minutes` are each `null` for no limit; `action` is `"pause"` or `"remove"`. `400 invalid_setting` with the line to show for a section that cannot work (a ratio outside 0 to 9999, a minute count of zero or past the year). |
| `PUT /api/v1/settings/connection` | Sets the connection settings (`{"listen_port": .., "random_port": .., "upnp": .., "natpmp": .., "max_connections": .., "max_connections_per_torrent": .., "encryption": "preferred"}`) and saves them to `config.yaml`, applying them to the running engine without a restart: the port and the two forwarding switches first, then the two peer limits and the encryption policy. `listen_port` is written to the file whatever the engine draws; turning `random_port` off applies it at once, turning it on keeps the port the engine has until the next start. `400 invalid_setting` with the line to show for a port of zero, a maximum outside 2 to 10000, or a per-torrent limit outside 1 to the maximum; a port that will not bind answers the same way with `Can't listen on port <N>: <reason>` (the engine keeps the port it had and the file keeps the old one); any other engine failure answers `500 connection_not_applied`: the engine and the file are put back, except when putting the engine back would unbind it from its network interface, in which case the save stands, bound, and the message starts `Saved and bound, but the engine did not take all of it:` with the engine's reason. While a proxy is set, the two forwarding switches stay off in the engine whatever the file says. |
| `PUT /api/v1/settings/privacy` | Sets the privacy settings (`{"dht": .., "pex": .., "lsd": .., "interface": "wg0", "blocklist": null}`, `interface` `null` for any) and saves them to `config.yaml`, applying them to the running engine without a restart: the DHT and local peer discovery switches, the interface binding and its listen addresses first, then PEX. The limits and the encryption are not touched. `400 invalid_setting` with `No such network interface on this machine.` for a name this machine does not have (the interface the engine is already bound to is kept while it is away, so the rest of the section can be saved without unbinding), and with `Write a file path or an http or https address.` for a blocklist source of another shape; `403 outside_roots` with `Choose a file inside the server's allowed folders.` for a blocklist file outside `server.allowed_roots`. Every key is required (`interface` and `blocklist` may be `null`) and no other key is accepted: a partial body or a misspelt key is `400 invalid_request`. `500 privacy_not_applied` if the engine refused the change and kept what it had (the file is put back), or, with a message starting `Saved and bound`, if the engine took the new interface but not PEX (the file keeps the new setting, so the binding is never undone); `500 interface_not_applied` if the engine took the new interface but could not build its network on it: it then sends nothing until it can, and the file keeps the new setting. A proxy or connection save on a bound engine answers `500 interface_not_applied` the same way. Answers the settings it made; `privacy` in `GET /api/v1/settings` carries the section plus `forced_off` (which switches an override keeps off), `interface_up` (`null` with no interface, `false` while no traffic flows through it), `interfaces` (the names on this machine) and `blocklist_state`. |
| `GET /api/v1/settings/interfaces` | The network interfaces this machine has now, each with its addresses: `[{"name": "wg0", "addresses": ["10.0.0.2"]}]`. |
| `PUT /api/v1/settings/advanced` | Sets the Advanced settings (`{"cache_size_mib": 32, "recheck_on_completion": false, "preallocate": false}`) and saves them to `config.yaml` (`cache_size_mib` and the `advanced:` section), applying them to the running engine without a restart: a smaller cache writes the pieces it holds before the answer, pre-allocation applies to torrents added afterwards. `400 invalid_setting` with `The disk cache must be from 0 to 16384 MiB.` for a larger cache. Every key is required and no other key is accepted: a partial body or a misspelt key is `400 invalid_request`. `500 advanced_not_applied` if the engine refused the change (the file is put back). Answers the settings it made; `advanced` in `GET /api/v1/settings` carries the three values. |
| `PUT /api/v1/settings/updates` | Sets the update check's switch (`{"check": true}` or `{"check": false}`; no other key is accepted) and saves it to `config.yaml` (`check_updates`). The answer does not wait for the check: a check the switch turns on runs at once, and its answer arrives with a later read of the settings. Turning it off stops the daily checks and forgets a known update at once. Answers the settings it made; `updates` in `GET /api/v1/settings` carries `check` (`null`, `true` or `false`), `version` (the running version) and `available` (the newer version and the page to open, or `null`). |
| `POST /api/v1/settings/blocklist/update` | Update now: loads the blocklist `privacy.blocklist` names again and answers the settings once the load is done, or after 10 seconds with it still running (`GET /api/v1/settings` then carries the result). With no source set it clears the IP filter, including one set through `PUT /api/v1/session/ip-filter`. `privacy.blocklist_state` holds `ranges`, `skipped`, `updated_unix` and `problem`. The list replaces fbt-api's IP filter (`PUT /api/v1/session/ip-filter`), and that route replaces the list until the next load. |

The settings `PUT`s are the only product routes that write `config.yaml`, beside the device routes, and they
share one lock with them so two saves started together both survive. A save writes the file atomically
(a temp file beside it, renamed over it) and keeps every key it did not change, including top-level keys
from a version this one does not know (a key it does not know inside a section it knows, such as `limits:`,
is not kept); comments are not kept, because a save writes new bytes rather than
editing the old ones. A file this server cannot read is answered `500 config_unreadable` and left exactly
where it is, with nothing written and nothing applied; a file it can read but cannot write is answered
`500 config_unwritable`, saying what the operating system said, and left as it was too. Neither answer
names the config's path or file name - that is the server's own business and the log line's - so a
`config_unwritable` is read as "the server could not write its config file (reason)" and the reason is
what to act on. The
write comes first and the change takes effect only after it lands, inside the same lock: a save that could
not be recorded leaves the running session as it was, and two saves started together take effect in the
order they were written rather than in the reverse. A folder in a submitted section is checked after links
are resolved, so a link inside the allowed folders that leads out is refused `403 outside_roots` rather
than written through. That check is made when the setting is saved: a link created inside an allowed folder
afterwards is not re-checked, so a folder that becomes a link out after the fact is written to until the
setting is saved again.

A changed Default folder is followed at once by the unfinished-folder moves and by the watch folder, but
an add made through the engine API without a folder (`POST /api/v1/torrents` with no `save_path`) keeps
going to the folder this run started with until the server is restarted: fbt has no runtime setter for it.

The engine's own `PUT /api/v1/session/limits` and `/api/v1/session/queue` still set the running limits and
still write nothing: an older client keeps working exactly as it did, and only the settings routes
persist. The completion program is the one setting a client may not name over the product API: it belongs
to the machine the program runs on, so it is set in `config.yaml` and nowhere else, except that the
desktop app that started this engine may name it with the launch secret it made for that run.

### A stream address

A player cannot carry a session token, so this route puts the credential in the address it hands out.
The request names a torrent by either of its hashes in either case (the way fbt-api's own routes take an
id) and a file by its index:

```
POST /api/v1/stream-tokens    { "torrent": "<40 or 64 hex digits>", "file": 0 }

201 Created                   { "path": "/api/v1/torrents/<40 hex>/files/0/stream?token=<t>",
                                "expires_in": 60 }
```

The id in the answer is always the torrent's wire hash in 40 lowercase hex digits, whatever spelling
named it, and the index is plain decimal: that string is what the token is scoped to, byte for byte, so
re-spelling it would hand out an address its own token could not open. `expires_in` is how long the
token may go before somebody uses it. The body is capped at 8 KiB (a bigger one is `413`), because with
logins off this route answers whoever reaches the address and a megabyte of JSON naming one file is not
a request worth buffering. A torrent this library does not have, an index past the end of its list, or
an index naming a pad file gets `404`; a torrent whose metadata has not arrived gets fbt-api's own
`409 no_metadata`, which is what the stream route itself answers for the same torrent; anything that is
not 40 or 64 hex digits gets `400 invalid_id`. All in this API's error shape.

The token's life: it must be used within 60 s of being issued; after that it stays alive while a request
arrives at least every 30 minutes, since a player re-requests its address on every seek and a paused
film must survive; and never beyond 8 hours from the issue. At most 64 are live on one server; once 64
are live, issuing a new token evicts the least recently used one, and tokens that have already expired
are dropped first so they do not count against 64. Only a hash of each token is stored, a token opens
exactly the one file its address names, and log lines name the subject, the torrent and the file but
never the token.

With logins on, a request for the file-stream route may carry that token in `?token=` instead of a
session token: the guard tries a query token as a stream token first, only on the two methods of that
route, only when no `Authorization` header is present, and then as a session token. A stream token is
never accepted as a bearer header, and never on `GET /api/v1/events`. It is not the session either:
signing out (`DELETE /api/v1/auth/session`) does not end a stream that was already handed out.

With logins off there is no credential to hand out: the answer's `path` carries nothing on it and
nothing is stored, because the host-name guard that stands in for a login has already accepted this
request, and the stream route accepts it on the same terms. See [docs/streaming.md](streaming.md) for
what a client does with these addresses, and [docs/reverse-proxy.md](reverse-proxy.md) for playing
through a gateway.

## One library, one run: the lock and the hand-off

The library directory holds `library.lock`, and one run drives it at a time. `serve` takes the lock
before asking any question; a second featherbittorrent pointed at the same library exits with code 3
and the line naming the busy library, changing nothing.

A plain TUI run whose library is held by a running server does not just fail. When `ui.yaml` points
at this library and the config names a server address, the TUI asks, before taking over the terminal:

```
A featherbittorrent server is running on this library. Connect to it? y/n
```

- `y` connects to that server over loopback instead of starting an engine. The connect screen comes up
  prefilled because a connection may need a login this run cannot guess, and the sign-in you complete
  there is borrowed from the running server: it is never written into `ui.yaml`, so the next plain run
  does not wake up pointed at somebody else's login. This is how one person on one machine runs the
  server headless and drives it with the TUI without configuring anything.
- `n` (or a declined offer) leaves with the busy-library line and exit 3, terminal untouched.
- A run whose `ui.yaml` points at some other server asks nothing of this library: those files belong
  to wherever that server runs.

What a normal remote connection remembers lives in `ui.yaml` beside `config.yaml`: which backend the
last run used (`last_used: Local`, or `Remote:` with `url`, `login`, and for that method what it needs
- `user`, `key_path`, a gateway's `token_url` and `client_id`, plus `gateway_key_header`, the name of the
header a gateway in front of that server reads its API key from). The secret half is not in that file: a
connect password lives in the system keychain under its user name, and a gateway key beside it under the
server's address (see [docs/reverse-proxy.md](reverse-proxy.md)'s setup 2). Bad bytes in `ui.yaml` answer
"the local engine", like a missing file does, and are kept aside as `ui.yaml.bad`.

## Debug-only switches

`serve --stop-file <path>` (stop when that file exists) and `serve --offline` (every socket on
loopback: no DHT, LSD, UPnP or NAT-PMP) exist only in debug builds. A release binary does not accept
them at all; they are what this repository's own tests drive a real server with.
