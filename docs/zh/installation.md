# 安装与升级

[git-cage](../../README_ZH.md) · [English](../en/installation.md)

## 安装最新正式版

下面的脚本默认安装 **[GitHub 最新正式版](https://github.com/xiaopaLLL/git-cage/releases/latest)**。如果你想用的功能刚合入 `main`，还没随正式版发布，请直接[安装 main 开发版](#安装-main-开发版rust-189)。

**Linux / macOS**

```sh
curl -fsSL https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.sh | sh
```

**Windows（PowerShell）**

```powershell
irm https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.ps1 | iex
```

安装后运行 `cage --version`。如果仍显示旧版本，用 Bash 的 `type -a cage` 或 PowerShell 的 `Get-Command cage -All` 列出所有副本，对照安装脚本输出的路径，确认终端实际使用的是哪一个。

<details>
<summary>安装位置、指定版本与降级保护</summary>

脚本会校验压缩包的 SHA-256，并在替换文件前试运行新程序。

| 环境变量 | 作用 |
| --- | --- |
| `CAGE_INSTALL_DIR` | 自定义安装目录。Linux 和 macOS 默认为 `~/.local/bin`，Windows 默认为 `%LOCALAPPDATA%\git-cage\bin`。 |
| `CAGE_VERSION=vX.Y.Z` | 指定已发布且有对应安装包和校验文件的版本。 |
| `CAGE_NO_MODIFY_PATH=1` | 在 Windows 上跳过向用户和当前进程的 PATH 追加安装目录。 |
| `CAGE_ALLOW_DOWNGRADE=1` | 当目标文件或 PATH 中生效的程序版本更高时，仍允许安装。 |

</details>

## 安装 main 开发版（Rust 1.89+）

设置 `CAGE_CHANNEL=main` 后，脚本会用 Cargo 从主分支编译，尚未创建 Release 时也可安装。此模式下请取消设置 `CAGE_VERSION`。

```sh
curl -fsSL https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.sh | CAGE_CHANNEL=main sh
```

```powershell
$env:CAGE_CHANNEL = "main"
try { irm https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.ps1 | iex }
finally { Remove-Item Env:CAGE_CHANNEL }
```

如果当前生效的命令已经由 Cargo 管理，建议直接更新，避免重复安装。

```sh
cargo install --git https://github.com/xiaopaLLL/git-cage --branch main --locked --force
```

## 通过 `cargo-binstall` 安装

```sh
cargo binstall git-cage
```

## 下载预编译二进制

前往 [GitHub Releases](https://github.com/xiaopaLLL/git-cage/releases) 下载对应平台的压缩包与 SHA-256 校验文件：

- **Linux（`x86_64-unknown-linux-gnu`）**：`cage-x86_64-unknown-linux-gnu.tar.gz`
- **Linux 静态版（`x86_64-unknown-linux-musl`）**：`cage-x86_64-unknown-linux-musl.tar.gz`，以对应 Release 的附件为准
- **macOS Apple Silicon（`aarch64-apple-darwin`）**：`cage-aarch64-apple-darwin.tar.gz`
- **macOS Intel（`x86_64-apple-darwin`）**：`cage-x86_64-apple-darwin.tar.gz`
- **Windows（`x86_64-pc-windows-msvc`）**：`cage-x86_64-pc-windows-msvc.zip`

解压后将 `cage`（Windows 为 `cage.exe`）放入 `PATH` 目录即可使用。新的 Linux 构建使用 Ubuntu 22.04，GNU 版要求的 glibc 版本不高于 2.35。可用 `CAGE_LIBC=musl` 选择静态版。旧 Release 可能没有静态版或对 glibc 要求较高，遇到兼容性问题可改用开发版在本机编译。

## 从源码构建

```sh
git clone https://github.com/xiaopaLLL/git-cage.git
cd git-cage
cargo install --path . --locked
```
