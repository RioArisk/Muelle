//! Classify Start menu entries once, before search, ranking and grid pagination.
//! Only match specific shortcuts and tools. Unknown apps stay discoverable.

pub(super) fn everyday_app(name: &str, id: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let id = id.to_ascii_lowercase();
    let file = id.rsplit(['\\', '/']).next().unwrap_or_default();
    if name.is_empty()
        || ["卸载", "卸載", "解除安裝", "uninstall"]
            .iter()
            .any(|s| name.contains(s))
        || file.ends_with(".msc")
        || file.strip_suffix(".exe").is_some_and(|stem| {
            stem.starts_with("uninstall")
                || stem
                    .strip_prefix("unins")
                    .is_some_and(|tail| tail.bytes().all(|b| b.is_ascii_digit()))
                || matches!(
                    stem,
                    "uninst"
                        | "cmd"
                        | "powershell"
                        | "powershell_ise"
                        | "pwsh"
                        | "wsl"
                        | "regedit"
                        | "msconfig"
                        | "msinfo32"
                        | "resmon"
                        | "odbcad32"
                        | "mdsched"
                        | "iscsicpl"
                )
        })
        || id.starts_with("microsoft.windowsterminal_")
        || id.starts_with("microsoft.windowsterminalpreview_")
        || id == "microsoft.windows.shell.rundialog"
    {
        return false;
    }

    // Shells and SDKs often have an opaque generated ID and a versioned name.
    if ["powershell", "command prompt", "命令提示符", "命令提示字元"]
        .iter()
        .any(|part| name.contains(part))
    {
        return false;
    }

    // Match whole product names, optionally followed by a version or edition.
    // Do not hide apps just because their name contains "power", "tools" or "studio".
    const TOOLS: &[&str] = &[
        "windows terminal",
        "windows tools",
        "windows administrative tools",
        "windows memory diagnostic",
        "registry editor",
        "task scheduler",
        "event viewer",
        "performance monitor",
        "resource monitor",
        "computer management",
        "system configuration",
        "system information",
        "终端",
        "終端機",
        "注册表编辑器",
        "任务计划程序",
        "事件查看器",
        "组件服务",
        "计算机管理",
        "性能监视器",
        "资源监视器",
        "系统配置",
        "系统信息",
        "windows 工具",
        "windows 内存诊断",
        "odbc",
        "iscsi",
        "虚拟网络编辑器",
        "恢复驱动器",
        "步骤记录器",
        "碎片整理和优化驱动器",
        "磁盘清理",
        "recovery drive",
        "steps recorder",
        "defragment and optimize drives",
        "disk cleanup",
        "vmware workstation",
        "oracle vm virtualbox",
        "oracle virtualbox",
        "hyper-v manager",
        "hyper-v 管理器",
        "sakurafrp",
        "图吧工具箱",
        "anaconda",
        "git bash",
        "git cmd",
        "git gui",
        "git faqs",
        "git release notes",
        "mitmweb",
        "mitmdump",
        "mitmproxy",
        "wsl",
        "docker desktop",
        "postman",
        "power automate",
        "microsoft power automate",
        "dev home",
        "node.js",
        "install additional tools for node.js",
        "python",
        "idle",
        "visual studio",
        "microsoft visual studio",
        "android studio",
        "cursor",
        "windsurf",
        "eclipse ide",
        "jetbrains",
        "pycharm",
        "intellij idea",
        "webstorm",
        "nsight",
        "nvidia nsight",
        "visual profiler",
        "application verifier",
        "windows app cert kit",
        "windows software development kit",
        "documentation for desktop apps",
        "documentation for windows store apps",
        "samples for desktop apps",
        "samples for windows store apps",
        "tools for desktop apps",
        "tools for windows store apps",
        "activate matlab",
        "deactivate matlab",
    ];
    !matches!(
        name.as_str(),
        "服务" | "services" | "运行" | "run" | "cmd" | "pwsh"
    ) && !TOOLS.iter().any(|tool| {
        name.strip_prefix(tool)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with([' ', '(', '（']))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_maintenance_links_and_tools_even_with_generated_ids() {
        for name in [
            "WeGame卸载",
            "卸载网易云音乐",
            "解除安裝遊戲",
            "Uninstall Steam",
            "Windows PowerShell (x86)",
            "Windows PowerShell ISE 5.1",
            "Anaconda PowerShell Prompt",
            "Developer Command Prompt for VS 2022",
            "vctl 的命令提示符",
            "Git Bash",
            "mitmweb",
            "Power Automate",
            "ODBC 数据源(64 位)",
            "Visual Studio Code",
            "VMware Workstation 17 Player",
            "磁盘清理",
        ] {
            assert!(
                !everyday_app(name, "Microsoft.AutoGenerated.{id}"),
                "{name}"
            );
        }
        for id in [
            r"C:\Apps\Game\unins000.exe",
            r"C:\Apps\uninst.exe",
            "Services.MSC",
            "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App",
            "pwsh.exe",
        ] {
            assert!(!everyday_app("Example", id), "{id}");
        }
    }

    #[test]
    fn keeps_daily_apps_and_does_not_match_parent_directories() {
        for name in [
            "WeGame",
            "英雄联盟WeGame版",
            "Wallpaper Engine：壁纸引擎",
            "PowerPoint",
            "微信",
            "网易云音乐",
            "Word",
            "文件资源管理器",
            "截图工具",
            "任务管理器",
            "控制面板",
            "OBS Studio",
            "Steam",
            "Windows 安全中心",
            "GitHub Desktop",
            "Pythonista",
        ] {
            assert!(everyday_app(name, r"C:\Tools\uninstall\app.exe"), "{name}");
        }
    }
}
