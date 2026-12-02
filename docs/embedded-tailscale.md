# Embedded Tailscale in the Mac app

Status (2026-12-02): built and checked end to end, on a local test control
server and on the owner's real tailnet; not yet tried from an outside network
by the owner.

## Goal

A Mac that has no Tailscale installed, on any outside network, opens
Attaché, joins the owner's tailnet from inside the app, and reaches the
owner's hosts (their sshd, tmux and attache-cli) through it. This is what
the Android app does with `tsnet-bridge`; the Mac does it with the official
Swift package instead.

## Decisions the owner made

- Native Mac app, not a browser client (the browser client idea was
  dropped the same day).
- Joining the tailnet: an auth key, and a browser login too.
- Which hosts go through the embedded node is a switch on each host
  (`tailscale = true` in its `[[host]]` block), not a global rule and not
  inferred from the address.
- The user's own configuration is not edited: no change to
  `~/.ssh/config`, `known_hosts` or anything else outside the app.
- Raising the app's minimum macOS was allowed if needed; it was not needed.

## Pieces

```
Vendor/libtailscale                 submodule, pinned at dacde75
Scripts/build-tailscalekit.sh       → Vendor/TailscaleKit/TailscaleKit.framework
                                      (arm64 + x86_64, macOS 14.0; needs Go)
Attache/Tailscale/EmbeddedTailscale the node: start/stop/forget, state, login URL
Attache/Tailscale/TailscaleBridge   Unix socket ssh's ProxyCommand reaches it by
TailscaleProxy/main.swift           attache-ts-proxy, the ProxyCommand itself
Attache/Settings/TailscalePage      Settings → Tailscale
HostsPage / HostDraft / HostConfig  the per-host switch
SSHTarget.proxyCommand              -o ProxyCommand=… on master and data argv
Tools/TailscaleCheck/run.sh         end-to-end check (local, or --real)
```

The library is TailscaleKit, the official Swift package in
`tailscale/libtailscale` (`swift/`). Upstream's `make macos` builds arm64
only, for macOS 15.6; the release build is universal and the app supports
macOS 14, so the script builds the c-archive for both architectures and the
framework with `MACOSX_DEPLOYMENT_TARGET=14.0`. It compiled unchanged.

Browser login opens tsnet's `BrowseToURL` (from the LocalAPI IPN bus) in the
default browser with `NSWorkspace`. Not a web view.

## How a connection goes

```
ssh (child of the app) -o ProxyCommand="'…/attache-ts-proxy' '…/proxy.sock' %h %p"
  attache-ts-proxy connects to the app's Unix socket, sends "<host> <port>\n"
  the bridge waits for the node if it is still coming up (≤ 45 s)
  the bridge dials host:port through tsnet (hedged, see below)
  the bridge answers "OK\n" or "ERR <why>\n"; the helper prints <why> on
    ssh's stderr, so a failure reaches the person as a sentence
  then bytes are copied both ways
```

`ProxyCommand` rather than a loopback port like Android: the host name stays
the same, so `~/.ssh/config`, host key checking and the ControlPath all keep
working. Only the ControlMaster connection goes through the helper. A host
with the switch on gets a ControlPath of its own (`<destination>+ts`), so
turning the switch does not leave it riding a master opened the other way. A
command-line `ProxyCommand` beats a `ProxyJump` in the person's ssh config,
which is one more reason the switch is per host.

## Measured (2026-12-02, this MacBook)

- **Node up and first dial**: with an auth key, up in 4.8 s; this Mac's own
  tailnet address on port 22 answered `SSH-2.0-OpenSSH_10.3` within 1 s. The
  OS has no route into the tailnet here (the system tailscaled runs with
  `--tun=userspace-networking`), so that can only have gone through the
  embedded node; the system tailscaled hands such a connection on to the
  same local port.
- **Ephemeral identities do not survive**: four minutes after the first run
  the same state directory was back to `NeedsLogin`. The app's node is
  therefore not ephemeral; its login is kept in
  `~/.local/state/attache/tailscale` (0700).
- **tsnet's errors quote the auth key's id** (`invalid key: API key <id>
  not valid`). Everything tsnet logs goes through a pipe the app reads and
  masks before writing `tsnet.log`; errors shown in the UI are masked too.
- **`SSLKEYLOGFILE`**: tsnet honours it and writes its TLS session keys
  there, and the owner's shell sets it.
  - ~~The app must unset it before starting the node.~~ Disproved the same
    day on the real tailnet: TailscaleKit's Go runtime copies the
    environment when the framework loads, before `main`, and after
    `unsetenv` tsnet still warned it was writing to the shell's file.
  - What works: when the embedded node is on and the variable is set, the
    app drops it and executes itself again, once, as the first thing in
    `main.swift` (`dropKeyLogFileAndReexecIfNeeded`). The check sets the
    variable for its process and confirms on the real tailnet that no key
    file is written. (On the local test control there is no TLS at all, so
    only `--real` can show this.)
- **The first dial after the node comes up can hang.** On the real tailnet,
  right after up, the node is on the netmap cached from its last run (it
  logs Running before it logs in again) and peers' disco keys are still
  zero. A dial made then did not return within 40 s; a second dial a moment
  later connected in 0.8 s. With a 10 s wait the first dial worked.
  TailscaleKit's netmap type does not carry disco keys, so there is no clean
  "fresh netmap" signal to wait for. Instead the bridge hedges: if a dial has
  not finished after 4 s it dials again beside it, every 4 s, up to 25 s; the
  first to connect wins and late ones are closed. Measured after the fix:
  first connection 5.3 s, first after a restart 5.0 s.
- **ssh's ConnectTimeout** (from ssh starting to the banner) is 30 s for
  data connections and 45 s for the master on a proxied host, against 5 and
  10 for others: it has to hold the node coming up and the first handshake.
- **Names**: a full MagicDNS name and a short one both dial. A name resolves
  to the IPv6 tailnet address first, so a host whose sshd listens on IPv4
  only refuses it; give that host its tailnet IPv4 as HostName.
- **No processes on a timer**: an idle node, up on the local control, forked
  0 times in 60 s (kqueue `NOTE_FORK`; the counter itself counted 4 of 4 on
  a shell that forked four times).
- **macOS firewall**: tsnet opens a UDP port for direct paths, so macOS asks
  once whether the app may accept incoming connections. Allow it for direct
  connections; Deny still works, through DERP relays, more slowly. Unsigned
  test binaries are asked about again after every rebuild.

## Checking it

`Tools/TailscaleCheck/run.sh` compiles the app's own `EmbeddedTailscale` and
`TailscaleBridge` with the app's `attache-ts-proxy` beside them and drives
real `/usr/bin/ssh` through them. By default it uses libtailscale's
`tstestcontrol` (a control server, DERP and STUN on 127.0.0.1 that need no
auth key) with a fake host node forwarding to a throwaway loopback sshd: no
key, nothing on the real tailnet, nothing in `~/.ssh`. `--real` runs the same
checks against Tailscale's servers with this Mac's own tailnet address as the
far end; it spends the auth key in
`~/.local/state/attache/tailscale-test-authkey` once and keeps the node
(`attache-check`) in `~/.local/state/attache/tailscale-check`.

What it asserts: masking; hedged dialing with stand-in dials; the node comes
up; a connection made before that waits and goes through; the directory and
socket modes; the master comes up through the ProxyCommand, five commands
ride it without another bridge connection, 50 MB arrive byte-exact; a data
connection with no master still works; malformed requests get `ERR`; with the
node off ssh fails and says why; it comes back from the saved login with no
key; `tsnet.log` holds no key; no TLS key log is written.

`TransportCheck` covers the argv (the ProxyCommand on master and data
connections, the longer timeouts) and runs the ProxyCommand value the way ssh
does — `%` expansion, then `exec` through `/bin/sh` — with the helper and
the socket under paths holding a space, an accent, a `%` and a quote.
Mutations confirmed both halves bite. `HostBlocksCheck` covers
`tailscale = true` being written bare, kept byte for byte with its comment,
removed when turned off, and read back as `true` (it read back as `1`
before this change).

## Where things are kept

- `~/.config/attache.toml` (`SettingsFile`): `embedded_tailscale = true`,
  and `tailscale = true` in each `[[host]]` block that goes through it.
  Never the auth key, because that file goes into dotfiles.
- `~/.local/state/attache/tailscale/` (0700): tsnet's state, which is the
  node's identity after the first login, `proxy.sock` (0600) and `tsnet.log`.
