<#
.SYNOPSIS
aunをWindowsのIMEとして登録する、解除する、残りがないか確かめる。

.DESCRIPTION
register   DLLと辞書をProgram Filesのaun（Rust版）かaun-blood（Blood版）に置き、IMEとして登録する。登録してあれば、新しい版に入れ替える。
           開いているアプリも、次に前面に来たときに新しい版になる。入口のDLLが変わったときだけは、開き直しが要る。
           小型AIモデルと、設定の窓を開くタスクトレイのアイコンを、サインインしたときに起動するようにし、すぐに起動する。
unregister 登録を解除し、置いたファイルを消す。PCの設定を変える。使用中のファイルは、PCを再起動したときに消える。
enable     自分の入力方式の一覧に、aunを加える。registerが使う。
disable    自分の入力方式の一覧から、aunを外す。unregisterが使う。
use-xsmall 小さくて軽い小型AIモデルを使う。すぐに切り替わる。
use-small  標準の小型AIモデルに戻す。
record-retyping
           Backspaceで打ち直した入力だけを、自分のフォルダーに残す。次に確定する入力から効く。初めは残さない。
record-all
           打った入力を全部、自分のフォルダーに残す。打ち直していないパスワードも残ることがある。
stop-recording
           打鍵を残すのをやめる。残したファイルは消さない。
check      登録とファイルが残っていないか調べる。何も変えない。

registerとunregisterには、管理者の権限が要る。
#>
[CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
param(
    [Parameter(Mandatory)]
    [ValidateSet('register', 'unregister', 'enable', 'disable', 'use-small', 'use-xsmall', 'record-retyping', 'record-all', 'stop-recording', 'check')]
    [string]$Action
)

$ErrorActionPreference = 'Stop'

if (-not [Environment]::Is64BitProcess) {
    # 32ビットだと、別のフォルダーとレジストリを見る。
    throw '64ビットのPowerShellで実行してください。'
}

$Edition = Import-PowerShellDataFile -LiteralPath (Join-Path $PSScriptRoot 'edition.psd1')
$Product = $Edition.Product
$Products = 'aun', 'aun-blood'
if ($Product -notin $Products) { throw 'インストール先を確認できません。' }
$ServiceId = $Edition.Service
$InputTip = "0x0411:$ServiceId$($Edition.Profile)"
$UserKey = "HKCU:\Software\Microsoft\CTF\TIP\$ServiceId"
# 32ビットのプログラムから起動されると、環境変数のProgramFilesは32ビット用の場所を指す。
$ProgramFiles = [Environment]::GetFolderPath('ProgramFiles')
$Installed = Join-Path $ProgramFiles $Product
$Source = Join-Path $PSScriptRoot 'aun'
# 64ビットのアプリと、32ビットのアプリに読み込まれるもの。
$Architectures = @(
    @{
        Entry = 'aun_entry.dll'
        ClassKey = "HKLM:\SOFTWARE\Classes\CLSID\$ServiceId\InprocServer32"
        Regsvr32 = Join-Path $env:SystemRoot 'System32\regsvr32.exe'
    }
    @{
        Entry = 'aun_entry32.dll'
        ClassKey = "HKLM:\SOFTWARE\Classes\WOW6432Node\CLSID\$ServiceId\InprocServer32"
        Regsvr32 = Join-Path $env:SystemRoot 'SysWOW64\regsvr32.exe'
    }
)
$ServiceName = 'aun_windows.dll'
$ModelName = 'aun_model.exe'
$TrayName = 'aun_tray.exe'
$Placed = $Architectures.Entry + $ServiceName + 'aun_windows32.dll' + 'aun.dict' + 'meanings.tsv' + $ModelName + 'model.gguf' + 'model-small.gguf' + 'licenses'
$Placed += 'aun_core.exe', 'aun_score.exe', 'vcruntime140.dll', $TrayName
$ModelTask = "$Product-model"
$TrayTask = "$Product-tray"
$UserTask = "$Product-user"
# 解除したときに使用中だったものの置き場所。
$LockedPrefix = 'removed-'
# 入口のDLLが読む、使う版のフォルダー名。
$Current = Join-Path $Installed 'current.txt'
$NewCurrent = "$Current.new"
# HRESULTにしたもの。
$ERROR_SHARING_VIOLATION = 0x80070020
$ERROR_USER_MAPPED_FILE = 0x800704C8

function Assert-Administrator {
    $user = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    if (-not $user.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw '管理者として開いたPowerShellで実行してください。'
    }
}

function Get-CurrentUser {
    [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
}

# 別の人の管理者権限で実行しているときも、画面を使っている人のSIDを返す。
function Get-SignedInUser {
    $session = (Get-Process -Id $PID).SessionId
    $shell = Get-CimInstance Win32_Process -Filter "Name = 'explorer.exe' AND SessionId = $session" |
        Select-Object -First 1
    if ($shell) {
        (Invoke-CimMethod -InputObject $shell -MethodName GetOwnerSid).Sid
    } else {
        Get-CurrentUser
    }
}

function Invoke-Regsvr32([string]$Program, [string[]]$Arguments) {
    $process = Start-Process $Program -ArgumentList $Arguments -Wait -PassThru
    $process.ExitCode
}

function Set-InputTip([switch]$Remove) {
    if (-not ('Aun.InputDll' -as [type])) {
        Add-Type -Namespace Aun -Name InputDll -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("input.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode)]
[System.Runtime.InteropServices.DefaultDllImportSearchPaths(System.Runtime.InteropServices.DllImportSearchPath.System32)]
public static extern bool InstallLayoutOrTip(string list, uint flags);
'@
    }
    $ILOT_UNINSTALL = 1
    $flags = if ($Remove) { $ILOT_UNINSTALL } else { 0 }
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
    $user = "HKU\$(Get-SignedInUser)"
    $keys = @(
        'HKLM\SOFTWARE\Classes\CLSID'
        'HKLM\SOFTWARE\Classes\WOW6432Node\CLSID'
        'HKLM\SOFTWARE\Microsoft\CTF'
        'HKLM\SOFTWARE\WOW6432Node\Microsoft\CTF'
        "$user\Software\Microsoft\CTF"
        "$user\Control Panel\International"
        "$user\Keyboard Layout"
    )
    foreach ($key in $keys) {
        Search-Registry $key $ServiceId.Trim('{}')
    }
}

function Get-InstalledFolders {
    if (Test-Path -LiteralPath $Installed) {
        # setup はインストーラーが別に管理する。
        Get-ChildItem -LiteralPath $Installed -Directory | Where-Object Name -ne 'setup'
    }
}

function Get-InstalledFiles {
    if (Test-Path -LiteralPath $Installed) {
        Get-ChildItem -LiteralPath $Installed -File | ForEach-Object FullName
        Get-InstalledFolders | Get-ChildItem -Recurse -File | ForEach-Object FullName
    }
}

function Get-RegisteredDll($Architecture) {
    if (Test-Path -LiteralPath $Architecture.ClassKey) {
        (Get-Item -LiteralPath $Architecture.ClassKey).GetValue('')
    }
}

function Install-Folder([string]$Dll) {
    $folders = @(Get-ChildItem -LiteralPath $Source -Directory |
        Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName $Dll) })
    if ($folders.Count -ne 1) {
        throw "$Source に、$Dll の入ったフォルダーが1つだけ要ります。"
    }
    $target = Join-Path $Installed $folders[0].Name
    New-Item -ItemType Directory -Force -Path $target | Out-Null
    foreach ($file in Get-ChildItem -LiteralPath $folders[0].FullName -File -Recurse) {
        $copy = Join-Path $target $file.FullName.Substring($folders[0].FullName.Length)
        New-Item -ItemType Directory -Force -Path (Split-Path $copy) | Out-Null
        $isSame = (Test-Path -LiteralPath $copy) -and
            (Get-FileHash -LiteralPath $copy).Hash -eq (Get-FileHash -LiteralPath $file.FullName).Hash
        if ($isSame) {
            continue
        }
        try {
            Copy-Item -LiteralPath $file.FullName -Destination $copy
        } catch [IO.IOException] {
            # 同じ名前のフォルダーは、同じソースから作ったもの。使用中なら、置いてあるもので動く。
            if ($_.Exception.HResult -notin $ERROR_SHARING_VIOLATION, $ERROR_USER_MAPPED_FILE) {
                throw
            }
            Write-Warning "使用中なので、置いてあるものを使います: $copy"
        }
    }
    $target
}

# 開いているアプリがいつ読んでも、前の版か新しい版のどちらかが書いてあるようにする。
function Set-CurrentVersion([string]$Version) {
    if (Test-Path -LiteralPath $Current) {
        [IO.File]::WriteAllText($NewCurrent, $Version)
        [IO.File]::Replace($NewCurrent, $Current, [NullString]::Value)
    } else {
        [IO.File]::WriteAllText($Current, $Version)
    }
}

function Get-Task([string]$Name) {
    Get-ScheduledTask -TaskName $Name -ErrorAction SilentlyContinue
}

# 管理者のPowerShellから直接起動すると、管理者の権限で動く。タスクにすると、ふだんの権限で動く。
function Start-Task([string]$Name, [string]$Description, [string]$Program) {
    $user = Get-SignedInUser
    $task = @{
        Action = New-ScheduledTaskAction -Execute "`"$Program`""
        Trigger = New-ScheduledTaskTrigger -AtLogOn -User $user
        Principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
        # 何も指定しないと、電池では動かず、3日で止まり、優先度が下がる。
        Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
            -ExecutionTimeLimit ([TimeSpan]::Zero) -Priority 5 -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
    }
    Register-ScheduledTask -TaskName $Name -Description "$($Edition.Name)の$Description" @task | Out-Null
    Start-ScheduledTask -TaskName $Name
}

function Get-Running([string]$Program, [string]$Folder = $Installed) {
    $name = [IO.Path]::GetFileNameWithoutExtension($Program)
    Get-Process -Name $name -ErrorAction SilentlyContinue | Where-Object Path -like "$Folder\*"
}

function Stop-Programs([Diagnostics.Process[]]$Running) {
    foreach ($process in $Running) {
        Stop-Process -InputObject $process -Force
        # 終わるまで、ファイルを消せない。
        $process.WaitForExit(5000) | Out-Null
    }
}

function Remove-Task([string]$Name) {
    if (Get-Task $Name) {
        Unregister-ScheduledTask -TaskName $Name -Confirm:$false
    }
}

function Stop-Model {
    Remove-Task $ModelTask
    Stop-Programs (Get-Running $ModelName)
}

# 自分で終わらせないと、アイコンがタスクトレイに残る。
function Stop-Tray([Diagnostics.Process[]]$Running) {
    # Stopのままだと、taskkill.exeのエラー出力が例外になる。
    $ErrorActionPreference = 'Continue'
    foreach ($process in $Running) {
        & (Join-Path $env:SystemRoot 'System32\taskkill.exe') /PID $process.Id *> $null
        $process.WaitForExit(3000) | Out-Null
    }
    Stop-Programs ($Running | Where-Object { -not $_.HasExited })
}

# アイコンは、両方の版で1つにする。今入れた版のものに替える。
function Start-Tray([string]$Program) {
    Remove-Task $TrayTask
    Stop-Tray ($Products | ForEach-Object { Get-Running $TrayName (Join-Path $ProgramFiles $_) })
    Start-Task $TrayTask '設定' $Program
}

# もう一方の版が残っていれば、そのアイコンを出す。
function Remove-Tray {
    Remove-Task $TrayTask
    Stop-Tray (Get-Running $TrayName)
    $Products | Where-Object { $_ -ne $Product -and (Get-Task "$_-tray") } |
        ForEach-Object { Start-ScheduledTask -TaskName "$_-tray" }
}

function Set-Choice([string]$Name, [string]$Value) {
    $key = "Registry::HKEY_USERS\$(Get-SignedInUser)\Software\$Product"
    if (-not (Test-Path -LiteralPath $key)) {
        New-Item -Path $key | Out-Null
    }
    Set-ItemProperty -LiteralPath $key -Name $Name -Value $Value
}

function Enable-Aun {
    Set-InputTip
}

function Disable-Aun {
    Set-InputTip -Remove
    # TSFの解除では、一覧の設定が残る。
    foreach ($key in $UserKey, "HKCU:\Software\$Product") {
        if (Test-Path -LiteralPath $key) {
            Remove-Item -LiteralPath $key -Recurse
        }
    }
}

# 一覧は人ごとにあり、本人の権限でしか変えられない。`$Name`は、enableかdisable。
function Invoke-ForSignedInUser([string]$Name) {
    $user = Get-SignedInUser
    if ($user -eq (Get-CurrentUser)) {
        return $(if ($Name -eq 'enable') { Enable-Aun } else { Disable-Aun })
    }
    $program = Join-Path $PSHOME 'powershell.exe'
    $arguments = "-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$PSCommandPath`" $Name"
    $task = @{
        TaskName = $UserTask
        Action = New-ScheduledTaskAction -Execute $program -Argument $arguments
        Principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
        Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
    }
    Register-ScheduledTask @task -Force | Out-Null
    try {
        Start-ScheduledTask -TaskName $UserTask
        $SCHED_S_TASK_HAS_NOT_RUN = 0x41303
        $SCHED_S_TASK_RUNNING = 0x41301
        $limit = (Get-Date).AddSeconds(30)
        do {
            Start-Sleep -Milliseconds 200
            $result = (Get-ScheduledTaskInfo -TaskName $UserTask).LastTaskResult
        } while ($result -in $SCHED_S_TASK_HAS_NOT_RUN, $SCHED_S_TASK_RUNNING -and (Get-Date) -lt $limit)
        $result -eq 0
    } finally {
        Unregister-ScheduledTask -TaskName $UserTask -Confirm:$false
    }
}

function Register-Aun {
    $service = Install-Folder $ServiceName
    $folder = Install-Folder $Architectures[1].Entry
    Set-CurrentVersion (Split-Path -Leaf $service)
    $isFirst = $true
    $isChanged = $false
    foreach ($architecture in $Architectures) {
        $entry = Join-Path $folder $architecture.Entry
        $registered = Get-RegisteredDll $architecture
        if ($registered) {
            $isFirst = $false
        }
        if ($registered -eq $entry) {
            continue
        }
        $isChanged = $true
        $code = Invoke-Regsvr32 $architecture.Regsvr32 '/s', "`"$entry`""
        if ($code -ne 0) {
            try { Unregister-Aun } catch { Write-Warning $_ }
            throw "$($architecture.Entry)の登録に失敗しました（regsvr32の終了コード: $code）。checkで、残りがないか確かめてください。"
        }
    }
    if (-not (Invoke-ForSignedInUser 'enable')) {
        Write-Warning "入力方式の一覧に加えられませんでした。設定の「時刻と言語」の「言語と地域」で、日本語に$($Edition.Name)を加えてください。"
    }
    if ($isFirst) {
        "登録しました: $service"
    } else {
        "新しい版に入れ替えました: $service"
        '開いているアプリも、次に前面に来たときに新しい版になります。'
        if ($isChanged) {
            'アイコンが古いままなら、タスク マネージャーでエクスプローラーを再起動してください。'
        }
    }
    # モデルがなくても、辞書だけで打てる。
    try {
        Stop-Model
        Start-Task $ModelTask '小型AIモデル' (Join-Path $service $ModelName)
    } catch {
        Write-Warning "小型AIモデルを起動できませんでした。辞書だけで変換します: $_"
    }
    try {
        Start-Tray (Join-Path $service $TrayName)
    } catch {
        Write-Warning "タスクトレイのアイコンを出せませんでした。設定は、setup.ps1で変えられます: $_"
    }
    Remove-Files (Get-InstalledFolders | Where-Object FullName -notin $service, $folder)
}

# 使用中のDLLと辞書は消せずに残る。次の登録か解除で消す。
function Remove-Files([IO.DirectoryInfo[]]$Folders) {
    foreach ($folder in $Folders) {
        foreach ($name in $Placed) {
            $file = Join-Path $folder.FullName $name
            Remove-Item -LiteralPath $file -Recurse -Force -ErrorAction SilentlyContinue
        }
        if (-not (Get-ChildItem -LiteralPath $folder.FullName -Force)) {
            Remove-Item -LiteralPath $folder.FullName
        }
    }
}

function Remove-AtRestart([string]$Path) {
    if (-not ('Aun.Kernel32' -as [type])) {
        Add-Type -Namespace Aun -Name Kernel32 -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("kernel32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode, SetLastError = true)]
[System.Runtime.InteropServices.DefaultDllImportSearchPaths(System.Runtime.InteropServices.DllImportSearchPath.System32)]
public static extern bool MoveFileEx(string from, System.IntPtr to, uint flags);
'@
    }
    $MOVEFILE_DELAY_UNTIL_REBOOT = 4
    if (-not [Aun.Kernel32]::MoveFileEx($Path, [IntPtr]::Zero, $MOVEFILE_DELAY_UNTIL_REBOOT)) {
        Write-Warning "再起動したときに消すようにできませんでした: $Path"
    }
}

# 使用中のファイルは消せないが、移すことはできる。
# 元の場所のまま再起動したときに消すと、その前に入れ直した同じ版まで消してしまう。
function Move-LockedFiles {
    $locked = @(foreach ($folder in Get-InstalledFolders) {
        if (-not $folder.Name.StartsWith($LockedPrefix)) {
            Get-ChildItem -LiteralPath $folder.FullName -File | Where-Object Name -in $Placed
        }
    })
    if (-not $locked) {
        return
    }
    $place = Join-Path $Installed "$LockedPrefix$([Guid]::NewGuid())"
    New-Item -ItemType Directory -Path $place | Out-Null
    foreach ($file in $locked) {
        $moved = Join-Path $place "$([Guid]::NewGuid())$($file.Extension)"
        try {
            Move-Item -LiteralPath $file.FullName -Destination $moved
            Remove-AtRestart $moved
        } catch {
            Write-Warning "移せませんでした: $($file.FullName)"
        }
    }
    foreach ($folder in $locked.DirectoryName | Select-Object -Unique) {
        if (-not (Get-ChildItem -LiteralPath $folder -Force)) {
            Remove-Item -LiteralPath $folder
        }
    }
    # 中が空になってから消えるように、最後にする。
    Remove-AtRestart $place
    Remove-AtRestart $Installed
}

function Unregister-Aun {
    if (-not (Invoke-ForSignedInUser 'disable')) {
        Write-Warning '入力方式の一覧から外せませんでした。'
    }
    foreach ($architecture in $Architectures) {
        $dlls = @(Get-RegisteredDll $architecture | Where-Object { $_ -like "$Installed\*" })
        $dlls += Get-InstalledFolders | Get-ChildItem -File -Filter $architecture.Entry | ForEach-Object FullName
        $dll = $dlls | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
        if (-not $dll) {
            continue
        }
        $code = Invoke-Regsvr32 $architecture.Regsvr32 '/u', '/s', "`"$dll`""
        # DLLを読み込めなければ、登録もできていない。登録がなければ、ファイルを消してよい。
        if ($code -ne 0 -and (Get-RegisteredKeys)) {
            throw "$($architecture.Entry)の解除に失敗しました（regsvr32の終了コード: $code）。ファイルは残してあります。"
        }
    }
    Stop-Model
    Remove-Tray
    if (Test-Path -LiteralPath $Installed) {
        Remove-Item -LiteralPath $Current, $NewCurrent -ErrorAction SilentlyContinue
        Remove-Files (Get-InstalledFolders)
        Move-LockedFiles
        if (-not (Get-ChildItem -LiteralPath $Installed -Force)) {
            Remove-Item -LiteralPath $Installed
        }
    }
    '解除しました。'
}

switch ($Action) {
    'check' { }
    'enable' { exit [int](-not (Enable-Aun)) }
    'disable' { exit [int](-not (Disable-Aun)) }
    'use-small' { Set-Choice 'Model' 'small'; '小型AIモデルをsmallにしました。'; exit }
    'use-xsmall' { Set-Choice 'Model' 'xsmall'; '小型AIモデルをxsmallにしました。'; exit }
    'record-retyping' { Set-Choice 'Record' 'retyping'; "打ち直した入力を、%LOCALAPPDATA%\$Product\retyped.jsonlに残します。"; exit }
    'record-all' { Set-Choice 'Record' 'all'; "打った入力を全部、%LOCALAPPDATA%\$Product\retyped.jsonlに残します。打ち直していないパスワードも、残ることがあります。"; exit }
    'stop-recording' { Set-Choice 'Record' 'nothing'; '打鍵を、もう残しません。'; exit }
    default {
        Assert-Administrator
        if (-not $PSCmdlet.ShouldProcess($env:COMPUTERNAME, "$($Edition.Name)の$Action")) {
            return
        }
        if ($Action -eq 'register') { Register-Aun } else { Unregister-Aun }
    }
}

$tasks = @($ModelTask, $TrayTask | ForEach-Object { Get-Task $_ } | ForEach-Object { "タスク スケジューラ: $($_.TaskName)" })
$remains = @(Get-RegisteredKeys) + $tasks + @(Get-InstalledFiles)
if ($remains) {
    '見つかったもの:'
    $remains
    if ($Action -eq 'unregister' -and (Get-InstalledFiles)) {
        Write-Warning '使用中のファイルは、PCを再起動したときに消えます。'
    }
} else {
    "$($Edition.Name)の登録もファイルもありません。"
}
