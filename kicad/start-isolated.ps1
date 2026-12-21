param(
    [Parameter(Mandatory=$true)][string]$File,
    [string]$Bin = 'F:\KiCad11.0\11.0\bin',
    [switch]$DryRun
)
$ErrorActionPreference = 'Stop'
$source = Get-Item -LiteralPath $File
$editor = switch ($source.Extension.ToLowerInvariant()) {
    '.kicad_pro' { 'kicad.exe' }
    '.kicad_sch' { 'eeschema.exe' }
    '.kicad_pcb' { 'pcbnew.exe' }
    default { throw 'Expected .kicad_pro, .kicad_sch or .kicad_pcb' }
}
if ($source.PSIsContainer) { throw 'Expected a project or document file' }
$exe = Get-Item -LiteralPath (Join-Path $Bin $editor)
$privateTemp = Join-Path ([IO.Path]::GetTempPath()) ('LCSC11-' + [guid]::NewGuid().ToString('N'))
$start = [Diagnostics.ProcessStartInfo]::new($exe.FullName)
$start.UseShellExecute = $false
$start.Arguments = '"' + $source.FullName + '"'
$start.WorkingDirectory = $source.DirectoryName
foreach ($key in 'TEMP','TMP','TMPDIR') { $start.EnvironmentVariables[$key] = $privateTemp }
foreach ($key in 'KICAD_API_SOCKET','KICAD_API_TOKEN','LCSC_LAUNCH_WINDOW','LCSC_LAUNCH_NS','LCSC_M2_TEST') {
    $start.EnvironmentVariables.Remove($key)
}
$result = [ordered]@{ Editor=$editor; File=$source.FullName; Temp=$privateTemp }
if (-not $DryRun) {
    [void](New-Item -ItemType Directory -Path $privateTemp)
    $result.ProcessId = [Diagnostics.Process]::Start($start).Id
}
[pscustomobject]$result
