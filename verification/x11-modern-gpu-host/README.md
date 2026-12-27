# X03 independent GPU host fixture

Standalone C host for the X03 library-side D/U evidence. It is not part of the
`xserver-abi` package: it links the installed `/usr/lib/libxserver.so`, includes
`/usr/include/libxserver/`, links `libdrm`, and never reads the build tree.

The fixture is a bare DRM/KMS host. It does not use wlroots, Wayland, Seatloom
or Xlib. One authenticated `XSV_CLIENT_APPLICATION` endpoint drives DRI3 and
Present, while an `XSV_CLIENT_XWM` endpoint resolves window requests so the
instance does not re-defer accepted geometry. The fixture opens the authorized
render node itself and passes the descriptor to `xsv_create_gpu_v2` through
`xsv_gpu_config_v2`; the library never scans `/dev/dri`.

For every delivered `BUFFER`, the fixture:

1. validates the complete `xsv_buffer_descriptor_v2` and its fd table;
2. waits on the descriptor's `acquire` sync_file before reading the snapshot;
3. probes the mapped snapshot where a scenario asserts pixels;
4. imports the full snapshot with `drmPrimeFDToHandle` plus
   `drmModeAddFB2`;
5. commits it to the primary plane with an atomic nonblocking page flip,
   optionally runs a live `DRM_MODE_ATOMIC_TEST_ONLY` negative first;
6. waits for the matching `DRM_EVENT_FLIP_COMPLETE` and records its vblank
   sequence and monotonic timestamp. If an accepted commit has no completion
   event within the timeout, the output is frozen: the framebuffer, release
   fence and reader lease stay held and no further commit is accepted until
   the authoritative event arrives or device state is verified and scanout is
   stopped;
7. records `K -> (output_id, output_generation, commit_sequence)` locally, emits
   the output-authority evidence only when every field matches, and returns the
   lease with the scanout completion `OUT_FENCE_PTR` sync_file.

Logical protocol `CompleteNotify`/`IdleNotify` records are emitted separately
with `"physical_presentation": false`. They never confirm a flip.

## Build

The makefile passes the checkout revision as `GPU_HOST_FIXTURE_REVISION` and
marks it `-dirty` when the fixture directory has local changes. Rebuild after
every package change so the binary never predates the installed header or
library:

```sh
cd verification/x11-modern-gpu-host
make clean && make
./gpu-host --self-test-negatives
```

`--self-test-negatives` runs without a GPU. It checks the full evidence
validator: positive control, logical Complete only, missing authority/vblank/
monotonic time, vblank without flip, renderer completion, `TEST_ONLY`, failed
flip, unknown flip result, mismatched output ID/generation/commit/source key,
missing Buffer key, serial-only source and zero output generation. All must
stay `presented=false`.

## Run

KMS mode requires access to a DRM primary card node and a render node. On a
typical desktop that means running from a seat or with sufficient device
permission:

```sh
sudo ./gpu-host \
  --card /dev/dri/card1 \
  --render-node /dev/dri/renderD128 \
  --scenario all \
  --record ./gpu-host-evidence.jsonl
```

Without `--card`/`--render-node`, the fixture discovers the first DRM device
with primary and render nodes and opens its connected output. On a two-device
system the cross-GPU scenario uses the first other DRM device as the source.

Options:

- `--card PATH`: KMS primary node; its connected connector, CRTC and primary
  plane are selected automatically.
- `--render-node PATH`: authorized target render node; its `st_rdev` is
  recorded and checked against `DRI3.Open`.
- `--no-timeline`: create DRI3/Present 1.2 without `present_timeline`, so
  `QueryCapabilities` reports only `Fence=2`.
- `--profiles MASK`: explicit `enabled_profiles` mask; must include
  `core_modern`, `render_argb`, `present_software` and `dri3_dmabuf`.
- `--scenario NAME`: repeatable; one of `all`, `animation`, `resize`,
  `subwindow`, `expose`, `argb`, `fallback`, `uncertain-flip`, `cross-gpu`,
  `revocation`.
- `--record PATH`: write JSON-lines evidence to PATH as well as stdout.
- `--no-test-only`: skip the live `TEST_ONLY` negative commit (the validator's
  synthetic `TEST_ONLY` negative still runs in `--self-test-negatives`).
- `--self-test-negatives`: run only the validator negatives.

Exit status is `0` when every requested scenario passes, `1` on a failed
assertion or broken precondition, and `2` when all executed checks passed but
at least one requested hardware combination lacks evidence (for example no
second DRM device for cross-GPU fallback).

## Scenarios and coverage

- `animation`: four changing GPU frames on one top-level Surface, each with a
  successful physical flip, increasing frame/commit sequence and full-Surface
  damage.
- `resize`: 160x120 to 240x180 configure through the XWM endpoint; the first
  GPU frame after the resize reports full damage and a new Surface size.
- `subwindow`: mapped child window with a red block; mapped snapshot probes
  prove the child is composed into the complete top-level snapshot.
- `expose`: a covered Surface update is recorded as not presented; unmapping
  the cover and presenting again reaches physical scanout.
- `argb`: depth-32 `ARGB8888` GPU buffer imported and flipped through the
  primary plane.
- `fallback`: requests `xsv_buffer_fallback_v2` for a delivered `BUFFER`,
  waits for the resulting full-damage CPU `FRAME`, presents it, settles the
  original token, then resumes native GPU presentation.
- `uncertain-flip`: forces an accepted commit to miss its completion event,
  first by losing the event and then by deferring it past the timeout. The
  lost-event case verifies that the authority record stays `flip_result:
  unknown` with `presented=false`, the framebuffer, release fence and reader
  lease are retained, a following present is blocked without advancing
  `accepted_commit_sequence`, and settlement only happens after device state
  confirms scanout stopped with an out-fence. The deferred-event case
  verifies that an authoritative late completion resolves the commit as a
  success. Normally timed flips still settle.
- `cross-gpu`: sources a dmabuf from a second DRM device. If the target device
  natively imports it, the fixture records that and marks the cross-GPU
  fallback combination as `missing_evidence`: the design requires an actual
  target-import failure plus one observed fallback and recovery, so native
  import is not claimed as fallback proof. If the source request fails with
  an X error, the fixture records that diagnosis, verifies previous content
  and recovery, and similarly marks the fallback sample missing unless a
  fallback `FRAME` was actually observed.
- `revocation`: holds a presented `BUFFER` lease, stops scanout with a
  nonblocking KMS `OUT_FENCE_PTR`, calls `xsv_stop`, checks that returning the
  token with the unsignaled fence is `XSV_V2_STALE`, checks `xsv_destroy` is
  `XSV_BUSY` until the real scanout fence signals, recreates the instance with
  a larger device generation, verifies the old token is `XSV_V2_NOT_FOUND`,
  and presents a new GPU frame on a new output/instance generation.

`--scenario all` includes `cross-gpu`, so a two-device host that only proves
native import exits `2` with `missing_evidence`. Run the individual scenarios
when collecting a subset, and record the exit status and missing-evidence
record in the evidence set.

## Evidence format

The first record is `deployment_identity`: fixture revision, installed
`xserver-abi` package version/architecture, library/header paths, sizes,
SHA-256 digests, ELF build ID, `DT_SONAME` presence/value and `complete`.
`complete` is false if the package is absent, not `x86_64`, the fixed paths do
not match, or `DT_SONAME` is present. Record the signed package archive digest
and signature alongside this JSON; this fixture does not replace the D package
identity check.

Runtime records include:

- `output_setup`: output ID, output generation, card/connector/CRTC/plane and
  mode.
- `identity`: library ABI versions, render node and `st_rdev`, device/output
  generation, driver and non-reversible cookie fingerprint.
- `capability`: enabled profiles, format table, DRI3/Present/SYNC negotiated
  versions and `QueryCapabilities`, `DRI3.Open` `st_rdev` result, depth-32
  visual presence.
- `surface_upsert`, `surface_hide`, `surface_destroy`, `window_request`,
  `covered_update` and `logical_complete` / `logical_idle`.
- `output_authority`: one per accepted page-flip commit. Fields are
  `output_id`, `output_generation`, `accepted_commit_sequence`,
  `flip_result`, `vblank_sequence`, `monotonic_time_ns`, source key `K`
  (`instance_generation`, `object_id`, `object_generation`, `frame_sequence`,
  `present_id`), snapshot key (`instance_generation`, `buffer_id`,
  `buffer_generation`, `token`, `render_device_id`, `device_generation`) and
  the local `mapping` record. `presented` is true only when the validator
  matches every field.
- `flip_uncertain`, `submission_blocked`, `flip_resolved`: accepted commit
  with unknown presentation, the frozen-output commit refusal, and the
  resolution path (late flip event or verified scanout stop).
- `reader_end`: token, source kind, reason (`scanout_replaced`,
  `scanout_stopped`, `scanout_stopped_after_unknown_flip`,
  `unknown_flip_scanout_stopped`, `blocked_until_unknown_resolved`), the
  commit after which the reader ended and the `xsv_buffer_done_v2` status.
- `test_only` / `negative_check`: explicit non-presentation records.
- `summary` and `scenario`: final counts and per-scenario pass/fail/missing
  result.

`xsv_buffer_done_v2` with a retired token returns `XSV_V2_STALE` (`4`) when a
lease outlives its Surface/instance; a normal active return is `0`. The
`reader_end` record preserves that distinction instead of hiding it.

## D and U procedure

Use the official Arch Linux `x86_64` `xserver-abi` clean install, upgrade and
rollback procedure in `docs/packaging.md` first. For the GPU D row, run the
fixture from that same installed deployment:

```sh
make clean && make
sudo ./gpu-host --card <card> --render-node <render-node> \
  --scenario animation --record ./d-animation.jsonl
```

Check the `deployment_identity` record is `complete=true` and matches the
installed package transaction, library/header digests, build ID and absent
`DT_SONAME`. Retain the device/authority evidence, `DRI3.Open` `st_rdev`
match, capability record and at least one successful `output_authority`
record with `reader_end`. D is not proven by package installation, symbol
presence, a single BO size, `TEST_ONLY`, or logical Complete alone.

For U, run all scenarios from the same deployment with the same client/API/
driver versions and retain the full JSON lines, exit status, user-visible
result and any missing-evidence records. A host with physical GPU access but
no target-import failure sample for cross-GPU must keep the cross-GPU fallback
announcement closed and record missing evidence; do not promote native import
to fallback proof.

## Missing hardware

No connected output, no render node, inaccessible card nodes, or a requested
scenario that cannot produce its required sample must emit
`{"kind":"missing_evidence",...}` and exit `2` (or stop with a clear
precondition failure). Do not report a passing run or physical presentation
without the matched flip/vblank authority record.
