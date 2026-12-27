class Nexo < Formula
  desc "Terminal coding harness"
  homepage "https://github.com/Locotir/nexo"
  version "0.3.7"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.7/nexo-macos-aarch64"
      sha256 "a134f74395332eeb1623762fae254ac9dd3ebd6d4d7e0ae6222cb1ad983f25de"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.7/nexo-macos-x86_64"
      sha256 "977edaaaea9814988a94cc36fccef94be28feecf34414589febd7fe7d94ea0b8"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.7/nexo-linux-aarch64"
      sha256 "8cdd7e783e01e8f4b9462ba8d5b4632e461e436285ba08146bf29530ef2f99ea"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.7/nexo-linux-x86_64"
      sha256 "da62c8ce83b68c5a7832cdde0b9f50119104aecfc2168c6899aa15d3f017724c"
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
