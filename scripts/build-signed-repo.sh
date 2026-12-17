#!/usr/bin/env sh
# Builds the signed xserver-abi package repository and its release metadata.
#
# Every input must carry a detached archive signature, a provenance record and
# that record's detached signature.  The authorized release key comes only
# from the environment: PACKAGE_SIGNING_KEY names it and GNUPGHOME holds the
# private half.  No key material is read from, or written to, this repository.
#
# Usage: scripts/build-signed-repo.sh PACKAGE...
#
# Each package's signature is checked against the authorized primary key and
# the actual signer fingerprints are recorded.  The input is validated in
# full, the new database is signed and verified before publishing, and a
# failed or interrupted swap restores the previous repository and archives.
set -eu
cd "$(dirname "$0")/.."

key=${PACKAGE_SIGNING_KEY:?set PACKAGE_SIGNING_KEY to the release signing key}
repo_name=${PACKAGE_REPO_NAME:-luwe}
repo_dir=${PACKAGE_REPO_DIR:-target/repo}
base_source=0d04c5b51538dd63573d8fbc1152f6760f3d34db
approved_inputs='cargo build --release --offline --locked -p "$pkgname"'
[ "$#" -gt 0 ] || {
    echo "build-signed-repo: pass the signed packages to publish" >&2
    exit 2
}

primary_fingerprint() {
    gpg --batch --with-colons --list-keys "$1" 2>/dev/null |
        awk -F: '$1 == "fpr" { print $10; exit }'
}

# Prints "signing-key-fpr primary-key-fpr" for a signature gpg accepts.
# GnuPG reports expired or revoked keys with exit status 0, so the status
# lines decide: exactly one VALIDSIG is required, every bad status rejects.
# Requiring a single signature means a valid authorized signature cannot be
# combined with an earlier or later signature from another key.
signature_identity() {
    status=$1
    data=$2
    sig=$3
    gpg --batch --status-fd 1 --verify "$sig" "$data" > "$status" 2>/dev/null || return 1
    awk '
        $1 == "[GNUPG:]" && $2 == "VALIDSIG" {
            signing = $3
            primary = ($12 != "") ? $12 : $3
            valid++
        }
        $1 == "[GNUPG:]" && ($2 == "BADSIG" || $2 == "ERRSIG" || $2 == "EXPSIG" ||
                             $2 == "EXPKEYSIG" || $2 == "REVKEYSIG" ||
                             $2 == "NO_PUBKEY") {
            bad = 1
        }
        END {
            if (valid != 1 || bad) exit 1
            print signing, primary
        }' "$status"
}

provenance_field() {
    sed -n "s/^$2=//p" "$1" | head -n 1
}

authorized=$(primary_fingerprint "$key")
[ -n "$authorized" ] || {
    echo "build-signed-repo: signing key $key is not in this keyring" >&2
    exit 1
}
authorized=$(printf '%s' "$authorized" | tr 'a-f' 'A-F')
candidate_source=${PACKAGE_CANDIDATE_SOURCE:-$(git rev-parse HEAD 2>/dev/null || true)}
printf '%s' "$candidate_source" | grep -Eq '^[0-9a-f]{40}$' || {
    echo "build-signed-repo: set PACKAGE_CANDIDATE_SOURCE or run from the candidate checkout" >&2
    exit 1
}

for input in "$@"; do
    case "$(realpath "$input")" in
        "$(realpath -m "$repo_dir")"/*)
            echo "build-signed-repo: refusing input inside the output repository: $input" >&2
            exit 1
            ;;
    esac
done

tmp="$repo_dir.tmp.$$"
old="$repo_dir.old"
status_dir="$tmp.status"
# A swap that started but never finished is rolled back here, so an
# interrupted or failed publish cannot leave the published path empty.
cleanup() {
    rc=$?
    rm -rf "$tmp" "$status_dir"
    if [ -e "$old" ] && [ ! -e "$repo_dir" ]; then
        mv "$old" "$repo_dir"
    fi
    exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir -p "$tmp" "$status_dir"
records="$tmp/packages.txt"
: > "$records"

for input in "$@"; do
    [ -f "$input" ] || {
        echo "build-signed-repo: no such package: $input" >&2
        exit 1
    }
    for suffix in .sig .provenance .provenance.sig; do
        [ -f "$input$suffix" ] || {
            echo "build-signed-repo: $input$suffix is missing" >&2
            exit 1
        }
    done

    archive_signature=$(signature_identity "$status_dir/archive.status" "$input" "$input.sig") || {
        echo "build-signed-repo: $input has no valid detached signature" >&2
        exit 1
    }
    provenance_signature=$(signature_identity "$status_dir/provenance.status" "$input.provenance" "$input.provenance.sig") || {
        echo "build-signed-repo: $input.provenance has no valid detached signature" >&2
        exit 1
    }

    signer_subkey=${archive_signature% *}
    signer_primary=${archive_signature#* }
    provenance_primary=${provenance_signature#* }
    [ "$(printf '%s' "$signer_primary" | tr 'a-f' 'A-F')" = "$authorized" ] || {
        echo "build-signed-repo: $input is signed by unauthorized key $signer_primary" >&2
        echo "authorized primary key is $authorized" >&2
        exit 1
    }
    [ "$(printf '%s' "$provenance_primary" | tr 'a-f' 'A-F')" = "$authorized" ] || {
        echo "build-signed-repo: $input.provenance is signed by unauthorized key $provenance_primary" >&2
        exit 1
    }

    provenance="$input.provenance"
    package=$(pacman -Qip "$input" | sed -n 's/^Name *: //p')
    version=$(pacman -Qip "$input" | sed -n 's/^Version *: //p')
    architecture=$(pacman -Qip "$input" | sed -n 's/^Architecture *: //p')
    archive_sha=$(sha256sum "$input" | cut -d' ' -f1)
    checksum=$(provenance_field "$provenance" archive_sha256)
    source_commit=$(provenance_field "$provenance" source_commit)
    source_tree=$(provenance_field "$provenance" source_tree)
    packaging_revision=$(provenance_field "$provenance" packaging_revision)
    cargo_lock=$(provenance_field "$provenance" cargo_lock_sha256)
    overlay=$(provenance_field "$provenance" overlay)
    base_commit=$(provenance_field "$provenance" base_source_commit)

    [ "$(provenance_field "$provenance" package)" = "$package" ] &&
        [ "$(provenance_field "$provenance" version)" = "$version" ] &&
        [ "$(provenance_field "$provenance" architecture)" = "$architecture" ] || {
        echo "build-signed-repo: $provenance does not describe $input" >&2
        exit 1
    }
    [ "$checksum" = "$archive_sha" ] || {
        echo "build-signed-repo: $provenance records a different archive digest" >&2
        exit 1
    }
    printf '%s' "$source_commit" | grep -Eq '^[0-9a-f]{40}$' || {
        echo "build-signed-repo: $provenance has no source revision" >&2
        exit 1
    }
    printf '%s' "$packaging_revision" | grep -Eq '^[0-9a-f]{64}$' || {
        echo "build-signed-repo: $provenance has no packaging revision" >&2
        exit 1
    }
    [ "$(provenance_field "$provenance" build_inputs)" = "$approved_inputs" ] || {
        echo "build-signed-repo: $provenance build inputs are not the approved command" >&2
        exit 1
    }
    case "$overlay:$source_tree" in
        none:clean)
            [ -z "$base_commit" ] || {
                echo "build-signed-repo: $input is a candidate with a base source" >&2
                exit 1
            }
            [ "$(vercmp "$version" 0.1.0)" -gt 0 ] || {
                echo "build-signed-repo: candidate $version is not above 0.1.0" >&2
                exit 1
            }
            [ "$source_commit" = "$candidate_source" ] || {
                echo "build-signed-repo: $input provenance names source $source_commit," >&2
                echo "expected candidate revision $candidate_source" >&2
                exit 1
            }
            ;;
        packaging-only:packaging-overlay)
            # Both revision fields must name the frozen base commit; any
            # other source could not have produced a packaging-only base.
            [ "$source_commit" = "$base_source" ] || {
                echo "build-signed-repo: $input base source is not $base_source" >&2
                exit 1
            }
            [ "$base_commit" = "$base_source" ] || {
                echo "build-signed-repo: $input base_source_commit is $base_commit, not $base_source" >&2
                exit 1
            }
            [ "$(vercmp "$version" 0.1.0-1)" -eq 0 ] || {
                echo "build-signed-repo: base package is $version, not 0.1.0-1" >&2
                exit 1
            }
            ;;
        *)
            echo "build-signed-repo: $input has an unknown overlay/source-tree pair" >&2
            exit 1
            ;;
    esac

    cp "$input" "$input.sig" "$input.provenance" "$input.provenance.sig" "$tmp/"
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
        "$package" "$version" "$architecture" "$(basename "$input")" "$archive_sha" \
        "$signer_subkey" "$signer_primary" "$(basename "$provenance")" \
        "$(sha256sum "$provenance" | cut -d' ' -f1)" "$source_commit" "$source_tree" \
        "$packaging_revision" "$overlay" "$base_commit" >> "$records"
done

[ "$(cut -f13 "$records" | grep -c '^none$')" -ge 1 ] || {
    echo "build-signed-repo: no candidate package (overlay=none) among the inputs" >&2
    exit 1
}

repo-add --sign --key "$key" --include-sigs \
    "$tmp/$repo_name.db.tar.gz" "$tmp"/*.pkg.tar.zst > /dev/null

fixture_revision=$(awk -F'\t' '$13 == "none" { print $10; exit }' "$records")

{
    printf 'repository=%s\n' "$repo_name"
    printf 'signing_key=%s\n' "$authorized"
    printf 'fixture_path=verification/x11-modern-d-host/\n'
    printf 'fixture_revision=%s\n' "$fixture_revision"
    while IFS='	' read -r package version architecture archive archive_sha \
        signer_subkey signer_primary provenance provenance_sha source_commit \
        source_tree packaging_revision overlay base_commit; do
        printf 'package=%s\n' "$package"
        printf 'version=%s\n' "$version"
        printf 'architecture=%s\n' "$architecture"
        printf 'archive=%s\n' "$archive"
        printf 'archive_sha256=%s\n' "$archive_sha"
        printf 'archive_signature=%s.sig\n' "$archive"
        printf 'signer_fingerprint=%s\n' "$signer_primary"
        printf 'signer_subkey_fingerprint=%s\n' "$signer_subkey"
        printf 'provenance=%s\n' "$provenance"
        printf 'provenance_sha256=%s\n' "$provenance_sha"
        printf 'provenance_signature=%s.sig\n' "$provenance"
        printf 'source_commit=%s\n' "$source_commit"
        printf 'source_tree=%s\n' "$source_tree"
        printf 'packaging_revision=%s\n' "$packaging_revision"
        printf 'overlay=%s\n' "$overlay"
        [ -n "$base_commit" ] && printf 'base_source_commit=%s\n' "$base_commit"
    done < "$records"
    printf 'database=%s.db.tar.gz\n' "$repo_name"
    printf 'database_sha256=%s\n' "$(sha256sum "$tmp/$repo_name.db.tar.gz" | cut -d' ' -f1)"
    printf 'database_signature=%s.db.tar.gz.sig\n' "$repo_name"
} > "$tmp/release-metadata.txt"
gpg --batch --detach-sign --local-user "$key" \
    --output "$tmp/release-metadata.txt.sig" "$tmp/release-metadata.txt"
rm -f "$records"

# Verify the newly signed database and metadata before anything is published.
for signed_file in "$repo_name.db.tar.gz" "release-metadata.txt"; do
    identity=$(signature_identity "$status_dir/$signed_file.status" \
        "$tmp/$signed_file" "$tmp/$signed_file.sig") || {
        echo "build-signed-repo: $signed_file has no valid signature" >&2
        exit 1
    }
    primary=${identity#* }
    [ "$(printf '%s' "$primary" | tr 'a-f' 'A-F')" = "$authorized" ] || {
        echo "build-signed-repo: $signed_file is signed by unauthorized key $primary" >&2
        exit 1
    }
done

# Replace the published repository only after every input, the new database
# and its signature verified; if the swap fails, restore the previous one.
if [ -e "$repo_dir" ]; then
    rm -rf "$old"
    mv "$repo_dir" "$old"
fi
if ! mv "$tmp" "$repo_dir"; then
    echo "build-signed-repo: could not publish $repo_dir; restoring the previous repository" >&2
    if [ -e "$old" ] && [ ! -e "$repo_dir" ]; then
        mv "$old" "$repo_dir"
    fi
    exit 1
fi
rm -rf "$old"

cat "$repo_dir/release-metadata.txt"
