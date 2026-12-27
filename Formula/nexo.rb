class Nexo < Formula
  desc "Terminal coding harness"
  homepage "https://github.com/Locotir/nexo"
  version "0.3.6"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.6/nexo-macos-aarch64"
      sha256 "1b03a946445c8f0bbb5663d442d4944697b58fb2f255c1759374327398825e44"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.6/nexo-macos-x86_64"
      sha256 "327dbd571436ff5eccd9b0ad5de35b4ccc21cc9d5c353eb95af6afadfa350b7d"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.6/nexo-linux-aarch64"
      sha256 "74a8ca8ad28f76000cdace65c59fe4d9478006f7149a3ca83f9a0a6c7f1db4be"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.6/nexo-linux-x86_64"
      sha256 "2dd48d777204bc5fef36642a753c12e52117967c601cdc75978193bd427ba6c6"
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
