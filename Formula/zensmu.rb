class Zensmu < Formula
  desc "Rust CLI, live TUI, and unprivileged GUI for AMD Ryzen SMU control and telemetry"
  homepage "https://github.com/brauliobo/zensmu"
  version "0.13.14"
  license "MIT"

  depends_on :linux
  depends_on arch: :x86_64

  url "https://github.com/brauliobo/zensmu/releases/download/v#{version}/zensmu-v#{version}-x86_64-unknown-linux-gnu.tar.gz"
  sha256 "ebb30e465216892a60afdd4dd903e46acd5aed6eb54eaad1d23a0b74e9fc1127"

  livecheck do
    url :stable
    strategy :github_latest
  end

  def install
    bin.install "zensmu", "zensmu-gui"
    man1.install "man/zensmu.1"
    pkgshare.install "packaging"
    generate_completions_from_executable(bin/"zensmu", "completions")
  end

  def caveats
    <<~EOS
      zensmu requires the ryzen_smu Linux kernel module (/sys/kernel/ryzen_smu_drv).
      On atomic distros (Bazzite, Bluefin, Aurora, Silverblue), ryzen_smu may already
      be included in your image or can be layered separately via rpm-ostree / kmod.

      Check driver status anytime with:
        zensmu driver status

      Bundled systemd units, PolicyKit policy, desktop entry, and ryzen_smu DKMS
      sources are installed under:
        #{opt_pkgshare}/packaging
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/zensmu --version")
    assert_match "AMD Ryzen SMU", shell_output("#{bin}/zensmu --help")
  end
end
