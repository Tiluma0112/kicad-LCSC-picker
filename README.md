# KiCad LCSC Picker

> 在本地 KiCad 环境下复刻嘉立创 EDA / LCSC 元件库“所见即所得、信息一步到位”的选型与放置体验。

**KiCad LCSC Picker** 是一个面向 **KiCad 11** 的第三方 LCSC / 嘉立创元件选择器，由 Rust（`egui 0.31` 界面 + 本地目录/索引/转换 CLI）与 Python（KiCad 工具栏宿主与放置桥接）共同组成。

---

## 核心特性

### 1. 所见即所得的矢量预览与确认
- **符号 / 封装矢量对比**：在右侧检视栏与“选用”确认弹窗中，直接使用 `egui` 绘制 KiCad 原生候选与 EasyEDA 目标的符号引脚图、PCB 焊盘轮廓、丝印外框（`F.SilkS`）、`F.Fab` 参考框、1 脚标记、槽孔与尺寸标注。
- **差异与极性提醒**：自动高亮引脚/焊盘编号及通孔类型差异，针对 `pin_swapped` 极性调换与中/低置信度候选（`PendingUser`）给出直观警告，支持一键预览、人工绑定与“记住此类封装偏好”。

### 2. 贴近立创的专业参数与 BOM 经济性提示
- **四列筛选 + 电气参数提取**：自动从器件描述提取耐压、功率、容差、温度系数、电介质、MOSFET 参数（`Vds` / `Id` / `Rds(on)`）、阻容感值、频率与封装尺寸，以胶囊标签直观呈现。
- **库类型与 SMT 工艺标识**：高亮区分 **基础库（免换料费）** / **优选库（常用推荐）** / **扩展库（含换料费）**，并推断 **SMT 贴片 / 直插插件** 工艺，辅助选型控本。

### 3. 先原生，后回滚的安全资产管线
- **严格顺序**：优先在本地只读索引的 KiCad 项目库 / 用户库 / 官方库中匹配原生符号与封装；仅高置信度、无硬约束冲突时自动直配（含 `R0603`、`SOP-8`、`SOT-23` 等规范封装快车道）。
- **完整转换矩阵**：当原生缺失或用户显式放弃候选时，通过 `lcsc-picker` CLI 将 EasyEDA Pro 文档原子转换并写入项目级 `lcsc-picker/` 库目录（自动备份并登记 `sym-lib-table` / `fp-lib-table`）：
  - 支持 **多单元符号**（如双/四运放 Gate A/B 与电源单元）
  - 支持 **异形焊盘 / 槽孔（`SLOT`）** 并保持局部坐标系下槽孔主轴与焊盘主轴对齐
  - 支持 **大引脚连接器** 无丢脚转换
  - 支持 **3D 模型（`.step` / `.stp` / `.wrl`）** 按需下载、头校验、坐标/旋转对齐与项目级 `3dmodels/` 归档（**3D 缺失不阻塞放置**）

### 4. KiCad 11 无缝工具栏集成
- 原理图与 PCB 工具栏一键唤起，支持 **常驻模式** 与自定义全局唤起快捷键（如 `Ctrl+Alt+L`）。
- 放置走“剪贴板互斥锁 → 单次 `SendMessageTimeoutW` 派发 → 窗口/图页校验”的安全路径，绝不盲目重试。

---

## 目录结构

| 路径 | 职责 |
|---|---|
| `crates/domain` (`lcsc-domain`) | LCSC 器件模型、封装身份规范化、硬约束评分、`AssetMatch` 状态机 |
| `crates/catalog` (`lcsc-catalog`) | 只读 FTS5 目录库、查询筛选、缓存与断点下载 |
| `crates/api-client` (`lcsc-api-client`) | JLCPCB 详情、EasyEDA Pro 文档抓取与错误分类 |
| `crates/kicad-index` (`lcsc-kicad-index`) | 只读 KiCad 原生符号/封装 S-expression 解析与增量 JSON/LKI1 缓存 |
| `crates/assets-convert` (`lcsc-assets-convert`) | EasyEDA Pro 解析、KiCad 输出、槽孔/多单元/3D 模型对齐、项目库原子入库 |
| `crates/bridge-proto` (`lcsc-bridge-proto`) | `proto/bridge.proto` v1 协议定义与帧校验 |
| `crates/cli` (`lcsc-picker-cli`) | 本地索引、原生匹配、人工绑定、回滚门禁与 3D 归档 CLI |
| `crates/ui` (`lcsc-picker-ui`) | `egui 0.31` 双栏选择器、矢量预览、确认弹窗与常驻快捷键 |
| `kicad/` | KiCad 11 Python 工具栏宿主、剪贴板放置桥接、本地安装/升级/回滚脚本 |
| `tests/fixtures/` | 离线测试夹具（不依赖外网与 KiCad 实例） |

---

## 构建与测试

前置条件：Rust 1.80+ 工具链（Windows 可使用 MSVC 或 MinGW-w64 GNU 工具链）。

```powershell
# 运行全工作区单元测试
cargo test --workspace

# 构建 Release 可执行文件
cargo build --release -p lcsc-picker-cli -p lcsc-picker-ui
```

构建产物位于：
- `target/release/lcsc-picker.exe`
- `target/release/lcsc-picker-ui.exe`

---

## 安装到 KiCad 11（Windows）

前置条件：Windows x64、KiCad 11（已启用插件 API）、CPython 3.14 x64。详见 [kicad/INSTALL.md](kicad/INSTALL.md) 与 [kicad/USAGE.md](kicad/USAGE.md)。

```powershell
# 首次安装（在仓库根目录执行）
python .\kicad\install.py install --source '<你的目录数据路径>' --cli '<kicad-cli.exe 路径>'
python .\kicad\install.py verify

# 升级（构建新 Release 后执行）
python .\kicad\install.py upgrade
python .\kicad\install.py verify

# 回滚到上一版本
python .\kicad\install.py rollback
```

- 默认插件安装位置：`%USERPROFILE%\Documents\KiCad\11.0\plugins\com.lcscpicker.kicad11`
- 默认独立数据位置：`%LOCALAPPDATA%\LCSC-Picker\data`

### 独立运行 UI（不经 KiCad 工具栏）
```powershell
.\target\release\lcsc-picker-ui.exe --data-dir "$env:LOCALAPPDATA\LCSC-Picker\data"
# 纯离线模式：加 --offline
# 如显卡不支持 wgpu/Vulkan：加 --renderer glow
```

---

## 界面预览

- [默认窗口](docs/ui-compact.png)
- [最小窗口](docs/ui-compact-small.png)

---

## 开源协议

本项目基于 [GPL-3.0-or-later](Cargo.toml) 协议开源。
