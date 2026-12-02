class Nexo < Formula
  desc "Terminal coding harness"
  homepage "https://github.com/Locotir/nexo"
  version "0.3.0"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.0/nexo-macos-aarch64"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.0/nexo-macos-x86_64"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.0/nexo-linux-aarch64"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.0/nexo-linux-x86_64"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  def install
    # the release file is the bare program: install it under its real name
    bin.install Dir["nexo-*"].first => "nexo"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/nexo --version")
  end
end
