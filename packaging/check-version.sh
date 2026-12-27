#!/usr/bin/env bash
# Checks that everything that names the version agrees, before a release:
#
#   packaging/check-version.sh           with Cargo.toml
#   packaging/check-version.sh v0.2.0    and that this tag is of that version
#
# Needs only bash, grep and sed.
set -euo pipefail

cd "$(dirname "$0")/.."
metainfo=packaging/io.github.softwarewhatever.whatever-monitor.metainfo.xml
problems=0
problem() {
    echo "$1" >&2
    problems=$((problems + 1))
}

version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml)
[[ -n $version ]] || { echo "there is no version in Cargo.toml" >&2; exit 1; }

if [[ $# -gt 0 && $1 != "v$version" ]]; then
    problem "the tag is $1, but Cargo.toml has the version $version"
fi

locked=$(grep -A1 '^name = "whatever-monitor"$' Cargo.lock | sed -n 's/^version = "\(.*\)"$/\1/p')
[[ $locked == "$version" ]] \
    || problem "Cargo.lock has the version $locked and not $version: run cargo check"

# The first one is the latest.
released=$(sed -n 's/.*<release version="\([^"]*\)".*/\1/p' "$metainfo" | sed -n 1p)
[[ $released == "$version" ]] \
    || problem "the latest release in $metainfo is $released and not $version"

while read -r tag; do
    [[ $tag == "v$version" ]] \
        || problem "a screenshot in $metainfo is of the tag $tag and not of v$version"
done < <(sed -n 's|.*<image>.*/whatever-monitor/\([^/]*\)/docs/.*|\1|p' "$metainfo")

[[ $problems -eq 0 ]] || exit 1
echo "everything is of the version $version"
