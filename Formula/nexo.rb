class Nexo < Formula
  desc "Terminal coding harness"
  homepage "https://github.com/Locotir/nexo"
  version "0.3.2"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.2/nexo-macos-aarch64"
      sha256 "4f8d3520044f03825117d9089358ad7423339fc506d9652e2641cc9b3af0ea07"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.2/nexo-macos-x86_64"
      sha256 "2d7c5c16e61be7869ea80cf7cea764f2fac5b060ba4aeb6df9dacf3611db96b3"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.2/nexo-linux-aarch64"
      sha256 "25b02e6be16f8911ab909d6885dc994289333e8f7eeadb51a12beb7774c586b9"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.2/nexo-linux-x86_64"
      sha256 "2a8dfcc9f6d7534e47ee6bf31c0813522ac71a6d51458e61014d6ae8f342c6db"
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
