# Building Attaché

Building `attache-tui`, `attache-host` and `attache-web` needs only a Rust
toolchain (`cargo`) and `tmux` (3.5+ recommended) — no Xcode and no git
submodules.

## Building `attache-tui` and `attache-host`

```sh
git clone https://github.com/XueshiQiao/Attache.git
cd Attache

# 1. Build and install attache-host locally
(cd host && cargo build --release && mkdir -p ~/.local/bin && cp target/release/attache-host ~/.local/bin/attache-host)
~/.local/bin/attache-host setup

# 2. Build and run attache-tui (run outside the target tmux server)
(cd tui && cargo build --release)
tui/target/release/attache-tui
```

`attache-tui` refuses to start inside a pane of the tmux server it would
attach to (it would draw itself inside itself). Use `-L <name>` to attach to a
non-default tmux server.

### Multi-platform `attache-host` for remote SSH hosts

If you connect `attache-tui` to remote machines over SSH (`[[host]]` in
`~/.config/attache/config.toml`), build `attache-host` for both kinds of Mac into
`host/dist/`:

```sh
(cd host && ./build-all.sh)
```

This builds `darwin-arm64` and `darwin-x86_64` and writes
`host/dist/version.txt`. Linux is commented out in the script for now: it has
never been tested there. When `attache-tui`
connects to this machine or any SSH host, it automatically installs or upgrades
`~/.local/bin/attache-host` from `host/dist/` (never downgrading a newer binary).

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
(cd host && cargo test)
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

## Packaging (Homebrew)

Three places build, each for its own purpose:

| where | what | for |
|---|---|---|
| CI, on every push | the TUI and `attache-host`, both kinds of Mac | trying it; on a `v*` tag, everyone who installs |
| a user's computer | nothing | `brew install` downloads what CI built |
| this checkout | whatever you are working on | your own runs only, never handed out |

`packaging/build-release.sh` is the one script that makes what is handed out:
`attache-<version>-macos.tar.gz`, with both programs for both kinds of Mac.
`packaging/homebrew/attache.rb` puts it in place as one package (issue #53):
`bin/attache-tui`, `bin/attache-host` of the same release, and
`share/attache/dist/` with `attache-host` for remote Macs. On the machine it
is installed on, the TUI uses the `attache-host` beside it and copies nothing
into `~/.local/bin`; it installs `attache-host` into `~/.local/bin` only on
remote hosts, from `share/attache/dist/`. Nothing at run time downloads
anything. attache-web is not packaged.

### Releasing

1. Set the version in `tui/Cargo.toml`, let `cargo build` write it to
   `Cargo.lock`, commit, tag `vX.Y.Z` and push both. The tag must be the TUI's
   version; CI stops otherwise.
2. CI tests, builds and publishes the archive on the release, printing its
   sha256. A run no machine took for want of capacity can be run again; nothing
   was published.
3. Put the version (twice in the `url`) and the sha256 into the formula, copy
   it into the tap, `XueshiQiao/homebrew-tap` (`Formula/attache.rb`; its cask
   pipeline does not cover formulae), and write the release's notes.

Releases up to v2.1.0 were built from source by Homebrew on each user's
computer, and carried `attache-host` for Linux too.
