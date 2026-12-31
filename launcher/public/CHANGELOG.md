# Changelog

Every throbac version, newest first. Before 2.0 the app was called termcode. Windows and Linux
downloads are on the [releases page](https://github.com/alirabbani97/throbac-releases/releases);
the versions before 1.0.0 are listed here for the record.
An installed throbac offers each new version through the **Update** button in the tab row.

## 2.16.3 (2026-12-31)

### Fixed
- **Linux: a command running in a split shell counts as busy**
  - Closing its tab or workspace, quitting and restarting throbac stopped it without asking, a dev server for example.
  - They now ask first, and name the command.
- **The question keeps up when the busy tabs finish while it's open**
  - It could say "0 tabs are busy". It now says that no tab is busy any more.

## 2.16.2 (2026-12-30)

### Changed
- **Close workspace asks first when a tab in it is busy**
  - Claude may be in the middle of a reply, or a shell may be running a command: before, they stopped at once.
  - The question lists the busy tabs and what each is doing. Click one to go to it.
  - With nothing busy, the workspace closes straight away, as before.

### Fixed
- **Windows: stopping a Claude tab stops all of it** (Claude Code installed through npm)
  - Its `node.exe` could keep running, or the tab could stay on "restarting".
  - The same goes for a side question you cancel.
- **No shells left running out of sight**
  - Deleting a workspace, and "Terminate all sessions", now stop the shells in split panes too.
- **Waking a tab right after it went to sleep works**
  - The old Claude's late exit could make the new one look ended.

## 2.16.1 (2026-12-30)

### Fixed
- **throbac no longer keeps starting hidden Claudes to check your usage limits**
  - With no open Chat tab, throbac asks a hidden Claude for them. When that got no answer (Claude Code not signed in, for example), it started another, up to one a second.
  - It now waits 5 minutes before it tries again. The refresh button in the sidebar still asks at once.
  - Contributed by @Vuap12 (alirabbani97/throbac#15). Thank you!

## 2.16.0 (2026-12-29)

### New
- **Claude can change things in throbac when you ask** <!-- show: settings-claude -->
  - **Added throbac's MCP server already?** It was read-only until now; from this version it can also do this. Settings → Claude tabs removes it.
  - Ask in any Claude tab: "set this workspace to Heavy", "mute the sounds", "show the website tab".
  - Settings: theme, zoom, clock, sounds and notifications, keep awake, auto-continue, sleep time, memory limits.
  - A workspace: its profile, and its own auto-continue and sound.
  - What's on screen: another workspace or tab, but not while you type or have a dialog open.
  - It happens at once, and a notice says what changed.
  - Never the permission mode, voice, closing tabs, or commands that run by themselves.
  - It needs throbac's MCP server (Settings → Claude tabs) and throbac open. Open Claude tabs get it after a restart.
- **Private notes** <!-- show: notes -->
  - <!-- icon: lock --> The lock on a note's row, or **Mark as private** in the note's ▾ menu. Click it again to undo.
  - Claude's throbac tools then only say that there is a private note: no title, text or file.
  - A note that looks like it holds a key or token asks if you want to mark it.
  - It's a mark, not encryption: the file stays readable on your PC.

### Changed
- **What looks like a secret stays hidden from Claude's throbac tools**
  - Notes and pins with a key or token in them, now also Figma and Discord ones.
  - Files like `.env`, `id_rsa`, `*.pem` and `credentials.json`.
  - Links with a token in the address.
  - Claude only sees how many there are.

### Fixed
- **Esc or × no longer throws away marks on an image without asking**
  - Unsaved marks: throbac asks before it discards them.
  - Contributed by @Vuap12 (alirabbani97/throbac#14). Thank you!
- **Claude's throbac tools say what they found more clearly**
  - A picture is called an image, not a file.
  - An empty note says "(empty)", and a missing one "(file missing)".
  - Workspaces and tabs show their ids, so two with the same name can be told apart.
  - Tab names no longer start with Claude Code's status marks (✳, ◐).
- **Fewer false alarms about secrets**: long file paths and names no longer count as one.

## 2.15.2 (2026-12-22)

### Fixed
- **Only what you send shows as your message**
  - A command's result ("Set model to…") no longer shows as yours in the Chat view.
  - Nor does the summary Claude writes for itself after a compaction, or "[Request interrupted by user]".
  - Nor what Claude tells its subagents, or background tasks' notes.
  - They also stay out of ↑ history, the Rewind list, tab and session names, and suggestions.
  - A command that answers only this way shows its answer as a reply.
- **A tab no longer looks busy after you change its model while it's idle**

## 2.15.1 (2026-12-22)

### Fixed
- **Voice tells you sooner when it isn't connected**
  - 4 seconds into a hold with no words, the hint says "no words coming through · voice may not be connected".
  - After a failed connection: what you said in that hold wasn't heard; hold Space again.
  - After 3 failures in 5 minutes: your network or Claude's voice service may be down; typing still works.
- **Third-party notices in every download**
  - THIRD-PARTY-NOTICES.txt beside throbac: the crates it's built with, its fonts (Manrope, JetBrains Mono) and Microsoft's ConPTY, with their licenses.

## 2.15.0 (2026-12-21)

### New
- **Sleep a tab, or keep it awake** <!-- show: tab-strip -->
  1. Right-click a Claude tab in the Chat view.
  2. **Sleep now** closes its Claude to free memory; the conversation stays, and your next message wakes it.
  3. **Never sleep** keeps that tab awake whatever its workspace's profile says (click again to follow it).
  - Sleep now is there while the tab is idle.

## 2.14.0 (2026-12-21)

### New
- **Move a tab into another workspace** <!-- show: workspace-panel -->
  1. Drag the tab (from the tab row or the panel) onto another open workspace in the panel.
  2. Let go on its card to put it last, or on one of its tabs to put it there.
  - It keeps running; its Claude or shell isn't restarted.
  - It takes that workspace's profile from then on: idle sleep, memory limit, shell history.
  - A white line shows where it lands.

## 2.13.0 (2026-12-21)

### Improved
- **Workspace profiles reworked** <!-- show: settings-profiles -->
  - <!-- icon: dumbbell --> Heavy: Claude tabs never sleep; a tab may use up to 90% of RAM; full shell history.
  - <!-- icon: book --> Research: a tab may use up to 40% of RAM; 2,000 lines of shell history; sounds play.
  - <!-- icon: bolt --> Tasking: a tab may use up to 40% of RAM.
  - <!-- icon: checklist --> Standard: Settings' per-tab limit, now 50% by default (a setting still at the old 40% moves to 50%).
  - Auto-continue, keeping the PC awake and sounds are now the same for every profile: Settings.
  - The profile table drops those rows.
- **Workspace overrides**
  - The workspace's own switches are called workspace overrides, set in its header or ⋯ menu.
  - They still win over its profile and Settings.

## 2.12.0 (2026-12-18)

### New
- **A note suggesting throbac's MCP server** <!-- show: settings-claude -->
  1. A couple of minutes after throbac opens, it asks Claude Code whether the server is added.
  2. If it isn't, a note offers **Add to Claude Code…** (the same confirm as in Settings).
  3. **Don't ask again** stops the note, and says where to add it later: Settings → Claude tabs.
  - × closes it until throbac's next start.
  - No note when Claude Code isn't installed.
  - config.toml: `mcp_nudge = false` is Don't ask again.

## 2.11.2 (2026-12-15)

### Fixed
- **MCP search with some letters**
  - `search_notes` and `search_pins` no longer stop throbac's MCP server when a note has letters
    whose lowercase form is longer (such as İ).
- **File names on Windows**
  - Saving an asset or a note into a project refuses a name with `\` or a drive (`C:`), as it
    already refused `/`: the file always lands in the folder shown.
- **Wording**
  - "1 alias loaded" and "1 process" in place of "1 aliases" and "1 processes".
  - The low-memory notice quotes Windows' "paging file" message on Windows only.
  - Browse… and Save on Linux without zenity say to install it with your package manager.
- **Open source**
  - Pull requests get checked: format, clippy and tests on Linux and Windows.
  - CONTRIBUTING.md and SECURITY.md, with bug and feature forms for issues.

## 2.11.1 (2026-12-15)

### Fixed
- **Neovim opens in a shell tab**
  - With Neovim as the editor, "Open in …" starts a new shell tab in the file's folder running
    it, as Settings says. Before, it only showed a notice.
- **Safer saving**
  - A workspaces, pins, notes or assets file that can't be read is backed up before throbac
    starts fresh. If the backup fails, throbac never saves over it.
  - A second problem keeps the first backup.
  - Settings, the status line and aliases save whole or not at all, so a crash mid-save can't
    cut them off.
  - Resetting the status-line layout stops if its backup can't be made.
- **Tidier menus and names**
  - The `/` menu tags throbac's own commands THROBAC (it still said TERMCODE).
  - The "+" menu no longer lists SSH remote, which isn't built.
  - config.toml writes `guard_throbac` (the old `guard_termcode` is still read).

## 2.11.0 (2026-12-15)

### New
- **throbac's MCP server: Claude can find your notes, pins and assets** <!-- show: settings-claude -->
  1. Settings → Claude tabs → **Add to Claude Code…**, then confirm.
  2. Ask Claude things like "where is my note on the codec plan?" or "which workspace has the bytes docs?"
  - Claude gets four read-only tools: list workspaces, find notes, find pins, find assets.
  - It can't change anything in throbac.
  - Claude Code starts it itself (`throbac --mcp`); nothing listens on the network.
  - Added for all your projects; open Claude tabs see it after they restart.
  - **Remove from Claude Code** in the same place takes it off.

## 2.10.0 (2026-12-15)

### New
- **Files: the workspace's folder in the panel** <!-- show: workspace-files -->
  - **Files** beside **Workspaces** at the top of the panel shows the current workspace's folder
    as a tree.
  - Click a folder to open or close it; click a file to open it (text in the viewer, anything
    else shown in its folder).
  - ↻ reads the folders again; so does clicking Files.
  - Hidden files and generated folders (node_modules, target…) are dim.

## 2.9.0 (2026-12-15)

### New
- **MCP tab in the sidebar** <!-- show: mcp -->
  - The shown Claude tab's MCP servers, as its session started with them.
  - Each with its status, and how many tools it gives Claude when it lists them.
  - A Native tab's servers are in Claude's own /mcp there.
  - The tab's count is the servers that need a look (not connected).
- **Choose and order the sidebar's tabs** <!-- show: sidebar-tabs -->
  1. Click ⋯ at the right of the sidebar's tab row.
  2. Click a tab's name to show or hide it; ← → move it.
  3. Usage (under the tabs) can be turned off there too.
  - Kept between runs. The command palette has it as "Sidebar: choose and order tabs…".

## 2.8.0 (2026-12-15)

### Changed
- **Workspace cards read as three parts** <!-- show: workspace-panel -->
  - More room around a workspace's name and its tab list.
  - A tighter footer, lower down, under its line.
  - A little space between workspaces.
- **Notes: "+" makes a note** <!-- show: notes -->
  - It sits left of the search, so the search box has more room.

## 2.7.0 (2026-12-15)

### New
- **Workspace profiles as a table** <!-- show: settings-profiles -->
  - One column per profile, with what it's for above its name.
  - One row per setting it changes: idle sleep, auto-continue, keeping the PC awake, the memory
    limit, low-memory alerts, sounds and shell history.
  - Grey values follow Settings.
  - Settings → Workspace profiles: pick a workspace, then click a profile's name.
  - The profile dialog (a workspace's icon or header tag) shows the same table.

### Changed
- **Settings: each setting's controls sit right under its words** <!-- show: settings-alerts -->
  - They used to float on the right, away from the setting they belong to.

## 2.6.0 (2026-12-15)

### New
- **throbac is open source** <!-- show: settings-about -->
  - Free, under the MIT license or Apache 2.0, your choice.
  - The code: [github.com/alirabbani97/throbac](https://github.com/alirabbani97/throbac).
  - Settings → About → **Open on GitHub** opens it.
  - Bugs and ideas now go to the code's repo, where pull requests are welcome too.

## 2.5.0 (2026-12-14)

### New
- **Send now for a message sent while Claude works** <!-- show: chat-input -->
  - A message you send mid-turn waits until Claude finishes its current step. The working line
    now says so: *· 1 message waiting*.
  - Click **Send now** beside it and Claude reads it at once, as Claude's own Ctrl+X Ctrl+S
    does. Commands it was running carry on in the background where they can.

## 2.4.0 (2026-12-14)

### New
- **Live token count while Claude works** <!-- show: chat-input -->
  - The working line above the input now shows how much Claude has written this turn, as in
    Claude's own screen: *✻ Pondering… 12s · ↓ 1.2k tokens · Esc to interrupt*.
  - It counts up as the reply streams in, and is exact as each message ends.

### Changed
- **"Other" answers are typed on the question card** <!-- show: chat-input -->
  1. Click **Other…** (or press its number): a box opens on the card, under the options.
  2. Type your answer; Enter or **Next** keeps it.
  3. Esc goes back to the options.
  - The chat's input and what you had typed there stay as they were.

### Fixed
- **Questions with one answer**: picking **Other…** now unticks the option picked before, and
  picking an option drops a typed answer.
- **Low-memory notice and the welcome tour** no longer say idle tabs sleep, since 2.3.0 turned
  sleep off by default.

## 2.3.0 (2026-12-14)

### New
- **Auto permission mode** <!-- show: settings-general -->
  - Settings → Claude tabs → New Claude tabs now offers **Auto**, beside Manual, Accept edits and
    Plan. It works on models that have it; on others Claude says no and the tab keeps its mode.
  - The mode you pick in a tab (Shift+Tab, or its mode label) becomes the one new tabs start in.
- **Usage limits in Native tabs** <!-- show: usage -->
  - The Usage panel now reads your 5-hour and weekly limits from Claude's own status line in
    Native tabs, with their reset times, so it no longer needs a Chat tab open.
  - throbac also stops starting a hidden Claude just to ask for them.

### Changed
- **Idle tabs no longer sleep by default** <!-- show: settings-general -->
  - A sleeping tab's Claude is ended, so other sessions couldn't reach it. New installs now
    keep tabs awake; turn sleep on in Settings → Claude tabs (5, 15, 30 or 60 minutes).
  - An existing install keeps the time in its settings: pick **Never** there to turn it off.
  - The Heavy and Research workspace profiles still sleep idle tabs, as before.
- **Themes renamed:** Claude Light and Claude Dark are now **Warm Light** and **Warm Dark**.
  They look the same, and your choice stays.

### Fixed
- **Auto-continue after the usage limit**: a tab the limit stopped could fall asleep while it
  waited, and then the continue prompt was lost. It now wakes the tab first.
- **Signed out**: when Claude's login is gone or refused, the chat now says so:
  1. Type /login in the tab and sign in.
  2. Send your message again.
- **Questions with "pick any"**: Enter now ticks the option under the cursor (and a second
  Enter moves on), so you can pick several by keyboard, also after going back to a question.
  The Next button always moves on.
- **Voice after a login change or a Claude Code update**: voice no longer blames your network
  when its login was refused. It starts afresh with your current login on the next press, and
  after an update it moves to the new Claude Code by itself.

## 2.2.0 (2026-12-10)

### New
- **Tells you when Claude Code isn't installed**: throbac runs Claude Code, which you install
  separately. When it can't find it, a notice shows how:
  1. Open a terminal (on Windows, PowerShell).
  2. Run Anthropic's installer: the notice shows the command.
  3. Run `claude` once and sign in.
  4. Press **Check again**. throbac also looks again each time you come back to its window.
  - Settings → General → Updates says "Not installed" until then.

## 2.1.0 (2026-12-10)

### New
- **Linux downloads**: two files on the releases page, for Ubuntu 22.04 or newer:
  - `throbac-linux-amd64.deb`: install it with `sudo apt install ./throbac-linux-amd64.deb`.
  - `throbac-linux-x64.tar.gz`: unpack it and run `throbac/launcher/install.sh`. It installs into
    your home folder, no password needed.
  - Both need Claude Code, installed separately (claude.ai/install).
- **Updates on Linux**: the **Update** button downloads the new version:
  1. From the .tar.gz: it replaces throbac in place, then **Restart now**.
  2. From the .deb: Ubuntu asks for your password, installs it, then **Restart now**.

### Fixed
- **Moving from termcode: your workspaces now come along**:
  - 2.0.0 could start empty when termcode's Claude tabs had run throbac first (for their status
    line). Until throbac's window first opens, termcode's folders now always win.
- **termcode's Restart after updating to throbac on Linux**: it now starts throbac instead of
  failing with "No such file or directory".
- **Two copies at once**: starting throbac while the old termcode is open says to quit it first.
- **A restart that fails** now says what to do:
  1. Quit throbac (your tabs are saved).
  2. Start it again from the app grid (Windows: the Start menu).

## 2.0.0 (2026-12-09)

### New
- **termcode is now throbac**:
  - An all-in-one home for Claude Code, built with Claude.
  - Named after THROBAC, Claude Shannon's Roman-numeral calculator.
  - The window, menus, Settings, notices, the installer and the command all say throbac.
- **Your data comes along**:
  1. The first time throbac starts, it moves termcode's folders to throbac's: workspaces, notes,
     pins, images, settings and the log.
  2. They're moved, not copied, so nothing is lost or kept twice.
  - Saved marks files now end in `.throbac-marks.json`; old `.termcode-marks.json` files still
    open.
- **Moving from termcode on Windows**:
  1. termcode's Update button brings it to throbac 2.0.
  2. Click **Update** once more: it runs throbac's setup, which moves the app to
     `Programs\throbac` and replaces termcode's Start-menu entry.
  - Or download `throbac-setup.exe` from the releases page; it replaces termcode the same way.
- **Moving from termcode on Linux**:
  1. Quit termcode.
  2. Run `launcher/install.sh` from the throbac folder.
  - It removes the `termcode` command, menu entry and app folder; start it with `throbac`.

## 1.10.0 (2026-12-08)

### New
- **Zoom in the image viewer**: <!-- show: assets -->
  1. Ctrl + scroll zooms in on the pointer; a double-click zooms in there too.
  2. Ctrl + `=` and Ctrl + `-` zoom in and out; Ctrl + `0` fits the whole image again.
  3. The `−` / % / `+` buttons next to Undo do the same; click the % to fit.
  4. Zoomed in, scroll moves up and down, Shift + scroll sideways, or drag with the middle button.
  - Up to 400% of the image's own pixels. Marks grow with it, and you can draw while zoomed.

## 1.9.4 (2026-12-08)

### Fixed
- **Claude's hooks and tools find your programs** when termcode starts from the desktop:
  1. termcode reads your shell's PATH once at start (nvm, pyenv and the like from `.bashrc`).
  2. Before, a hook that runs `node` could fail with "hook failed, exit 127".
  - Linux only; Windows already gets the full PATH.
- **No crash when picking a model in a tab that just woke**:
  - The model picker closes when a sleeping tab wakes.
  - Until Claude lists its models, the picker does nothing.
- **Voice keeps what you said**:
  - Esc stops recording; the words stay in the input.
  - Typing, sending, switching tabs or leaving the window also stop it and keep the words.
- **Voice says why when it doesn't start recording**:
  1. A notice says the recorder didn't start: check the microphone.
  2. termcode's log gets Claude's hidden screen at that moment.
  3. Holding Space after a failure no longer starts it again and again.

## 1.9.3 (2026-12-08)

### Fixed
- **Switching Chat ⇄ Native resumes the right conversation** after `/clear` or `/resume` in the
  Native view:
  1. Those move Claude to another session; the tab now follows it.
  2. Before, a switch or restart went back to the session the tab started in, an older chat.
  - The Chat view already followed `/clear`.

## 1.9.2 (2026-12-04)

### Fixed
- **Usage shows your plan's real name** (e.g. Ultra, not Max):
  - The same name Claude Code shows in its own header.
  - Read from Claude Code's saved account details; Max, Pro and the others as before when there's none.

## 1.9.1 (2026-12-04)

### Fixed
- **Ending Claude no longer closes its tab** (`/exit` or Ctrl+C twice in the Native view):
  1. The tab stays open, stopped.
  2. Press Enter in it to resume the same session.
  - A shell's tab still closes on `exit`.

## 1.9.0 (2026-12-04)

### New
- **termcode keeps a log**, to send when something goes wrong: <!-- show: settings-about -->
  - <!-- icon: page --> One line per event, with the time: tabs starting and ending, Chat ⇄ Native switches, restarts, updates, voice, errors.
  - Never your prompts, Claude's replies, your files or your account.
  - It's `termcode.log` in termcode's data folder (`~/.local/share/termcode`, `%APPDATA%\termcode`). Past 5 MB the older part moves to `termcode.log.1`.
  - Settings → About → **Open log** shows it in your file manager.
  - **Copy log** copies its last 500 lines, to paste into a message.
  - Linux: what other programs print (graphics drivers) now goes to `~/.local/state/termcode/output.log`.
- **The image store cleans up after itself**: <!-- show: settings-general -->
  - <!-- icon: grid --> Images you paste or drop into a chat are kept in termcode's `images` folder.
  - A minute after termcode opens, images older than 30 days that no asset, pin or note uses are removed.
  - Settings → General → Image store shows how many there are and their size.
  - **Clean up now** does the same at once. It asks first, saying how many and how much.

### Improved
- **Settings → General**: <!-- show: settings-general -->
  - Appearance shows each theme as a small picture in its own colours. Click one to switch.
  - **Check for updates** checks termcode and Claude Code at once.
  - Each shows its version, what the check found (up to date, an update, or couldn't check) and its Update button.
  - The update buttons in About and Claude tabs are gone. About keeps the version.
  - In Commands, "Check for updates" checks both too.
- **Resources sets the app apart from your workspaces**: <!-- show: resources -->
  - The app's own row is "termcode app", with its icon and an edge, under its own heading.
  - Your workspaces follow under theirs, so a workspace called "termcode" isn't taken for it.
  - Hover the app's row for what it counts: the window, terminal hosts and helpers like the voice engine.
  - <!-- icon: ram --> A workspace's footer says its figures are its tabs'.
  - Memory guard notices say "The termcode app" too.

### Fixed
- **Voice starts on every PC**:
  - Claude Code's new "trust this folder?" screen selects "No, exit" first, so voice stopped at once.
  - termcode now picks "Yes".

## 1.8.0 (2026-12-04)

### New
- **The viewer opens any text file**, not just Markdown. <!-- show: assets -->
  1. Click a file's path in the chat, in Docs or in the viewer itself.
  2. `.md` is rendered as before.
  3. `.txt`, logs, JSON, TOML, YAML, CSV, code, README, LICENSE, Makefile… show as they are, with line numbers.
  4. Select and copy work as in the chat; Edit and Save too.
  5. A binary file isn't shown: a notice says so.
  6. A file over 4 MB shows its first 1 MB, read-only.
- **Docs lists the project's own docs**: <!-- show: assets -->
  - <!-- icon: page --> Markdown and text at the project's root and in `docs/`, under "In the project".
  - Files git ignores are left out.
  - New files show up by themselves (a `git pull`, another program): when Docs opens, when you come back to the window, and every 10 seconds while it shows.
  - Click one to open it in the viewer.

### Fixed
- **Claude comes back by itself after a restart**:
  - Switching a Claude tab between Chat and Native resumes it in the other view, both ways.
  - So does the ↑ restart on a new Claude Code, for one tab or all.
  - Before, the tab could stop and wait for Enter or Resume.
- **Clicking a pin goes to it**:
  - <!-- icon: pin --> A pinned message: the chat scrolls to it and it flashes, as before.
  - A pinned selection, in a chat or a terminal: Find opens on its text and shows it. Esc closes Find.
  - In another tab or workspace: that tab shows first.
  - In the Native view, or a message no longer loaded: its text is found on screen instead.

## 1.7.0 (2026-12-04)

### New
- **Voice input in the Chat view**: talk, and your words go into the input. <!-- show: chat-mic -->
  1. <!-- icon: mic --> Click the mic under the input, talk, click it again to stop.
  2. Or hold Space in the input while you talk, and let go. A tap still types a space.
  3. The words go in at the cursor. You edit them and send; nothing is sent for you.
  4. Esc while it listens drops them, and the input goes back as it was.
- **How it works**: Claude Code's own dictation, in one hidden Claude for all tabs.
  - It needs a Claude.ai login (the one your Claude tabs use).
  - It uses about 150–300 MB while it runs; it's never sent a message.
  - The language follows Claude's own language setting.
  - When something's missing (a login, a microphone, SoX), a notice says what to do.
- **Settings → Voice**:
  - Turn voice input on or off.
  - Start its engine in the background after termcode opens, or when you first use the mic.
- **Commands** has "Start voice input" / "Stop voice input" and "Voice…".

## 1.6.0 (2026-12-03)

### New
- **Change profiles in Settings**: Settings → Workspace profiles lists every workspace with the
  four profiles beside it. <!-- show: workspace-header -->
  1. Click one to switch that workspace at once.
  2. A notice says what it now sets, as points.

### Improved
- **Profile icons everywhere** a profile shows: <!-- show: workspace-header -->
  - <!-- icon: checklist --> the profile dialog and the New workspace form;
  - <!-- icon: dumbbell --> the right-click menu's Profile… row;
  - <!-- icon: book --> Settings' list of the four;
  - <!-- icon: bolt --> the notice after a change.
- **Commands** has "Change this workspace's profile…" and "Workspace profiles…".

## 1.5.0 (2026-12-03)

### Improved
- **Workspace footer**: <!-- show: workspace-panel -->
  1. How many tabs run is on its left now, no longer under the name.
  2. What they use is on its right, sized to the panel: every figure when they fit, else the CPU.
  3. Double-click it to open Resources (the ⤢ button is gone).
- **Profiles**:
  - Click a workspace's profile icon to change its profile.
  - More room round the profile tag in the workspace header.
- **What's new** lists changes as numbered or bulleted points, with the app's own icons.

## 1.4.3 (2026-12-03)

### Improved
- **Profile icons**, in colour before each workspace's name (hover for the name):
  <!-- show: workspace-panel -->
  - <!-- icon: checklist --> Standard
  - <!-- icon: dumbbell --> Heavy
  - <!-- icon: book --> Research
  - <!-- icon: bolt --> Tasking
- The workspace header's profile tag has the same icon.
- A workspace's **+** and **⋯** are outlined buttons, easier to see and hit.

## 1.4.2 (2026-12-03)

### Fixed
- A right-click menu no longer lets the rows under it show their tooltips over it. The same
  goes for Settings and every dialog: what's underneath doesn't react to the pointer while
  they're open.

## 1.4.1 (2026-12-03)

### Improved
- **Workspace footer**: what a workspace's tabs use, at the bottom of its card, as an icon and a
  number each (hover for the words): <!-- show: workspace-panel -->
  - <!-- icon: cpu --> CPU
  - <!-- icon: ram --> RAM
  - <!-- icon: gpu --> GPU
  - <!-- icon: vram --> VRAM
- A stray click on it no longer opens Resources.

## 1.4.0 (2026-12-03)

### New
- **Quitting asks first when tabs are busy**: closing the window (or Quit termcode in the
  command palette) lists the busy tabs and why, the tabs waiting for a usage limit (they won't
  continue while termcode is closed) and the tabs that are idle. Pick **Quit now**, **Quit when
  Claude finishes** or **Cancel**. With nothing busy, termcode quits straight away, and every
  tab resumes next time.

### Improved
- **Settings, reorganized**: a sidebar of sections (General, Claude tabs, Sounds & alerts,
  Usage limits, Memory guard, Workspace profiles, Aliases, Status line, About), and every
  setting explained in a few short points instead of paragraphs.

## 1.3.0 (2026-12-03)

### New
- **How long Claude worked**: each folded run of steps in the chat ends with its time
  ("6 steps · 6 others · 2m 6s"), and the Steps tab shows what each step took. Under Claude's
  reply at the end of a turn, "✻ Worked for 4m 12s" counts from your message to that reply.
  Commands and agents Claude left running in the background aren't counted in it: each gets its
  own line below ("Background: npm test · ran 6m 3s", or "still running" until it ends). Older
  conversations you resume show the times their transcript records.

## 1.2.0 (2026-12-03)

### New
- **Drag tabs to reorder them**: press a tab in the tab row and move it; a line shows where it
  lands. Rows in the workspace panel drag the same way, and you can drag between the two.
  <!-- show: tab-strip -->
- **Add tabs from the workspace panel**: a **+** beside a workspace's ⋯ opens the new Claude tab
  or shell menu for that workspace. Double-click a workspace's name to rename it.
  <!-- show: workspace-panel -->
- **Image editor**: **Save editable…** keeps the image and its marks in one file you can drop
  back on termcode to keep editing; **Save PNG…** saves the image with the marks drawn in.

### Improved
- **Workspace menu, redesigned**: colours on the first row with ↑ ↓ to move the workspace,
  auto-continue as a real on/off switch, and Rename… just above Close workspace.
- **Profile dialog**: Profile… (or the profile tag in the workspace header) shows the four
  profiles side by side with a short description of each; nothing changes until Apply.
- Profile descriptions are now one line on who each is for, plus short bullets, everywhere
  they appear.
- The usage panel's auto-continue line shows this workspace's state and where it comes from,
  and a click turns it on or off for this workspace.

### Fixed
- **Send to Claude** in the image editor works in a Claude tab in the Native view too, and
  without any marks (it sends just the image).

## 1.1.0 (2026-12-03)

### New
- **Memory guard**: termcode keeps an eye on its own memory, each tab's processes and the PC's
  free memory. When something passes its limit, or grows by 2 GB within half a minute, a
  notice says who and how much, saves a memory report, and offers to restart termcode, put a
  Chat tab to sleep or stop a shell (it asks first). The limits and an off switch are in
  Settings → Memory guard.
- **"termcode closed unexpectedly"**: after a crash or a forced restart, the next start says
  when it happened, what was using the most memory and what was still running, before any tab
  starts. Pick **Start clean** (tabs wait until you start them), **Safe mode** (tabs start one
  at a time, and for 5 minutes a tab that runs away is put to sleep or stopped on its own) or
  **Continue normally**.
- **Workspace profiles**: Standard, Heavy (local AI models, image and video generation),
  Research and Tasking each set a workspace's memory limits, idle sleep, auto-continue,
  keeping the PC awake, alert sounds and shell scrollback in one go. Pick one in a workspace's
  menu (Profile…) or when you create it; Settings → Workspace profiles lists what each sets.
  <!-- show: workspace-panel -->
- **Workspace header**: a slim bar above the tabs shows the workspace you're in, its profile
  (click to change it), how many of its tabs are running (hover to see which), its
  auto-continue switch and a sound button. Every workspace can follow Settings' sounds or be
  muted on its own; a Tasking workspace can also keep its sounds on while Settings are muted.
  View ▾ → Workspace header hides it. <!-- show: workspace-header -->
- **Resources, rebuilt**: one table whose columns line up (Name, PID, CPU, RAM, GPU, VRAM and
  a 2-minute memory trend) in a larger pop-up. Click a column to sort, fold workspaces and
  tabs, right-click the header to hide columns, pin rows to the top (the pin shows on hover),
  or switch to one flat list of every process. The strip on top shows the whole PC: RAM, CPU
  and each core, GPU, VRAM and temperatures, wherever they can be read.
- **Claude Code updates**: termcode shows when a newer Claude Code is out, marks tabs still on
  the old one with a green ↑, and can update Claude Code and restart those tabs on the new
  version (it asks first when any are busy). Updates are by hand unless you turn on automatic
  restarts in Settings.

### Improved
- **Chat**: Claude's messages between its steps now show in the chat. Each run of steps
  between two messages folds into its own ▸ line, which opens just those steps in the Steps
  tab and follows Claude to its next run.
- The tab row's command search is a slim **Commands** button (Ctrl+Shift+P still opens it).
- Workspace panel: tab names start at the left edge; the unread or needs-you dot appears in
  front of a name only when there is one.
- The model picker closes with ×, Esc or a click outside it.
- Restart termcode lists which tabs are busy, and why.

### Fixed
- A Chat tab no longer stays "working" after a subagent or a background agent, so busy
  warnings name only the tabs that really are.
- The Resources view no longer lists another program under a tab whose Claude had stopped.

## 1.0.0 (2026-12-01)

The first stable version, published fresh: termcode is ready for everyday work on Windows and
Linux. From here, a version's first number changes only when an update needs something from
you (a reinstall, or settings that can't come along); new features raise the second.

### New
- **Welcome tour** on a first run: the workspaces, the tabs, Chat or Native, the sidebar, usage
  and where you type, then a card with everything else termcode does. It comes back at the next
  start until you tick "Don't show this again"; Help → Welcome tour (or the command palette)
  runs it any time.
- **Markdown viewer, wider**: the expand button in its header widens it over the window (Esc,
  a click outside it or × docks it again), and minimize keeps it as a chip in the status line
  that brings it back.

### Improved
- After an update, a notification at the bottom right offers **What's new**, instead of the
  pop-up opening by itself.
- Release pages and update checks no longer carry the development history.

## 0.4.0 (2026-12-01)

### New
- **Assets, rebuilt**: Images, Docs and Links each get their own list. Images show as
  thumbnails that wrap to the panel's width, as a list, or with details (size, pixels, when,
  where from); Docs and Links as a list or with details. <!-- show: assets -->
- **Links in Assets**: pages Claude fetched and links in your messages and Claude's replies
  are collected per tab and workspace. Paste a link (Ctrl+V) on the Links list to add one.
- **Select several assets** (the box at the top left): tick them, then drag them into the chat
  together, Add to chat, or Remove.
- **Drop files on the Assets panel** to add them there (it shows where to drop); a drop on the
  chat still attaches the file to your message.
- **Side quest** (was "By the way"): a Model menu that starts on Haiku at high effort, lists
  the models before you've asked anything, and sets the effort too. <!-- show: side-quest -->
- **What's new**: after an update termcode shows what changed, with Show me for each change
  to the window. It's also in the command palette and the View menu.

### Improved
- Assets: × (in a red box) at an item's top right and Save at its bottom right; removing
  asks right on the item instead of at the top of the panel.
- Pins, Notes and Assets: one search box with the This tab · This workspace · All switch as
  icons inside it; its placeholder says which is on.
- The workspace panel marks the shown tab with a band across the whole card, easy to read
  in every theme (no bar at its left). <!-- show: workspace-panel -->
- Tabs: names cut at the end, so a renamed tab or a first prompt keeps its first words, and a
  shell shows its parent and folder; a line between tabs; "working" no longer written out
  (the icon shows it). <!-- show: tab-strip -->
- Side quest: a shorter intro, and its question box stands out in every theme.

## 0.3.0 (2026-12-01)

### New
- **Split panes** (Ctrl+\\): a shell beside or below any tab, in the same folder. "Below" moves it
  under the tab, × closes it.
- **Go to line** (Ctrl+G) in the Chat view: jumps to a line of the conversation and flashes it.
- **Image annotator**: open an image from Assets and mark it up with rectangles, ellipses, arrows,
  freehand lines and numbered notes. termcode sends Claude the annotated copy, the original and
  the list of notes.
- **Default permission mode for new Claude tabs** (Settings → New Claude tabs). A tab keeps the
  mode it was last in; Shift+Tab cycles it.
- **Idle tabs sleep** after a set time (Settings → New Claude tabs, 15 minutes by default):
  termcode stops an idle Chat tab's Claude to free memory, and your next message wakes it with
  the whole conversation.
- **Claude Code update guard**: if Claude Code updates to a version termcode can't read yet, its
  tabs open in Claude's own screen (the Native view) until "Check Claude Code again" passes.
- **Low-memory warning**: when the PC runs short of memory termcode says so and names the biggest
  process, and starting or resuming a tab refuses with a message instead of crashing.
- The **model** each Claude tab runs shows on its tab.
- A draggable **scrollbar** in the chat, and an orange line while Claude is working.

### Improved
- A cleaner look: more contrast in Claude Light, deeper panels and brighter text in Claude Dark.
- Resource figures (CPU, RAM, GPU, VRAM) as small meters with steady, fixed-width numbers.
- The workspace panel: no "user@host" line; the vertical "WORKSPACES" strip only shows when the
  panel is hidden (‹ in its header hides it); headings in sentence case.

## 0.2.3 (2026-12-01)

### New
- **Tab icons**: every tab shows its state before its name, in the tab strip and the workspace
  panel: `>` a shell, ✳ Claude idle, ◐ Claude working, ✳ in amber when Claude needs you, ↻ while
  a tab waits for a usage limit to reset; dimmed when stopped. Claude's own mark is no longer
  repeated in the title.
- **Auto-continue on the workspace card**: "↻ Auto-continue on", or how many tabs are waiting and
  when they continue ("↻ 1 tab waiting · continues 18:39").
- **Right-click a workspace** to open its menu (as ⋯ does). Its "Auto-continue here" item turns
  auto-continue on or off for that workspace.

## 0.2.2 (2026-12-01)

### New
- `/config` (and `/settings`) in a Chat tab opens Claude Code's own settings screen in a pop-up,
  where Claude's default permission mode is set.

### Fixed
- Linux laptops with two graphics chips and a monitor on each: termcode now draws with the one
  the desktop uses. Drawing on the other one copied every frame between them and could freeze
  the mouse pointer for seconds. (Windows chooses the graphics chip itself; no change there.)

## 0.2.1 (2026-11-30)

### Fixed
- Clicks and selections in the Native view (Claude's own screen) could land up to three lines
  away from the pointer after scrolling with a touchpad.
- After scrolling, the underline of the hovered link stayed on the line the pointer was over
  before; the chat's Copy / Pin bar had the same lag.

### Improved
- The tab you're viewing is clearly marked in the workspace panel (an accent wash and bar, bold
  name). Before, it was hard to see in Claude Dark.

## 0.2.0 (2026-11-30)

### New
- **Auto-continue after usage limits**: when Claude's usage limit stops a tab mid-work, termcode
  sends it a short prompt a minute after the limit resets, and once more five minutes later if
  no turn started. Nothing runs and no model calls are made while it waits. A line above the
  input says when it will continue, with **Continue now** and **Don't continue**. On by default;
  turn it off everywhere (Settings → Usage limits, the usage panel, the command palette), for a
  workspace (its menu), or for one tab. The prompt it sends is editable.
- **Keep the PC awake** while termcode runs (on by default), so a waiting tab isn't stranded by
  automatic sleep. The screen still turns off and locks, and you can still put the PC to sleep
  yourself. If it slept past a reset, termcode asks before continuing those tabs (they continue
  after a minute unless you say not to). On Windows termcode also sets a wake timer for the
  reset, when the power plan allows wake timers.
- **Crowded tab strip**: tabs shrink to fit and stay readable; tabs that don't fit go into
  **▾ N**, which lists them, and the mouse wheel over the tabs steps through them all. It follows
  the window's size.
- `/mcp` in a Chat tab opens Claude Code's full MCP screen in a pop-up (`/mcp reconnect all` and
  other `/mcp` commands with arguments still run in the tab).
- `/rewind` and `/resume` are listed in the `/` menu.

### Fixed
- The Chat | Native switch in a tab's header was cut off with a long tab name in a narrow window.

## 0.1.1 (2026-11-28)

### Fixed
- Setup: the note about running without Node.js only shows when Node.js is missing.

## 0.1.0 (2026-11-28)

The first numbered version. What termcode does:

- **Claude Code as a chat** (the Chat view): Claude's replies with Markdown, tables, highlighted
  code and diffs; each turn's tool calls folded into one line ("14 steps · 6 commands, 4 reads,
  2 edits") and listed newest first in the sidebar's Steps tab; permission, question and plan
  cards that show the full command and ignore keys for a moment after they appear; model, effort
  and permission-mode pickers (Shift+Tab cycles the mode); a `/` and `@` input with Tab
  completion, prompt history and pasted images; rewind (the conversation, the code, or both);
  resume any past session; find (Ctrl+F); copy and pin on any message; commands and agents
  running in the background, with Show and Stop.
- **Claude's own screen one click away** (the Native view), with its status line (ccstatusline,
  built in) and a mark, sound and notification when Claude needs you or finishes. Claude Code
  commands that only work in its screen (`/login`, `/permissions`, `/hooks`, …) open in a
  pop-up; `/rc` turns on Remote Control.
- **Workspaces**, one per project folder, each with Claude and terminal tabs that keep running
  when you switch; colours, search, reordering, unread marks and "waiting" badges; what each
  workspace, tab and process uses (CPU, RAM, GPU, VRAM), with End process.
- **Sidebar**: usage limits with reset times and each tab's context, By the way (side questions
  that don't enter the conversation), Pins, Notes and Assets.
- Sounds and desktop notifications, the command palette (Ctrl+Shift+P), a built-in guide (`?`),
  themes (termcode, Claude Light, Claude Dark), whole-window zoom, a Markdown viewer and editor,
  and clickable file paths.
- **On Windows**: a setup wizard that can install Claude Code and Node.js, PowerShell and cmd
  tabs, Explorer for folders, image paste, and updates from inside the app.
