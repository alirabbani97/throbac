# Contributing to throbac

Thanks for helping. Bug reports, fixes and features are all welcome.

## Before you start

1. **Bugs:** open an issue with the bug form. Include your throbac version (Settings → About),
   your OS, and the steps that show the bug.
2. **Features or bigger changes:** open an issue first, so we can agree on the shape before you
   spend time on it.
3. **Small fixes** (typos, clear bugs): send a pull request straight away.
4. **Security problems:** don't open a public issue; see [SECURITY.md](SECURITY.md).

Issues labelled `good first issue` are a good place to start.

## The code

All of it is in `app/`, a Cargo workspace of three crates (they kept their names from before
the app was renamed):

- `termcode-iced`: the app itself (iced 0.14): windows, views, Settings, panels.
- `termcode-chat`: the Chat view's logic: the conversation, history, rendering, settings.
- `termcode-core`: terminals (PTY and the terminal grid), Claude Code's machine interface,
  workspaces, processes.

## Building and checking

Install Rust from [rustup.rs](https://rustup.rs) (CI uses 1.95.0). On Ubuntu also:

```sh
sudo apt install libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev libxcb1-dev
```

Then, from `app/`:

```sh
cargo run -p termcode-iced                          # run the app
cargo fmt --all                                     # format
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CI runs these for every pull request: all three on Linux, and clippy plus the termcode-core and
termcode-chat tests on Windows. If you change
Windows-only code, `cargo check --target x86_64-pc-windows-msvc -p termcode-iced` catches most
mistakes without a Windows PC.

To run the app hidden (on Xvfb, for example), use Vulkan's software driver:
`WGPU_BACKEND=vulkan VK_LOADER_DRIVERS_SELECT=*lvp*`. Software OpenGL draws some icons wrong.

## Pull requests

**Hard rule:** one issue, one commit. Not more, not less. Squash your work into one commit before
you open the pull request.

1. Keep a pull request to one change, and say in its description what a user would notice.
2. Add or update tests where the change has logic to test.
3. Comments say why the code does something, not what changed or when. History belongs in the
   commit message.
4. Text the app shows (Settings, dialogs, notices, the guide) is short: numbered steps and
   bullets rather than paragraphs.
5. Don't bump the version or edit `launcher/public/CHANGELOG.md`; the maintainer does that when
   the change ships.

## License

A contribution you send is offered under the same licenses as throbac (MIT or Apache-2.0, at your
choice), unless you say otherwise.
