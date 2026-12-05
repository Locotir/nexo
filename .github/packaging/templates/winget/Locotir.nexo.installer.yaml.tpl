# yaml-language-server: $schema=https://aka.ms/winget-manifest.installer.1.6.0.schema.json
PackageIdentifier: Locotir.nexo
PackageVersion: @VERSION@
InstallerType: portable
Commands:
- nexo
Installers:
- Architecture: x64
  InstallerUrl: https://github.com/Locotir/nexo/releases/download/v@VERSION@/nexo-windows-x86_64.exe
  InstallerSha256: @SHA_WINDOWS_X86_64_UPPER@
- Architecture: arm64
  InstallerUrl: https://github.com/Locotir/nexo/releases/download/v@VERSION@/nexo-windows-aarch64.exe
  InstallerSha256: @SHA_WINDOWS_AARCH64_UPPER@
ManifestType: installer
ManifestVersion: 1.6.0
