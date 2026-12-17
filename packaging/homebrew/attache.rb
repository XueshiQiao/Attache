# typed: strict
# frozen_string_literal: true

# Attaché for Homebrew: the TUI and attache-host in one package (issue #53).
#
#   bin/attache-tui           the command people run
#   bin/attache-host           the same version; the TUI uses this one on
#                             this machine and copies nothing into ~/.local/bin
#   share/attache/dist/       attache-host for every platform, which the TUI
#                             installs on remote hosts over ssh
#
# Both binaries are built from the tagged source. The remote-host builds
# are cross-compiled (musl Linux, both Mac architectures), which Homebrew's
# Rust cannot do, so they come from the release asset CI publishes for the
# same tag. attache-web is not part of the package (the owner, 2026-12-09).
#
# To release: tag vX.Y.Z on main; CI builds, tests and publishes
# attache-host-dist-<cli version>.tar.gz, printing its sha256. Put the tag,
# both sha256 sums (the zeros) and the cli version below, and copy this file into the
# tap repository (Formula/attache.rb).
class Attache < Formula
  desc "Terminal client for tmux on every host, with each pane's AI agent"
  homepage "https://github.com/XueshiQiao/Attache"
  url "https://github.com/XueshiQiao/Attache/archive/refs/tags/vX.Y.Z.tar.gz"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000" # the tag's source
  license "MIT"
  head "https://github.com/XueshiQiao/Attache.git", branch: "main"

  depends_on "rust" => :build
  depends_on :macos
  depends_on "tmux"

  resource "dist" do
    url "https://github.com/XueshiQiao/Attache/releases/download/vX.Y.Z/attache-host-dist-CLI_VERSION.tar.gz"
    sha256 "0000000000000000000000000000000000000000000000000000000000000000" # printed by CI
  end

  def install
    system "cargo", "install", *std_cargo_args(path: "host")
    system "cargo", "install", *std_cargo_args(path: "tui")
    resource("dist").stage { (share/"attache/dist").install Dir["*"] }
  end

  def caveats
    <<~EOS
      Settings are in ~/.config/attache/config.toml; what the programs make
      for themselves is under ~/.local/state/attache/.
    EOS
  end

  test do
    assert_match "\"protocol\"", shell_output("#{bin}/attache-host version")
    assert_path_exists share/"attache/dist/version.txt"
  end
end
