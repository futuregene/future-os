# Remote connection: product design, technical plan, and development plan

> ([中文](CONNECTION.zh-CN.md)) This file is the single maintained source for
> the Desktop—platform service/NATS gateway—mobile remote connection material,
> including product background, existing wiring, module boundaries, pairing and
> permissions, disconnect recovery, state sync, technical plans, and
> development acceptance. Remote v2's end-to-end encryption, pairing trust,
> migration, and wire protocol are in [REMOTE_E2EE.md](REMOTE_E2EE.md); its
> security contract supersedes this document's earlier "trust the relay
> content" boundary. The [product document](PRODUCT.md) keeps the feature
> entry; this file is the only maintenance location for this domain's design
> and contract.

The [Remote package development plan](../../architecture/remote-package-development.md)
tracks the proposed Rust/TypeScript protocol, client and server extraction and
its host interfaces. Those package and future CLI/TUI integration targets are
planned; this document continues to describe the existing product and connection
contract, with E2EE governed by the security document linked above.

Review date: 2026-09-14. Source baseline: FutureOS `2774e4a9` plus this
document's own change candidate, and the local future-server `bbd6c23`; the
server-side baseline does not represent the actual online deployment. The
multi-device control, presence and standby material in §2.2.3 describes code as
of 2026-10-22, later than that baseline. The text
marks "current", "goal", and "to be verified" separately — plans must not be
written as implemented capabilities. This document does not cover model-provider
HTTP, IM channels, or other network subsystems.

**Implementation scope decision: future-server is not modified this round; the
existing business and pairing flows are kept.** This round's refactor only
changes FutureOS's Desktop and mobile clients, reusing the existing platform
API, pairing database, JWT permissions, and NATS deployment. When a pairing
creation or claim result is uncertain, regenerating the QR code and re-scanning
is accepted; the daily disconnect, renewal, and state sync after a completed
pairing still auto-recover per this document. Server-side changes are deferred
due to test and integration complexity; the related issues and future
directions stay in section 9's backlog — not permanently abandoned nor already
resolved.

**Compatibility constraint: keep the normal path unchanged, fix the anomaly
paths.** Keep the "Desktop generates QR/pairing code → phone scans or pastes →
existing identity handshake → view and control sessions" flow, add no user
confirmation steps, and never require already-paired devices in normal use to
re-pair. Account ownership, the one-phone pairing rule, authorization scope,
approval and tool-execution semantics, session data ownership, and existing
setting defaults are unchanged. Connection supervision, candidate handoff,
credential consistent-commit, and sync versions are internal implementation
optimizations; status display should be more accurate, and timeouts, cancels,
and late results should have deterministic handling — keeping old behavior is
not a reason to keep a defect.

## 1. Product background and interaction principles

Phone remote control lets a paired phone continue sessions on the same
computer; tools still execute on the computer locally. The pairing code and QR
code mean "the phone can now safely connect to this computer", not merely a
registration credential, so they must be shown only after the desktop-side
connection is actually ready.

**Product background and security boundary: remote must be visible and
controllable.** Phone remote AI can indirectly trigger local file access, tool
calls, and command execution; users need a remote entry they can see directly
and actively close. The Desktop is that entry: in GUI mode, when the user
closes the Desktop they should be able to confirm the machine no longer accepts
new remote operations through the phone; the standalone `futureos-headless` entrypoint uses the
occupied terminal and Ctrl+C as the visible, controllable run boundary. A
background Agent staying alive must not implicitly enable or maintain remote
capability. This is a product trust boundary, not an implementation detail that
may be relaxed for connection stability.

- **Remote capability belongs to the Desktop process.** Pairing, gateway
  connection, remote command entry, and its recovery tasks are managed by the
  Desktop; not migrated into the resident Agent, and not bypassing the Desktop
  lifecycle via tray keep-alive or mobile wake-up. The user can explicitly
  choose the headless foreground mode, but no service is auto-registered and
  nothing moves to the background. The Agent can still serve local clients, but
  its being alive does not mean the phone remote entry is still open.
- **Closing Desktop = remote connection disconnected.** When a GUI user closes
  the main window or exits the app, the window must not be silently hidden
  while remote operations keep being accepted; headless mode's Ctrl+C/exit also
  closes the entry. Minimizing or switching to another app is not closing.
  Remote on, connecting, and disconnected must have clear states in the
  corresponding UI or terminal. Ordinary GUI open is not authorization to
  enable remote; running `futureos-headless` means starting the phone remote entry.
- **Automatic recovery obeys user intent.** Network, credential, and sync
  recovery only happen while the Desktop is still running and remote access is
  still allowed. After an active disconnect, old requests, retry timers, and
  late callbacks must not re-enable remote. Reopening the Desktop can only
  recover per the remote desktop switch the user left on — that switch is the
  saved preference, and it is shown as itself — being paired or the phone being
  online cannot alone trigger recovery.
- **Disconnect is measured by the local machine stopping to receive.** Closing
  the entry does not depend on the phone receiving an offline notice, cloud
  confirmation, or JWT expiry; the phone-side offline notice and heartbeat
  expiry are for display updates. Disconnect-keeps-pairing and unpair are two
  actions; keeping credentials does not mean remote control is still possible.
- **Sidecar mode exits together with the Desktop.** When the Desktop actually
  exits, the remote entry closes and the Agent sidecar it started is
  terminated, ending in-progress Agent conversations; this is an accepted
  product behavior — no background Agent is left for remote task continuity.
  Existing running tasks keep reusing the unified exit-confirmation and
  interruption flow. Clicking only Remote "Disconnect" is not exiting the
  Desktop and must not kill local conversations in passing. Agents started by
  dev scripts or externally managed still follow process-ownership rules, but
  regardless of whether the Agent is alive, the phone remote entry must
  disappear after the Desktop exits.
- **Architecture optimization happens within this boundary.** In the Desktop
  backend, separate pairing management, connection supervision, command
  routing, and state sync, unifying cancellation, generation isolation, and
  data authority; extending remote availability beyond Desktop close is not an
  optimization goal. Frontend hot-reload can keep the connection; Desktop
  process rebuild is allowed to disconnect, recovering per the connection
  policy after restart.

The above are product constraints and the acceptance basis for the follow-up
refactor; they do not claim every current exit, race, and task-termination path
is already verified compliant.

- After the user starts pairing from "Add a device", the UI immediately shows
  "Establishing a secure connection; the QR code will appear when the
  connection is ready."; this hint matches the button height, with no
  low-contrast disabled button shown meanwhile and no content below jumping.
- The desktop shows the QR code only after completing gateway authentication,
  key subscriptions, and the first online confirmation, indicating the entry is
  ready; after the phone claims it, both sides must still complete the identity
  handshake before pairing is confirmed and control allowed. "Waiting to scan"
  must not be stated as "phone connected", and the phone handshake must not be
  a precondition for showing the QR code. When the desktop cannot connect, no
  scannable-but-unusable QR code is shown.
- Remote status uses a green dot for connected, yellow for connecting or
  auto-recovering, and red for a disconnect needing user handling. Yellow
  appears only when a connection or recovery action is actually running; after
  failure with no retry task running it must be red — "recovering" must not
  mask a static state.
- Auto-recovery requires no user action; with the Desktop still running, remote
  access still allowed, the network recovered, and the pairing still valid, it
  should return to connected automatically.
- Only terminal states — auto-recovery stopped, service refused connection, or
  pairing revoked — show a handling page. The hint is fixed as the three layers
  "status, reason, remedy", e.g. "Pairing invalid / Pairing invalid (PA001) /
  Re-pair by scanning the QR code in desktop management". No internal
  terminology like NATS, JWT, connection generations, or retry counts is
  exposed to users; the mobile connection lifecycle no longer pops transient
  error banners.

Phone-side (Android / iOS) post-pairing experience:

- **Pairing and first screen**: scan the desktop QR code or paste the pairing
  code manually; the QR code is valid for 5 minutes and usable only once. On
  launch the local Desktop registration is read first: as long as a
  registration exists — regardless of connection, credential, or revocation
  state — the paired page with the Desktop Header is entered stably, with
  connection status updating in the background; only with no registration at
  all does the scan page appear. A phone with machines always has one *open* (a
  stale or missing selection moves to the first machine left), because every
  page behind the app reads one: "no machine selected" is a chooser with no back
  affordance, and that is not a state a phone holding machines should sit in.
  The paired management page can add a new scan; the scan page only offers back,
  no reverse-jump button.
- **Sessions**: view the desktop's online status and session list, create or
  continue desktop conversations, rename supported.
- **Conversations**: stream replies, thinking, and tool execution; handle
  approval and stop; switch model and thinking level.
- **History**: paged loading, dedup by (runId, idx); real-time content backfill
  via incremental events after reconnect.
- **Attachments**: pick from the gallery or shoot images, add file attachments;
  download session attachments and preview images / Markdown / text / JSON —
  other types go to the system app to open or save.
- **Credentials**: seed, JWT, and refresh token are stored separately in the
  system secure storage (Android Keystore / iOS); plaintext never enters local
  storage, logs, or QR codes.

### 1.1 Headless Desktop

`futureos-headless` reuses the same Rust backend, occupying the terminal in
the foreground, and does not start the Tauri Builder, window, WebView, or GUI
plugins. When not signed in, the device authorization flow prints the browser
login QR code, URL, and user code; no browser is opened on the server. The
authorization result is saved by the Agent through the original config-write
path. Phone pairing is a separate, explicit step: the entry point never mints or
prints an invitation of its own, and `future remote devices add` — run in another
terminal while the host serves — is what prints the terminal QR code and the full
`futureos://remote/pair` link for the app to scan or paste (not a short numeric
code). The graphical `futureos` entrypoint no longer accepts `--headless`; the
standalone binary is built without GUI dependencies.

**Pairing is managed from the terminal, through the running Desktop.** Neither
entry point takes a pairing flag. `future remote devices` (the `future` CLI) is the
terminal half of the Remote page: `list` reads the pairing book and `use` writes
it, because that is the machine's record of who drives it and must work with
nothing running. `add`, `remove` and the immediate half of `use` cannot be: an
invitation is only usable while the bridge for its pairing is connected, a removal
only stops the device being served if that bridge is stopped, and the live
controller is an in-memory pointer that only a takeover moves — all three belong
to the process that owns the data directory.

That request travels as a file. `future remote devices add|remove|use` writes
`{"op":"add-device","reply":"<path>"}`,
`{"op":"remove-device","pairId":"<device>","reply":"<path>"}` or
`{"op":"takeover","pairId":"<device>","reply":"<path>"}` into
`~/.future/run/remote-control/`, then polls the reply path for its answer; the
running Desktop — window or headless, both start `remote::control::spawn_host` —
claims the request by renaming it, performs the operation and writes
`{pairId, link, expiresAt}`, `{pairId, removed}`, a `{status}` snapshot or
`{error}` back. A removal is
answered only after `unpair_slot` has revoked the credential, forgotten the slot,
stopped that bridge and told the device it was unpaired; a terminal that had to
edit the book itself (no Desktop running, or one too old to know the operation)
says so, because the device then keeps being served until its credential comes up
for renewal. A takeover is answered after the pointer moved, the previous
controller was published `standby` and the new one `active` — the same move a
phone makes when it asks to take over — so `use` takes effect at once instead of at
the next start; a device with no bridge here cannot be handed the machine (there is
nothing to send it commands), and the terminal then reports the recorded choice as
applying at the next start, which is what a book-only edit always did. The reply
path is a temporary file the asking process created for itself, so two terminals
asking at once cannot read each other's invitation, and a request older than two
minutes is deleted rather than served: its asker has given up. That "two minutes"
is read from the asker's own millisecond clock in the file name, with the file
system's modification time only as a fallback — `run/` is transient state and may
live on a share whose clock is minutes off, which must not make a brand-new
request look abandoned. The Desktop refuses with a sentence, not silence, when the
remote switch is off (`RemotePhase::Stopped`) or when the request names an
operation it does not know.

Two details make the answer scannable in practice. It is the invitation itself,
judged only by whether it can still be scanned, so the Agent availability probe —
which starts with the bridge and cannot have answered yet — never turns a valid
code into "no invitation was issued". And because the platform gives a desktop it
already knows the *same* `pair_id` for a replacement, a successful invitation
retires any queued revoke for its own pair id (otherwise the compensation loop
would cancel the code the user was just handed), and minting on a machine whose
book was just emptied (`remove --all`) first stops the bridges that outlived their
credentials.

Adding is two round trips, and the second one is the one that fails on a bad
day: the platform mints the code, then this machine has to connect the bridge
that will serve it. A broker that is not answering yet gets *the same* invitation
retried (three attempts, sub-second backoff) rather than a second code — minting
again would leave a row on the platform that counts towards the cap, while the
user is looking at the first — and a failure that outlasts the budget is returned
with its class (`network`, `service_authorization`, `account_authorization`), so
the window can name the next step instead of "try again later".

Valid login and pairing are reused; no proactive re-pairing on every launch or
disconnect. The invitation is printed as a QR code with its complete link, with
automatic fallback to the link alone on narrow terminals — which is why no flag
suppresses the code. The platform login requires an interactive terminal and its
authorization material is refused for redirected logs; pairing is a separate
command (`future remote devices add`) and needs no terminal. GUI and host modes are
mutually exclusive over the same data directory, preventing double takeover.

Ctrl+C cancels during login, startup, pairing, and running phases; Unix
additionally handles SIGTERM/SIGHUP. Exit first invalidates the remote entry,
then bounded-cleans the Agent it started; external Agents keep running; saved
login/pairing is not deleted. At runtime, detecting a local account/platform
change closes the entry; when the platform explicitly refuses renewal
authorization, stop — not treated as a network error to retry forever. SSH
disconnect does not promise continued running; long-term running is the user's
explicit choice via tmux or service hosting.

The macOS local integration script follows process ownership the same way:
stop the Desktop process group first, then the Agent started by the script.
Normal Ctrl+C does not print the expected SIGTERM/npm exit codes as errors;
build and Desktop full outputs go to
`.logs/future-agent-test.build.log`, `.logs/future-cli-test.build.log`, and
`.logs/futureos-desktop-test.log.console` respectively; only unexpected
failures print the log location in the terminal and tighten the tail shown.

The default build supports both GUI and headless entries;
`cargo build --release --no-default-features` provides a server build that does
not link Tauri/GTK/WebKit (still needs the matching `future` CLI to provide the
Agent). This is not another Remote SDK or a separate remote-protocol
implementation. Phone, platform environment, and versions must match. Run
instructions in the [host mode guide](../../guide/desktop-host.md).

## 2. Existing wiring, protocol, and trust boundaries

### 2.1 Process and data ownership

```mermaid
flowchart LR
    M[Mobile] -->|HTTPS pairing and renewal| P[Platform service and pairing database]
    D[Remote inside Desktop process] -->|HTTPS pairing and renewal| P
    M <-->|WSS commands and events| N[NATS message relay]
    D <-->|NATS commands and events| N
    D <-->|local RPC| A[Agent sidecar]
    D --> S[Desktop workspace and display data]
    A --> J[Agent sessions and authoritative event log]
```

The "gateway" here covers two different roles: the platform service handles
pairing and credential issuance; NATS handles runtime forwarding. Commands,
events, and file chunks do not pass through the platform HTTP service. The
Remote route currently combines the Desktop store and the Agent RPC; the Agent
log remains the authority for session and execution facts.

The current Desktop exit event calls Remote stop first, then cleans up and
terminates the Agent it owns; running conversations have a separate
exit-confirmation and interruption flow. This matches this file's sidecar
product convention. Code references: [exit entry](../../../desktop/src-tauri/src/lib.rs),
[Agent ownership and exit](../../../desktop/src-tauri/src/agent_supervisor.rs).
These entries existing does not equal real-machine verification that force
kills, crashes, or tool subprocess termination all complete.

### 2.2 Pairing and credential status quo

- The Desktop uses account authentication, generates a local NKey, and requests
  a five-minute one-time invitation from the platform; the QR code also carries
  the information the phone needs to verify the Desktop's identity — it does
  not contain the device private key.
- The phone generates another local NKey, and after claiming the invitation
  receives a pairId, a scoped JWT, and a refresh token; it then confirms the
  Desktop identity via a signature challenge and completes the two-way
  handshake.
- The platform issues short-lived NATS JWTs per pairing and role; the server
  stores only a hash of the refresh token. The Desktop renews with account
  credentials; the phone renews with device-bound refresh credentials.
- A desktop may hold several devices at once: the platform keeps up to
  `remote_control.max_pairings_per_desktop` (default 5) `pending`/`active`
  pairings per desktop, one per client. `pair/code` takes `keep_existing`,
  which decides whether the invitation *adds* a device or *replaces* every one
  this desktop holds — replacing is the default, and is what every desktop
  released before 2026-10-18 sends. Only one device is **in control** at a
  time, and that is the host's decision rather than the platform's: both
  connections are peers and the desktop is the only place they meet (§2.2.3).
- The current database marks active the moment the phone claims, while the
  Desktop only persists the pairing when the handshake confirms; the two phases
  differ and must not share one "connected" description.
- An invitation that nobody has claimed lives **only in the running bridge** — it
  is not a device yet, so it is not in the pairing book. Everything that rebuilds
  a slot therefore has to carry it: a generation rebuild (`restart_slot`) or a
  re-run of a start (`establish_slots`) that consulted the book alone would bring
  back the identity of the previous pairing on the same `pair_id`, and the code on
  screen would pair nothing (`invitation_already_used`, since the old identity has
  already pinned a peer). Recovery carries the pending invitation, its expiry and
  its identity; once it expires it is dropped rather than served.

| Platform endpoint | Responsibility |
| --- | --- |
| `POST /client/v1/remote/pair/code` | authenticate the Desktop, create invitation and bridge credentials |
| `POST /client/v1/remote/pair/claim` | consume the invitation and bind the phone identity |
| `POST /client/v1/remote/auth/token` | issue new JWTs for Desktop and phone respectively |
| `POST /client/v1/remote/pair/revoke` | revoke the binding |
| `GET /client/v1/remote/devices` | list the account's pairings |
| `DELETE /client/v1/remote/devices/:pair_id` | revoke a specified pairing by account permission |
| `DELETE /client/v1/remote/devices/desktop/:desktop_id` | revoke every pairing that desktop holds |

### 2.2.3 Several devices, one in control

**Platform.** A pairing row is per device, so several of them can exist for one
`desktop_id`; the per-desktop cap replaces the old one-row constraint and is
counted under an advisory lock, because a cap is a count followed by an insert.
Revoking a desktop takes the whole set (`…/devices/desktop/:desktop_id`): with
a cap above one, revoking rows individually would leave every pair id the
caller did not know about still refreshable, which is exactly the wrong
outcome for "I lost that machine".

**Desktop.** The credentials live in `~/.future/remote_pairings.json`, a book
of slots keyed by `pair_id` plus the `pair_id` currently in control. Each slot
carries its own NKey and secure identity — two slots must never share a key,
because the platform derives the NATS user from the public key and hashes its
claims into the JWT `jti`, so one key in two pairings is one NATS user with two
namespaces. A single credential in `~/.future/remote_pairing.json` is read as a
one-slot book and the file is left in place: an older build still finds a
pairing there instead of minting a new invitation (which would revoke the one
the book holds). An explicit unpair removes both files.

**One runtime per slot.** The supervisor keeps a `pair_id → runtime` map, and
each device gets its own NATS connection, presence heartbeat, credential
refresh, command loop and event queue. A device losing its link or its JWT is
that device's problem; the others keep serving. A dead slot is rebuilt on its
own (`restart_slot`), never by restarting the whole machine.

**Filling the cap is the desktop's own doing.** A `pending` row is created by
the mint, not by the phone, so an `add` whose answer never reached the desktop
— a dropped connection, a killed window — still holds one of the five slots
until its nonce expires, and no phone has ever seen that code. Adding a device
is therefore allowed to answer the cap refusal (`pairing_limit_reached`) by
forgetting those: it lists the account's devices, and revokes only rows that
are this desktop's, `pending`, never claimed, not among the codes it is
currently showing, and older than `STALE_INVITATION_FLOOR_SECS`. That floor is
measured, not guessed — over the pairings this account ever claimed, mint →
claim ran 2.4 s to 18.0 s — and sits ten times above the slowest, so a code
somebody is still scanning is never a candidate. The retry happens only after
the refusal, never before a mint that could still have succeeded; with nothing
to clear, the platform's answer passes through verbatim, machine code and
sentence included.

**Who controls, and how it moves.** One `pair_id` is in control, persisted in
the book so a restart cannot hand the machine to someone else. It moves in
exactly three places, and nowhere else:

- an explicit `takeover` command from a paired device;
- `remote_takeover` from the desktop's own UI;
- the **first** secure handshake of a pairing — **but only when no other device
  holds the machine**. Connecting is not taking over: if someone else is
  driving, the new device comes up in standby and is told who it would
  displace, and its own `takeover` (which its user has to ask for) is what moves
  control. The alternative — claiming on every first handshake — silently
  disconnects whatever the other person was in the middle of, which is a
  decision the person holding the phone should make, not a side effect of
  connecting.

A later handshake is a reconnect and never claims: reclaiming on reconnect
would make two devices evict each other forever. A machine with exactly one
device claims it at start — there is no arbitration to do.

The previous controller is told on its own `p.{pair}.state.control` packet and
sees `control: "standby"` in presence; its client stops reconnecting until its
user asks for control back.

**Telling a client whom it would displace.** The presence payload carries
`holder` whenever the receiving device is *not* in control: the controller's
`pairId` plus the name and kind it declared on `secure_ready`. That is what
lets a client say "taken over by «name»" instead of either stealing the machine
silently or refusing without saying why. A
controller that never declared a name yields the pair id alone, and clients fall
back to neutral wording rather than inventing an identity.

**What a standby device may not do.** Its business commands are refused in
this process with `superseded`, before any handler runs, so nothing already in
flight survives the moment control moves. It also receives no agent events and
no catalog snapshots; its presence packet says why. `takeover`, `get_presence`
and `unpair` are the only commands it may speak, plus the two presence commands
below. The payload it gets back from `get_presence` is the light one: the
conversation list is the machine's, not every paired device's.

**A standby phone stops asking, and says why.** The phone's settings
pages (automation, models, providers, skills, scheduled tasks) kept reading a
machine that refused every read, so a perfectly healthy desktop was reported as
"could not read the desktop, try again" on a whole page. Those reads are now
gated on `desktopReadable` (online **and** in control), and the page header names
the holder and offers the takeover; a successful takeover restores the reads in
the same render. The list page follows the same rule: when **every machine that
answers** is in standby, the merged view shows the takeover page rather than
"no conversations yet", because a standby machine is sent no catalogue and an
empty list described somebody else's machine as an empty one.

**A standby machine's settings are not reachable at all.** Gating
the reads left the way in open: all five rows on the device page opened a page
of greyed-out switches under a red line, and the approval radios were not even
disabled — they only asked whether the machine was online, so a tap wrote a
command the host answers with `superseded`. The gate therefore moved to the
entrance: while `presence.control === "standby"` the device page draws no rows
at all, and what is left is the banner above them (holder, reason, takeover).
The machine's name and icon stay editable — those are this phone's own record of
it. A level that is already open when control is taken gives way to the banner,
and comes back in the same render once this phone has the machine again.
Desktop-scoped writes are also refused in their handler rather than only at the
route, so the rule does not depend on a caller remembering to ask.

**Whether the client is there.** Everything above describes the
*machine's* half of a device: its bridge, its connection, its credential. None
of it says whether anybody is behind it. A client that was disconnected (or
force-quit) leaves the bridge serving an empty room, and the page — reading only
the bridge — went on saying "in control" about a device that had left.

Presence is therefore tracked from the client's side of the wire, per pairing
(`RemoteDevice.present`, beside `connected`):

- **Speaking proves presence.** Every authenticated command — the handshake and
  `secure_ready` included — records that the client is here, so an idle client
  needs no new traffic to be believed.
- **Leaving is said out loud.** `client_disconnect` with `reason: "disconnected"`
  is the user's own stop: the machine is given up (the pointer is released, and
  the one device that is actually present inherits it; several present devices
  means nobody does, and their own "let this control" decides). A device that
  then reconnects takes the machine back by itself — unowned and alone in front
  of the computer, `Supervisor::alone_and_unowned` is the second claim path, so
  it is not asked to take over the machine nobody else is using.
  `reason: "background"` only stops the device drawing as present — a suspended
  app is coming back, and taking its machine away every time it is backgrounded
  would be a different product decision.
- **A silent client is presumed gone, but only if it promised to speak.** A
  client that declares `client_presence_v1` on `secure_ready` keeps sending
  `client_presence` beats (15 s; the host's lease is four of them), because a
  crash cannot say goodbye. A client that never declared it is not presumed
  gone: it sends no beats, so silence would be indistinguishable from idleness,
  and it is retired only by its own goodbye.

A client that has not spoken since the bridge came up is not present — the
truthful reading of an empty room, and what makes the row correct in the first
place rather than only after somebody leaves. The page reads the two facts
together: a row is `connected && present !== false` before it may say "in
control", and a device that is not there reads "offline" with its unpair action
still offered.

**The mobile half** of the same rule: the phone's client sends the beats and the
goodbye from `packages/remote-client/src/client.ts` (beats on a timer that stops
with the connection; the goodbye is flushed before the socket is disposed,
because a publish only queues the frame — the last message a client sends is the
one nobody can retry). The Rust client role does the same in
`runtime::spawn_presence_beats` and `Runtime::disconnect`/`shutdown`.

The mobile half: the sessions
screen keeps its cues to a yellow status dot — green would claim the machine
works while nothing can be read from it — and a paired machine that answers
while another device holds it makes the whole set yellow, not only a phone whose
one and only desktop is held. The explanation and the
"take over" button live inside the popover that dot opens. The list page itself
carries no prompt: it says something is wrong, the sheet says what, and the
action sits next to the explanation. The picker's per-machine rows show the
same state, so choosing a machine also tells you whether you may use it.

**The desktop client role answers the same question.** What the host says in
its presence packet and its `p.{pair}.state.control` packet (`control`, plus
`holder` while somebody else has it) is kept on the connection and reported
with `remote_peer_list` as `PeerSummary.control` / `holder`. Five surfaces read
that one field: the device picker's entry says who is using the machine, the
machine's row in the Remote section says "taken over" instead of "connected"
and offers `takeover` (the same command a phone sends, on the `list` lane), the
section's count names the taken-over machines beside "N of M connected", the
Remote dot is amber as soon as one paired machine is held by another device —
the same line the phone's set dot draws (`drivable === total`) — and
`future remote peers` prints it as that same word in its STATE column (with
`control` / `holder` in `--json`), where `future remote peers takeover <id|#>`
asks the running Desktop to send exactly that command. A control move —
announced by the packet, or noticed in a presence tick — drops that host's
snapshot gate and re-reads: a standby device is never sent a snapshot, so the
gate can sit at a revision whose content this client has never applied and would
reject the first snapshot after control returns. While standby, the poll stops
asking that host for its catalogue, since the only possible answer is a refusal.

**What the desktop does not add** is a standby *list*: that machine's rows are
simply absent, and the picker and the Remote row are where the reader finds out
why and takes it back — the same shape the phone settled on.

### 2.2.1 Mobile multi-Desktop pairing

Mobile can save pairings for multiple Desktops, entering the list from the
desktop selector atop the session page or in Settings, scanning to add another
Desktop, switching the current Desktop, or unpairing one individually. Every
paired Desktop runs its **own runtime** — its connection, catalogue,
open conversation, drafts and outbox — and one of them is the *active* desktop,
which is what the UI reads. Switching therefore reconnects nothing: the machine
being moved to was already connected, catalogued and (if it had a conversation
open) reading it, which is why a row on another machine opens as fast as one on
the machine already in front. Each runtime takes that host's presence heartbeats
and pushed catalogue snapshots, and answers the commands its rows offer — a
rename, a pin, a delete or a workspace's own actions go to the machine that owns
them. Their conversations and workspaces are merged into one list with the
active Desktop's. Switching sends no unbind command and does not revoke other
Desktops' credentials; re-pairing the same Desktop replaces its own record.

This is "one phone to many Desktops". The one-time invitation, signature
handshake, and per-pairId authorization rules are unchanged. When this was
written the Desktop as the *host* served a single pairing slot; it now keeps a
book of device slots and adds each new device beside the others, up to the
platform's per-desktop allowance (five). What has not changed is control: one
device drives at a time, and the others wait.

The Desktop display name is set locally by the user (optional, saved with the
pairing index but not reported to the platform nor written into the Desktop);
unnamed, the list falls back to showing the Desktop id. Credential refresh
keeps the name; unpairing deletes it with the pairing.

Mobile SecureStore uses per-Desktop double-slot credentials with a single index
atomically committing the active selection and credential slots; the old single
pairing record is cleaned up after the index is persisted. A switch is a change
of which runtime the UI reads — the catalogue and each conversation's timeline
are per Desktop and stay where they are, so nothing is re-fetched and no
connection is rebuilt; ordinary drafts are isolated per Desktop; pending
send/resume confirmations are isolated per pairId; only the
original pairing can migrate and recover legacy pending operations. An explicit
user unpair only cleans that Desktop's registration and data; on receiving a
revocation notice, invalid credentials, or corrupt credentials, the connection
stops and that Desktop's mirrored business state clears, but the local Desktop
registration is deleted along with a one-time notice naming the machine — the
desktop ended the pairing, so there is nothing to retry, and a kept registration
only offered a "Reconnect" that could never succeed. A connection that merely
failed without revocation evidence keeps it and offers a reconnect, so a sleeping
desktop is still one tap away.

### 2.2.2 The Desktop as a client: connecting out

**Background.** The sections above describe "a Desktop is connected *to*, by a
phone". A Desktop can also be the client of *another* computer,
so one process can be an endpoint of both directions at once: connected to by
its own phone (host role) while connected out to several other computers
(client role). The rail's two entries are merged into one **Remote**, which
leads with the local/remote distinction and then splits by **direction**. The
labels name the direction rather than a device role ("Let other devices connect
here" / "Connect to another computer"): two role-named entries differed by one
word ("Phone Control" vs "Remote Desktops") and could only be told apart by
first working out which side you were standing on — and neither side is
phone-only any more.

**Wiring.** The client reuses the existing invitation/claim/handshake/reply
subjects. No platform endpoint was added and future-server was not modified. On
the completed handshake frame (`secure_ready`) the client declares its identity
(`deviceName`, from `COMPUTERNAME`/`HOSTNAME`, falling back to
`FutureOS Desktop`; `deviceKind: "desktop"`). **Identity is not a capability**:
the host uses it to say "a computer is connected", so it is deliberately not a
`features` entry; an older host ignores both fields and the UI falls back to
"unknown device".

**Which build, and where it is stuck.** The same `secure_ready` also carries
`deviceVersion` — the client's own build string, opaque here (the phone's baked-in
`VERSION`, a desktop's release tag) — and the periodic `client_presence` beat may
carry `syncStage` (`get_state` / `history` / `replay`), the reconcile step that
client last failed at. Neither is a capability and neither is a gate: no version
is compared against a minimum, an absent field reads as "unknown build" or
"nothing to report", and a host that does not know the fields answers exactly as
before. They exist because a stuck remote conversation could not say who was on
the other end or which step died: a phone cannot report its package version at
runtime, and a disconnection leaves nothing behind to inspect later.

**Whether the desktop was slow, or the link was.** The client's stage names the
step that failed, not who spent the time. So the desktop measures every business
command it executes and appends a row to `~/.future/app/logs/desktop.log` when a
command takes at least one second or fails: `remote command slow:
type=get_session_entries session=… elapsed=…ms exec=…ms send=…ms`, with the
reply's byte count on binary pages and the error string when there is one
(heartbeat commands never report). `elapsed` spans the handler *and* the reply's
publish+flush, which is why it is split: `exec` ends where the handler first
handed bytes to the sink, and `send` is the remainder — the transport. A phone
that times out while no slow row appears here is a transport symptom; a row
that is slow in `send` is the same conclusion with the evidence attached; only a
slow `exec` names an expensive read. The row identifies the command, never the
content it returned. A command that never replied carries neither half: there is
no boundary to measure.

**Whether the page read was the database, or the handoff to it.** The Agent logs
one row per history page read — `history_page_read_completed` at `debug`, and
`history_page_read_slow` when it takes a second or more — carrying three fields
beyond `elapsed_ms`: `db_reads`, `db_job_ms`, `db_handoff_ms`. `db_reads` counts
the round trips the page made to the database, which is what turned the last of
them into a bug report: a page used to open one round trip per field, block and
content body — 1,426 of them for 109 entries — because every piece was read,
bounded and checked on its own. A page is now **one** read (`db_reads = 1`):
headers, blocks, references and bodies come back in four statements inside the
lease the page already held, and the values are assembled in Rust outside it.
That took a 109-entry page from 39–56 ms to 5 ms on the desktop process, with the
JSON unchanged byte for byte (two conversations, 11–399 entries, canonical
hash). `db_job_ms` is the work inside that read; `db_handoff_ms` is the rest of
the round trip — pool wait, handoff, wake-up — and both are now single-digit.

A page read is also **all or nothing**: the four statements share one savepoint,
so an entry that disappeared between locating the page and reading it fails the
whole read instead of shortening the page. A page that quietly dropped an entry
would read as history that never existed, which is the one outcome a reader must
not invent; `a_page_read_fails_as_a_whole_when_one_entry_disappeared` pins it.

**Credentials and ownership.** The client's credential book is entirely
separate from the host's: `~/.future/remote_peers.json` (new; the host side's
`remote_pairing.json` is unchanged). The two answer opposite questions ("who
connects to me" / "who do I connect to"), and sharing one file is how a screen
ends up reading the wrong state. A client may keep several hosts, each with its
own credentials and connection supervisor. This computer's *own* agent,
conversations and settings take no part: a remote conversation's facts stay on
that machine, and no second journal is created here.

**Merging the conversation list.** The shared list (left panel) interleaves this
machine's conversations with every connected host's by time, each row carrying
its source icon; the device selector narrows it to one machine. **Creating one
is device-first**: a new conversation lives on one machine and runs there, so
the rail's "new conversation" control and `⌘N` ask which machine before
anything is made — in a dialog, because the shortcut has no button to hang a
menu under. The question is skipped when it has one answer: no host can take
the work (the list already is one machine's), or the selector above the list
names one machine already. A machine that is offline, restarting, or driven by
another paired device is listed with the reason and not offered, since it would
accept the tap and refuse the first prompt. The ordering key
for **rows** is the one the local list already used —
`pinned DESC, COALESCE(last_message_at, updated_at, created_at) DESC` — which is
why the `state.sessions` snapshot gained an optional `lastMessageAt` (older
clients ignore it). The same snapshot also carries an optional `createdAt`
(`threads.created_at`) for a different question: a run rewrites `lastMessageAt`
about once a second, so a client that lists the *running* conversations by it
reshuffles them under the reader's thumb — the mobile list ranks that stretch by
when each conversation started instead, and falls back to recency on a host that
does not send the field. **A remote row's value is the host's own and is written only
by the host** — the snapshot when the list's structure moves, the `state.activity`
packet when only the value did. A client that stamped a clock of its own on the
row (the desktop's live-event handler once used `Date.now()`) put two clocks in
one ordering key: every event lifted the conversation above this machine's own
rows, and the host's next report of that row put it back, so a row whose run was
streaming jumped for the length of the run. Ties put this machine first and then a
host by its device id, or the list would reorder on every refresh. A host's
snapshot arrives when it changes rather than on a timer: each push names its
domain and carries the `{epoch, revision}` the host gave it, and the client
applies it only when the epoch matches the handshake's and the revision is newer.
The `presence` heartbeat is what makes a lost push visible — the heartbeat advertises the same revisions,
and one ahead of what was applied heals in a single authoritative read instead of
waiting out a timer. A slow per-host read remains for hosts that predate the push
and as the backstop that notices a dropped link.

A **workspace group** is ordered by the workspace's own place, never by its most
recent conversation: the key is `COALESCE(last_opened_at, updated_at)` — what the
local list orders its own workspaces by — and a host reports it per row as the
optional `workspaceOrderedAt` (again with the local-first tie-break). Ranking
groups by their rows made a group jump to the top while the user was working in
it, and made the merged list disagree with the list of one machine alone. A
conversation's `parentSessionId` is what the client draws its fork from: a
session forked from another is an indented row under it with the same `+`/`−`
fold toggle the local rows have.

**What a remote conversation cannot do is hidden**, not shown as a dead button:
this machine's embedded terminal, Review/diff, workspace file tree, and
Reset/Debug describe local facts, so a remote conversation offers no entry to
them.

**Each machine's settings are a page, not another window.** "Settings" on a
machine changes the page *in this window*: the settings page and each long list
inside it (models, skills, providers, workspaces) are pages with a back control at
the **top left**, and so is the task editor. They belong to that machine, but the
user is still working in *this* window — leaving it (its size, position and place)
costs more than the errand. So there is no second native window, and therefore no
extra window label or capability entry: the URL-parameter route (`windowRoute`)
and the `remote_peer_open_settings_window` command were both removed from the
implementation.

**The long lists are pages of their own, and the models page reads the
*unfiltered* list.** A count is the wrong answer to "which models does that
machine offer": the page groups by provider, filters as you type, and its switches
write that machine's own `hiddenModels`. One command choice matters here: the host
answers `list_models` **after** removing `hiddenModels` (that list is for the
picker), while `list_settings_models` returns the complete catalogue. A settings
page fed from the former could only ever show models that were already on — a
hidden model was not in the list at all, so the switch was one-way. That was a
real bug, found by rendering the page (the phone's models page reads
`list_settings_models` for the same reason).

**A remote conversation uses the same frame as a local one.** Its header matches
the local header (48px; panel toggle and title at the left; this conversation's own
actions at the right — settings, files, compact), and the composer is the same
floating panel this app's own composer is (bordered, rounded, shadowed; attach at
the bottom left, send at the bottom right). The `/` menu is the local menu's two
groups, both read from the host: its commands (compacting) and the skills it has
installed, each named with what it does. The placeholder says the same thing the
local one does minus the `@` — `描述任务，按 / 使用工具或技能`, or `…按 / 使用技能`
for a draft, where nothing can be compacted yet — and never names the machine: the
*header* does that, in the host's own glyph and the user's label for it (the same
pair the rail uses, so one machine reads the same way in both places). The local
header carries the same badge — `本机`, the device selector's own word and glyph —
but only once a host is paired: with one machine there is no "where am I" to
answer. On the phone, whose conversations are always on a paired desktop, the
top bar puts the machine on the line that already says where the conversation is
(the workspace, or the chat section), so the bar keeps its two lines and the
machine gets its width first. The one thing missing is the terminal: a remote
conversation has no local shell to open. Aligning the right-hand panel (files
only) is not done yet.

**Capability alignment with mobile.** Every command the phone can use on a
remote conversation now has a desktop entry point (reading and writing
conversations; prompt/stop/approval; rename/pin/delete; fork/compact/continue;
model and thinking level; generated titles; file browsing and upload/download;
skills; tasks; providers and their keys; workspaces — including renaming one;
approval mode; skill recommendation), and the behaviours that were still the
phone's alone have followed it: a draft belongs to the host *and* conversation it
was typed in (not to whichever conversation happened to be open last), a
prompt or continuation that cannot reach the host is persisted and checked
against `get_prompt_receipt` before it is sent again, a run that finishes or
fails rings the same done bell as a local one, the conversation can be stepped
through question by question, its list can be searched, and a preview image zooms
and pans.

Where the two clients reached the same end by different means, they now use the
same mechanism. Both read a run's own log with `get_events_since` — at an open
(the state read names the run in flight before any frame happens to arrive), when
a link comes back, and when a push declares a gap the feed can see — and a reply
rebuilt from that log is what the transcript draws, with the record's partial copy
of the same run hidden and the run's own start time on the reply. The page read
stays, for the part the log cannot answer: a run that started *and* finished while
the link was down is only in the record. A host that predates the command answers
`Unsupported command`, and the client says so once and falls back for the rest of
the connection to drawing the reply from the record's beginning plus the pushed
tail — folded into one row, which is what it did before the log existed. A stored
prompt or continuation is likewise checked against `get_prompt_receipt` before it
is sent again, so a retry is not a second run. **One difference remains, and it is mechanism, not a gap**: when the
phone suspects a socket has failed it probes that same socket with `get_presence`
before it tears the connection down, while the desktop takes the answer from the
`presence` subscription it already holds.

**Every paired computer is held open.** The client role now works the
way the phone does. At launch the app answers "how do I reach every machine I am
paired with" by bringing each of them up in one pass over the credential book, and a
one-minute backstop retries any that are not connected. Until then a host came up only
when the user pressed its own Connect, or when a command happened to address it, so a
machine that was asleep at launch stayed out of the merged list for the rest of the
session. Three details make that safe rather than merely eager:

- **A reconnect keeps delivering.** The app's event sink for a host is remembered by
the runtime, and a retry loop resolves it on each attempt. The stream used to be
attached only by the call that supplied one, so an automatic reconnect produced a
connection that answered every command and pushed nothing — the UI noticed only when
something else happened to re-read.
- **A deliberate stop stays stopped.** Disconnect records the host as *stopped*
(`PeerSummary.stopped`), which is what the automatic pass reads to leave it alone;
only an explicit connect — the row's own Connect, or "reconnect all" — clears the
mark. From outside, the two are otherwise indistinguishable: both leave a host
disconnected with its last error still recorded.
- **The state is stated.** The client section counts "*N* of *M* connected" and offers
"Reconnect all"; every row and every entry of the device picker carries the same five
states (connected, agent unavailable, connecting, offline, stopped) from one place;
and the Remote entry's dot answers for the paired machines — green only when every one
of them is up and ours to drive, amber when some are up or one is held by another
device, red when none are — falling back to this machine's own host-bridge state when
nothing is paired. A merged list that is short of a machine, or one short of
what this phone may use, is exactly the fact the reader has to be able to see.

**A generation outlives its grant only until the runtime notices.** A
socket is authorized by the JWT it was opened with. When that grant expired the relay
closed the socket and `async-nats` reconnected with the same expired JWT — forever,
because no reconnect budget had been set — so the desktop reported `connected: true`
for a connection that could not authenticate and printed `authorization violation`
every two seconds (324 lines in one day's log). Four rules now hold, and each has an
explicit trigger rather than a guessed one:

- **The grant is rotated before it is due.** A worker reads the grant the credential
  book holds and wakes on the declared expiry minus the 240 s live rotation lead (wider
  than the 60 s connect-time refresh margin). It mints and persists the replacement
  itself, then rebuilds the connection — the new generation presents the renewed
  grant, never the old bytes. Nothing decides on elapsed time.
- **The library's retries are bounded.** One reconnect attempt, then the socket closes
  for good; the runtime's own bounded supervisor — which renews the grant first — owns
  recovery. `max_reconnects(0)` means "no limit" in `async-nats`, so one is the least
  that still gives up.
- **A refusal is answered by a renewal, never by the same bytes.** `async-nats` re-presents
  the JWT the socket was opened with, and a relay that refused it refuses it again, so
  the supervisor mints first and connects with the new grant — it does not spend an
  attempt on a credential the relay has already thrown away, even when the mint itself
  fails (2026-12-14: the renewal error was reported as a network fault, the budget bought
  another connect, and that connect presented the dead grant again until
  `max reconnection attempts reached (attempts=2, max_reconnects=1)` was the last line
  the log ever carried for it). A refusal has its own backoff ladder — 5 s, 15 s, 60 s,
  5 min, then every 10 min — which never spends the network budget, and nothing gives up
  silently: the fifth refusal prints a `WARN` naming the host, the error, the pace and the
  one action left (`re-pair this device`), while every recovery prints
  `remote_peer: reconnected to <id> (attempts=N, refusals=N)`.
- **A dead generation is retired, not remembered.** When every subscription ends the
  runtime drops that session and starts the bounded retry, so `connected` cannot stay
  true for a socket that cannot send; a replaced or stopped generation is closed with
  `drain` rather than left half-open (CLOSE_WAIT).

**The conversation half is still single-slot on the desktop.** This window reads one
remote conversation at a time (see the limitations below), whereas the phone gives
every paired desktop its own open conversation. What is aligned is the connection and
the machines' state, not the number of open transcripts.

**Known limitations (current implementation, not design goals).**

- On mobile, every paired Desktop holds its **own runtime** for as long as it is
  paired — its connection, catalogue, open conversation, drafts and outbox — and
  exactly one of them is the *active* desktop, which is what the screens read.
  Both halves used to be the same thing: one runtime that was torn down and
  rebuilt onto whichever desktop the user selected, so a row on another machine
  cost a handshake before the conversation appeared and cost it again on the way
  back. A machine that is not the active one is therefore live in the fullest
  sense: its conversation is open, its presence is judged, and a command on its
  rows goes down its own connection. Only the *visible-session* lane is the
  active desktop's — a phone in front is reading one conversation, so the other
  machines keep the low-rate notices and their timelines are settled from
  durable history when they are read again. What is still single-slot is memory,
  not correctness: N runtimes hold N catalogues and N open conversations.
  Starting a conversation inside another machine's workspace remains the active
  desktop's job, since the composer's draft lives with the machine being read.
  Where the pieces live: `useDesktopRuntime` (one desktop),
  `useDesktopConnection` (its connection), `usePairedDesktops` (which desktops
  are paired and which is being read), `useAppLifecycle` (foreground/network,
  applied to all of them at once).
- On the desktop, every paired host is held open (see above), but the window still
  reads **one** remote conversation at a time: opening a row on another machine
  switches which conversation this window draws. The phone is a step further on —
  every paired desktop keeps its own open conversation, drafts and outbox — which on
  the desktop would mean one timeline, composer and outbox per host.
- Device identification needs a host build that reports it; an older host shows
  "unknown device".

**Where the code lives.** The client role is in
`desktop/src-tauri/src/remote_peer/` (pairing, credential book, handshake,
requests, file transfer, connection supervisor) and
`desktop/src/features/remote-peer/` (UI and client helpers); the host role stays
in `remote_host/` and `features/remote/`. They deliberately share no namespace,
so a screen cannot read the wrong state.

**Not yet verified.** The above is covered by unit/integration tests and local
two-sided checks (including a multi-process, multi-host end-to-end case).
Long-running reconnection over a real network, concurrent clients on the
platform side, and mixed mobile/desktop clients connected to one host have not
been exercised.


### 2.3 Messages, transport, and permissions

All message subjects in the table below are prefixed with `p.{pairId}.`; the
platform-issued role permissions also constrain the device identity in reply
subjects.

| Subject suffix | Direction and purpose |
| --- | --- |
| `cmd.{sessionId}` | phone sends commands to the Desktop; the Desktop subscribes via a pairing-level queue |
| `rep.{deviceId}.…` | device-scoped request replies |
| `evt.{sessionId}` | the Desktop publishes session events |
| `presence` | the Desktop publishes online status, bridge instance identity and the current catalog revision |
| `state.sessions` / `state.workspaces` | the Desktop publishes catalog snapshots on change |
| `state.activity` | the rows whose ordering timestamp moved, for a client that declared `catalog_activity_v1` |
| `state.events` | negotiated low-rate run/approval/configuration notices (`selective_events_v1`) |
| `xfer.up.>` | phone upload chunks and download-pull initiation |
| `xfer.down.>` | the Desktop sends file chunks down |

**Negotiated event interest:** a Desktop advertising
`selective_events_v1` also publishes run start/end, approval request/decision,
rename/provider-config, run-snapshot and error events to `state.events`.
The original `evt.{sessionId}` feed remains unchanged for older clients. A
supporting phone subscribes to detailed events only for its selected session;
the session list/background keeps low-rate notices and catalog snapshots. It
restores the selected subscription before foreground reconciliation. A Desktop
without this feature keeps the original wildcard-subscription behavior.

This is a traffic optimization, **not** a new authorization boundary. Both
lanes retain AEAD topic binding, original event indices and the existing
pairing-level permission scope. Selected-session notice duplicates are deduped;
intentional unsubscribe on navigation is not a transport failure. Reopening
still fills missing details from the durable journal. The platform API, JWT
scope and Agent authority are unchanged; Desktop-to-broker legacy publication
is retained, while irrelevant detailed delivery to the phone is avoided.

**Lean event content:** a phone that declares `lean_events_v1`
receives the same event lane with the content it never renders removed.

Measured on the three heaviest completed runs, the two capabilities the phone
declares contribute in sequence — which is the only way to read them, because
coalescing shipped first and the phone's before/after is coalesced-vs-
coalesced+lean. Through `scripts/measure/measure-live-lane.py` at the commit
that dropped the shell command:

| Sample, as the phone receives it | Messages | Wire bytes |
| --- | ---: | ---: |
| 1 undeclared, unmerged | 174,791 | 77.21 MB |
| 1 coalesced only (`event_coalescing_v1`) | 8,713 | 5.33 MB |
| 1 coalesced + `lean_events_v1` | **1,085** | **0.19 MB** |
| 2 undeclared → coalesced → + lean | 166,685 → 8,472 → **1,167** | 73.19 → 5.07 → **0.21 MB** |
| 3 undeclared → coalesced → + lean | 154,907 → 8,689 → **750** | 66.96 → 4.92 → **0.13 MB** |

So the trim's own contribution to a phone is **-96% to -97%** on top of
coalescing (5.3 / 5.1 / 4.9 MB → 0.19 / 0.21 / 0.13 MB), not the ~-98% the
raw-to-lean ratio suggests: that ratio credits the trim with merging it did not
do. What is left is per-call metadata (`tool_start` ~30%, `tool_end` ~26%),
usage counters (~13%), thinking boundaries (~15%) and the visible reply text.

That lane no longer carries a shell call's command at all: the row keeps the
call's identity and fetches the command through `get_tool_call_args` when it is
opened — the same round trip, and the same cache, the history page already uses
(it drops the arguments for the same reason). One consequence is priced in
deliberately and asserted by the render checks: the client exempts a bare
`grep`/`diff`/`test` exiting 1 from being shown as a failure, and its own
predicate reads the command. The agent sends that verdict as `is_soft_fail` on
the outcome, so the exemption normally needs nothing else; a row whose outcome
predates that field reads as failed instead. See `FETCHED_LABEL_TOOLS` in
`remote_host::lean`.

Re-measured through the real Noise+AEAD channel by
`scripts/measure/verify-e2e-bytes.py`, which installs the live-lane capability
flags the way the supervisor does — a harness that skips that step silently
measures the *undeclared* lane and reports it as "coalesced", which is exactly
the mistake that produced a wrong marginal figure once. The measurement now
asserts the flag and the merging, so that cannot pass unnoticed again. It also
builds each event's `eventId` the way the agent does: an empty one there
understates every body by ~96 bytes.

| Event | Without the declaration | With it |
| --- | --- | --- |
| `thinking_delta`, `tool_delta`, `toolcall_delta` | per-token content | not published |
| `tool_end` / `tool_result` | plus the captured output | output dropped; `exit_code`, `is_soft_fail`, `target_path`, `error` kept |
| `run_snapshot` | plus folded `snapshotEvents` | array dropped; the client only uses this event as a resync signal |

Only those named types are touched; every other event is forwarded
byte-for-byte, so a future type cannot be silently reshaped. Three properties
make the removal safe rather than lossy: `thinking_start`/`thinking_end` alone
open and close a reasoning row, a tool's target already rides `tool_start`'s
complete `tool_args`, and a tool's outcome is on `tool_end` as structured fields.
The client therefore reads `exit_code` instead of parsing an `[exit: N]` footer
out of the output — which is why an older client must not be sent this feed, and
why the flag is cleared on every new connection rather than latched.

A dropped body is deferred, not withheld: opening the row reads it back.
`get_tool_call_args` answers for a shell call by `toolCallId`, and `get_reasoning`
answers for a reasoning block by its **index in the run** (the order the reply
renders them, carried as the command's `offset`) — the identity a client has for
a block it was sent only the boundaries of, live or in history. Both are gated on
the same declaration, both are refused with a negative or missing identity before
the Agent is bothered, and both answer an unresolvable identity with an explicit
`null` rather than an error, so a block that is still being written reads as
"not yet". The desktop peer fetches the same way; a client that never declares
the feed never sees a row it would have to fetch.

The durable replay path is rewritten to match (`get_events_since`, the snapshot
bootstrap). There the page's cursor fields are computed **before** the rewrite:
dropping an event must not move `nextSinceIdx`, or a client that resumes from it
would re-fetch a range whose events are always dropped. The folded projection
riding a replay page keeps its events and their `idx` — both the desktop and the
client reject an empty or reordered list — so only their text is blanked.

Dropping an event **does** leave a hole in the `idx` sequence, and the client's
integrity checks are what had to learn that. Both the live lane and
the replay path used to be validated as "one event per source index": the live
cursor called a jump a gap and reconciled, and a replayed tail had to satisfy
`watermark == since + events.length`. With the trim running, every check failed —
so a lean phone reconciled forever behind "latest content not synced yet" and
never cleared it. Two consequences are now part of the contract:

- A trimmed replay page states how many source events its range held before the
trim (`rawEvents`), which is what keeps the "reached the pinned watermark" check
*
exact* rather than relaxed; ordering and range bounds take the place of counting
arrivals. A page from a peer that trims nothing carries no `rawEvents` and is
validated exactly as before.
- The client's live cursor is told whether this connection's feed omits indices
(its own `lean_events_v1` ack) and then advances over a hole instead of treating
it as loss. Reconciling cannot recover slices the peer is not sending, so a gap
verdict there is unanswerable by construction. The same flag suppresses the
"unknown prefix" reconcile, for the same reason.

**Lean history:** the same declaration also trims the history pages
(`get_session_entries`, both the paged and the full read). Three payloads, all of
them unread rather than merely unrendered, measured on the three heaviest real
sessions (whole-session payloads, `scripts/measure/measure-lean-history.py`):

| Trim | Share of the page |
| --- | --- |
| reasoning body | 25.6-32.2% |
| tool-result body | 22.0-26.5% |
| tool-call arguments beyond the four a target can come from | 12.3-17.8% |
| shell facts repeated in `metadata` | 37-42% of what the three above leave |

Together 67.1% / 72.7% / 68.4% of a whole session. `targetFromArgs` derives a tool
row's text from `command`, `path`, `file_path` or `filePath` and reads **no other**
argument key for any tool name, so keeping exactly those four is
behaviour-preserving; `foldToolEntry` reads a result block's `toolCallId` and
`isError` and nothing else; a reasoning body is only rendered when its row is
expanded, and that tap is what reads it back (`get_reasoning`). Nothing is
prefetched: opening a conversation costs the same page it always did, and the
reasoning arrives only for the rows a reader actually opens.

The fourth row is the one that outlived the first three: a finished shell call
appears *twice* on one entry — once as the tool-result block's `text` (dropped
above) and again as `metadata.shell_result` — so dropping the block body left the
same output on the page. Measured on a real three-exchange page (109 entries, 39
shell calls): 116,102 bytes of lean JSON, of which `attempts[].output` was 39,280,
`command` 9,459 and `cwd` 1,170 — the largest single survivor. Those three are
now emptied (the command is a shell row's label and is fetched by identity when
the row is opened; `cwd` already rides the entry as `metadata.execution_cwd`),
which takes that page to **64,540 bytes** and its gzipped reply from 37,364 to
**15,227 bytes**. The values are emptied rather than removed because the client
validates this envelope and falls the row back to `isError`-only if a string is
missing; a `shell_result` whose `status` is not a string is not this trim's to
reshape and is forwarded byte-for-byte.

What survives that is mostly the envelope's own key names — 257 bytes for an
ordinary result once the bodies are gone, of which the facts are about 40 — so
the envelope now goes whole whenever it cannot change the row. The client's own
rule decides that: a present envelope sets `failed`/`completed` from `is_error`,
and an absent one falls back to the result block's `isError`, so the two agree
exactly when neither says failed. Alongside it, `metadata.execution_cwd` goes
from every entry: the only metadata keys any client reads are `attachments` (a
user message's files) and `shell_result` (a tool row's status). Same page,
measured through the same shipping path: **48,797 bytes** trimmed (from 64,540)
and **14,328** gzipped (from 15,227) — the pre-gzip figure moves six times more
than the wire one because key names are what gzip already handled best. The
pre-gzip bytes are still what the reply budget and the phone's parse are spent
on.

What a phone actually pays is smaller than the whole session, and it is measured
on **the page the phone asks for** (the newest `HISTORY_PAGE_USER_EXCHANGES`
exchanges, selected by the agent) rather than on a whole session. Three numbers
have to be read apart, because they answer three different questions:

| requested page | trim, same entries (plain) | trim (gzip) | the reply a phone receives |
| ---: | ---: | ---: | ---: |
| 236 entries | 391,543 → 104,417 B (−73.3%) | 149,107 → **32,446 B** (−78.2%) | 32,446 B |
| 154 entries | 388,069 → 65,859 B (−83.0%) | 164,421 → **19,488 B** (−88.1%) | 19,488 B |
| 1,094 entries | 1,027,973 → 353,228 B (−65.6%) | 240,513 → **64,550 B** (−73.2%) | 64,550 B |

Across the ten heaviest sessions the page a phone receives is **14.7–64.6 KB
gzipped** (median ≈ 32 KB), from 51–354 KB of trimmed JSON. **The plain-JSON
figure is not what the phone pays**: the client declares `reply_gzip_v1`, so a
reply at or above 32 KiB goes out compressed with `Compression::fast()`, and the
remaining page compresses *better* than what the trim removed — which is why the
trim's share rises under compression rather than falling. `wireBytes` in the
measurement still counts plain JSON plus crypto overhead, so read `leanReplyGzip`
for the byte a phone is billed.

The trim removes bytes from every entry it touches, and applied to a whole
session that is −76.8% / −76.6% / −80.1% (11.61 → 2.69 MiB, 9.29 → 2.17, 4.52 →
0.90). But the *page* passes through the 512 KiB budget afterwards, which sheds
whole oldest exchanges — so the two clients do not receive the same content, and
comparing their byte counts measures nothing. The 1,094-entry row above is why:
the undeclared client's page is cut to 72 entries while the lean page is delivered
whole. The lean page is *larger* there precisely because it still holds the
exchanges the other had to drop. That is the outcome the trim is for — the phone
gets the history it asked for — and it is not a byte claim.

A corrected instrument matters here, and went through three rounds. The first fed
the bridge a *whole session* and let the budget reduce it, reporting "as many
newest exchanges as fit in 512 KiB" rather than the requested page — overstating
a lean page about three-fold. `verify_e2e.rs` now pages its scripted agent's
replies like the agent does (`paginate_backward`), and
`measure-lean-history.py --phone-page N` measures the real page through the
shipping trim and budget. The second round is the table above: that measurement
originally asserted `lean ≤ undeclared` on bytes, which is false whenever the
budget cuts one page and not the other, and reported a negative "saved" as if the
trim had cost bytes. The third is compression: the instrument reported plain JSON
plus crypto overhead as the wire size, which overstates what a `reply_gzip_v1`
client pays by up to 12× (1.49 MB "wire" for a page that leaves as 50 KB). It now
runs the real reply through the shipping encoder and reports the compressed size.

Nothing in this trim adds, removes or reorders an entry or a block — entries keep
their identity and count — so a page's `nextOffset`/`hasMore`/flush-cursor
arithmetic and the client's gap-fill are unaffected. It is applied **before** the
page byte budget rather than after, so that a page which *exceeds* the budget
spends it on trimmed exchanges and holds more of them per round trip; a page that
already fits is simply smaller.

**What bounds one reply:** the budget is `BACKWARD_HISTORY_PAGE_BYTES`
(512 KiB) and it exists to stay under NATS's 1 MiB payload limit with envelope
headroom — but it is a *soft* bound, and the layers that make it safe are worth
knowing before touching any of them:

- The budget sheds **whole oldest exchanges** and stops when only the newest one
  is left, so a single exchange larger than 512 KiB is not deferred. Measured on
  real sessions: a non-chunked newest page came within **15.6 KB of the 1 MiB
  limit** (1,032,942 wire bytes) and was relayed intact — the budget bounded the
  other two samples at ~0.5 MB. A page can therefore approach the limit, and the
  trim is what keeps it away: that same page is 114,222 bytes for a lean client.
- The budget bounds a page only up to the **oldest exchange it may shed**: a
  lean page does not fill the budget when the requested exchanges are smaller
  than it (147,735 of 524,288 observed for a 3-exchange page, where the
  undeclared page hit the budget and was cut to 279 of its 325 entries).
  Filling the budget is what happens when the *whole session* is offered to the
  budget — not what the phone's own page request does.
- Oversize is an explicit error, never a silent drop: `encode_reply_payload`
  compares against `future_remote_crypto::MAX_PLAINTEXT` (1 MiB − header − tag,
  chosen so a sealed record is exactly ≤ 1 MiB) and answers
  `remote_reply_too_large` instead of handing NATS something it would drop and
  leave the client timing out.
- The phone never leans on any of this for large pages: history/replay reads go
  through `requestReadPage` (`chunkedRead: true`), which reassembles a logical
  page from ≤192 KiB chunks, so no single record is near the limit.

It is the same declaration as the lean event lane because it is the same client
generation: the reasoning row, the tool target and the tool outcome are exactly
the three things that client reads differently. It is cleared on every new
connection for the same reason.

**Catalog activity packets:** catalog *ordering* stopped costing a
whole session list. A streaming run rewrites its conversation's
`threads.last_message_at` about once a second, and that column is the list's
ordering key — under the rule above it was a content change, so every second of
every run re-published every conversation the host owns. Measured on the six
heaviest completed runs through
`scripts/measure/measure-catalog-activity.py` (the shipping publisher, a real
store the size of this desktop's own, that run's own activity-write count
replayed from its journal): **101.7–178.8 MB per run**, against the same runs'
0.26–1.11 MB live event lane. The list itself is ~95 KB for 232 rows, and one
row had moved.

A client that declares `catalog_activity_v1` (both shipped clients do) is told
those rows instead, on their own subject:

| Subject suffix | Direction and purpose |
| --- | --- |
| `state.activity` | the rows whose `lastMessageAt` moved, under the same `version` envelope (`catalog_activity_v1`) |

A separate subject rather than a second shape on `state.sessions`, because an
older client applies every `state.sessions` payload as the *whole* list: a
packet there would read as "every other conversation is gone". Under `state.` it
is covered by the platform's existing wildcard permission, and a client that
does not know the suffix ignores it.

The split is between two signatures over the same rows
(`remote_host::catalog::sessions_catalog`): the **structural** one is the rows
with `lastMessageAt` removed, and it is what a whole snapshot is for — a row
appeared or went away, was renamed, started or stopped streaming, was pinned, or
moved workspace. Only the recency vector moving sends a packet. The presence
heartbeat's revision advances for **either**, which is what keeps a dropped
packet observable exactly as a dropped snapshot is (the client pulls the catalog
itself), and the packet carries the same `version`, so the client's one gate
rejects a repeated or out-of-order one. Values on the wire are absolute, not
deltas: a client handed the newest of them is correct whether or not it saw the
earlier ones.

Three properties are priced in rather than hidden:

- **A recency change that reorders rows is a structural change.** The host's own
  array order is what an ordinary single-machine list draws (the phone's
  `catalogRows`), so a row overtaking another is content. In practice that is the
  run's *first* write — the prompt lifts the conversation to the head — and its
  `streaming`/`status` flip when it settles; the ~1000–1800 writes in between are
  packets. A second conversation streaming at the same time can interleave with
  the first and pay one snapshot per overtake, not per second.
- **The saving is the lane's, not a byte claim about the client.** Numbers above
  are the publisher's payload plus the 44-byte record overhead per packet; the
  snapshot a client pays once when it connects, and the pushes a structural
  change still costs, are unchanged by this lane and counted on neither side.
- **Nothing degrades silently for an older client.** A client that does not
  declare the capability keeps receiving whole snapshots on exactly the old
  condition, and the flag is cleared on every new connection like the other
  capability flags.

**Idle catalog traffic:** catalog snapshots are published only when
content changes. There is no periodic re-send: the presence heartbeat carries
`catalogVersion` (`{epoch, sessions, workspaces}`), and a client whose applied
revision is older pulls the catalog itself (`list_sessions` /
`list_workspaces`). Because the revision is recomputed from the store on every
catalog tick and only advances when the visible content changes, a *stale*
advertised revision is impossible — a missed push is therefore always
observable, and heals in one heartbeat instead of a timer.

**A window instead of the whole list (`catalog_window_v1`).** Every snapshot
above is the *whole* list, and on a machine with hundreds of conversations that
is hundreds of rows on every connect — 276 KB of JSON for 604 conversations
before the 50-root window below. A client that declares `catalog_window_v1`
promises it can page, and in exchange the host sends only what the local rail
would draw first:

| Field / command | Meaning under the declaration |
| --- | --- |
| `state.sessions` rows | the newest 50 conversation **roots** (`CATALOG_WINDOW_ROOTS`), each with its fork tree, plus the pinned conversations |
| `nextCursor` | where that window ends; `null` once there is nothing more |
| `totalRoots` | how many roots the host holds in total — what "show the other N" counts |
| `list_sessions {limit, cursor}` | one page of the same stream (newest activity first), for a reader that asked for the rest |

The shelved conversations ride along **whole** on the first page, whichever
half shelved them (the conversation, or the workspace holding it). They are not
the list this page bounds: the archived view draws what it is sent and has no
"show more" of its own, so a truncated shelf would be a shelf the reader cannot
reach the rest of — and it is not what the window is for, since the window's
saving is measured against the live conversations it leaves out.

The window is a *page*, not a filter: `totalRoots` and the cursor are restated
on every snapshot and on the delta packet (`state.sessions` with `full: false`
when only they moved), so a reader never has to guess whether there is more.
The desktop walks the cursor to the end in one click, and keeps the loaded pages
across the five-second poll — they are outside the window the host restates, and
they are what its own "load more" row promised. A host that does not receive the
declaration — the phone, and every older build — keeps receiving the whole list,
byte for byte as before: a window a client did not ask for is conversations it
can no longer reach.

The publisher records a snapshot's signature only once `secure::publish`
reports the payload actually left the endpoint. Sealing yields no message while
the secure channel has no established key yet (before the client's handshake,
and again after a credential refresh cleared it), so a change during that window
is retried on the next tick rather than lost — which a change-driven publisher,
unlike the periodic one this replaced, cannot paper over.

NATS Core is at-most-once delivery. Existing real-time events must be
hole-filled by authoritative-log replay, and catalog notices calibrated by
snapshots; more reconnect attempts cannot substitute for these two.
[NATS official semantics](https://github.com/nats-io/nats.docs/blob/master/nats-concepts/what-is-nats/README.md)

Current pairing authorization covers that Desktop's sessions and must not be
misdescribed as per-session authorization. Remote v2 uses Noise authenticated
key agreement and per-message AEAD on top of NATS — business messages, files,
and status notices are all end-to-end encrypted; the relay no longer carries
content-authenticity trust. The phone requires WSS from the Future platform, and
Desktop production connections enforce verified TLS; a self-hosted relay that
declares a plaintext origin is the one exception on both sides (see
`docs/guide/self-hosted-relay.md`). Scanning and pasting the full invitation
keep the same flow; the invitation carries a one-time secret usable only
end-side; original pairings must be re-established, with no silent fallback to
v1 plaintext. The relay can still observe subjects, traffic metadata, and deny
service. Implementation, test boundaries, and local key-storage limits are in
[REMOTE_E2EE.md](REMOTE_E2EE.md).

Current cloud revocation first invalidates the refresh credential and does not
actively kick NATS connections; old JWTs have a validity window (the default
issued configuration is fifteen minutes; the online value is to be confirmed).
This round keeps that server behavior and does not promise all existing
connections die immediately after cloud revocation. The Desktop's local active
entry-close must not wait for that window; the phone's local unbind should also
stop its own connection immediately, but cannot claim from that the Desktop has
received the revocation. The Desktop closes the corresponding entry after
receiving an explicit revocation result.

### 2.4 Boundaries when the server is not changed this round

- The server's invitation creation has multiple writes without a unified
  transaction, and a lost single claim response cannot be re-fetched — these
  review findings are this round's known limits and section 9's follow-up
  backlog. This round handles them with clear failure states, cancelling old
  attempts, and re-scanning — not marked as fixed, and no promise that the old
  binding still works after a failed re-pair.
- Command operation IDs, access generations, catalog versions, and Agent health
  are exchanged between Desktop and mobile within the existing NATS subjects
  and permissions; the platform only keeps its existing authentication and
  relay duties — no new server storage or subject-permission changes.
- New client message fields use optional extensions, and Desktop and mobile
  negotiate capabilities through existing message channels. Old clients
  without a capability use an explicit compatibility path; side-effect commands
  that cannot guarantee safe retry are not auto-replayed, and no new server
  version interface is depended on.
- The original architecture refactor did not list end-to-end content encryption
  as a development dependency; the follow-up Remote v2 added end-side
  encryption separately — the relay need not parse ciphertext. Instant cloud
  revocation is still not an existing server guarantee. If the current
  deployment does not meet secure-transport requirements, report the connection
  unavailable explicitly — no silent degradation and no self-modifying the
  server.

## 3. Review conclusions and anomaly scenarios

### 3.1 Found problems

| Problem | Evidence and impact | Corresponding plan |
| --- | --- | --- |
| Candidate connection startup invalidates old subscriptions | The phone's `open()` increments the shared generation early; old event iterators exit right away. Reproduced with source + simulated dependencies: on network switch, end events of the old connection are missed when credentials have not returned; does not mean authoritative logs are permanently lost | Section 5: independent access generations, active connection, and candidate identity; hand off only after readiness |
| Handshake changes the whole business entry | The Desktop handshake first sets the shared active to false and clears old challenges; the phone handshake Promise is also not connection-isolated. Visible in source; real concurrent timing not measured | Section 5: candidate authentication does not revoke the existing session authorization; challenges and Promises owned per connection |
| Pairing unrecoverable across steps | No protocol to recover the same claim result when the cloud consumed the nonce but the phone missed the return; invitation creation's multiple writes are also not in one transaction | Accept server limits; section 6: re-scan after failure, end-side credential consistent-commit, no cloud change |
| HTTP has no application-level cancel and deadline | The phone's claim/refresh/revoke use bare fetch; a pending revoke sits before startup loading, and revocation can also block local unbind teardown | Sections 5 and 6: bounded requests, local stop first, independent compensation task |
| Stop can be overwritten by a late startup | The Desktop checks START_REQUESTED after network recovery, but does not re-verify the startup identity after waiting for readiness and before writing STATE. Code-interleaving risk; not yet reproduced by running | Section 5: atomically verify the access generation before install; all startups share one install path |
| Catalog old/new has no common basis | Pulls and pushes directly overwrite the list; no unified revision and no complete write-back isolation after unbind/connection switch | Section 6: versioned snapshots, pairing generations, and a single data commit point |
| Connection health does not cover business health | Heartbeat online and connection ready do not prove the Agent is available or the current timeline is synced | Section 6: model transport, peer, Agent, and data sync separately |
| Recovery entries duplicated and inconsistent | First connection, onReconnected, foreground, and request-failure paths each trigger refresh; e.g. onReconnected does not refresh settings | Section 6: unified recovery coordination and per-data-domain recovery checklist |

Source entries: [mobile connection](../../../mobile/src/remote/client.ts),
[mobile lifecycle](../../../mobile/src/remote/useDesktopConnection.ts),
[mobile lifecycles of the app](../../../mobile/src/remote/useAppLifecycle.ts),
[one desktop's runtime](../../../mobile/src/remote/useDesktopRuntime.ts),
[mobile pairing and selection](../../../mobile/src/remote/usePairedDesktops.ts),
[mobile pairing HTTP](../../../mobile/src/remote/pairing.ts),
[catalog state](../../../mobile/src/remote/useSessionCatalog.ts),
[Desktop supervision](../../../desktop/src-tauri/src/remote/mod.rs),
[Desktop commands and handshake](../../../host/src/remote/commands.rs).
The cross-repo server entry is `future-server/platform/service/src/routes/remote.rs`.

**Risk judgment and this round's priority:** existing evidence does not require
overturning the scan flow or changing business authorization. Priority goes to
fixing the race where a late result can re-install the connection after an
active stop, because it directly affects whether the user can reliably close
the entry; that risk comes from source-interleaving analysis, has no running
reproduction yet, and must not be stated as a proven exploitable security
hole. Old-connection early invalidation is reproduced by simulation; handshake
mutual overwrite, requests without deadlines, and old-state write-back must be
fixed together per the client contract, mainly affecting connection continuity
and state accuracy. Server transactions and lost claim responses are mainly
failure-time consistency and experience issues — this round accepts re-scanning
and defers the change. The cloud-revocation window concerns authorization
invalidation timeliness and should be recorded and verified separately, not
conflated with the immediacy of the Desktop's local entry close.

### 3.2 Current recovery capability matrix

| Scenario | Status and boundaries |
| --- | --- |
| Desktop briefly loses NATS | SDK reconnect, bridge supervision, and credential refresh exist; a refused grant ends its generation and is replaced from a new mint inside the same budget, while a revocation stays terminal |
| Phone offline, network-type switch | network listeners, reconnect, and replay exist, but with the handoff window above; a same-kind network path change may not trigger immediate recovery |
| Phone background/foreground switch | proactively pauses the background connection and rebuilds/verifies in the foreground; native pickers have extra grace; real-device timing to be verified |
| Desktop sleep/wake | power events integrated on macOS/Windows/Linux; recovery depends on the startup, credential, and sync chains |
| NATS restart, long unreachable | retries exist; authorization-config faults are retried as generation rebuilds and cool down once over budget, as do critical-task faults |
| Platform HTTP fault, NATS still normal | existing chains may keep serving while credentials are valid; startup/renewal affected, phone requests lack bounded cancellation |
| Desktop normal exit, process rebuild | remote disconnects; the owned sidecar exits, conversations end. Reopening can only recover the entry per the user's connection policy; neither remote nor local *tasks* are auto-resumed — a conversation the exit interrupted stays interrupted, and the next run starts from a prompt somebody sends (a supervising conversation included) |
| Agent unavailable, Desktop heartbeat normal | may show connected while business fails; needs separately published Agent availability |
| Claim succeeded but response lost | self-recovery not guaranteed; currently the invitation may have to be regenerated |
| User active disconnect/unbind | must stop, not self-recover; current cancel, late-result, and revocation compensation still need completion per the target contract |

### 3.3 Verification done and uncovered scope

2026-09-11 ran four existing test groups on the above FutureOS baseline:
`connectionState`, the connection lifecycle (`useRemoteConnection` then, split
into `useDesktopConnection`/`useAppLifecycle`/`usePairedDesktops` in
2026-10-13), `pairing`, `syncEngine` — 133 items passed. Additionally, loading the real client and state machine in memory and
simulating an unreturned credential request plus old-connection events
confirmed the handoff window; no repo test script was added. These results only
prove the covered behaviors and cannot offset the problems found in 3.1.

Not run: real Android/iOS lifecycle fault tests, real Desktop/Agent exit fault
injection, real NATS/platform interruption and JWT-expiry integration, and
production deployment security configuration verification. Each future
implementation must record its commit and verification scope — this pass's
numbers must not be reused as a guarantee for new versions.

## 4. Module boundaries and target architecture

This section is based on the 2026-09-11 source review; the old coupling records
below are kept as investigation background, and this round's completion status
is in section 8.1. The refactor keeps Remote inside the Desktop process, does
not migrate the Agent's session-log authority, adds no background service, and
does not split into multiple independent processes ahead of a possible future
migration.

**Before the refactor: existing functional modules, not yet standalone
components that can directly replace the host.** `src-tauri/src/remote/` had
connection entry, pairing, commands, and file transfer split out;
`commands/remote.rs` mostly forwards start/stop/status/unpair. The original
couplings:

- `remote/commands.rs` directly calls the Desktop store, Agent bridge, Tauri
  commands layer, and UI notifications, mixing protocol routing with business
  execution.
- `remote/pairing.rs` directly reads Desktop login, environment, device
  identity, and config file paths.
- `remote/transfer.rs` directly uses Desktop file policy, thread attachment
  directories, and thumbnail features.
- The Agent event observer calls back into `remote::publish_event/
  publish_snapshot`; run supervision, credential rotation, and some transfer
  state are distributed across global variables and multiple tasks.

**This round's implementation: Remote owns protocol and lifecycle; the Desktop
host adapter carries host dependencies.** Dependency inversion is done within
the existing crate; protocol routing is verified with a substitute host,
needing no real login or database. Desktop integration and runtime remain
inside the Tauri crate; this round adds no standalone crate, and there is no
promise that copying one directory alone compiles independently. Being
extractable does not mean being allowed to run outside the Desktop lifecycle.

The source layout follows those boundaries: `remote/mod.rs` is only the public
facade; diagnostics, health, presence, publishing, transport, the test web
server, and supervisor state/start/shutdown/status live in dedicated modules.
`remote_host/business/` separates catalog, history, prompt execution, settings,
transfers, and wire limits. `agent_bridge/mod.rs` is likewise a facade over
queries, prompting, reconciliation, and delete-outbox handling. The large
regression suites are kept in each subsystem's `tests.rs` instead of being
interleaved with production routing.

| Component | Sole responsibility | Must not carry |
| --- | --- | --- |
| Desktop integration layer | create/destroy Remote instances, exit and power-event adaptation, bind user intent, render state | its own connection retries, duplicating protocol state machines |
| Remote supervisor | receive lifecycle events, own connection attempts, credential rotation, timers, cancellation, and task reclamation | direct read/write of thread/run tables, executing business commands |
| Pairing management | invitations, trust relations, credential commits, revocation compensation; supply valid credentials to the supervisor | controlling sockets or re-pairing for a single reconnect |
| Protocol and transport | NATS auth, handshake, subscriptions, message codec, file chunking | deciding to enable remote on its own, directly calling UI commands |
| Desktop business adapter | handle sessions/workspaces/approvals/execution and file access by type, keeping existing business validation | exposing SQL tables or `AppHandle` to the Remote core |
| Mobile sync layer | consume authoritative snapshots and replay, commit catalog/timeline state | directly creating connections or rotating credentials |

Host dependencies converge into four interface kinds by actual duty: business
commands and queries, authoritative state and event sources, pairing
credentials and platform access, controlled file access. Interfaces pass
explicit DTOs, structured errors, and cancellation contexts; no generic SQL
accessors or whole-Desktop global state. The UI subscribes to Remote state; the
Agent bridge outputs unified business events, wired into Remote by the Desktop
integration layer — the business layer no longer references the Remote module
in reverse. File handles/capabilities are validated by the host; existing path
and permission limits must not be bypassed for abstraction convenience.

## 5. Lifecycle and connection handoff

This section describes this round's client contract; implementation and
compatibility boundaries are in section 8.

**One supervisor owns the lifecycle; async tasks validate result commits
through access generations.** Desktop and mobile each own their instance,
following the same event/error/recovery contract, without forcing shared Rust
and TypeScript execution implementations. Startup, network changes,
foreground/background, power events, credential expiry, subscription
invalidation, and active stop all enter the same supervisor. Background results
carry identity and generation; state queries are read-only and trigger no
network or retries. The supervisor must still handle stop and cancel
immediately while waiting on network operations.

The following facts must be expressed separately, avoiding one `generation` or
`active` carrying multiple meanings:

- **User access intent and access generations**: invalidated immediately on
  active stop, unbind, and Desktop exit. Commands queued earlier but not yet
  accepted by business must not auto-execute after re-enabling.
- **Pairing trust relations**: the persisted device identity and authorization;
  ordinary disconnects and credential renewal do not revoke it.
- **Connection generations**: each socket with its handshake, subscriptions,
  and requests belongs to one concrete connection; replacing with a candidate
  does not pre-invalidate the connection still serving.
- **Business state versions**: session/catalog snapshots and event cursors
  decide old/new, independent of socket generations.

One instance has at most one serving connection and one replacement candidate.
Unify the build/verify/install path for startup, active recovery, and
credential rotation; remove the pattern of each building its own task set and
then replacing the global state. A candidate installs only after completing
identity verification, key subscriptions, and flush; before install, re-check
the access generation, pairing identity, and candidate identity. On failure
only the candidate is destroyed and the still-healthy old connection keeps
serving; when the old chain has already failed, show connecting externally
while keeping the recovery phase internally, recovering data via log replay.
Active stop invalidates both — no "keep the old connection" policy.

- The old connection's subscriptions keep consuming until the actual handoff;
  they must not exit just because the candidate starts requesting credentials.
  The candidate handshake Promise and challenges belong to the candidate; the
  handshake result of another connection cannot be reused.
- A new handshake must not set the whole pairing's business authorization to
  false; candidate authentication and the authenticated connection are isolated
  from each other. The candidate must not divert and drop normal commands
  before readiness; messages during subscription handoff are bounded-buffered
  and handed to the same command route, with overflow failing the candidate.
  Two independent command executors must never take over the business at once.
- During the brief overlap, events dedup by the authoritative cursor; commands
  dedup by stable operation IDs. Business receipts and pairing trust do not
  clear on credential rotation. Transfer caches belong to the
  instance/pairing; connection switches must not call a global cleanup that
  deletes the new connection's transfers by mistake.
- The SDK's reconnect process is under supervisor management; while the SDK is
  recovering the current connection, no multiple upper-layer timers concurrently
  create replacement connections. Only the supervisor can decide to upgrade to
  a full-generation replacement.
- All control-plane HTTP, handshakes, readiness, and connection probes have
  deadlines and cancellation. Initial budgets: HTTP 20 seconds,
  handshake/readiness phase 10 seconds, foreground probe 4 seconds; cancellation
  must release the underlying request, not just let the upper Promise return
  early. The stop entry does not wait for these network budgets to drain.
- Stop first closes the local command-receiving gate and invalidates the access
  generation, then cancels candidates, retries, refreshes, and subscriptions,
  reclaiming protocol tasks. The offline notice is bounded best-effort; failure
  does not block stopping. Tasks already accepted by business go through the
  unified business-exit strategy; Desktop exit finally terminates its owned
  Agent sidecar.
- When the Desktop recovers from system sleep, report yellow `reconnecting`
  only while the recovery task is actually running; when the recovery task
  finishes but is still unavailable, report red failure. The Desktop page must
  not show role-confused text like "waiting for the desktop", and must not
  repeat the connection hint under the status card.

Whether credentials are "newly issued and still valid" must be judged by that
attempt's credential version, expiry time, and errors — one refresh's leftover
boolean must not be interpreted forever as "all later auth failures are
configuration faults".

## 6. Pairing, command, and state sync plan

**Pairing allows re-scanning after failure; normal connection recovery must not
require re-pairing.** Reuse the existing one-time invitation, claim interface,
and device keys; clients express claiming, waiting for identity confirmation,
paired, and pairing-failed separately:

1. Desktop invitation creation and phone claiming both set deadlines, and a
   local attempt identity isolates cancels and late responses. Creation/claim
   have side effects; when the result is uncertain, neither ordinary
   network-request infinite retry applies nor automatic invitation
   regeneration loops.
2. When the claim response is lost, the pairing code consumed, or credentials
   not fully saved, the attempt ends with "Pairing incomplete; please
   regenerate the QR code on the computer and scan again". Stop the candidate
   connection, isolate and clean the incomplete credentials; add no cloud
   idempotency protocol for claim operation IDs, and do not assume re-sending
   the same QR code recovers the result.
3. Fully saved credentials can retry recovery through the existing auth
   interface and the Desktop handshake. Cloud "claimed" is not the same as
   two-side identity confirmation completing; when handshake confirmation is
   lost, first re-verify with existing credentials — if revoked, credentials
   incomplete, or the existing protocol cannot complete confirmation, return to
   re-scanning. Ordinary disconnects or renewal network failures do not clear a
   confirmed pairing.
4. Phone credentials use an identifiable commit version or marker; after a
   write failure or process interruption, old and new fields must not be
   assembled into one valid credential set. Desktop and phone report a phase
   success only after the persistent commit succeeds; client commit protection
   is not a cross-end transaction between cloud and local.
5. Unbind first disables locally, then completes cloud cleanup through the
   existing revoke interface. Retryable compensation is persisted per pairId;
   the required authorization material is kept in secure storage, isolated from
   connection-usable credentials, cleared on completion. Network failures use
   bounded backoff; explicit auth failures stop retrying; compensation must not
   overwrite another pending revoke or block the current pairing's startup.
   Local-only completion does not claim cloud revocation; disconnect keeps the
   pairing.

**Transport retries must not decide whether business re-executes.** Keep the
existing persistent prompt receipts; classify retries per operation: read-only
queries are retryable; prompt/continue_run use existing persistent receipts;
upload_complete reuses the same-transfer-handle repeat-completion semantics.
Other writes are not auto-replayed; no new generalized operation log is added.
In-memory single-flight rejects different requests with the same ID;
cross-restart send results are queried through the existing persistent
receipts. Commands of an unaccepted old access generation must not replay
across an active disconnect. Accepted operations can query the original result,
but a Desktop/Agent restart does not auto-re-execute interrupted conversations.
Read-only requests can retry; there is no need to add persistent operation
records to every interface for abstraction's sake.

**Mobile settings manage the selected Desktop, not a second preference store.**
The phone uses a full-screen, scrollable Settings page with separate Model
visibility, Provider, and Skill management subpages. The Current desktop
section exposes `autoUpgradeSkills`, `autoTitleFirstTurn` and
`skillRecommend`. The remote desktop switch is **not** offered here: on that
machine the Desktop's Remote page switch *is* the whole preference (its own
state after a restart), and a phone row would write the value the host reads at
launch — so the two surfaces would describe one state differently until that
computer restarted. It is changed on the desktop only; the `autoConnectRemote`
key stays in the host's allowlist so an older phone build keeps working. Model
visibility edits the same Desktop `hiddenModels` list, using
provider-qualified identifiers; the management catalogue includes hidden
entries so they can be enabled again. The phone's language, update check and
pairing management remain in a separate This phone section.

- Handshakes advertise `desktop_settings_v1`, `skill_management_v1` and
  `provider_management_v1`. Older hosts leave these controls disabled with an
  upgrade hint; existing approval mode controls keep their original protocol.
- Handshakes advertise `compaction_v1`, and the phone's `/` menu offers the
  same Compact context tool as the Desktop input box. `compact_context` is a
  session-scoped write: the host forwards the standalone `compact` RPC and
  relays its operation id, and the phone reports the outcome only after the
  matching terminal `compaction_*` event (a missing event is reported as a
  missing result, never as a failure). An older host leaves the tool hidden.
- Handshakes advertise `fork_v1`, and a settled reply on the phone offers the
  same Fork action as the Desktop. `fork_session` is a session-scoped write:
  the host resolves the parent conversation from the Agent session id, forks
  the settled turn of the persisted `sourceEntryId` through the same path as
  the Desktop's own Fork button, and answers the new session + thread so the
  phone can open it. The command's own id is the idempotent request identity,
  so a retried fork converges on one child. An older host leaves the action
  hidden.
- `get_desktop_settings` / `update_desktop_settings` expose only the four fields
  above. Writes are partial, allowlisted, and committed by the existing Desktop
  settings store, never persisted or queued on the phone. `list_settings_models`
  reads the unfiltered Agent catalogue.
- `list_providers`, `update_builtin_provider`, `upsert_custom_provider`,
  `delete_custom_provider` and `probe_thinking_level` are the Provider page: one
  Desktop write per submission, through the same `agent_providers` paths the
  Desktop Settings dialog uses, so identical validation and catalog-collision
  rules apply. The probe is the dialog's "detect thinking levels" button: one
  level per call against the provider being edited (nothing is saved), answered
  by the host's Agent, so a level it accepts is a level that host will accept
  once the provider is saved there. Over the remote lane it gets a longer
  deadline than ordinary commands (`remote_peer_probe_thinking_level`), because
  it waits for the provider's first stream frame. A key
  travels one way only — the view reports `hasApiKey`, never key material — and
  the account provider (`future`) stays uneditable, built-in providers
  undeletable, and a custom provider's id immutable after creation. Custom
  providers carry their models (id, modalities, token limits, per-1M prices)
  in the same payload, so a phone and a Desktop can never hold half of one
  provider. `list_providers` participates in the oversized-read paging path.
- `list_skills`, `list_available_skills`, `install_skill`, and `uninstall_skill`
  operate on Desktop/Agent skills. Desktop and phone install/remove calls share
  a serialized management path and refresh Agent discovery before completion.
  All-upgrade runs sequentially, stops on error or leaving the page, and reports
  that earlier items may already have completed. Removal requires confirmation.
- Post-commit `app_settings_changed`, post-refresh `skills_changed`, and
  Agent-committed `provider_config_changed` invalidations reach the Desktop
  webview and the remote low-rate catalogue event lane. Both views reread
  authoritative data; the phone also reloads on opening/foreground/reconnect.
  Closed pages discard their temporary view state, and connection identity
  fencing prevents late responses crossing desktops. No offline writes or
  automatic mutation retries are introduced.

**Connection state and sync state are separate.** Internally at least
distinguish pairing validity, relay reachability, peer authentication/liveness,
Agent availability, and current data-sync progress. The Desktop can only
report entry-ready while waiting to scan; a completed phone handshake cannot
directly declare the current conversation history synced. Only the following
three connection states are shown to users; data-sync progress stays inside
the business without adding connection Badge states.

- Agent sessions and the event log remain the authority for execution facts;
  Desktop-owned workspaces, thread display attributes, and settings are
  handled by the corresponding business services. Remote adds no second set of
  business truth and does not copy those fields into the gateway again.
- Pull responses and pushes of the same catalog carry the same version system,
  e.g. `(state-source epoch, revision)`; version changes are produced only by
  the state source. The version must correspond to the data view the snapshot
  was built from, not the response send time. Old responses must not overwrite
  new state; after pairing switch or unbind, old requests must not backfill
  lists.
- The timeline keeps using the existing authoritative event identities and
  cursors: subscribe first with bounded buffering, then read the snapshot with
  a watermark, replay gaps, and dedup. Catalogs, settings, and capabilities
  also have recovery checklists — not only recovering the socket or the one
  timeline being opened.
- One recovery-coordination entry triggers each synchronizer, merging duplicate
  requests; foreground, network change, and connection success no longer each
  start an inconsistent refresh chain. Each data domain reports
  syncing/synced/failed separately; no one global loading screen blocks data
  that is already usable.
- The heartbeat mainly judges liveness; catalog reads and publishes must not
  block the heartbeat. Change notifications and low-frequency baseline
  calibration are kept; notifications may be lost, and snapshots/logs decide
  the final state. NATS does not carry business-log authority; publish/flush
  success must not be equated with the phone having applied the data.

## 7. Recovery contract and support codes

The following is the cross-end target contract, which must be bounded by the
Desktop lifecycle and user intent. The historical handoff and stop problems in
section 3 are fixed per section 8; real-device faults are still accepted via
integration results, with documentation not substituting for verification. The
common connection phase keeps `stopped`, `connecting`, `ready`, `reconnecting`,
`refreshing`, `failed`, `revoked`; the pairing phase and business sync states
are expressed separately. `ready` is entered only through the corresponding
connection-readiness threshold.

| Situation | Policy |
| --- | --- |
| Phone first connect or user manual reconnect | single attempt with a 20-second total budget; success enters connected, failure enters red disconnected — no three-minute auto-recovery |
| Network, DNS, timeout, or credential-endpoint network failures after a successful phone connection | auto-recover while remote is allowed; backoff bases 1, 2, 4, 8, 16, 30 seconds with ±20% jitter, single attempt at most 30 seconds, total recovery window at most 3 minutes |
| Invitation creation or pairing claim result uncertain | end the attempt and let the user regenerate the QR code and re-scan; no automatic re-consuming of the invitation |
| Credential expiry | only one refresh at a time; network failures follow the backoff policy |
| Newly issued and still-valid credentials rejected by NATS | the generation ends and the replacement is built from another mint, bounded by the three-per-ten-minutes generation budget; the status names `service_authorization` while that holds, and there is no unbounded loop of issuing and connecting |
| Pairing revoked, credentials invalid or corrupt | terminal `revoked`/pairing invalid; stop all connections and retries, clear the mirrored business state, and **keep that Desktop's local registration**, marked as an ended pairing (a registration means the paired page, whatever the credential says — see the launch rule above): the pages read 配对已失效 with 解除配对 as the way out, and offer no reconnect, since none could succeed. The user is told once, by name, and only when the pairing was answering in this app run; re-pairing the same machine replaces the registration and remounts its runtime, and an explicit unpair deletes it. Only a connection failure without revocation evidence keeps a *live* registration and offers a reconnect |
| Protocol errors or key subscription/task failures after readiness | at most three full-generation recoveries in ten minutes; beyond that enter `generation_unhealthy`; 60 continuous healthy seconds or a user manual reconnect resets the budget |
| Build failures before readiness | attributed to this connection attempt; cleaning candidate subscriptions must not re-consume the critical-task recovery budget |
| Receiving a Desktop active-disconnect, sleep, exit, or shutdown notice | the phone stops auto-recovery immediately, clears the list/timeline mirror, and enters a red standalone status page; after wake or reopen the user reconnects manually |
| User active disconnect or Desktop exit | local stop first, cancel all recovery work; no self-restart because of network recovery, saved credentials, or late results |

Mobile external states and user operations converge as follows:

```mermaid
stateDiagram-v2
    [*] --> Scan: no local Desktop registration
    [*] --> Connecting: local Desktop registration exists
    Scan --> Scan: invalid pairing code
    Scan --> Connecting: pairing succeeded
    Connecting --> Connected: handshake and readiness succeeded
    Connecting --> Disconnected: failure or 20-second timeout
    Connected --> AutoRecovering: transient network anomaly or heartbeat expired
    AutoRecovering --> Connected: recovery succeeded
    AutoRecovering --> Disconnected: total recovery over 3 minutes
    Connected --> Disconnected: Desktop active disconnect, sleep, exit, or shutdown
    Connected --> PairingInvalid: revocation or credential invalid/corrupt
    AutoRecovering --> PairingInvalid: pairing confirmed invalid during recovery
    Disconnected --> Connecting: manual reconnect
    Connected --> Scan: explicit unpair
    Disconnected --> Scan: explicit unpair
    PairingInvalid --> Scan: explicit unpair
```

In the diagram, "Connecting" and "AutoRecovering" map to yellow, "Connected" to
green, "Disconnected" and "PairingInvalid" to red. As long as a local Desktop
registration is kept, launch enters the paired page first and updates status in
the background; only no registration or an explicit user unpair enters the scan
page.

At most one ready connection is reported externally at a time; the candidate is
not a second operable entry. The `failed`, `revoked`, and actively-stopped
states must not create connections, refresh credentials, or start
connection-retry timers; the post-unbind cloud-revocation compensation runs
independently and must not re-enable remote. An explicit user re-enable creates
a new access generation; a pairing-invalid state still keeps the local
registration — the user can add a pairing from Desktop management or explicitly
remove the old registration. Auto-recovery must not clear business dedup
records, confirmed pairings, sync cursors, pending-query operation IDs, or
fault statistics; only entering a terminal state after over three minutes of
auto-recovery clears the current mirror list and timeline. Each fault class is
aggregated per fault cycle, at most 16 entries per rolling 24 hours, avoiding
offline spam and disk growth.

Support codes are used uniformly for logs and user-understandable error hints;
`LC999` only means an unknown local fault — known `local`-class faults use
`LC001`.

| Category | Support codes |
| --- | --- |
| Network or credential-request network anomaly (`network`, `credential_network`) | `NW001` |
| Request timeout | `NW002` |
| Remote service anomaly (`remote_server`) | `SV001` |
| Request rate-limited | `SV002` |
| Service authorization failure (`service_authorization`) | `AU001` |
| Credential expired or connection auth anomaly (`credential_expired`, `credential_connect`) | `AU002` |
| Pairing or credential revoked (`revoked`, `credential_revoked`) | `PA001` |
| Pairing code invalid or expired, or the handshake was refused (the bridge serves a different identity than the code it displays). A code another device already claimed is not this case: one invitation pairs one device, and the UI asks for a separate link instead of a new code for the same device | `PA002` |
| Pairing claim address untrusted (the phone picks the trusted production/test platform from the QR code; the environment is not limited by the APK version) | `PA003` |
| Pairing interface used an insecure transport | `PA004` |
| Desktop identity verification failed (the two builds cannot complete the handshake) | `PA005` |
| The pasted text is not a `futureos://remote/pair` link at all (usually a truncated copy) | `PA006` |
| A well-formed link from an older shape (`v` other than 2 or 3) | `PA007` |
| A required field is missing or malformed (again usually a truncated copy) | `PA008` |
| Unknown pairing fault | `PA999` |
| Protocol error (`protocol`) | `PT001` |
| Connection recovery budget exhausted (`generation_unhealthy`) | `RT001` |
| Insufficient consumption speed (`slow_consumer`) | `RT002` |
| Command subscription invalid (`command_subscription`) | `RT003` |
| File-transfer subscription invalid (`transfer_subscription`) | `RT004` |
| Event publish failure (`event_publish`) | `RT005` |
| Heartbeat or state publish failure (`heartbeat_publish`, `state_publish`) | `RT006` |
| No answer at all from the desktop within the first-connection budget (`no_first_answer`, the phone's own measurement; see 7.1) | `RT007` |
| System sleep (`system_sleep`) | `PW001` |
| Requested content does not exist | `DT001` |
| Local web service bind failure (`web_bind`) | `LC002` |
| Desktop's Agent offline | `LC003` |
| Credential persistence failure | `LC004` |
| Known local fault (`local`) | `LC001` |
| Unknown local fault | `LC999` |

> One known collision: the desktop's log line for replacing pre-v2 credentials
> reuses the tag `[PA003]` (`desktop/src-tauri/src/remote/supervisor/start.rs:505`),
> while this table reserves `PA003` for the mobile "untrusted pairing claim
> address" hint. The codes above are the contract; the desktop log tag is a
> local debugging label, not a user-facing code.

### 7.1 Customer wording and colors

The connection page, sidebar, and phone Badge share one meaning; low-level
phases must not be displayed to customers directly:

| Customer state | Color | Meaning and recovery |
| --- | --- | --- |
| Connected | green success | the current connection is usable. On Desktop it means the remote entry is usable; the phone must also confirm the desktop is online and local services are usable; it does not mean all history is synced |
| Connecting | yellow warning | temporarily unusable with a connection or auto-recovery action actually running; merges first connection, waiting for desktop, reconnect, renewal, and local service recovery. Customers need not understand the differences |
| Disconnected | red danger | actively stopped, an explicit Desktop-disconnect notice received, pairing invalid, first-connection failure, or auto-recovery terminated. Ordinary disconnects offer reconnect; pairing-invalid offers only explicit unpair |

A first connection that is never answered is the Disconnected row, not the
Connecting one. The transport says `connecting` while an attempt is in flight
and `reconnecting` between them, which are also its words for a healthy
connection on its way back; a pairing that has never been answered therefore
had no wording of its own, and the phone sat on yellow "connecting" while the
client retried behind a five-minute timer — a state the yellow rule above
forbids, because no action is running. The phone measures the silence itself
(`mobile/src/remote/useDesktopConnection.ts`, `FIRST_ANSWER_BUDGET_MS`): one
full minute in front with not one answer, three times the 20 s an unready
client gives an attempt and well inside its five-minute silence, after which
the page turns red and says the desktop is not serving this device, quoting
`RT007`. The clock runs only while the app is in front and starts over on an
explicit retry, and a pairing that has answered even once never enters this
state — its disconnections keep the ordinary reconnect story.

The display model is fixed as three layers; components must not assemble
wording from low-level phases themselves:

1. `level` is the most intuitive green/yellow/red availability — only
   `connected`, `connecting`, `disconnected`.
2. `customerState` is a customer-understandable class, e.g. connecting, waiting
   for desktop, desktop preparing, pairing invalid, network anomaly, service
   unavailable. Classes merge by recovery action and do not map to single
   protocol anomalies.
3. `supportCode` is a stable technical classification, e.g. `LC003`, `PA001`,
   `NW002`. The UI shows no raw exceptions; support staff locate further via
   the error code plus the console's phase, retry, and raw error.

The display result also carries `action`, limited to wait, check network, open
or restart Desktop, reconnect, unpair, retry later, or contact support. Color,
customer state, action, and support code must be produced once by the same pure
conversion layer; the Desktop connection page and sidebar, the phone Badge, the
empty state, and the input area only consume that result. Low-level phases like
`connecting`, `reconnecting`, `refreshing` remain underneath for executing
recovery policies and logging, but cannot directly decide customer wording.

An unpaired Desktop's sidebar shows no status dot; the pairing entry keeps the
original flow. The phone shows yellow waiting only when new heartbeats are
missing and an active disconnect is unconfirmed; "the gateway is still
connected" must not be treated as the desktop being usable, and an unknown
cause must not be arbitrarily interpreted as the Desktop having exited. After a
confirmed desktop active close, show red, with the recovery hint asking to open
the desktop and enable phone remote — never silently re-enabling the desktop's
remote permission.

The phone Header always keeps the Desktop selector, status dot, and settings
entry. The dot-tap popover and the yellow/red standalone status pages all order
as "status, description, remedy", with description and remedy on separate text
lines — never merged into one paragraph relying on auto-wrap. Everywhere uses
the same wording map; the description may append a support code, no trailing
period. Pairing-invalid shows "Pairing invalid" with an "Unpair" action — never
"Reconnect". Detailed errors and phases stay in console logs; a partial-feature
failure does not turn the still-usable main connection red, and the
connection-lifecycle red banner is not used.

During yellow, all remote communication (requests, sends, uploads, downloads,
model/thinking-level and approval changes) freezes; local browsing, scrolling,
and editing can continue. If yellow comes from a normal list or session, keep
the original page and data without flashing empty; if it comes from first
connection, manual reconnect on the red disconnect page, or no successful
content yet, reuse the same standalone status page, only swapping the fixed
positions' icon, text, and button into a loading animation. Entering a red
terminal state clears the mirror list/timeline and shows the reason, remedy,
and action buttons on a standalone status page that keeps the Header.

## 8. Development plan and acceptance

Deliver in the following order; this round's development tasks are limited to
FutureOS's Desktop and mobile, verifiable with the existing future-server and
NATS deployment. Each step keeps the current Desktop hosting form and the
existing business and pairing flows; client protocol fields and version
snapshots enable progressively per the section 2.4 compatibility strategy —
old and new lifecycles never hold control simultaneously. Server work is listed
separately in section 9's backlog and is not a release dependency this round.

1. **Module boundaries**: extract the Desktop host adapter, define input
   events, status output, business/file/credential interfaces, and error types;
   first remove Remote's bidirectional direct calls with the host, without
   migrating data ownership.
2. **Lifecycle**: let a single supervisor take over the existing startup,
   rotation, reconnect, and stop, removing the replaced global retry paths;
   simultaneously fix the phone's old-connection early invalidation, handshake
   mutual overwrite, and old-result install during stop.
3. **End-side pairing and business commits**: implement pairing request
   deadlines and cancellation, re-scan after failure, credential
   consistent-commit, and compensation through the existing revoke interface;
   define operation IDs, access generations, and safe-retry rules for Desktop
   and mobile without changing platform interfaces.
4. **State convergence**: unify recovery coordination, catalog revisions,
   timeline watermarks, and Agent availability; complete real cross-end fault
   verification. Only after interface isolation and host-substitution tests are
   met is extracting a separate crate discussed.

Acceptance is based on observable invariants, covering at least:

- Normal scan/paste pairing, re-pairing, unbind, creating and continuing
  sessions, approval, stop, and attachment operations keep the original
  business semantics; existing setting defaults and authorization scope are
  unchanged; upgrades do not force already-paired devices to re-scan.
- After normal close and confirmed force-quit, Remote accepts no more commands,
  the self-started Agent sidecar exits, and conversations end; cancelling the
  exit keeps the original state.
- When active stop coincides with connection success, HTTP return, credential
  write, or system wake, remote must not recover in the end; commands of an old
  access generation that were not accepted must not execute after re-enabling.
- Network switches, long offline, gateway restarts, both ends' JWT renewal,
  phone return to foreground, and Desktop sleep-wake; candidate failure does
  not break a still-healthy old connection, and data converges after the failed
  chain recovers.
- Claim succeeded but response lost, or a process exit during credential write:
  no fake success, no mixed credentials, no infinite claim retries; the user
  can regenerate the QR code to complete pairing. When handshake confirmation
  is lost, complete credentials retry per the existing protocol; when
  unconfirmable, re-scanning is allowed.
- When the unbind server is unreachable, disconnect locally in time, with the
  cloud-cleanup result shown truthfully; compensation does not block a new
  pairing, does not restore the old connection, and does not promise the cloud
  immediately kicks other existing connections.
- Complete old/new client compatibility verification in an environment with
  unchanged server code, database schema, API, JWT permissions, and NATS
  configuration; side-effect operations with uncertain results are not
  auto-replayed when the new capability is absent.
- Late catalog snapshots, lost terminal events, Agent offline with heartbeat
  present, duplicate operations, and Desktop restarts; must not misreport
  business usability, regress/overwrite state, or execute twice.
- Verify the Remote core with a substitute host and simulated transport —
  loading no Tauri, reading no real accounts, and starting no second same-user
  Agent; real-device fault injection and source/simulation test results are
  reported separately.

### 8.1 Client implementation status (2026-09-14; code re-checked 2026-09-26)

The client refactor described in this section has landed in the repository —
the table below maps each domain to its code. The "verification focus" column
records what the round planned to exercise on simulators and real devices; this
document does not track that acceptance run's results. future-server remains
unchanged.

| Domain | Implemented | Verification focus |
| --- | --- | --- |
| Host boundary | `future-remote-server::services` defines the business/state/pairing/file interfaces, `future-remote-protocol` carries wire DTOs and Server defines pairing credentials; `remote_host/` implements the Desktop business/catalog/file/platform adapters; `agent_events.rs` outputs events, wired into Remote by the integration layer; protocol commands can inject a substitute host | original session, approval, workspace, attachment business semantics and permissions stay consistent |
| Desktop lifecycle | a single `Supervisor` owns user intent, access generations, the active runtime, retry budgets, and the background task group; stop/sleep cancel uniformly; initial connection and renewal share candidate build and readiness install; wake recovery reports yellow only while tasks run | stop vs readiness interleaving, sleep-wake, brief offline, gateway restart, both ends' renewal |
| Mobile connection | a single connection attempt; first/manual connect limited to 20 seconds; post-success auto-recovery uses ±20% jitter backoff limited to 3 minutes; explicit Desktop-disconnect notices stop retries; business requests uniformly pass the ready/desktop-available gate | foreground/background, system pickers, network switches, the 20-second and 3-minute boundaries, late recovery not crossing an active stop |
| Status display | Desktop and phone both produce `level`, `customerState`, `action`, `supportCode` once via a pure conversion layer; green/yellow/red consistent; the phone Header, status popover, frozen lists/sessions, and standalone status page reuse the same result | fixed slots without flicker; status, reason, remedy, and actions consistent; raw errors only in the console |
| Pairing and unbind | HTTP has deadlines; credential double-slot commit compatible with old versions; startup routing keys on the Desktop registration rather than credential validity, and a phone with machines always has one open (a stale or missing selection moves to the first machine left, never back to the chooser with no back affordance); revocation/corruption keeps the registration and shows pairing invalid; only explicit unpair deletes; cloud revocation keeps persistent compensation | offline unbind, process interruption, re-pairing, no jump to the scan page on first screen after revocation, cross-environment compensation not misfiring |
| Commands and the pending-send queue | handshake challenges do not revoke each other, with expiry and count caps; commands keep single-flight and persistent prompt receipts; new phone commands and persistent pending-send records carry access identity, and unaccepted operations of an old identity do not auto-execute across stop/restart | lost receipts, Desktop reopen, legacy pending-send record upgrades; accepted ones only query receipts, unaccepted ones keep drafts for the user to resend |
| Catalog sync | the same source builds handshake/query/push snapshots, serially assigning `(epoch, revision)`; all visible fields participate in version judgment; the phone verifies by handshake source and commits uniformly; read failures do not publish an empty catalog | old pushes/late queries do not regress, re-pairing does not backfill, field updates and a truly empty catalog are both reachable |
| Timeline and recovery | fixed replay watermark and event-cursor paging; legacy offset replay compatible; a unified mobile recovery entry; the real-time wait queue over-limit converts to persistent replay; catalog domains offer idle/syncing/ready/failed, the timeline keeps existing sync phases | streaming interruption, missed end events, new events during paging, long offline and large event volumes |
| Agent availability | an independent, bounded, read-only RPC probe of the existing Agent; heartbeat/status publish availability; phone and Desktop merge into yellow connecting with the connect action and LC003; Agent recovery triggers re-sync | Desktop online but Agent unreachable must not misreport business normal; no re-pairing after recovery |

The Desktop's new `~/.future/remote_pending_revokes.json` records only the
pairing ID and original platform address — no account tokens or connection
private keys; the phone's compensation credentials stay in system secure
storage. Neither end adds platform interfaces, database structures, or JWT
permissions. Cloud revocation is an independent compensation task that cannot
re-open local remote access; it ends with the Desktop process.

### Implementation details and compatibility boundaries

- A catalog version represents one snapshot serially collected by the Desktop
  state source; versions are not produced at send/receive time. Sessions and
  workspaces are numbered separately; no claim that multiple data domains form
  a cross-database transaction. A new source can only be established by
  identity confirmation; ordinary pushes cannot switch epochs. Old Desktops
  without version fields keep using request order plus client-generation
  protection.
- New replay responses include `watermark` and `nextSinceIdx`; follow-up
  requests carry `replayUntilIdx`, collecting only immutable events within the
  first round's watermark. If the retained window has become a newer
  projection, return an error and let the synchronizer rebuild from persistent
  state; never commit a mixed half result. Old Desktops not returning these
  fields keep the phone's existing offset paging.
- Ordinary disconnects/renewals keep the access identity; active stop, Desktop
  reopen, or sleep-wake update it. When a pending-send record lacks identity or
  mismatches, auto-recovery can only query accepted receipts; without a
  receipt, clear the auto-delivery intent and keep the session draft. A user
  actively re-sending is a new authorization action.
- A remote `prompt` names a conversation the client *listed*. An empty session
  id is a new-conversation draft and still creates its thread lazily; a session
  id no thread on this Desktop owns is refused (`session_not_on_desktop`) rather
  than answered with a conversation of its own. The old behavior made "message
  for conversation A" and "message for an id I have never seen" the same thing,
  so a client reading a merged list across Desktops had its text silently
  re-homed into a new chat — under a title derived from it, with nothing
  reported. A deleted conversation reads the same way and is refused for the
  same reason.
- Agent probes take at most 3 seconds per round, 3 seconds apart; a successful
  result over 10 seconds old is no longer considered available; monotonic
  clocks are used. Only the existing Agent is connected — no second Agent
  started, no resident service created.
- The Desktop chunk protocol only handles NATS messages; file path permission,
  session attachment ownership, upload staging, thumbnails, and controlled
  reads all stay in the host adapter layer. The architecture separation does
  not change file-access authorization.

Verification runs in CI (GitHub Actions): Desktop/Mobile TypeScript and ESLint,
Tauri `cargo fmt --check`/Clippy, `git diff --check`, and the test suites.
Simulator/real-device lifecycle, real gateway faults, and Desktop sidecar exit
still need concentrated acceptance; static checks and automated tests do not
substitute for those results.

### 8.2 Mobile unified recovery coordination

- The transport layer only reports connection recovery and orchestrates no
  business data; `useDesktopConnection` owns the recovery checklist of *its*
  desktop, `useAppLifecycle` decides when every runtime is asked to recover, and
  `RemoteContext` no longer maintains a second set of recovery functions.
- An independent `RecoveryCoordinator` executes recovery serially per client
  instance: same-round sync notifications merge; a reconnect during an
  in-progress pull schedules one follow-up recovery, avoiding treating the pull
  on the old chain as the new chain's recovery completion.
- Foreground/network recovery records the coordinator version before calling
  transport recovery. When the transport has already reported a reconnect, wait
  for that round's recovery; a healthy connection completing only its probe
  gets a supplemental status recovery from the lifecycle entry. No duplicate
  pull even if the refresh inside the reconnect callback already completed.
- Each round starts by checking the access generation, current client, and
  ready state; after unbind or client replacement, old tasks cannot start a
  later round and the new client need not wait for old requests to finish.
  Issued catalog requests are still blocked from late write-back by each data
  domain's client/generation/request-order validation.
- The timeline immediately abandons tasks waiting on the old transport via
  `SyncEngine.restartAll` and recovers from persistent state, without waiting
  for catalog requests; catalogs and settings pull in parallel, a single
  failure not blocking the others. This does not promise multiple data domains
  share one transactional snapshot; catalog versions and timeline watermarks
  follow the independent-source contracts of section 8.1.
- `RemoteClient` owns the first-connect/recovery deadlines, backoff timers, and
  the 15-second presence freshness itself; NATS SDK auto-reconnect is off,
  avoiding the SDK and the local state machine retrying separately. Entering
  non-ready or Desktop-unavailable states makes the unified business gate
  reject all remote communication.
- App launch first publishes the Desktop registrations from SecureStore, then
  asynchronously reads active credentials and connects. The desktop's `unpaired`
  notice, a platform refusal to renew the credentials (`revoked`), and a
  revocation confirmed by asking the platform after a terminal connection failure
  all settle that one connection on `revoked` and **keep that one** Desktop's
  registration, marked as an ended pairing: the pages read 配对已失效 with 解除配对
  as the way out, and offer no reconnect, since none could succeed. The user is
  told once, by name, and only when the pairing was answering in this app run.
  The first screen after a revocation is therefore the paired page (never the QR
  screen a phone with a registration must not fall back to), and the machine can
  be removed or paired again. A connection that merely failed (timeout, sleep,
  no network) keeps a live registration and offers a reconnect.
- New regressions verify notification merging, follow-up recovery during an
  in-progress reconnect, old-client exit, the new client not blocked, recovery
  possible again after failure, and no duplicate refresh after foreground
  rebuild completes. Real-device fault injection is not yet executed.

### 8.3 Concentrated test order

Rebuild Desktop and mobile on the current branch, keeping the existing
future-server. Old-client compatibility paths can be tested separately, but old
builds must not substitute for this round's new-protocol acceptance.

| Operation | Expected result |
| --- | --- |
| Scan/paste pairing, send, continue, approve, stop, upload, download | original business flow and permissions consistent, no duplicate messages or duplicate execution |
| Phone foreground/background switch, network on/off, network-type switch | catalogs, settings, and timeline converge after recovery, cache does not flash empty; native pickers do not falsely trigger long backgrounding |
| Desktop offline/recovery, sleep/wake, both ends' renewals interleaved | pairing kept; candidate failure does not break the still-usable old connection; repeated failures have a clear recovery state |
| Desktop normal exit, confirmed force-quit, reopen | no remote commands accepted after exit; the owned sidecar exits; reopening does not auto-execute old unaccepted operations, existing receipts restore display |
| Desktop online but Agent temporarily unavailable, then recovers | show chain-online and Agent-unavailable separately; re-sync after Agent recovery, no re-scan needed |
| Offline unbind, immediate re-pair, network then recovers | local disconnect in time; old results do not backfill the new pairing; cloud compensation neither blocks the new connection nor re-enables the old one |
| Disconnect while streaming output, then paging or rename during recovery | no catalog regression; replay neither duplicates nor misses persisted events; still converges after long backlogs |

After the simulator concentrated regression completes, real devices supplement
wireless-network-switch and system-lifecycle verification. No second same-user
Agent is started during testing.

## 9. Server-side follow-up backlog (deferred this round)

Deferral reason: future-server involves the database, authentication, NATS, and
cross-end integration with high test complexity; this round completes the
client architecture and reliability improvements first. The items below keep
the problem evidence, solution direction, and acceptance requirements for a
later separate schedule; the server is neither modified nor deployed this
round.

| Backlog | Problem and follow-up direction | Later acceptance focus |
| --- | --- | --- |
| Pairing creation transaction | put the revocation of the old pairing, invitation creation, nonce, and related writes into a transaction, making concurrent re-pair commit order explicit, avoiding half-finished states from mid-failure | fault injection per write point, concurrent invitation creation, old-binding state after rollback; keep the existing one-phone rule |
| Recovery after claim-result loss | when there is a real experience gain, design idempotent recovery for the same device's same claim; recover or re-issue credentials by proof-of-possession of the binding key — never re-claiming with an already-consumed QR code alone | lost responses, duplicate requests, other-device replay, invitation expiry, and refresh-token safety; re-scanning stays accepted this round |
| Cloud revocation timeliness | verify the online JWT validity period and existing-connection revocation behavior; if immediate invalidation is needed, design a NATS revocation or equivalent mechanism with an explicit effective deadline | established connections, old-JWT reconnects, renewals, offline Desktops, and multi-instance propagation; verified separately from local stops |
| Server protocol evolution compatibility | only when the recovery interfaces above really need extension, decide interface versioning or capability expression; no server-side negotiation system added just for client internal refactoring | old/new Desktop/phone mixes, staged upgrades, rollbacks, and old-interface behavior kept |

When resuming these backlog items, re-verify the future-server source and
deployment baseline first, then decide the concrete implementation and test
environment. This table is a follow-up work record, not authorization to
execute this round and not a claim the capabilities are implemented.
