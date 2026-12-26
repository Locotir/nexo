class Nexo < Formula
  desc "Terminal coding harness"
  homepage "https://github.com/Locotir/nexo"
  version "0.3.5"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.5/nexo-macos-aarch64"
      sha256 "6fe44f1efc13f21f94854689fb617498e30f90658219e9bc242bc22f704a0416"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.5/nexo-macos-x86_64"
      sha256 "7c461682448e4dc6e6a4bd2fe74c764e4d7f4fb2bdd9b321d7f7cbe540024baf"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.5/nexo-linux-aarch64"
      sha256 "6a812acc191977cfe077d66d731fdfcb70075a415ee8bb790f97c037907be986"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.5/nexo-linux-x86_64"
      sha256 "c0a1a2074971d03c28d87eabe1f72904939b44f76268b03d6426e4aefc2685f1"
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
