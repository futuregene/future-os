# FutureOS Mobile

> ([中文](README.zh-CN.md)) FutureOS Mobile is the native mobile terminal for the
> desktop Remote feature. Android and iOS are both supported; the business
> layer, theming, i18n, and credential storage stay cross-platform. Running the
> APK on a HarmonyOS phone via Zhuoyitong is not a native HarmonyOS client; the
> system-picker and cross-app file-operation boundaries are in the
> [HarmonyOS compatibility audit](harmonyos-compatibility.md).

The install-and-pairing user flow is in the
[phone remote guide](../../wiki/en/Remote.md); this page is for source
development and distribution maintenance.

## Current capabilities

- Pair by scanning the desktop's one-time QR code, or paste the pairing code
  manually.
- One phone can save multiple Desktop pairings and switch between them; each
  Desktop still allows only one paired phone.
- Connects to remote NATS using a device-independent NKey, short-lived JWTs,
  and refresh tokens.
- Shows the desktop's online status and session list; creates or continues
  desktop conversations.
- Streams replies, thinking, and tool execution; supports approval, stop,
  model, thinking level, and rename.
- A prompt taller than the phone is previewed, never drawn whole. More than
  16 lines (or more than 10 000 characters, which one line can reach) draws a
  bounded head in the bubble — the same budget and threshold a code block uses —
  and a control under it opens the whole prompt in a reader of its own, where a
  copy button takes it away. The reason is measured, not aesthetic: on a
  reporting device a prompt bubble several viewports tall painted its accent fill
  and **none** of its text, at every scroll position and after every restart,
  while the same prompt rendered once clipped — the failure follows the row's
  height, so the transcript must not grow one and expanding in place cannot be
  offered.
- Sessions support pin, rename, single delete, and multi-select batch delete;
  workspaces can be deleted wholesale (including their sessions; files inside
  the desktop's workspace directory are not deleted), and workspace
  collapse state survives restarts. In a batch a pinned conversation is tickable
  on every page: a pin decides where the row is drawn — above the groups — not
  that it cannot be deleted, and leaving it out made the rows a reader pinned on
  purpose the only ones the batch could not address. A workspace's own
  "select sessions" reaches the conversations pinned inside it too, which its
  heading already counts.
- The "new conversation" button asks a different question on each page. The
  **workspaces** and **recent** pages both list both kinds of conversation, so it
  opens on that choice first (workspace / chat, workspace in force, with that
  machine's workspace list behind the workspace answer). The **conversations**
  page *is* the list of chats that belong to no workspace, so there is no second
  possibility there and it creates a chat straight away. The recency page used to
  do the latter, which made the same button skip the chooser on one page and open
  it on the page beside it — and left no way to start a *workspace* conversation
  from the one list that holds every workspace's. Choosing "chat" does not carry
  a workspace picked for the workspace answer into the draft.
- The session list opens on the **recent** page (`lastTab`), and returns there
  when a chat is closed. Its three pages are, **in order**, recent, workspaces
  (its conversations filed under their workspace) and conversations (the ones in
  no workspace). Recent leads the row: it is where the app opens, it is the one
  page that needs no knowledge of which workspace a conversation lives in, and a
  row whose default sat in the middle started the reader in the middle of it.
  It lists every conversation (workspaces included), newest reply first. The recent page
  splits into "active" — running, queued, or waiting on the reader's approval,
  which is *not* streaming and would otherwise be filed under "earlier" — above
  "earlier". The two stretches use different clocks: active is ordered by when
  each conversation **started** (`createdAt`, falling back to recency on a host
  that does not send it) because a running turn rewrites the last-reply stamp
  every second and re-ranked its row under the reader's thumb; earlier stays on
  the last reply. A pin keeps its marker but not its place, and a fork is a row
  of its own (the page draws no tree). A row's second
  line names its workspace (or says "chat"), with the age on the right (just now
  / minutes / hours / yesterday / days / a date). A search flattens the page,
  drops its captions, and ignores the window below. "Earlier" draws twenty rows
  at a time, with a "show N more" row under them opening the next stretch; the
  caption counts the whole stretch rather than the drawn part, so "Earlier 47"
  with twenty rows and "show 27 more" agree. Active is never windowed — that is
  what the reader came for — and a caption is drawn only over rows that exist.
- The session list's header is two rows: a desktop picker (a chosen machine shows
  its own glyph and name, the name on up to two lines, and the row takes a line
  of its own at the reader's largest text size), the **More** menu `⋯`
  (Apps, search, batch selection, archived) and settings; the row under it belongs entirely to
  the page switch (recent / workspaces / conversations). The search field and
  the batch bar still replace that lower row, so the header — machine, tools,
  settings — stays visible while typing or selecting. The connection dot is not
  a control of its own: it sits at the end of the picker's trigger, and the sheet
  that trigger opens is both the machine choice and the connection's own
  explanation — the dot's state in words, the reason, and the action that reaches
  the machines again. Two controls beside each other meant the header paid two
  touch targets and the reader had to guess which one to tap when something was
  wrong, when both were answers to the same question.
- **Apps** in the More menu opens a dedicated Apps destination, and appears when
  at least one paired desktop advertises `apps_v1` (even when its app list is
  empty). It probes every paired desktop that advertises `apps_v1`; the device
  dropdown lists all of them, prefers the active desktop among those that
  currently have apps, and auto-selects only a desktop with apps so a populated
  list opens without an extra tap. When no connected desktop has apps (all empty
  or the previously populated desktop disconnected), the page starts on a blank
  no-apps state with the desktop picker; selecting an empty desktop shows its
  empty state and Create app action; a non-empty desktop's app list opens with a
  dashed Create app card that starts the same draft conversation. An app opens in a
  WebView showing the bundled remote app page; system back first leaves the app
  for its list, then leaves the Apps screen. Desktops advertising
  `apps_manage_v1` also get each app's pin/unpin button and a drag handle to
  reorder it within its pinned or unpinned group (`set_app_pinned` /
  `move_app`). Desktops advertising `apps_edit_v1`
  also get a small pencil beside each app title (edit name/description) and
  **Modify** in the open app: annotation mode in the WebView, a vertically
  draggable modify box with an overall-request composer and attachments, and a
  send that resolves the shared apps workspace/conversation via
  `prepare_app_modify` before opening it and sending the prompt naming the
  target app subdirectory.
- The workspace picker in the new-conversation dialog can register a directory
  on the connected desktop as a workspace. The user types the host path (the
  phone has no folder picker for the desktop); the directory must already exist,
  and a path that already has a workspace reopens that one instead of
  duplicating it. The action requires the desktop's `workspace_create_v1`
  capability; older desktops do not expose it.
- Workspaces can be pinned too (the group menu in the workspace tab). A pinned
  group sits below the pinned conversations and above every unpinned group; the
  flag lives in the desktop store, so it survives a re-pair and the desktop rail
  orders its groups by it as well (the same rule, from the same column). The
  menu requires the desktop's
  `workspace_pinning_v1` capability; older desktops do not expose the action.
  Pin acknowledgements carry the same versioned workspace snapshot as pushes
  and reads, so late replies cannot undo a newer pin state.
- Paginated history loading, deduplication by `(runId, idx)`, and real-time
  event backfill via `get_events_since` after reconnection.
- The 15-second "loading messages" state is a **display-only guard**, and what it
  covers is narrower than it looks. It spans one conversation's *first commit* —
  the whole `get_state → history → replay` sequence — not a single request. It
  cancels nothing: the lane keeps retrying behind it, no request is aborted, and
  the button under the timeout message is what actually restarts the lane. And it
  is disarmed the moment anything is committed, because the cold open publishes a
  history preview before replay is awaited; a stall after that shows the sync
  notice above the transcript, never the spinner and this timeout again. Reading
  it as "the lane gave up" is therefore wrong in both directions: a spinner that
  never becomes this message means the first commit never happened *and* the
  guard is not running (a backgrounded screen defers `restart`, which makes
  Retry a no-op), while a timeout followed by messages on its own is the lane
  recovering normally.
- Pick images from the system photo library or shoot with the system camera;
  add file attachments through the system file picker; a message carries at most
  10 attachments in total, images included; download session attachments and
  preview images, Markdown, text, and JSON in the app — other supported types go
  to the system app to open, save, or share. Text, Markdown, and JSON previews
  render only the first 2 MiB. The preview page can also share the original file
  or open it in another app; a missing reader does not block saving and sharing.
- The folder button atop a session shows the session's directory on the
  desktop; enter subdirectories, go back up, refresh the list, or toggle hidden
  files; tapping a file reuses the phone preview/system-open flow.
- Android supports **sharing** text/images/files from other apps; iOS adds a
  native Share Extension that saves shared content; the next time FutureOS
  opens it imports text/links/images/files. You can create a normal/workspace
  session or pick an
  existing one; content appends to the target session's draft, preserving
  existing text and attachments — nothing uploads or auto-sends before
  confirmation. iOS save/external-open also integrate the native document
  picker/Open In respectively; the legacy native bundle keeps the share-sheet
  fallback. The extension needs an Apple App Group and a separate signing
  profile, and must be explicitly enabled with `FUTURE_IOS_SHARE_EXTENSION=1`;
  the existing release workflow is unchanged and does not package the extension
  by default. See [iOS capabilities and signing config](ios-platform-parity.md).
- seed, JWT, and refresh token are stored separately in the Android
  Keystore-backed SecureStore; plaintext never enters AsyncStorage, logs, or QR
  codes.

## UI language

- Default "follow system": the UI uses Chinese when the system's preferred
  language is Chinese (including simplified and traditional regions), English
  otherwise.
- "Settings → Language" in the session list offers "Follow system / 中文 /
  English"; it can also be chosen at the bottom of the pairing page before
  pairing.
- A manual choice takes effect immediately and is saved locally; restarts,
  desktop switches, or going offline do not change it.
- Choosing "follow system" immediately re-reads the system language; changing
  the language in system settings syncs automatically when returning to the
  app.

## Chat hints and update reminders

- The input area keeps two rows: one for text input, one shared by the model,
  thinking mode, `/` skills, attachments, and the send/stop buttons. Below
  380pt or with large font sizes the toolbar tightens its gaps while keeping
  both the model and thinking selectors visible; action buttons keep a 44pt
  touch target.
- Typing `/` at the start of a message or after whitespace, or tapping the `/`
  left of attachments, expands the skill candidates above the input. Keywords
  filter by skill name, description, and available Chinese metadata; selecting
  inserts only `/技能名 ` without auto-sending. Closing the candidates keeps
  the draft; URLs and paths with separators do not trigger completion. While
  the candidates are open, the current Agent's installed-skill catalog is
  refreshed (remote read-only `list_skills`, handshake capability `skills_v1`);
  older desktops show an upgrade hint, with manual full-command input still
  working.
- The chat top shows "Workspace · Name" or "Non-workspace session", including
  for newly created sessions before any message is sent.
- A failed send names which failure it was instead of one sentence for all of
  them: the desktop still running a reply, another device holding it, a prompt
  too large, a compaction in progress, a dropped connection, a file that never
  transferred, a file the desktop's own quotas refused, or a waiting message
  that left the queue before it could be changed. Whatever is left over — a
  refusal only the paired machine (or the Agent behind it) can name — is shown
  with that machine's own words, on one line. The old catch-all pointed at the
  message's text, which is the one part that was fine; and the machine that
  refused is another computer whose log the phone cannot read, so the wording
  is also the only diagnosis a report of it can carry.
- A document picked through the system file picker is copied into the app's
  cache before the message carries it, exactly like a converted image. The
  picker answers with the provider's URI (a `content://` one on Android), and a
  provider may serve only a stream: no size, no random access — where the upload
  reads one chunk at a time through a seekable handle and sees nothing left to
  send. Reading the whole document is the fallback for a copy that comes back
  empty, and a document that cannot be read at all is refused while the picker
  is still open (the waiting message's "+" cancels before it re-sends, so a file
  that failed later would cost the message as well).
- System notification permission is requested after pairing connects.
  Notifications fire when the current desktop's task completes or fails —
  including the currently open session; manual stop does not send a completion
  notification. System notifications contain no message body; when
  unauthorized, the foreground uses in-app hints. Real-time events and session
  snapshots jointly detect the end state, avoiding missed or duplicated
  snapshot reminders for short tasks.
- These are **local notifications, not offline push**. iOS builds declare no
  APNs push capability and Android builds declare no FCM receive permission;
  ordinary backgrounding keeps at most a 5-second fast-return grace period,
  photo/camera/file pickers at most 60 seconds; the remote connection is
  released afterwards. The OS may also pause JavaScript earlier. A running
  task that was observed only reminds after returning to the foreground and
  syncing to the completed state. Real-time notifications are not guaranteed
  after the system kills the app, and restarting does not pop all historical
  completion records. Notification permission and Do-Not-Disturb are managed
  by the phone OS.
- Updates are checked on launch, return to foreground, and during sustained
  use (successful checks 6 hours apart, retried after network failure). The
  same version prompts only once per launch; confirming continues with the
  Android package / iOS App Store update flow. Local dev packages only open the
  download link; TestFlight updates remain managed by TestFlight.
- The update dialog shows current and available versions on separate lines,
  keeps the build number or commit hash, and marks test, nightly, dev, or local
  builds. Dev/local builds do not claim a nightly build as a newer version;
  buttons distinguish browser download, Android download-and-install, and Go to
  App Store.

A new native dependency `expo-notifications` was added; existing dev clients
need a rebuild and reinstall — refreshing JS alone is not enough.

Reliable reminders after long background, lock screen, or process termination
still need platform-side push delivery, device token registration, and
APNs/Android push configuration; that chain does not exist today. Notification
permission granted, or holding WSS for a short time, must not be read as having
offline push.

### UI and connection regression checks

- Delete session, batch delete, delete workspace, and unpair desktop uniformly
  use `DialogSurface` and common buttons; session rename uses the same form on
  iOS/Android, and download progress reuses the same dialog surface.
- Android prompt-dialog bodies disable native text selection to avoid OEM
  selection-control gray backgrounds; iOS keeps text selection. Both ends can
  still scroll to read the full prompt. Real devices must cover download/update
  dialogs, long text, large font sizes, and landscape.
- Files the user actively opens or downloads under 1 MiB no longer prompt a
  cellular-data confirmation; at 1 MiB, cellular and unknown network types
  prompt separately, with detection failure treated as unknown. Wi-Fi/Ethernet
  and cache hits do not prompt. Attachments, file links, original-file
  save/share, and Markdown images share the same rule with no automatic
  prefetch.
- Attachment sources and file open/save/share menus reuse `ActionMenu`; after
  choosing a source, wait for the menu to close before invoking the system
  camera, photo, or file picker. Android's album resolves its route through the
  native probe (`resolveImagePickRoutes`, `future-file-handler`) before anything
  launches: Android 13+ uses `PickVisualMedia` (the system photo picker, with
  multi-select) when that picker answers. Below 33 a gallery is preferred, but
  only when it answers the intent the app actually launches — image
  `ACTION_GET_CONTENT`, which expo-image-picker's legacy contract invokes; the
  contract cannot target one component, so a gallery that only advertises
  `ACTION_PICK` on MediaStore's image collection falls through to the next route
  rather than risking a file manager. Never launch the pick through
  expo-intent-launcher: it resolves a result's `data` to the *Intent's* string
  (`"Intent { dat=content://… }"`), not a URI, so a real pick could never open.
  A real photo picker (framework, AOSP backport
  `androidx.activity.result.contract.action.PICK_IMAGES`, or its Play-services
  build) still wins over any hand-drawn UI. The probe's `<queries>` entries name
  the scheme as well as the MIME type, because package visibility hides a
  gallery whose filter declares `android:scheme="content"` from a rule that only
  names a type.
  When no app can present the album at all — an Android compatibility container
  such as 卓易通 on HarmonyOS, which exposes neither a gallery nor a photo picker
  to the APK — the app draws the grid itself (`AlbumPickerModal`, fed by
  `listAlbumImages`: MediaStore first, then the usual photo directories) instead
  of letting AndroidX degrade to `ACTION_OPEN_DOCUMENT`, the document picker that
  "选择手机文件" already covers. Only that route asks for the media permission,
  and it says so in the grid when it is refused; the system pickers keep working
  without it. "Album" is recognized from the app's package name, and an unknown
  package is not treated as a gallery (showing a file list under an album label is
  the failure being prevented). No route asks for a full-album permission beyond
  that grid case. System permission dialogs and system pickers are still drawn by
  the OS.
- Returning to the list from a session keeps the list instance and scroll
  position; the list's reverse enter animation is not replayed. In the
  workspace and conversation lists, independent sessions keep compact spacing
  without widening when other sessions appear or child sessions expand; only
  the parent session shows an expand button, and a child session's title shares
  its parent's title column. That button is a +/− tree-node toggle (collapsed
  `+`, expanded `−`; the chevron remains the workspace group-header collapse
  icon and both sit in columns 8–24, distinguished by icon), clearly different
  from the workspace header's collapse arrow: shape is the only reliable
  distinction.
  The column rule matches desktop (see `docs/internals/desktop/PRODUCT.md`
  §5.2): start 8 with +20 per level (toggle column 16 + gap 4); the toggle
  layout is 16 wide and the 44×44 touch target is completed with `hitSlop`
  (16 on the left falls inside the list padding, 4 on the right stops at the
  title column without covering the title).
  Workspace group headers use a 4px folder→name gap so the group name lines up
  with its first-level conversation titles.
  The list's three pages are the pages of one horizontal swipe, and they form a
  loop: recent → workspaces → conversations by dragging left, with both ends
  wrapping (right from recent lands on conversations, left from conversations
  lands on recent). A swipe still moves one page, so the loop never skips
  workspaces.
  A drag that is not clearly horizontal stays a list scroll, and the swipe is
  off while the toolbar is searching or selecting (the tab bar is hidden then,
  so the swipe would change mode unseen); the tabs themselves still switch on
  tap.
- Each page keeps its own scroll position for the app's lifetime, and coming
  back to a page **places** the reader where they left it rather than scrolling
  there: the page's first batch is sized to hold the saved offset (rows divided
  by the 44pt touch target, so the count is only ever too large), and the
  restore waits until the mounted content can actually hold that offset. A list
  that is shorter than the reader's place — rows deleted between two visits —
  stays where it is instead of travelling down to the new end. Rows moving
  *under* a page on screen are the native anchor's business: the first visible
  row keeps its place, and a list already at the top stays at the top, where a
  newly received conversation belongs.
- The input area stays two rows (text + toolbar); narrow screens tighten the
  toolbar without shrinking action-button touch targets.
- Skill regressions: typed and button-inserted `/`, Chinese search, mid-body
  replacement, close/back key, load-failure retry, late skill results when
  switching desktops, and narrow/large-font layouts after keyboard popup.
  Automation covers interactions and boundaries; native cursor and soft
  keyboard behavior on iOS/Android still needs real-device verification.
- The iOS `inactive → active` temporary overlay does not trigger a full
  restore; a real background return still checks the channel. Network path
  changes first probe the existing connection. When the authenticated heartbeat
  disappears, restore the encrypted channel — the relay service's PONG alone
  must not be read as the Desktop being healthy. When a candidate connection
  fails, the operational state is restored only after the old channel passes an
  encrypted two-way RPC verification.

Real-device re-tests: enter/return repeatedly after scrolling the list; expand
child sessions in the workspace and conversation lists, checking unchanged
spacing for independent sessions in the same and other groups, covering search
and multi-select states; open/cancel all three attachment sources; quickly
background; switch Wi-Fi/cellular; wait for automatic recovery after Desktop
restart. Specifically check "new session received but badge still yellow": the
badge and actions must recover together after the normal encrypted command
channel is restored; one-way event reception with unanswerable commands must
not be misreported as green. Automation cannot replace real-device picker and
lock-screen tests.

### Latest-content sync and streaming presentation

The paging-latency baseline, optimization results, and real-device phased logs
for entering streaming sessions are in
[sync performance measurements](streaming-sync-performance.md). The
"semantic snapshot + incremental" protocol for cold start/cache invalidation,
compatibility boundaries, and real-data A/B results are in
[snapshot recovery optimization](streaming-sync-snapshot-optimization.md).
History still loads only the latest three user exchanges, with earlier content
loaded on scroll-up; reopening with a full cache still backfills only the
increments.

- Reopening a session shows "Syncing latest content…" even with cached
  messages, until status, history, and event backfill complete; failure retry
  or waiting for reconnection keeps the corresponding hint. This state is
  separate from "model generating". While a run is generating, the plain
  "syncing" hint stays down: the transcript's own streaming row is the progress
  report, and a lane backfilling behind live output is routine traffic with
  nothing for the reader to act on — the retry and waiting-for-connection
  states still show, because streaming text cannot say them.
- The hint floats above the timeline, is not inserted as a list row, and does
  not change scroll position when appearing/disappearing.
- Streaming text reveals only new suffixes in batches, about a 192ms window per
  reveal, new Markdown blocks fading in over ~180ms; cached history shown the
  first time is not retyped, and already-shown blocks do not replay animations
  per token. Copy and file operations still use the raw data. When the system
  reduce-motion setting is on, no progressive reveal or fade-in.
- The original reading anchor is kept: viewing old messages does not force
  scrolling to the bottom. Complex tables, image loading, and foldable-size
  changes still need real-device checks — automated logic tests are not
  animation-smoothness tests.

## Environment

- Node.js 24 or later (consistent with the repo-root `.nvmrc` and CI).
- Android Studio, JDK 17, and Android SDK / Build Tools 36.
- An Android device with developer mode and USB debugging enabled, or an
  Android emulator.

The project version comes from the repo-root `scripts/version.mjs`, the same
version source of truth as the desktop. The pairing control-plane address is
decided by the `claim_url` in the desktop QR code, not by the APK's dev/release
variant. One APK can pair desktops at `https://future-os.cn` and
`https://test.future-os.cn`; renewal and revocation addresses are saved with
each desktop's credentials, so environments are not mixed when switching
desktops. Existing pairings are unaffected; the app update channel is still
decided by the version.

QR codes allow only these two trusted HTTPS domains and the exact pairing claim
path; any third-party domain, non-HTTPS address, non-default port, URL user
info, or extra query/fragment is rejected (PA003). The QR code only selects a
trusted service; arbitrary address access is not allowed.

NATS always connects over `wss://` (TLS): neither test nor production
environments issue plaintext `ws://` addresses, and the client refuses pairing
when receiving a non-`wss://` address. Android no longer allows cleartext
traffic.

## Manual Android run

```bash
cd mobile
npm install
npm run android:device
```

Or from the repo root:

```bash
make run-mobile-android
```

Expo generates a gitignored local `mobile/android/`, then compiles and installs
the debug APK.

After first launch:

1. Sign in on the FutureOS desktop, open the Remote page, and start pairing from "Add a device".
2. Grant the phone camera permission and scan the desktop QR code.
3. After pairing, pick a desktop session or create a new conversation.

The QR code is valid for 5 minutes and usable only once. After unpairing a
device you must scan again.

### Browsing session files

Enter an existing session and tap the folder button at the top to open
"Session files". The panel shows the session's directory on the desktop (not a
phone-local directory); tap a folder to enter, navigate with "Back up" or
"Session root". Manual refresh and a hidden-file toggle are supported, with
workspace sessions showing hidden files by default. The Android system back
key/edge gesture goes up one directory level at a time and closes the file
panel only at the root. The top back button always returns straight to the
chat; closing a file preview keeps the current directory.

This feature needs both phone and desktop updated and the desktop online; a new
session without a first message has no file entry. Images, Markdown, text, and
JSON preview in-app; other supported types use the system open/save/share flow
with the existing 10 MiB download cap and file-type whitelist. Unsupported file
types show a hint. Directory browsing is limited to the current session root
and its subdirectories; protected FutureOS credential files and symlinks
pointing outside the root are not listed. Tapping a file again re-verifies the
content identity to avoid showing a stale cache.

### Adding and switching multiple desktops

Tap the desktop badge at the top of the session list (or "Paired desktops" in
Settings), choose "Scan to add desktop", and scan another Desktop's QR code.
Existing pairings are not overwritten; afterwards tap a desktop in the list to
switch — no re-scanning needed. The last selected Desktop is restored on app
launch, and the phone carries one conversation runtime: opening a conversation
on another desktop switches which machine that is. The sessions themselves are
listed together — every paired desktop keeps its own live connection, so all of
their conversations are drawn in one merged list, and a row's own actions
(rename, pin, delete) are issued to the machine that owns it — which its action
sheet names on its first line, for every conversation and every workspace group
in the merged list, the machine the phone is reading included, so a sheet does
not change shape as the phone moves between machines.

The picker above the list says which machines the list is about: "All desktops"
shows every paired desktop's conversations merged, and a single desktop scopes
the list to that one. A machine that is not answering has no conversations to
draw, so the list shows *that* machine's own state — offline, connecting or
preparing — with a Reconnect button that reaches it over its own connection; it
never falls back to the machine the phone happens to be reading. Starting a
conversation while one machine is named creates it there, and a machine that
cannot take one does not offer the button.

Whether the phone has anything to read is the phone's own question rather than
the open machine's: while any paired desktop answers, the list stays on screen —
even when the machine whose conversation is open is the one that is down — and
the whole-page connecting/disconnected state appears only when none of them
answers. The status block at the top of the device sheet says the same: with some
machines answering and some not, it reports the set ("Some desktops are not
connected", the connected count, Reconnect all) rather than the open machine's
state, and only when every machine answers — or none does — does that one
machine's own copy stand. A set that is green end to end carries no action at
all: the transport retries on its own, so "Reconnect all" is there only when a
machine actually needs reaching. The rows under it are where "which machine" is read:
each carries its own dot and state, and a machine that answers while another
device holds it wears the same yellow as the trigger, with the takeover on that
row. With a single machine the block is already its answer and the row keeps
just its name.

Each desktop in the list has a pencil button to rename it; the name is saved
locally only and never synced to the Desktop or platform; clearing the name
shows the Desktop's id again. The list is centered on wide screens with left
and right margins kept.

A machine's page — the settings action on its row — reads and writes *that*
machine: its name and icon here, and its own settings, models, providers, skills
and tasks over its own connection. A paired desktop is connected whether or not
the phone is reading it, so a page has no connection step to perform first, and
nothing on it reaches another machine. A machine that is not answering says so
and disables the rows that need it; the phone's own settings screen lists no
machines at all.

Unpairing removes only the selected Desktop and does not affect other pairings.
The Desktop-side one-phone limit is unchanged: switching phones still requires
regenerating a QR pairing, and the old phone's binding is revoked per the
existing server rules. Legacy single-Desktop credentials migrate to the new
list automatically, without re-pairing.

Credentials are stored per Desktop in SecureStore, with a single index
committing the full credential set and current selection. Switching clears the
session directory and timeline; drafts are per-Desktop, and pending
send/resume confirmations are isolated per pairing. Legacy pending operations
migrate only to their original pairing and are never sent to a new Desktop;
legacy non-isolated ordinary drafts do not auto-migrate.

## Quality control

```bash
npm run typecheck
npm run lint
npm test
npm run check
```

The repo root provides matching entry points:

```bash
make lint-mobile
make test-mobile
make check-mobile
```

## iOS development

`app.config.ts` configures the bundle identifier (`cn.futureos.mobile`),
minimum system version (iOS 16.4), camera permission, and SecureStore/Keychain;
the React Native business layer does not depend on Android-only APIs — Android
and iOS share one pairing, session, and chat implementation.

Install Xcode and the matching iOS simulator runtime before the first iOS
development. `mobile/ios/` is generated by `expo prebuild`; it is a local build
artifact, gitignored, not committed.

### Environment

- macOS + Xcode (with iOS SDK and simulator runtime).
- A simulator or device on iOS 16.4 or later.

### Manual iOS run (simulator)

```bash
cd mobile
npm install
npm run ios
```

Or from the repo root:

```bash
make run-mobile-ios
```

Or use the one-shot launch script (creates/starts a simulator, installs deps,
prebuilds, and runs automatically):

```bash
scripts/dev/start-mobile-ios.sh          # dev mode (Metro + debug build)
scripts/dev/start-mobile-ios.sh release  # release mode (standalone, no Metro)
```

### Manual iOS run (device)

Connect the iPhone to the Mac via USB, select a development team in Xcode,
then:

```bash
cd mobile
npm run ios:device
```

A free Apple ID suffices for on-device debugging; App Store submission needs a
paid Apple Developer account.

### GitHub Action TestFlight distribution

The main distribution path is the reusable workflow
`.github/workflows/build-ios-testflight.yml`, coordinated by `build.yml` /
`release.yml`, which builds the signed `.ipa` and uploads it to TestFlight:

1. Configure in GitHub repo Settings → Secrets:
   - `IOS_DIST_CERT_P12_BASE64` / `IOS_DIST_CERT_P12_PWD` — iOS Distribution
     certificate.
   - `IOS_PROVISIONING_PROFILE_BASE64` — App Store provisioning profile for the
     main app. The Share Extension is not signed by this workflow: enabling it
     needs a separate profile and its own signing configuration — see
     [signing config](ios-platform-parity.md).
   - `APPLE_API_KEY` / `APPLE_API_KEY_ID` / `APPLE_API_ISSUER` — App Store
     Connect API Key.
2. Triggered through the build/release coordination workflow; the iOS
   sub-workflow is not triggered manually on its own.
3. The coordination workflow passes a numeric-only marketing version and an
   increasing build number.
4. After upload, manage testers in App Store Connect → TestFlight; external
   testing may need Beta review.
5. Testers install FutureOS via TestFlight invitation.

> Local test packages come from `scripts/version.mjs` and may carry a dev
> suffix; TestFlight versions must be numeric-only, with the build number
> strictly increasing within one marketing version.

### iOS platform notes

- Bundle identifier is uniformly `cn.futureos.mobile`, shared by Android and
  iOS.
- NATS always uses `wss://`, with no plaintext/cleartext exceptions configured;
  iOS relies on the system ATS default to allow TLS WebSocket, and Android
  keeps cleartext forbidden.
