#!/usr/bin/env bash
# Runs in the container that build.sh starts: builds the app and the agents once, then a
# package per format.
set -euo pipefail

name=whatever-monitor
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
license=$(jq -r "$app | .license // \"LicenseRef-Unspecified\"" "$work/metadata.json")
summary="System monitor that can show any past moment"
description="Shows processors, memory, graphics cards, disks, the network, apps, processes and
containers, now or at any recorded moment of the past."

# The licenses of every crate in the binaries, and of the font: they ask for a copy in what is
# distributed. Many crates share a text, which is then there once.
third_party_licenses() {
    local dir=$work/licenses crate crate_version folder file hash
    mkdir -p "$dir"
    {
        cargo tree --locked -p "$name" -e normal --target x86_64-unknown-linux-gnu \
            --prefix none -f '{p}'
        for target in "${agent_targets[@]}"; do
            cargo tree --locked -p "$agent" -e normal --target "$target" --prefix none -f '{p}'
        done
    } | awk '{ print $1, substr($2, 2) }' | sort -u > "$work/crates"
    while read -r crate crate_version; do
        folder=$(jq -r --arg name "$crate" --arg version "$crate_version" \
            '.packages[] | select(.name == $name and .version == $version and .source != null)
             | .manifest_path' "$work/metadata.json" | head -n 1)
        [[ -n $folder ]] || continue
        license_id=$(jq -r --arg name "$crate" --arg version "$crate_version" \
            'first(.packages[] | select(.name == $name and .version == $version)) | .license // "?"' \
            "$work/metadata.json")
        echo "$crate $crate_version: $license_id"
        while IFS= read -r file; do
            hash=$(sha256sum < "$file" | cut -d ' ' -f 1)
            [[ -e $dir/$hash.text ]] || cp "$file" "$dir/$hash.text"
            echo "$crate $crate_version" >> "$dir/$hash.crates"
        done < <(find "$(dirname "$folder")" -maxdepth 1 -type f \
            \( -iname 'licen[sc]e*' -o -iname 'copying*' -o -iname 'notice*' \) | sort)
    done < "$work/crates"
    echo "Google Sans Flex: OFL-1.1"
    for file in "$dir"/*.text; do
        printf '\n%s\n' "================================================================"
        sort -u "${file%.text}.crates" | paste -sd ',' | sed 's/,/, /g' | fold -s -w 100
        printf '%s\n\n' "----------------------------------------------------------------"
        cat "$file"
    done
    printf '\n%s\nGoogle Sans Flex\n\n' "================================================================"
    cat "$src/crates/design/assets/fonts/GoogleSansFlex-OFL.txt"
}

# What all formats install.
stage=$work/stage
install -Dm755 "$binary" "$stage/usr/bin/$name"
# Next to the app, which is where it looks for them.
for target in "${agent_targets[@]}"; do
    install -Dm755 "$CARGO_TARGET_DIR/$target/release/$agent" "$stage/usr/bin/$agent-$target"
done
install -Dm644 "$src/packaging/$name.desktop" "$stage/usr/share/applications/$name.desktop"
desktop-file-validate "$stage/usr/share/applications/$name.desktop"
icons=$stage/usr/share/icons/hicolor
install -Dm644 "$src/packaging/$name.svg" "$icons/scalable/apps/$name.svg"
for size in 48 128 256; do
    mkdir -p "$icons/${size}x$size/apps"
    rsvg-convert -w $size -h $size -o "$icons/${size}x$size/apps/$name.png" "$src/packaging/$name.svg"
done
mkdir -p "$stage/usr/share/doc/$name"
third_party_licenses > "$stage/usr/share/doc/$name/third-party-licenses.txt"

deb() {
    local root=$work/deb depends
    cp -a "$stage" "$root"
    mkdir -p "$root/DEBIAN" "$work/shlibs/debian"
    # It only works next to a debian/control, but needs nothing from it.
    touch "$work/shlibs/debian/control"
    depends=$(cd "$work/shlibs" && dpkg-shlibdeps -O -e"$root/usr/bin/$name" | sed -n 's/^shlibs:Depends=//p')
    [[ -n $depends ]]
    cat > "$root/DEBIAN/control" <<CONTROL
Package: $name
Version: $version-1
Architecture: amd64
Maintainer: $MAINTAINER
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
/usr/share/applications/$name.desktop
/usr/share/icons/hicolor/*/apps/$name.*
%dir /usr/share/doc/$name
%doc /usr/share/doc/$name/third-party-licenses.txt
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
    ln -s "usr/share/applications/$name.desktop" "$root/$name.desktop"
    ln -s "usr/share/icons/hicolor/256x256/apps/$name.png" "$root/$name.png"
    ln -s "$name.png" "$root/.DirIcon"
    mksquashfs "$root" "$work/image" -all-root -noappend -comp zstd -quiet -no-progress
    cat /opt/appimage-runtime "$work/image" > "$out"
    chmod 755 "$out"
}

for format in "$@"; do
    "$format"
done
