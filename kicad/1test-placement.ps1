param(
    [string]$Cli = 'F:\KiCad11.0\11.0\bin\kicad-cli.exe',
    [switch]$Picker,
    [switch]$Child,
    [string]$PickerTest
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$old = @{}
foreach ($key in 'PYTHONPATH','PYTHONUTF8','TEMP','TMP') {
    $old[$key] = [Environment]::GetEnvironmentVariable($key)
}
try {
    $env:PYTHONPATH = "$root\target\tmp\kicad-python-src;$root\target\kicad-deps"
    $env:PYTHONUTF8 = '1'
    $env:TEMP = $env:TMP = "$root\target\tmp"
    $options = @('--cli', $Cli, '--data-dir', "$root\target\catalog-full-data")
    if ($Child) { $options += '--child' }
    if ($Picker) { $options += @('--picker', "$root\target\debug\lcsc-picker-ui.exe") }
    if ($PickerTest) { $options += @('--picker-test', $PickerTest) }
    python "$PSScriptRoot\smoke.py" @options
    if ($LASTEXITCODE -ne 0) { throw 'KiCad placement test failed.' }
} finally {
    foreach ($key in $old.Keys) { [Environment]::SetEnvironmentVariable($key, $old[$key]) }
}

