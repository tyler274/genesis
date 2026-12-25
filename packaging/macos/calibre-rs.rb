class CalibreRs < Formula
  desc "Genesis: As I've Written (calibre-rs) — pure-Rust e-book library, OPDS server, reader, AI audiobook studio, and full-DB backups"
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
           "--package", "calibre-cli",
           "--package", "calibre-server",
           "--package", "calibre-devices"

    bin.install "target/release/calibredb-rs"
    bin.install "target/release/ebook-convert-rs"
    bin.install "target/release/audiobook-rs"
    bin.install "target/release/calibre-server-rs"
    bin.install "target/release/calibre-migrate-rs"

    if (buildpath/"crates/calibre-web/dist").directory?
      (pkgshare/"web").install Dir["crates/calibre-web/dist/*"]
    end
  end

  service do
    run [
      opt_bin/"calibre-server-rs",
      "--host", "127.0.0.1",
      "--port", "8080",
      "--library", var/"calibre-rs/library",
      "--state-dir", var/"calibre-rs/state",
      "--web-dir", opt_pkgshare/"web",
      "--auth-required",
    ]
    keep_alive true
    working_dir var/"calibre-rs"
    log_path var/"log/calibre-rs.log"
    error_log_path var/"log/calibre-rs.err.log"
  end

  def post_install
    (var/"calibre-rs/library").mkpath
    (var/"calibre-rs/state").mkpath
  end

  test do
    assert_match "calibredb-rs", shell_output("#{bin}/calibredb-rs --help")
    assert_match "calibre-server-rs", shell_output("#{bin}/calibre-server-rs --help")
  end
end
