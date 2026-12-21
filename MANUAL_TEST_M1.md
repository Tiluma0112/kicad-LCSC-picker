# M1 当前进度人工测试指南

适用于 2026-12-19 的开发 CLI、核心库和独立 egui 选择器。

> 图形选择器从本地单独运行，启动方式见第 10 节。本轮没有安装 Python/wx 宿主或 KiCad 插件。

## 0. 测试前准备

所有破坏性操作只放在 `target\` 下的测试目录，不改 KiCad 安装目录、不跑全局库表修改。

```powershell
$root = 'F:\Desktop\JLC-API'
Set-Location $root
$bin = "$root\target\debug\lcsc-picker.exe"
$env:PATH = "F:\mingw64\bin;$env:PATH"

# 基线：应显示 lcsc-picker 0.1.0
& $bin --version
```

创建一份独立人工测试数据，复用本轮已准备的详情缓存和 KiCad 索引，避免污染其他测试数据：

```powershell
$data = "$root\target\manual-m1"
if (Test-Path -LiteralPath $data) { Remove-Item -LiteralPath $data -Recurse -Force }
Copy-Item -LiteralPath "$root\target\e2e-data" -Destination $data -Recurse
Remove-Item -LiteralPath "$data\resolutions" -Recurse -Force -ErrorAction SilentlyContinue

# 清掉复制来的旧绑定
& $bin --data-dir $data --offline unbind C25804 --kind footprint
& $bin --data-dir $data --offline unbind C25804 --kind symbol
```

如果 `target\e2e-data` 已清理，使用下面的联网方案创建等价数据：

```powershell
& $bin --data-dir $data init --empty --force
& $bin --data-dir $data detail C25804
& $bin --data-dir $data index-kicad 'F:\KiCad11.0\11.0' `
  --symbol-libs Device --footprint-libs Resistor_SMD,Package_TO_SOT_SMD
```

读取含中文的 JSON 时，Windows PowerShell 5 要加 `-Encoding UTF8`，否则中文会乱码并可能让 `ConvertFrom-Json` 报错；这不是 CLI 数据损坏。

## 1. 帮助、空目录与基线

### T01 CLI 帮助

```powershell
& $bin --help
```

预期：列出 `init / catalog-update / search / detail / index-kicad / match / manual-search / bind / unbind / fallback / mappings`。

### T02 空目录搜索

```powershell
& $bin --data-dir $data search C25804
& $bin --data-dir $data search '0603 10k' --limit 5
```

预期：正常输出“命中 0 条”，不是崩溃或堆栈。`$data` 的目录是空库，离线匹配可继续使用，只是不能搜到真实料号。

## 2. 真实 840,505 行目录与详情缓存

如果保留了本轮下载的真实目录：

```powershell
$full = "$root\target\catalog-full-data"
& $bin --data-dir $full search C25804 --limit 3
& $bin --data-dir $full search '0603 10k' --limit 5
& $bin --data-dir $full search '0603' --package 0603 --in-stock `
  --min-price 0.0015 --max-price 0.003 --sort price-asc --limit 5
```

预期（针对本轮下载的快照；更新线上库后计数可变化）：

- `C25804` 精确命中 1 条，型号 `0603WAF1002T5E`，封装 `0603`，库类型 `Basic`，最低价约 `¥0.0020`。
- `0603 10k` 命中约 788 条，`backend=sqlite-fts5-trigram`。
- 价格筛选每条均满足库存 > 0、封装 0603、最低价在区间内、按价格升序；`backend` 带 `+rust-filter`。
- 可加 `--json` 检查返回结构含 `total/offset/limit/rows/backend`。
- 若结果计数与文档不同，先确认是否重新执行过 `catalog-update`；不要直接判失败，应记录快照 `meta`。

### T04 在线、缓存与离线详情

```powershell
& $bin --data-dir $data detail C25804 --refresh
& $bin --data-dir $data detail C25804
& $bin --data-dir $data --offline detail C25804
```

预期：

- 第一条来源 `[在线]`，第二条 `[缓存]`，第三条 `[离线缓存]`，后两条抓取时间等于前一条。
- 字段包括 `0603WAF1002T5E`、`UNI-ROYAL(Uniroyal Elec)`、`0603`、`Basic`、库存、6 档价格、Resistance=`10kΩ`、Tolerance=`±1%`、SMT、产品类型 0。
- 如断网，`--offline` 仍成功；不带 `--offline` 且没有缓存时应看到明确的网络错误，不应 panic。

### T05 无效料号

```powershell
& $bin --data-dir $data detail NOT_A_CODE
& $bin --data-dir $data detail C9999999
```

预期：第一条本地参数校验失败；第二条收到接口业务错误/无效编号提示。均非零退出且没有崩溃堆栈。

## 3. 原生 KiCad 索引与手动搜索

### T06 读取真实官方库并验证增量复用

```powershell
& $bin --data-dir $data index-kicad 'F:\KiCad11.0\11.0' `
  --symbol-libs Device --footprint-libs Resistor_SMD,Package_TO_SOT_SMD
```

本轮本机预期：`symbol=532 footprint=204 parsed_files=0 reused_files=205`（因为种子索引已存在）。在全新目录第一次构建应为 `parsed_files=205 reused_files=0`；第二次再运行应全部复用。不同 KiCad 版本/库数量的数字可以不同，但 `skipped` 不应异常升高，且 `target\manual-m1\kicad-index.json` 应存在。

### T07 手动搜索原生资产

```powershell
& $bin --data-dir $data --offline manual-search --kind footprint '0603' --limit 8
& $bin --data-dir $data --offline manual-search --kind symbol 'R' --limit 10
```

预期：搜索封装出现 `Resistor_SMD:R_0603_1608Metric` 等原生条目；搜索符号出现 `Device:R`。输出仅列候选，不写入项目库、不下载 LCEDA。

## 4. 核心：原生优先与人工确认

先定义夹具路径：

```powershell
$fx = "$root\tests\fixtures\easyeda"
```

### T08 正常高置信度原生匹配

```powershell
& $bin --data-dir $data --offline match C25804 `
  --symbol-doc "$fx\sym-R0603.json" --footprint-doc "$fx\fp-R0603.json" --limit 6
```

同时核对保存的状态：

```powershell
$state = Get-Content -Raw -Encoding UTF8 -LiteralPath "$data\resolutions\C25804.json" | ConvertFrom-Json
$state.symbol.status
$state.symbol.selected.library + ':' + $state.symbol.selected.asset_name
$state.footprint.status
$state.footprint.selected.library + ':' + $state.footprint.selected.asset_name
```

预期：

- symbol：`kicad_matched`，`Device:R`，score `1.000`，High；后面的 `Device:Heater / R_Variable / R_Photo` 等应标 `[review]`，不得被选为自动结果。
- footprint：`kicad_matched`，`Resistor_SMD:R_0603_1608Metric`，score `0.973`，High，几何残差 `0.0716 mm`，无硬冲突；候选标记应为 `[auto:fast]`，状态 JSON 的 `footprint.selected.fast_path=true`，symbol 的 `fast_path=false`。

可选 SOP-8 快速通道观察（使用真实公开 C7426 焊盘派生的夹具，细节见 `tests/fixtures/README.md`）：

```powershell
$sop = "$root\target\sop8-test-data"
# 如果不存在，从 $data 复制并追加索引 Package_SO，然后在线 detail C7426
if (-not (Test-Path $sop)) {
  Copy-Item -LiteralPath $data -Destination $sop -Recurse
  & $bin --data-dir $sop index-kicad 'F:\KiCad11.0\11.0' `
    --symbol-libs Device --footprint-libs Resistor_SMD,Package_TO_SOT_SMD,Package_SO
  & $bin --data-dir $sop detail C7426
}
& $bin --data-dir $sop --offline match C7426 `
  --footprint-doc "$root\tests\fixtures\easyeda\fp-SOP8-C7426-derived.json" `
  --package-hint 'SOP-8' --limit 6
```

预期：封装 `kicad_matched`，自动选中 `Package_SO:SOIC-8_3.9x4.9mm_P1.27mm`（约 0.954，`[auto:fast]`）；SO-8/SOP-8 近似字号、TSSOP-8、宽体和 EP 候选均为 review 或冲突，不会自动替代。符号部分因未提供目标符号文档仍为 Missing，不影响封装单项判断。
- 备注“KiCad 原生符号/封装候选”。

### T09 原生已命中时禁止直接回滚

```powershell
$project = "$root\target\manual-m1-project"
if (Test-Path -LiteralPath $project) { Remove-Item -LiteralPath $project -Recurse -Force }

& $bin --data-dir $data --offline fallback C25804 --kind footprint `
  --doc-file "$fx\fp-R0603.json" --project-dir $project
"exit=$LASTEXITCODE"
Test-Path -LiteralPath "$project\lcsc-picker"
```

预期：退出码 1；错误为“已有 KiCad 原生绑定。若坚持回滚，请显式添加 --decline-native”；`Test-Path` 为 `False`，即没有半成品目录或资产生成。

### T10 中/弱匹配进入 PendingUser，允许手动搜索/绑定

不改夹具原文件，只在测试数据中生成一份焊盘间距被拉大的副本：

```powershell
$j = Get-Content -Raw -Encoding UTF8 -LiteralPath "$fx\fp-R0603.json" | ConvertFrom-Json
$j.result.dataStr = $j.result.dataStr.
  Replace('"PAD","e7",0,"",1,"2",29.66,0', '"PAD","e7",0,"",1,"2",70,0').
  Replace('"PAD","e8",0,"",1,"1",-29.66,0', '"PAD","e8",0,"",1,"1",-70,0')
$mutated = "$data\fp-R0603-mutated.json"
[IO.File]::WriteAllText($mutated, ($j | ConvertTo-Json -Depth 100 -Compress), [Text.UTF8Encoding]::new($false))

& $bin --data-dir $data --offline match C25804 `
  --symbol-doc "$fx\sym-R0603.json" --footprint-doc $mutated --limit 6
```

预期：

- symbol 仍 `KiCadMatched / Device:R`。
- footprint 变 `PendingUser（需人工确认/手动搜索）`，无 selected；第一候选 `R_0603_1608Metric` 约 `0.727`，Medium，硬冲突“几何残差过大：0.953 mm（容差 0.350 mm）”。
- 输出“注意：存在中/弱匹配或硬约束冲突……不会自动回滚 LCEDA”。

继续验证该状态下仍不能自动回滚：

```powershell
& $bin --data-dir $data --offline fallback C25804 --kind footprint `
  --doc-file $mutated --project-dir $project
"exit=$LASTEXITCODE"
Test-Path -LiteralPath "$project\lcsc-picker"
```

预期：退出码 1；错误“存在中/弱匹配或冲突候选，请先 manual-search/bind 或确认后显式添加 --decline-native”；项目仍未创建。

再验证人工搜索、绑定与解绑：

```powershell
& $bin --data-dir $data --offline manual-search --kind footprint '0603' --limit 6
& $bin --data-dir $data --offline bind C25804 --kind footprint 'Resistor_SMD:R_0603_1608Metric'
$s = Get-Content -Raw -Encoding UTF8 -LiteralPath "$data\resolutions\C25804.json" | ConvertFrom-Json
"bound=$($s.footprint.status) selected=$($s.footprint.selected.library):$($s.footprint.selected.asset_name)"
& $bin --data-dir $data --offline unbind C25804 --kind footprint
$s = Get-Content -Raw -Encoding UTF8 -LiteralPath "$data\resolutions\C25804.json" | ConvertFrom-Json
"afterUnbind=$($s.footprint.status) selectedIsNull=$($null -eq $s.footprint.selected)"
```

预期：绑定后 `user_bound`，已选 `Resistor_SMD:R_0603_1608Metric`；解绑后回到 `pending_user`，`selected` 为 null。`mappings` 命令应列出/不列出对应绑定。

## 5. 用户显式拒绝后的 LCEDA 回滚与入库

先恢复原始夹具的原生匹配状态（覆盖 T10 的变异状态）：

```powershell
& $bin --data-dir $data --offline match C25804 `
  --symbol-doc "$fx\sym-R0603.json" --footprint-doc "$fx\fp-R0603.json" --limit 6
```

### T11 显式拒绝并生成项目资产

按“先符号、后封装”顺序执行，便于观察符号是否引用已确认的原生封装：

```powershell
& $bin --data-dir $data --offline fallback C25804 --kind symbol `
  --doc-file "$fx\sym-R0603.json" --project-dir $project --decline-native
"symbolExit=$LASTEXITCODE"
& $bin --data-dir $data --offline fallback C25804 --kind footprint `
  --doc-file "$fx\fp-R0603.json" --project-dir $project --decline-native
"footprintExit=$LASTEXITCODE"
```

预期：两次退出码 0，输出 `Created`，分别生成：

```text
<project>\lcsc-picker\symbols\lcsc-picker.kicad_sym
<project>\lcsc-picker\footprints\lcsc-picker.pretty\LCSC_C25804.kicad_mod
<project>\lcsc-picker\metadata\C25804.symbol.json
<project>\lcsc-picker\metadata\C25804.footprint.json
```

人工检查要点：

- 符号应为 `(symbol "LCSC_C25804"...)`，有 2 个 pin（编号/名 `1`、`2`），属性含 `LCSC=C25804`、`MPN=0603WAF1002T5E`、`Manufacturer=UNI-ROYAL(Uniroyal Elec)`、`Datasheet`、`Description`、`Value=10kΩ ±1%`。
- 因为回滚符号时 footprint 仍是原生选中，符号的 `Footprint` 应为 `Resistor_SMD:R_0603_1608Metric`，不应擅自改成 LCEDA 封装。
- 封装应有两个 SMD rect pad：`pad "1"` 中心约 `(-0.753364, 0)`，`pad "2"` 中心约 `(0.753364, 0)`，尺寸约 `0.806475 × 0.864006 mm`；层为 `F.Cu/F.Paste/F.Mask`，另有 F.SilkS/F.Fab/F.CrtYd 图元。
- 两个 metadata JSON 的 `source.source` 为 `EasyEDA Pro`，包含源 UUID：符号 `1eab50de005c4ea7b3f97449e24958e7`、封装 `b44c1b381d26462586b8a8d9fac22ec8`；含 `fetched_at`、`generator_version` 和 EasyEDA 署名。

### T12 重复安装应幂等

```powershell
& $bin --data-dir $data --offline fallback C25804 --kind symbol `
  --doc-file "$fx\sym-R0603.json" --project-dir $project
```

预期：退出码 0，输出 `符号 LCSC_C25804（Unchanged）`。检查 `backups` 不应新增备份，符号库中 `LCSC_C25804` 只出现一次，没有重复库条目。

## 6. 用真实 KiCad 10/11 验证生成文件

### T13 CLI 解析与升级

```powershell
$k10 = 'F:\KiCad\bin\kicad-cli.exe'
$k11 = 'F:\KiCad11.0\11.0\bin\kicad-cli.exe'
$rt = "$project\roundtrip"
New-Item -ItemType Directory -Path "$rt\k10","$rt\k11","$rt\svg10","$rt\svg11" -Force | Out-Null

& $k10 sym upgrade --force -o "$rt\k10\sym.kicad_sym" "$project\lcsc-picker\symbols\lcsc-picker.kicad_sym"
& $k11 sym upgrade --force -o "$rt\k11\sym.kicad_sym" "$project\lcsc-picker\symbols\lcsc-picker.kicad_sym"
& $k10 fp export svg -o "$rt\svg10" "$project\lcsc-picker\footprints\lcsc-picker.pretty"
& $k11 fp export svg -o "$rt\svg11" "$project\lcsc-picker\footprints\lcsc-picker.pretty"

Select-String -LiteralPath "$rt\k10\sym.kicad_sym" -Pattern '"LCSC" "C25804"','"MPN" "0603WAF1002T5E"','"Manufacturer"','\(number "1"','\(number "2"'
Get-ChildItem -LiteralPath "$rt\svg10","$rt\svg11" -Filter '*.svg'
```

预期：四个命令退出码均 0；两份升级后的符号库存在；英文/中文混合字段仍匹配；两个 SVG 目录均存在 `LCSC_C25804.svg`。可以用浏览器打开 SVG 目测两个焊盘和丝印/装配轮廓。CLI 如出现注册表警告但退出码 0，先记录警告，不要误判为生成文件不可读；本轮本机实测无此警告、两个版本均成功。

### T14（可选 GUI）在 KiCad 中打开生成资产

只为人工目测，所有操作在临时工程副本进行，不改 KiCad 安装目录或全局库表：

- 用 KiCad 10 或 11 的 Footprint Editor 打开 `LCSC_C25804.kicad_mod`（或把测试副本 `.pretty` 加入临时工程库），目测焊盘/外形。
- 用 Symbol Editor 打开测试副本 `lcsc-picker.kicad_sym`，确认能看到两引脚电阻、位号 R、Value 与料号属性。
- KiCad 9 目前未安装验证，不计入本轮必过项。

## 7. 离线、异常与恢复

### T15 离线模式

断开网络（或禁用网卡）后执行：

```powershell
& $bin --data-dir $data --offline detail C25804
& $bin --data-dir $data --offline match C25804 `
  --symbol-doc "$fx\sym-R0603.json" --footprint-doc "$fx\fp-R0603.json"
& $bin --data-dir $data --offline search C25804
```

预期：详情明确标注“离线缓存”，match 仍输出原生候选，search 用本地库（本测试目录为空库所以 0 条），不应出现网络请求超时等待或崩溃。

### T16 损坏目录与原子恢复

```powershell
$recover = "$root\target\manual-m1-recovery"
if (Test-Path -LiteralPath $recover) { Remove-Item -LiteralPath $recover -Recurse -Force }
& $bin --data-dir $recover init --empty
[IO.File]::WriteAllText("$recover\catalog.db", 'not a sqlite database', [Text.UTF8Encoding]::new($false))
& $bin --data-dir $recover search C25804
"corruptExit=$LASTEXITCODE"
& $bin --data-dir $recover catalog-update --library empty
"updateExit=$LASTEXITCODE"
& $bin --data-dir $recover search C25804
"recoveredExit=$LASTEXITCODE"
```

预期：损坏后搜索退出码非 0，给“无法打开本地目录库/数据库错误”等可读提示，无 panic；`catalog-update --library empty` 完整下载、校验、启用成功（1 个分块、0 行）；恢复后搜索成功退出码 0。可检查 `backups` 中保留损坏前的旧文件副本。

### T17 更新源失败不破坏现有库（联网）

```powershell
& $bin --data-dir $full catalog-update --library empty --base-url 'http://127.0.0.1:9'
"badUpdateExit=$LASTEXITCODE"
& $bin --data-dir $full search C25804 --limit 1
```

预期：第一条连接失败并清晰报错；第二条仍能找到 `C25804`，证明失败更新未损坏/替换现有目录。

### T18 错误文档不覆盖已生成资产

状态已经是 `JlcFallback` 时，再回滚一个 JSON 内容错误的文档：

```powershell
$asset = "$project\lcsc-picker\footprints\lcsc-picker.pretty\LCSC_C25804.kicad_mod"
$before = (Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash
& $bin --data-dir $data --offline fallback C25804 --kind footprint `
  --doc-file "$root\tests\fixtures\catalog\detail-C25804.json" --project-dir $project
"badDocExit=$LASTEXITCODE"
$after = (Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash
"unchanged=$($before -eq $after)"
```

预期：退出码 1，提示 EasyEDA 文档响应格式问题（不是详情 JSON）；`unchanged=True`，现有有效资产未被半成品覆盖。

### T19 预热搜索耗时（可选）

```powershell
$times = 1..10 | ForEach-Object {
  (Measure-Command { & $bin --data-dir $full search '0603 10k' --limit 20 > $null }).TotalMilliseconds
}
$times | ForEach-Object { [math]::Round($_, 1) }
```

预期：机械盘/首次冷文件缓存下第一条可能超过 2 s；本轮后续独立进程实测 62.1–98.5 ms。除首条外 P95 目标 ≤ 200 ms。不要只测一次冷启动就判定核心查询性能。

## 8. 本轮明确不在人工测试通过标准内

- 真实 KiCad 资产确认、跨主题和多语言切换。独立选择器、排序和虚拟滚动见第 10 节。
- 从 KiCad 9/10/11 PCB 或原理图工具栏启动插件、wx 宿主、生命周期与焦点回收（尚未实现本轮 CLI 之外的宿主）。
- 3D 模型下载/转换/预览（未实现，按缺失降级）。
- 除 R0603/电阻基础符号外的复杂 EasyEDA 图元、异形焊盘、多单元符号、通孔封装的完整转换覆盖。
- 8 类器件完整基准集、KiCad 9 实机、跨平台回归、正式安装包。

如果这些项未测到，不应把当前 M1 核心测试写成“M1 全部通过”。

## 9. 记录模板

| 编号 | 场景 | 预期摘要 | 实际结果 | 通过/失败 | 证据（命令输出/截图/文件） |
|---|---|---|---|---|---|
| T01 | CLI 帮助 | 命令齐全 |  |  |  |
| T02 | 空库搜索 | 0 条不崩溃 |  |  |  |
| T03 | 真实目录搜索 | 精确/关键词/价格正确 |  |  |  |
| T04 | 详情与缓存 | 在线/缓存/离线标注正确 |  |  |  |
| T05 | 无效编号 | 可读错误 |  |  |  |
| T06 | KiCad 索引 | 解析成功、二次复用 |  |  |  |
| T07 | 手动搜索 | 列出原生候选 |  |  |  |
| T08 | 原生高置信度匹配 | Device:R + R_0603 |  |  |  |
| T09 | 原生命中禁止回滚 | 退出 1 且不写项目 |  |  |  |
| T10 | 中弱匹配与绑定 | PendingUser→UserBound→PendingUser |  |  |  |
| T11 | 显式拒绝后回滚 | 生成符号/封装/元数据 |  |  |  |
| T12 | 重复回滚 | Unchanged、无重复 |  |  |  |
| T13 | KiCad 10/11 解析 | 升级成功并输出 SVG |  |  |  |
| T14 | 可选 GUI 目测 | 图形与字段正确 |  |  |  |
| T15 | 离线 | 缓存可用、无网络等待 |  |  |  |
| T16 | 损坏目录恢复 | 先报错，后更新恢复 |  |  |  |
| T17 | 坏更新源 | 失败且旧库仍可用 |  |  |  |
| T18 | 错误文档 | 不覆盖已有有效资产 |  |  |  |
| T19 | 预热性能 | 后续搜索 P95≤200ms |  |  |  |

## 10. egui 界面与分类性能复核

在项目根目录执行以下命令启动选择器。

```powershell
$env:PATH = 'F:\mingw64\bin;' + $env:PATH
$ui = 'F:\Desktop\JLC-API\target\debug\lcsc-picker-ui.exe'
& $ui --data-dir 'F:\Desktop\JLC-API\target\catalog-full-data' --offline
```

以下全量计时测试需要已有的本地数据库，单独运行。它通过实际后台线程依次打开目录、切换分类和翻页，校验行数、分类、回访结果和筛选品牌一致性。

```powershell
$env:LCSC_BENCH_CATALOG = (Resolve-Path '.\target\catalog-full-data\catalog.db').Path
cargo test -p lcsc-picker-ui --offline full_catalog_worker_timings -- --ignored --nocapture
```

本机 GNU 调试构建，840,505 行，按库存降序，每页 10 行，筛选采样上限 500 行。下表为单次实测，未清空系统文件缓存。优化前分开计时读取 10 行和 500 行，优化后计时从发送请求至收到结果，包含筛选选项计算。两组都不含绘制耗时。

| 操作 | 原版读取 | 新版后台 | 结果核对 |
| --- | ---: | ---: | --- |
| 分类汇总 | 3.84 s | 2.56 s | 675 组一、二级分类组合，新版包含开库和索引 |
| 电容首页 | 2.65 s | 65 ms | 74,847 条，首条 C14663 |
| 电阻首页 | 2.67 s | 67 ms | 132,209 条，首条 C25804 |
| 返回电容 | 2.64 s | 1.77 ms | 结果与首次相同 |
| 电容第二页 | 未测 | 1.89 ms | 首条 C19702 |

该结果适用于默认分类浏览。价格排序、全文搜索、复合筛选和从点击到屏幕更新的 P95 需要单独测量。

### 界面回归

- 对照 [1280×780](docs/ui-compact.png) 和 [1024×720](docs/ui-compact-small.png) 的实窗截图。检查长型号和品牌的省略与悬停全文、价格和库存的右对齐、手册链接及选用按钮可达性。
- 拖动左侧分类栏和四列筛选分隔线，双击分隔线恢复比例。收起和展开筛选，核对结果与分页。切换到每页 100 行后滚动至末尾，检查选用的编号是否与所在行一致。
- 依次测试分类中文过滤、全局搜索、勾选品牌和封装、价格上下限、仅有货、库类型及清除。悬停最低价查看阶梯价，点击编号验证复制。确认选择仅记录本次选择。
- 连续切换电容、电阻、二级分类和页码，再从较慢的价格排序切回库存排序。检查有结果时列表是否先清空、按钮是否位移、最后的分类是否被旧请求覆盖。超过 120 ms 的刷新应在固定位置提示，更新期间旧行不可选用。
- 自动测试覆盖点击分类、连续切换 40 次、重复请求、长字段和布局。实窗截图只验证静态布局。若有持续闪烁，记录触发步骤、缩放、显卡和是否远程桌面。

## 11. 实拍图悬停预览与渲染后端复核

### 11.1 启动方式

```powershell
$env:PATH = 'F:\mingw64\bin;' + $env:PATH
$ui = 'F:\Desktop\JLC-API\target\debug\lcsc-picker-ui.exe'
# 默认 wgpu（优先 Vulkan）；不带 --offline 时悬停缩略图按需联网
& $ui --data-dir 'F:\Desktop\JLC-API\target\catalog-full-data'
# 旧 OpenGL 兼容回退：
# & $ui --data-dir 'F:\Desktop\JLC-API\target\catalog-full-data' --renderer glow
# 纯离线（同时关闭悬停实拍图与行内实物缩略图）：
# & $ui --data-dir 'F:\Desktop\JLC-API\target\catalog-full-data' --offline
```

### 11.2 自动测试（无需联网）

```powershell
cargo test -p lcsc-picker-ui --offline preview::tests -- --nocapture
cargo test -p lcsc-picker-ui --offline hovering_thumbnail -- --nocapture
```

覆盖：真实 JPEG 解码并缩放至最长边 360；worker 先取详情再取图片；取消的请求不发网络；无图/坏图片失败不创建纹理；离线说明与移开/对话框关闭；过期响应的位图不创建纹理；离开后 `TextureHandle` 释放；真实 kittest 指针命中缩略图并弹出离线卡片。

### 11.3 真实联网端到端测试（按需执行）

```powershell
$env:LCSC_PICKER_UI_TRACE = 'F:\Desktop\JLC-API\target\tmp\live-hover-trace.log'
cargo test -p lcsc-picker-ui --offline live_hover_preview -- --ignored --nocapture
```

预期：通过；trace 含 `preview fetch start` → `preview fetch ready ... 360x360` → `preview ready` → `preview cleared ... reason=hover left`。2026-12-19 实测约 3.4 s 加载 C14663，离开后立即 cleared，无缓存文件。

### 11.4 人工复核清单

| 编号 | 场景 | 预期 | 实际/证据 |
|---|---|---|---|
| H01 | 光标缓慢移到缩略图并停留（简易图标模式） | 约 260 ms 后出现白色浮动卡片，先显示“正在获取实拍图…”，随后显示真实商品图；缩略图有蓝色悬停框 | 实窗 trace 多个料号 `preview fetch ready` |
| H01b | 实物图片模式下行内图已加载后悬停缩略图 | 不显示“正在获取实拍图…”，直接放大显示已加载的真实图片；后台高清图到达后在同一卡片内变清晰；高清失败也保留当前图片 | 自动测试 `cached_inline_photo_enlarges_immediately_and_upgrades_in_background`；真实联网测试 `live_photo_mode...` 断言阶段为 `inline` |
| H02 | 光标移出缩略图/移动到其它控件 | 卡片立即消失；trace 记录 `preview cleared ... reason=hover left` | |
| H03 | 仅快速划过缩略图（不足 260 ms） | 不发起图片请求，不出现卡片 | |
| H04 | 悬停到无图或网络失败料号 | 卡片显示“该元件暂无在线实拍图/网络不可用”等可读原因，不显示假图，不崩溃 | `C42394221` 实测“该元件暂无在线实拍图” |
| H05 | 离线 `--offline` 启动后悬停 | 不出现网络请求；卡片显示“离线模式未加载实拍图” | 自动测试 `hovering_thumbnail_shows_offline_notice...` |
| H06 | 悬停过程中滚轮离开、切换分类/搜索或打开选用对话框 | 旧图不残留、不串图；新悬停重新实时加载 | |
| H07 | 悬停卡片存在时检查 `detail-cache.db` 与进程临时文件 | 不新增图片缓存文件；预览不会写入详情缓存 | |
| H08 | 快速来回移动鼠标 5–10 s | 默认 wgpu/Vulkan 下不再整窗闪烁；`--renderer glow` 在本机曾复现 | 用户实窗复核：Vulkan 通过 |
| H09 | 检查 trace 首行 | `wgpu selected backend=Vulkan device_type=DiscreteGpu name=NVIDIA GeForce RTX 5060 Laptop GPU ...`（本机） | 2026-12-19 通过 |

已知限制：首屏悬停需等待真实网络，单次约 2.4–3.4 s（详情接口约 1.3 s 为主）；跨平台 Vulkan/Metal/DX12/GL 选择与 `--renderer glow` 回退仍待实机矩阵；正式分发前需复核公开商品图使用条款。

## 12. 显示设置、实物缩略图与自适应字体布局（2026-12-19 新增）

### 12.1 操作与预期

1. 点击顶栏“设置”打开小面板；面板打开期间不弹出悬停实拍图。
2. “缩略图”选择“简易图标”/“实物图片”：默认简易图标；选择实物图片后，当前可见行的缩略图依次从通用图标替换为真实商品图片，仅在本次会话内保留。离线启动时“实物图片”禁用并显示提示。
3. 拖动“行高（所有行统一）”滑杆（52–112 px，默认 62 px）：列表行高、缩略图及（自适应开启时）字号/列宽/按钮即时变化，无需关闭面板或重开应用。窄窗口（如 1024 宽）与高行高组合下列不重叠、操作按钮可达。
4. 切换“自适应字体布局”：开启时字号随行高缩放、列宽与按钮同步；关闭时字号与列宽回到基础比例，仅行高/内边距/缩略图变化。长文本截断并可在悬停时看全文。
5. “恢复默认”恢复简易图标、62 px、自适应开启；“完成”、× 或点击面板外关闭。设置保存在该目录对应的 `picker/<hash>/view-v1.json`，重新打开后恢复。
6. 关闭应用后检查：无新增图片缓存文件；缩略图仅在进程内存，退出即释放。

### 12.2 自动与真实联网验证

```powershell
cargo test -p lcsc-picker-ui --offline row_layout -- --nocapture
cargo test -p lcsc-picker-ui --offline legacy_view_files -- --nocapture
cargo test -p lcsc-picker-ui --offline settings_popup -- --nocapture
cargo test -p lcsc-picker-ui --offline app::thumbs -- --nocapture
cargo test -p lcsc-picker-ui --offline live_photo_mode -- --ignored --nocapture
```

预期：前四项离线通过；最后一项真实联网通过，trace 含 `thumb request code=C14663` → `thumb ready code=C14663 128x128`，切到简易图标再切回实物图片后仍为 ready（本次会话缓存），无磁盘缓存文件；悬停已加载缩略图后预览阶段立即为 `inline`（不等待网络），后台高清升级完成后为 `ready`。运行中应用实测同一页多行并行加载（C110924、C29718、C107374、C1980、C20197、C25499、C102680 等）。截图见 [docs/ui-photo-mode.png](docs/ui-photo-mode.png)。

## 13. KiCad 11 原理图坐标放置

2026-12-19 在 Windows 的 `11.0.0-rc1-260-g57c10c0b43` 上测试。工作区已备好 Python 3.14、`target/tmp/kicad-python-src` 下由 KiCad 11 协议生成的 kicad-python 0.10.0.dev0 源码绑定、`target/kicad-deps` 中的 Python 依赖和 `target/catalog-full-data/catalog.db`。源码绑定必须排在依赖目录前。单独使用 PyPI 0.9.3 缺少原理图消息。清理 target 后需要重新准备这些本机依赖，当前测试包不能独立分发。

```powershell
# 以下测试都只写新建的临时工程
.\kicad\test-placement.ps1
.\kicad\test-placement.ps1 -Child
.\kicad\test-placement.ps1 -Child -Picker
# 自动验证 egui 的确认按钮。使用 cargo 输出的本次单元测试程序路径
cargo test -p lcsc-picker-ui --offline --no-run
.\kicad\test-placement.ps1 -Child -PickerTest <测试程序路径>
```

| 场景 | 结果 |
|---|---|
| 根图页和子图页各一次 | C25804 对应 Device:R、10k、R1，坐标 (100, 100) mm。C14663 对应 Device:C、100nF、C1，坐标 (120, 100) mm。重开后校验符号 ID、坐标、值、0603 封装、数据手册、描述、LCSC、MPN、制造商与库类型。 |
| 子图页隔离 | [示例工程](examples/KiCad11-placement/PickerTest.kicad_pro) 的根页只有层次图块。KiCad CLI 导出网表，R1、C1 的路径均为 /Child/。 |
| 错误与取消 | 模拟字段校验异常后回滚，符号数为 0。再次提交已占用的锚点被拒绝。只检查同坐标符号，尚未检查图形边界或导线重叠。 |
| 全量库与 egui | 测试从全量库检索 C14663，将该行送入实际确认框并模拟按钮点击。宿主读取子进程管道，真实 KiCad 服务写入子图页 (127, 76.2) mm。重开后子页 1 个元件，根页 0 个。 |

**工具栏开发插件。** 用以下命令生成本机开发插件。生成目录为 `target/plugins/com.lcscpicker.schematic-test`，其中启动脚本引用本机路径。仅将该目录放到测试配置的 KiCad 11 插件目录后才可从原理图启动。未修改用户插件目录。宿主要求 KiCad 注入 socket 和 token，选择器不接收这两个值。实际工具栏模式沿用编辑器的位号策略，不自动保存。测试脚本中的 R1、C1 仅在自动化样例中指定。

```powershell
$env:PYTHONPATH = "$PWD\target\tmp\kicad-python-src;$PWD\target\kicad-deps"
python kicad/stage.py
```

无界面 API 服务不提供前台图页，测试只模拟该指示并读取真实层次结构。切换到根页时验证拒绝提交。真实工具栏的焦点、光标放置、取消、旋转和撤销另见 [M2 实机验收](docs/m2-cursor/README.md)。手工切页和双实例尚需回归。

## 14. 全量库检索与重开

840,505 行，10 行一页，筛选采样上限 500。旧版和新版首轮的 11 组命中数、品牌计数与 101 个返回编号顺序一致。测量包含后台查询和筛选采样，不含渲染。开发配置同时调整了部分依赖的优化级别，结果反映整体变化。

| 查询 | 旧版 ms | 新版 ms |
|---|---:|---:|
| 0603 10k | 48.49 | 15.66 |
| 0603 | 135.28 | 27.64 |
| C25804 | 16.94 | 3.09 |
| 电容价格升序 | 1627.10 | 17.43 |
| 电容价格降序 | 1540.62 | 6.02 |
| 电容多条件筛选 | 2004.49 | 11.06 |
| 筛选后价格升序 | 744.09 | 3.18 |
| 0603 价格降序 | 536.44 | 3.83 |
| 价格排序第二页 | 1521.40 | 12.62 |
| 1% | 3351.26 | 49.47 |
| 0603 1% | 3476.74 | 42.78 |

多条件组合包括 0402/0603、YAGEO 或 Samsung Electro-Mechanics、扩展库、有货、0.001–0.08。20 轮 220 次查询 P50 为 3.21 ms，P95 为 36.11 ms。初建索引约 3.16 秒，已有索引开库约 138–204 ms，索引占用约 164 MiB。此时间不包含整个窗口启动。

```powershell
$env:LCSC_BENCH_CATALOG = (Resolve-Path target/catalog-full-data/catalog.db).Path
$env:LCSC_BENCH_CACHE = (Resolve-Path target/catalog-full-data/picker/b8549e2d7a6b1e11).Path
cargo test -p lcsc-picker-ui --offline full_catalog_ -- --ignored --nocapture --test-threads=1
```

此前 1024×720、125% 缩放下两轮共 318 帧，分页和选用按钮横坐标稳定。该检查只覆盖布局，不能排除显卡或窗口合成闪烁。[重开示例](docs/ui-restored.png) 保留了 1% 搜索、价格升序、第 3 页、每页 50 条、滚动位置及 C321441 高亮。

## 15. M2 无界面回归与全量实测（2026-12-19）

本节不打开任何编辑器界面，覆盖 M2 的资产准备、原生匹配、EasyEDA 回滚转换与“连续放置”数据侧。界面交互（工具栏、确认框、跟随光标）由人工验证，见 [M2 实机验收](docs/m2-cursor/README.md)；完整数据与工程快照见 [M2 无界面实测](docs/m2-bench/README.md)。

### 15.1 离线回归（无桌面、无剪贴板、无网络）

```powershell
$env:PYTHONPATH = "$PWD\target\tmp\kicad-python-src;$PWD\target\kicad-deps"
$env:PYTHONUTF8 = '1'
$env:TEMP = $env:TMP = "$PWD\target\tmp"   # 系统临时目录在本机对 CLI 子进程拒绝访问
$env:PATH = "$PWD\target\debug;F:\mingw64\bin;" + $env:PATH
python -m unittest discover -s kicad -p 'test_*.py' -v
```

预期 **19 项通过**：原生匹配/回滚门禁/复核取消重试/库表冲突备份/缺文档不转换/手动绑定、工具栏选区片段与证据快照、状态缓存有效性（封装提示、时间戳、绑定、源文件）、转换资产身份与坐标校验、模板门禁。仅“回滚转换”一项会临时启动 headless KiCad 做可读性校验。

### 15.2 全量实测

```powershell
python kicad/bench_m2.py --warm-repeats 6 --placements 30
```

使用完整目录库、本机 KiCad 11 全量索引与真实在线接口，一次性数据目录，结束保留工程供人工打开。实测结果（2026-12-19，Windows 11，`11.0.0-rc1-260-g57c10c0b43`）：

| 场景 | 实测 |
|---|---|
| 冷启动联网资产准备（11 个真实料号） | P50 2,101 ms，P95 2,595 ms；3 个原生直配、8 个回滚转换 |
| 热路径本地原生匹配（CLI 全量索引） | 558–624 ms，其中索引解析 417–448 ms、打分 18–50 ms |
| 回滚转换 + 项目库登记（6 个料号） | 77–426 ms/料号，合计 1,199 ms |
| 连续放置（9 种资产 × 30 次，同一 headless 会话） | P50 132.7 ms、P95 146.8 ms，0 失败 |
| 保存 + 重开回读 | 保存 35.3 ms；30/30 字段与坐标一致；网表 30 个唯一位号、9 个 LCSC 编号 |
| 二次选用同料号（状态复用） | 原生 27.9 ms；已转换 3.2–4.3 ms |

### 15.3 本轮修复的回归问题

1. **EasyEDA 批量查询空结果**：无浏览器会话时 `searchByCodes` 会返回 `success:true, result:[]`，使原生匹配误判“无 EasyEDA 文档”。现先访问 Pro 首页取会话 Cookie 后重试一次，并有离线测试覆盖；修复后 C29936、C21190 等新料号可直接完成原生匹配。
2. **匹配状态被过期复用**：旧状态里的封装提示（如 `C0603`）与当前目录封装（`0603`）不一致时不再复用，避免永久停在“需人工判断”。实测注入旧提示后 678 ms 重新匹配为 `Device:C`，随后复用 9.1 ms。
3. **转换资产放置**：`placement.place_asset` 让原生与回滚资产共用“草稿丢弃 → 整字段提交 → 回读校验 → 失败回滚”路径；错误身份、错误坐标、缺字段与模板门禁均有离线测试。
4. **诊断**：`LCSC_CLI_TIMING=1` 输出 `setup / uuid-lookup / docs / index-wait / rank / save / total` 阶段耗时到 stderr，不影响 `--json` 输出。

### 15.4 人工复核建议

- 打开 `docs/m2-bench/M2Bench.kicad_sch` 核对 30 个元件与 6 个 `lcsc-picker:LCSC_*` 转换符号。
- 在编辑器里执行一次工具栏连续放置：原生直配料号应直接进入光标放置，需复核的料号应弹出候选说明；已转换料号应引用项目库 `lcsc-picker`。
- 重启后重新选用同一料号应命中缓存（毫秒级），且不重复写库表或转换资产。
- 仍未覆盖：KiCad 9、PCB 放置/批量字段/替换封装、多单元与异形焊盘转换、重复层次实例。
