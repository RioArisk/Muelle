# Muelle · Windows 桌面增强版

基于 [crafter-station/Muelle](https://github.com/crafter-station/Muelle) 的社区分支。Muelle 为 Windows 提供 macOS 风格的 Dock 和顶部菜单栏。本分支增加了原生控制中心，改进了多屏音乐播放、应用启动台，以及切回桌面后菜单栏与 Dock 的显示行为。

**[下载合并补丁](https://raw.githubusercontent.com/RioArisk/Muelle/main/patches/Muelle-windows.patch)** · [查看补丁](patches/Muelle-windows.patch) · [编译运行](#编译运行) · [验证改动](#验证改动) · [上游说明](https://github.com/crafter-station/Muelle/blob/main/README.md)

> 默认分支 `main` 已包含全部改动，可直接编译。当前补丁对应的上游提交见 [patches/UPSTREAM](patches/UPSTREAM)。使用官方 `v0.1.54` 的用户请前往 [旧版分支](https://github.com/RioArisk/Muelle/tree/windows-0.1.54)。

## 四组改动

| 场景 | 改进 | 关键源码 |
| --- | --- | --- |
| 主屏运行全屏游戏，副屏仍显示音乐卡片 | 多块屏幕共用播放进度订阅。主屏卡片隐藏时，副屏可以继续更新进度，减少重复订阅与界面重建。 | [媒体状态](apps/dock/src/app/dock_media.rs) · [多屏同步](apps/dock/src/app/mirrors.rs) |
| 按 Win 键或点击 Dock 左侧入口 | 彩色九宫格打开启动台，顶部搜索，固定应用排在前面，其余按名称排列。同一启动目标只显示一次。 | [启动台布局](crates/muelle-search/src/launchpad.rs) · [应用搜索](crates/muelle-search/src/search.rs) |
| 从游戏按 Win + D 回到桌面，再打开托盘下拉菜单 | 区分桌面前后的窗口，避免把桌面后方的游戏当成仍在显示的全屏应用。桌面切换完成后复查菜单栏和 Dock，保留真实全屏时的隐藏行为。 | [全屏判断](crates/muelle-shell/src/tracker/fullscreen.rs) · [窗口恢复](apps/dock/src/app/visibility.rs) |
| 点按顶栏控制中心、Wi-Fi 和蓝牙 | 在图标下方管理无线开关、已保存网络、设备、音量、播放和显示器亮度。 | [面板与输入](apps/dock/src/menubar/center.rs) · [Windows 设备接口](apps/dock/src/menubar/center/service.rs) · [无线网络](apps/dock/src/menubar/center/wlan.rs) |

### 控制中心

点顶栏的控制中心、Wi-Fi 或蓝牙图标，在对应图标下方展开面板。点面板外或按 Esc 收起。用 Tab 或上下方向键选择控件，按回车执行。退格键可返回上一级。

- **Wi-Fi**　先显示缓存，再自动扫描。滚轮逐行浏览，底部箭头翻页。点已连接网络断开，点已保存网络或开放网络直接连接。常见 WPA2 和 WPA3 个人网络在面板内输入密码，支持 Ctrl+V 粘贴、Ctrl+A 全选、回车加入、Esc 取消。支持 8 至 63 位可打印 ASCII 密码，WPA2 还支持 64 位十六进制密钥。仅在连接成功且勾选“记住此网络”后请求 Windows 为当前用户保存，不覆盖已有配置。Muelle 不记录密码。企业认证、特殊加密、隐藏网络和位置授权可从底部设置入口处理。
- **蓝牙**　点圆形图标或详情页开关直接切换。若键盘或鼠标、触控板中任一类仅靠蓝牙，或无法判断备用输入设备，面板锁定关闭操作。根据当前 Raw Input 设备及其即插即用父设备判断，关闭前再次检查。部分复合接收器和虚拟设备可能影响识别。此保护仅作用于 Muelle。已配对设备直接读本机记录，点“添加设备”才查找附近设备。已有设备的连接管理和新设备的配对授权交给 Windows。
- **亮度**　点亮度条或使用左右键。按面板所在显示器匹配内屏 WMI 或外接显示器 DDC/CI 接口。无法确认物理屏幕或读不到亮度范围时禁用写入。
- **声音和播放**　支持静音、拖动音量、选择默认输出设备和控制系统媒体会话。外观入口打开 Windows 颜色设置。

面板使用 Windows Composition。设备读取和写入在后台完成，任务完成后主动通知界面。切换页面或关闭时丢弃旧结果，已提交给系统的操作仍可能完成。关闭面板后没有新增的常驻定时器或独立进程。

### 为什么打开托盘会影响顶部栏

Windows 显示桌面时，游戏窗口可能仍有“可见”标记，只是排到了桌面后面。托盘弹窗接管焦点后，如果继续从前到后查找全屏窗口，就可能越过桌面找到游戏，导致顶部栏消失。

本分支识别承载桌面的 Explorer 窗口，按显示器检查桌面的覆盖范围。判断某块屏幕上有哪些应用时，遇到覆盖该屏幕的桌面就停止向后查找。这样，托盘或启动台获得焦点时，桌面后面的游戏不会参与判断。另一块屏幕上仍然可见的全屏应用可以独立处理。

### 使用启动台

在 Muelle 设置中启用搜索，选择启动台模式（`launchpad`）或两种模式同时启用（`both`）。要显示九宫格图标，请同时启用 Dock 的开始按钮。

- 启动台和搜索共用一份应用列表。默认隐藏常见卸载入口、命令行、开发工具和高级系统管理工具。过滤只影响 Muelle，仍可从 Windows 开始菜单打开这些程序。具体规则见 [应用过滤](crates/muelle-search/src/index/app_filter.rs)。
- 输入一两个英文字母时，按词首、缩写或中英文交界处匹配。例如，`we` 可找到 WeGame 和英雄联盟 WeGame 版，PowerPoint 仍可用 `po` 搜到。
- 当 Windows 返回空白文档图标时，Muelle 会尝试读取快捷方式或程序自带的图标。Steam 游戏优先使用注册的图标，再从安装目录提取。只隐藏已确认目标程序不存在的本地固定盘入口，不删除快捷方式。
- 输入应用名称即可搜索。右键应用可以固定、取消固定或调整固定顺序。
- 滚轮、翻页圆点和 Page Up / Page Down 都能切换页面。
- 选择 `both` 时，独立搜索仍可查找文件和设置，快捷键以本机配置为准。
- 只想在主屏显示两个栏时，关闭 Dock 和菜单栏各自的“所有显示器”选项，并将 Dock 指定到主屏。仓库不携带个人显示器配置。

## 编译运行

准备 Windows 10 1903 或更新版本（含 Windows 11）、Git、Rust stable（MSVC）、Visual Studio C++ Build Tools、Windows SDK、Node.js 24 和 pnpm 11。运行设置界面需要 WebView2。

首次克隆时添加官方仓库作为 `upstream`。

```sh
git clone https://github.com/RioArisk/Muelle.git
cd Muelle
git remote add upstream https://github.com/crafter-station/Muelle.git
```

在仓库根目录编译。

```sh
pnpm --dir apps/settings install --frozen-lockfile --ignore-scripts
pnpm --dir apps/settings test
pnpm --dir apps/settings build
cargo build --release --locked -p muelle -p muelle-hook -p muelle-settings
```

默认输出在 `target/release`，包括 `muelle.exe`、`muelle_hook.dll` 和 `muelle-settings.exe`。如果设置了 `CARGO_TARGET_DIR`，请到对应目录的 `release` 子目录查找。

运行前先退出旧版 Muelle，三个文件应放在同一目录。启动 `muelle.exe` 后，Muelle 会隐藏 Windows 任务栏。退出时运行 `./muelle.exe --quit`，如任务栏未恢复，可运行 `./muelle.exe --restore`。

## 跟随官方更新

`origin` 指向本 Fork，`upstream` 指向官方仓库。官方 `main` 可能早于正式发行版。先确认工作区干净，再查看并合并官方提交。

```sh
git switch main
git pull --ff-only origin main
git fetch upstream
git log --oneline HEAD..upstream/main
git merge upstream/main
```

有冲突时，解决冲突后用 `git add` 暂存相关文件，再执行 `git merge --continue`。要取消本次合并，可执行 `git merge --abort`。

合并完成后，在仓库根目录根据已提交的源码重新生成补丁，并记录对应的上游提交。

```sh
git diff --binary --full-index --output=patches/Muelle-windows.patch upstream/main HEAD -- Cargo.lock apps/dock crates/muelle-shell crates/muelle-search
git log -1 --format=%H --output=patches/UPSTREAM upstream/main
git add patches/Muelle-windows.patch patches/UPSTREAM
git diff --cached --stat
```

按上文重新编译并[验证改动](#验证改动)。补丁有变化时提交，再推送到自己的 Fork。

```sh
git commit -m "更新合并补丁和上游基线"
git push origin main
```

Git 同步不会替换正在运行的程序。要保留自编译版，建议关闭应用内的自动安装更新，避免官方包覆盖本地增强版。

## 使用单一源码补丁

默认分支已包含四组改动，无需重复应用。只想移植补丁时，可在本仓库根目录用 Git Bash 创建独立工作树并检查补丁。

```sh
git worktree add --detach ../Muelle-base "$(cat patches/UPSTREAM)"
git -C ../Muelle-base apply --check "$PWD/patches/Muelle-windows.patch"
```

检查通过后再应用。

```sh
git -C ../Muelle-base apply "$PWD/patches/Muelle-windows.patch"
git -C ../Muelle-base diff --stat
```

撤销时先用 `git -C ../Muelle-base apply --reverse --check "$PWD/patches/Muelle-windows.patch"` 检查，通过后移除 `--check` 再运行。

## 验证改动

以下命令分别检查多屏播放进度、启动台排列与搜索、桌面前后的窗口顺序和控制中心。最后一条需要 Windows 图形环境，使用隐藏窗口和模拟设备，不切换真实开关。请在仓库根目录运行。

```sh
cargo test --release --locked -p muelle mirror_only_progress
cargo test --release --locked -p muelle-search grid_
cargo test --release --locked -p muelle-shell desktop_tests
cargo test --release --locked -p muelle menubar::center:: -- --include-ignored --skip native_center_readonly --skip native_center_wifi_scan --test-threads=1
```

在真实桌面上复查时，可以按以下顺序操作。

1. 播放音乐，让副屏显示媒体卡片。主屏进入和退出全屏，观察副屏播放进度是否持续更新。
2. 打开启动台，搜索一个中文应用，固定后翻页，再取消固定。确认图标没有重复或遗漏。
3. 从全屏应用按 Win + D 返回桌面，点击顶部托盘的隐藏图标按钮，再打开启动台。检查顶部栏是否保留，切回全屏应用后是否正常隐藏。
4. 打开三个控制中心入口，查看各自的锚点、开关状态和列表。按 Esc 或在外部单击，检查顶栏和 Dock 仍然可用。

## 项目与许可

本项目为独立维护的公开 Fork。上游项目和原作者贡献见 [crafter-station/Muelle](https://github.com/crafter-station/Muelle)。沿用 [MIT 许可证](LICENSE)，保留原始版权声明。
