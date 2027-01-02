# 64ビットの変換と採点を、32ビット版からも使う。
param([Parameter(Mandatory)][string]$Destination, [switch]$Native, [switch]$Vnni)
$ErrorActionPreference = 'Stop'
$folder = (Resolve-Path -LiteralPath $Destination).Path
$compiler = (Get-Command blood.exe).Source
$distribution = Split-Path (Split-Path $compiler)
# Blood 0.0.30 の Windows 実行ファイルは vcruntime140.dll を動的に読み込む。
# Visual Studio の再配布用 x64 ランタイムを、試用版の中だけに置く。
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
$redist = Get-ChildItem -Path "$vs\VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT\vcruntime140.dll" |
    Sort-Object { $_.VersionInfo.FileVersionRaw } -Descending | Select-Object -First 1
if (-not $redist) { throw 'Visual Studio の x64 再配布用ランタイムがありません。' }
Copy-Item -LiteralPath $redist.FullName -Destination $folder
$licenses = Join-Path $folder 'licenses'
New-Item -ItemType Directory -Force -Path $licenses | Out-Null
foreach ($file in 'LICENSE', 'THIRD-PARTY-NOTICES.md', 'UNICODE-LICENSE.txt') {
    Copy-Item -LiteralPath (Join-Path $distribution $file) -Destination (Join-Path $licenses "blood-$file")
}
function Build-Blood([string]$project, [string]$name, [string[]]$options = @()) {
    Push-Location $project
    try {
        & $compiler test --release
        if ($LASTEXITCODE) { throw "blood test ($project)" }
        & $compiler build --release --opt 3 @options -o (Join-Path $folder $name)
        if ($LASTEXITCODE) { throw "blood build ($project)" }
    } finally {
        Pop-Location
    }
}

Build-Blood (Join-Path $PSScriptRoot 'core') 'aun_core.exe'
if ($Native) {
    $model = Join-Path $PSScriptRoot 'model'
    if ($Vnni) {
        $cpu = $env:BLOOD_CPU
        $variant = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
        New-Item -ItemType Directory -Path $variant | Out-Null
        try {
            Copy-Item "$model\*.blood" -Destination $variant
            Copy-Item "$PSScriptRoot\vnni\band.blood" -Destination $variant -Force
            $env:BLOOD_CPU = 'native'
            Build-Blood $variant 'aun_model.exe'
        } finally {
            $env:BLOOD_CPU = $cpu
            Get-ChildItem -LiteralPath $variant -File -Filter '*.blood' | Remove-Item
            Remove-Item -LiteralPath $variant
        }
    } else {
        Build-Blood $model 'aun_model.exe'
    }
    # 同じ変換コアを32ビット側のワーカーと64ビット側のDLLに組み込む。
    $source = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
    New-Item -ItemType Directory -Path $source | Out-Null
    try {
        Get-ChildItem "$PSScriptRoot\core\*.blood" -Exclude main.blood,package.blood | Copy-Item -Destination $source
        Copy-Item "$PSScriptRoot\windows\*.blood" -Destination $source
        # Bloodのリンク指定は.libを探す。LLVMとMSVCは拡張子にかかわらずリソースを識別する。
        Push-Location "$PSScriptRoot\..\windows\src\icons"
        try {
            & llvm-rc /fo "$source\aunicons.lib" icons.rc
            if ($LASTEXITCODE) { throw '言語バーのアイコンをコンパイルできません。' }
        } finally {
            Pop-Location
        }
        Build-Blood $source 'aun_windows.dll' '--emit', 'cdylib'
        $imports = & llvm-readobj --coff-imports (Join-Path $folder 'aun_windows.dll')
        if ($LASTEXITCODE -or -not ($imports -match 'Name: kernel32\.dll') -or ($imports -match 'Name: (bcrypt|vcruntime140)\.dll')) {
            throw '64ビット入力DLLの依存関係を確認できません。'
        }
        # リンク用の .lib は実行時に使わない。
        $lib = Join-Path $folder 'aun_windows.lib'
        if (Test-Path -LiteralPath $lib) { Remove-Item -LiteralPath $lib }
    } finally {
        $icons = Join-Path $source 'aunicons.lib'
        if (Test-Path -LiteralPath $icons) { Remove-Item -LiteralPath $icons }
        Get-ChildItem -LiteralPath $source -File -Filter '*.blood' | Remove-Item
        Remove-Item -LiteralPath $source
    }
} else {
    Build-Blood (Join-Path $PSScriptRoot 'model') 'aun_score.exe'
}
