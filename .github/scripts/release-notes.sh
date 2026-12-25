#!/bin/sh
# Prints the changelog section for the version in Cargo.toml, or fails if
# there isn't one.
set -eu
version=$("$(dirname "$0")/version.sh")
notes=$(awk -v heading="## $version" '
    /^## / { found = ($0 == heading); next }
    found
' CHANGELOG.md)
if [ -z "$(printf %s "$notes" | tr -d '[:space:]')" ]; then
    echo "CHANGELOG.md needs a '## $version' section with notes" >&2
    exit 1
fi
printf '%s\n' "$notes"
