#!/usr/bin/env bash
# Runs in the container that build.sh starts: builds the app and the agents once, then a
# package per format.
set -euo pipefail

name=whatever-monitor
# What the desktop knows the app by. APP_ID in crates/app/src/main.rs is the same.
id=io.github.softwarewhatever.whatever-monitor
src=/src
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

export HOME=$work CARGO_HOME=/cache/cargo CARGO_TARGET_DIR=/cache/target
# Not in Cargo.toml, where they would slow down every other release build.
export CARGO_PROFILE_RELEASE_LTO=thin CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
export CARGO_PROFILE_RELEASE_STRIP=symbols
# Paths of the build must not end up in panic messages.
export RUSTFLAGS="--remap-path-prefix=$CARGO_HOME=/cargo --remap-path-prefix=$src=/$name"

cd "$src"
cargo build --release --locked -p "$name"
binary=$CARGO_TARGET_DIR/release/$name

# The app installs these on servers. They are static, to run on any distribution, and have no C code,
# so the linker that comes with Rust is enough for every architecture.
agent=$name-agent
agent_targets=(x86_64-unknown-linux-musl aarch64-unknown-linux-musl)
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
for target in "${agent_targets[@]}"; do
    cargo build --release --locked -p "$agent" --target "$target"
    file "$CARGO_TARGET_DIR/$target/release/$agent" | grep -q "static" \
        || { echo "the agent for $target is not static" >&2; exit 1; }
done

cargo metadata --format-version 1 --locked > "$work/metadata.json"
app=".packages[] | select(.name == \"$name\")"
version=$(jq -r "$app | .version" "$work/metadata.json")
license=$(jq -er "$app | .license" "$work/metadata.json")
homepage=$(jq -er "$app | .repository" "$work/metadata.json")
[[ -n ${MAINTAINER:-} ]] || MAINTAINER=$(jq -er "$app | .authors[0]" "$work/metadata.json")
summary="System monitor that can show any past moment"
description="Shows processors, memory, graphics cards, disks, the network, apps, processes and
containers, now or at any recorded moment of the past."

# What all formats install.
stage=$work/stage
install -Dm755 "$binary" "$stage/usr/bin/$name"
# Next to the app, which is where it looks for them.
for target in "${agent_targets[@]}"; do
    install -Dm755 "$CARGO_TARGET_DIR/$target/release/$agent" "$stage/usr/bin/$agent-$target"
done
install -Dm644 "$src/packaging/$id.desktop" "$stage/usr/share/applications/$id.desktop"
desktop-file-validate "$stage/usr/share/applications/$id.desktop"
install -Dm644 "$src/packaging/$id.metainfo.xml" "$stage/usr/share/metainfo/$id.metainfo.xml"
icons=$stage/usr/share/icons/hicolor
install -Dm644 "$src/packaging/$id.svg" "$icons/scalable/apps/$id.svg"
for size in 48 128 256; do
    mkdir -p "$icons/${size}x$size/apps"
    rsvg-convert -w $size -h $size -o "$icons/${size}x$size/apps/$id.png" "$src/packaging/$id.svg"
done
mkdir -p "$stage/usr/share/doc/$name"
"$src/packaging/third-party-licenses.sh" x86_64-unknown-linux-gnu "${agent_targets[@]}" \
    > "$stage/usr/share/doc/$name/third-party-licenses.txt"
install -m644 "$src/LICENSE" "$src/NOTICE" "$stage/usr/share/doc/$name/"

deb() {
    local root=$work/deb depends
    cp -a "$stage" "$root"
    mkdir -p "$root/DEBIAN" "$work/shlibs/debian"
    # The name that Debian's tools look for.
    mv "$root/usr/share/doc/$name/NOTICE" "$root/usr/share/doc/$name/copyright"
    # It only works next to a debian/control, but needs nothing from it.
    touch "$work/shlibs/debian/control"
    depends=$(cd "$work/shlibs" && dpkg-shlibdeps -O -e"$root/usr/bin/$name" | sed -n 's/^shlibs:Depends=//p')
    [[ -n $depends ]]
    cat > "$root/DEBIAN/control" <<CONTROL
Package: $name
Version: $version-1
Architecture: amd64
Maintainer: $MAINTAINER
Homepage: $homepage
Installed-Size: $(du -sk "$stage" | cut -f 1)
Depends: $depends
Recommends: libvulkan1, mesa-vulkan-drivers
Suggests: udisks2
Section: utils
Priority: optional
Description: $summary
$(sed 's/^/ /' <<< "$description")
CONTROL
    dpkg-deb --build --root-owner-group -Zxz "$root" "/out/${name}_$version-1_amd64.deb"
}

rpm() {
    cat > "$work/$name.spec" <<SPEC
Name: $name
Version: $version
Release: 1
Summary: $summary
License: $license
URL: $homepage
Vendor: $MAINTAINER
Packager: $MAINTAINER
# The app looks for Vulkan while it runs, so rpm cannot find this by itself.
Recommends: (vulkan-loader or libvulkan1)
Recommends: mesa-vulkan-drivers
Suggests: udisks2

%description
$description

%install
cp -a $stage/. %{buildroot}

%files
/usr/bin/$name
/usr/bin/$agent-*
/usr/share/applications/$id.desktop
/usr/share/icons/hicolor/*/apps/$id.*
/usr/share/metainfo/$id.metainfo.xml
%dir /usr/share/doc/$name
%license /usr/share/doc/$name/LICENSE
%license /usr/share/doc/$name/NOTICE
%license /usr/share/doc/$name/third-party-licenses.txt
SPEC
    # Built on another distribution, so no links to build ids nor its default compression.
    # Cargo has stripped the binaries, and the strip of this architecture cannot read the others.
    rpmbuild -bb --quiet --target x86_64 --define "_topdir $work/rpm" --define "_rpmdir /out" \
        --define "_rpmfilename %{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}.rpm" \
        --define "_build_id_links none" --define "__strip /bin/true" \
        --define "_binary_payload w19.zstdio" "$work/$name.spec"
}

appimage() {
    local root=$work/AppDir out=/out/$name-$version-x86_64.AppImage library
    cp -a "$stage" "$root"
    # Only what a desktop may lack. libxcb has to be the system's, to fit its graphics driver.
    mkdir -p "$root/usr/lib"
    for library in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
        cp -L "/usr/lib/x86_64-linux-gnu/$library" "$root/usr/lib/"
        patchelf --set-rpath '$ORIGIN' "$root/usr/lib/$library"
    done
    # Rather than LD_LIBRARY_PATH, which the programs that the app starts would inherit.
    patchelf --set-rpath '$ORIGIN/../lib' "$root/usr/bin/$name"
    ln -s "usr/bin/$name" "$root/AppRun"
    ln -s "usr/share/applications/$id.desktop" "$root/$id.desktop"
    ln -s "usr/share/icons/hicolor/256x256/apps/$id.png" "$root/$id.png"
    ln -s "$id.png" "$root/.DirIcon"
    mksquashfs "$root" "$work/image" -all-root -noappend -comp zstd -quiet -no-progress
    cat /opt/appimage-runtime "$work/image" > "$out"
    chmod 755 "$out"
}

for format in "$@"; do
    "$format"
done
