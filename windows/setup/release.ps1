<#
.SYNOPSIS
今のコミットから両方の版のインストーラーを作り、GitHubにリリースの下書きを置く。公開はしない。

.DESCRIPTION
版の番号は、ルートのCargo.tomlのversion。公開すると、設定の窓を入れた人のPCに新しい版として知らされ、ファイルはもう差し替えられない。
#>
$ErrorActionPreference = 'Stop'

function Invoke-Checked([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Program $Arguments が失敗しました。"
    }
}

Push-Location (Join-Path $PSScriptRoot '..\..')
try {
    if (Invoke-Checked git 'status', '--porcelain') { throw 'コミットしていない変更があります。' }
    Invoke-Checked git 'fetch', '--quiet', 'origin', 'main'
    $commit = Invoke-Checked git 'rev-parse', 'HEAD'
    if ($commit -ne (Invoke-Checked git 'rev-parse', 'origin/main')) { throw 'GitHubのmainと同じコミットで実行してください。' }

    $metadata = Invoke-Checked cargo 'metadata', '--no-deps', '--format-version', '1' | ConvertFrom-Json
    $version = ($metadata.packages | Where-Object name -eq 'aun-windows').version
    $tag = "v$version"
    $releases = Invoke-Checked gh 'release', 'list', '--json', 'tagName' | ConvertFrom-Json
    if ($tag -in $releases.tagName) { throw "$tag はもうあります。下書きなら消し、公開済みならCargo.tomlのversionを上げてください。" }

    & (Join-Path $PSScriptRoot 'installer.ps1') -Both
    $short = Invoke-Checked git 'rev-parse', '--short', 'HEAD'
    # 設定の窓は、この名前で版を見分ける。
    $output = Join-Path $metadata.target_directory 'aun-installer'
    $installers = "aun-$version-$short-setup.exe", "aun-blood-$version-$short-fastload-native-setup.exe" |
        ForEach-Object { Get-Item -LiteralPath (Join-Path $output $_) }

    Invoke-Checked gh (@('release', 'create', $tag) + $installers.FullName +
        '--draft', '--target', $commit, '--title', "aun $version", '--generate-notes')
    $assets = (Invoke-Checked gh 'release', 'view', $tag, '--json', 'assets' | ConvertFrom-Json).assets
    foreach ($installer in $installers) {
        $digest = "sha256:$((Get-FileHash -LiteralPath $installer.FullName).Hash.ToLowerInvariant())"
        if (($assets | Where-Object name -eq $installer.Name).digest -ne $digest) {
            throw "GitHubに置いたファイルの中身が違います: $($installer.Name)"
        }
    }
    "下書きを置きました。内容を確かめてから、次のコマンドで公開します: gh release edit $tag --draft=false"
} finally {
    Pop-Location
}
