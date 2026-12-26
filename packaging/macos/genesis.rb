class Genesis < Formula
  desc "Genesis: As I've Written — pure-Rust e-book library, OPDS server, reader, AI audiobook studio, and full-DB backups"
  homepage "https://github.com/tyler274/genesis"
  url "https://github.com/tyler274/genesis/archive/refs/tags/v0.1.0.tar.gz"
  sha256 "PLACEHOLDER_REPLACE_ON_RELEASE"
  license "GPL-3.0-or-later"
  head "https://github.com/tyler274/genesis.git", branch: "main"

  depends_on "rust" => :build
  depends_on "pkg-config" => :build
  depends_on "openssl@3"
  depends_on "sqlite"

  def install
    system "cargo", "build", "--release", "--locked",
           "--package", "genesis-cli",
           "--package", "genesis-server",
           "--package", "genesis-devices"

    bin.install "target/release/genesis-db"
    bin.install "target/release/genesis-convert"
    bin.install "target/release/genesis-audiobook"
    bin.install "target/release/genesis-server"
    bin.install "target/release/genesis-migrate"

    if (buildpath/"crates/genesis-web/dist").directory?
      (pkgshare/"web").install Dir["crates/genesis-web/dist/*"]
    end
  end

  service do
    run [
      opt_bin/"genesis-server",
      "--host", "127.0.0.1",
      "--port", "8080",
      "--library", var/"genesis/library",
      "--state-dir", var/"genesis/state",
      "--web-dir", opt_pkgshare/"web",
      "--auth-required",
    ]
    keep_alive true
    working_dir var/"genesis"
    log_path var/"log/genesis.log"
    error_log_path var/"log/genesis.err.log"
  end

  def post_install
    (var/"genesis/library").mkpath
    (var/"genesis/state").mkpath
  end

  test do
    assert_match "genesis-db", shell_output("#{bin}/genesis-db --help")
    assert_match "genesis-server", shell_output("#{bin}/genesis-server --help")
  end
end
