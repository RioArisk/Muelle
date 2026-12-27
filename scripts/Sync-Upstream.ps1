#Requires -Version 7.2
<#
.SYNOPSIS
同步上游 main，更新增强版补丁，构建并运行回归测试。只有 -Publish 才推送。
#>
[CmdletBinding(DefaultParameterSetName='Sync')]
param(
    [Parameter(ParameterSetName='Check')][switch]$CheckOnly,
    [Parameter(ParameterSetName='Build')][switch]$BuildOnly,
    [Parameter(ParameterSetName='Sync')][switch]$Publish,
    [Parameter(ParameterSetName='Patch',Mandatory)][string]$RefreshPatch
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$official = 'https://github.com/crafter-station/Muelle.git'

function Invoke-GitChecked {
    & git @args
    if ($LASTEXITCODE -ne 0) { throw "Git 失败，步骤为 $($args[0])。" }
}

function Write-SourcePatch([string]$Base) {
    $id = Invoke-GitChecked rev-parse --verify --end-of-options "$Base^{commit}"
    if (Invoke-GitChecked diff --name-only --diff-filter=U) { throw '请先解决全部合并冲突。' }
    New-Item -ItemType Directory -Path patches -Force | Out-Null
    $file = 'patches/Muelle-windows.patch'
    # 由 Git 直接写入补丁，不经 PowerShell 转码。
    Invoke-GitChecked diff --cached --binary --full-index --no-color --no-ext-diff "--output=$file" $id -- apps/dock crates/muelle-shell crates/muelle-search
    if (!(Get-Item -LiteralPath $file).Length) { throw '未找到增强版源码差异。' }
    $oldIndex = $env:GIT_INDEX_FILE
    $index = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
    try {
        $env:GIT_INDEX_FILE = $index
        Invoke-GitChecked read-tree $id
        Invoke-GitChecked apply --check --cached --whitespace=error $file
    } finally {
        $env:GIT_INDEX_FILE = $oldIndex
        if (Test-Path -LiteralPath $index) { Remove-Item -LiteralPath $index }
    }
    [IO.File]::WriteAllText((Join-Path $root "patches/UPSTREAM"), $id + [char]10)
    Invoke-GitChecked add -- $file patches/UPSTREAM
}

function Invoke-ForkBuild {
    Push-Location apps/settings
    try {
        pnpm install --frozen-lockfile --ignore-scripts
        if ($LASTEXITCODE) { throw '前端依赖安装失败。' }
        pnpm test
        if ($LASTEXITCODE) { throw '前端测试失败。' }
        pnpm build
        if ($LASTEXITCODE) { throw '前端构建失败。' }
    } finally { Pop-Location }
    cargo build --release --locked -p muelle -p muelle-hook -p muelle-settings
    if ($LASTEXITCODE) { throw '正式版编译失败。' }
    $names = @(
        'mirror_only_progress','mirror_transition_respects',
        'tray_and_launcher_focus','a_game_above_explorer','only_a_present_desktop','focused_topmost_workspace',
        'grid_pages_have','grid_pins_keep','grid_search_is_local'
    )
    $result = & cargo test --release --locked -p muelle -p muelle-shell -p muelle-search -- @names
    $status = $LASTEXITCODE
    $result
    if ($status) { throw 'Rust 回归测试失败。' }
    foreach ($name in $names) {
        if (!($result -match "test .*$name.*\.\.\. ok")) { throw "未通过预期测试 $name。" }
    }
}

Push-Location -LiteralPath $root
try {
    if ($BuildOnly) { Invoke-ForkBuild; return }
    if ($RefreshPatch) { Write-SourcePatch $RefreshPatch; return }
    if ((Invoke-GitChecked branch --show-current) -ne 'main') { throw '请在 Fork 的 main 分支运行。' }
    if (Invoke-GitChecked status --porcelain) { throw '请先保存工作区修改。' }
    if (Test-Path -LiteralPath (Invoke-GitChecked rev-parse --git-path MERGE_HEAD)) { throw '合并尚未结束。' }
    $remote = Invoke-GitChecked remote get-url --push origin
    if ($remote -notmatch '^(https://github\.com/|git@github\.com:)RioArisk/Muelle(\.git)?$') { throw 'origin 不指向 RioArisk/Muelle。' }
    if ((Invoke-GitChecked rev-parse --is-shallow-repository) -eq 'true') { throw '请使用完整克隆或执行 git fetch --unshallow origin。' }
    Invoke-GitChecked fetch --no-tags origin refs/heads/main:refs/remotes/origin/main
    Invoke-GitChecked fetch --no-tags $official refs/heads/main:refs/remotes/upstream/main
    $upstream = Invoke-GitChecked rev-parse refs/remotes/upstream/main
    $fork = Invoke-GitChecked rev-parse origin/main
    Write-Host "Fork $fork"
    Write-Host "上游 $upstream"
    Invoke-GitChecked log --oneline "HEAD..$upstream"
    if ($CheckOnly) { return }
    Invoke-GitChecked merge --ff-only origin/main
    $count = [int](Invoke-GitChecked rev-list --count "HEAD..$upstream")
    if (!$count -and !$Publish) { Write-Host '已包含上游提交。'; return }
    if ($count) {
        & git merge --no-ff --no-commit $upstream
        if ($LASTEXITCODE) {
            $conflicts = @(Invoke-GitChecked diff --name-only --diff-filter=U)
            if ($conflicts -contains 'README.md') {
                # 首页使用独立中文说明。上游文档可从 upstream/main 查看。
                Invoke-GitChecked restore --source=HEAD --staged --worktree -- README.md
            }
            if (!$conflicts.Count -or (Invoke-GitChecked diff --name-only --diff-filter=U)) {
                throw '请查看 git status，手动解决冲突或执行 git merge --abort。没有推送。'
            }
        }
        Write-SourcePatch $upstream
    }
    Invoke-ForkBuild
    if ($count) {
        Invoke-GitChecked diff --exit-code
        Invoke-GitChecked commit -m "同步上游 Muelle $($upstream.Substring(0,12)) 并更新合并补丁"
    }
    if ($Publish) { Invoke-GitChecked push origin HEAD:refs/heads/main }
    Write-Host '验证完成。构建产物位于 Cargo 目标目录的 release 子目录。'
} finally { Pop-Location }
