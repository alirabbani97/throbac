#!/usr/bin/env bash
# Builds throbac from this folder and installs it for the current user, so it starts from the
# app grid, the dock, or the `throbac` command:
#
#   ~/.local/lib/throbac/throbac                     the app (its own copy: rebuilding here
#   ~/.local/lib/throbac/VERSION                       never changes the one you are using)
#   ~/.local/lib/throbac/SOURCE                        this folder (the app's Update builds here)
#   ~/.local/bin/throbac                              the command
#   ~/.local/share/applications/throbac.desktop       the app grid / dock entry
#   ~/.local/share/icons/hicolor/scalable/apps/throbac.svg
#
# From the .tar.gz (throbac/launcher/install.sh, its built throbac beside launcher/): installs that
# copy without building; the app's Update then downloads new releases.
#
# Run it again to update. A running throbac keeps its old copy until you restart it.
# Settings, workspaces and logs are never touched. PREFIX=<dir> installs somewhere else.
#
# Only committed code is installed. When app/ or launcher/ has uncommitted changes, the last
# commit is built from a copy under app/target/update-src (with its own target dir); this
# folder is never stashed or checked out.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(dirname "$here")"
prefix="${PREFIX:-$HOME/.local}"
marker="throbac launcher (installed by launcher/install.sh"
lib="$prefix/lib/throbac"
apps="$prefix/share/applications"
icons="$prefix/share/icons/hicolor/scalable/apps"

# Never replace a file that some other program put there.
for f in "$prefix/bin/throbac" "$apps/throbac.desktop" "$icons/throbac.svg"; do
    if [ -e "$f" ] && ! grep -q "$marker" "$f" 2>/dev/null; then
        echo "install: $f exists and is not throbac's; move it away first." >&2
        exit 1
    fi
done
src="$root"
if [ -f "$root/throbac" ] && [ ! -f "$root/app/Cargo.toml" ]; then
    # The .tar.gz: built by CI, its commit in VERSION. No SOURCE: updates come from the releases.
    built="$root/throbac"
    rev="$(cat "$root/VERSION" 2>/dev/null || echo unknown)"
    source_dir=""
    command -v curl >/dev/null || echo "Note: throbac's Update needs curl (sudo apt install curl)."
else
# Started from the app grid (throbac's Update), PATH often lacks rustup's folder.
case ":$PATH:" in
    *":$HOME/.cargo/bin:"*) ;;
    *) [ -d "$HOME/.cargo/bin" ] && PATH="$HOME/.cargo/bin:$PATH" ;;
esac
command -v cargo >/dev/null || { echo "install: cargo not found (install Rust from rustup.rs)." >&2; exit 1; }

# The commit, resolved once: a commit made during the build is not half-included.
target="${CARGO_TARGET_DIR:-$root/app/target}"
if rev="$(git -C "$root" rev-parse HEAD 2>/dev/null)"; then
    source_dir="$root"
    if [ -n "$(git -C "$root" status --porcelain -- app launcher)" ]; then
        stage="$root/app/target/update-src"
        src="$stage/tree"
        target="$stage/target"
        echo "app/ or launcher/ has uncommitted changes; building the last commit (${rev:0:12}) from a copy…"
        mkdir -p "$src"
        # -m: fresh mtimes, so cargo rebuilds what changed (git archive stamps the commit time).
        # shortcut: files deleted since the last copy stay in $src (the build ignores them);
        # remove app/target/update-src by hand if it ever matters.
        git -C "$root" archive "$rev" app launcher | tar -x -m -C "$src"
    fi
else
    # Not a git checkout (a downloaded copy): install it as it is, with no in-app Update.
    rev="unknown"
    source_dir=""
fi

echo "Building throbac (release)…"
cargo build --release --locked -p termcode-iced --manifest-path "$src/app/Cargo.toml" --target-dir "$target"
built="$target/release/termcode-iced"
fi

mkdir -p "$lib" "$prefix/bin" "$apps" "$icons"
# Each file is written under a temporary name and then renamed into place, so a running
# throbac keeps working and a failed install never leaves half a file.
put() { # put <final path> <mode>   (content on stdin)
    local tmp
    tmp="$(dirname "$1")/.$(basename "$1").new.$$"
    cat >"$tmp"
    chmod "$2" "$tmp"
    mv -f "$tmp" "$1"
}
tmp="$lib/.throbac.new.$$"
cp "$built" "$tmp"
strip "$tmp" 2>/dev/null || true
chmod 0755 "$tmp"
mv -f "$tmp" "$lib/throbac"
printf '%s\n' "$rev" | put "$lib/VERSION" 0644
printf '%s\n' "$source_dir" | put "$lib/SOURCE" 0644
# The launcher files come from the same commit as the app.
sed "s|@BIN@|$lib/throbac|g" "$src/launcher/throbac" | put "$prefix/bin/throbac" 0755
sed "s|@LAUNCHER@|$prefix/bin/throbac|g" "$src/launcher/throbac.desktop" | put "$apps/throbac.desktop" 0644
put "$icons/throbac.svg" 0644 <"$src/launcher/throbac.svg"
# termcode (the app before 2.0). Its data moves to throbac's folders when throbac first starts.
old="$prefix/lib/termcode"
old_marker="termcode launcher (installed by launcher/install.sh"
if flock -n "${XDG_RUNTIME_DIR:-/tmp}/termcode-$(id -u).lock" true 2>/dev/null; then
    # termcode isn't open: its command, menu entry, icon and app folder go.
    for f in "$prefix/bin/termcode" "$apps/termcode.desktop"; do
        if [ -f "$f" ] && grep -q "$old_marker" "$f"; then rm -f "$f"; fi
    done
    rm -f "$icons/termcode.svg" "$old/termcode" "$old/VERSION" "$old/SOURCE"
    rmdir "$old" 2>/dev/null || true
elif [ -f "$old/termcode" ] && [ ! -L "$old/termcode" ]; then
    # termcode is open (its Update runs this): its Restart starts $old/termcode, so that becomes
    # throbac. Its menu entry stays, hidden, so its open window keeps its icon. The next install
    # after termcode closes removes both.
    ln -sfn "$lib/throbac" "$old/termcode"
    rm -f "$old/VERSION" "$old/SOURCE"
    if [ -f "$apps/termcode.desktop" ] && grep -q "$old_marker" "$apps/termcode.desktop" \
        && ! grep -q '^NoDisplay=true' "$apps/termcode.desktop"; then
        echo "NoDisplay=true" >>"$apps/termcode.desktop"
    fi
    if [ -f "$prefix/bin/termcode" ] && grep -q "$old_marker" "$prefix/bin/termcode"; then rm -f "$prefix/bin/termcode"; fi
fi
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

size="$(du -h "$lib/throbac" | cut -f1)"
echo "Installed throbac ${rev:0:12} ($size)."
echo "Start it from the app grid (search \"throbac\"), or run: throbac"
case ":$PATH:" in
    *":$prefix/bin:"*) ;;
    *) echo "Note: $prefix/bin is not on your PATH in this shell; use $prefix/bin/throbac." ;;
esac
