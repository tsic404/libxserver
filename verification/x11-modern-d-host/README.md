# X01/X02/X04 D host fixture

Standalone C host used by the D evidence for `xserver-abi`. It is not part of
the package: it links the installed `/usr/lib/libxserver.so` and includes the
installed `/usr/include/libxserver/` headers, never a build-tree path.

Two builds share `common.c` and use only the installed package:

- `v1` (`v1.c`) uses only v1 ABI symbols. Default mode is for the candidate:
  authenticated X11 Setup with the frozen v1 `MIT-MAGIC-COOKIE-1` path, one
  core request/reply round trip, a depth-24 BGRX `FRAME` returned as `DROPPED`,
  and a requirement that `BIG-REQUESTS` and every v2 entry point are present.
  `--rollback` mode is for the 0.1.0 base: the same v1 Setup and round trip,
  and it fails if `BIG-REQUESTS` is advertised or if any of
  `xsv_abi_version_v2`, `xsv_create_v2`, `xsv_adopt_client_v2`,
  `xsv_next_event_v2`, `xsv_resolve_window_v2` is still exported.
- `v2` (`v2.c`) targets the candidate. It creates the fixed `xsv_config_v2` D
  record with a fresh 32-byte cookie per instance (from the OS, never printed),
  adopts one `XSV_CLIENT_XWM` (empty-auth Setup) and one
  `XSV_CLIENT_APPLICATION` endpoint (same cookie bytes), discovers
  `core_modern` from `BIG-REQUESTS`, discovers `xwm_icccm_ewmh` from the XWM
  endpoint, selections, root `SubstructureRedirect` and the seven protected
  root properties, checks the exact discovered set, and stops the XWM orderly
  while verifying the state is released. A present zero-item property counts
  as present; only an absent GetProperty reply (type None) counts as deleted.

## Build and run by phase

The Makefile compiles against `/usr/include/libxserver/` and links
`-lxserver` from `/usr/lib`. Rebuild after every package change so the
binaries never predate the installed header or library:

```sh
# candidate installed (clean install or after upgrade)
make clean && make v1 v2
./v1
./v2

# base installed (before upgrade) or after rollback
make clean && make v1
./v1 --rollback
```

## Negative checks and cross-launch cookie check

These prove the assertions fire, or compare independent starts; they are not
part of the pass path.

```sh
# A v2 symbol that survived rollback must fail v1 --rollback:
# build a stub exporting only xsv_abi_version_v2 and point the host at it.
D_HOST_LIBRARY=/tmp/only-version-v2.so ./v1 --rollback   # expected non-zero

# A present but zero-length _NET_CLIENT_LIST must fail the deletion check:
./v2 --negative-live-exit-check                         # expected non-zero

# Two separate processes must not reuse the cookie: the printed
# non-reversible fingerprint of the first instance differs between launches.
./v2 --first-cookie-id
./v2 --first-cookie-id
```

`D_HOST_LIBRARY` only overrides the library that `v1` opens for symbol
presence detection; the default `/usr/lib/libxserver.so` is always used in
normal runs.
