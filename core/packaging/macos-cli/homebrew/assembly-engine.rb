# Homebrew formula for the Assembly Pro Engine command-line tool (`assembly`).
#   brew install assembly-pro/tap/assembly-engine
# Prebuilt downloads from https://github.com/Assembly-Pro/engine/releases (Apple silicon and Intel each get
# their own; the optional 3D helper comes along). Homebrew does not quarantine formula downloads, so the
# not-yet-notarized binaries run without a Gatekeeper prompt.
# Template: packaging/macos-cli/build-release.sh fills in the version, URLs and SHA-256s; the filled-in
# copy is published as Formula/assembly-engine.rb in the tap repository Assembly-Pro/homebrew-tap.
class AssemblyEngine < Formula
  desc "Agent-native video editing and motion graphics engine for the command line"
  homepage "https://github.com/assembly-pro/engine"
  version "@VERSION@"
  license "AGPL-3.0-only"

  on_arm do
    url "@BASE_URL@/assembly-engine-@VERSION@-macos-arm64.tar.gz"
    sha256 "@ENGINE_SHA256_ARM64@"

    resource "3d-helper" do
      url "@BASE_URL@/assembly-engine-3d-helper-@VERSION@-macos-arm64.tar.gz"
      sha256 "@HELPER_SHA256_ARM64@"
    end
  end

  on_intel do
    url "@BASE_URL@/assembly-engine-@VERSION@-macos-x86_64.tar.gz"
    sha256 "@ENGINE_SHA256_X86_64@"

    resource "3d-helper" do
      url "@BASE_URL@/assembly-engine-3d-helper-@VERSION@-macos-x86_64.tar.gz"
      sha256 "@HELPER_SHA256_X86_64@"
    end
  end

  depends_on macos: :big_sur

  def install
    # The engine finds the 3D helper next to its own executable, so both stay in libexec and
    # bin/assembly is a small exec script (a symlink would hide libexec from the engine).
    libexec.install Dir["libexec/assembly-engine/*"]
    resource("3d-helper").stage do
      libexec.install Dir["libexec/assembly-engine/*"]
      (doc/"3d-helper").install Dir["share/doc/assembly-engine/3d-helper/*"]
    end
    libexec.install "install-check.sh", "install.sh"
    bin.write_exec_script libexec/"assembly"
    doc.install Dir["share/doc/assembly-engine/*"]
    pkgshare.install "share/assembly-engine/claude-code-plugin"
  end

  def caveats
    <<~EOS
      Check the install (GPU, 3D helper, fonts, one test still):
        #{opt_libexec}/install-check.sh
      Optional, once, for `assembly replay` (needs Node.js 20+):
        #{opt_libexec}/install.sh --setup-replay
      Give Claude Code the skill:
        claude plugin marketplace add #{opt_pkgshare}/claude-code-plugin
        claude plugin install assembly-pro-engine@assembly-pro-engine-local
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/assembly --version")
    system bin/"assembly", "--help"
  end
end
