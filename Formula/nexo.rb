class Nexo < Formula
  desc "Terminal coding harness"
  homepage "https://github.com/Locotir/nexo"
  version "0.3.4"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.4/nexo-macos-aarch64"
      sha256 "a099fb03304f1231baa2ea49873049ec5fe86bac5f94856be963bc3d06bafe1b"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.4/nexo-macos-x86_64"
      sha256 "5eec55c3322a33c4d0e5d0697f825410e10bd0fbd7b083aa057b9a9a7c9ba35d"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.4/nexo-linux-aarch64"
      sha256 "9773788427d5566b55b30009ace496f4aa4c09c705a78b394ef7dd9de2d16815"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.4/nexo-linux-x86_64"
      sha256 "8551861653af21861b5c5e7f4d1c0c8b1769e1f5b41abd0e45466733f87d3af8"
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
