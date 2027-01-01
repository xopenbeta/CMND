# CMND

[English](README.md) | **中文**

<p align="center">
  <img src="packaging/AppIcon-1024.png" alt="CMND app icon" width="128" height="128">
</p>

CMND 是一个用 Rust 和 GPUI 编写的轻量系统活动监视器。它把进程和网络接口映射成不断变化的“细胞”，让 CPU、内存、网络和磁盘的占用一眼可见，而不是只列出表格。

[![License: GPL-3.0-only](https://img.shields.io/badge/license-GPL--3.0--only-blue.svg)](LICENSE)

<p align="center">
  <img src="Shot.png" alt="CMND screenshot" width="900">
</p>

## 下载

预编译包发布在 [GitHub Releases](https://github.com/xopenbeta/CMND/releases)：

- **macOS**：`CMND-vX.Y.Z-macos-universal.zip`（Intel 与 Apple Silicon 通用，macOS 12+）
- **Windows**：`CMND-vX.Y.Z-windows-x86_64.zip`（64 位 Windows 10+）
- **Linux**：`CMND-vX.Y.Z-linux-x86_64.tar.gz`（x86_64，X11 或 Wayland）

## 交互

| 操作 | 效果 |
| --- | --- |
| 悬停细胞 | 细胞轻微上浮、放大，延迟显示 Tooltip |
| 点击底部指标卡片 | 切换 CPU / Memory / Network / Disk 视图 |
| 点击进程细胞 | 展开进程详情 |
| 详情页左上角返回按钮 | 回缩细胞并关闭详情 |
| `End Process` | 结束该进程后回缩 |
| 点击底部 `Feedback` | 打开项目的 GitHub Issues |
| 点击底部 `Settings` | 打开设置窗口 |
| 点击红色 `Update` | 打开新版本的 GitHub Release |
| `Esc` | 关闭设置窗口 |

## 设置

- **Cells**：细胞网格刷新间隔，可选 `1 / 2 / 5 / 10` 秒，默认 `5` 秒。
- **Cards**：底部指标卡片刷新间隔，可选 `1 / 2 / 5 / 10` 秒，默认 `1` 秒。
- **Cell style**：`Default Style` / `Cell Style`。
- **Gray cells**：关闭彩色细胞，使用浅灰色；默认关闭。
- **Scale cells to usage**：按当前指标总占用率缩放细胞区域；默认关闭。
- **Gray background**：在细胞后方显示与指标卡片相同的浅灰色背景；Windows 上默认开启，其他平台默认关闭。
- **Kill entire app**：结束整个应用及其子进程，而不是只结束当前进程；默认关闭。

## 如何得到这些数据

数据由 [sysinfo](https://github.com/GuillaumeGomez/sysinfo) 采集，采样在后台线程中进行。每次快照包含系统总量、每个指标的条目和进程详情。

- CPU 和内存使用率来自系统刷新。
- 进程磁盘读写速率按实际采样间隔计算。
- 网络视图展示网络接口的收发速率；由于没有可靠的跨平台逐进程网络数据，Network 细胞不对应单个进程。
- 历史数据保留最近 120 个采样点。

系统采样器在启动时先预热一次 CPU 基线，等待约 300ms 后再接受第一个有效快照，避免刚打开时因为采样窗口几乎为零而丢失大量进程的 CPU 数据。

系统总量和指标卡片每秒更新，但昂贵的全进程扫描只在 Cells 刷新时进行；展开进程详情时，只额外刷新当前聚焦的进程。这样既保留了卡片的实时性，也避免 CMND 自己成为细胞视图里最大的进程之一。

## 技术栈

- [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui)：窗口与界面渲染
- [sysinfo](https://github.com/GuillaumeGomez/sysinfo)：进程和系统指标采样
- [tiny-skia](https://github.com/linebender/tiny-skia)：指标卡片曲线图的离屏栅格化
- [ureq](https://github.com/algesten/ureq)：更新检查 HTTP 请求
- AppKit：macOS 进程图标加载
- Rust 2021

## 已知限制

- CPU 视图只保留当前采样窗口内有 CPU 占用的进程，因此细胞数量会随系统负载变化。
- Network 视图按网络接口展示，不提供逐进程网络数据。
- 只有进程细胞可以展开为详情；网络接口细胞只提供 Tooltip 和概览数据。
- 结束进程使用系统 kill 接口，权限不足或系统保护的进程可能无法结束，错误会显示在详情页。
- 主要开发平台是 macOS；Windows 和 Linux 构建由 CI 生成。
- 进程图标通过 AppKit 加载，目前只在 macOS 上显示。
- macOS Release 包使用 ad-hoc 签名，未做 Apple notarization；首次打开下载的 app 时可能需要右键选择“打开”。

## 环境要求

- macOS 12+、64 位 Windows 10+，或支持 X11 或 Wayland 的 64 位 Linux 桌面
- Rust stable（见 `rust-toolchain.toml`）
- GPUI 支持的 GPU 与驱动：macOS 使用 Metal，Windows 使用 Direct3D 11，Linux 使用 Vulkan 或 OpenGL
- macOS：Xcode 或 Xcode Command Line Tools；推荐完整 Xcode。如果没有完整的 Metal Toolchain，使用下面的 `runtime_shaders` feature。
- Windows：MSVC C++ 构建工具和 Windows SDK
- Linux 构建依赖：

```bash
sudo apt-get install build-essential pkg-config \
  libfontconfig-dev libwayland-dev libxkbcommon-dev \
  libxcb1-dev libx11-xcb-dev libxkbcommon-x11-dev libvulkan1
```

## 构建与运行

### macOS

```bash
# 日常运行（推荐，CPU 和内存占用最低）
cargo run --release -p cmnd --features gpui_platform/runtime_shaders

# 开发运行（调试构建，启动和渲染开销更高）
cargo run -p cmnd --features gpui_platform/runtime_shaders

# 构建 release
cargo build --release -p cmnd --features gpui_platform/runtime_shaders

# 运行测试
cargo test -p cmnd-core
cargo test -p cmnd --features gpui_platform/runtime_shaders
```

> 本地缺少 Xcode Metal Toolchain 时，GPUI 的默认编译流程可能在 `metal` 工具处失败。`gpui_platform/runtime_shaders` 会改为在运行时编译 Metal 着色器，仅在 macOS 上使用。

### Windows 和 Linux

```bash
# 日常运行
cargo run --release -p cmnd

# 构建 release
cargo build --release -p cmnd

# 核心测试
cargo test -p cmnd-core
```

> 日常监视系统时请使用 `--release`。调试构建的优化级别较低，CMND 自己在细胞视图中的 CPU 占用会明显偏高。项目也为开发构建提高了优化级别，并单独优化了依赖，减少调试运行时的额外开销。

## 反馈

有问题、建议或想法，请到 [GitHub Issues](https://github.com/xopenbeta/CMND/issues) 反馈。新版本的下载地址在 [GitHub Releases](https://github.com/xopenbeta/CMND/releases)。

## 许可协议

本项目采用 **GNU General Public License v3.0 only**（`GPL-3.0-only`）协议，完整条款见 [LICENSE](LICENSE)。
