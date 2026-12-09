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
`~/.config/attache/config.toml`), build all four release binaries into `cli/dist/`:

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

## Packaging (Homebrew)

`packaging/homebrew/attache.rb` installs one package (issue #53):
`bin/attache-tui`, `bin/attache-cli` of the same version, and
`share/attache/dist/` with attache-cli for every platform. On the machine it
is installed on, the TUI uses the `attache-cli` beside it and copies nothing
into `~/.local/bin`; it installs attache-cli into `~/.local/bin` only on
remote hosts, from `share/attache/dist/`. attache-web is not packaged.

The remote-host builds are cross-compiled, which Homebrew's Rust cannot do,
so a `v*` tag makes CI publish them as `attache-cli-dist-<version>.tar.gz`
on the release (its sha256 is in the job's log). Put the tag, the source
tarball's and the asset's sha256 and the cli version into the formula and
copy it into the tap, `XueshiQiao/homebrew-tap` (`Formula/attache.rb`; its
cask pipeline does not cover formulae). Users install with
`brew install XueshiQiao/tap/attache`. Nothing at run time downloads anything.
v2.0.0 is the first release published this way.
