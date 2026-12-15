#!/usr/bin/env bash
# Prints this commit's version: <major>.<minor> from app/Cargo.toml, the patch one past the last
# v<major>.<minor>.* tag (a commit that has a version keeps it: a re-run publishes it again).
# The Windows and Linux builds both run it, so they agree.
set -euo pipefail
git fetch --tags --force --quiet
base=$(sed -nE 's/^version = "([0-9]+)\.([0-9]+)\.[0-9]+"/\1.\2/p' app/Cargo.toml | head -1)
[ -n "$base" ] || { echo "no version in app/Cargo.toml" >&2; exit 1; }
here=$(git tag --points-at HEAD --list "v$base.*" | sort -V | tail -1)
last=$(git tag --list "v$base.*" --sort=-v:refname | head -1)
if [ -n "$here" ]; then
    echo "${here#v}"
elif [ -n "$last" ]; then
    echo "$base.$(( ${last##*.} + 1 ))"
else
    echo "$base.0"
fi
