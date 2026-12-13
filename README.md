# dotfiles

```bash
find ~ -name ".*" -maxdepth 1
```

## flow search

`flow search` searches local code, paths and commit history; see
[`docs/flow-search.md`](docs/flow-search.md).

## OMP phone

[`projects/omp-phone`](projects/omp-phone) contains a shareable OMP extension,
Rust companion, and dependency-free browser UI. It controls existing terminal
sessions through OMP's public extension API; it never launches a second agent
against a session. Requires OMP 18.1.11 or newer.

Home Manager installs the companion, registers the extension alongside existing
extensions, and starts a user service on macOS/Linux when custom CLI packages
are enabled and `services.omp-phone.publicUrl` is set. Set the
**machine-specific** HTTPS URL and authorization in your host module:

```nix
services.omp-phone = {
  publicUrl = "https://your-machine.your-tailnet.ts.net/omp/";
  allowedTailnetUsers = [ "you@example.com" ];
  tailnetCapability = "example.com/cap/omp-phone";
};
```

The `macos-aarch64` profile in [`home/hosts/jmq-macos.nix`](home/hosts/jmq-macos.nix)
uses the private URL `https://jordans-macbook-pro-1.taild6d9b.ts.net/omp/`, login
`j@jm.dev`, and capability `jm.dev/cap/omp-phone`. Its policy destination is
`100.125.227.125`. Confirm the current address with `tailscale status` before editing policy.
Other machines need their own hostname and destination. The `publicUrl` option
names the browser-facing URL, including `/omp/`; it does not make the service public.

HTTPS mode requires Tailscale 1.92+ and a member-only application capability.
Merge a grant like this into the **existing** tailnet policy, replacing the
destination with this machine's Tailscale IP and the capability with your configured
name. Do not replace the whole policy:

```json
{
  "grants": [
    {
      "src": ["autogroup:member"],
      "dst": ["100.64.0.10"],
      "ip": ["tcp:443"],
      "app": {
        "example.com/cap/omp-phone": [{"access": true}]
      }
    }
  ]
}
```

Never grant this capability to `*` or `autogroup:shared`. A login header alone
does not prove private-tailnet membership: shared-device users also receive one.
Both the capability and exact login must match; tagged nodes are intentionally
denied. ACLs/grants are additive: audit and narrow any other rule granting shared
outsiders access to this machine's TCP 443. Adding the grant above does not revoke
access granted elsewhere. Keep the node unshared until that policy audit is complete.

Apply Home Manager, open a new shell, and restart the OMP sessions you want to
expose. Without `publicUrl`, only direct localhost access at `/omp/` is accepted;
forwarded requests are rejected. Connect Tailscale deliberately: a stopped client
may retain an exit-node preference. Configure **Serve, never public Funnel**:

```sh
tailscale serve --bg --https=443 --set-path=/omp --accept-app-caps=example.com/cap/omp-phone http://127.0.0.1:8787/omp
tailscale serve status --json
```

Keep `/omp` in **both** the Serve mount and proxy target: Serve strips the mount
prefix before adding the target path. This leaves `/` and other paths available
for sibling services. The companion redirects `/omp` to `/omp/`, and does not
serve its UI or API at the hostname root.

Serve manages TLS; enabling HTTPS certificates may require tailnet-admin approval.
Confirm the proxy is tailnet-only, with no enabled `AllowFunnel` entry. Never add
a WAN/LAN reverse proxy or port forward to the companion. This module does not
change live Tailscale settings, grant capabilities, or enable certificates.

The session cookie, installed-app identity and service worker are scoped to
`/omp/`; notification clicks only reuse OMP tabs. Paths still share a browser
origin, so only put trusted apps on the same HTTPS hostname and port.

When upgrading a root-mounted installation, disable its notifications first,
remove only its old OMP root mapping from Serve, then sign in and reinstall the
OMP Home Screen app using the new URL. Do not reset unrelated Serve mappings.

The HTTP listener is fixed to `127.0.0.1`; extension control uses
`extension.sock` (0600) inside the private state directory (0700), not HTTP or
WebSocket. Every HTTPS route, including assets, health, login and SSE, requires
the authoritative Serve login and membership capability. Missing authorization,
duplicate identity headers and Funnel requests fail closed even with a valid
session cookie. Local processes can impersonate the loopback proxy, so security-key
authentication is still required for API access. The host itself remains trusted.
Only the same OS user/root can reach extension control or authorize enrollment.

On macOS, Home Manager installs Tailscale (see [tailscale on macOS](#tailscale-on-macos)).
[Migrate](#migrating-from-the-app-store) an App Store installation before switching.

### Enroll a security key

From a shell with the companion's environment, authorize one registration:

```sh
omp-phone enroll yubikey-36766394
```

Open the printed private link and choose **Register security key**. The link is
only a five-minute, one-use enrollment authorization; it cannot sign in. Its
fragment is erased before application requests. Once registration starts, a
cancelled or uncertain attempt needs a new local authorization. Do not share the
link or enter your PIN anywhere except the browser/OS security-key prompt.

Successful registration writes one public record to
`~/.local/state/omp-phone/enrolled-yubikey-36766394.json`. It does not grant access.
Copy that public record into `home/yubikeys/` and include it in the corresponding
device's `webauthn` list in `home/yubikeys.nix`. Each record contains `name`,
`origin`, and the library-serialized `passkey`; the private signing key is not
exported. Never invent a credential from the hardware serial number.

`home/omp-phone.nix` generates `services.omp-phone.credentialsFile` from those
lists. The companion trusts only records matching its exact configured origin.
Apply Home Manager and restart the companion before signing in with a newly added
key. Removing a record and restarting revokes it and invalidates browser sessions.
An absent or empty inventory denies login; runtime enrollment files and saved
counters cannot independently add trust.

Open the OMP URL on your phone with Tailscale connected and choose **Sign in with
security key**. Use your enrolled USB/NFC YubiKey and follow the browser's PIN and
touch prompts. There is no machine token to copy or pairing URI to revisit.
On iPhone, add the page to the Home Screen before enabling notifications.

The companion requires user verification and rejects backup-eligible/synced
credentials. WebAuthn challenges are single-use, expire after five minutes, and
are bound to the initiating browser and Tailscale login. Credential counters are
persisted privately before issuing a session cookie. Session cookies expire after
30 days or a companion restart; logout revokes the current browser session.

Do not reset existing key applications during enrollment. This repo's existing
Home Manager OTP hook can swap or delete touch-slot credentials: disconnect the
key before switching if you do not intend that separate hardware configuration.

### Using live sessions

Idle sessions appear first, newest state change first. A working→idle transition
sends one Web Push notification; connecting/reconnecting an idle session does not.
Push uses outbound HTTPS through Apple/Google/Mozilla infrastructure; encrypted
payloads contain machine/session titles and up to 160 characters of the latest
assistant response, with whitespace collapsed. If the transcript ends with a user
message or tool result, or the response is empty, only the session title is shown.
Response previews may appear on your phone's lock screen. Replies sent while the
agent is working are queued as follow-ups. **Stop** interrupts the existing
agent. Questions and approvals remain terminal-only.
The browser shows recent user/assistant text and tool output, not full history or
image previews. Disconnected sessions disappear; stale replies are rejected.

`/phone` reports the current terminal's connection status. Set
`OMP_PHONE_DISABLED=1` before starting OMP to exclude a session. Runtime secrets
and subscriptions live under `~/.local/state/omp-phone`, never in the Nix store.
Push subscriptions survive a companion restart. Disable notifications before
signing out to stop them.

Every write request under `/api/` (sign-in, prompt, stop, sign-out, push
subscription) is recorded as one line with the time, Tailscale login, method,
path and status, never the body. On macOS the lines go to
`~/Library/Logs/omp-phone.log`, which launchd does not rotate.

For development without activating Home Manager:

```sh
nix develop .#omp-phone --command cargo run --manifest-path projects/omp-phone/Cargo.toml -- serve
# In another terminal:
omp -e ./projects/omp-phone
# In another terminal; open the printed localhost enrollment link:
nix develop .#omp-phone --command cargo run --manifest-path projects/omp-phone/Cargo.toml -- enroll dev-key
```

For standalone development, wrap the public enrollment record in a JSON array,
set `OMP_PHONE_CREDENTIALS_FILE` to that file's absolute path, and restart the
server. Use `http://localhost:8787/omp/`, not `http://127.0.0.1:8787/omp/`:
WebAuthn does not accept an IP address as the relying-party ID. Localhost
credentials and HTTPS tailnet credentials are separate. Keep test credentials out
of the tracked hardware inventory.

Run `nix develop .#omp-phone --command cargo test --manifest-path projects/omp-phone/Cargo.toml --locked`
for signed WebAuthn, replay, origin, user-verification, tailnet authorization,
enrollment, persistence, session-ownership, state-transition, push-endpoint,
VAPID signature interoperability, and encrypted-payload checks.
`nix build .#omp-phone` builds the package; new files must be tracked for Git-flake
evaluation. To use the extension outside this repository, copy this project,
build/install its Rust companion, and run `omp plugin install /absolute/path/to/omp-phone`.
Alternatively, import its `home-module.nix` and enable `services.omp-phone.enable`.
Do not register it through both mechanisms.

## YubiKey inventory

[`home/yubikeys.nix`](home/yubikeys.nix) is the shared inventory, keyed by device
name. From another module in `home/`, select a device with:

```nix
(import ./yubikeys.nix).yubikey-36766394
```

Hardware-only entries do not grant access or opt a device into automatic
management. Serial numbers are management identifiers, not authentication keys.
OMP consumes the enrolled public records in each device's `webauthn` list, matching
the exact service origin. Automatic OTP long-press enforcement changes only the key
whose serial `home/common.nix` selects, `yubikey-36766394`; other keys are left
alone, and the build fails if enforcement is on without a serial.

Add purpose-specific public credentials after explicit enrollment; a YubiKey has
no universal public key. SSH, OpenPGP, PIV, and site-specific WebAuthn credentials
are distinct. Each consumer must define which credential purposes and origins it trusts.
Never commit private keys, PINs, management keys, recovery codes, or browser
sessions.

## PostgreSQL

Home Manager runs a personal PostgreSQL 17 server after login on macOS and
Linux. The first service start initializes
`~/.local/share/postgresql/17`; later starts reuse that cluster. PostgreSQL
listens only on the private Unix socket at
`~/.local/share/postgresql/run`, not on TCP.

New shells inherit `PGHOST`, `PGPORT`, `PGUSER`, and `PGDATABASE`, so the
default cluster is directly available:

```bash
pg_isready
psql
```

Inspect the service with `systemctl --user status postgresql` on Linux or
`launchctl print gui/"$UID"/org.nix-community.home.postgresql` on macOS.
Changing the pinned PostgreSQL major version intentionally selects a new data
directory; migrate the existing cluster before changing that pin.

## Google Calendar CLI

Home Manager installs `gogcli` (the `gog` command) on macOS and Linux from
the Nixpkgs revision pinned in `flake.lock`. It is also available in
`nix develop`, or without switching your home configuration:

```bash
nix run .#gogcli -- --version
```

### One-time authorization

1. Create a [Google Cloud project](https://console.cloud.google.com/projectcreate)
   and enable the **Google Calendar API**.
2. Configure the OAuth consent screen. For a personal Google account, choose
   **External** and change the publishing status to **In production**.
   External apps left in **Testing** issue Calendar refresh tokens that expire
   after seven days. Publishing is separate from submitting for verification;
   personal unverified apps can still show Google's unverified-app warning.
3. Create a **Desktop app** OAuth client and download its JSON outside this
   checkout. Do not put credentials or tokens in Git, Nix expressions, or
   Home Manager-managed files: the Nix store is not secret storage.
4. On macOS, explicitly select Keychain, then import the client and authorize
   only Calendar (replace the path and email):

```bash
gog auth keyring keychain
gog auth credentials ~/Downloads/client_secret.json
gog auth add you@gmail.com --services calendar
gog auth list --check
```

The browser consent step is manual; installation never authorizes an account.
The CLI stores the refresh token in Keychain and refreshes access tokens as
needed. Keychain must be accessible to the process running `gog`.
On Linux, use the platform keyring with `gog auth keyring auto`; for headless
machines, provision the encrypted file backend and its password separately
using the [upstream authentication guide](https://gogcli.sh/auth-clients.html).
Do not commit a keyring password or export refresh tokens into shell startup
files. If you authorized while the app was in Testing, authorize again after
publishing with `gog auth add you@gmail.com --services calendar --force-consent`.

### Create events

Create a dedicated **Automation** calendar in Google Calendar, then find its ID:

```bash
gog --account you@gmail.com calendar calendars --json
```

Use that ID instead of `primary` below to target the dedicated calendar.
The following command **creates a real event**; replace the example times and
UTC offsets with the intended local date/time:

```bash
gog --account you@gmail.com --no-input calendar create primary \
  --summary "Dentist" \
  --from "2026-10-05T10:00:00-04:00" \
  --to   "2026-10-05T11:00:00-04:00" \
  --json
```

Add `--dry-run` to preview the request without creating an event. Scripts should
select the account and calendar explicitly, use `--no-input` to fail instead of
prompting, and consume JSON output.
After an uncertain network failure, inspect the calendar before retrying a
create command to avoid duplicate events.

Calendar-only authorization still grants broad Calendar access, not add-only
access or access limited to one calendar. A dedicated calendar organizes writes;
it is not an authorization boundary. No Gmail or Drive consent is needed.
Revoke access through your Google Account's third-party connections when it is
no longer required.

References: [upstream setup](https://gogcli.sh/quickstart.html),
[Google token expiration](https://developers.google.com/identity/protocols/oauth2#expiration).

## Cargo build cleanup

Shared Home Manager packages include `cargo-sweep`. After applying Home Manager,
preview removal of Cargo build artifacts older than 30 days in the current project:

```bash
cargo sweep --time 30 --dry-run
```

Omit `--dry-run` to perform the cleanup.

## Stale worktree cleanup

`git clean-stale` lists every linked worktree of the current repository and why it
is kept: `unmerged`, `dirty` (including untracked files), `locked`, `recent`,
`unknown` (its `git status` or activity lookup failed), `no-trash`, or `stale`. A
stale worktree's HEAD is already in the base branch (default: the branch
`origin/HEAD` names, else `main`, else `master`), it has no changes, and its
HEAD has not moved for `--days` (default 14). Age is the newest of the HEAD
commit and the worktree's last checkout, commit or reset; index refreshes
from prompts and editors do not count.

```bash
git clean-stale            # dry run with sizes
git clean-stale --apply    # move stale worktrees to the trash, then prune
```

`--apply` moves each worktree to the trash on its own filesystem (the home trash, or
`.Trash-$UID` on another writable Linux mount), so space returns when that trash is
emptied. A worktree with no such trash is reported `no-trash` and kept. A move that
fails keeps the worktree and makes the run exit 1. Branches are never deleted.

## omp fan-out

`omp-fan-out` opens one forked omp session per follow-up, each in its own git
worktree and its own WezTerm tab or tmux window, so several follow-ups of one
session run in parallel without sharing a checkout.

```bash
omp-fan-out SESSION 'first follow-up' 'second follow-up'   # print the plan
omp-fan-out --run SESSION 'first follow-up' 'second follow-up'
omp-fan-out --run -n 3 SESSION              # three forks, no initial prompt
omp-fan-out --run --in-place SESSION 'review only'   # no worktrees
```

SESSION is an omp session id prefix or `.jsonl` path. Each fork runs
`omp --fork SESSION PROMPT` in a new worktree `../<repo>-fan-<tag>-<i>` on a new
branch `fan/<tag>-<i>` (`<tag>`: the last 8 letters and digits of the session id),
made by `omp wt add` from the current HEAD; uncommitted changes stay behind. Every
path, branch and worktree entry is checked before anything is created. The
terminal is tmux inside tmux, else WezTerm; `--terminal wezterm|tmux` overrides.

## Agent feedback

[`projects/agent-feedback`](projects/agent-feedback) collects page feedback
for a coding agent. Right-click an element in Chrome, choose **Leave feedback
for agent**, type a note, and press Enter. The extension sends the note, with
URL, element selector and attributes, selection, and browser context, through
a native messaging host into a [Turso](https://github.com/tursodatabase/turso)
database at `~/.local/share/agent-feedback/feedback.db`. A failed save keeps
the draft open with the error.

Read notes with the CLI:

```sh
agent-feedback sites                        # pending counts per origin
agent-feedback list --site https://example.com
agent-feedback take --site https://example.com  # print, then mark consumed
agent-feedback list --include-consumed      # taken notes stay recoverable
```

`take` marks notes consumed only after printing them, so a failed write
leaves them pending. It closes the database while printing, so piping it into
a pager does not block saves from the browser.

Turso lets one process open the file at a time. The host and the CLI each
hold it for one operation and wait up to 5 seconds for the other to finish.
Do not open the file with `sqlite3` or `tursodb` while Chrome or the CLI may
use it: Turso does not support SQLite in another process, and its
experimental multi-process mode has open data-loss bugs.

Home Manager copies the extension to
`~/.local/share/agent-feedback/extension` and registers the host for Chrome
and Chromium. Load it once: open `chrome://extensions`, turn on **Developer
mode**, choose **Load unpacked**, and pick that directory. The manifest key
pins the ID to `dnmbmpladojdfamhgopjbjjccooocmjl`, which the host requires.
After a switch that changes the extension, press its reload button. Tabs open
before the extension loaded need a reload. For `file://` pages, enable
**Allow access to file URLs** on the extension's details page.

## Switchboard

[`projects/switchboard`](projects/switchboard) serves a local page at
<http://switchboard.localhost:8788> that lists every open omp session with
the pull requests, issues, commits, and Slack threads it touches. Chrome and
Firefox resolve `*.localhost` to loopback without setup. The design is in
[`plans/switchboard.md`](plans/switchboard.md).

A session is open when a running omp holds its ownership lease
(`omp session lease`). The daemon reads session transcripts under
`~/.omp/agent/sessions` and never writes there. It grades each link by its
evidence: `created` (`gh pr create`), `branch` (the pull request of the
branch checked out in the session's directory), `acted` (`gh pr merge`, a
comment), `pasted` (a URL you typed), `viewed` (`gh pr view`, `pr://`), or
`mentioned` (the URL only appears in output). `acted` records the attempt: a
merge that GitHub refused still counts. It looks up titles and states with
`gh` for links graded `viewed` or stronger. Lookups, `git` and the lease
query run in the background: a link shows at once and gains its title when
GitHub answers. When GitHub fails, lookups pause for 5 s, doubling up to
5 minutes, and ask for fewer objects at a time.

The page has a rail on the left and a workspace of one or two slots beside
it. The rail lists what needs you, overlaps between sessions (in one
worktree, only sessions that edited the same uncommitted file), the
workstreams sessions fall into, and the open sessions; a slot shows a
session's conversation and details, or an object. `Board` lays the
workstreams out as cards and `Topology` draws sessions and objects as a
graph. Keys are modal, in the manner of vi: `?` lists them, `SPC` opens the
leader menu, and `services.switchboard.keymap` picks `hjkl` or `ijkl`. Two
sessions are related when they link the same object, work on the same
non-trunk branch, wrote at least three of the same files making up 30% of the
smaller session's writes, or one continues the other. Housekeeping files such
as `README.md`, `flake.nix`, and lock files do not count. Sessions closed
within the last 7 days load in a fold-down below the open ones.

A session is working, idle, waiting on you, or failed, and a row says why it
needs you: the question its last turn ended on, the tool call waiting for
approval, or the error that ended its turn, such as a provider's `429`.
While omp retries a failed call on its own, its extension says so and the
session counts as working. When a provider out of quota or down stops
several sessions, the topbar says how many. `R` asks a failed session to
try again: the harnesses have no retry command for a client, so the daemon
sends a message saying what failed, once per failure however often `R` is
pressed, and not to a session that has moved on since.

A session's Details tab shows what its model calls and its subagents' cost,
from the costs the transcripts record; no price is guessed, so calls with
no recorded cost (every Codex, Gemini and Antigravity call) are counted
beside it as `N uncosted calls`, as are transcripts that could not be
read, and a rail row marks such a cost `≥`. `SPC v j` (**Journal**) lists
each whole local day the closed-session window covers, today first: the
sessions active that day with their repository, branch and outcome, the
PRs and issues they created or changed, and the day's spend by provider
and model and by workstream. `j`/`k` move through it and `Enter` opens a
session or object.

A model, reached through `omp -p` with no tools, fills four gaps. It names
sessions omp has not titled and summarizes those whose recap predates the
latest prompt. It groups open sessions into named initiatives. Of the objects
a session links, it picks the ones the session is about, so a row, a header
and a workstream show the pull request being worked on, not every one that
was looked up; the rest stay listed under Details. It infers Slack
threads: a title for a pasted link from the message around it, and a thread
with no link from chat text pasted into a prompt. A name, a group or a
thread it produced is marked `inferred` on the page, and a reply of the
wrong shape is dropped rather than guessed at. Replies are stored, so a
question is asked again only when its inputs change. The default is Opus
5.5 at low reasoning
(`services.switchboard.model`; `null` or `--no-llm` turns model use off).
The Slack rules are untested against real threads.

Click an object for its metadata, the GitHub record, and the transcript text
that named it. Click a session for its conversation: your messages, the
assistant's text, and its tool calls folded to one line each. Type under it
to answer the session; **Stop** ends the turn under way. A message sent
during a turn waits for the turn to end. Text appears as the session writes
it.

Answering needs the session's cooperation. Home Manager installs an omp
extension (`~/.omp/agent/extensions/switchboard`) that connects each
interactive session to the daemon over a private Unix socket. A session
started before the extension was installed has no connection until it
restarts (`omp --resume <id>`); `/switchboard` in a session shows whether it
is connected. A reply to an unconnected session that is open in a terminal
does not reach that terminal, because omp gives a session one owner. The
daemon forks the session, sends the reply to the fork, and marks the
terminal's copy superseded. A closed session, and one started from the
page, runs under the daemon: omp in its RPC mode (`omp --mode rpc`), the
others over ACP (`agy acp`, `gemini --acp`). Claude Code, Antigravity,
Gemini and Codex sessions are listed and read from their own transcripts.
Driving a Claude session needs the `claude-code-acp` adapter
(`services.switchboard.claudeAcpBin`), which nothing here installs.

Typing `/` in the reply box lists the session's slash commands, and the
magic words in an omp session's draft (`ultrathink`, `workflowz`, the ones
in [`MAGIC_WORDS.md`](home/.omp/MAGIC_WORDS.md)) show below it. A session
the daemon runs takes any command omp offers. A session in a terminal is
different: omp's extension API sends text without running commands, so
Switchboard carries out `/compact [focus]`, `/model <provider/id | @role>`,
`/effort <level>`, `/plan` and `/goal <objective | pause | resume | drop>`
itself, also under omp's aliases such as `/models`. Switchboard refuses any
other command the session knows, and the forms only the terminal offers (a
bare `/model` picker, `/compact soft`), offering to paste them into the
terminal's composer, where Enter runs them. When it cannot read omp's command
list, it refuses every `/word` this way. omp's terminal-only commands such as
`/settings` are not in its list and reach the model as plain text.

The page can read transcripts and type into agents, so it requires a
sign-in. `switchboard open` opens it signed in: in a Chromium app window
where one is installed, otherwise in the default browser. On macOS
`switchboard-desktop` (also `Switchboard.app`) is a window of its own, with
a count of sessions that need you in the menu bar. It posts a macOS
notification when a session newly needs you; clicking it opens that session.
What already stood when it started is not posted, and nothing is posted twice
when the daemon restarts. Allow notifications when macOS asks; the
Notifications item in the Switchboard menu turns them off, and says when
System Settings blocks them, with a way to open that setting. In a browser,
`SPC N` turns on web notifications of the same alerts, except for the
session on show while the page has focus.

To sign in a browser you opened yourself:

```sh
open "$(switchboard login-url)"   # xdg-open on Linux
```

The cookie lasts a year. `login-url` prints the token, and the command above
puts it among the arguments of `open` for a moment, where other users of the
machine can read it; `switchboard open` hands over a ticket that works once
instead. The token lives in the state directory, readable only by you. The
server listens on loopback only and refuses requests with a foreign `Host`
or a cross-site `Sec-Fetch-Site`. Do not proxy it to another host.

```sh
# Print the graph as JSON once. While the daemon runs, this asks the daemon.
switchboard dump
switchboard dump --history   # recent closed sessions
# Without a daemon it reads the sessions itself; --no-llm keeps it from
# asking the model what the state directory holds no answer for.
switchboard dump --no-llm
# The same over HTTP.
curl -s -H "Authorization: Bearer $(switchboard login-url | sed 's/.*#token=//')" http://switchboard.localhost:8788/api/graph
# Pin a link to a session, answer it, or stop its turn; see `switchboard act --help`.
switchboard act pin <session-id> https://github.com/owner/repo/pull/1
```

`SPC a t` (or **Tidy Worktrees** on a worktree) lists every worktree of its
repository and what tidying would do with each. It keeps the main worktree
and any that is locked, has a session that may be running in it, holds
another worktree, has a rebase, merge or bisect under way, keeps submodule
repositories in its git metadata, has unresolved conflicts, or has untracked
files too large to commit. It moves a clean one to the Trash, first commits
the uncommitted work of the others to a new `rescue/<directory>` branch the
way `git stash` does (staged and unstaged versions both kept), and moves the
record of a directory that is gone to the Trash, rescuing its commit when no
branch or tag holds it. Moves and prunes start ticked, rescues do not, and
**Apply** reads each ticked worktree again and skips it if anything changed.
Nothing is deleted: the folder, ignored files included, and its git metadata
(`.git/worktrees/<name>`) go to `~/.Trash` (the XDG trash on Linux) by
renames on the same volume, and moving both back restores the worktree. No
`git worktree prune` runs, so other records are left alone. The only branch
deleted is a merged one that is not the default branch, and only at the
commit the plan showed.

Home Manager runs `switchboard serve` at login when `services.switchboard.enable`
is set; it defaults to `jmq.packageSets.customCli.enable`. State lives in a
[Turso](https://github.com/tursodatabase/turso) database under
`~/.local/state/switchboard`; moving that directory away costs a rescan and a
new sign-in. The database cleans itself once a day: it drops rows unused for
30 days plus the history window, and everything stored about a session whose
file was deleted.
Turso lets one process open the file at a time, so `switchboard dump` and
`switchboard act` ask the daemon while it runs. On macOS the log is
`~/Library/Logs/switchboard.log`, which launchd does not rotate. Each event
is one line with a UTC timestamp, level and module. `SWITCHBOARD_LOG` takes
a [tracing filter](https://docs.rs/tracing-subscriber/0.3/tracing_subscriber/filter/struct.EnvFilter.html)
such as `switchboard=debug`, which also logs how long each refresh phase
and each background fetch took; the default is `warn,switchboard=info`.

Run the tests with
`cargo test --manifest-path projects/switchboard/Cargo.toml --locked` and
`node --test projects/switchboard/extension/index.test.ts`.

## Thermal logging

`flow thermal` reads temperatures from the BMC (`ipmitool sdr`, where the board
has one) and the OS (hwmon on Linux, SMC/HID sensors on macOS), and fan speeds
from the BMC. A sampler appends one JSON line per run to a daily file and gzips
each finished day; nothing is deleted unless `flow thermal sample` is given
`--keep-days N`:

- **jmws:** the root `flow-thermal` systemd timer runs every 30 s, writing
  `/var/log/flow-thermal/` readable by every user, with `--limit VRM=85`
  ([`nixos/hosts/jmws-thermal.nix`](nixos/hosts/jmws-thermal.nix)). Alerts go
  to the journal (`journalctl -u flow-thermal -p warning`) and the i3 bar block
  turns yellow 10 °C before a limit and red at it.
- **macOS:** a launchd agent samples every 60 s into `~/Library/Logs/flow-thermal/`
  and shows a notification when a sensor starts alerting (past 105 °C).

```bash
flow thermal history --since 30m    # per sensor: now, min, max, when, alerts
flow thermal read                   # live, unlogged; BMC sensors need root
flow --output json thermal history  # for scripts and agents
```

A temperature alerts at `--alert-at` (default 90 °C) or the first matching
`--limit PATTERN=CELSIUS`; any sensor the BMC flags alerts too. Each sensor
notifies once when it starts alerting, not on every sample.


## bootstrap

```bash
# Fresh macOS bootstrap:
curl --proto '=https' --tlsv1.2 -sSf -L \
  https://raw.githubusercontent.com/jmqd/dotfiles/master/bin/bootstrap-macos.sh | bash
```

The macOS bootstrap downloads the Determinate Nix installer to a temporary file,
prints its SHA-256 hash, and then runs that file. To inspect the installer
without executing it, run the bootstrap with
`DOTFILES_DETERMINATE_NIX_VERIFY_ONLY=1`; it will print the installer path and
the exact `sh ... install --determinate` command to run after manual review.

```bash
# Existing checkout with Home Manager (macOS or standalone Linux):
mkdir -p ~/src
git clone https://github.com/jmqd/dotfiles.git ~/src/dotfiles
bash ~/src/dotfiles/bin/hm-switch.sh
```

On the work Mac, set `HM_PROFILE=work` for the first switch (or prefix
`bash` with it in the bootstrap pipe). The work profile exports
`HM_PROFILE=work`, so later `just switch` runs select `#work-macos-aarch64`
and skip personal-only modules such as the Xcode install.

```bash
HM_PROFILE=work bash ~/src/dotfiles/bin/hm-switch.sh
```

Binaries come only from `cache.nixos.org` and the Nix installer's defaults.
Earlier versions of this repo also trusted the Nix community binary cache. On a
Mac that was set up then, remove it once:

```bash
sudo /bin/bash ~/src/dotfiles/bin/remove-nix-cache.sh
```

This removes the `dotfiles-cache.conf` include from `nix.custom.conf`, renames
the old file to `dotfiles-cache.conf.removed`, and restarts the daemon. Packages
that only that cache carried, such as `wezterm` between nixpkgs builds, are then
built locally. Check the result:

```bash
nix config show substituters
nix config show trusted-public-keys
```

Neither should mention `nix-community.cachix.org`.

`bin/hm-switch.sh` also trusts the homelab CA (`pki/homelab-ca.crt`) so
`https://*.internal` works in browsers and CLI tools. The CA is limited to
`.internal` names, `192.168.1.0/24` and tailnet addresses. The script checks
first and asks for `sudo` only when the CA is missing. On macOS, the System
keychain may also show a confirmation dialog. It skips `work-*` targets. To run
it alone:

```bash
bash ~/src/dotfiles/bin/setup-homelab-ca.sh
```

It supports macOS and Linux with `update-ca-certificates` (Debian, Ubuntu) or
`update-ca-trust` (Fedora, Arch). NixOS hosts set
`security.pki.certificateFiles` instead. Firefox on Linux keeps its own
store; import the CA there by hand. The homelab repo owns the CA; copy
`nixos/homelab-ca.crt` here if it is ever reissued.

Home Manager (`home/tls.nix`) also exports `SSL_CERT_FILE`,
`NIX_SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS`, `CURL_CA_BUNDLE`, `GIT_SSL_CAINFO`,
`REQUESTS_CA_BUNDLE`, `PIP_CERT`, `AWS_CA_BUNDLE`, `HTTPLIB2_CA_CERTS` and
`GRPC_DEFAULT_SSL_ROOTS_FILE_PATH` so tools with embedded roots use one store.
OMP's Bun runtime, botocore and httplib2 ignore the system store without them;
gRPC ships its own roots file. On NixOS the variables point at
`/etc/ssl/certs/ca-certificates.crt`. Elsewhere they point at a pinned Nixpkgs
bundle that distrusts the roots behind the compromised eMudhra intermediates
(CVE-2026-111943) and adds the homelab CA. `work-*` targets leave the
variables unset, because corporate TLS-inspection CAs may live only in the
keychain or `/etc/ssl/cert.pem`. To check a shell, run
`curl https://dv-g3b-emudhra.we-have-a-problem.com/`; it must fail with a
certificate error. On macOS, apps that skip the shell environment still read
`/etc/ssl/cert.pem`; see <https://emudhra.we-have-a-problem.com/#macos-curl>
to patch it.

`home/npm.nix` sets npm and Yarn to skip dependency lifecycle scripts and npm
to resolve only versions published at least 7 days ago. Override per command
with `--ignore-scripts=false` or `--min-release-age=0` when a project needs it.

Raycast is the Option-Space launcher on macOS. If that shortcut was changed,
open **Raycast Settings → General** and set **Raycast Hotkey** to Option-Space;
Raycast does not provide a supported noninteractive hotkey setter. Home Manager
owns the running Raycast process so old Nix-store versions cannot compete for
the global shortcut; the agent sets `KeepAlive`, so launchd relaunches Raycast
after a crash or quit. launchd may defer `RunAtLoad`/`KeepAlive` spawns
indefinitely, so activation also `kickstart`s the agent after reloading it.
The agent uses `open -W -g`, not `-j` (launch hidden): hidden launch can leave
Raycast's window off-screen even when it receives the hotkey. After changing
the agent, run `bin/hm-switch.sh` to restart it.

```bash
# NixOS host rebuild (jmws):
mkdir -p ~/src
git clone https://github.com/jmqd/dotfiles.git ~/src/dotfiles
sudo nixos-rebuild switch --flake ~/src/dotfiles#jmws
```

```bash
# Optional private/personal follow-on step:
# only recommended if your name is "Jordan McQueen" ;)
bash ~/src/dotfiles/bin/link-private-data.sh
```

Home Manager modules remain the canonical source of user-facing config, but
`jmws` applies them through `nixos-rebuild --flake`. The private-data linker is
only for the small set of personal files that still live outside the public
flake.

The private-data linker intentionally does not install `~/.git-credentials`.
Use SSH remotes or the platform Git credential helper instead. On macOS, Home
Manager configures `osxkeychain`; if a legacy plaintext `~/.git-credentials`
file exists, remove it and rotate any personal access tokens it contained.

## git hooks

The dev shell (`nix develop`, or direnv entering the checkout) sets
`core.hooksPath` to `.githooks`. To enable the hook without it:

```bash
bash ~/src/dotfiles/bin/setup-git-hooks.sh
```

The pre-push hook scans the worktree and every commit on a local Git ref that
the remote being pushed to does not already have. Removing a secret in a later
commit does not make it safe to push; rotate the credential and remove it from
the outgoing history first. `bin/lint-secrets.sh --history` rescans all refs.

## nix tooling

```bash
# Enter a dev shell with just/gitleaks/shellcheck/shfmt and bootstrap deps
# (git/python3/awscli2)
nix develop

# Run the repo's canonical lightweight automated checks
just check

# Equivalent lower-level command
nix flake check

# Audit pinned dependencies and report available upgrades or known residual
# upstream advisories
just audit-deps

# Build or run the pinned oh-my-pi agent (`pi` is kept as an alias)
nix build .#pi
nix run .#pi -- --version
nix run .#omp -- --version

# Build or run the local flow jm.dev personal CLI
nix build .#flow
nix run .#flow -- --help

# Run credential-pattern lint manually
nix run .#secrets-lint

# Preview what has been idle for 36 hours (see "Cleaning idle files")
just clean-stale --dry-run

# Periodically scan Git history for committed secrets. Current allowlists cover
# ignored local caches and old vendored oh-my-zsh dotenv sample-token docs.
bin/lint-secrets.sh --history
```

Validation sources are filtered in `flake.nix`: formatting checks include their
listed scripts or all discovered Nix files; targeted tests include their helpers
and fixtures. Unrelated edits can reuse those check results. When a test gains a
helper or fixture, add it to that check's `checkSource` list. Secret scanning
is not narrowed; it covers the whole tracked repository.

Dependency auditing uses tools from `flake.lock` and checks the Cargo lockfiles
of `pkgs/flow`, `pkgs/voxtype`, `projects/omp-phone`, `projects/spotify-export`,
and the pinned googleworkspace CLI and trueflow sources. New advisories fail
the audit rather than being automatically allowlisted. The phone companion
signs VAPID tokens with P-256 and encrypts push payloads with ECE directly,
without a general-purpose JWT/RSA dependency chain.

Agent writing guidance is defined once in [`home/writing-style.nix`](home/writing-style.nix).
Home Manager substitutes it verbatim for `@writingStyle@` in `.in` templates,
then installs the normal filenames without `.in`. This covers global instructions
for OMP, Pi, Claude, and Codex; commit and review prompts; and Git's commit
template. OMP's `PERSONALITY.md` uses the same string without replacing its tool
or workflow instructions. Edit the Nix string to change the shared wording, then
apply it with `bin/hm-switch.sh`. The terse `caveman` skill
(`home/.pi/agent/skills/caveman.md`) turns on only when explicitly requested.

## Pinned binaries

Apps and CLIs that track upstream ahead of nixpkgs read their version, download
URLs, and hashes from `pins/<name>.json`. `flow pin` is the only writer:

```bash
# Compare every pin with its upstream release feed
flow pin check

# Download, hash, and write the newest release, then build the package that
# uses it. A failed build restores the previous pin.
flow pin bump omp claude-code

# Bump every outdated pin
flow pin bump
```

Managed pins: Antigravity CLI, Claude Code, Codex desktop, Gemini, Gemini CLI,
Hex CLI, OMP, Spotify, Tailscale, WhatsApp, Wispr Flow and xcodes. Gemini's and
Spotify's URLs are unversioned, so checking them downloads the DMG and reads
the version from its `Info.plist`. A release whose artifact changes without a
new version fails instead of moving the pin. `notion-cli`, `oracle`, and
`voxtype` are reported but need lock-file work, so `flow pin` prints the manual
step instead of bumping them.
`just audit-deps` runs `flow pin check`. Bumped apps reach the machine on the
next `bin/hm-switch.sh`.

Hand-installed copies of apps that Home Manager now manages are listed in
`home/darwin/retired-apps.nix`. Each switch moves a listed app to the Trash
when its bundle ID matches and it is not running; anything else is left alone
with a message.

## Cleaning idle files

`clean-stale` deletes regenerable files that nothing has touched for 36 hours,
then runs the garbage collectors it finds. Home Manager links
`bin/clean-stale.sh` into `~/.local/bin`; `just clean-stale` runs it from the
checkout. It prints the plan and asks before deleting anything.

```bash
clean-stale --dry-run              # print the plan only
clean-stale                        # print the plan, then ask
clean-stale --age 3d               # threshold: N or Nh hours, Nd days
clean-stale --yes                  # skip the prompt; required without a TTY
clean-stale --root ~/src --dry-run # search only ~/src for projects
```

Once idle, it deletes Rust `target` dirs (or the idle profiles and per-task
dirs inside a busy one), tagged build caches, per-app and package caches
(`~/Library/Caches`, `~/.cache`, npm, bun, yarn, Go modules, rustup downloads),
the caches of Chromium and Electron profiles (`Cache`, `Code Cache`,
`Service Worker/CacheStorage`, `*_crx_cache` in a dir with Chromium's
`Local State` or `Network Persistent State` file, in
`~/Library/Application Support` or `~/.config`),
Xcode DerivedData, your temp files, clean linked git worktrees, linked
worktrees whose whole diff (commits, uncommitted changes, untracked files) the
default branch already holds locally or on origin, as after a squash merge,
orphaned omp task copies, stale worktree entries, Nix `result*` out-links and
`.direnv` dirs, profile generations past the newest five, idle dylint drivers
(which cargo-dylint rebuilds on demand), and versioned rustup toolchains that
nothing else selects.

Then it runs `docker`/`podman image prune` for images no container uses that
were created before the threshold and `docker builder prune` for build cache
unused within the threshold; containers, networks, and volumes stay, since a
stopped container can hold state. When a nightly toolchain is already installed,
`cargo +nightly -Zgc clean gc` removes the extracted crate sources and git
checkouts that cargo's usage log shows unused for the threshold; both rebuild
offline. It never installs the nightly, and cargo's own GC still handles
downloads. Last come `flatpak uninstall --unused`, `xcrun simctl delete
unavailable`, and `nix-store --gc`.

Idle means nothing was written, renamed, or held open by a process within the
threshold. Reads count only where the filesystem records them: Linux relatime
records at most one read a day, and macOS records only the first read after a
change. A cache that is only read can therefore look idle on macOS; its tool
rebuilds it on next use.

It keeps:

- caches that hold installs or models (playwright, puppeteer, huggingface, ...)
  and anything holding a socket or FIFO;
- git checkouts with uncommitted changes, stashes, dependent worktrees, or
  commits no remote or tag holds, except linked worktrees whose diff the
  default branch holds; a worktree stays if its diff touches a path the
  default branch has changed since. The plan deletes around them and lists them
  under "Kept or skipped". This also covers checkouts inside cache folders:
  the cache entry is cleaned around them;
- git checkouts whose own config can run commands (a filter, a diff or merge
  driver, `textconv`, or an include), and checkouts with submodules or
  embedded repositories. These are kept without being inspected;
- linked worktrees with ignored files that are not build output, such as
  `.env`;
- dev shells of projects that a process has open;
- undated toolchain channels (`stable`, `beta`, `nightly`), and versioned
  toolchains that the default, an override, a dylint driver, or a
  `rust-toolchain` file under `$HOME` selects; "Kept or skipped" names the
  selector of each. A narrower `--root` skips toolchains;
- everything in the trash: `~/.Trash`, `$XDG_DATA_HOME/Trash`, and per-volume
  `.Trashes` and `.Trash-UID` dirs.

Each entry is checked again just before deletion. Run it by hand; it is not
scheduled.

It runs on macOS and Linux under bash 3.2 or later with BSD or GNU tools. It
finds open files with `lsof`, or `/proc` on Linux without it. Filesystem walks
(discovery, idle checks, sizes) run one per CPU.

## Nix storage maintenance

Keep the current generation and four rollback generations for each user profile:

```bash
profiles="${XDG_STATE_HOME:-$HOME/.local/state}/nix/profiles"
nix-env --profile "$profiles/home-manager" --delete-generations +5
nix-env --profile "$profiles/profile" --delete-generations +5
nix-store --gc
```

Generation pruning removes rollback points, not the active configuration. Garbage
collection removes only unreferenced store paths; discarded build results may need
to be downloaded or rebuilt later. Determinate Nix already runs automatic GC, so
do not add a competing scheduled collector. If macOS denies access to an old app
bundle, resolve App Management permission rather than changing store permissions.
`clean-stale` applies the same generation policy to generations older than its
threshold, then runs `nix-store --gc`.

Inspect project `rust-toolchain` files and `rustup override list` before using
`rustup toolchain uninstall VERSION`; different selectors such as `1.93` and
`1.93.0` are not interchangeable. `clean-stale` matches selectors exactly.

Nix builds of `flow` and `omp-phone` do not use rustup or the Nixpkgs `rustc`.
They use the newest stable toolchain in the locked `rust-overlay` input, so
`nix flake update rust-overlay` advances their compiler.

## direnv

```bash
# After Home Manager enables direnv + nix-direnv:
cd ~/src/dotfiles
direnv allow

# After that, entering this repo should auto-load the flake dev environment.
```

## home manager

Standalone Home Manager targets are for macOS and non-NixOS Linux only. `jmws`
is managed through `sudo nixos-rebuild switch --flake ~/src/dotfiles#jmws`.

```bash
# Apple Silicon macOS (uses current user/home)
HM_BOOTSTRAP_USER="$USER" nix run github:nix-community/home-manager -- switch --impure --flake ~/src/dotfiles#macos-aarch64

# Linux x86_64
nix run github:nix-community/home-manager -- switch --flake ~/src/dotfiles#linux-x86_64

# Linux aarch64
nix run github:nix-community/home-manager -- switch --flake ~/src/dotfiles#linux-aarch64
```

Activation installs Rust through `rustup` only when the requested compiler is
missing, and adds missing components; it never updates an existing toolchain.
Run `just rust-update` (or `bin/bootstrap-rust.sh --update stable`) for that.
If the bootstrap fails, activation only warns, so first activation can finish
offline; set `HM_STRICT_RUST_BOOTSTRAP=1` to make failure abort the switch.

## tailscale on macOS

`home/darwin/tailscale.nix` pins the official signed, notarized standalone `.pkg`
for Apple Silicon. The official installer places the GUI in
`/Applications/Tailscale.app`; the Nix `tailscale` command runs that app's bundled
CLI. There is no separate `tailscaled` service or Nix-store GUI installation.

Home Manager retains the pinned package in its activation closure and installs
it automatically when the app is absent or its version differs from the pin.
A matching standalone installation needs no installer run or sudo prompt.
When installation is needed, activation checks package signing/notarization and
invokes Apple's installer via sudo. Run the switch from an interactive terminal
so sudo can request your administrator password.

The activation refuses the App Store variant, unexpected target bundles/symlinks,
detected duplicate apps, and running CLI-only daemons. These conflicts and
installation failures **fail the switch**, rather than silently leaving the
wrong version installed. Home Manager dry runs do not execute the installer.
Installation can restart Tailscale and interrupt the VPN; macOS extension
approval and Tailscale sign-in cannot be bypassed by Nix.

### migrating from the App Store

1. Follow [Tailscale's variant migration instructions](https://tailscale.com/docs/concepts/macos-variants):
   quit Tailscale, remove the App Store app, empty Trash, and **reboot before
   installing the standalone variant**. Do not manually delete settings or
   Keychain entries. Home Manager never performs this removal or reboot.
2. After reboot, run the normal switch:
   ```bash
   bash ~/src/dotfiles/bin/hm-switch.sh
   ```
   Enter your administrator password if requested. The switch installs the
   pinned app and CLI. Approve macOS's system-extension prompts and sign in if
   requested.
3. Run `tailscale version` and `tailscale status`.
   Verify the node's DNS name/IP and your exit-node choice: identity and settings
   are not guaranteed to survive a variant change. Update the machine-specific
   OMP URL and tailnet grants if necessary, then follow the private Serve setup
   above. Installing the app does not configure OMP Serve or tailnet policy.

For updates, run `flow pin bump tailscale` (see [Pinned binaries](#pinned-binaries)),
then switch Home Manager. No second installation command is needed. The pin is
independent of `flake.lock`; `nix flake update` alone does not advance it.
Activation restores the exact pin, including replacing a newer installed version
with an older pin. Disable automatic app updates in Tailscale's settings to avoid
competing with Nix; otherwise the next switch restores the pinned version.

## wispr flow on macOS

`pkgs/wispr-flow` pins Wispr's signed DMG for Apple Silicon.
`home/darwin/wispr-flow.nix` copies the app to `~/Applications/Wispr Flow.app`
during the normal `hm-switch`. It does not use `copyApps`: Wispr Flow asks to be
moved unless its bundle sits directly in an Applications folder, which rules out
`~/Applications/Home Manager Apps/` and Nix-store symlinks.

The pin is a floor. Activation installs the app when it is absent or older than
the pin and keeps newer versions from Wispr's in-app updater. It never downgrades.
It skips replacing a running app and refuses symlinks or other apps at that path.
Replaced bundles go to `~/.Trash`. Grant Microphone and Accessibility access in
System Settings the first time you run Wispr Flow.

For updates, run `flow pin bump wispr-flow` (see [Pinned binaries](#pinned-binaries)).

## xcode on macOS

`home/darwin/xcode.nix` installs Xcode during the normal `hm-switch` when
`/Applications` holds no Xcode (any `Xcode*.app`, including App Store and beta
installs). It runs `xcodes install <version> --select` with `aria2` for the
download, which accepts the license, runs first-launch setup and selects the
new Xcode. An existing Xcode is never upgraded or replaced.

Apple serves Xcode only to a signed-in Apple ID. The first install prompts for
the Apple ID, its two-factor code and the macOS password, so run the switch
from a terminal. xcodes keeps the Apple ID password in the keychain for later
runs. A failed or skipped install warns and lets the rest of the switch finish;
run `xcode-install` to retry.

`jmq.xcode.version` sets the version (default `26.6`; Xcode 27 requires macOS
26.6). The work profile sets `jmq.xcode.enable = false`. `xcodes` itself is the
signed, notarized release binary pinned in `pins/xcodes.json`; nixpkgs builds
it from source with an uncached Swift toolchain. Bump it with
`flow pin bump xcodes`.

## home manager backup mode

`bin/hm-switch.sh` is only for standalone Home Manager, not NixOS hosts like `jmws`.

```bash
# Default path: auto-detects this machine and backs up conflicting files with
# the suffix ".hm-backup"
bash ~/src/dotfiles/bin/hm-switch.sh

# Override the suffix if you want a different backup extension
HM_BACKUP_EXT=pre-hm bash ~/src/dotfiles/bin/hm-switch.sh
```

For standalone Home Manager, the backup behavior is a command-line flag
(`-b <extension>`), not a persistent flake option, so `bin/hm-switch.sh` passes
it on every switch.
