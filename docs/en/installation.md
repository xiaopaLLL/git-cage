# Installation

[git-cage](../../README.md) · [简体中文](../zh/installation.md)

## Latest published release

The scripts below install the **latest [GitHub Release](https://github.com/xiaopaLLL/git-cage/releases/latest)**. If you need a feature that has only landed on `main`, [build from main](#development-build-from-main-rust-189) instead.

**Linux / macOS**

```sh
curl -fsSL https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.sh | sh
```

**Windows (PowerShell)**

```powershell
irm https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.ps1 | iex
```

Run `cage --version` to check which version your shell uses. If you see an older version, compare the installer's destination with `type -a cage` in Bash or `Get-Command cage -All` in PowerShell.

<details>
<summary>Install paths, version pins and downgrade protection</summary>

The scripts verify the archive's SHA-256 checksum and run the candidate before replacing the executable.

| Setting | Effect |
| --- | --- |
| `CAGE_INSTALL_DIR` | Override the default directory, `~/.local/bin` on Linux and macOS or `%LOCALAPPDATA%\git-cage\bin` on Windows. |
| `CAGE_VERSION=vX.Y.Z` | Pin a published release with a matching archive and checksum. |
| `CAGE_NO_MODIFY_PATH=1` | On Windows, skip adding the directory to the user and process PATH. |
| `CAGE_ALLOW_DOWNGRADE=1` | Allow installation when the destination or the active executable on PATH is newer. |

</details>

## Development build from main (Rust 1.89+)

Set `CAGE_CHANNEL=main` to build the remote `main` branch with Cargo. Leave `CAGE_VERSION` unset. This works before a release is published.

```sh
curl -fsSL https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.sh | CAGE_CHANNEL=main sh
```

```powershell
$env:CAGE_CHANNEL = "main"
try { irm https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.ps1 | iex }
finally { Remove-Item Env:CAGE_CHANNEL }
```

If Cargo already manages your active installation, update it directly to keep a single copy.

```sh
cargo install --git https://github.com/xiaopaLLL/git-cage --branch main --locked --force
```

## `cargo-binstall`

```sh
cargo binstall git-cage
```

## Pre-built binaries

Download the archive and SHA-256 checksum for your platform from the [GitHub Releases](https://github.com/xiaopaLLL/git-cage/releases) page:

- **Linux (`x86_64-unknown-linux-gnu`)**: `cage-x86_64-unknown-linux-gnu.tar.gz`
- **Static Linux (`x86_64-unknown-linux-musl`)**: `cage-x86_64-unknown-linux-musl.tar.gz` when available
- **macOS Apple Silicon (`aarch64-apple-darwin`)**: `cage-aarch64-apple-darwin.tar.gz`
- **macOS Intel (`x86_64-apple-darwin`)**: `cage-x86_64-apple-darwin.tar.gz`
- **Windows (`x86_64-pc-windows-msvc`)**: `cage-x86_64-pc-windows-msvc.zip`

Extract `cage` (`cage.exe` on Windows) to a directory on your `PATH`. New Linux packages use Ubuntu 22.04 with a glibc 2.35 ceiling for the GNU build. Select `CAGE_LIBC=musl` for the static archive. Older releases may lack this asset or require a newer glibc. Use the development build if the release is incompatible.

## Build from source

```sh
git clone https://github.com/xiaopaLLL/git-cage.git
cd git-cage
cargo install --path . --locked
```
