# Muelle · Windows 桌面增强版

基于 [crafter-station/Muelle](https://github.com/crafter-station/Muelle) 的社区分支。Muelle 为 Windows 提供 macOS 风格的 Dock 和顶部菜单栏。本分支改进了多屏音乐播放、应用启动台，以及切回桌面后菜单栏与 Dock 的显示行为。

**[下载合并补丁](https://raw.githubusercontent.com/RioArisk/Muelle/main/patches/Muelle-windows.patch)** · [查看补丁](patches/Muelle-windows.patch) · [编译运行](#编译运行) · [验证改动](#验证改动) · [上游说明](https://github.com/crafter-station/Muelle/blob/main/README.md)

> 默认分支 `main` 已包含全部改动，可直接编译。当前补丁对应的上游提交见 [patches/UPSTREAM](patches/UPSTREAM)。使用官方 `v0.1.54` 的用户请前往 [旧版分支](https://github.com/RioArisk/Muelle/tree/windows-0.1.54)。

## 三组改动

| 场景 | 改进 | 关键源码 |
| --- | --- | --- |
| 主屏运行全屏游戏，副屏仍显示音乐卡片 | 多块屏幕共用播放进度订阅。主屏卡片隐藏时，副屏可以继续更新进度，减少重复订阅与界面重建。 | [媒体状态](apps/dock/src/app/dock_media.rs) · [多屏同步](apps/dock/src/app/mirrors.rs) |
| 按 Win 键或点击 Dock 左侧入口 | 彩色九宫格打开启动台，顶部搜索，固定应用排在前面，其余按名称排列。同一启动目标只显示一次。 | [启动台布局](crates/muelle-search/src/launchpad.rs) · [应用搜索](crates/muelle-search/src/search.rs) |
| 从游戏按 Win + D 回到桌面，再打开托盘下拉菜单 | 区分桌面前后的窗口，避免把桌面后方的游戏当成仍在显示的全屏应用。桌面切换完成后复查菜单栏和 Dock，保留真实全屏时的隐藏行为。 | [全屏判断](crates/muelle-shell/src/tracker/fullscreen.rs) · [窗口恢复](apps/dock/src/app/visibility.rs) |

### 为什么打开托盘会影响顶部栏

Windows 显示桌面时，游戏窗口可能仍有“可见”标记，只是排到了桌面后面。托盘弹窗接管焦点后，如果继续从前到后查找全屏窗口，就可能越过桌面找到游戏，导致顶部栏消失。

本分支识别承载桌面的 Explorer 窗口，按显示器检查桌面的覆盖范围。判断某块屏幕上有哪些应用时，遇到覆盖该屏幕的桌面就停止向后查找。这样，托盘或启动台获得焦点时，桌面后面的游戏不会参与判断。另一块屏幕上仍然可见的全屏应用可以独立处理。

### 使用启动台

在 Muelle 设置中启用搜索，选择启动台模式（`launchpad`）或两种模式同时启用（`both`）。要显示九宫格图标，请同时启用 Dock 的开始按钮。

- 输入应用名称即可搜索。右键应用可以固定、取消固定或调整固定顺序。
- 滚轮、翻页圆点和 Page Up / Page Down 都能切换页面。
- 选择 `both` 时，独立搜索仍可查找文件和设置，快捷键以本机配置为准。
- 只想在主屏显示两个栏时，关闭 Dock 和菜单栏各自的“所有显示器”选项，并将 Dock 指定到主屏。仓库不携带个人显示器配置。

## 编译运行

准备 Windows 10 1903 或更新版本、Windows 11、Git、PowerShell 7.2+、Rust stable（MSVC）、Visual Studio C++ Build Tools、Windows SDK、Node.js 24 和 pnpm 11。运行设置界面需要 WebView2。

```powershell
git clone https://github.com/RioArisk/Muelle.git
cd Muelle
pwsh -NoProfile -File .\scripts\Sync-Upstream.ps1 -BuildOnly
```

脚本安装锁定的前端依赖，测试并构建设置界面，编译 Rust 正式版，最后检查三组增强功能的回归用例。默认输出在 `target\release`，包括 `muelle.exe`、`muelle_hook.dll` 和 `muelle-settings.exe`。如果设置了 `CARGO_TARGET_DIR`，请到对应目录的 `release` 子目录查找。

运行前先退出旧版 Muelle，三个文件应放在同一目录。启动 `muelle.exe` 后，Muelle 会隐藏 Windows 任务栏。退出时运行 `.\muelle.exe --quit`，如任务栏未恢复，可运行 `.\muelle.exe --restore`。

## 跟随官方更新

[同步脚本](scripts/Sync-Upstream.ps1) 跟踪官方 `main`，可能早于正式发行版。脚本按需运行，不注册定时任务，也不替换正在使用的程序。首次提交前请配置好 Git 用户名和提交邮箱。

| PowerShell 命令 | 行为 |
| --- | --- |
| `./scripts/Sync-Upstream.ps1 -CheckOnly` | 获取两边的远程分支，列出尚未合并的官方提交，不修改工作区 |
| `./scripts/Sync-Upstream.ps1` | 先快进到 Fork 的最新版本，有上游变更时合并、刷新源码补丁、编译和测试，成功后在本地提交 |
| `./scripts/Sync-Upstream.ps1 -Publish` | 完成同步和构建检查后，将本地 `main` 推送到 `RioArisk/Muelle`，需要仓库写权限 |
| `./scripts/Sync-Upstream.ps1 -BuildOnly` | 仅编译和验证当前源码，不合并、不推送 |

同步前请提交或暂存到 Git stash。若首页冲突，脚本保留本分支的中文 README。其他冲突将停止同步。可以用 `git merge --abort` 取消，或解决冲突并执行 `git add` 后，运行以下命令。请逐步检查每条命令的结果。

```powershell
./scripts/Sync-Upstream.ps1 -RefreshPatch MERGE_HEAD
./scripts/Sync-Upstream.ps1 -BuildOnly
git diff --cached --stat
git commit
```

**保留自编译版**时，建议在设置中关闭自动安装更新。应用内更新沿用上游发行渠道，安装官方包会替换本地增强版。需要更新时请重新构建本分支。

## 使用单一源码补丁

如果只需要移植这三组改动，可在本分支的仓库根目录执行以下命令。它们会新建一个干净的工作树，基于补丁指定的上游提交检验并应用改动。默认分支本身已经包含增强功能，无需重复应用。

```powershell
$base = (Get-Content .\patches\UPSTREAM -Raw).Trim()
$patch = (Resolve-Path .\patches\Muelle-windows.patch).Path
git worktree add --detach ..\Muelle-base $base
if ($LASTEXITCODE) { throw '无法创建工作树' }
git -C ..\Muelle-base apply --check $patch
if ($LASTEXITCODE) { throw '请检查上游版本和补丁是否匹配' }
git -C ..\Muelle-base apply $patch
git -C ..\Muelle-base diff --stat
```

补丁包含 Dock、搜索和 Windows 窗口管理的 Rust 代码及回归测试。撤销前请先检查 `git -C ..\Muelle-base apply --reverse --check $patch`，通过后移除 `--check` 再运行。

## 验证改动

以下命令分别检查多屏播放进度、启动台排列与搜索、桌面前后的窗口顺序。请在仓库根目录运行。

```powershell
cargo test --release --locked -p muelle mirror_only_progress
cargo test --release --locked -p muelle-search grid_
cargo test --release --locked -p muelle-shell desktop_tests
```

在真实桌面上复查时，可以按以下顺序操作。

1. 播放音乐，让副屏显示媒体卡片。主屏进入和退出全屏，观察副屏播放进度是否持续更新。
2. 打开启动台，搜索一个中文应用，固定后翻页，再取消固定。确认图标没有重复或遗漏。
3. 从全屏应用按 Win + D 返回桌面，点击顶部托盘的隐藏图标按钮，再打开启动台。检查顶部栏是否保留，切回全屏应用后是否正常隐藏。

## 项目与许可

本项目为独立维护的公开 Fork。上游项目和原作者贡献见 [crafter-station/Muelle](https://github.com/crafter-station/Muelle)。沿用 [MIT 许可证](LICENSE)，保留原始版权声明。
