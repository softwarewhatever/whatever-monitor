#!/usr/bin/env bash
# Prints the licenses of every crate in the binaries, and of the font: they ask for a copy in what is
# distributed. Many crates share a text, which is then there once.
#
#   packaging/third-party-licenses.sh app-target agent-target...
#
# Runs in the root of the repository, wherever the crates are available to cargo.
set -euo pipefail

name=whatever-monitor
app_target=$1
shift
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
dir=$work/licenses
mkdir -p "$dir"

cargo metadata --format-version 1 --locked > "$work/metadata.json"
{
    cargo tree --locked -p "$name" -e normal --target "$app_target" --prefix none -f '{p}'
    for target in "$@"; do
        cargo tree --locked -p "$name-agent" -e normal --target "$target" --prefix none -f '{p}'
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
cat crates/design/assets/fonts/GoogleSansFlex-OFL.txt
