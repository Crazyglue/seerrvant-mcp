#!/bin/sh
# Prints the version in Cargo.toml, such as 0.1.0.
set -eu
version=$(sed -n '/^\[package\]/,/^\[dependencies\]/s/^version = "\(.*\)"$/\1/p' Cargo.toml)
if ! echo "$version" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+'; then
    echo "Cargo.toml needs a version like 1.2.3, not '$version'" >&2
    exit 1
fi
echo "$version"
