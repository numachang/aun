<#
.SYNOPSIS
aunがキーを素通しにした理由を表示する。Ctrl＋Cで終わる。何も保存しない。

.DESCRIPTION
package.ps1 -Traceで作った版を登録しているときだけ、表示が出る。
#>
param([int]$Seconds = [int]::MaxValue)

$ErrorActionPreference = 'Stop'

# デバッグ出力の決まり: 4096バイトの共有メモリの先頭にプロセスの番号、続けて文字列が入る。
$ready = New-Object Threading.EventWaitHandle $false, 'AutoReset', 'DBWIN_BUFFER_READY'
$written = New-Object Threading.EventWaitHandle $false, 'AutoReset', 'DBWIN_DATA_READY'
$map = [IO.MemoryMappedFiles.MemoryMappedFile]::CreateOrOpen('DBWIN_BUFFER', 4096)
$view = $map.CreateViewAccessor()
$bytes = New-Object byte[] 4092
$watch = [Diagnostics.Stopwatch]::StartNew()
try {
    while ($watch.Elapsed.TotalSeconds -lt $Seconds) {
        [void]$ready.Set()
        if (-not $written.WaitOne(500)) { continue }
        $id = $view.ReadInt32(0)
        [void]$view.ReadArray(4, $bytes, 0, $bytes.Length)
        $length = [Array]::IndexOf($bytes, [byte]0)
        $message = [Text.Encoding]::ASCII.GetString($bytes, 0, $length)
        if ($message.StartsWith('aun: ')) {
            $name = (Get-Process -Id $id -ErrorAction SilentlyContinue).ProcessName
            "$(Get-Date -Format HH:mm:ss.fff) $name $($message.Substring(5))"
        }
    }
} finally {
    $view.Dispose()
    $map.Dispose()
}
