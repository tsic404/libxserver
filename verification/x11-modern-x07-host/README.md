# X07 standalone host fixture

Standalone C host for the X07 library-side U evidence (SCN-X07 local
`PRIMARY`/`CLIPBOARD` copy/paste). It is not part of the `xserver-abi`
package: it links the installed `/usr/lib/libxserver.so`, includes
`/usr/include/libxserver/libxserver.h`, and never reads the build tree.

The host uses no wlroots, Wayland, Seatloom or Xlib. It creates one ABI v2
instance through `xsv_create_v2` and `xsv_config_v2` with
`enabled_profiles = core_modern | present_software` (`0x9`), exposes one real
xauth-authenticated X11 socket entry, adopts the application connections with
`xsv_adopt_client_v2(instance, fd, XSV_CLIENT_APPLICATION)`, and injects
keyboard and pointer input through the public `xsv_inject_input` entry.

The two real X applications are GTK3 `GtkTextView` editors built by this
directory (`editor.c`). They are ordinary X11 clients using the standard
`Ctrl+A`/`Ctrl+C`/`Ctrl+V` and middle-click paste behavior; they only log
their mapped window identity/geometry and their visible text to JSON lines so
the host can record both-side results.

## Flow

The host drives the SCN-X07 local comparison without any X07 bridge and
without connecting a Seatloom, cross-protocol or external compositor endpoint:

1. `source-A` opens on the authenticated X11 entry, types `alpha one`,
   selects all and copies to `CLIPBOARD`.
2. `source-A` replaces its text with `primary two` and selects it, making
   `PRIMARY` owned with the new text.
3. `target-B` opens on the same X11 entry; middle-click pastes `PRIMARY` and
   must show `primary two`; after clearing, `Ctrl+V` pastes `CLIPBOARD` and
   must show `alpha one`.
4. `source-A` is closed (killed and reaped); a new `source-C` opens on the
   same entry, types `omega new` and copies it to `CLIPBOARD`.
5. `target-B` is focused, cleared and `Ctrl+V` pastes `omega new`; the
   evidence must show only the new source content, not `alpha one`.

Input injection always uses `xsv_input.time = 0`. A wall-clock timestamp
would be in the future relative to the server request clock and
`SetSelectionOwner` would reject the application's ownership request, leaving
the selections unowned even though the application-visible key events
arrived.

## Build

The makefile passes the checkout revision as `X07_HOST_FIXTURE_REVISION` and
marks it `-dirty` when the fixture directory has local changes. The editor
needs the GTK3 development files (`pkg-config gtk+-3.0`); the host itself
needs only the installed xserver-abi header and library. Rebuild after every
package change so the binary never predates the installed header or library:

```sh
cd verification/x11-modern-x07-host
make clean && make
./x07-host --self-test-negatives
```

`--self-test-negatives` runs without an X instance and checks the evidence
validator: a positive control must pass, while a Seatloom-only endpoint, a
wire-probe-only run, two clients with different instance generations,
missing clipboard paste evidence, missing deployment identity, missing
application operations, an unclosed source and stale switch content must all
be rejected. It also checks the X11 endpoint handling: a socket already
present at the display path must cause `bind` to fail and stay untouched
(same inode, still accepting), and cleanup must remove only the socket this
process bound (verified by post-bind device and inode).

## Run

The fixture needs a writable `/tmp/.X11-unix` for its socket and a free
display number (default `:77`). It never unlinks an existing endpoint before
binding: if the display socket already exists the host fails with
`already in use` and leaves the existing entry intact. Cleanup only unlinks
the socket path when its device and inode still match the socket it bound.

```sh
./x07-host --workdir /tmp/x07-host-fixture --display :77 \
  --record /tmp/x07-host-fixture/evidence.jsonl
```

Options:

- `--workdir DIR`: directory for the xauth file and the application logs;
  default `/tmp/x07-host-fixture`.
- `--display :N`: display number used for the X11 socket entry and the
  `DISPLAY` environment of the editors; default `:77`.
- `--editor PATH`: path to the real X11 editor binary; defaults to `editor`
  next to the `x07-host` executable.
- `--record PATH`: write JSON-lines evidence to PATH as well as printing
  `EVIDENCE` lines on stdout.
- `--self-test-negatives`: run only the validator negatives.

Exit status is `0` when the fixture and evidence validator pass, `1` on a
failed assertion or incomplete evidence, and `2` on a usage error.

## Evidence format

Each evidence line is a JSON object prefixed with `EVIDENCE ` on stdout (and
written verbatim to `--record`):

- `deployment_identity`: installed package name/version/architecture, library
  and public-header paths/sizes/SHA-256 digests, ELF build ID, absent
  `DT_SONAME` and fixture revision; `complete` must be true.
- `endpoint`: `endpoint_kind` `x11_socket`, socket path, display, non-reversible
  xauth cookie fingerprint and xauth path.
- `instance`: ABI v1/v2 versions (1 and 2), `enabled_profiles` `9`
  (`core_modern | present_software`), instance generation and X11 entry kind.
- `connection`: one record per real application (`source-A`, `target-B`,
  `source-C`) with process id, authenticated adopted fds and count, the same
  instance generation as the instance record, display, mapped window XID and
  geometry, and the application-visible text (`visible_text` and `text`).
- `copy` / `paste`: `CLIPBOARD` and `PRIMARY` source/target identities and
  content, including the paste `match` result.
- `source_switch`: old source closed, old/new source text and the target's
  post-switch visible text with `target_only_new`.
- `application_operations`: count of real key/selection/paste operations and
  `wire_probe_only: false`.
- `x07_host_evidence`: combined evidence object; `summary` carries the final
  `complete` and `same_instance` flags.

## Missing-evidence rules

The validator is the single gate and rejects the run unless all of the
following are present:

- complete deployment identity from the installed package/library/header;
- an `x11_socket` endpoint with display and cookie fingerprint;
- ABI v1/v2 versions 1/2, enabled profile mask `0x9` and a nonzero instance
  generation;
- three valid, authenticated, distinct-pid application connections whose
  instance generation matches the single instance, each with a mapped window
  and nonempty visible text;
- `CLIPBOARD` and `PRIMARY` copy/paste records with matching content;
- source closure and a post-switch target text that equals the new source
  text and contains none of the old source text;
- at least one real application operation and `wire_probe_only` false.

Bitmask, quota and event level checks remain T/D in `crates/acceptance`
(for example the desktop-bridge wire driver); this fixture only produces the
user-visible U evidence. A Seatloom-only endpoint, wire probes replacing
application operations, clients on different instances and any missing
evidence record fail validation.
