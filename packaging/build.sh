#!/usr/bin/env bash
# Builds the Linux packages into target/packages:
#
#   packaging/build.sh                 all of them
#   packaging/build.sh deb rpm         only these; also: appimage
#
# Everything happens in a container with an old glibc, since a binary only runs on systems whose
# glibc is at least as new as the one it was built with. Needs podman or docker, and the network.
#
# MAINTAINER="Name <email>" sets who the packages say maintains them, instead of the author in
# Cargo.toml. To sign the packages, run packaging/sign.sh afterwards.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
formats=("$@")
[[ $# -gt 0 ]] || formats=(deb rpm appimage)
for format in "${formats[@]}"; do
    case $format in
        deb | rpm | appimage) ;;
        *) echo "unknown format: $format (deb, rpm or appimage)" >&2; exit 2 ;;
    esac
done
[[ $(uname -m) == x86_64 ]] || { echo "only x86_64 is supported" >&2; exit 1; }

engine=${CONTAINER_ENGINE:-$(command -v podman || command -v docker)} \
    || { echo "podman or docker is needed" >&2; exit 1; }
image=whatever-monitor-packaging
out=$root/target/packages
# Apart from target/release, whose artifacts belong to the toolchain of this machine.
cache=$root/target/packaging
mkdir -p "$out" "$cache"

"$engine" build -t "$image" -f "$root/packaging/Containerfile" "$root/packaging"

# Rootless podman maps root to the user already; docker needs to be told whose files these are.
user=()
[[ $(basename "$engine") == podman ]] || user=(--user "$(id -u):$(id -g)")

# No SELinux relabeling: it would change the labels of the whole repository.
"$engine" run --rm --security-opt label=disable "${user[@]}" \
    -v "$root:/src:ro" -v "$cache:/cache" -v "$out:/out" \
    -e MAINTAINER="${MAINTAINER:-}" \
    "$image" /src/packaging/package.sh "${formats[@]}"

ls -lh "$out"
