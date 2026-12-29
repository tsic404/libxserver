# Release package

`PKGBUILD` in the repository root builds the `xserver-abi` package with
`makepkg`; `scripts/build-package.sh` builds one package with a signed
provenance record, and `scripts/build-signed-repo.sh` publishes the archives as
a signed repository. The package installs one shared library and the public C
ABI headers:

- `/usr/lib/libxserver.so`
- `/usr/include/libxserver/libxserver.h`

The library is installed under its link name and has no `DT_SONAME`; the
package adds no versioned filename or symlink. The ABI major is reported at run
time by `xsv_abi_version()` (always 1) and `xsv_abi_version_v2()` (2). No
service, generator or configuration is shipped; a host embeds the library
directly.

## Version and identity

`crates/xserver-abi/Cargo.toml` is the single source of the crate version, and
`PKGBUILD` must repeat it in `pkgver`: `prepare()` fails with both values when
they disagree. The package identity is `xserver-abi`; `0.2.0-1` upgrades
`0.1.0-1` in place, with `pkgrel` used only for packaging revisions.

## Build and sign

The release key is provided only through the environment. `GNUPGHOME` points
at a keyring that holds the private half (CI secret), and
`PACKAGE_SIGNING_KEY` names it. Set the variables before invoking anything:
assigning them on the same command line as an expansion like
`--key "$PACKAGE_SIGNING_KEY"` passes the caller's previous value, not the one
being assigned.

```sh
export PACKAGE_SIGNING_KEY=<full fingerprint>
export GNUPGHOME=/run/secrets/xserver-abi-gnupg
scripts/build-package.sh
# xserver-abi-0.2.0-1-x86_64.pkg.tar.zst (+ .sig, + .provenance(.sig))
```

`build-package.sh` requires a clean candidate checkout (otherwise it stops),
builds in a fresh private directory (`PKGDEST`, `BUILDDIR` and
`CARGO_TARGET_DIR` all point into it, and `PKGBUILD` uses the same
`CARGO_TARGET_DIR` in `build()` and `package()`), and checks with
`makepkg --packagelist` that this run produced the one archive it signs. A
pre-existing archive, an inherited `PKGDEST`, or a stale library in the
checkout's `target/` therefore cannot stand in for this build. It records
what the archive was built from:

- package name, version, architecture and archive SHA-256;
- `source_commit` (`git rev-parse HEAD`) and `source_tree=clean`;
- `packaging_revision` (SHA-256 of `PKGBUILD`) and `cargo_lock_sha256`;
- `build_inputs` (the `cargo build` line of `build()`, which must be the
  approved `cargo build --release --offline --locked -p "$pkgname"`);
- `overlay=none`.

The provenance record is detached-signed with the same key. The archive,
signature, provenance and provenance signature travel together.

## Signed repository

`scripts/build-signed-repo.sh` verifies every input before publishing
anything:

- each archive and provenance record has a valid detached signature whose
  GnuPG status has exactly one `VALIDSIG` and no bad status (`BADSIG`,
  `ERRSIG`, `EXPSIG`, `EXPKEYSIG`, `REVKEYSIG`, `NO_PUBKEY`); a GnuPG exit
  status of 0 for an expired or revoked key does not pass, and a second
  signature packet in the same file is rejected rather than ignored;
- each signature's primary key equals the authorized `PACKAGE_SIGNING_KEY`
  (packages signed by any other key are rejected); the actual signing subkey
  and primary fingerprints are recorded per package;
- the provenance identity and archive digest match the archive, and its
  `build_inputs` is the approved command;
- the candidate's recorded source revision equals the publishing checkout's
  `HEAD` (or `PACKAGE_CANDIDATE_SOURCE` when publishing from another tree);
- the overlay and source fields are consistent: a candidate has
  `overlay=none` and `packaging_revision`, the base has `source_commit` and
  `base_source_commit` both equal to `0d04c5b…`, `overlay=packaging-only` and
  version `0.1.0-1`; either field naming any other commit is rejected.

The new database and metadata are then signed, both signatures are verified
against the authorized primary key, and only after that is the previous
repository moved aside and the new directory published. A verification
failure leaves the previous repository untouched; if the final move fails or
is interrupted after the old directory was moved, the trap restores the old
repository at `$repo_dir`, so the published path and its archives stay
readable. A missing input, bad signature, unauthorized signer or bad
provenance likewise leaves the previous repository and archives untouched.

```sh
export PACKAGE_SIGNING_KEY=<full fingerprint>
export GNUPGHOME=/run/secrets/xserver-abi-gnupg
scripts/build-signed-repo.sh \
  xserver-abi-0.2.0-1-x86_64.pkg.tar.zst \
  /tmp/libxserver-0.1.0/xserver-abi-0.1.0-1-x86_64.pkg.tar.zst
# target/repo/: luwe.db.tar.gz(.sig), luwe.files.tar.gz(.sig),
#              release-metadata.txt(.sig), both signed archives + provenance
```

`release-metadata.txt` records the repository name, the authorized primary
fingerprint, the fixture path and candidate revision, and per archive: version,
architecture, archive and provenance digests, signer primary and subkey
fingerprints, `source_commit`, `source_tree`, `packaging_revision`,
`cargo_lock_sha256`, `overlay` and, for the base, `base_source_commit`; plus
the database digest and signature. It is itself detached-signed.

`pacman` keeps one database entry per package name, so the database advertises
the highest version; the recorded base archive stays in the directory for the
documented upgrade and rollback commands.

The publication key and repository location are the project owner's decision
and are not defined in this repository yet. Until an official key is provided,
a throwaway test key exercises the mechanism; such a package is not officially
signed and cannot be used as D evidence for the official release.

## Client bootstrap and pre-install verification

The verification steps below start from an empty ordinary GnuPG keyring; the
`pacman-key` keyring is separate and is not used by `gpg --verify`. Run them
from the published repository directory so every later install command names a
file that passed these checks:

```sh
cd <published repository directory>
export GNUPGHOME=$(mktemp -d)     # empty ordinary keyring
gpg --import release-key.asc
fpr=<announced full fingerprint>
gpg --with-colons --list-keys "$fpr" |
    awk -F: '$1 == "fpr" { print $10; exit }'
# Must equal $fpr; stop otherwise. Importing a file only proves that file
# contains the key; the per-artifact check below proves which key signed.
```

`gpg` exits 0 for an expired or revoked key, so read its status instead of the
exit code, require exactly one signature, and compare the actual signing
primary key with `$fpr`:

```sh
verify() {
    file=$1
    status=$(gpg --status-fd 1 --verify "$file.sig" "$file" 2>/dev/null) || {
        echo "gpg failed for $file" >&2
        return 1
    }
    [ "$(printf '%s\n' "$status" | grep -c '^\[GNUPG:\] VALIDSIG')" -eq 1 ] || {
        echo "$file does not carry exactly one valid signature" >&2
        return 1
    }
    if printf '%s\n' "$status" |
        grep -qE '^\[GNUPG:\] (BADSIG|ERRSIG|EXPSIG|EXPKEYSIG|REVKEYSIG|NO_PUBKEY)'; then
        echo "$file has a failed, expired or revoked signature" >&2
        return 1
    fi
    signer=$(printf '%s\n' "$status" | awk '
        /^\[GNUPG:\] VALIDSIG / { print ($12 != "") ? $12 : $3 }')
    [ "$signer" = "$fpr" ] || {
        echo "$file is signed by $signer, not $fpr" >&2
        return 1
    }
    printf 'VALIDSIG %s %s\n' "$signer" "$file"
}

for f in release-metadata.txt luwe.db.tar.gz \
         xserver-abi-0.2.0-1-x86_64.pkg.tar.zst \
         xserver-abi-0.1.0-1-x86_64.pkg.tar.zst; do
    verify "$f" || exit 1
done
```

Then require the signed metadata to name the candidate archive, the base
archive and the database, each with exactly one digest, and compare those
files. A manifest that omits any of them fails here even when the directory
still holds another archive signed with the same key; only the files named by
the signed metadata are used for install, upgrade and rollback:

```sh
expected=$(awk -F= '
    $1 == "archive" { name = $2 }
    $1 == "archive_sha256" { print $2 "  " name }
    $1 == "database" { name = $2 }
    $1 == "database_sha256" { print $2 "  " name }
' release-metadata.txt) || exit 1

check_digest() {
    name=$1
    matches=$(printf '%s\n' "$expected" | awk -v n="$name" '$2 == n')
    [ "$(printf '%s\n' "$matches" | grep -c .)" -eq 1 ] || {
        echo "signed metadata does not list exactly one digest for $name" >&2
        return 1
    }
    printf '%s\n' "$matches" | sha256sum -c - || return 1
}

for name in xserver-abi-0.2.0-1-x86_64.pkg.tar.zst \
            xserver-abi-0.1.0-1-x86_64.pkg.tar.zst luwe.db.tar.gz; do
    check_digest "$name" || exit 1
done
[ "$(sed -n 's/^signing_key=//p' release-metadata.txt)" = "$fpr" ] || exit 1
for signer in $(sed -n 's/^signer_fingerprint=//p' release-metadata.txt); do
    [ "$signer" = "$fpr" ] || exit 1
done
```

Only after those checks pass, trust the key for `pacman` and install:

```sh
pacman-key --init
pacman-key --add release-key.asc
pacman-key --lsign-key "$fpr"
# /etc/pacman.conf
# [luwe]
# SigLevel = Required DatabaseRequired
# Server = file:///srv/luwe/repo
# (global) LocalFileSigLevel = Required
pacman -Sy
pacman -S luwe/xserver-abi
```

## Install, upgrade and roll back

The commands below run in the published repository directory, so each archive
names the exact file that passed the signature and digest checks above.

```sh
repo=<published repository directory>
sudo pacman -U "$repo/xserver-abi-0.2.0-1-x86_64.pkg.tar.zst"
pacman -Qi xserver-abi          # Version  0.2.0-1
pacman -Qip "$repo/xserver-abi-0.2.0-1-x86_64.pkg.tar.zst"
pacman -Ql xserver-abi          # /usr/lib/libxserver.so, /usr/include/libxserver/libxserver.h
```

Both versions install the same two paths, so the upgrade replaces the library
and header in place:

```sh
sudo pacman -U "$repo/xserver-abi-0.1.0-1-x86_64.pkg.tar.zst"
sudo pacman -U "$repo/xserver-abi-0.2.0-1-x86_64.pkg.tar.zst"
pacman -Qi xserver-abi          # Version  0.2.0-1
```

`pacman -U` re-installs the older archive over the newer one and reports the
downgrade; no flag is required:

```sh
sudo pacman -U "$repo/xserver-abi-0.1.0-1-x86_64.pkg.tar.zst"
pacman -Qi xserver-abi          # Version  0.1.0-1
```

## Compatibility base: 0.1.0 from `0d04c5b`

`0d04c5b51538dd63573d8fbc1152f6760f3d34db` has no packaging configuration. Its
package is produced by placing the repository's root `PKGBUILD` into that
checkout with only the `pkgver` line changed to `0.1.0`; `build-package.sh
--base` refuses any other change, refuses a `PKGBUILD` that differs from the
root recipe in anything but `pkgver`, and refuses a recipe whose `build()`
command differs from the approved one. The product code is therefore exactly
`0d04c5b` and the package identity is `xserver-abi 0.1.0-1`:

```sh
git worktree add --detach /tmp/libxserver-0.1.0 0d04c5b51538dd63573d8fbc1152f6760f3d34db
install -Dm644 PKGBUILD /tmp/libxserver-0.1.0/PKGBUILD
sed -i 's/^pkgver=0.2.0$/pkgver=0.1.0/' /tmp/libxserver-0.1.0/PKGBUILD
git -C /tmp/libxserver-0.1.0 status --short   # ?? PKGBUILD only
scripts/build-package.sh --base --checkout /tmp/libxserver-0.1.0
# /tmp/libxserver-0.1.0/xserver-abi-0.1.0-1-x86_64.pkg.tar.zst
# (+ .sig, + .provenance recording source_commit=0d04c5b…, overlay=packaging-only,
#    build_inputs=the approved cargo build, packaging_revision of the overlay)
```

No product file is added, removed or changed: `git status --short` in that
worktree lists an untracked root `PKGBUILD` alone, and the library and header
in the package come from that commit's sources.

## D fixture

`verification/x11-modern-d-host/` is the standalone C host for the modern-profile
D checks. It is not part of the package and links only the installed library
and headers. Rebuild it after each package change:

```sh
cd verification/x11-modern-d-host
make clean && make v1 v2
./v1          # candidate: v1 checks plus presence of v2 entries/BIG-REQUESTS
./v2          # candidate: fixed v2 config, profile discovery, XWM stop
# base or after rollback:
make clean && make v1 && ./v1 --rollback
```

`v2` uses a fresh OS-provided 32-byte cookie per instance (never printed) and
treats only an absent GetProperty reply as a deleted property. Its
`--first-cookie-id` mode creates one instance and prints a non-reversible
fingerprint of that cookie, so two independent starts can be compared without
revealing cookie bytes. Negative checks that must fail (`./v1 --rollback`
against a stub that still exports a v2 symbol; `./v2
--negative-live-exit-check` with a present zero-item `_NET_CLIENT_LIST`) are
documented in the fixture's `README.md`.

`verification/x11-modern-gpu-host/` is the standalone bare DRM/KMS GPU host
for the X03 library-side D/U evidence. It links the same installed
`/usr/lib/libxserver.so` and public header, opens and passes the authorized
render node to `xsv_create_gpu_v2`, consumes `BUFFER` snapshots after waiting
on their acquire sync_file, imports them through `drmModeAddFB2` and atomic
page flip, and records C-X03-EVIDENCE output authority separately from
logical Complete. Build with `make`, run `./gpu-host --self-test-negatives`
without a GPU, then run the KMS scenarios with device permission. Its JSON
lines record the installed package/library/header identity (version, digests,
ELF build ID and absent `DT_SONAME`), render/output generations, flips,
vblanks and reader settlement; see
[`verification/x11-modern-gpu-host/README.md`](../verification/x11-modern-gpu-host/README.md)
for the D/U procedure and missing-evidence rules.

`verification/x11-modern-x07-host/` is the standalone host for the X07
library-side U evidence. It creates one ABI v2 instance with
`xsv_create_v2`/`xsv_config_v2` and profile mask `core_modern |
present_software` (`0x9`), exposes an authenticated X11 socket entry, drives
two real GTK3 `GtkTextView` editors through local `CLIPBOARD` and `PRIMARY`
copy/paste, closes the source and verifies the target pastes only the new
source content. It records the installed deployment identity, the
correspondence of both authenticated connections to the same instance and
both-side visible text; bitmask/quota/event checks remain T/D in
`crates/acceptance`. Build with `make`, run `./x07-host --self-test-negatives`
for the validator negatives, then run `./x07-host --record PATH` on a host
with a free X display number. Negative runs (Seatloom-only endpoint, wire
probe instead of application operations, clients on different instances or
missing evidence) must be rejected; see
[`verification/x11-modern-x07-host/README.md`](../verification/x11-modern-x07-host/README.md).

`verification/x11-modern-origin-host/` is the standalone host for the
TC-V2-ORIGIN D/U evidence chain. It creates one ABI v2 instance with profile
mask `core_modern | present_software | xi2_modern` (`0x49`), exposes an
authenticated X11 socket entry, adopts application connections with
`xsv_adopt_application_ref_v2`, queries them with `xsv_client_ref_state_v2`,
and takes every event through `xsv_next_event_origin_v2`. Input arrives
through Linux evdev nodes created with `/dev/uinput` and is submitted with
`xsv_submit_host_input_v2`; frames are presented on the real DRM/KMS scanout
with a non-test atomic page flip and flip-complete receipt. Two real GTK3
editors type distinct self-built text, confirm arrival and presented frames,
then one closes and restarts through the same entry while the other
application's attribution stays unchanged. Fixture startup identifiers are
fixture-only and never claim a Session `launch_id` or require `GetLaunch`.
Build with `make`, run `./origin-host --self-test-negatives` for validator
negatives, then run `./origin-host --record PATH --card PATH` on a host with
a free X display number, `/dev/uinput` and a DRM primary card; see
[`verification/x11-modern-origin-host/README.md`](../verification/x11-modern-origin-host/README.md).

## Evidence boundary

This document defines how the package is built, signed, published, installed,
upgraded and rolled back. The modern-profile D-row acceptance runs from an
official Arch Linux `x86_64` environment with the provisioned keyring, records
the signatures and fingerprints, package digests, provenance and metadata,
library identity, the discovered profile set, endpoint authentication and the
orderly XWM stop, and performs the rollback. That evidence is recorded by
independent QA from these artifacts, not by this package.
