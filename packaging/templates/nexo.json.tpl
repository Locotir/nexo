{
    "version": "@VERSION@",
    "description": "Terminal coding harness",
    "homepage": "https://github.com/Locotir/nexo",
    "license": "Apache-2.0",
    "architecture": {
        "64bit": {
            "url": "https://github.com/Locotir/nexo/releases/download/v@VERSION@/nexo-windows-x86_64.exe#/nexo.exe",
            "hash": "@SHA_WINDOWS_X86_64@"
        },
        "arm64": {
            "url": "https://github.com/Locotir/nexo/releases/download/v@VERSION@/nexo-windows-aarch64.exe#/nexo.exe",
            "hash": "@SHA_WINDOWS_AARCH64@"
        }
    },
    "bin": "nexo.exe",
    "checkver": {
        "github": "https://github.com/Locotir/nexo",
        "regex": "tag/v([\\d.]+)"
    },
    "autoupdate": {
        "architecture": {
            "64bit": {
                "url": "https://github.com/Locotir/nexo/releases/download/v$version/nexo-windows-x86_64.exe#/nexo.exe"
            },
            "arm64": {
                "url": "https://github.com/Locotir/nexo/releases/download/v$version/nexo-windows-aarch64.exe#/nexo.exe"
            }
        },
        "hash": {
            "url": "https://github.com/Locotir/nexo/releases/download/v$version/SHA256SUMS",
            "regex": "$sha256\\s+$basename"
        }
    }
}
