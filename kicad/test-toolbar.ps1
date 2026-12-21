param([switch]$PCB, [switch]$Online, [switch]$Repeated, [switch]$PrepareOnly)
$ErrorActionPreference='Stop'
if ($PCB -and $Repeated) { throw 'Repeated sheets require the schematic editor' }
$d=(New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ("LCSC-M2-"+[guid]::NewGuid().ToString().Substring(0,8)))).FullName
$editor = if ($PCB) { 'pcbnew' } else { 'eeschema' }
$record = if ($PCB) { 'target/tmp/latest-m2-pcb.txt' } else { 'target/tmp/latest-m2.txt' }
if (-not $PrepareOnly) { $d | Set-Content $record }
$launch = [Diagnostics.ProcessStartInfo]::new("F:/KiCad11.0/11.0/bin/$editor.exe")
$launch.UseShellExecute = $false
$launch.EnvironmentVariables['KICAD_CONFIG_HOME']="$d/cfg"
$launch.EnvironmentVariables['KICAD_DOCUMENTS_HOME']="$d/docs"
$launch.EnvironmentVariables['KICAD_CACHE_HOME']="$d/cache"
foreach ($name in 'TMP','TEMP','TMPDIR','LCSC_M2_TEST') { $launch.EnvironmentVariables[$name]=$d }
foreach ($name in 'KICAD_API_SOCKET','KICAD_API_TOKEN') { $launch.EnvironmentVariables.Remove($name) }
$cfg="$d/cfg/11.0"
$plugins="$d/docs/KiCad/11.0/plugins"
New-Item -ItemType Directory $cfg,$plugins,"$d/project" |Out-Null
$src="$env:USERPROFILE/AppData/Roaming/KiCad/11.0"
Copy-Item "$src/*-lib-table" $cfg
$c=Get-Content "$src/kicad_common.json" -Raw -Encoding utf8|ConvertFrom-Json
$c.api.interpreter_path=(Get-Command python.exe).Source
$c.api.enable_server=$true
$c|ConvertTo-Json -Depth 80|Set-Content "$cfg/kicad_common.json" -Encoding utf8
$e=Get-Content "$src/eeschema.json" -Raw -Encoding utf8|ConvertFrom-Json
$e.window.maximized=$false
$e.window.size_x=2180
$e.window.size_y=1060
$e.window.pos_x=70
$e.window.pos_y=50
$e|ConvertTo-Json -Depth 80|Set-Content "$cfg/eeschema.json" -Encoding utf8
Copy-Item target/plugins/com.lcscpicker.schematic-test $plugins -Recurse
Copy-Item examples/KiCad11-placement/PickerTest.kicad_pro "$d/project/M2Cursor.kicad_pro"
$rootSheet = (Get-Content examples/KiCad11-placement/PickerTest.kicad_sch -Raw -Encoding utf8).Replace('PickerTest','M2Cursor')
if ($Repeated) {
    $first = $rootSheet.IndexOf("`t(sheet`n")
    if ($first -lt 0) { $first = $rootSheet.IndexOf("`t(sheet`r`n") }
    $end = $rootSheet.IndexOf("`t(sheet_instances")
    if ($first -lt 0 -or $end -le $first) { throw 'Unexpected schematic template' }
    $second = $rootSheet.Substring($first, $end-$first).Replace('07881b7d-9d31-4cc0-894a-d2dd4612f7d9',[guid]::NewGuid().ToString())
    $second = $second.Replace('"Child"', '"ChildB"').Replace('(page "2")','(page "3")').Replace('(at 30 ', '(at 100 ')
    $rootSheet = $rootSheet.Insert($end, $second)
}
$rootSheet | Set-Content "$d/project/M2Cursor.kicad_sch" -Encoding utf8
Copy-Item target/debug/lcsc-picker-ui.exe "$d/lcsc-picker-ui.exe"
if (Test-Path target/catalog-full-data/picker) {
    Copy-Item target/catalog-full-data/picker "$d/picker" -Recurse -Exclude view-v1.json
}
'(kicad_sch (version 20261130)(generator "eeschema")(uuid "33eed37d-e3c0-4eca-a355-e92a6f8b137b")(paper "A4")(lib_symbols))'|Set-Content "$d/project/Child.kicad_sch" -Encoding utf8
$d
$launch.Arguments = '"' + "$d/project/M2Cursor.kicad_sch" + '"'
if ($PCB) {
    $launch.EnvironmentVariables['LCSC_PCB_ONLINE'] = if ($Online) { '1' } else { '0' }
    '(kicad_pcb (version 20241229) (generator "pcbnew"))' | Set-Content "$d/project/M2Cursor.kicad_pcb" -Encoding utf8
    $launch.Arguments = '"' + "$d/project/M2Cursor.kicad_pcb" + '"'
}
if (-not $PrepareOnly) { [Diagnostics.Process]::Start($launch) | Select-Object Id }
