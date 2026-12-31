<#
.SYNOPSIS
DLLを作り、Windowsサンドボックスで試すためのフォルダーにまとめる。PCの設定は変えない。

.PARAMETER Trace
キーを素通しにした理由を、trace.ps1で見られる版を作る。
#>
param([switch]$Trace)

$ErrorActionPreference = 'Stop'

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
    Invoke-Checked cargo $build
    Invoke-Checked rustup 'target', 'add', $target32
    Invoke-Checked cargo ($build + '--lib' + '--target' + $target32)
    $commit = Invoke-Checked git 'rev-parse', '--short', 'HEAD'
    # ビルドのたびにDLLの中身は少し変わるので、ソースで名前を決める。
    $entrySources = Invoke-Checked git 'rev-parse', 'HEAD:windows/entry/src', 'HEAD:windows/src/guard.rs'
    $entrySource = ($entrySources | ForEach-Object { $_.Substring(0, 7) }) -join '-'
} finally {
    Pop-Location
}
$version = ($metadata.packages | Where-Object name -eq 'aun-windows').version

$trial = Join-Path $metadata.target_directory 'aun-trial'
$package = Join-Path $trial 'package'
$files = Join-Path $package "aun\$version-$commit$(if ($Trace) { '-trace' })"
$entry = Join-Path $package "aun\entry-$entrySource"
$log = Join-Path $trial 'log'
New-Item -ItemType Directory -Force -Path $package, $log | Out-Null
# このフォルダーを開いているPowerShellがあると、フォルダー自体は消せない。
Get-ChildItem -LiteralPath $package | Remove-Item -Recurse
New-Item -ItemType Directory -Path $files, $entry | Out-Null
$release = Join-Path $metadata.target_directory 'release'
Copy-Item -LiteralPath (Join-Path $release 'aun_windows.dll'), (Join-Path $release 'aun_model.exe') -Destination $files
Copy-Item -LiteralPath $dictionaries -Destination $files
foreach ($name in $models.Keys) {
    Copy-Item -LiteralPath $models[$name] -Destination (Join-Path $files $name)
}
Copy-Item -LiteralPath (Join-Path $release 'aun_entry.dll') -Destination $entry
$release32 = Join-Path $metadata.target_directory "$target32\release"
Copy-Item -LiteralPath (Join-Path $release32 'aun_windows.dll') -Destination (Join-Path $files 'aun_windows32.dll')
Copy-Item -LiteralPath (Join-Path $release32 'aun_entry.dll') -Destination (Join-Path $entry 'aun_entry32.dll')
& (Join-Path $PSScriptRoot 'licenses.ps1') (Join-Path $files 'licenses')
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
