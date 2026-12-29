# Connection-origin standalone host fixture

Standalone C host for the TC-V2-ORIGIN D/U evidence chain
(`xsv_adopt_application_ref_v2`, `xsv_client_ref_state_v2`,
`xsv_next_event_origin_v2`). It is not part of the `xserver-abi` package: it
links the installed `/usr/lib/libxserver.so`, includes
`/usr/include/libxserver/libxserver.h`, and never reads the build tree.

The host uses no wlroots, Wayland, Seatloom or Xlib. It creates one ABI v2
instance through `xsv_create_v2` and `xsv_config_v2` with
`enabled_profiles = core_modern | present_software | xi2_modern` (`0x49`),
exposes one real
xauth-authenticated X11 socket entry, adopts each application connection with
`xsv_adopt_application_ref_v2`, queries its state with
`xsv_client_ref_state_v2`, and dequeues every event with
`xsv_next_event_origin_v2`. Input is acquired from Linux evdev nodes created
through `/dev/uinput` and submitted through the authorized
`xsv_submit_host_input_v2` path (with a host keymap and granted keyboard and
pointer slave devices); frames are composited onto the real DRM/KMS scanout
canvas, uploaded and presented with a non-test atomic page flip, and only
after the matching flip-complete vblank receipt settles the reader lease with
`xsv_buffer_done_v2(..., XSV_BUFFER_PRESENTED)`. The lease outcome itself is
never treated as presentation evidence.

The host records each input step as an addressable JSONL original, not only
as a counter: device grants with `uinput` provenance, every raw
`struct input_event` read from the evdev nodes (including `SYN_REPORT` and
the sequence sample that ended each pending pointer/keyboard action), every
`xsv_submit_host_input_v2` submission with its evdev link and target
connection reference, and the key/pointer arrivals parsed from the real X11
applications. A non-grant submit is only valid when its evdev link, grant
coverage, target connection/pid/ref and one semantically matching target
arrival all match, and each arrival is consumed at most once: key submits
match a key state and name, button submits match a pointer button state and
root coordinates, and motion submits match a real pointer-motion arrival at
the same root coordinates. Direct injection, zero collection, a missing or
mismatched original, or duplicate arrival consumption fails the run.

Deployment identity is resolved from the process itself, not from the preset
path: the host resolves the loaded definitions of
`xsv_adopt_application_ref_v2`, `xsv_client_ref_state_v2` and
`xsv_next_event_origin_v2` with `dlsym`/`dladdr`, hashes and inspects the
actual loaded ELF object, and verifies that the installed `xserver-abi`
package owns both the loaded library and public header. The preset and loaded
paths, SHA-256 digests, build IDs and package ownership are all part of the
evidence and must agree.

Every non-test KMS flip outcome exposes `release_fd`: the bridge owns and
closes it on both success and failure, records whether the kernel supplied an
out-fence fd, and counts the process's open descriptors before and after each
flip. The validator rejects any frame that grows the descriptor count,
forgets to close a received out-fence fd, or reports out-fence support
without matching receive and close counts. The fixture also runs a 64-frame
bridge self-test with real descriptors that proves the release-fd ownership
path closes every fd and keeps the descriptor count flat even when a driver
does not expose the `OUT_FENCE_PTR` property; the live evidence discloses
`out_fence_supported` truthfully and, when supported, every flip's received
and closed out-fence counts.

The applications are real GTK3 `GtkTextView` editors built by this directory
(`editor.c`). Each supervised startup has a fixture-only startup identifier
(`fixture-startup-A1`, `fixture-startup-B1`, `fixture-startup-A2`), its
process identity, authenticated peer, endpoint and connection reference.
These identifiers are fixture-only: they do not claim a Session `launch_id`
and do not require `GetLaunch`.

## Flow

1. Application A opens on the authenticated X11 entry. The host adopts the
   connection, observes ref state `AGAIN` before X11 Setup and `OK` after
   Setup, records the origin of its surface upsert, types `alpha origin`,
   confirms the text arrived and requires a presented frame after input.
2. Application B opens on the same entry, gets its own connection reference,
   types `bravo origin`, confirms arrival and a presented frame.
3. A is closed and reaped. Its reference becomes `STALE`; the historical
   surface-destroy origin still names A's creator reference; B remains `OK`.
4. A restarts through the same display/xauth entry as fixture startup A2.
   Its connection reference differs from A1's, the old reference stays
   `STALE`, its window generation differs, it types `charlie origin`, and a
   new frame is presented with A2's origin.
5. B's reference, window XID/generation, frame owner and text remain
   unchanged across A's close and restart.

The legacy `xsv_inject_input` entry is used only for the `XSV_INPUT_ACTIVATE`
seat-control request; every key and pointer event comes from the evdev
acquisition path and is counted as a host-input record. Any legacy injected
input event makes the evidence invalid.
GTK accessibility is disabled in the child environment so each application
uses one X11 connection.

## Build

The makefile passes the checkout revision as `ORIGIN_HOST_FIXTURE_REVISION`
and marks it `-dirty` when the fixture directory has local changes. The editor
needs the GTK3 development files (`pkg-config gtk+-3.0`); the host needs the
installed xserver-abi header and library plus libdrm and the reusable KMS
authority from `verification/x11-modern-gpu-host`. Rebuild after every package
change so the binary never predates the installed header or library:

```sh
cd verification/x11-modern-origin-host
make clean && make
./origin-host --self-test-negatives
```

`--self-test-negatives` runs without an X instance and checks the evidence
validator: a positive control must pass, while missing deployment identity,
a non-socket/display-only endpoint, wire-probe/synthetic/screenshot-only
runs, different instance generations, missing Setup states, duplicate
connection references or process ids, startup identifiers claiming a Session
`launch_id` or requiring `GetLaunch`, wrong surface/frame/destroy origins,
missing presentation or input arrival, identical text, old reference not
stale, reused window generation, forged restart identity, changed B
attribution, missing origin records, injected/synthetic input provenance,
missing evdev or host-input records, missing KMS output authority, failed or
incomplete flip authority and lease-only presentation must all be rejected.
The original-based input negatives cover count-only input, missing grant,
evdev, submit or arrival originals, mismatched arrival or evdev linkage,
uncovered submit devices, missing `uinput` provenance, wrong target
connection reference, a motion submit matched to a button arrival, duplicate
arrival consumption, duplicate stored arrival sequences and
direct-inject-only input. The output negatives reject an enabled out-fence
with missing receive/close counts, an unclosed out-fence fd and
descriptor-count growth. The identity negatives reject a loaded object path,
SHA-256 or build ID that differs from the package-owned preset object, a
missing loaded entry, a non-owned package file, a preset mismatch and a
complete flag without matching loaded-object fields.
It also checks
the X11 endpoint handling: an occupied socket must fail `bind` and stay
untouched (same inode, still accepting), and cleanup must remove only the
socket this process bound.

## Run

The fixture needs a writable `/tmp/.X11-unix`, a free display number
(default `:77`). It never unlinks an existing endpoint before binding: if the
display socket already exists the host fails with `already in use` and leaves
the existing entry intact. A stale socket from an earlier crash must be
removed by the operator before rerunning. Cleanup only unlinks the socket
path when its device and inode still match the socket it bound.

The live run also needs `/dev/uinput` and a DRM primary card (default
`/dev/dri/card0`) that can perform a full-mode atomic page flip. Those nodes
are normally root-only, so run the live fixture with the privilege that owns
them; missing input or output access fails the run instead of recording
evidence.

```sh
./origin-host --workdir /tmp/origin-host-fixture --display :77 \
  --record /tmp/origin-host-fixture/evidence.jsonl --card /dev/dri/card0
```

Options:

- `--workdir DIR`: directory for the xauth file and application logs; default
  `/tmp/origin-host-fixture`.
- `--display :N`: display number used for the X11 socket entry and the
  `DISPLAY` environment of the editors; default `:77`.
- `--editor PATH`: path to the real X11 editor binary; defaults to `editor`
  next to the `origin-host` executable.
- `--record PATH`: write JSON-lines evidence to PATH as well as printing
  `EVIDENCE` lines on stdout.
- `--card PATH`: DRM primary card used for physical presentation; default
  `/dev/dri/card0`.
- `--self-test-negatives`: run only the validator and endpoint negatives.

Exit status is `0` when the fixture and evidence validator pass, `1` on a
failed assertion or incomplete evidence, and `2` on a usage error.

## Evidence format

Each evidence line is a JSON object prefixed with `EVIDENCE ` on stdout (and
written verbatim to `--record`):

- `deployment_identity`: installed package name/version/architecture, library
  and public-header paths/sizes/SHA-256 digests, ELF build ID, absent
  `DT_SONAME` and fixture revision; the preset and actually loaded object
  paths/SHA-256/build IDs, the three loaded ABI entry symbols, package
  ownership of the loaded library and header, and the consistency flag; all
  must agree.
- `endpoint`: `endpoint_kind` `x11_socket`, socket path, display, non-reversible
  xauth cookie fingerprint, xauth path and `MIT-MAGIC-COOKIE-1` Setup
  authentication.
- `input_source`: real evdev acquisition devices (keyboard and pointer event
  nodes), the `/dev/uinput` path and the `linux_evdev_host_input_v2` source
  kind with `uinput` provenance.
- `input_grant`, `input_evdev`, `input_host_submit`, `input_app_arrival` and
  `input_chain`: addressable per-item originals. Grants name the device,
  event node and `uinput` provenance; evdev records every raw input event
  with its sequence; submits carry the evdev sequence range, kind, device,
  coordinates/detail and target role/pid/connection reference; arrivals are
  the key, pointer-button and pointer-motion events parsed from the real
  application logs, including root coordinates; chains link a submit to its
  uniquely consumed, semantically matching arrival.
- `output_path`: KMS output card, mode dimensions and output generation used
  for physical scanout.
- `output_authority`: one record per physically presented frame, with the
  KMS output id/generation, accepted commit sequence, `flip_result` 1,
  vblank sequence, monotonic timestamp and the frame source key (token,
  digest, owner ref, window generation, instance/object/frame sequence),
  plus `out_fence_supported`, `out_fence_requested`,
  `out_fence_fd_received`, `out_fence_fd_closed` and the process descriptor
  counts before/after that flip.
- `origin_dequeue`: one record per event taken through
  `xsv_next_event_origin_v2`, with tag, sequence, object/frame fields, XID,
  payload size and the fixed `window_generation`, `window_owner_ref` and
  `request_client_ref`; frames also record `presented`.
- `instance`: ABI v1/v2 versions (1 and 2), `enabled_profiles` `0x49`,
  instance generation and X11 entry kind.
- `connection`: one record per supervised startup (`app-A`, `app-B`,
  `app-A-restart`) with fixture-only startup identifier, pid, adopted fd,
  authenticated flag, instance generation, connection reference, pre-Setup
  and active ref states, window XID/generation, surface/frame/destroy origin
  fields, presented frame token/digest/dimensions, and application-visible
  text, plus the host-input and evdev event counts and the matched output
  authority fields for that connection's frame.
- `restart`: same-entry flag, old ref stale, new ref differs, old ref
  rejected for the new window, and old/new refs and window generations.
- `application_operations`: count of real host-input operations and
  `wire_probe_only`/`synthetic_events`/`screenshot_only`/`display_only`
  flags, all false.
- `origin_host_evidence`: combined evidence object; `summary` carries the
  final `complete` and `same_instance` flags.

## Missing-evidence rules

The validator is the single gate and rejects the run unless all of the
following are present:

- complete deployment identity from the installed package/library/header;
  the actual loaded object for all three ABI entries must match the
  package-owned preset path, SHA-256 and build ID;
- an `x11_socket` endpoint with display, cookie fingerprint and xauth;
- ABI v1/v2 versions 1/2, enabled profile mask `0x49`, nonzero instance
  generation and the same generation on all three connections;
- three valid, authenticated, distinct-pid, distinct-ref connections, each
  with a fixture-only startup identifier, pre-Setup state `AGAIN`, active
  state `OK`, a mapped window and nonempty visible text;
- surface-upsert, frame and (for the closed A) surface-destroy origins whose
  owner is the connection reference, whose request reference is zero, and
  whose window generation matches the connection;
- a presented frame after input with a nonzero pixel digest and nonzero
  dimensions, plus real key/changed events and matching visible text, and a
  matched KMS output authority record with successful non-test flip, commit
  sequence, vblank sequence and monotonic time for the same frame token,
  digest, owner, window generation and instance generation;
- real input provenance: evdev raw/key/pointer events, host-input records,
  two granted devices, nonempty device names, source kind
  `linux_evdev_host_input_v2`, `uinput` provenance and zero legacy injected
  input events; complete per-item grant, evdev, submit and target-arrival
  originals must exist, every submit must link to a matching evdev sample
  and a semantically matching target arrival,
  the target connection/pid/ref must agree, no arrival may be consumed twice,
  and the matched and unique chain counts must be equal;
- real output provenance: `drm_kms_atomic_page_flip` path, card, nonempty
  output id/generation, authority records and presented frames, with zero
  lease-only frames; zero descriptor leaks, nonzero initial/last descriptor
  counts, and, when the output reports out-fence support, at least three
  frames with every received out-fence fd closed;
- A closed with a `STALE` reference and a destroy origin owned by A, then A
  restarted through the same entry with a new reference, a distinct window
  generation and a `STALE` old reference;
- B's reference, window XID/generation, frame owner and text unchanged across
  A's close and restart;
- at least three surface-upsert records, three frame records, one destroy
  record and one origin dequeue record, with all rejection flags false.

The fixture path substitutes the dual-application result for the consumer-side
TC-R8 Wayland comparison; it does not claim TC-R8 passed. A single
application, synthetic events, `DISPLAY` alone, a screenshot or an installed
ABI v2 library without this evidence does not sign off the criterion.
