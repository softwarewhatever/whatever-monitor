#!/usr/bin/env bash
# Signs the packages that build.sh left in target/packages:
#
#   packaging/sign.sh
#
# The .rpm carries its own signature. A .deb and an AppImage have none that systems check, so
# SHA256SUMS lists every package, and SHA256SUMS.asc signs that list.
#
# It runs outside the build's container, so that no build script ever comes near the key.
# SIGNING_KEY="fingerprint or email" picks a key other than that of the author in Cargo.toml.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
name=whatever-monitor
out=$root/target/packages

metadata=$(cargo metadata --format-version 1 --no-deps --manifest-path "$root/Cargo.toml")
app=".packages[] | select(.name == \"$name\")"
version=$(jq -er "$app | .version" <<< "$metadata")
author=$(jq -er "$app | .authors[0]" <<< "$metadata")
email=${author##*<}
key=${SIGNING_KEY:-${email%>}}

# The fingerprint, since several keys may have the same email.
fingerprints=$(gpg --batch --with-colons --list-secret-keys "$key" 2> /dev/null \
    | awk -F: '$1 == "sec" { primary = 1 } $1 == "fpr" && primary { print $10; primary = 0 }') || true
case $(grep -c . <<< "$fingerprints") in
    1) ;;
    0)
        echo "there is no secret key for $key. To create one, which asks for a passphrase:" >&2
        echo "  gpg --quick-generate-key \"$author\" rsa4096 sign 3y" >&2
        exit 1
        ;;
    *)
        echo "several secret keys match $key. Set SIGNING_KEY to one of:" >&2
        echo "$fingerprints" >&2
        exit 1
        ;;
esac
fingerprint=$fingerprints

# Only this version: older packages may still be there.
shopt -s nullglob
cd "$out"
rpms=("$name-$version"-*.rpm)
packages=("${name}_$version"-*.deb "${rpms[@]}" "$name-$version"-*.AppImage)
[[ ${#packages[@]} -gt 0 ]] || { echo "no packages of $version: run packaging/build.sh" >&2; exit 1; }

public=$name.asc
gpg --batch --yes --armor --output "$public" --export "$fingerprint"

if [[ ${#rpms[@]} -gt 0 ]]; then
    command -v rpmsign > /dev/null \
        || { echo "rpmsign is needed: rpm-sign on Fedora, rpm on Debian" >&2; exit 1; }
    # This changes the file, so it comes before the checksums.
    rpmsign --define "_gpg_name $fingerprint" --resign "${rpms[@]}"
    # Against this key alone, not those that the system trusts.
    keyring=$(mktemp -d)
    trap 'rm -rf "$keyring"' EXIT
    rpmkeys --dbpath "$keyring" --import "$public"
    rpmkeys --dbpath "$keyring" --define "_pkgverify_level all" --checksig "${rpms[@]}"
fi

sha256sum "${packages[@]}" > SHA256SUMS
gpg --batch --yes --armor --local-user "$fingerprint" --output SHA256SUMS.asc --detach-sign SHA256SUMS
gpg --batch --verify SHA256SUMS.asc SHA256SUMS

echo "signed by $fingerprint:"
printf '  %s\n' "${packages[@]}"
