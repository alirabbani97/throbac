# throbac: a native desktop app for Claude Code on Windows and Linux

**throbac** is a fast, lightweight desktop app for working with [Claude Code](https://code.claude.com), Anthropic's AI coding agent. It shows your Claude Code sessions as a clean chat with permission cards, a steps sidebar and live usage limits. Your workspaces, terminal tabs and Claude's own screen are all in one window. It's written in Rust and drawn on the GPU, not Electron, so it starts quickly and stays light.

throbac is **free and open source** (MIT or Apache 2.0). The code is at **[alirabbani97/throbac](https://github.com/alirabbani97/throbac)**; this repo holds the downloads.

throbac was called **termcode** before version 2.0. Installed termcode? Its Update button brings you here, and your workspaces and settings come along.

[![Download for Windows](https://img.shields.io/badge/Download-throbac--setup.exe-2ea44f?style=for-the-badge&logo=windows)](https://github.com/alirabbani97/throbac-releases/releases/latest/download/throbac-setup.exe)
[![Download for Linux](https://img.shields.io/badge/Download-.deb-2ea44f?style=for-the-badge&logo=ubuntu)](https://github.com/alirabbani97/throbac-releases/releases/latest/download/throbac-linux-amd64.deb)
[![Latest version](https://img.shields.io/github/v/release/alirabbani97/throbac-releases?label=latest&style=for-the-badge)](https://github.com/alirabbani97/throbac-releases/releases/latest)
[![License: MIT or Apache 2.0](https://img.shields.io/badge/License-MIT%20or%20Apache%202.0-blue?style=for-the-badge)](https://github.com/alirabbani97/throbac#license)

> ⭐ **If throbac is useful to you, please star this repo**, and **watch it** (Watch → Custom → Releases) to hear about new builds. Stars help other Claude Code users find it.

---

## Install (Windows 10 and 11, 64-bit)

1. Download **[throbac-setup.exe](https://github.com/alirabbani97/throbac-releases/releases/latest/download/throbac-setup.exe)** and run it.
2. If Windows says *"Windows protected your PC"*, choose **More info**, then **Run anyway**. The app isn't code-signed yet.
3. The setup wizard checks what you have, and offers to install whatever is missing:
   - **Claude Code** (required). Setup can run Anthropic's official installer for you.
   - **Node.js** (optional). It runs [ccstatusline](https://github.com/sirmalloc/ccstatusline), the status line inside Claude in Native tabs, which shows the model, context used, usage limits, git branch and lines changed.
4. Open throbac and start a Claude tab. The first time, Claude asks you to sign in with your Claude account.

No admin rights are needed: throbac installs for your user only. Prefer no installer? Use **[throbac-windows-x64.zip](https://github.com/alirabbani97/throbac-releases/releases/latest/download/throbac-windows-x64.zip)**, the portable copy: unzip it anywhere you can write to and run `throbac.exe`.

**Updates are automatic.** Every release has a version number (see the [changelog](CHANGELOG.md) for what each one brought). When a new version is out, an **Update** button appears in the tab row. Click it, then **Restart now**. Settings → General → **Check for updates** checks throbac and Claude Code at once, with each one's version.

## Install (Linux: Ubuntu 22.04 or newer, 64-bit)

throbac needs **Claude Code**, installed separately: it doesn't come with throbac, and throbac won't work without it.

1. Install Claude Code with Anthropic's installer (see [Claude Code's setup page](https://code.claude.com/docs/en/setup)), then run `claude` once in a terminal to sign in.
2. Install throbac, one of two ways:
   - **The .deb**: download **[throbac-linux-amd64.deb](https://github.com/alirabbani97/throbac-releases/releases/latest/download/throbac-linux-amd64.deb)**, then run `sudo apt install ./throbac-linux-amd64.deb` in the folder it's in.
   - **The .tar.gz** (no password needed, installs into your home folder): download **[throbac-linux-x64.tar.gz](https://github.com/alirabbani97/throbac-releases/releases/latest/download/throbac-linux-x64.tar.gz)**, then run `tar -xzf throbac-linux-x64.tar.gz && throbac/launcher/install.sh`.
3. Start throbac from the app grid, or run `throbac`.

**Updates:** the same **Update** button. For the .deb, Ubuntu asks for your password before it installs.

---

## Features

### Claude Code as a chat (Chat view)
- **A readable conversation.** Claude's replies with Markdown, tables, syntax-highlighted code and diffs, in a centred column.
- **Steps, not noise.** The tool calls of each turn (commands, reads, edits, searches) fold into one line, such as *"14 steps · 6 commands, 4 reads, 2 edits"*. The **Steps** sidebar lists them newest first, with what each took; each folded line shows its time, and Claude's reply shows how long the turn worked (work left running in the background is listed on its own).
- **Permission cards.** When Claude asks to run a command, edit a file, ask a question or approve a plan, you answer on a card (a question's own answer is typed right on it). The full command is always shown, and keys are ignored for a moment after a card appears so nothing is approved by accident.
- **While Claude works**, the line above the input shows how long the turn has run and the tokens written so far. A message you send meanwhile waits for Claude's current step; **Send now** gives it to Claude at once.
- **Background tasks at a glance.** Commands and agents Claude runs in the background show above the input, with how long they've run, plus **Show** and **Stop**.
- **Model, effort and permission mode** pickers. Shift+Tab cycles the mode, as in Claude Code.
- **A rich input box.** `/` commands, `@` file mentions, Tab completion from the conversation, prompt history (↑ ↓), and paste images and screenshots straight in (Ctrl+V).
- **Rewind.** Take the conversation, the code, or both back to any earlier message.
- **Resume any session.** A searchable list of your past Claude Code sessions for the folder.
- **Find** (Ctrl+F) across the chat and its steps, plus copy and pin on any message, and **Go to line** (Ctrl+G).
- **Voice input.** Click the mic under the input (or hold Space in it) and talk; your words go in at the cursor for you to edit and send (Esc stops it and keeps them). It uses Claude Code's own dictation, so it needs a Claude.ai login. Settings → Voice turns it off or picks when its engine starts.
- **Annotate images** from Assets: rectangles, ellipses, arrows, freehand and numbered notes, sent to Claude with the original and the list of notes; zoom in (Ctrl + scroll or double-click) to mark small details. Closing with unsaved marks asks first.

### Claude's own screen, one click away (Native view)
- Every Claude tab switches between **Chat | Native**, and Claude resumes in the other view by itself. Native is Claude Code's own terminal interface, with mouse-wheel scrolling and image paste.
- Claude Code's own setup screens (`/mcp`, `/config`, `/login`, `/permissions`, `/hooks` and more) open in a pop-up from a Chat tab, and `/rc` turns on Remote Control.
- **ccstatusline** status line built in, with a ready-made layout. Customize it from Settings.
- Native tabs tell you when Claude **needs you** (a permission or question) or **finished**. A mark appears on the exact tab, with a sound and a Windows notification.

### Workspaces and terminals
- **Workspaces**: one per project folder, each with any number of tabs: Claude sessions and real terminal tabs (PowerShell, cmd and others). Sessions keep running when you switch. Drag a tab onto another workspace in the panel to move it there, running, under that workspace's profile. Right-click a workspace for its menu.
- **Split panes** (`Ctrl+\`): a shell beside or below any tab, in the same folder.
- **Tabs that stay readable**: an icon shows each tab's state (Claude idle ✳, working ◐, waiting for a limit ↻, or a shell `>`), names keep their first words (a shell shows its parent and folder), a line separates the tabs, the model shows on Claude tabs, and when there are more tabs than room, the mouse wheel steps through them and **▾** lists the rest.
- **New Claude tabs** start in the permission mode you pick in Settings (Manual, Accept edits, Plan or Auto), or the one you last picked in a tab. Idle tabs can **sleep** after a set time to free memory (off by default; the next message wakes them). Right-click a tab to put it to sleep now, or to keep that one tab awake.
- **Quitting asks first** when tabs are busy, listing what is running and what is idle; every tab resumes next time. Closing a busy tab, or a workspace with one in it, asks too. On Linux, a command running in a shell or a split counts as busy.
- **Colour-coded workspaces**, and badges when a background workspace is waiting on you.
- **Workspace profiles**, each with its own coloured icon: Standard, Heavy (local LLMs, image and video work), Research and Tasking (long unattended jobs). A profile sets how a workspace's tabs sleep, how much memory one tab may use, the low-memory alert and shell history; auto-continue, keeping the PC awake and sounds follow Settings, and workspace overrides (its header or ⋯ menu) win over both. A side-by-side table shows what each one sets; pick one from its icon, its header, its menu, or Settings → Workspace profiles.
- **Resource monitor**: CPU, RAM, GPU and VRAM per workspace, in a compact footer on its card. A Resources view shows every process each tab started, with *End process*, and the throbac app's own use apart from the workspaces.
- Folder, repo and git branch in each tab's header.

### Sidebar
- **Usage**: your 5-hour session and weekly limits with reset times, in Chat and Native tabs alike (24-hour or AM/PM), and the context window used by each tab. The status bar adds the model, effort and session cost.
- **Auto-continue after usage limits**: when the limit stops a Claude tab mid-work, throbac sends it a short prompt a minute after the limit resets, and once more five minutes later if nothing started. No model calls while it waits. On by default; turn it off for a workspace, a tab, or everywhere.
- **Keeps the PC awake** while throbac runs, so a waiting tab isn't stranded by automatic sleep. The screen still turns off and locks, and you can still sleep the PC yourself; if it slept past a reset, throbac asks before continuing. On Windows it can also wake the PC for the reset.
- **Side quest**: ask side questions about a session without adding anything to it, on Haiku at high effort to start with (any model and effort from its menu).
- **Assets**: the images, documents and links a chat used or made, in three lists (Images, Docs, Links), for this tab, this workspace or all. Docs also lists the project's own docs (Markdown and text at its root and in `docs/`, minus what git ignores), and picks up new ones, from a `git pull` say, on its own. Images as thumbnails, a list or details (size, pixels, when, where from). Drop files on the panel or paste to add them; select several to drag into the chat together; save one to the project.
- **Pins** and **Notes**: snippets you keep, and notes for a tab or a whole workspace. Click a pin to go to it: its message, or its text found in the chat or terminal. One search box with the tab · workspace · all switch inside it. The lock on a note marks it as private: Claude's throbac tools can't see it (a mark, not encryption).
- **Files**: the workspace's folder as a tree beside the workspace list; click a file to open it.
- **MCP**: the shown Claude tab's MCP servers, each with its status (connected, needs auth, failed) and how many tools it gives Claude (Chat view).
- **throbac's MCP server**: one click in Settings adds it to Claude Code, so Claude can find your workspaces, notes, pins and assets ("where is my note on…"). Asked to, it also changes throbac for you: some settings, a workspace's profile, auto-continue and sound, or which workspace or tab is on screen, with a notice each time; never the permission mode, voice, or commands that run by themselves. Private notes, and whatever looks like a key or token, stay hidden from it. Claude Code starts it itself: nothing listens on the network. Until it's added, a note a little after start offers it (with Don't ask again).
- **Your sidebar, your way**: the ⋯ in its tab row shows, hides and reorders the tabs, and turns the Usage section on or off.

### Everything else
- **Notifications**: sounds when Claude needs you (repeating until you're back) and a chime when a reply finishes in a tab you aren't looking at, plus Windows notifications.
- **Command palette** (Ctrl+Shift+P), VS Code-style shortcuts, and a built-in guide (press `?`).
- **Themes**: throbac (high-contrast black and white), Warm Light and Warm Dark, picked from small previews in Settings. Whole-UI zoom too.
- **Image store clean-up**: pasted and dropped images that nothing uses any more go after 30 days by themselves, or now from Settings (it asks first).
- **A log for troubleshooting**: what throbac did (tabs, view switches, updates, errors; never your prompts or files). Settings → About opens it or copies its end to send.
- A **viewer and editor** for text files that docks beside the chat, widens over the window, or tucks into the status line: Markdown rendered; `.txt`, logs, config and code as they are, with line numbers; binary files refused, very large ones shown in part. File paths in the chat are clickable.
- A **welcome tour** on the first run (Help → Welcome tour any time).
- **Claude Code check**: when Claude Code isn't installed, throbac says so and shows the steps to install it, then checks again.
- **Automatic updates** from this page, each a numbered version with a [changelog](CHANGELOG.md). After an update, a notification offers **What's new**, and **Show me** points at each change to the window.
- **Safer on a busy PC**: a memory guard that warns when throbac, a tab or the PC's free memory passes a limit (and saves a report), a prompt after an unexpected close, and a Claude Code update that throbac can't read yet falls back to Claude's own screen instead of breaking.

---

## Windows and Linux

throbac is one app for Windows and Linux (Ubuntu): the same features and versions on both, from one codebase. macOS is planned.

---

## Requirements

- Windows 10 or 11, 64-bit, or Ubuntu 22.04 or newer, 64-bit.
- [Claude Code](https://code.claude.com/docs/en/setup) and a Claude account. On Windows the setup wizard can install Claude Code; on Linux, install it first.
- Optional: [Node.js](https://nodejs.org) for ccstatusline. The setup wizard can install it.
- Optional, for voice input: a microphone, and Claude Code signed in with a Claude.ai account.

## Your data

Workspaces, settings, pasted images and the log live in `%APPDATA%\throbac`. Uninstalling (Windows Settings → Apps → throbac) leaves them in place. If throbac doesn't open, the reason is in `%APPDATA%\throbac\throbac.log` (Settings → About → **Open log** shows it).

On Linux: `~/.local/share/throbac` (workspaces and the log) and `~/.config/throbac` (settings). Removing the .deb (`sudo apt remove throbac`) or running `throbac/launcher/uninstall.sh` leaves them in place.

## Feedback

Found a bug, or have an idea? **[Open an issue](https://github.com/alirabbani97/throbac/issues)** on the code's repo. Pull requests are welcome too. All feedback shapes what comes next.

## License

throbac is free and open source, under the MIT license or the Apache License 2.0, at your choice ([the code and both licenses](https://github.com/alirabbani97/throbac#license)). It ships Microsoft's ConPTY (`conpty.dll`, `OpenConsole.exe`, MIT licence, [microsoft/terminal](https://github.com/microsoft/terminal)).

throbac is an independent project. It is not made by, affiliated with or endorsed by Anthropic. Claude and Claude Code are trademarks of Anthropic.

<sub>Keywords: Claude Code GUI, Claude Code desktop app, Claude Code for Windows, Claude Code client, AI coding agent, Anthropic Claude, agentic coding, terminal for Claude Code, ccstatusline, Claude Code usage limits.</sub>
