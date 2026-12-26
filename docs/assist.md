# Desktop Assist

Desktop Assist is included in the standard build but turned off until you enable it.
It is not a drop-in replacement for OpenSky.
It does not run the JavaScript app or use command-line automation tools. Use a disposable
desktop without sensitive windows. A screen capture includes other visible applications,
not just the intended control. Do not dictate, paste or enter credentials here.

## Enable and run

Build inside the dev shell:

```sh
nix-shell --run 'cargo build --bin mage'
```

For local OCR add `--features assist-ocr`. Minimal builds need `assist,local-voice` for
wake detection and `assist-audio` for the bar's other audio commands. Features do not
install models. In the **user** `config.toml` (not the project), set:

```toml
[desktop]
enabled = true
backend = "assist"
```

Restart MAGE. For hands-free activation, turn on **Listen for “Hey MAGE”** in
Settings under **Assist**, or add `wake_word = true` under `[desktop]` above.
This is a separate microphone opt-in. Say **“Hey MAGE, help”** in one utterance, or
say **“Hey MAGE”**, wait for **listening…**, then speak within eight seconds.
The bar opens with an editable draft. Check it and press **Enter** to submit; speech
alone cannot run a command or approve an action. Close the bar to rearm the listener.
To change the phrase for both Assist and `/voice`, set `wake_word = "hey sky"` under
`[voice]` in the user configuration.

While armed, the default microphone stays open. MAGE downloads Moonshine Base on
first use, then recognizes speech locally, even if chat uses a remote provider.
Wake detection does not save audio or send it to a provider. Turn the switch off
to release the microphone. The listener yields to the Assist bar and `/voice`.
If a greeting produces an empty transcript, MAGE retries the same audio once
with different silence padding. It does not reopen the microphone for this
retry or reinterpret unrelated words.

Press **Ctrl-Shift-X, J** to open a separate Assist window for the current tab.
Outside text fields, **Ctrl-X, J** also works. In the prompt, **Ctrl-X** cuts text.
Press it again to close the bar. On X11 it asks the window manager to stay above other
windows on all workspaces. Move it away from the target before starting: overlap
blocks capture and the bar area is masked. Try `help`, `displays`, `display 0` and
`observe`. **Escape** stops the task and closes the bar. With the Assist bar focused:

* **Ctrl-Shift-H** shows Setup and compiled features. This does not grant permissions.
* **Ctrl-Shift-L** suggests local commands. **Ctrl-Shift-J** previews the current text
  without clearing it, contacting a planner or executing it.
* **Ctrl-Shift-P** pauses the profile, including during review. **Ctrl-Shift-R** resumes
  after the previous task exits. Neither action approves anything. The bar also
  watches for external pause changes. While Assist is enabled, the MAGE window
  displays a recording banner even with the bar closed. It checks for a locked
  writer and a recognized partial clip. It is not an always-on-top system indicator.

On this backend the ordinary model-facing desktop tool accepts only `{"action":"status"}`
for pause and recording state. It cannot capture pixels or inject input.

**Settings → Assist** separates the interface and command languages. Restart after
changing them. Under `[desktop]`, `ui_language` selects one of 67 phrasebook locales
for the bar, editor, setup, approval controls, review headings and common errors.
Automatic uses the system locale with English fallback. Regional and script choices
include `pt-BR`, `sr-Latn`, `zh-CN` and `zh-TW`. Action descriptions, voice and
portal reviews, restart warnings and common progress messages are localized.
Literal commands, target evidence, provider replies and some device and protocol
diagnostics remain in their original language.
`language` filters local shortcut recognition; automatic checks the entire phrasebook.
`MAGE_ASSIST_UI_LANGUAGE` and `MAGE_ASSIST_LANGUAGE` override the user file.
Neither setting opts into Assist or changes permissions.
Switching the backend back to a legacy driver is a separate choice; those drivers use
external utilities. The legacy path now binds geometry to one owner and invalidates it
after use.

`mage assist stop` requests cancellation using the same data directory, including
during terminal or bar review. The owner checks a unique marker per request.
Cancellation is cooperative: it cannot interrupt a blocked OS call. Linux, Windows
and macOS compare continuous and awake clocks to detect suspend. Native Windows
and macOS sleep/wake tests are still pending. Start over after a detected suspend;
approvals do not resume. The marker contains no command, approval or screenshot.

On Linux, graphical sessions with `XDG_SESSION_ID` and an X11 or Wayland session type
require an active, unlocked logind session by default. `MAGE_ASSIST_REQUIRE_LOGIND=1`
requires it explicitly. Assist samples `Active` and `LockedHint` about every
150 ms while working. An unavailable service, inactive session, lock hint or
stale sample cancels the task. This relies on the desktop publishing lock hints;
it cannot detect every brief switch or replace a compositor-level input guard.

Use `mage assist pause` to cancel active work and block new tasks across the profile,
even after restarting MAGE. `mage assist resume` refuses while another task still owns
the desktop. Once that task exits, resume allows fresh requests. It does not replay
input or restore approvals, numbered targets, display selections or planner history.
Pause is cooperative: it cannot undo input already sent.

On native Linux X11, keep `mage assist --global-stop` running in another terminal
for **Ctrl+Alt+Escape**. Wait for the ready message. It grabs only this shortcut,
not ordinary typing. Quit the listener to release it. Conflicts, a changed keyboard
map or a disconnected display can disable the shortcut; keep `mage assist stop`
available. It requests cancellation for this profile, not approval or resume.
This is not a Wayland shortcut or a physical emergency interlock.
Run `mage assist --global-pause` separately to register **Ctrl-Alt-Pause** with
the same restrictions. This pauses the profile and never toggles it back on.

Set `MAGE_ASSIST_TRAY=1` before starting the Linux GUI to request a session-bus
StatusNotifierItem when Assist is enabled. Primary activation requests Stop;
secondary activation requests Pause. The host controls which gestures map to
them. The icon reports recording and pause state without request text. A missing
watcher, unsupported shell or disconnected bus can leave it unavailable. MAGE
retries registration after watcher changes or bus failures. Keep a separate
Stop path available.

On Linux, start the GUI with `MAGE_ASSIST_SHOW=1` to accept `mage assist --show`
from a second terminal on the same profile. The fixed request asks the first
listening window to focus the bar; it carries no prompt or approval. Both ends
check the peer UID. Forwarding refuses a busy profile, pending review, settings
page or open picker. The window manager decides whether to grant focus.
On Linux, `--show` reports `disabled` (exit 2) when Assist is off and `busy`
(exit 1) when it is on but no idle window is listening.

The five standard folders use `org.freedesktop.FileManager1.ShowFolders` on Linux.
Only an existing, private user-owned location below home is eligible. No arbitrary
path or URI is accepted. Review the resolved destination. MAGE pins the folder
and checks it again after review, but cannot prevent changes after D-Bus dispatch.
Success reports a request, not proof that a particular window appeared.

`apps` lists eligible destinations without starting them. Experimental Windows
activation uses registered package IDs for Calculator, Camera, Media Player,
Notepad, Sticky Notes, Spotify, Teams and WhatsApp. It excludes executable aliases
and redirected or reparse-point folders. On macOS, only fixed Apple bundles under
`/System` are eligible, with Finder for standard folders. No adapter runs an
arbitrary command or looks up a replacement application after review.

`mage assist --json --diagnostics` reports build features, OS, architecture,
version, enabled/paused state and (on Unix) recording status, even while disabled.
It does not check devices,
permissions or credentials. See [Linux packaging](assist-packaging.md).

On native X11, start with `target controls`. Keep the GUI focused as you submit the
command, then switch to the target in three seconds. The GUI checks its own focused
window with XRes before the countdown. If it overlaps the selected display, the
capture path requires a directly stacked, unshaped, uncomposited target covering
the entire overlap. On a composited or reparenting desktop, move MAGE to another
display before capture. This check covers the requesting bar, not unrelated windows.
For `target type hello`, return to the bar to review, approve with **Ctrl-Shift-Y** and
switch back within three seconds. Check the window, PID, screenshot and literal action.
Leave the pointer still. If focus, pixels or input state differ, request a new observation.
Native X11 supports the navigation and selection chords in the
[offline catalogue](../src/assist/fixtures/opensky-shortcuts.txt). Release held keys
and turn off keyboard locks. Typing uses directly mapped characters in the active
XKB group, including supported Shift and Level3 combinations. It does not compose
dead keys, use an IME, remap keys or overwrite the clipboard. Use the primary group
for shortcuts. Check the active layout and the literal text
before approval. Review the redacted sequence first for multi-step runs, then each
effect separately. Handoff and recheck consume the same 30-second approval window.
Animated screens and blinking carets can cause a safe refusal. `point NAME` is read-only. AT-SPI needs
to be available on the session bus, and the active window must report a verifiable PID.

`point to the Save button`, `point at Save` and `highlight Save` mark a label
without moving the pointer. Auto and Chinese modes also recognize `请指出保存按钮`
and `請指出儲存按鈕`. A suffix (`button`, `按钮` or `按鈕`) matches a bare name
only on a button. If a literal label and a role-qualified match both exist,
Assist refuses to choose. If a valid map has no matching label, configured
local OCR can mark unique text on the same frame. A rejected map, ambiguous
label or protected overlap cannot be overridden by OCR. `read TEXT` requests
OCR directly. Neither OCR route supplies click targets.

Assist excludes secure controls and checks common sensitive labels on ordinary
entries, including PIN, OTP, verification code, 密码 and 驗證碼. These checks
also apply to numbered choices and the accessibility check before sharing a
screenshot. They do not detect all secrets.

Use `target show numbers`, then `target click 1` or `target click number one`
within 20 seconds. In a `--control --lines` session, omit `target`. In Auto or
Chinese mode you can use `显示编号`, `点击编号二` and `隐藏编号`, or
`顯示編號`, `點擊編號二` and `隱藏編號`. There are at most 48 choices.
Controls without room for a distinct badge are omitted. Use `hide numbers` to
clear the list. The next request consumes it, even a preview or a bad choice.
A click requires a fresh, unchanged control map and the usual approval.
On Linux X11 with SHAPE 1.1 and a 24-bit display, `show numbers` also draws
click-through badges on the desktop. They disappear on the next command,
Stop, a focus or window geometry change, or expiry. The preview remains
available if the server cannot display the overlay.

On X11 and the experimental Windows and macOS backends, `drag 400 400 500 400`
moves with the primary button held.
Coordinates use the 0–1000 display grid. A coordinate pair must stay on the same
enabled control. `drag SOURCE to DESTINATION` instead resolves two distinct
accessible controls. Assist rejects spans outside 4–2048 pixels and bounding boxes
that overlap other actionable or protected controls. It checks the focused client,
pointer, keys, buttons and input activity along the path. A failure after button
down requests release; it cannot undo a partial drag. Do not use this for moving
files between applications.

`paste TEXT` is a direct local command for a focused, non-protected text entry.
Windows and macOS type directly without reading the clipboard. On native X11
with an occupied clipboard, Assist preflights the
string for direct typing and refuses unmappable text rather than reading or
replacing the selection. With an empty clipboard, it uses Ctrl+V, the primary
layout and a temporary owner. One UTF-8 transfer is allowed to the focused X client's
process, checked with XRes. Assist drops its own selection when the request ends.
Clipboard managers and applications that use other processes may prevent delivery.
Do not paste secrets. X11 does not provide confidentiality or prove who initiated
a request. A transfer is not proof of insertion. Check the result before trying
anything else. Saved workflows and planner tools cannot request this command.

Windows and macOS are experimental, not release-tested. Windows uses UI Automation,
GDI capture and SendInput. Elevation boundaries, protected fields and uncertain DPI
or focus can prevent use. On macOS 14+ the ScreenCaptureKit, Accessibility and Quartz
paths need Screen Recording, Accessibility, Input Monitoring and permission to post
events. Grant permissions only to a trusted build. Start with `displays` and `observe`
in a disposable session. Permission failures do not trigger an external control tool.
In Setup or Commands, click a permission name to open its system settings pane
on macOS, or the microphone pane on Windows. This never grants access. Finish or
clear a pending draft before using these buttons.

On Wayland, `observe`, `read TEXT`, `point NAME` and `classify` use the interactive
screenshot portal. Portal pointing uses OCR directly, not an accessibility map.
`portal stream` requests a monitor-only ScreenCast session. After review, Assist
shows live local previews at most four times per second. Identical frames
skip preview updates. After three repeats the sampling interval doubles,
and after six it reaches one second. The next sampled change restores the
normal rate. Brief changes between samples can be missed. Recording uses
a separate fixed cadence. Set
`MAGE_ASSIST_STREAM_SECONDS` to 1–60 (default 10). The review shows the duration. Assist
checks the granted PipeWire node, serial, negotiated format and actual
source link. The portal can hide links, so MAGE reads graph metadata over
a second connection to the same PipeWire socket. It checks the server process
and source serial and refuses capture if it cannot verify the link. Only the
portal connection carries video.

During a stream, Assist keeps the last sampled frame and up to eight distinct
128×72 or smaller thumbnails in memory for comparison. It drops this history
when the stream ends. No video is saved or sent to a provider.

With `assist-ocr` and a configured local RTen classifier, set
`MAGE_ASSIST_STREAM_VISION=1` to include classification in the review. After
the first frame, a new thumbnail and changes in at least four 32×32 tiles
trigger classification of their bounding rectangle before any preview
transform. This can include unchanged pixels between edits. Assist starts
at most one job every two seconds, skips work while busy, and reports
results on subsequent samples. This is image classification, not OCR.

It accepts RGB, BGR, RGBx, BGRx, xRGB, xBGR, RGBA, BGRA, ARGB,
ABGR and GRAY8. YUY2, UYVY, I420, YV12, NV12 and NV21 need even widths and
accept full or limited range with BT.601, BT.709 or BT.2020 matrices.
Missing YUV fields default to limited range and BT.601. Explicit PQ and HLG
with BT.2020 primaries are tone-mapped to an SDR sRGB preview. This is not
an HDR display output. Packed 10-bit RGB is supported on the linear path.
The four 4:2:0 formats also require even
height. In one contiguous CPU buffer with even positive luma stride, padded
Y rows precede half-height chroma: separate U/V (I420) or V/U (YV12) rows at
half stride, or interleaved UV (NV12) or VU (NV21) rows at full stride.
That chunk must match the layout exactly. Alternatively, each plane can have
its own block, offset and positive stride. Shared memory is preferred.
DMA-BUF capture checks the exact layout and waits for producer readiness.
Only linear buffers can be mapped for CPU reads. Builds with PipeWire 1.6,
libdrm, GBM, EGL and GLES2 also support paired acquire/release timelines and
GPU import of supported RGB and YUV modifiers. Assist checks the preferred
modifier first, then the producer's remaining options. It tries render nodes
for the exact layout without mapping the GPU source. It restores the eight
standard PipeWire rotations and reflections before preview and rejects
orientation changes during capture or between review frames. Unknown
modifiers, incomplete timelines and timed-out waits stop capture.
The CLI reports dimensions. Nothing is saved or uploaded. Stop,
revocation, source replacement, ambiguous links or unsupported buffers end
delivery. Frames already seen cannot be recalled. This is not a recording grant.

To save a local clip, request `portal record 3` (GIF) or `portal record webm 3`
(`assist-webm`). Choose 1–15 seconds. This requires interactive control, a
separate recording review and a fresh selection. Insert `window` after `record` for
one window instead, for example `portal record window webm 3`. The preview transform
does not apply. The clip stays in memory until sharing closes successfully.
Wayland WebM samples up to four frames per second at up to 1920×1080
(1080×1920 in portrait). It buffers up to 178 MiB of pixel data and encodes
the frames after sharing ends.
When “Capture ended” appears, no more screen changes are recorded. Saving
may take longer than recording. During longer saves, WebM reports how many
frames it has encoded.
Stop, refusal, revocation during capture or an encoding failure discards it.
Successful recordings go in the local `recordings` directory.

With both `assist-webm` and `assist-audio`, `portal record webm mic 3` also
records the reviewed microphone (1–10 seconds, mono Opus). Alternatively, use
`portal record webm system SERIAL 3`, replacing `SERIAL` with the `object.serial`
of a PipeWire `Audio/Sink` from `pw-dump`, **not** its node ID. This records all
applications playing to that output, even with `portal record window webm system SERIAL 3`.
Audio starts only after the first accepted frame and needs its own approval.
For system audio, confirm the output name, serial and node on the live PipeWire
connection before capture begins. The clip clock starts with the first audio
batch, not while negotiating the streams.
An unavailable or ambiguous monitor fails rather than substituting another source.
Other recording commands remain silent.

For an additional **preview-only** transform, set
`MAGE_ASSIST_PREVIEW_AFFINE='a,b,c,d,tx,ty'` with numeric values. After
orientation correction, pixels map to `(a*x+c*y+tx, b*x+d*y+ty)`. The canvas
keeps its size, clips overflow and fills uncovered pixels with black. For
example, `1,0,0.25,1,0,0` shears horizontally. Singular or out-of-bounds
transforms are refused. This setting does not affect `portal bind`.

On Sway, `portal bind X Y` checks a point in logical coordinates relative to
the selected monitor. It requests temporary pointer and monitor permission
but **sends no input**. Focus the intended client within two seconds after
selection and again after review. Stay idle. Assist requires one matching
active output, a native client interior, unchanged identity and geometry,
the same source serial and identical pixels. Even a blinking cursor can
cause refusal. This check never unlocks a later action.

The experimental [Sway 1.12 portal](../contrib/assist-sway/README.md) is a
separate opt-in path. With both executable paths configured, use
`mage assist --control 'sway click'`, `sway scroll 2`, `sway key 30`,
`sway text hello 123` or `sway drag 40 -20`. These are direct terminal
commands, not agent tools. Scroll accepts 1–10 steps in either direction
(positive down). Plain evdev keys and text allow lowercase ASCII letters,
digits and space, up to 32 characters. A drag is relative to the pointer,
limited to 256 logical pixels per axis on the same surface, then returns
unpressed. No second action is authorized.

Approve the terminal challenge, focus the target and position the pointer
within three seconds. Press F11 on the physical keyboard to reveal the
compositor review. Inspect the target, both PIDs and action before pressing
F12. Movement or expiry cancels the review. This path reviews the live
display, not a saved screenshot. It needs a separate patched Sway session
and has not been verified on physical hardware. Never retry an uncertain
delivery without first checking the target.

Linux Assist builds need the PipeWire development headers (`libpipewire-0.3-dev`
on Ubuntu) and libclang; the Nix shell supplies both.
`portal probe` requests a temporary monitor and pointer grant after review, checks
the reported node and geometry, opens and drops the session's PipeWire descriptor,
then closes the session. It does not read frames, confirm node membership or send
input. On Sway, `mage assist --control 'portal guard'` checks one second
of focus and seat activity without opening a portal or sending input. Both sockets
must belong to the same compositor process. One seat, ext-idle-notify v2 and one
visible focused native window are required. Any resumed activity, even synthetic
motion, invalidates the sample. This does not identify the device or person.
Switching away and back also invalidates the sample.

**Wayland input stays blocked**, including after a clean sample. RemoteDesktop
cannot condition delivery on that window still owning focus and no intervening
activity. No sample is cached for later use. Sway, niri and Hyprland socket
indicators also block X11. Even without session variables the X11 client checks
the server's `XWAYLAND` extension before capture or control. This is a rejection
check, not proof of native X11 on servers that hide their identity.

```sh
target/debug/mage assist --help
target/debug/mage assist --json displays
target/debug/mage assist --dry-run 'type hello  '
target/debug/mage assist --lines
target/debug/mage assist --control --lines
```

Requests are limited to 64 KiB, including the line terminator on stdin. An oversized
line ends the client rather than interpreting a trailing fragment as a new request.
Oversized requests report `invalid_options` (exit 2) on stdin and in arguments.
With no request argument, stdin is a stream of requests, one per nonblank line.
Use `-` for a single multiline request. With `--control`, stdin is always a single
request unless you explicitly pass `--lines`. The last failing line sets the
exit status even if a later request succeeds. Missing planner settings return 2
if the request reaches the planner. Earlier capture and control failures retain
their own status. Both `--provider=lab`
and `--provider lab` work, as do both forms of `--model`.
The JSON error codes `busy` and `paused` distinguish profile conflicts from other
request failures. Both exit with status 1. Do not retry an uncertain input effect.
JSON `status` and `done` records include the OpenSky `text` field alongside
`message`. Decode the JSON before comparing text. Control characters are escaped
on the wire and in terminal output.
On native X11 `--slow` uses checked intermediate pointer positions and a cancellable
quarter-second pause after input. It does not relax takeover or focus checks.

Use `inspect workflow NAME` for numbered, redacted steps and parameter roles.
To edit, use the bar or `--control`. Indices start at one. Insert goes before the
specified step; use one past the last step to append. For example:

```text
save workflow form ["press tab","wait"]
edit workflow form {"op":"replace","index":2,"step":"type {{body}}"}
edit workflow form {"op":"insert","index":2,"step":"wait"}
edit workflow form {"op":"remove","index":2}
inspect workflow form
```

`--dry-run` parses a local action or binds a saved `run workflow` request and
prints redacted steps, not typed values. It cannot be combined with `--control`.
Inside a session, `dry run ACTION` gives the same local preview without executing
the action, contacting a planner or spending the current approval on a new task.

On Linux, start `mage assist --lines --control`, complete an `ask` request and
enter `serve text lab` in that same terminal. Approve serving in the owner terminal.
Another process under the same user can run `mage assist --follow lab "Why?"`.
The owner sees the exact prompt and must approve **each** exchange. The client
receives the answer, which can reveal earlier private context. Labels are 1–32
ASCII letters, digits, `-` or `_`; prompts are 1–512 printable ASCII bytes.
The server consumes the current task, takes no more screenshots, offers no tools
and keeps the existing deadline and budgets. It holds the profile lease until
Stop, a failed exchange, timeout or exhaustion. No transcript or key is written
to the socket file. Restart with a fresh `ask` after the owner exits.
It neither checks a live target nor approves an action. `mage assist --complete PREFIX`
lists built-in suggestions without opening the desktop. With `--json`, errors include
`code` and `exit_code`. A local `mark` before `done` gives a display index and `x`, `y`
in `display_1000` coordinates relative to that display's top left. `screens` contains
the original `displays` descriptions and a parallel `bounds` array. `bounds[N]`
gives the signed desktop origin (`x`, `y`) and capture `width` and `height` for
`display N`. These are native desktop coordinates, not normalized mark coordinates.
Select the display again if its origin or size changes. An index is not a persistent
monitor ID. Wayland portal sources do not provide this inventory. Answer text never
creates a mark.

For Bash completion, put the Assist build of `mage` on `PATH` and run
`source completions/mage.bash` from the repository root. Try `mage assist --dr<Tab>`
or `mage assist list w<Tab>`. Completion calls only `mage assist --complete`.

The CLI is a client in the same graphical session, not an unattended daemon.
It defaults to observation. Control requires a terminal and a fresh approval challenge
for effects. `--json` returns requested results on stdout; treat names, answers, paths
and transcripts as sensitive. Do not redirect them to shared logs. CLI review itself
can alter captured pixels; use a separate display or a covered terminal with `target`.
Ctrl-C cancels with exit code 130. On Unix, SIGTERM cancels with exit code 143.
A process lease serializes requests within one data profile.
Unix uses a file lock. Windows opens the lease file without sharing; native
Windows contention and crash recovery still need verification.

### Workflows

Open **Workflows** in the Assist bar. Choose **New workflow** or a saved name.
Enter a local step in the command field. **Add step** appends it, **+** inserts
it before a row, and **Replace** uses it instead of that row. The arrows reorder
steps. Summaries hide arguments. Use placeholders such as `type {{body}}` rather
than literal text. **Save** persists the draft and can rename it. Existing names
cannot be overwritten by another draft. **Delete** requires a second click.
Back, Escape and switching drafts discard unsaved changes.

**Run →** stages the saved command in the bar, without executing it. Fill in any
empty input values, add `target ` for a handoff if needed, then preview or run
through the usual review. The editor never grants permission to execute a step.

Workflows can also be managed from the bar or a control client:

```text
save workflow Greeting ["type {{name}}"]
list workflows
dry-run workflow Greeting with hello
target run workflow Greeting with hello
delete workflow Greeting
```

Steps are bounded, and substitutions are literal. Keep secrets out of workflow files.
`dry run workflow`, `dry-run workflow` and `preview workflow` show the same
redacted steps without requiring `--control` or running them. Saved labels
must be single-line literals without placeholder braces.
Review is per action. A refusal stops the remaining steps; it does not undo earlier actions.
`wait for NAME` retries only a missing visible name. An ambiguous, disabled,
protected or covered match stops the workflow instead of waiting for a different
control to become eligible. Multi-step named clicks and drags also retry missing
targets in the same context for up to five seconds. `expect NAME` is immediate.
`drag SOURCE to DESTINATION` requires two distinct accessible controls and an
unobstructed path. A coordinate drag remains confined to one control. `point NAME`
can mark a unique OCR match when there is no accessible match; that mark cannot
authorize input. Use `click button Save` or `click Save button` to require a
button role. A workflow splits drag endpoints before substituting parameters.
`list workflow NAME` shows required input roles, not values. For multiple fields
use `with {"body":"Hello","box":"Draft"}`. A single field takes a literal value.
Existing v1 files are read in memory and upgraded to v2 on the next successful mutation.

On native X11 a saved workflow can include `switch window ReviewDestination`.
This MAGE extension takes a literal, exact window title, not a pattern or
placeholder. Only one visible top-level client may match. Review the title,
window ID and process ID before changing focus. MAGE checks both windows again,
clears old control numbers and observes the destination before the next review.
A focus change outside this step still stops replay. Without an EWMH client
list, Assist can search anonymous frames for a normal ICCCM client, up to
eight levels and 1,024 windows. Only a missing modern title permits a printable
ASCII `WM_NAME`. A verified PID is still required. Ambiguous titles, opaque
frames and targets on another display can prevent a switch. OpenSky
does not accept this step in its own workflow files.

`record 3 seconds` requests a short GIF in `assist/recordings` under MAGE's data directory.
With `--features assist-webm`, `record webm 3 seconds` requests silent AV1 video
instead. It fits the display to 640 pixels on the long edge, requires at least
64 pixels on both edges and targets four frames per second. Slow encoding can
drop frames. No external encoder is launched. Use the ID as listed, including
the `.webm` suffix for video.
On Unix, `list recordings` returns IDs and sizes. `delete recording ID` requires
confirmation and rechecks the selected file after review. There is no automatic expiry.
Record only with permission. X11 clipboard image ownership is temporary and requires the
running GUI; a CLI crop does not overwrite the system clipboard.

## Offline language matching

Assist recognizes the 404 scroll, calculator and browser phrases in OpenSky's
67 language and region entries. For example, `dry run Baja la página` and
`dry run 向下捲動` both preview scrolling down. Set `MAGE_ASSIST_LANGUAGE=es`
to limit the phrasebook to Spanish and English, or leave it unset for automatic
matching. This controls exact command recognition, not transcription, the rest
of the interface or action permissions. Existing English syntax remains available.
An unavailable app is not launched via shell or arbitrary URL as a fallback.
Linux activation uses fixed D-Bus destinations, not the system's default browser.
For example `browser` names GNOME Web (`org.gnome.Epiphany`). Review the actual
destination before approving. Some distributions require an already-running app.

After a scroll, “scroll a little more” uses the last direction on that same
target for less than 15 seconds. With automatic or Chinese command recognition,
“再滚动一点”, “再滾動一點” and “再捲動一點” have the same meaning. Without a
recent matching scroll, MAGE refuses rather than guessing a direction.

## Optional services

* `auto GOAL` requests one click, key, text or scroll at a time. It reviews each upload and
  each input separately, rechecks controls, then observes again. The planner must name a
  new actionable control in `expect_new`, an existing control in `expect_focus`,
  or an existing control changing state in `expect_enabled` or `expect_disabled`.
  Review shows the expected change. A new control must be absent before input and
  resolve uniquely afterward. A focus target must start unfocused, keep its identity,
  location and other properties, and become the only focused control. Value changes
  alone do not qualify. The loop also stops on unchanged
  pixels, unexpected activity, refusal, unsupported batches or exhausted budgets. Three
  captures allow at most two inputs and a final observation within 90 seconds. A planner
  answer is not proof of success. A blinking cursor alone can change pixels.
* `ask PROMPT` sends the prompt and a screenshot only after local review. `follow PROMPT`
  continues that task with a fresh observation. `follow text PROMPT` instead reviews
  sending task text without a new capture or tools. It accepts only an answer;
  planner answers are unverified. The task retains up to eight history entries
  beyond system instructions. Prior prompt and answer text is clipped to 2,048
  bytes per entry after best-effort secret filtering. Proposal summaries omit
  arguments. This does not redact new prompts or screenshots before sending.
  Set `MAGE_ASSIST_MAX_TOTAL_TOKENS` (1–65536) for a preflight estimate and
  completion cap. `MAGE_ASSIST_MAX_UPLOAD_BYTES` limits cumulative PNG data URL
  bytes per task, including base64 overhead; zero blocks visual uploads. Neither
  option grants permission or guarantees a billing limit.
  A task keeps a random ID and successful step
  counts, not a claim that the goal was reached. The cumulative 65,536-token
  check uses reported `total_tokens` after a response. Missing totals prevent
  continuation. This is not a billing cap. Other commands, Stop, errors or owner changes
  clear its context. Set `MAGE_ASSIST_ENDPOINT` to the full request URL and
  `MAGE_ASSIST_MODEL` to a vision model. Select the API with `MAGE_ASSIST_PROTOCOL`:
  `chat` (default, Chat Completions), `responses` (a URL ending in `/responses`,
  `store: false`) or `gemini` (ending in `/models/MODEL:generateContent`, with
  the exact configured model). There is no automatic protocol fallback.
  Use HTTPS for remote endpoints; non-cloud builds
  accept only loopback. `MAGE_ASSIST_MAX_TOKENS` bounds generated tokens. The optional
  `assist/key` in the data directory must be a private regular file, mode `0600` on Unix:
  first line the full endpoint, second line its key. Gemini uses `x-goog-api-key`,
  the others use bearer authorization. No ChatGPT sign-in is reused.
  `--model ID` overrides the model for one invocation, including all line requests.
  `--provider lab` selects `MAGE_ASSIST_LAB_ENDPOINT`, `MAGE_ASSIST_LAB_MODEL`,
  optional `MAGE_ASSIST_LAB_PROTOCOL` and `assist/key-lab` instead of the defaults.
  Profile IDs are 1–32 lowercase ASCII letters or digits. These are names you
  configure, not built-in cloud accounts. A named profile never borrows the
  default key. Keep API keys out of command lines and URLs.
* `listen 4` asks to send up to four seconds from the default microphone to the explicitly
  configured loopback Whisper service (`MAGE_ASSIST_WHISPER_PORT`, `/inference`). A draft
  never executes. `say TEXT` sends reviewed text to `MAGE_ASSIST_TTS_PORT` on loopback
  (`/v1/audio/speech`) and plays PCM on the reviewed output. Both require `assist-audio`.
  MAGE does not start either service. They are not embedded Rust speech models.
* `live 4` uses `assist-audio` and streams a reviewed four-second microphone turn to
  `ws://127.0.0.1:<MAGE_ASSIST_LIVE_PORT>/v1/realtime?model=gpt-realtime`. It requests
  one spoken response with tools disabled, validates the response, and plays it after
  capture stops. It never executes a transcript. This is not continuous duplex mode.
* `duplex 30` uses the same reviewed socket for 1–30 seconds and up to eight replies.
  The mic stays on during streaming playback. Loud speech interrupts playback. Use
  headphones: this is not acoustic echo cancellation. Stop cancels the session. No tools
  or voice approvals are accepted. A loopback server can forward microphone data.
  The microphone and live output watch for callback stalls and changes to the
  default device ID. A stable alias such as ALSA `default` can hide a physical reroute.
  On a transient busy or invalidated stream, Assist can rebuild once on the
  original device and configuration. Playback continues with unconsumed frames;
  samples already submitted to the driver may be lost. If `listen` or
  `transcribe` loses a stream after samples arrive, stop speaking. Approve
  one fresh recording and wait for “Recording again” before repeating the
  entire phrase. Assist discards the interrupted clip. Declining, changing
  routes or losing the stream again ends the turn. Assist never joins fragments.
  If `live` or `duplex` loses a microphone stream mid-turn, or duplex playback
  is interrupted, Assist closes the old session before offering one new session.
  **Earlier audio may already have reached the server or played aloud.** Stop
  speaking before accepting. Wait for the microphone prompt and repeat the
  entire request. The new session has its own time limit, the same destination
  and the same input and output device IDs. Stop, a changed route, a protocol
  error or a second interruption ends the request. `narrate` is playback only.
* `transcribe 3` records for three seconds after review (choose 1–10 seconds).
  The default desktop build uses the same local Moonshine Base model as wake
  detection. The first use downloads the model if needed. Audio stays on the device.
  To use Wav2Vec2 instead, build with `assist-audio,assist-ocr`. Set
  `MAGE_ASSIST_WAV2VEC_MODEL` to an absolute RTen model path,
  `MAGE_ASSIST_WAV2VEC_BYTES` to its exact size (up to 512 MiB) and `MAGE_ASSIST_WAV2VEC_SHA256`
  to its trusted hex digest. Use the English `facebook/wav2vec2-base-960h` vocabulary,
  float `[1,samples]` input at 16 kHz and float `[1,frames,32]` logits. Output is a draft.
* `narrate TEXT` uses `assist-audio,local-voice` and the existing local Kokoro assets.
  Review the exact text before playback. No download: install the pinned voice files
  first. Limits are 512 bytes and 30 seconds. Stop cannot interrupt a running model kernel.
* `classify` uses `assist-ocr` for an embedded classifier. Set `model` (absolute path),
  `model_bytes` (up to 128 MiB), `model_sha256` and `labels` (ordered strings) in global
  `[desktop.vision]`. Supply a trusted, licensed RTen model accepting ImageNet-normalized
  float RGB `[1,3,224,224]` and returning `[1,N]` logits. The label is display-only.
  This is classification, not a general-purpose vision-language model.
* `read TEXT` uses `assist-ocr` and local RTen models. Under `[desktop.ocr]` set absolute
  `detection_model` and `recognition_model` paths and their respective `detection_sha256`
  and `recognition_sha256` hex digests verified against a trusted manifest. No download is
  attempted. `read` matches a whole line or an individual word. Repeated words,
  even on the same line, are ambiguous. A match is a read-only mark, never a
  click authorization.

### Local models, sound and storage

`audio-devices` lists input and output IDs. Set `input_device` and `output_device`
under global `[desktop.audio]` to pin devices instead of reviewing the current
defaults. `volume_percent` accepts 0–100. Non-live `speed_percent` accepts 75–150;
resampling changes pitch. A missing selected device is not permission to switch.

`caption [QUESTION]` is a read-only `assist-ocr` command for a trusted, user-supplied
RTen graph. Set `model`, `model_bytes` (at most 512 MiB), `model_sha256` and
`license` in global `[desktop.caption]`. In order, inputs are the same normalized
image as `classify`, UTF-8 question bytes as int32 `[1,N]` and the generated prefix
as int32 `[1,M]`. The graph returns float `[1,257]` next-token logits; token 256
starts and ends the answer. The decoder uses greedy selection, an eight-second
deadline and a 512-byte limit. No weights ship with MAGE. Output is untrusted text
and is never executed or used as a target.

`local plan GOAL` uses a separate graph pinned under `[desktop.planner]` with
the same tensor and byte conventions. Its output must be one JSON object with
`actions` and exactly one `expect_new`, `expect_focus`, `expect_enabled` or
`expect_disabled` field. It cannot supply a command line, endpoint or new tool.
Review the masked screen before inference and the exact proposed input before
delivery. Only one supported action is allowed. The same target, activity and
postcondition checks as `auto` apply. It neither retries nor calls a provider.
`local auto GOAL` repeats this process for up to four verified inputs. Each
turn needs a new screen review and a separate input review. Previously sent
inputs stay in the repeat guard. The graph can request an early stop with
exactly `{"stop":true}`. Stopping does not establish that the goal was met.
`plan failures` lists up to eight failed planning stages in the current session.
Only fixed category names are retained in memory, not targets, commands, model
responses or error messages. The history is not shared with a model.

Use `models check vision`, `models install caption` or `models remove ocr`.
Choose `vision`, `caption`, `planner`, `ocr` or `wav2vec` (also needs `assist-audio`).
Installation copies existing, pinned files into the private Linux model cache
after review. It does not download weights. Supply the model's license declaration
in its global section or `MAGE_ASSIST_WAV2VEC_LICENSE`. Checking bytes and pins
does not establish that a graph runs or that the license covers your use.

`diagnostics` reports a limited set of non-content fields. `retention` explains
local storage. `prune recordings 30` reviews removal of completed GIF and WebM
recordings older than 30 days; it does not remove workflows or partial files.
For the CLI, `--no-attachments` blocks screenshot uploads and `--log` writes
redacted events to standard error.
`--max-steps N` with `--control` lowers the sequence or automatic input limit
(1–16). An overlong sequence is rejected before its first step; automatic
planning stops at the limit. `--timeout SECONDS` cancels an individual live
request after 1–600 seconds, including review time. Each line gets a fresh
deadline. Cleanup may take longer. Check the desktop before retrying.

### Provider discovery, credentials and budgets

`provider models` reviews a GET to the selected provider's model catalog. It
sends the configured credential but no prompt, history or screenshot. It shows a
bounded first page, not a guarantee of vision support. Use the same profile prefix
as for `ENDPOINT` and `MODEL` for each of the following settings:

* `KEY_STORE=system` selects the native credential store instead of the private
  profile key. Lookup follows review and never falls back or requests an unlock.
  Do not combine a store with a key file. `KEY_FILE`, `KEY` and `API_KEY` are
  not supported Assist profile settings.
  * Linux Secret Service requires one unlocked item matching `application=mage-assist`,
    `profile=default` or `profile=profile:ID`, and `endpoint` equal to the request URL.
  * Windows Credential Manager and macOS Keychain use target or service
    `mage-assist:TAG:DIGEST`. `TAG` is `default` or `profile:ID`. `DIGEST` is the
    lowercase hexadecimal SHA-256 of the configured request URL as serialized,
    not the catalog URL. Use printable non-space ASCII. Windows generic credentials
    use UTF-16LE without a terminator (2,560 bytes maximum). macOS requires a
    single nonsynchronizing generic password with account `TAG` (8,192 raw bytes
    maximum) in the data-protection Keychain accessible to the signed app.
* `KEY_STORE=chatgpt` uses MAGE's existing sign-in only in cloud builds, with
  `PROTOCOL=responses` and `ENDPOINT=https://api.openai.com/v1/responses`.
  An account may not have access to these API routes. No other host receives the token.
* `ACCOUNT` is an explicit shared name (1–32 lowercase ASCII letters or digits).
  Set `ACCOUNT_MAX_TOKENS`, `ACCOUNT_MAX_USD` or both. A dollar cap requires
  exact model pricing. For example, set `MAGE_ASSIST_ACCOUNT=lab` and
  `MAGE_ASSIST_ACCOUNT_MAX_TOKENS=20000`. Profiles sharing the name share
  `assist/budget-lab.json`. The planner reserves before sending and retains
  the reservation if usage is missing. These local limits cannot enforce a
  provider-wide billing cap across machines.

### Fixed planner privacy masks

Before starting MAGE, set `MAGE_ASSIST_MASKS` to JSON describing the selected
display index, desktop origin, exact pixel dimensions, and one to 32 rectangles.
For example, on a 1920×1080 display at (0,0), hide the leftmost 400 pixels:

```sh
export MAGE_ASSIST_MASKS='{"display":0,"origin":[0,0],"size":[1920,1080],"rectangles":[[0,0,400,1080]]}'
```

Each rectangle is `[left,top,width,height]` in display-local pixels. The `ask` and
`auto` screenshot review and upload use opaque black pixels there. A malformed mask,
out-of-bounds rectangle or mismatched display geometry blocks the upload. The original
local capture still checks for changes. MAGE also masks visible accessible text
fields and labels such as API keys and email addresses when exposed by the
accessibility tree. This cannot detect every secret. Fixed masks do not follow
windows or distinguish identical layouts. Neither mask redacts prompts or recordings.

### Optional planner cost estimates

Set `MAGE_ASSIST_PRICES` (or `MAGE_ASSIST_LAB_PRICES` for profile `lab`) to a JSON
map of exact model IDs to USD per million input and output tokens. For example,
`{"mock":{"input":1,"cached_input":0.5,"output":2}}` uses illustrative rates.
`cached_input` defaults to `input`. Cache reads count toward the full token
limit. Inconsistent reported totals stop planning. Estimates use reported
usage, not preflight counts. Missing rates or incomplete usage suppress the
estimate. This is neither a billing guarantee nor a spending cap.

## Port ledger

The numbers correspond to [the system inventory](opensky-port.md#1-system-inventory).
Implementation and acceptance are separate. The latest changes below have not yet been
built or exercised; see [the acceptance list](../TESTING.md). Gaps are not implicit fallbacks.

| System | Implementation | Remaining work |
| --- | --- | --- |
| 01 Lifecycle | Independent window, per-owner state, cancellation, process lease, Linux forwarding, tray reconnection, recording status and Stop/Pause menu and listeners | Login, compositor policy and real tray host checks |
| 02 Surface | Setup and permission links, draft-safe menu, zoomable review, status, language settings, action labels and redacted steps in 67 bar variants | Unmapped backend messages, translation and assistive-technology review |
| 03 Task lifetime | Scoped previews, owner and epoch continuity, lease, remote Stop, stale recovery, suspend and seat guards, cancellable review and pause with fresh-session resume | Display leases, lock and sleep coverage, global takeover and progress |
| 04 Commands | Local parser, literal trailing spaces, scroll memory, D-Bus discovery, fixed Windows package and macOS bundle activation, phrase and negation replay | Generated corpus, additional mappings, locales and shortcut layouts |
| 05 Actions | Typed batches, bounds, support checks and failed index with redacted completed prefix even on re-observation errors | Full fixture parity, origin/capability matrix and execution of every shape on every target |
| 06 Workflows | Graphical editor, save, import, inspect, dry run, sequence and effect review, delete, missing-only auto-wait, expect, named drag, pointing, migration, input roles, multi-field binding, GTK traversal and explicit X11 switches | Broader window-manager and external compatibility fixtures |
| 07 Capture | Native X11, experimental GDI and ScreenCaptureKit, Wayland screenshot and bounded live PipeWire previews | Native OS testing, longer streams, hotplug, mixed-DPI and rotation |
| 08 Input | Reviewed XTEST chords, XKB typing, sampled drag preflight, named drags, empty-selection paste and direct typing, experimental SendInput and Quartz drags, chords and takeover guards, opt-in patched Sway input | No stock Wayland injection. IMEs, native delivery and physical takeover checks remain open. |
| 09 Targeting | PID-scoped AT-SPI with traversal limits and active-frame recheck, UIA and AX inspection; ordered frames, full map and secure-overlap checks, button-qualified labels | Native OS fixtures, occlusion, stale-map stress tests and accessibility actions |
| 10 Marks | Single-use numbered targets, English and Chinese choices and pointing, X11 click-through badges, in-memory previews and accessibility-first read-only OCR fallback | Other overlays and platforms, font coverage and a broader OCR corpus |
| 11 Safety | Approval expiry after observation, single-use permits, protected fields and sensitive-label checks, cross-process Stop and scripted no-delivery tests | Global takeover, uninterruptible calls and broader sensitive-screen tests |
| 12 Media | Region cropping, bounded X11 PNG/INCR, GIF and AV1 WebM, selected monitor or window, reviewed microphone or PipeWire output monitor, recording badge, exclusive writers and reviewed deletion | Physical portal and audio sync checks, clipboard interoperability and long-run load |
| 13 Providers | Chat Completions, Responses and Gemini, reviewed catalog, Secret Service, Credential Manager, data-protection Keychain, optional MAGE sign-in, masks and cache-aware estimates | Live authorization, vault provisioning, model compatibility and accounting parity |
| 14 Planner | Reviewed turns, text follow-ups, task IDs, account caps, duplicate rejection, redacted failure stages and new-control, focus and enabled-state outcomes | Broader outcomes and recovery without replay |
| 15 Local inference | RTen OCR, classification, byte-level captioning, one-step and bounded multi-turn planning, CTC, Kokoro, Moonshine, pinned offline installation, license declaration and resource checks | Compatible caption and planning weights, model acceptance and long-running inference cancellation |
| 16 Speech | Configured input and output routes, playback speed and volume, callback stall detection, same-route rebuild, reviewed retakes and fresh live or duplex sessions | Longer sessions and physical device and echo tests |
| 17 Storage | User opt-in, separate data folder, in-memory previews, native credential lookup, redacted diagnostics, retention information and reviewed recording pruning | Native vault and crash-path privacy checks |
| 18 CLI | One-shot and line mode, step and time limits, typed marks, legacy descriptions, coded errors, Bash completion, terminal review, profiles, attachment opt-out, redacted logs, Linux RAM-only continuation and remote Stop | Exit parity and native Windows contention and console checks |
| 19 Delivery | Feature gates, offline fixtures, review scripts, disposable desktops, Linux archive, native staging, privacy manifest, inventory, notices and opt-in signing workflows | Full fixture harness, native signing and clean-machine release checks |

### What is blocked, and what is not

**Unfinished software:** the gaps above are not a hardware waitlist. In particular
support for other Wayland compositors, local action and workflow coverage, provider adapters,
redaction, CLI protocol, setup, fixtures and platform integration still need engineering.
The diagnostic `portal guard` command never sends input.
See the [delivery decision](opensky-port.md#08-os-input-application-launch-paste-and-permissions).

**External validation:** native Windows and signed macOS hosts, a consenting
portal session, physical input, display and audio devices, trusted RTen classifier,
CTC and OCR assets, and authorized live endpoints are needed to test those
specific paths. They are not prerequisites for mock refusals or offline tests.
See [test results and exceptions](../TESTING.md#checked).

Do not enable by default. A portal may retain its own selection file. Stopping a request
does not recall data already transmitted or force an OS permission dialog to close. Labels and
heuristics cannot guarantee detection of sensitive content. Review the entire display.

## Verification

Use `nix-shell --run 'just check-assist'` for the feature combinations, CLI and
disposable X server test. Run `just check` as well for the normal MAGE matrix.
The Linux test creates its own server; do not point tests at your live session.
For the latest private compositor, microphone, OCR, provider and packaging checks,
see the [OpenSky acceptance ledger](opensky-port.md#acceptance-checks-2026-12-26).

On 2026-12-20 an isolated Xvfb/GTK run of `auto type hello` made two calls to a
loopback mock with just one current image per call. Three separate terminal challenges
authorized the first image, the literal input and the second image. GTK emitted `hello`.
This verifies the round trip, not model reasoning. Windows backend and console code were
type-checked in an isolated Windows GNU harness. The Apple harness used an iOS target
with macOS bindings enabled and stubbed surrounding types. Neither builds the full
application for that OS. See [the outstanding checks](../TESTING.md).

On December 20, 2026, an isolated GTK form on a private X server and session bus
received `hello` after terminal review. A reviewed two-second capture emitted countdown
events and one GIF, and saving, dry-running and deleting `Greeting` redacted its
input in the preview. In a separate run the GPUI bar accepted `target type hello`,
showed the screenshot and literal action, and reported completion after Ctrl-Shift-Y
and a return to the GTK window. The GTK entry emitted the expected text. The isolated
X11 regression test also rejects an extra round trip and unsolicited focus changes.

For outstanding hardware checks see [TESTING.md](../TESTING.md).
