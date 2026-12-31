<#
.SYNOPSIS
aunに入れるデータと部品の、ライセンスの全文を1つのフォルダーに集める。
#>
param([Parameter(Mandatory)][string]$Destination)

$ErrorActionPreference = 'Stop'

$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$texts = @{
    'README.txt' = Join-Path $PSScriptRoot 'licenses.txt'
    'mozc.txt' = Join-Path $root 'data\mozc\LICENSE'
    'mozc-dictionary.txt' = Join-Path $root 'data\mozc\README.txt'
    'sudachidict.txt' = Join-Path $root 'data\names\SUDACHI-LEGAL'
    'apache-2.0.txt' = Join-Path $root 'data\names\LICENSE-2.0.txt'
    'scowl.txt' = Join-Path $root 'data\scowl\Copyright'
    'chive.txt' = Join-Path $root 'data\chive\LICENSE'
    'usage-dictionary.txt' = Join-Path $root 'data\usage\LICENSE'
    'rust-standard-library.html' = Join-Path (& rustc --print sysroot) 'share\doc\rust\COPYRIGHT-library.html'
}
New-Item -ItemType Directory -Force -Path $Destination | Out-Null
foreach ($name in $texts.Keys) {
    Copy-Item -LiteralPath $texts[$name] -Destination (Join-Path $Destination $name)
}

$shipped = foreach ($target in 'x86_64-pc-windows-msvc', 'i686-pc-windows-msvc') {
    & cargo tree --manifest-path (Join-Path $root 'Cargo.toml') -p aun-windows -p aun-entry --target $target `
        -e 'normal,no-proc-macro' --prefix none -f '{p}'
    if ($LASTEXITCODE -ne 0) {
        throw 'cargo treeが失敗しました。'
    }
}
$metadata = & cargo metadata --manifest-path (Join-Path $root 'Cargo.toml') --format-version 1 | ConvertFrom-Json
$crates = $metadata.packages | Where-Object { $_.source -and $shipped -match "^$([regex]::Escape("$($_.name) v$($_.version)"))( |$)" }
$notices = foreach ($crate in $crates | Sort-Object name) {
    if ($crate.license -notmatch '\bMIT\b') {
        throw "$($crate.name)は、MITライセンスでは使えません（$($crate.license)）。licenses.ps1を直してください。"
    }
    [pscustomobject]@{
        Title = "$($crate.name) $($crate.version)  $($crate.repository)"
        Text = [IO.File]::ReadAllText((Join-Path (Split-Path $crate.manifest_path) 'LICENSE-MIT')).Replace("`r`n", "`n").Trim()
    }
}
$sections = foreach ($group in $notices | Group-Object Text) {
    ($group.Group.Title -join "`n") + "`n`n" + $group.Name + "`n"
}
$line = "`n" + '-' * 72 + "`n`n"
[IO.File]::WriteAllText((Join-Path $Destination 'rust-crates.txt'), "どれも、MITライセンスで使っています。`n$line" + ($sections -join $line))
