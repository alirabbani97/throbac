#!/usr/bin/env bash
# Removes what launcher/install.sh put in place, and nothing else. Settings
# (~/.config/throbac), workspaces and the log (~/.local/share/throbac) and other output
# (~/.local/state/throbac) are kept. PREFIX=<dir> matches an install made with PREFIX.
set -euo pipefail

prefix="${PREFIX:-$HOME/.local}"
marker="throbac launcher (installed by launcher/install.sh"

for f in "$prefix/bin/throbac" "$prefix/share/applications/throbac.desktop" \
    "$prefix/share/icons/hicolor/scalable/apps/throbac.svg"; do
    if [ -e "$f" ]; then
        if grep -q "$marker" "$f" 2>/dev/null; then
            rm -f "$f" && echo "removed $f"
        else
            echo "kept $f (not throbac's)"
        fi
    fi
done
for f in "$prefix/lib/throbac/throbac" "$prefix/lib/throbac/VERSION" "$prefix/lib/throbac/SOURCE"; do
    [ -e "$f" ] && rm -f "$f" && echo "removed $f"
done
rmdir "$prefix/lib/throbac" 2>/dev/null || true
# What install.sh left for a termcode that was still open (its Restart starts throbac).
[ -L "$prefix/lib/termcode/termcode" ] && rm -f "$prefix/lib/termcode/termcode" && { rmdir "$prefix/lib/termcode" 2>/dev/null || true; }
# An icon-theme.cache in the icon folder (other apps' installers make one) that predates the
# icon hides it: GNOME then shows a generic icon. Rebuild such a cache; without the tool, mark it
# stale (a cache older than its folder is ignored).
refresh_icons() {
    local theme="$prefix/share/icons/hicolor"
    [ -f "$theme/icon-theme.cache" ] || return 0
    if command -v gtk-update-icon-cache >/dev/null; then
        gtk-update-icon-cache -q -f -t "$theme" 2>/dev/null || touch "$theme"
    else
        touch "$theme"
    fi
}
refresh_icons
echo "Settings, workspaces and logs are kept."
