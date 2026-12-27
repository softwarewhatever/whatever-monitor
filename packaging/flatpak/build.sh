#!/usr/bin/env bash
# Builds the Flatpak into target/packages:
#
#   packaging/flatpak/build.sh             only the file
#   packaging/flatpak/build.sh --install   also installs it for this user
#
# Needs cargo, the network, and these, which it does not install by itself:
#
#   flatpak install --user flathub org.flatpak.Builder org.freedesktop.Platform//26.08 \
#       org.freedesktop.Sdk//26.08 org.freedesktop.Sdk.Extension.rust-stable//26.08
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
id=io.github.softwarewhatever.whatever-monitor
work=$root/target/flatpak
out=$root/target/packages
install=()
case ${1:-} in
    '') ;;
    --install) install=(--install) ;;
    *) echo "unknown option: $1 (only --install)" >&2; exit 2 ;;
esac
mkdir -p "$work" "$out"
cd "$root"

# The build has no network, so the crates have to be there before.
cargo vendor --locked --versioned-dirs "$work/vendor" > "$work/vendor.toml" 2> "$work/vendor.log" \
    || { cat "$work/vendor.log" >&2; exit 1; }
# In the build they are in a folder next to the sources.
sed "s|^directory = .*|directory = \"vendor\"|" "$work/vendor.toml" > "$work/cargo-config.toml"

flatpak run org.flatpak.Builder --user --force-clean --disable-rofiles-fuse \
    --state-dir="$work/state" --repo="$work/repo" "${install[@]}" \
    "$work/build" "packaging/flatpak/$id.yml"

version=$(cargo metadata --format-version 1 --no-deps --locked \
    | jq -er '.packages[] | select(.name == "whatever-monitor") | .version')
bundle=$out/whatever-monitor-$version-$(uname -m).flatpak
flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    "$work/repo" "$bundle" "$id"
ls -lh "$bundle"
