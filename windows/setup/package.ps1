<#
.SYNOPSIS
DLLを作り、Windowsサンドボックスで試すためのフォルダーにまとめる。PCの設定は変えない。

.PARAMETER Trace
キーを素通しにした理由を、trace.ps1で見られる版を作る。

.PARAMETER Blood
変換と採点をBloodで動かす試用版を、target\aun-blood-trial に作る。

.PARAMETER Native
64ビットの入力サービスとモデル常駐プロセスをBloodで作る。

.PARAMETER Vnni
-Native の採点を、このPCのAVX-512 VNNI向けにビルドする。
#>
param([switch]$Trace, [switch]$Blood, [switch]$Native, [switch]$Vnni)

$ErrorActionPreference = 'Stop'
if ($Native -and ($Trace -or $Blood)) { throw '-Native と -Trace、-Blood は併用できません。' }
if ($Vnni -and -not $Native) { throw '-Vnni には -Native が必要です。' }

$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$dictionaries = 'aun.dict', 'meanings.tsv' | ForEach-Object { Join-Path $root "data\$_" }
$models = @{
    'model.gguf' = Join-Path $root 'data\zenz\zenz-v3.1-xsmall-Q5_K_M.gguf'
    'model-small.gguf' = Join-Path $root 'data\zenz\zenz-v3.1-small-Q5_K_M.gguf'
}
foreach ($dictionary in $dictionaries + $models.Values | Where-Object { -not (Test-Path -LiteralPath $_) }) {
    throw "$dictionary がありません。docs/development.mdの手順で作ってください。"
}

$target32 = 'i686-pc-windows-msvc'

function Invoke-Checked([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Program $Arguments が失敗しました。"
    }
}

Push-Location $root
try {
    $metadata = Invoke-Checked cargo 'metadata', '--no-deps', '--format-version', '1' | ConvertFrom-Json
    $features = if ($Trace) { '--features', 'aun-windows/trace' } else { @() }
    $build = @('build', '--release', '-p', 'aun-windows', '-p', 'aun-entry') + $features
    if ($Native) {
        Invoke-Checked cargo 'build', '--release', '-p', 'aun-entry', '--features', 'blood-edition'
        $build += '--features', 'aun-windows/blood-edition,aun-entry/blood-edition'
    } else {
        if ($Blood) { $build += '--features', 'aun-windows/blood' }
        Invoke-Checked cargo $build
    }
    Invoke-Checked cargo 'build', '--release', '-p', 'aun-tray'
    if ($target32 -notin (Invoke-Checked rustup 'target', 'list', '--installed')) {
        Invoke-Checked rustup 'target', 'add', $target32
    }
    Invoke-Checked cargo ($build + '--lib' + '--target' + $target32)
    $commit = Invoke-Checked git 'rev-parse', '--short', 'HEAD'
    # ビルドのたびにDLLの中身は少し変わるので、ソースで名前を決める。
    $entrySource = (Invoke-Checked git 'rev-parse', 'HEAD:windows/entry/src').Substring(0, 7)
} finally {
    Pop-Location
}
$version = ($metadata.packages | Where-Object name -eq 'aun-windows').version

$trial = Join-Path $metadata.target_directory 'aun-trial'
if ($Blood) { $trial = Join-Path $metadata.target_directory 'aun-blood-trial' }
if ($Native) { $trial = Join-Path $metadata.target_directory 'aun-native-trial' }
if ($Vnni) { $trial = Join-Path $metadata.target_directory 'aun-vnni-trial' }
$package = Join-Path $trial 'package'
$files = Join-Path $package "aun\$version-$commit$(if ($Trace) { '-trace' })"
if ($Blood) { $files += '-blood' }
if ($Vnni) { $files += '-vnni' }
if ($Native) { $files += '-fastload-native' }
$entry = Join-Path $package "aun\entry-$entrySource"
$log = Join-Path $trial 'log'
New-Item -ItemType Directory -Force -Path $package, $log | Out-Null
# このフォルダーを開いているPowerShellがあると、フォルダー自体は消せない。
Get-ChildItem -LiteralPath $package | Remove-Item -Recurse
New-Item -ItemType Directory -Path $files, $entry | Out-Null
$release = Join-Path $metadata.target_directory 'release'
Copy-Item -LiteralPath (Join-Path $release 'aun_entry.dll') -Destination $entry
if (-not $Native) {
    Copy-Item -LiteralPath (Join-Path $release 'aun_windows.dll'), (Join-Path $release 'aun_model.exe') -Destination $files
}
Copy-Item -LiteralPath (Join-Path $release 'aun_tray.exe') -Destination $files
Copy-Item -LiteralPath $dictionaries -Destination $files
foreach ($name in $models.Keys) {
    Copy-Item -LiteralPath $models[$name] -Destination (Join-Path $files $name)
}
$release32 = Join-Path $metadata.target_directory "$target32\release"
Copy-Item -LiteralPath (Join-Path $release32 'aun_windows.dll') -Destination (Join-Path $files 'aun_windows32.dll')
Copy-Item -LiteralPath (Join-Path $release32 'aun_entry.dll') -Destination (Join-Path $entry 'aun_entry32.dll')
& (Join-Path $PSScriptRoot 'licenses.ps1') (Join-Path $files 'licenses')
if ($Blood -or $Native) {
    & (Join-Path $root 'blood\build.ps1') $files -Native:$Native -Vnni:$Vnni
}
$edition = if ($Native) { 'blood.psd1' } else { 'edition.psd1' }
Copy-Item -LiteralPath (Join-Path $PSScriptRoot $edition) -Destination (Join-Path $package 'edition.psd1')
foreach ($name in 'setup.ps1', 'trial.ps1', 'trace.ps1', 'fields.ps1', 'fields.html') {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $name) -Destination $package
}

$escape = [Security.SecurityElement]
$sandbox = Join-Path $trial 'aun.wsb'
$configuration = @"
<Configuration>
  <Networking>Disable</Networking>
  <AudioInput>Disable</AudioInput>
  <MappedFolders>
    <MappedFolder>
      <HostFolder>$($escape::Escape($package))</HostFolder>
      <SandboxFolder>C:\aun-trial\package</SandboxFolder>
      <ReadOnly>true</ReadOnly>
    </MappedFolder>
    <MappedFolder>
      <HostFolder>$($escape::Escape($log))</HostFolder>
      <SandboxFolder>C:\aun-trial\log</SandboxFolder>
      <ReadOnly>false</ReadOnly>
    </MappedFolder>
  </MappedFolders>
  <LogonCommand>
    <Command>cmd.exe /c start powershell.exe -NoExit -ExecutionPolicy Bypass -File C:\aun-trial\package\trial.ps1</Command>
  </LogonCommand>
</Configuration>
"@
[IO.File]::WriteAllText($sandbox, $configuration)

"できました。これを開くと、サンドボックスで試せます: $sandbox"
"記録は、ここに書き出されます: $log"
