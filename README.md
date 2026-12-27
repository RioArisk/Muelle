# Muelle · Windows 桌面增强版

基于 [crafter-station/Muelle v0.1.54](https://github.com/crafter-station/Muelle/tree/v0.1.54) 的社区分支。Muelle 为 Windows 提供 macOS 风格的 Dock 和顶部菜单栏。本分支改进了多屏音乐播放、应用启动台，以及切回桌面后菜单栏与 Dock 的显示行为。

**[下载合并补丁](https://raw.githubusercontent.com/RioArisk/Muelle/windows-0.1.54/patches/Muelle-v0.1.54-windows.patch)** · [查看补丁](patches/Muelle-v0.1.54-windows.patch) · [编译运行](#编译运行) · [验证改动](#验证改动) · [上游说明](https://github.com/crafter-station/Muelle/blob/v0.1.54/README.md)

> 默认分支 `windows-0.1.54` 已包含全部改动，克隆后可以直接编译。合并补丁适用于上游原版 `v0.1.54`。如果已经使用本分支，请跳过补丁步骤。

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

在 Windows 10 1903 或更新版本、Windows 11 上，准备 Git、Rust stable（MSVC 工具链）和 Visual Studio C++ Build Tools（含 Windows SDK）。以下命令在 PowerShell 中运行。

```powershell
git clone --branch windows-0.1.54 --single-branch https://github.com/RioArisk/Muelle.git
cd Muelle
cargo build --release --locked -p muelle -p muelle-hook
```

默认输出为 `target\release\muelle.exe` 和 `target\release\muelle_hook.dll`。将两者放在同一目录。上述命令构建 Dock 和窗口动画组件。需要设置应用时，另装 Node.js 和 pnpm，参考[设置应用构建说明](https://github.com/crafter-station/Muelle/blob/v0.1.54/README.md#run-settings)。

先退出正在运行的 Muelle，再启动新版本。运行期间 Muelle 会隐藏 Windows 任务栏。

```powershell
.\target\release\muelle.exe
```

退出时运行 `.\target\release\muelle.exe --quit`。如 Windows 任务栏没有恢复，可在退出后运行 `.\target\release\muelle.exe --restore`。

## 将合并补丁应用到官方源码

补丁基线为 [v0.1.54 · e6c86d7](https://github.com/crafter-station/Muelle/commit/e6c86d7c6eb3bdf0b6363ac5aef74e772469db79)。补丁包含三组源码改动和回归测试，保留了早期桌面恢复修复及后续窗口层级修正。其他上游版本请先检查兼容性。

```powershell
git clone --branch v0.1.54 --single-branch https://github.com/crafter-station/Muelle.git Muelle-base
cd Muelle-base
git switch -c windows-desktop
$patch = Join-Path $PWD 'Muelle-v0.1.54-windows.patch'
Invoke-WebRequest -Uri 'https://raw.githubusercontent.com/RioArisk/Muelle/windows-0.1.54/patches/Muelle-v0.1.54-windows.patch' -OutFile $patch
git apply --check $patch
if ($LASTEXITCODE -ne 0) { throw '补丁与当前源码不匹配，请检查版本和本地改动。' }
git apply $patch
git diff --stat
```

应用成功后，按上面的编译命令构建。如需撤销，先执行 `git apply --reverse --check $patch`，检查通过后再执行 `git apply --reverse $patch`。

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
