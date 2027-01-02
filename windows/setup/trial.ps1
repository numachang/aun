<#
.SYNOPSIS
Windowsサンドボックスの中で、aunの登録と解除を確かめ、もう一度登録して、打てる状態にする。
#>
$ErrorActionPreference = 'Stop'

if ($env:USERNAME -ne 'WDAGUtilityAccount') {
    throw 'Windowsサンドボックスの中だけで動かします。'
}

$setup = Join-Path $PSScriptRoot 'setup.ps1'
$edition = Import-PowerShellDataFile -LiteralPath (Join-Path $PSScriptRoot 'edition.psd1')
$service = $edition.Service

function Write-Step([string]$Title) {
    ''
    "== $Title"
}

function Invoke-Step([string]$Title, [scriptblock]$Run) {
    Write-Step $Title
    try {
        & $Run
    } catch {
        "失敗: $_"
    }
}

function Find-Everywhere {
    $searches = foreach ($word in $service.Trim('{}'), $edition.Profile.Trim('{}')) {
        foreach ($hive in 'HKLM\SOFTWARE', 'HKCU', 'HKU\.DEFAULT') {
            Start-Job -ArgumentList $hive, $word {
                param($hive, $word)
                $found = & reg.exe query $hive /s /f $word 2>$null
                if ($LASTEXITCODE -eq 0) {
                    $found | Where-Object { $_ }
                } else {
                    "${hive}: $word はありません。"
                }
            }
        }
    }
    $searches | Receive-Job -Wait -AutoRemoveJob
}

function Show-Languages {
    $languages = Get-WinUserLanguageList
    foreach ($language in $languages) {
        "$($language.LanguageTag): $($language.InputMethodTips -join ', ')"
    }
}

# DLLを読み込んだプロセスが残ると、ファイルを消せない。別のプロセスで作る。
function Test-Load([string]$System) {
    & "$env:SystemRoot\$System\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -Command @"
`$type = [Type]::GetTypeFromCLSID('$service')
`$object = [Activator]::CreateInstance(`$type)
'作れました: ' + `$object.GetType().FullName
(Get-Process -Id `$PID).Modules | Where-Object ModuleName -like 'aun_*' | ForEach-Object FileName
"@ 2>&1 | ForEach-Object { "$_" }
}

Start-Transcript -Path (Join-Path 'C:\aun-trial\log' "trial-$(Get-Date -Format yyyyMMdd-HHmmss).txt") | Out-Null
Invoke-Step 'Windowsの版と、入力方式' {
    (Get-CimInstance Win32_OperatingSystem | ForEach-Object { "$($_.Caption) $($_.Version)" })
    Show-Languages
}
Invoke-Step '登録する前' { & $setup check }
Invoke-Step '登録' { & $setup register -Confirm:$false; Show-Languages }
Invoke-Step 'DLLの読み込み（64ビット）' { Test-Load 'System32' }
Invoke-Step 'DLLの読み込み（32ビット）' { Test-Load 'SysWOW64' }
Invoke-Step '解除' { & $setup unregister -Confirm:$false; Show-Languages }
Invoke-Step '解除した後に残っているもの' { Find-Everywhere }
Invoke-Step 'もう一度登録' { & $setup register -Confirm:$false; Show-Languages }
Invoke-Step "最初の入力方式を$($edition.Name)にする" {
    Set-WinDefaultInputMethodOverride -InputTip "0411:$service$($edition.Profile)"
    (Get-WinDefaultInputMethodOverride).InputMethodTip
}
Stop-Transcript | Out-Null

Start-Process powershell.exe -WindowStyle Hidden -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $PSScriptRoot 'fields.ps1')
Start-Process msedge.exe -ArgumentList '--no-first-run', "file:///$((Join-Path $PSScriptRoot 'fields.html') -replace '\\', '/')"
''
'準備ができました。開いた窓とEdgeで打ってください。'
"$($edition.Name)に切り替わっていなければ、画面右下の入力方式の表示から選びます。"
