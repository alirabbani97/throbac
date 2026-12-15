#!/usr/bin/env bash
# The text of public release VERSION: a line on what it is, "What's new" from that version's
# section of launcher/public/CHANGELOG.md (written by hand, for users), then how to install.
# Without a section (an entry not written yet) "What's new" is a stand-in line: commit subjects
# are the private repo's working notes and are never published. Used by windows.yml (a new release) and release-notes.yml (the
# text of every published one, when the changelog changes).
#   release-notes.sh VERSION REPO [SHA]   (SHA: the commit built; default: tag vVERSION here)
set -euo pipefail
v="$1"
repo="$2"
sha="${3:-$(git rev-list -n1 "v$v" 2>/dev/null || git rev-parse HEAD)}"
cl=launcher/public/CHANGELOG.md
# The section's lines between "## VERSION (date)" and the next "## ", blank lines trimmed.
section=$(awk -v v="$v" 'index($0, "## " v " ") == 1 { on = 1; next } /^## / { if (on) exit } on' "$cl" 2>/dev/null |
  sed -e '/./,$!d' | tac | sed -e '/./,$!d' | tac || true)
date=$(grep -m1 -F "## $v (" "$cl" 2>/dev/null | sed -nE 's/.*\(([0-9-]+)\).*/\1/p' || true)
date=${date:-$(date -u '+%Y-%m-%d')}
# Release text keeps every line break (as a comment does), so lines wrapped in the file are
# joined back into whole list items and paragraphs. Sub-items keep their indent and stay apart.
section=$(printf '%s\n' "$section" | awk '
  function flush() { if (buf != "") print buf; buf = "" }
  /^[[:space:]]*$/ { flush(); print ""; next }
  /^#/ || /^[[:space:]]*(- |[0-9]+\. )/ { flush(); buf = $0; next }
  { sub(/^[[:space:]]+/, ""); buf = (buf == "" ? $0 : buf " " $0) }
  END { flush() }')
section=${section:-"- Fixes and improvements."}
base="https://github.com/$repo/releases/download/v$v"
cat <<EOF
**throbac $v for Windows and Linux**: a fast, native desktop app for Claude Code. Released $date, built from ${sha:0:12}.

## What's new
$section

## Install on Windows 10 or 11
1. Download **[throbac-setup.exe]($base/throbac-setup.exe)** and run it. It installs throbac for your user (no admin rights), and offers to install Claude Code and Node.js if they're missing.
2. Windows may say it protected your PC (the app isn't signed yet): choose **More info**, then **Run anyway**.
3. Open throbac and start a Claude tab. The first time, Claude asks you to sign in.

Prefer no installer? **[throbac-windows-x64.zip]($base/throbac-windows-x64.zip)** is the portable copy: unzip it and run throbac.exe.

## Install on Ubuntu 22.04 or newer
throbac needs Claude Code, installed separately: see [Claude Code's setup page](https://code.claude.com/docs/en/setup), then run \`claude\` once to sign in.
- **[throbac-linux-amd64.deb]($base/throbac-linux-amd64.deb)**: run \`sudo apt install ./throbac-linux-amd64.deb\` in the folder it's in.
- **[throbac-linux-x64.tar.gz]($base/throbac-linux-x64.tar.gz)** (no password, installs into your home folder): run \`tar -xzf throbac-linux-x64.tar.gz && throbac/launcher/install.sh\`.

Already installed? throbac updates itself: an **Update** button appears in the tab row when a new version is out.

All versions: [CHANGELOG](https://github.com/$repo/blob/main/CHANGELOG.md). Features and help: [README](https://github.com/$repo#readme). Feedback and bugs: [open an issue](https://github.com/$repo/issues). If throbac helps you, please star and watch the repo.
EOF
