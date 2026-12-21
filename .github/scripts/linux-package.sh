#!/usr/bin/env bash
# Packages a built throbac for Linux into dist/:
#   throbac-linux-x64.tar.gz   throbac/ with the app, VERSION and launcher/ (install.sh installs it
#                              into ~/.local, no password; the app's Update then swaps it)
#   throbac-linux-amd64.deb    /usr/lib/throbac/throbac, the throbac command, menu entry and icon
#   latest-linux.json          what Linux copies read to find updates (uploaded last)
# Usage: linux-package.sh <built binary> <version> <commit>
set -euo pipefail
umask 022
bin="$1" version="$2" commit="$3"
mkdir -p dist

# .tar.gz
t=dist/tar/throbac
rm -rf dist/tar
mkdir -p "$t/launcher"
install -m755 "$bin" "$t/throbac"
strip "$t/throbac" 2>/dev/null || true
cp launcher/install.sh launcher/uninstall.sh launcher/throbac launcher/throbac.desktop launcher/throbac.svg "$t/launcher/"
cp launcher/LICENSE.txt "$t/"
python3 .github/scripts/notices.py x86_64-unknown-linux-gnu "$t/THIRD-PARTY-NOTICES.txt"
echo "$commit" >"$t/VERSION"
cat >"$t/README.txt" <<TXT
throbac $version for Linux

throbac is a light, native app for working with Claude Code.

Needs: Claude Code installed and signed in, so that "claude" works in a terminal
(code.claude.com/docs/en/setup). throbac doesn't include it and won't work without it.

Install (no password needed):
1. Run: throbac/launcher/install.sh
2. Start throbac from the app grid, or run: throbac

It installs into ~/.local. Updates: an Update button shows in the tab row when a new
version is out. Remove it: throbac/launcher/uninstall.sh (your settings stay).

Your data and settings: ~/.local/share/throbac and ~/.config/throbac.

Free and open source: MIT or Apache 2.0, your choice (LICENSE.txt). The software it's
built with, and its licenses: THIRD-PARTY-NOTICES.txt.
Code, bugs and ideas: https://github.com/alirabbani97/throbac

Built from commit $commit.
TXT
tar -C dist/tar -czf dist/throbac-linux-x64.tar.gz throbac

# .deb
d=dist/deb
rm -rf "$d"
install -Dm755 "$t/throbac" "$d/usr/lib/throbac/throbac"
mkdir -p "$d/usr/bin" "$d/usr/share/applications" "$d/DEBIAN"
sed "s|@BIN@|/usr/lib/throbac/throbac|g" launcher/throbac >"$d/usr/bin/throbac"
chmod 755 "$d/usr/bin/throbac"
sed "s|@LAUNCHER@|/usr/bin/throbac|g" launcher/throbac.desktop >"$d/usr/share/applications/throbac.desktop"
install -Dm644 launcher/throbac.svg "$d/usr/share/icons/hicolor/scalable/apps/throbac.svg"
install -Dm644 launcher/LICENSE.txt "$d/usr/share/doc/throbac/copyright"
install -Dm644 "$t/THIRD-PARTY-NOTICES.txt" "$d/usr/share/doc/throbac/THIRD-PARTY-NOTICES.txt"
cat >"$d/DEBIAN/control" <<CTL
Package: throbac
Version: $version
Architecture: amd64
Maintainer: Muhammad Ali <72162308+alirabbani97@users.noreply.github.com>
Depends: libc6 (>= 2.35), curl
Recommends: pkexec | policykit-1
Section: devel
Priority: optional
Homepage: https://github.com/alirabbani97/throbac
Installed-Size: $(du -sk "$d/usr" | cut -f1)
Description: Native desktop app for Claude Code
 Claude Code as a chat, with workspaces and terminal tabs, in one light window.
 Needs Claude Code, installed separately (code.claude.com/docs/en/setup).
CTL
dpkg-deb --root-owner-group --build "$d" dist/throbac-linux-amd64.deb >/dev/null
dpkg-deb -I dist/throbac-linux-amd64.deb | grep -E 'Package|Version'

# Only this build, named by its version.
jq -nc --arg c "$commit" --arg v "$version" \
    '{commit: $c, version: $v, commits: [{hash: $c, subject: "throbac \($v)", app: true}]}' >dist/latest-linux.json
