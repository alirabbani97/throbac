# throbac

throbac is a light, native app for working with Claude Code, written in Rust (iced). It draws
the Claude conversation itself on top of Claude Code's machine interface: a chat view with
cards for permissions, questions and plans, model, effort and mode controls, history, rewind,
pins, notes and assets. It keeps real terminal tabs for shells, and Claude's own screen is one
click away (the Native view). Workspaces group tabs by project folder.

## One app, Windows and Linux

Windows and Linux (Ubuntu) run the same throbac, built from this one codebase: every feature,
every fix and every version reaches both. Each push to `main` that changes the app builds and
publishes a numbered version for Windows and Linux, and installed copies on both systems offer
it through the Update button.

Tried and in daily use on Windows 10 and on Ubuntu 24.04 (X11, GNOME). macOS is planned, not
built yet. Wayland is supported but not yet checked on a real Wayland session.

## Install

**Windows 10 and 11 (x64):** run
[throbac-setup.exe](https://github.com/alirabbani97/throbac-releases/releases/latest/download/throbac-setup.exe)
(per user, no admin rights; it can also install Claude Code and Node.js), or unzip the portable
[throbac-windows-x64.zip](https://github.com/alirabbani97/throbac-releases/releases/latest/download/throbac-windows-x64.zip)
and run `throbac.exe`. The app isn't signed, so Windows may say it protected your PC: choose
"More info", then "Run anyway". Settings and data live in `%APPDATA%\throbac`; if throbac
doesn't open, the reason is in `%APPDATA%\throbac\throbac.log` (on Linux
`~/.local/share/throbac/throbac.log`; Settings → About → Open log shows it).

**Linux (Ubuntu 22.04 or newer, x64):** one of

- [throbac-linux-amd64.deb](https://github.com/alirabbani97/throbac-releases/releases/latest/download/throbac-linux-amd64.deb):
  `sudo apt install ./throbac-linux-amd64.deb`;
- [throbac-linux-x64.tar.gz](https://github.com/alirabbani97/throbac-releases/releases/latest/download/throbac-linux-x64.tar.gz)
  (no password, installs into your home folder):
  `tar -xzf throbac-linux-x64.tar.gz && throbac/launcher/install.sh`;
- from source:
  1. Install Rust (stable) from [rustup.rs](https://rustup.rs). On Ubuntu also:
     `sudo apt install libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev libxcb1-dev`.
  2. Run `launcher/install.sh`. It builds throbac and adds it to the app grid and as the
     `throbac [folder]` command. `launcher/uninstall.sh` removes it.

Settings live in `~/.config/throbac`, data in `~/.local/share/throbac`.

**Updates, both systems:** when a newer version is out, an Update button shows at the right of
the tab row (also in Settings → General). Copies installed from a release update from the
published releases; copies built with `launcher/install.sh` from a source folder rebuild the
newest committed code there.

## Requirements

Claude Code installed and logged in: `claude` must work in a terminal (the native installer or
npm). On Windows, Claude Code also needs Git for Windows. Node.js is optional on both (it runs
ccstatusline, the status line inside Claude in Native tabs).

## Where Windows and Linux differ

Only where the operating system itself differs:

| | Windows | Linux (Ubuntu) |
|---|---|---|
| Shell tabs | PowerShell 7 if installed, else Windows PowerShell (cmd also) | your `$SHELL` |
| Links, folders | browser, Explorer | browser, file manager |
| "Match system" theme | not offered | follows GNOME's light / dark style |
| Keep the PC awake | Windows' "system required" flag | GNOME's suspend inhibitor (logind elsewhere) |
| Wake the PC for a usage-limit reset | yes, when the power plan allows wake timers | no (needs root) |
| Graphics | Windows picks the GPU | the GPU the desktop draws with (Vulkan, then GL) |
| Install | setup or zip | .deb, .tar.gz or `install.sh` from source |

Everything else (the Chat and Native views, workspaces, split panes, Go to line, the annotator,
auto-continue after usage limits, idle-tab sleep, themes, the sidebar, notifications) is the
same on both.

## Building and testing

The app is the `termcode-iced` crate (the crates kept their pre-rename names); `termcode-core`
and `termcode-chat` hold the logic it draws. From `app/`:

```sh
cargo run -p termcode-iced                     # the app
cargo test -p termcode-core -p termcode-chat -p termcode-iced
cargo clippy -p termcode-core -p termcode-chat -p termcode-iced --all-targets
```

Use `-p` as above: the workspace also lists an old experiment (`crates/termcode`) that
doesn't build. On Linux, install the packages from the Install section first.

## License

throbac is free and open source, under either of:

- the MIT license ([LICENSE-MIT](LICENSE-MIT)), or
- the Apache License 2.0 ([LICENSE-APACHE](LICENSE-APACHE)),

at your choice. A contribution you send is offered under the same two licenses, unless you say
otherwise.

throbac runs your own copy of Claude Code; it doesn't include it. Claude Code is Anthropic's,
under Anthropic's terms.
