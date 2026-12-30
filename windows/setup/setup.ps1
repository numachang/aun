<#
.SYNOPSIS
aunをWindowsのIMEとして登録する、解除する、残りがないか確かめる。

.DESCRIPTION
register   DLLと辞書をC:\Program Files\aunに置き、IMEとして登録する。登録してあれば、新しい版に入れ替える。PCの設定を変える。
           開いているアプリも、次に前面に来たときに新しい版になる。入口のDLLが変わったときだけは、開き直しが要る。
           小型AIモデルのプログラムを、サインインしたときに起動するようにし、すぐに起動する。
unregister 登録を解除し、置いたファイルを消す。PCの設定を変える。
check      登録とファイルが残っていないか調べる。何も変えない。

registerとunregisterには、管理者の権限が要る。
#>
[CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
param(
    [Parameter(Mandatory)]
    [ValidateSet('register', 'unregister', 'check')]
    [string]$Action
)

$ErrorActionPreference = 'Stop'

$Service = '{3E3C8AE6-DD5D-4203-8D95-453A4C290EA2}'
$InputTip = "0x0411:$Service{0820F844-5803-4C97-B824-DDB49D7F77C4}"
$ClassKey = "HKLM:\SOFTWARE\Classes\CLSID\$Service\InprocServer32"
$UserKey = "HKCU:\Software\Microsoft\CTF\TIP\$Service"
$Installed = Join-Path $env:ProgramFiles 'aun'
$Source = Join-Path $PSScriptRoot 'aun'
$EntryName = 'aun_entry.dll'
$ServiceName = 'aun_windows.dll'
$ModelName = 'aun_model.exe'
# タスク スケジューラに登録する名前。
$ModelTask = 'aun-model'
# 入口のDLLが読む、使う版のフォルダー名。
$Current = Join-Path $Installed 'current.txt'

function Assert-Administrator {
    $user = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    if (-not $user.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw '管理者として開いたPowerShellで実行してください。'
    }
}

function Invoke-Regsvr32([string[]]$Arguments) {
    $process = Start-Process regsvr32.exe -ArgumentList $Arguments -Wait -PassThru
    $process.ExitCode
}

# サインインしている人の入力方式の一覧に、aunを加える、または一覧から外す。
function Set-InputTip([switch]$Remove) {
    if (-not ('Aun.InputDll' -as [type])) {
        Add-Type -Namespace Aun -Name InputDll -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("input.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode)]
[System.Runtime.InteropServices.DefaultDllImportSearchPaths(System.Runtime.InteropServices.DllImportSearchPath.System32)]
public static extern bool InstallLayoutOrTip(string list, uint flags);
'@
    }
    $flags = if ($Remove) { 1 } else { 0 }
    [Aun.InputDll]::InstallLayoutOrTip($InputTip, $flags)
}

# 見つからないときもキーがないときも、何も返さない。
function Search-Registry([string]$Key, [string]$Word) {
    # Stopのままだと、reg.exeのエラー出力が例外になる。
    $ErrorActionPreference = 'Continue'
    $found = & reg.exe query $Key /s /f $Word 2>$null
    if ($LASTEXITCODE -eq 0) {
        $found | Where-Object { $_ -match '^HKEY_' }
    }
}

function Get-RegisteredKeys {
    $keys = @(
        'HKLM\SOFTWARE\Classes\CLSID'
        'HKLM\SOFTWARE\Microsoft\CTF'
        'HKLM\SOFTWARE\WOW6432Node\Microsoft\CTF'
        'HKCU\Software\Microsoft\CTF'
        'HKCU\Control Panel\International'
        'HKCU\Keyboard Layout'
    )
    foreach ($key in $keys) {
        Search-Registry $key $Service.Trim('{}')
    }
}

function Get-InstalledFiles {
    if (Test-Path -LiteralPath $Installed) {
        Get-ChildItem -LiteralPath $Installed -Recurse -File | ForEach-Object FullName
    }
}

function Get-RegisteredDll {
    if (Test-Path -LiteralPath $ClassKey) {
        (Get-Item -LiteralPath $ClassKey).GetValue('')
    }
}

# 指定したDLLが入ったフォルダーを、同じ名前で置き、置いた場所を返す。
function Install-Folder([string]$Dll) {
    $folders = @(Get-ChildItem -LiteralPath $Source -Directory |
        Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName $Dll) })
    if ($folders.Count -ne 1) {
        throw "$Source に、$Dll の入ったフォルダーが1つだけ要ります。"
    }
    $target = Join-Path $Installed $folders[0].Name
    New-Item -ItemType Directory -Force -Path $target | Out-Null
    foreach ($file in Get-ChildItem -LiteralPath $folders[0].FullName -File) {
        $copy = Join-Path $target $file.Name
        $isSame = (Test-Path -LiteralPath $copy) -and
            (Get-FileHash -LiteralPath $copy).Hash -eq (Get-FileHash -LiteralPath $file.FullName).Hash
        if (-not $isSame) {
            Copy-Item -LiteralPath $file.FullName -Destination $copy
        }
    }
    $target
}

# 開いているアプリがいつ読んでも、前の版か新しい版のどちらかが書いてあるようにする。
function Set-CurrentVersion([string]$Version) {
    if (Test-Path -LiteralPath $Current) {
        $new = "$Current.new"
        [IO.File]::WriteAllText($new, $Version)
        [IO.File]::Replace($new, $Current, [NullString]::Value)
    } else {
        [IO.File]::WriteAllText($Current, $Version)
    }
}

function Get-ModelTask {
    Get-ScheduledTask -TaskName $ModelTask -ErrorAction SilentlyContinue
}

function Unregister-ModelTask {
    Unregister-ScheduledTask -TaskName $ModelTask -Confirm:$false
}

# 管理者のPowerShellから直接起動すると、管理者の権限で動く。タスクにすると、ふだんの権限で動く。
function Start-ModelTask([string]$Program) {
    $user = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $task = @{
        Action = New-ScheduledTaskAction -Execute "`"$Program`""
        Trigger = New-ScheduledTaskTrigger -AtLogOn -User $user
        Principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
        # 何も指定しないと、電池では動かず、3日で止まり、優先度が下がる。
        Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
            -ExecutionTimeLimit ([TimeSpan]::Zero) -Priority 5 -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
    }
    Register-ScheduledTask -TaskName $ModelTask -Description 'aunの小型AIモデル' @task | Out-Null
    Start-ScheduledTask -TaskName $ModelTask
}

function Stop-Model {
    if (Get-ModelTask) {
        Unregister-ModelTask
    }
    $name = [IO.Path]::GetFileNameWithoutExtension($ModelName)
    $running = @(Get-Process -Name $name -ErrorAction SilentlyContinue | Where-Object Path -like "$Installed\*")
    foreach ($process in $running) {
        Stop-Process -InputObject $process -Force
        # 終わるまで、ファイルを消せない。
        $process.WaitForExit(5000) | Out-Null
    }
}

function Register-Aun {
    $service = Install-Folder $ServiceName
    # 入口のフォルダー名は中身で決まる。同じなら、登録してあるものを使い続ける。
    $registered = Get-RegisteredDll
    $folder = Install-Folder $EntryName
    $entry = Join-Path $folder $EntryName
    Set-CurrentVersion (Split-Path -Leaf $service)
    if ($registered -eq $entry) {
        "新しい版に入れ替えました: $service"
        '開いているアプリも、次に前面に来たときに新しい版になります。'
    } else {
        $code = Invoke-Regsvr32 '/s', "`"$entry`""
        if ($code -ne 0) {
            try { Unregister-Aun } catch { Write-Warning $_ }
            throw "登録に失敗しました（regsvr32の終了コード: $code）。checkで、残りがないか確かめてください。"
        }
        if (-not (Set-InputTip)) {
            Write-Warning '入力方式の一覧に加えられませんでした。設定の「時刻と言語」の「言語と地域」で、日本語にaunを加えてください。'
        }
        "登録しました: $service"
        if ($registered) {
            '入口のDLLが変わりました。変換や表示は、開いているアプリでも、次に前面に来たときに新しい版になります。'
            'アイコンが古いままなら、タスク マネージャーでエクスプローラーを再起動してください。'
        }
    }
    # モデルがなくても、辞書だけで打てる。
    try {
        Stop-Model
        Start-ModelTask (Join-Path $service $ModelName)
    } catch {
        Write-Warning "小型AIモデルを起動できませんでした。辞書だけで変換します: $_"
    }
    Remove-Files (Get-ChildItem -LiteralPath $Installed -Directory | Where-Object FullName -notin $service, $folder)
}

# 使用中のDLLと辞書は消せずに残る。次の登録か解除で消す。
function Remove-Files([IO.DirectoryInfo[]]$Folders) {
    foreach ($folder in $Folders) {
        foreach ($name in $EntryName, $ServiceName, 'aun.dict', 'meanings.tsv', $ModelName, 'model.gguf') {
            $file = Join-Path $folder.FullName $name
            Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue
        }
        if (-not (Get-ChildItem -LiteralPath $folder.FullName -Force)) {
            Remove-Item -LiteralPath $folder.FullName
        }
    }
}

function Unregister-Aun {
    if (-not (Set-InputTip -Remove)) {
        Write-Warning '入力方式の一覧から外せませんでした。'
    }
    $dlls = @()
    $dlls += Get-RegisteredDll
    if (Test-Path -LiteralPath $Installed) {
        $dlls += Get-ChildItem -LiteralPath $Installed -Recurse -Filter $EntryName | ForEach-Object FullName
    }
    $dll = $dlls | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
    if ($dll) {
        $code = Invoke-Regsvr32 '/u', '/s', "`"$dll`""
        # DLLを読み込めなければ、登録もできていない。登録がなければ、ファイルを消してよい。
        if ($code -ne 0 -and (Get-RegisteredKeys)) {
            throw "解除に失敗しました（regsvr32の終了コード: $code）。ファイルは残してあります。"
        }
    }
    Stop-Model
    # TSFの解除では、サインインしている人の分が残る。
    if (Test-Path -LiteralPath $UserKey) {
        Remove-Item -LiteralPath $UserKey -Recurse
    }
    if (Test-Path -LiteralPath $Installed) {
        Remove-Item -LiteralPath $Current -ErrorAction SilentlyContinue
        Remove-Files (Get-ChildItem -LiteralPath $Installed -Directory)
        if (-not (Get-ChildItem -LiteralPath $Installed -Force)) {
            Remove-Item -LiteralPath $Installed
        }
    }
    '解除しました。'
}

switch ($Action) {
    'check' { }
    default {
        Assert-Administrator
        if (-not $PSCmdlet.ShouldProcess($env:COMPUTERNAME, "aunの$Action")) {
            return
        }
        if ($Action -eq 'register') { Register-Aun } else { Unregister-Aun }
    }
}

$tasks = @(Get-ModelTask | ForEach-Object { "タスク スケジューラ: $($_.TaskName)" })
$remains = @(Get-RegisteredKeys) + $tasks + @(Get-InstalledFiles)
if ($remains) {
    '見つかったもの:'
    $remains
    if ($Action -eq 'unregister' -and (Get-InstalledFiles)) {
        Write-Warning '使用中のファイルは消せません。サインアウトしてから、もう一度unregisterを実行してください。'
    }
} else {
    'aunの登録もファイルもありません。'
}
