class Nexo < Formula
  desc "Terminal coding harness"
  homepage "https://github.com/Locotir/nexo"
  version "0.3.3"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.3/nexo-macos-aarch64"
      sha256 "cbf5f6f7a877a91220e219fdf7a9f494823d8861bb426b95b228ae9dc3d0caa2"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.3/nexo-macos-x86_64"
      sha256 "1e524ba03a0aaedddf5581b0c7d558f626083d5b3aca023036d3c2dbc64b2ece"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.3/nexo-linux-aarch64"
      sha256 "5f828705c134a3711a4bbdbe2932e261b8e74c7bd0442513989610c4f16a6476"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.3/nexo-linux-x86_64"
      sha256 "8d88521d5213d22b37f21433a5bd4ce2617fa4fc4cb7999ebe9d2a2493128a3c"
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
