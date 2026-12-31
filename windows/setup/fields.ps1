<#
.SYNOPSIS
aunを試すための、Windowsのふつうの入力欄を並べた窓を開く。
#>
Add-Type -AssemblyName System.Windows.Forms
[System.Windows.Forms.Application]::EnableVisualStyles()

$form = New-Object System.Windows.Forms.Form -Property @{
    Text = 'aunを試す入力欄'
    Width = 720
    Height = 560
    Font = New-Object System.Drawing.Font 'Yu Gothic UI', 12
}
$fields = [ordered]@{
    '1行' = New-Object System.Windows.Forms.TextBox
    'パスワード' = New-Object System.Windows.Forms.TextBox -Property @{ UseSystemPasswordChar = $true }
    '複数行' = New-Object System.Windows.Forms.TextBox -Property @{ Multiline = $true; AcceptsReturn = $true; Height = 130 }
    'リッチテキスト' = New-Object System.Windows.Forms.RichTextBox -Property @{ Height = 130 }
}
$top = 12
foreach ($name in $fields.Keys) {
    $label = New-Object System.Windows.Forms.Label -Property @{ Text = $name; Left = 12; Top = $top; Width = 130 }
    $field = $fields[$name]
    $field.Left = 150
    $field.Top = $top
    $field.Width = 540
    $form.Controls.AddRange(@($label, $field))
    $top += $field.Height + 16
}
[void]$form.ShowDialog()
