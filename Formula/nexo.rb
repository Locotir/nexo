class Nexo < Formula
  desc "Terminal coding harness"
  homepage "https://github.com/Locotir/nexo"
  version "0.3.1"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.1/nexo-macos-aarch64"
      sha256 "1d09591d14816afa4d03058c183d4820cba62d336eaa91f816f8d6e3f139bd46"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.1/nexo-macos-x86_64"
      sha256 "b45abfc64e259f317b8a9091d00220d91ec002f4e2700e91081130503f5e070c"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.1/nexo-linux-aarch64"
      sha256 "e44cf1516ce4ee37e6617058521575ad6536c311ab31cfc03db01139a29ec063"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.1/nexo-linux-x86_64"
      sha256 "cfa35777dba2123c9639332f10d429cee442770d7bee4bf0f73a079ddf0446ae"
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
