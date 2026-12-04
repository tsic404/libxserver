# Real-client extension request probe

This record answers one question for XInput 2, XKEYBOARD, RANDR, MIT-SHM,
SYNC, and COMPOSITE: do real X11 clients send requests for them, which
versions do they negotiate, what request sequences follow, and what do the
clients do when an extension is absent?

It is evidence only. No extension is implemented or advertised by
`libxserver` here, no design document is changed, and no implementation issue
is implied.

## Test host and method

- Host: Arch Linux, kernel 7.3.6-zen1-2-zen, x86_64.
- Reference server: Xvfb 21.1.26 (X.Org 21.1.26), a headless X.Org server.
  No Wayland compositor, `WAYLAND_DISPLAY`, or Wayland socket is involved.
- `:99` runs with the stock extension set: 23 extensions, including all six
  probed extensions (`xdpyinfo-xvfb-all.txt`).
- `:98` runs with `-extension RANDR -extension MIT-SHM -extension Composite`:
  19 extensions (`xdpyinfo-xvfb-restricted.txt`). Xvfb 21.1.26 logs that
  `XKEYBOARD`, `XInputExtension`, and `SYNC` "can not be disabled"
  (`xvfb-restricted.log`), so those three stay present on `:98`. Their
  absence is simulated with `x11trace -e`, which fakes a `present=false`
  reply for every `QueryExtension` at the proxy. Both cases are marked as
  such below.
- Tracer: `xtrace` 1.4.0 (AUR package, installed command `/usr/bin/x11trace`).
  `/usr/bin/xtrace` on this host belongs to glibc 2.44 and is an exec tracer,
  not an X protocol tracer, so every session below invokes `x11trace`.
- Client commands run through a trace proxy:
  `x11trace -d :99 -D :100 -n -s -o sessions/<file> -- <client>`.
  `-n` skips Xauthority copying because the server runs with `-ac`;
  `-s` stops when the last client disconnects; `-e` fakes absent extensions.
- `xev` was not installed initially. It was installed for this probe from
  `extra` (`xorg-xev` 1.2.7-1) and used as the stock event tester.

Clients:

- `clients/gtk_probe.c`: GTK 3.24.52 window with a cairo drawing area; draws
  once and exits after 1.5 s.
- `clients/cairo_probe.c`: Xlib window plus `cairo_xlib_surface_create`; fills
  the window and draws a filled circle, then exits.
- `clients/xopen_probe.c`: minimal `XOpenDisplay`/`XCloseDisplay`, used to
  separate libX11 connection setup from toolkit requests.
- Stock `xev` 1.2.7, `xinput` 1.6.4, `xrandr` 1.5.4, `xcompmgr` 1.1.10.

`environment.txt` has the package versions; `observations.txt` has the exact
exit codes and client messages. `summaries.txt` contains the complete
`QueryExtension` list, the requests belonging to the six extensions, and the
version-negotiation request/reply pairs for every trace.

## Sessions

| Trace | Client | Server | Exit | Observation |
|---|---|---|---|---|
| `sessions/xlib-baseline-xvfb-all.trace` | `xopen_probe` | `:99` | 0 | libX11 alone queries XKEYBOARD and calls `UseExtension` 1.0 |
| `sessions/gtk3-xvfb-all.trace` | `gtk_probe` | `:99` | 0 | All six queried; XInput2, RANDR, SYNC, MIT-SHM used; COMPOSITE feature-detected; window mapped and drawn |
| `sessions/cairo-xvfb-all.trace` | `cairo_probe` | `:99` | 0 | RENDER and MIT-SHM used; MIT-SHM version 1.2 |
| `sessions/xev-xvfb-all.trace` | `xev` | `:99` | 124 | Runs until killed; XKB and RANDR queried |
| `sessions/xinput-xvfb-all.trace` | `xinput list` | `:99` | 0 | XI2 2.2 negotiated; device list read |
| `sessions/xrandr-xvfb-all.trace` | `xrandr --query` | `:99` | 0 | RANDR 1.6 negotiated; full screen/output enumeration |
| `sessions/xcompmgr-xvfb-all.trace` | `xcompmgr -a` | `:99` | 124 | Runs as compositor until killed; COMPOSITE 0.4 and `RedirectSubwindows` |
| `sessions/gtk3-xvfb-no-randr-shm-composite.trace` | `gtk_probe` | `:98` | 0 | RANDR, MIT-SHM, COMPOSITE absent; app still maps and draws |
| `sessions/gtk3-all-extensions-denied.trace` | `gtk_probe` | `:99` via `-e` | 0 | Every extension absent; core-only drawing and event masks |
| `sessions/cairo-xvfb-no-mitshm.trace` | `cairo_probe` | `:98` | 0 | MIT-SHM absent; RENDER path used |
| `sessions/cairo-all-extensions-denied.trace` | `cairo_probe` | `:99` via `-e` | 0 | RENDER absent; core `PolyFillRectangle` + `PutImage` |
| `sessions/xinput-all-extensions-denied.trace` | `xinput list` | `:99` via `-e` | 1 | `X Input extension not available.` |
| `sessions/xev-all-extensions-denied.trace` | `xev` | `:99` via `-e` | 124 | Still runs with core events until killed |
| `sessions/xcompmgr-xvfb-no-composite.trace` | `xcompmgr -a` | `:98` | 1 | `No composite extension` |
| `sessions/xrandr-xvfb-no-randr.trace` | `xrandr --query` | `:98` | 1 | `RandR extension missing` |

Exit 124 means the client kept running normally and was stopped by
`timeout`; it is the expected outcome for `xev` and `xcompmgr`.

## QueryExtension sets

The complete, ordered `QueryExtension` set for each session is in
`summaries.txt`. Across the `:99` sessions the union is: `BIG-REQUESTS`,
`XKEYBOARD`, `RANDR`, `Generic Event Extension`, `GLX`, `DRI3` (absent),
`Present`, `MIT-SHM`, `XInputExtension`, `XFIXES`, `Composite`, `DAMAGE`,
`SHAPE`, `SYNC`, `RENDER`, and `XWAYLAND` (absent). All six probed extensions
are discovered by the clients themselves, not by this probe.

## Extension evidence

### XInput 2

Observed demand:

- GTK 3.24.52 negotiates XI2 2.4: `GetExtensionVersion` reports 2.4
  (`gtk3-xvfb-all.trace:190-195`) and `XIQueryVersion` 2.4 is accepted
  (`:196-197`). It then sends `XIQueryDevice` for all devices (`:198`),
  `XIGetProperty` for `libinput Tapping Enabled` on devices 2, 4, and 6
  (`:202`, `:220`, `:226`), and `XISelectEvents` on the root (`:232`), the
  GTK input-only window (`:249`), the frame window (`:334`), and the main
  window (`:363`).
- `xinput` 1.6.4 negotiates XI2 2.2 (`xinput-xvfb-all.trace:30-31`) and sends
  `ListInputDevices` (`:34`) and `XIQueryDevice` (`:36`).
- The other clients (`xev`, `xrandr`, `xcompmgr`, `cairo_probe`) do not query
  XI2.

Fallback when absent:

- GTK with every extension denied sends no XI2 request; it selects core
  `KeyPress,KeyRelease,...` event masks (`gtk3-all-extensions-denied.trace:210`,
  `:230`), maps its window, and draws with core `PolyFillRectangle`
  (`:285-291`). Exit 0.
- `xinput` exits 1 with `X Input extension not available.`
  (`observations.txt`; `xinput-all-extensions-denied.trace:10-11`).

Missing core operations: per-device event classes and masks, device
enumeration and device properties (`XIQueryDevice`, `XIGetProperty`), and the
XI2 event/error code space. The core protocol only routes aggregated core
events; it cannot represent multiple devices.

### XKEYBOARD

Observed demand:

- Every libX11 connection probes XKB and calls `UseExtension` 1.0, including
  the minimal client that only calls `XOpenDisplay`/`XCloseDisplay`
  (`xlib-baseline-xvfb-all.trace:10-13`). This is libX11 behavior, not a
  toolkit feature.
- GTK additionally sends `SelectEvents` (`gtk3-xvfb-all.trace:281`, `:283`)
  and `PerClientFlags` (`:285`), and its second X connection repeats
  `UseExtension` (`:308-309`).
- `xev`, `xinput`, `xrandr`, `xcompmgr`, and `cairo_probe` all probe XKB and
  call `UseExtension` 1.0 because they use libX11.

Fallback when absent:

- GTK with every extension denied gets `present=false`
  (`gtk3-all-extensions-denied.trace:8-9`) and sends no XKB request; it keeps
  using core key events and drawing. Exit 0.
- `xev` with every extension denied maps its window and selects core key
  events (`xev-all-extensions-denied.trace:10`); it keeps running until
  killed. Exit 124.

Missing core operations: XKB request/event codes and masks
(`SelectEvents`, `PerClientFlags` state notifications). Core keymap queries
exist, but layout/group/state notification is absent.

### RANDR

Observed demand:

- GTK negotiates RANDR 1.6 (`gtk3-xvfb-all.trace:114-115`) and sends
  `SelectInput` (`:117`), `GetScreenResourcesCurrent` (`:118`),
  `GetMonitors` (`:120`), `GetOutputInfo` (`:122`), `GetCrtcInfo` (`:124`),
  and `GetOutputProperty` for EDID (`:128`).
- `xrandr` negotiates 1.6 (`xrandr-xvfb-all.trace:22-23`) and sends
  `GetScreenSizeRange` (`:24`), `GetScreenResources` (`:26`),
  `GetCrtcInfo` (`:28`), `GetPanning` (`:30`), `GetCrtcTransform` (`:32`),
  `GetOutputInfo` (`:34`), `GetCrtcGamma` (`:36`), and `GetOutputPrimary`
  (`:38`).
- `xev` negotiates 1.6 and selects screen/output notifications
  (`xev-xvfb-all.trace:52-54`).

Fallback when absent:

- GTK on `:98`, where RANDR is really absent, gets `present=false`
  (`gtk3-xvfb-no-randr-shm-composite.trace:108-109`), sends no RANDR request,
  maps and draws its window, and exits 0.
- `xev` with every extension denied runs on core events until killed.
- `xrandr` on `:98` gets `present=false`
  (`xrandr-xvfb-no-randr.trace:16-17`) and exits 1 with
  `RandR extension missing`.

Missing core operations: outputs, CRTCs, monitors, and output properties
(EDID). The core setup block carries only one screen size and
width/height in millimetres.

### MIT-SHM

Observed demand:

- GTK queries MIT-SHM (`gtk3-xvfb-all.trace:154-157`, `:421-422`,
  `:431-432`), negotiates 1.2 (`:423-424`), and sends `Attach`/`Detach`
  (`:162`, `:165`, `:427-428`, `:436-438`) plus a completion event
  (`:440`).
- `cairo_probe` negotiates 1.2 (`cairo-xvfb-all.trace:32-33`) and sends
  `Attach`/`Detach` (`:36-37`, `:45-47`).
- Neither client issues `ShmPutImage` in these sessions; their drawing goes
  through core `CopyArea` or RENDER.

Fallback when absent:

- GTK on `:98` gets `present=false`
  (`gtk3-xvfb-no-randr-shm-composite.trace:133-134`) and sends no MIT-SHM
  request; it draws through RENDER and `CopyArea` (`:397-401`) and exits 0.
- `cairo_probe` on `:98` gets `present=false`
  (`cairo-xvfb-no-mitshm.trace:26-27`) and draws through RENDER; exit 0.
- With every extension denied, `cairo_probe` falls back to core
  `PolyFillRectangle` and `PutImage` (`cairo-all-extensions-denied.trace:22`,
  `:28`); exit 0.

Missing core operations: SysV shared-memory attachment and the
`ShmPutImage`/completion path. Core `PutImage` exists and covers the fallback,
so MIT-SHM affects transfer cost, not whether these clients work.

### SYNC

Observed demand:

- Only GTK requests SYNC in these sessions. It negotiates 3.1
  (`gtk3-xvfb-all.trace:290-291`), creates two counters (`:351`, `:353`),
  publishes `_NET_WM_SYNC_REQUEST_COUNTER` (`:355`), and sets the counter to
  1 (`:357`) and later 2 (`:452`). Its main-window `WM_PROTOCOLS` includes
  `_NET_WM_SYNC_REQUEST` (`:332`).
- No other probed client queries or uses SYNC.

Fallback when absent:

- With every extension denied GTK gets `present=false`
  (`gtk3-all-extensions-denied.trace:167-170`), sends no SYNC request, and
  its `WM_PROTOCOLS` property contains only `WM_DELETE_WINDOW`,
  `WM_TAKE_FOCUS`, and `_NET_WM_PING` (`:206`). It still maps and draws, and
  exits 0.

Missing core operations: counter resources (`CreateCounter`/`SetCounter`) and
the frame-synchronisation protocol built on them. GTK treats the extension as
optional and has a working fallback.

### COMPOSITE

Observed demand:

- GTK negotiates COMPOSITE 0.4 (`gtk3-xvfb-all.trace:260-263`) and sends no
  further COMPOSITE request; it feature-detects only.
- `xcompmgr` negotiates 0.4 (`xcompmgr-xvfb-all.trace:16-21`) and sends
  `RedirectSubwindows` with `Automatic` update (`:78`). It also requires
  RENDER 0.11, DAMAGE 1.1, XFIXES 6.0, and SHAPE 1.1 (`:14-32`, `:68-69`),
  which are outside this probe's six but are prerequisites of that workflow.

Fallback when absent:

- GTK on `:98` gets `present=false`
  (`gtk3-xvfb-no-randr-shm-composite.trace:233-234`), sends no COMPOSITE
  request, and continues. Exit 0.
- `xcompmgr` on `:98` gets `present=false`
  (`xcompmgr-xvfb-no-composite.trace:16-17`) and exits 1 with
  `No composite extension`. There is no fallback for a compositor workflow.

Missing core operations: subwindow redirection and the composite overlay
hierarchy (`RedirectSubwindows`). No core equivalent exists.

## Answers

Does real-client request evidence exist for each extension? **Yes, for all
six.** None is recorded as "unobtained": each has at least one real session
with a `QueryExtension` that returned `present=true`, a negotiated version,
and an actual request sequence beyond discovery:

| Extension | Clients with real use | Negotiated | Session |
|---|---|---|---|
| XInput 2 | GTK 3.24.52, xinput 1.6.4 | 2.4, 2.2 | `gtk3-xvfb-all.trace`, `xinput-xvfb-all.trace` |
| XKEYBOARD | libX11 baseline, GTK, xev, xinput, xrandr, xcompmgr | 1.0 | `xlib-baseline-xvfb-all.trace`, `gtk3-xvfb-all.trace` |
| RANDR | GTK, xrandr, xev | 1.6 | `gtk3-xvfb-all.trace`, `xrandr-xvfb-all.trace` |
| MIT-SHM | GTK, cairo | 1.2 | `gtk3-xvfb-all.trace`, `cairo-xvfb-all.trace` |
| SYNC | GTK | 3.1 | `gtk3-xvfb-all.trace` |
| COMPOSITE | GTK (discovery), xcompmgr (use) | 0.4 | `gtk3-xvfb-all.trace`, `xcompmgr-xvfb-all.trace` |

What this record does **not** establish: that any of these extensions should
be implemented. The frozen design says a discovery probe alone does not
justify support and requires a named application workflow with its required
requests, usable fallback, and missing core operations. The sections above
provide those three fields per extension and workflow.

Evidence-based ranking observations for the design decision (not a design
change and not a decision by this probe):

- XInput 2 and RANDR are used by two independent clients each; `xinput` and
  `xrandr` fail without them, while GTK has workable core fallbacks.
- COMPOSITE has no fallback for the compositor workflow (`xcompmgr` exits),
  but that workflow also requires DAMAGE, XFIXES, SHAPE, and RENDER, so
  COMPOSITE alone is not sufficient for it.
- MIT-SHM and SYNC have working fallbacks in every observed client and
  affect transfer cost and frame timing rather than basic operation.
- XKEYBOARD is requested by every libX11 connection and by GTK beyond
  `UseExtension`, but all observed clients still run on core key events when
  it is absent.

These are single-run observations on one X.Org server version. They do not
measure frequency, input-path behaviour with injected events, or application
versions other than those listed.

## Reproduction

With `x11trace`, Xvfb, the GTK3 and cairo development packages, `xev`,
`xinput`, `xrandr`, and `xcompmgr` available:

```sh
docs/probes/real-extension-requests/scripts/run-sessions.sh
```

The script starts `:99` and `:98`, builds the three probe clients, and writes
fresh traces. The committed traces are the reference for the line numbers in
this file; re-running produces equivalent sessions with different resource
IDs and timestamps.

Individual session shape:

```sh
Xvfb :99 -screen 0 1024x768x24 -ac -nolisten tcp &
x11trace -d :99 -D :100 -n -s -o sessions/gtk3-xvfb-all.trace -- ./clients/gtk_probe
```

The all-extensions-denied runs add `-e` to the same invocation.

## Files

```text
README.md                         this record
environment.txt                   host, package versions, server extension lists
observations.txt                  exit codes and client messages
summaries.txt                     generated per-session request/reply summary
xdpyinfo-xvfb-all.txt             :99 extension list
xdpyinfo-xvfb-restricted.txt      :98 extension list
xvfb-restricted.log               :98 Xvfb log showing which extensions cannot be disabled
clients/gtk_probe.c               GTK3 + cairo probe client
clients/cairo_probe.c             Xlib + cairo probe client
clients/xopen_probe.c             minimal libX11 client
scripts/run-sessions.sh           reproduction harness
scripts/summarize.py              trace summarizer used for summaries.txt
sessions/*.trace                  untouched x11trace 1.4.0 logs
```
