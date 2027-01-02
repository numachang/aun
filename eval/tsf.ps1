# Run in an isolated Windows session. Each folder contains one complete x64 build.
param(
    [Parameter(Mandatory)][string]$TestExe,
    [Parameter(Mandatory)][string[]]$Folders,
    [Parameter(Mandatory)][string]$OutputDir,
    [ValidateRange(1, 100)][int]$Rounds = 6
)
$ErrorActionPreference = 'Stop'
if (Get-Process aun_model -ErrorAction SilentlyContinue) { throw 'Use a session with no running aun_model.' }
$exe = (Resolve-Path -LiteralPath $TestExe).Path
$builds = @($Folders | ForEach-Object { Get-Item -LiteralPath $_ })
if (($builds.Name | Sort-Object -Unique).Count -ne $builds.Count) { throw 'Use distinct folder names.' }
$logs = New-Item -ItemType Directory -Path $OutputDir

function Invoke-TsfCase([string]$case) {
    $lines = & $exe --ignored --nocapture --exact "app::native::native_$case"
    if ($LASTEXITCODE -ne 0 -or -not ($lines -match 'test result: ok. 1 passed')) {
        throw "$case failed ($env:AUN_BLOOD_DIR)"
    }
    $lines
}

$previous = $env:AUN_BLOOD_DIR
$local = $env:LOCALAPPDATA
$encoding = [Console]::OutputEncoding
try {
    [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
    for ($round = 0; $round -lt $Rounds; $round++) {
        for ($i = 0; $i -lt $builds.Count; $i++) {
            $build = $builds[($round + $i) % $builds.Count]
            $env:AUN_BLOOD_DIR = $build.FullName
            $env:LOCALAPPDATA = Join-Path $logs.FullName "profiles\$round-$($build.Name)"
            New-Item -ItemType Directory -Path "$env:LOCALAPPDATA\aun" | Out-Null
            $model = Start-Process -FilePath (Join-Path $build.FullName 'aun_model.exe') -WindowStyle Hidden -PassThru
            try {
                Start-Sleep -Milliseconds 700
                if ($model.HasExited) { throw "Model exited ($build)" }
                $log = @(
                    Invoke-TsfCase model
                    1..6 | ForEach-Object { Invoke-TsfCase fresh }
                    Invoke-TsfCase daily
                    Invoke-TsfCase commit
                    Invoke-TsfCase model
                )
                if ($model.HasExited) { throw "Model exited ($build)" }
                $log | Set-Content -Encoding UTF8 -LiteralPath (Join-Path $logs.FullName "$round-$($build.Name).txt")
            } finally {
                if (!$model.HasExited) { $model.Kill(); $model.WaitForExit() }
                $model.Dispose()
            }
        }
    }
} finally {
    [Console]::OutputEncoding = $encoding
    $env:LOCALAPPDATA = $local
    $env:AUN_BLOOD_DIR = $previous
}
