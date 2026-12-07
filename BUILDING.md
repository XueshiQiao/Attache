# Building Attaché

Building `attache-tui`, `attache-cli` and `attache-web` needs only a Rust
toolchain (`cargo`) and `tmux` (3.5+ recommended) — no Xcode and no git
submodules.

## Building `attache-tui` and `attache-cli`

```sh
git clone https://github.com/XueshiQiao/Attache.git
cd Attache

# 1. Build and install attache-cli locally
(cd cli && cargo build --release && mkdir -p ~/.local/bin && cp target/release/attache-cli ~/.local/bin/attache-cli)
~/.local/bin/attache-cli setup

# 2. Build and run attache-tui (run outside the target tmux server)
(cd tui && cargo build --release)
tui/target/release/attache-tui
```

`attache-tui` refuses to start inside a pane of the tmux server it would
attach to (it would draw itself inside itself). Use `-L <name>` to attach to a
non-default tmux server.

### Multi-platform `attache-cli` for remote SSH hosts

If you connect `attache-tui` to remote machines over SSH (`[[host]]` in
`~/.config/attache-tui.toml`), build all four release binaries into `cli/dist/`:

```sh
(cd cli && ./build-all.sh)
```

This builds `darwin-arm64`, `darwin-x86_64`, `linux-aarch64` and `linux-x86_64`
(static musl builds) and writes `cli/dist/version.txt`. When `attache-tui`
connects to this machine or any SSH host, it automatically installs or upgrades
`~/.local/bin/attache-cli` from `cli/dist/` (never downgrading a newer binary).

## Building `attache-web`

```sh
(cd web && cargo build --release)
web/target/release/attache-web
```

`attache-web` locates `attache-tui` via `--tui PATH`, alongside itself, in
`~/.local/bin/attache-tui`, or at `tui/target/release/attache-tui`. See
[web/README.md](web/README.md) for SSH tunneling and security details.

## Running tests

```sh
(cd cli && cargo test)
(cd tui && cargo test)
```

When verifying changes manually against tmux, **test against a throwaway tmux
*server*, never a throwaway session**, and pass `-L` on every single command —
the create, every query, and the cleanup. Leaving `-L` off any one command sends
that command to your default server holding real work.

```sh
tmux -L attache-test -f /dev/null new-session -d -s probe
tmux -L attache-test kill-server
```

`TMUX_TMPDIR` is **not** an isolation mechanism on its own: on tmux 3.6a it is
honoured only when `-L` is also given, and silently ignored otherwise.
[AGENTS.md](AGENTS.md) records the architecture invariants and standalone checks.

---

## Building the native macOS app (optional / legacy)

The repository also includes the earlier native macOS app under `Attache/`,
which is not currently the primary focus. Building it requires Xcode, `tmux`,
[XcodeGen](https://github.com/yonaskolb/XcodeGen) (`brew install xcodegen`),
and the `Vendor/libghostty-spm` submodule:

```sh
git clone --recurse-submodules https://github.com/XueshiQiao/Attache.git
cd Attache
# Or, if already cloned without submodules:
# git submodule update --init --recursive

(cd cli && ./build-all.sh)
xcodegen generate
xcodebuild -project Attache.xcodeproj -scheme Attache -configuration Debug \
  -destination 'platform=macOS,arch=arm64' -derivedDataPath /tmp/dd \
  CODE_SIGNING_ALLOWED=NO CODE_SIGNING_REQUIRED=NO build

/tmp/dd/Build/Products/Debug/Attaché.app/Contents/MacOS/Attache
```

Run the binary directly rather than `open`-ing the bundle — stdout stays
attached, which is where the app's log lands.

### macOS app notes

- **The app is `Attaché`; everything you type at it is `Attache`.** The accent
  is on the product only — `Attaché.app`, the menu bar, Finder. The repository,
  the source folder, the target, the scheme, the bundle identifier
  (`me.xueshi.attache`) and the executable inside the bundle are plain ASCII.
- **`project.yml` is the project; `Attache.xcodeproj` is a build artifact.**
  It is gitignored and XcodeGen regenerates it. `Scripts/normalize-libghostty.sh`
  also requires `xcodegen generate` after edits.
- **The app sandbox must stay off.** `ENABLE_APP_SANDBOX: NO` in `project.yml`
  is required so the app can spawn tmux and reach `/private/tmp/tmux-<uid>/`.
- **`SWIFT_ACTIVE_COMPILATION_CONDITIONS: "DEBUG $(inherited)"`** on the Debug
  configuration keeps `Attache/Debug/` and `#if DEBUG` paths compiled in.
- **`libghostty-spm`** is a git submodule pinned to a known-good commit; if
  `Vendor/libghostty-spm` is empty, project generation fails.
- Standalone tmux layer checkers can be run directly with `swiftc`, for example:
  ```sh
  swiftc -O -o /tmp/layoutcheck Attache/Tmux/TmuxLayout.swift Tools/LayoutCheck/main.swift
  /tmp/layoutcheck
  ```
