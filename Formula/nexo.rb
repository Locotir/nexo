class Nexo < Formula
  desc "Terminal coding harness"
  homepage "https://github.com/Locotir/nexo"
  version "0.3.8"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.8/nexo-macos-aarch64"
      sha256 "949bb102caec20b3b209c7457ace23c6833fcc79d491e595f2504ebec16659db"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.8/nexo-macos-x86_64"
      sha256 "dcd5403358506e5f911564ffc228b49bc5bf018787a5ab99d276e189da3b5e42"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.8/nexo-linux-aarch64"
      sha256 "d8f1e717afe21bff61540c7a4a3d48f563f349fb72c81c008f4f0caa403cbc02"
    end
    on_intel do
      url "https://github.com/Locotir/nexo/releases/download/v0.3.8/nexo-linux-x86_64"
      sha256 "b16936ceee668e0fbad3aa40ea485386fab1c4e6490631445e723a0e3ff1a763"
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
