#!/usr/bin/env bash
# Runs inside the Flatpak SDK, in a copy of the repository: builds the app and the agents, and
# installs them into /app. There is no network, so everything is already in place.
set -euo pipefail

name=whatever-monitor
id=$FLATPAK_ID
arch=$(uname -m)
rust=/usr/lib/sdk/rust-stable
# Paths of the build must not end up in panic messages.
export RUSTFLAGS="--remap-path-prefix=$PWD=/$name"

cargo build --release --locked -p "$name"
install -Dm755 "target/release/$name" "/app/bin/$name"

# One of them stands in for the app outside the sandbox, on whatever distribution that is. The app
# installs them on servers too. They are static and have no C code.
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
agent_targets=()
for std in rust-std/*/; do
    target=$(basename "$std")
    agent_targets+=("$target")
    # The SDK cannot be written to, so the target is added to a copy that links to it.
    sysroot=$PWD/sysroot/$target
    mkdir -p "$sysroot/lib/rustlib"
    ln -s "$rust"/lib/*.so "$sysroot/lib/"
    ln -s "$rust/lib/rustlib/$arch-unknown-linux-gnu" "$sysroot/lib/rustlib/"
    ln -s "$PWD/$std/rust-std-$target/lib/rustlib/$target" "$sysroot/lib/rustlib/"
    RUSTFLAGS="$RUSTFLAGS --sysroot=$sysroot" \
        cargo build --release --locked -p "$name-agent" --target "$target"
    file "target/$target/release/$name-agent" | grep -q "static" \
        || { echo "the agent for $target is not static" >&2; exit 1; }
    install -Dm755 "target/$target/release/$name-agent" "/app/bin/$name-agent-$target"
done

install -Dm644 "packaging/$id.desktop" "/app/share/applications/$id.desktop"
install -Dm644 "packaging/$id.svg" "/app/share/icons/hicolor/scalable/apps/$id.svg"
install -Dm644 "packaging/$id.metainfo.xml" "/app/share/metainfo/$id.metainfo.xml"
licenses=/app/share/licenses/$id/$name
install -Dm644 -t "$licenses" LICENSE NOTICE
packaging/third-party-licenses.sh "$arch-unknown-linux-gnu" "${agent_targets[@]}" \
    > "$licenses/third-party-licenses.txt"
