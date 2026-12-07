# Real-application compatibility baseline

This record answers one question: how far do the pinned real applications get
against `tsic404/libxserver@dde6eab8012d26cea8385b5ac8a4c360bb8e1c92` in the
`example/` compositor? It records what was observed, the first blocking
request, the reference behaviour on Xorg Xvfb, and the X11 capability that is
missing. It is evidence only: no application or product code is changed, and
the design still lists general toolkit compatibility as out of scope
(`tsic/libxserver-design@4b00a1cf91efcb702f7d7cbd453077cb9d7548bd`,
`docs/01-scope.md`).

The pinned implementation is
`dde6eab8012d26cea8385b5ac8a4c360bb8e1c92` (master at probe time). Every row
was run once from a clean session; the commands, builders, logs and traces are
committed next to this file.

## Host and method

- Arch Linux, kernel 7.3.6-zen1-2-zen, x86_64; software rendering only.
- Parent session: weston 15.0.1 headless, renderer pixman
  (`--backend=headless-backend.so --renderer=pixman`).
- Host compositor: `example/xsv-compositor` built against wlroots 0.20.2
  (`/home/tsic/wlroots-prefix`, `pkg-config wlroots-0.20` = 0.20.2), embedded
  `libxserver.so` from `cargo build --workspace`.
- Root: 1024x768 for every row except Electron (1280x1024), matching the
  issued matrix.
- Auth: `MIT-MAGIC-COOKIE-1`, cookie
  `00112233445566778899aabbccddeeff`; the compositor socket is created at
  `/tmp/.X11-unix/X<n>` and reached with an ordinary `:n` display.
- Extension profile: the host's full declared set,
  `xc-misc,shape,render,xfixes-damage,present,xkb,randr,shm`; `xdpyinfo`
  reports 10 extensions (`DAMAGE`, `Generic Event Extension`, `MIT-SHM`,
  `Present`, `RANDR`, `RENDER`, `SHAPE`, `XC-MISC`, `XFIXES`, `XKEYBOARD`).
- Every client connection is recorded by `example/uat/xwire.py`
  (`apps/<row>/wire.log`: each request with opcode/minor and each reply, error
  and event with sequence number).
- The compositor writes the rendered output on `SIGUSR1`
  (`apps/<row>/frames/frame-N.ppm`, converted to `apps/<row>/*.png`). The
  scene contains only the X11 client under test; no native Wayland client is
  running.
- Seat input is driven through the host's normal virtual-input path
  (`example/input-driver`): pointer motion, button 1 press/release and one
  key (evdev 38) are injected after the first map. The trace records every
  seat transition.
- Control tools (`xdotool`, `xclip`, `xwininfo`) use a short direct
  connection to the compositor socket, so the recorded client connection
  stays attributable to the application. The clipboard probe therefore shows
  its failure only in `clipboard.err`; the proven capability is the same
  `ConvertSelection` request.
- Reference: Xorg Xvfb 21.1.26 (xorg-server 21.1.26-1) with the same binary,
  environment, geometry, fonts and cookie auth. It is a difference reference
  only and is never used as the delivered runtime.

`environment.txt` has versions and build commands. `apps/*/session.txt` has
the exact per-row environment.

## Matrix

Every mandatory row is listed. "wire errors" counts error replies on all X
connections opened by the client (the clipboard control connection is not
included). "Xvfb" is the reference run of the same binary.

| Group | Application | Version / build | Process | X11 surface | First blocking observation | wire errors | Xvfb |
|---|---|---|---|---|---|---|---|
| X.Org tools | `xclock` | 1.2.1 (xorg-xclock 1.2.1-1) | exit 1 | none | `PutImage` XYPixmap 48x48 -> BadImplementation (17) serial 14; then `OpenFont` (45) -> BadRequest serial 20 | 4 | renders |
| X.Org tools | `xcalc` | 1.1.3 (xorg-xcalc 1.1.3-2) | exit 1 | none | `OpenFont` (45) -> BadRequest serial 9 | 1 | renders |
| X.Org tools | `xlogo` | 1.0.7 (xorg-xlogo 1.0.7-1) | exit 1 | mapped 300x300 at +10+10, 2 frames presented, pixels black | `FillPoly` (69) -> BadRequest serials 31-35 | 5 | renders |
| GTK3 | Mousepad | 0.6.5, tag `mousepad-0.6.5`, local meson build | exit 1 | none | `CopyArea` (62) with a window source -> BadImplementation (17) serial 181 | 8 | renders |
| GTK4 | `gtk4-widget-factory` | 4.20.3, local build with demos | exit 134 (SIGABRT) | none | `XInputExtension` absent (QueryExtension present=0, serial 105); GDK aborts: "XInput2 support not found on display" | 2 | renders |
| Qt5 | `animatedtiles` | qtbase v5.15.18, tag build | alive, no window | none | `CreateWindow` with `CWSaveUnder` (mask 0x2e19) -> BadImplementation (17) bad=0x400 serial 205 | 42 | renders |
| Qt6 | `animatedtiles` | qtbase v6.10.1 | **blocked by pin** | none | The requested source path is absent at the tag (see below); auxiliary `easing` shows the same `CreateWindow`/`CWSaveUnder` blocker serial 214 | - | renders (auxiliary) |
| Qt6 | `application` | qtbase v6.10.1 | **blocked by pin** | none | Path removed after v6.5.0; auxiliary build from the v6.5.0 source against Qt 6.10.1 shows the same `CWSaveUnder` blocker serial 214 | - | renders (auxiliary) |
| Electron | electron-quick-start | electron 39.2.6, upstream `main.js` | exit 0 | three 20x20 hidden surfaces at -200,-200, destroyed; no visible surface | `CreateWindow` with `CWColormap` = 0 -> BadColor (12) bad=0 serial 211; Chromium logs `ColormapError{.bad_value = 0}` | 55 | renders |

Already measured, only referenced here and not re-run:

| Row | Reference | Note |
|---|---|---|
| `xeyes` 1.3.1 (SHAPE) | TSI-4983 | measurement record; that issue's acceptance verdict is not in effect |
| `xdpyinfo` 1.4.0 (core diagnostic) | TSI-4983 | measurement record; diagnostic baseline, not a graphical acceptance |
| Repository GTK3 probe | TSI-4983 | probe-level client, not a full application |

## Per-application observations

Criteria are the issued ones: start, first frame and redraw, pointer/keyboard
and focus, resize, menu or popup, clipboard, normal close, X errors. A blocked
row lists where it stopped; criteria that depend on a live mapped window are
not applicable because that window never existed.

### xclock 1.2.1

```
/usr/bin/xclock -geometry 300x300+10+10
```

- Start: exits 1 before mapping; no `upsert` in the compositor trace.
- First frame / redraw: none.
- Pointer/keyboard/focus: no X surface; the seat never activates.
- Resize / menu / popup: not applicable, no window.
- Clipboard: `xclip` asks for CLIPBOARD; `ConvertSelection` (24) returns
  BadRequest (`clipboard.err`).
- Close: the client exits on its own.
- X errors: `PutImage` XYPixmap 48x48 into a depth-1 pixmap returns
  BadImplementation (17) at serials 14 and 18 (`bad` = pixmap id); `OpenFont`
  (45) and `QueryFont` (47) then return BadRequest. The Xlib error handler
  exits.
- Layer: core drawing/font (`PutImage` startup dimensions are frozen at
  48x32 by C-51; `OpenFont`/`QueryFont` are not served).

### xcalc 1.1.3

```
/usr/bin/xcalc -geometry 400x400+10+10
```

- Start: exits 1; no surface.
- `OpenFont` (45) -> BadRequest at serial 9 is the first request that fails;
  the process exits before mapping.
- All interaction criteria: not applicable (no window).
- Clipboard: same `ConvertSelection` BadRequest.
- Close: the client exits on its own.
- Layer: core font path.

### xlogo 1.0.7

```
/usr/bin/xlogo -geometry 300x300+10+10
```

- Start: maps window 0x01000001 at +10+10; compositor records `upsert`,
  `frame_attach` and two `PRESENTED` frame completions.
- First frame / redraw: the surface exists for about 60 ms and the captured
  output has zero non-black pixels; `FillPoly` (69) returns BadRequest five
  times and the Xlib error handler exits before drawing.
- Pointer/keyboard/focus: the input driver sends motion (160,160), button 1
  and key 38, but it connects after the surface is destroyed; the compositor
  records `seat_active:false` and no ButtonPress/KeyPress reaches the wire.
- Resize: `xdotool windowsize` cannot start (`GetModifierMapping` (119)
  -> BadRequest; XTEST is absent as expected); no resize was performed.
- Menu / popup: not applicable.
- Clipboard: `ConvertSelection` (24) -> BadRequest.
- Close: the client exits itself on the first drawing error.
- Layer: core drawing (`FillPoly`), with a secondary tooling gap
  (`GetModifierMapping`).

### Mousepad 0.6.5 (GTK3)

Built from `gitlab.xfce.org/apps/mousepad` tag `mousepad-0.6.5` with meson
(`-Dgtksourceview4=enabled -Dgspell-plugin=enabled -Dshortcuts-plugin=enabled`).

```
env GDK_BACKEND=x11 LD_LIBRARY_PATH=<prefix>/lib \
    XDG_DATA_DIRS=<prefix>/share:/usr/share \
    dbus-run-session -- <prefix>/bin/mousepad
```

- Start: the GtkApplication session-bus registration runs under a private
  `dbus-run-session` (desktop-normal; without it the process waits before its
  first X request). It creates windows and then exits 1; no `upsert`.
- First frame / redraw: none.
- Pointer/keyboard/focus: the seat driver sends motion/button/key, but no X
  surface is mapped; the compositor records no seat transition.
- Resize / menu / popup: not applicable (no surface reached the compositor).
- Clipboard: `ConvertSelection` (24) -> BadRequest; GTK also sends
  `XFIXES SelectSelectionInput` (minor 2) -> BadRequest.
- Close: the GDK error handler aborts the process; there is no window to
  close normally.
- X errors: the fatal one is `CopyArea` (62) with a window source
  (`bad=0x01000009`) -> BadImplementation (17) at serial 181, reported by GDK
  as `request_code 62`. Earlier requests also fail: `GetWindowAttributes` (3)
  BadWindow, `GetGeometry` (14) BadDrawable, and
  `XFIXES SelectSelectionInput` BadRequest on two client connections.
- Layer: core drawing (`CopyArea` only accepts a depth-24 pixmap source;
  window sources are rejected), plus extension selection input.

### gtk4-widget-factory 4.20.3 (GTK4)

Built from the gtk-4.20.3 release tarball with `-Dbuild-demos=true`.

```
env GDK_BACKEND=x11 LD_LIBRARY_PATH=<prefix>/lib \
    XDG_DATA_DIRS=<prefix>/share:/usr/share <prefix>/bin/gtk4-widget-factory
```

- Start: aborts with exit 134. GTK queries `XInputExtension` (wire serial
  105) and the server replies `present=0`; GDK prints
  `Gdk-ERROR **: XInput2 support not found on display`.
- First frame / redraw / input / resize / menu / close: not applicable; the
  toolkit aborts before creating a window.
- Clipboard: `ConvertSelection` (24) -> BadRequest; the two app connections
  also log `XFIXES SelectSelectionInput` failures.
- Layer: standard extension (XInput 2 is mandatory for the GTK4 X11 backend).

### Qt5 animatedtiles, qtbase v5.15.18

Built from the v5.15.18 release tarball (`examples/widgets/animation/animatedtiles`,
qmake) against the locally built Qt 5.15.18.

```
env QT_QPA_PLATFORM=xcb LD_LIBRARY_PATH=<qt>/lib <animatedtiles>
```

- Start: process stays alive, but no window is created; no `upsert` in the
  compositor trace.
- First frame / redraw: none.
- Pointer/keyboard/focus: the driver sends motion/button/key; the compositor
  records no seat transition because there is no X surface.
- Resize / menu / popup: not applicable (no window).
- Clipboard: `ConvertSelection` (24) -> BadRequest.
- Close: the process is stopped with SIGTERM after 3 s (nothing to close
  normally).
- X errors: 42 wire errors, all non-fatal to Qt. The first window creation
  (serial 205) carries value-mask 0x2e19, which includes `CWSaveUnder`
  (0x400); the server returns BadImplementation (17) `bad=0x400`. `qt`
  additionally logs `failed to get core keyboard device info`.
- Layer: core window attributes (`CWSaveUnder` is defined but unsupported;
  every later request on the missing window fails with BadWindow).

### Qt6 rows

The issued pins name `widgets/animation/animatedtiles` and
`widgets/mainwindows/application` at qtbase v6.10.1. Both paths are absent at
that tag: `examples/widgets/animation/CMakeLists.txt` lists only `easing`, and
`examples/widgets/mainwindows/CMakeLists.txt` lists only `menus`. The
`animatedtiles` example does not exist at v6.5.0, v6.8.0, v6.9.3 or v6.10.1;
`application` exists through v6.5.0 and is gone from v6.6.0 on. The checks are
in `apps/qt6-animatedtiles/source-availability.txt` and
`apps/qt6-application/source-availability.txt`.

To still probe the Qt 6 toolkit path, two auxiliary rows were built and run;
they are marked auxiliary, not as the pinned row:

- `qt6-easing`: `examples/widgets/animation/easing` from the same v6.10.1
  tarball, against Qt 6.10.1 (`apps/qt6-easing/`).
- `qt6-application`: the `application` example sources from v6.5.0 built
  against Qt 6.10.1 (`apps/qt6-application/`).

Both behave like Qt5: process alive, no window, 42 wire errors, first
`CreateWindow` serial 214 with mask 0x2e19 -> BadImplementation `bad=0x400`
(`CWSaveUnder`); `qt.qpa.xcb: failed to get core keyboard device info`. Both
render on Xvfb. All interaction criteria are not applicable (no surface).

### electron-quick-start, electron 39.2.6

Upstream `electron-quick-start` `main.js` with the npm package pinned to
39.2.6, X11 Ozone backend, GPU disabled, sandbox left enabled.

```
ELECTRON_ENABLE_LOGGING=1 <electron> --ozone-platform=x11 --disable-gpu <app>
```

- Start: exit 0 within the 10 s observation window; no visible window.
- First frame / redraw: the compositor records three `upsert`/`destroy`
  cycles of 20x20 surfaces at -200,-200 (Chromium helper windows); the
  captured output is black.
- Pointer/keyboard/focus: driver events are sent; the seat never activates
  (no visible X surface).
- Resize / menu / popup: not applicable (no window).
- Clipboard: `ConvertSelection` (24) -> BadRequest; Chromium also logs
  `XFIXES SelectSelectionInput` BadRequest.
- Close: the process exits itself with status 0.
- X errors: the first window creation (serial 211) sets `CWColormap` to 0
  (`None`) and the server returns BadColor (12) `bad=0`. Chromium logs
  `CreateWindowRequest, Error: ColormapError{.bad_value = 0}`; every later
  request for that window returns BadWindow. The core protocol defines
  colormap `None` as "inherit the parent's colormap".
- Layer: core window attributes (`CWColormap=None`).

The Electron window id in the log is 0x01000003; the three helper surfaces
are the only X surfaces the compositor ever received.

## Gaps

Ordered by what blocks the most rows. "Priority" is the baseline's own
priority for a follow-up decision, not a commitment.

| ID | Missing capability | Layer | Blocked rows | Priority | Evidence |
|---|---|---|---|---|---|
| G1 | `OpenFont` (45) and `QueryFont` (47) not served | core font | xclock, xcalc | P1 | `apps/xclock/wire.log`, `apps/xcalc/wire.log` |
| G2 | `PutImage` XYPixmap outside the frozen 48x32 startup form returns BadImplementation | core drawing | xclock | P1 | `apps/xclock/wire.log` serial 14/18 |
| G3 | `FillPoly` (69) not served | core drawing | xlogo | P1 | `apps/xlogo/wire.log` serials 31-35 |
| G4 | `CopyArea` (62) rejects a window source; only depth-24 pixmap sources work | core drawing | Mousepad (GTK3) | P1 | `apps/mousepad/wire.log` serial 181; `app.err` |
| G5 | `XInputExtension` absent (GTK4 requires XInput 2) | standard extension | gtk4-widget-factory | P1 | `apps/gtk4-widget-factory/wire.log` serial 105; `app.err` |
| G6 | `CreateWindow` `CWSaveUnder` (0x400) returns BadImplementation | core window attributes | Qt5, Qt6 (pinned and auxiliary) | P1 | `apps/qt5-animatedtiles/wire.log` serial 205; `apps/qt6-*/wire.log` serial 214 |
| G7 | `CreateWindow` `CWColormap` = `None` returns BadColor instead of inheriting the parent colormap | core window attributes | Electron | P1 | `apps/electron-quick-start/wire.log` serial 211; `app.err` |
| G8 | `XFIXES SelectSelectionInput` (minor 2) not served | standard extension | GTK3/GTK4/Electron (non-fatal), clipboard path | P2 | `errors.txt` for Mousepad/GTK4/Electron |
| G9 | `ConvertSelection` (24) not served; no selection conversion path exists | core selection | clipboard for every row | P1 for clipboard workflows | every `clipboard.err`/`clipboard.exit` |
| G10 | `QueryTree` (15) not served | core window tree | probe tooling (`xwininfo -root -tree`) | P3 | `apps/*/xwininfo-*.txt` (`BadRequest`, major 15) |
| G11 | `GetModifierMapping` (119) not served; XTEST absent | core/tooling | `xdotool` startup | P3 | `apps/xlogo/resize.out` |

No gap above is fixed by this probe. The list is the baseline the D0 decision
can prioritize.

## Environment deviations

- wlroots 0.20.2 is the prebuilt prefix `/home/tsic/wlroots-prefix`; it was not
  rebuilt for this probe. `pkg-config wlroots-0.20` reports 0.20.2 and the
  example's `make check-deps` passes.
- `xorg-fonts-misc`, `xorg-fonts-75dpi`, `xorg-fonts-100dpi` were installed
  for the Xvfb reference, and `mkfontdir` generated their `fonts.dir`; without
  it Xvfb had no core fonts and the Xt reference apps aborted. This affects
  the reference only; libxserver serves no fonts either way.
- `glib2-devel` was installed because GTK's meson setup needs
  `glib-mkenums` (the base `glib2` package no longer ships it).
- Mousepad runs under `dbus-run-session`; a GtkApplication waits for a session
  bus before its first X request. The X11 behaviour is unaffected.
- The two Qt6 pinned example paths do not exist at v6.10.1. The auxiliary
  rows are labelled auxiliary; they are not the pinned row and do not change
  the pin.
- npm's install-script policy blocked Electron's `postinstall`; the official
  cached zip (`electron-v39.2.6-linux-x64.zip`, 113,394,680 bytes) was
  extracted into `node_modules/electron/dist` unchanged. The Electron binary
  reports `v39.2.6`, and the sandbox stayed enabled.
- All runs are software rendering; no GPU path was tested.

## Evidence layout

```
apps/<row>/
  session.txt            weston/wlroots/compositor/profile/cookie/size
  app-meta.txt           version, package or build, command
  app.out / app.err      client stdout/stderr
  app.exit               exact exit status (or the harness stop marker)
  wire.log               every request/reply/error/event through xwire.py
  errors.txt             error replies on the client's connections
  trace.jsonl            compositor surfaces, frames, seat, captures
  driver.jsonl           injected pointer/button/key events
  clipboard.out/err/exit CLIPBOARD conversion probe
  no-surface.txt         present when no X surface was mapped
  frames/ and *.png      captured output (PNG converted for reading)
  reference/             Xvfb run of the same binary: screen.png, logs, tree
scripts/
  lib.sh                 session, wire, capture and control helpers
  apps/*.sh              one row per script
  xvfb-reference.sh      reference run on Xorg Xvfb
  run-all.sh             rows first, then references (rows wipe their dir)
```

Re-run everything with `scripts/run-all.sh` after building
`cargo build --workspace` and `make -C example`; it expects the prefixes and
binaries named in `environment.txt` and the script defaults. The Electron row
is 1280x1024, all others 1024x768.

## Limits

- One run per row. Timing-sensitive rows (xlogo's 60 ms surface, Electron's
  asynchronous window setup) can differ by milliseconds.
- The Xvfb reference proves the same binary and environment render on a stock
  X.Org server; it does not prove the applications' full feature set there.
- The scene only contains the X client under test; no native Wayland client
  shares the session, so relative stacking/seat handoff between native and X
  surfaces is not part of this record.
- Qt6 pinned rows could not be built from the pinned tag; the auxiliary rows
  isolate the toolkit path but are not the pinned source.
