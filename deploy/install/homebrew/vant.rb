class Vant < Formula
  desc "Zero-VPN, Scoped Remote GPU Sharing and Coding-Agent Gateway"
  homepage "https://github.com/John-Varghese-EH/Vant"
  version "2.0.0"
  license "Apache-2.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/John-Varghese-EH/Vant/releases/download/v2.0.0/vant-aarch64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_ARM64_SHA256"
    else
      url "https://github.com/John-Varghese-EH/Vant/releases/download/v2.0.0/vant-x86_64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_X86_64_SHA256"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/John-Varghese-EH/Vant/releases/download/v2.0.0/vant-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "REPLACE_WITH_LINUX_ARM64_SHA256"
    else
      url "https://github.com/John-Varghese-EH/Vant/releases/download/v2.0.0/vant-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "REPLACE_WITH_LINUX_X86_64_SHA256"
    end
  end

  def install
    bin.install "vant"
    bin.install "vantd"
  end

  test do
    assert_match "ANTHROPIC_BASE_URL", shell_output("#{bin}/vant env claude --shell bash")
  end
end
