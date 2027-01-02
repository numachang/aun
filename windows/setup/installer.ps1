<#
.SYNOPSIS
aunのインストーラーを作る。指定なしでRust版、-NativeでBlood版、-Bothで両方を作る。PCの設定は変えない。
#>
param([switch]$Native, [switch]$Both)
$ErrorActionPreference = 'Stop'

if ($Both) {
    if ($Native) { throw '-Native と -Both は併用できません。' }
    & $PSCommandPath
    & $PSCommandPath -Native
    return
}

$innoVersion = '7.1.1'
$innoHash = '116cc1548c861f2f9bb9aef9b3017ed834e49804b6435853a8b6ba2e8f76ba67'

& (Join-Path $PSScriptRoot 'package.ps1') -Native:$Native

$metadata = & cargo metadata --manifest-path (Join-Path $PSScriptRoot '..\..\Cargo.toml') --no-deps --format-version 1 | ConvertFrom-Json
$target = $metadata.target_directory
$trial = if ($Native) { 'aun-native-trial' } else { 'aun-trial' }
$package = Join-Path $target "$trial\package"
$edition = Import-PowerShellDataFile -LiteralPath (Join-Path $package 'edition.psd1')
$version = (Get-ChildItem -LiteralPath (Join-Path $package 'aun') -Directory | Where-Object Name -notlike 'entry-*').Name

$inno = Join-Path $target "inno-$innoVersion"
$compiler = Join-Path $inno 'tools\ISCC.exe'
if (-not (Test-Path -LiteralPath $compiler)) {
    $archive = "$inno.zip"
    # 進み具合を表示すると、ダウンロードがとても遅くなる。
    $ProgressPreference = 'SilentlyContinue'
    Invoke-WebRequest -UseBasicParsing "https://www.nuget.org/api/v2/package/Tools.InnoSetup/$innoVersion" -OutFile $archive
    if ((Get-FileHash -LiteralPath $archive).Hash -ne $innoHash) {
        throw "Inno Setupの中身が、決めたものと違います: $archive"
    }
    Expand-Archive -LiteralPath $archive -DestinationPath $inno
}

$output = Join-Path $target 'aun-installer'
# Inno Setupでは、AppIdの先頭の { を重ねて書く。
& $compiler /Qp "/DPackage=$package" "/DVersion=$version" "/DOutput=$output" `
    "/DProduct=$($edition.Product)" "/DProductName=$($edition.Name)" "/DProductId={$($edition.AppId)" `
    (Join-Path $PSScriptRoot 'aun.iss')
if ($LASTEXITCODE -ne 0) {
    throw 'インストーラーを作れませんでした。'
}
"できました: $(Join-Path $output "$($edition.Product)-$version-setup.exe")"
