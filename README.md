<p align="center">
  <img src="assets/icon-128.png" width="100" alt="AiImgPaste-Rust logo">
</p>

<h1 align="center">AiImgPaste-Rust</h1>

<p align="center">将 Windows 剪贴板中的图片，直接转换为 AI CLI 可引用的文件路径。</p>

<p align="center">
  <img alt="Windows" src="https://img.shields.io/badge/platform-Windows-blue">
  <img alt="Rust" src="https://img.shields.io/badge/language-Rust-orange">
  <img alt="GPL" src="https://img.shields.io/badge/license-GPL--2.0--or--later-green">
</p>

中文 | [English](README.en.md)

## 为什么需要它？

在 Windows 上使用 WSL 中的 AI CLI（例如 Codex、Claude Code、Grok CLI）时，Windows 剪贴板里的截图不一定能直接粘贴到终端输入框。手动保存图片、转换路径再输入引用，既繁琐也容易打断工作。

AiImgPaste-Rust 是基于 [StillFlood/AiImgPaste](https://github.com/StillFlood/AiImgPaste) 的原生 Rust 重写版，专注于解决这一问题。

**复制图片 → 按 `Alt + Shift + V` → 输入 WSL 图片路径。**

```text
D:\screenshots\example.png
                ↓
@/mnt/d/screenshots/example.png
```

不需要识别具体的 Agent，不修改原始剪贴板，也不自动提交输入。

## 特性

- **保留剪贴板**：专用热键输入图片路径；普通 `Ctrl + V` 仍可粘贴原图或文本。普通文本使用专用热键时执行原生粘贴。
- **尽量复用原图**：优先使用剪贴板中已有的图片文件，其次直接保存原生 PNG/JPEG 字节；仅在只有位图格式时生成 PNG。
- **重复粘贴不重复保存**：同一剪贴板序列且缓存文件仍存在时直接复用路径。
- **WSL 路径转换**：默认输出 `@/mnt/<drive>/...`，也支持 Windows 路径、空格格式以及自定义前后缀。
- **轻量后台运行**：原生 Win32 API，不依赖 AutoHotkey，不为图片路径转换启动 WSL 或 PowerShell，不轮询剪贴板。
- **可配置存储**：自定义缓存目录、保留天数或永久保存；不删除外部原图。
- **便携式单文件程序**：支持登录自启、隐藏托盘图标，配置与 EXE 存放位置独立。

## 快速开始

1. 在 Windows 上从 [Releases](https://github.com/dengweiqiang22/AiImgPaste-Rust/releases) 下载已发布的 `aiimgpaste.exe`，或按下文自行编译。若尚无 Release，可从源码构建。
2. 若原 AutoHotkey 版正在运行，请先退出，避免全局热键冲突。
3. 双击运行 `aiimgpaste.exe`。通常不需要管理员权限。
4. 截图、复制微信图片或在资源管理器中复制图片文件，将焦点切换到 CLI 输入框，按下 `Alt + Shift + V`。
5. 确认输入的图片引用，再由你自己发送请求。

程序不会接管普通的 `Ctrl + V`。微信等应用实际提供哪些剪贴板格式取决于其版本；如果没有可复用的文件路径，会尝试其他支持的图片格式。

## 配置

首次运行后，配置文件位于：

```text
%LOCALAPPDATA%\AiImgPaste-Rust\config.ini
```

在 PowerShell 中打开它：

```powershell
notepad "$env:LOCALAPPDATA\AiImgPaste-Rust\config.ini"
```

默认配置如下：

```ini
[config]
Hotkey=Alt+Shift+V
PasteKey=Ctrl+V
AtPrefix=@
AfterText=
UseWSLPath=1
MountRoot=/mnt
PathStyle=auto
SaveRoot=
Permanent=0
RetentionDays=7
PerformanceLog=1
AutoStart=0
ShowTrayIcon=1
```

| 配置项 | 说明 |
| --- | --- |
| `Hotkey` | 图片引用专用热键 |
| `PasteKey` | 普通文本的原生粘贴快捷键 |
| `AtPrefix` / `AfterText` | 路径前缀与单行后缀 |
| `UseWSLPath` | `1` 使用 WSL 路径；`0` 使用 Windows 路径 |
| `MountRoot` | WSL 盘符挂载根目录，默认 `/mnt` |
| `PathStyle` | `auto`、`raw`、`escape`、`quote` |
| `SaveRoot` | 图片目录，留空使用默认缓存；须为 Windows 绝对路径 |
| `Permanent` | `1` 永久保存本工具生成的图片 |
| `RetentionDays` | 临时文件保留天数；`0` 禁止自动清理 |
| `PerformanceLog` | `1` 启用性能日志 |
| `AutoStart` | `1` 启用当前 Windows 用户登录自启，默认关闭 |
| `ShowTrayIcon` | `0` 隐藏托盘图标及普通托盘通知，默认显示 |

例如，将它配置成无感运行的后台工具：

```ini
AutoStart=1
ShowTrayIcon=0
```

修改配置后需要重新启动程序。登录启动项会记录当前 EXE 的绝对路径，移动程序后请从新位置再启动一次。启用自启时需将长期配置写入 INI，命令行覆盖不会持久化。系统的启动应用设置可能仍会阻止启动。

### 存储与隐私

- 默认缓存目录：`%LOCALAPPDATA%\AiImgPaste-Rust\images`。
- 临时缓存默认保存 7 天，程序启动及之后每 24 小时清理过期的自有临时文件。
- 归档文件、复用的外部文件和旧版本未标记的文件不会被自动清理。CLI 延迟读取或长期会话需要的图片，请选择永久保存。
- 性能日志位于同一配置目录的 `performance.log`，记录耗时和失败阶段，不记录图片内容或文件路径，大小约达到 1 MiB 后轮换。
- 本程序在本机工作，不负责把图片上传给 AI 服务；目标 CLI 如何处理引用由该 CLI 决定。
- 旧 Rust 配置目录 `AiImgPaste-rs` 下的配置仅在新配置不存在时迁移，不移动旧图片和日志。

## 命令行

在 EXE 所在目录执行以下命令：

```powershell
.\aiimgpaste.exe --replace
.\aiimgpaste.exe --exit
.\aiimgpaste.exe --help
```

`--replace` 请求现有实例退出并启动，`--exit` 只退出实例（不关闭自启）。隐藏托盘时可通过这两个参数管理程序。

仅对本次启动指定保存目录与保留策略：

```powershell
.\aiimgpaste.exe --replace --save-dir "D:\AIImages" --storage-mode temporary --retention-days 7
```

另支持 `--save-root`（目录参数的别名）、`--storage-mode permanent`、`--path-style auto|raw|escape|quote`。

## 从源码构建

需要 Windows x64、Rust MSVC 工具链，以及包含资源编译器 `rc.exe` 的 Windows SDK（可通过 Visual Studio Build Tools 安装 C++ 桌面开发组件）。

```powershell
git clone https://github.com/dengweiqiang22/AiImgPaste-Rust.git
cd AiImgPaste-Rust
cargo build --release --locked
```

编译完成后，程序在源码目录下的 `target\release\aiimgpaste.exe`。图标已嵌入 EXE，可将 EXE 单独复制到任意目录使用；无需跟随源码或图片资源目录。

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

## 工作原理与限制

程序注册全局热键，按需读取剪贴板，优先复用图片文件或编码后的图像数据；准备好绝对路径后使用 Win32 Unicode 输入事件向前台窗口派发引用。它不覆盖剪贴板，普通文本则通过目标程序的原生粘贴实现。

- 图片准备阶段设有 2 秒超时保护，并校验剪贴板序列和前台窗口。若原生剪贴板提供者阻塞，迟到的输入会被取消，但仍需等待 API 返回或重启程序。
- CLI 必须支持对应的路径引用语法和 Unicode 输入事件。含空格路径在不同 CLI 中的解析可能不同，可调整 `PathStyle`。
- 默认 WSL 转换适用于本地盘符的自动挂载路径；不推测 UNC、网络共享或自定义挂载位置。
- 若目标终端以管理员权限运行，普通权限的进程可能无法模拟输入。
- 截图工具、微信、终端和 CLI 的兼容性随版本变化；本项目目前处于 Beta 阶段。

## 致谢

特别感谢 [StillFlood](https://github.com/StillFlood) 创建并开源原项目 [AiImgPaste](https://github.com/StillFlood/AiImgPaste)。原作者提供了 Windows 截图与 AI 工具链之间的路径引用思路，为本次 Rust 重写奠定了基础。

本项目在其 fork 基础上延续这一设计理念，并以 Rust 和原生 Windows API 重新实现，重点改善图片处理路径、剪贴板保留、WSL 交互与后台运行体验。

同时感谢 Rust、windows-rs、image 等开源项目及其贡献者。

## 许可证

本项目沿用原项目的 GPL v2 或后续版本许可。原作者的版权声明及历史许可声明保留在 [LICENSE](LICENSE) 中；完整 GPL v2 文本见 [LICENSE-GPL-2.0.txt](LICENSE-GPL-2.0.txt)。

原项目的 AutoHotkey 版本及其提交历史属于此前实现；当前 Rust 版本不需要 AutoHotkey。
