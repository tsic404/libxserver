# Upstream provenance

`example/` contains a small Wayland compositor adapted from wlroots' `tinywl`
example, plus the protocol XML that the UAT clients generate their bindings
from. Both sources are pinned; nothing here tracks a moving upstream.

## wlroots (compositor library and tinywl)

- Project: <https://gitlab.freedesktop.org/wlroots/wlroots>
- Tag: `0.20.2`
- Tag object: `7621df59d572696a09979cff03615fa51c893f24`
- Commit: `d783533489e1f75d6886c2ab5c5960090ef268f8`
- License: MIT, copied verbatim to `LICENSE.wlroots`
- Adapted file: `tinywl/tinywl.c` at that revision
- Adapted into: `src/compositor.c` (scene, seat, cursor, xdg-shell and output
  scaffolding). The X11 integration, UAT instrumentation, native client, X11
  client and input driver are original to this repository.

The build checks that the installed `wlroots-0.20` pkg-config module is exactly
0.20.2 (`make check-deps`).

## Protocol XML

| File | Source | Revision | SHA-256 |
| --- | --- | --- | --- |
| `protocol/xdg-shell.xml` | wayland-protocols 1.50, `stable/xdg-shell/xdg-shell.xml` | 1.50 | `8cd3980d0783e1f55d12901ac51533204af71487cc4dc69ee00bb7096647d9de` |
| `protocol/virtual-keyboard-unstable-v1.xml` | wlroots 0.20.2, `protocol/virtual-keyboard-unstable-v1.xml` | `d783533489e1f75d6886c2ab5c5960090ef268f8` | `7ad7870003ecd592cae47dc19d277a609b7f18fd7b7be012623cf3225a7294f5` |
| `protocol/wlr-virtual-pointer-unstable-v1.xml` | wlroots 0.20.2, `protocol/wlr-virtual-pointer-unstable-v1.xml` | `d783533489e1f75d6886c2ab5c5960090ef268f8` | `3ff6d540be0bc5228195bf072bde42117ea17945a5c2061add5d3cf97d6bb524` |

Each file keeps its own copyright header. They are inputs only; bindings are
regenerated with `wayland-scanner` at build time.

## Nested session parent

The UAT runs the example inside a real nested Wayland session provided by
**weston 15.0.1** with the headless backend (`example/uat/lib.sh` asserts the
version). The example itself is the compositor under test; weston is only the
outer display server that gives the nested session a real Wayland socket,
output and event loop.
