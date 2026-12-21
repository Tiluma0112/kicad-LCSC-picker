# KiCad 第三方 LCSC 元件选择器 —— 设计需求文档

| 项目 | 内容 |
|------|------|
| 文档版本 | v0.4（开发计划；补充 M0 数据源实测、M1 核心与 egui UI 初版进展） |
| 关联文档 | `API.md`（嘉立创 / 立创商城 / EasyEDA 接口文档） |
| 产品代号 | 暂定 `lcsc-picker`（下称“本插件”） |
| 目标平台 | KiCad 9.0 / 10.0 保留 PCB 入口与原理图手动放置流程；KiCad 11.0 新增原理图入口和原生光标放置目标 |
| 技术基线（已定） | Rust + egui 独立 UI 进程；KiCad IPC API（kipy，Protobuf over socket）；`plugin.json` 声明 `runtime.type = "python"` 与入口脚本；入口脚本读取 `KICAD_API_SOCKET` 连接 KiCad，自建 `wx.App` 与对话框 |

> **[假设]** 表示计划默认值，**[待验证]** 表示需要 M0 实机验证。KiCad 11.0.0-rc1 已发布，M0 可用它验证，最终支持版本以发布前回归结果为准。[KiCad 11.0.0-rc1 公告](https://www.kicad.org/blog/2026/12/KiCad-Version-11.0.0-Release-Candidate-1-Available/)

---

## 1. 背景、目标与边界

### 1.1 背景与痛点

1. KiCad 自带官方符号库、封装库和 3D 模型库覆盖面有限，部分器件（尤其国产 IC、小众连接器、模组、传感器）缺失或命名难以对应。
2. 立创商城（LCSC）/ 嘉立创（JLC）/ 立创 EDA（EasyEDA）生态拥有海量元件数据，包括参数、价格、库存、数据手册、符号、封装、3D 模型，但以 KiCad 资产形态使用时需要转换与匹配。
3. 现有插件（如 `kicad-jlcpcb-tools`）更偏 BOM / CPL / 贴片流程，选型体验与嘉立创 EDA 的元件选择界面差距较大。
4. 需要一个**模仿嘉立创 EDA 元件选择体验**的第三方 KiCad 元件选择器：以 LCSC 元件补齐 KiCad 库不足，并优先复用 KiCad 原生资产，减少重复造轮子与封装不兼容风险。

### 1.2 产品目标

| 编号 | 目标 | 可度量指标（建议） |
|------|------|--------------------|
| G1 | 选型效率 | 搜索 → 选择 → 得到可用资产/放入 KiCad ≤ 3 次主要操作；本地搜索 P95 ≤ 200 ms |
| G2 | 优先复用 KiCad 库 | 常见阻容/分立器件 KiCad 原生符号命中率 ≥ 90%，封装命中率 ≥ 90%（基于基准测试集实测校准） |
| G3 | 回滚可用性 | KiCad 未命中时，经 EasyEDA 回滚可生成可被目标 KiCad 版本打开与使用的符号/封装，3D 缺失不阻塞主流程 |
| G4 | 不破坏用户工程 | 绝不修改 KiCad 安装目录自带库；所有写入限定在项目级/用户级库与插件数据目录；失败可回滚/可撤销 |
| G5 | 独立稳定 | Rust UI 进程崩溃不影响 KiCad 主进程；KiCad 忙/超时可恢复；关闭后无残留进程与句柄 |
| G6 | 离线可用 | 无网络时可基于本地元件库与缓存完成搜索、查看详情、使用已下载资产 |
| G7 | KiCad 11 原理图放置体验 | 在原理图内打开选择器，搜索并确认元件后回到当前图页，使用 KiCad 原生放置工具预览、点击落点及取消。原生交接路径通过实机验证后，常用高置信度器件在选中后无需再次搜索符号。 |

### 1.3 非目标（v1 不做）

- 不做 PCB 布局布线、原理图编辑器、仿真、DRC 替代品。
- 不做 BOM 报价、下单、贴片文件（CPL/BOM CSV）生成（后续可作为独立功能迭代）。
- 不重新实现 KiCad 的库管理器；不自动改写 KiCad 全局库表（项目级库表可自动维护，全局库表修改必须用户显式确认）。
- 不以任何方式抓取需要登录、付费或绕过权限的内容；不存储用户 KiCad 账号/凭据。
- 不承诺对 EasyEDA 所有封装/符号 100% 无损转换（支持范围见 4.6，边界外需明确提示）。

### 1.4 关键假设与约束 **[假设]**

| 编号 | 假设/约束 | 影响 |
|------|-----------|------|
| A1 | 兼容 KiCad 9/10，KiCad 11 增加原理图选型与放置 | 9/10 通过 PCB Editor 入口选型，原理图使用项目库手动放置。11 支持 Schematic Editor 插件入口，原生光标放置交接需按目标版本验证（见 4.7）。 |
| A2 | Rust 进程负责 UI、网络、数据、匹配、转换；Python 入口只做 KiCad IPC 桥与生命周期宿主 | 边界清晰，避免 Python 侧膨胀；所有 KiCad 操作集中在 Python 侧（单连接） |
| A3 | KiCad IPC 传输为 Protobuf over NNG（Unix socket / Windows 命名管道），Python 侧通过 `kipy`（PyPI 包名 `kicad-python`）访问，不自行实现 KiCad 协议 | Rust 不直连 KiCad socket；Host↔Rust 之间使用自定义 Protobuf 协议（本地 socket） |
| A4 | 元件检索优先走本地预构建 SQLite FTS5 库（`API.md` 接口 9），单个详情/封装/符号回源在线接口（接口 4/6/7） | 搜索性能与离线能力可控；首次使用需下载数据库 |
| A5 | 选中元件后的资产回滚顺序：**KiCad 侧库优先，JLC/EasyEDA 仅作回滚** | 需明确“KiCad 侧库”包含哪些库及优先级（见 4.5） |
| A6 | 3D 模型回滚的 EasyEDA 下载/转换路径尚未在 `API.md` 中验证（接口 7 仅返回 `model_3d.uri` / `transform`） | 需 M0 spike 验证；v1 允许 3D 缺失降级 |

---

## 2. 用户与使用场景

### 2.1 目标用户

- 使用 KiCad 9、10 或 11 进行原理图和 PCB 设计的硬件工程师、学生、创客。
- 习惯嘉立创 EDA 元件选择界面、希望用立创商城元件补充 KiCad 库的用户。
- 需要离线/内网环境选型，以及对生成资产来源可追溯有要求的团队用户。

### 2.2 核心用户故事

| 编号 | 用户故事 | 优先级 |
|------|----------|--------|
| US-1 | 作为硬件工程师，我能在类 LCEDA 的界面里按关键词/分类/封装/库存筛选立创商城元件，查看参数、价格、库存、手册，并选中它 | P0 |
| US-2 | 作为 KiCad 用户，选中元件后，我希望插件先自动匹配 KiCad 官方/本地库的符号、封装、3D 模型；匹配结果和置信度清晰可见，可修改选择 | P0 |
| US-3 | 当 KiCad 库没有合适资产时，我希望插件自动从 JLC/EasyEDA 获取并转换符号/封装/3D，直接进入我的项目库，失败项明确提示 | P0 |
| US-4 | 作为 PCB 设计者，我希望把选中元件放到当前 PCB，或更新已选封装的 LCSC 字段，并按已验证的 KiCad 能力撤销 | P0 |
| US-5 | 作为原理图设计者，我希望在 KiCad 11 的原理图内选型，然后回到当前图页点击落点，放下带 LCSC 编号和封装绑定的符号。使用 KiCad 9/10 时，我能从项目符号库手动放置同一结果。 | P0 |
| US-6 | 我希望在无网络或接口限流时仍能使用本地库和缓存完成选型，并明确看到“数据为缓存/离线”的标识 | P0 |
| US-7 | 我希望记住某个 LCSC 编号与我选定封装/符号的映射，下次同型号直接复用，并支持导入导出偏好 | P1 |
| US-8 | 我希望能预览 EasyEDA 封装/符号的焊盘与引脚示意（以及 3D 模型，若有），再决定是否采用 | P1 |

### 2.3 主流程（Happy Path）

1. 用户从 KiCad 11 原理图编辑器打开选择器，或从任一受支持版本的 PCB Editor 打开选择器。界面显示来源编辑器和目标工程。
2. KiCad 以独立进程启动入口脚本并注入 `KICAD_API_SOCKET`、`KICAD_API_TOKEN`。
3. 入口脚本连接 KiCad IPC，启动本地 bridge socket，拉起 Rust egui UI 进程并完成协议握手。
4. UI 显示元件选择界面（本地库就绪则秒开；首次使用引导下载数据库）。
5. 用户搜索、筛选并查看详情，可双击或按 Enter 选用。KiCad 11 原理图入口显示主操作“放置到原理图”。
6. 插件进入“资产解析”阶段：分别对 Symbol / Footprint / 3D Model 执行 KiCad 优先匹配，给出每项来源与置信度；未命中项回滚 JLC/EasyEDA 并转换。
7. 高置信度且无冲突的单料可通过主操作直接确认。中低置信度或硬约束冲突进入确认流程，用户逐项审阅来源、绑定和回源候选。
8. KiCad 11 原理图入口准备带字段的符号，按 4.7 交还当前图页焦点，由用户在画布上落点。9/10 生成项目库并引导手动放置。PCB 入口执行已验证的封装放置或字段更新动作。
9. KiCad 11 放置后可再次唤起选择器，恢复搜索、筛选和选中行。退出会话后回收子进程与连接。

---

## 3. 范围

| 范围内（v1） | 范围外（v1） |
|--------------|--------------|
| 本地 SQLite 元件库检索（下载/更新/断点续传/库档位选择） | 自建全量在线抓取服务（本地库直接复用公开构建产物） |
| 在线详情：参数、价格、库存、手册、图片、装配属性 | 下单、购物车、BOM 报价与采购 |
| KiCad 第一优先的 Symbol/Footprint/3D 匹配与人工改绑 | 自动修改 KiCad 官方发行库文件 |
| EasyEDA Pro 符号/封装回滚转换与入库；3D 回滚（若验证可行） | 任意非 EasyEDA/JLC 来源的元件抓取 |
| PCB 侧放置封装、更新字段和读取上下文；KiCad 11 原理图内选型与放置；KiCad 9/10 项目符号入库与手动放置引导 | 原理图自动布线、网表修改、DRC 修复 |
| 项目库与库表管理、偏好映射、缓存、日志、离线模式 | 团队云同步、账号体系 |
| 中/英文界面、浅色/深色主题（P1） | 移动端/Web 端界面 |

---

## 4. 功能需求（FR）

优先级：**P0** = v1 必须；**P1** = v1 尽量/紧跟迭代；**P2** = 后续。

### 4.0 优先级总览

| 模块 | P0 | P1 | P2 |
|------|----|----|----|
| 插件入口与生命周期 | FR-PL-01~06 | FR-PL-07~08 | - |
| UI/UX | FR-UI-01~05、FR-UI-07 的基础确认 | FR-UI-06、FR-UI-07 的增强预览、FR-UI-08~09 | FR-UI-10 |
| 数据与搜索 | FR-DATA-01~05 | FR-DATA-06~08 | - |
| 详情与预览 | FR-DETAIL-01~03 | FR-DETAIL-04~05 | - |
| 资产匹配 | FR-MATCH-01~06、FR-MATCH-08 的基准回归 | FR-MATCH-07、FR-MATCH-08 的诊断增强 | FR-MATCH-09 |
| 回滚资产生成 | FR-ASSET-01~06、FR-ASSET-07 的基本校验、FR-ASSET-08 的来源记录 | FR-ASSET-07 的报告导出、FR-ASSET-08 的界面查询 | - |
| KiCad 集成动作 | FR-IPC-01~08 的基础流程与降级 | FR-IPC-07 自动恢复、FR-IPC-09 放置效率增强 | - |
| 设置/离线/日志 | FR-CFG-01~03、FR-OFF-01、FR-LOG-01~02 | FR-CFG-04~05、FR-LOG-03 | - |

### 4.1 插件入口与生命周期

- **FR-PL-01（P0）插件清单**：按目标版本 schema 声明 Python 运行时与 action。9/10 提供 `pcb` 入口，11 增加独立 `schematic` 入口，两者复用宿主，并通过动作标识区分编辑器上下文。
  - 验收：9/10 PCB 和 11 PCB/原理图分别显示本编辑器的入口。每个入口启动同一产品界面并连接到正确实例。M0 验证共用清单的兼容性，必要时按版本分发清单。
- **FR-PL-02（P0）Python 依赖声明**：提供 `requirements.txt`，固定 `kicad-python`（`kipy`）、`wxPython`、`protobuf` 版本范围；依赖由 KiCad 托管的插件虚拟环境安装，不要求用户全局 pip 安装。
  - 验收：干净 KiCad 环境首次点击插件可自动创建 venv、安装依赖并启动（允许首次延迟并给出加载中提示）。
- **FR-PL-03（P0）KiCad IPC 连接**：入口脚本通过环境变量 `KICAD_API_SOCKET` 获取 socket/命名管道路径，通过 `KICAD_API_TOKEN` 获取实例 token，使用 `kipy.KiCad(socket_path=..., kicad_token=...)` 建立**唯一**连接；无环境变量（开发/直接运行模式）时支持显式参数或平台默认 socket 路径，绝不硬编码路径。
  - 验收：能同时运行多个 KiCad 实例且各自启动的插件连接到各自实例；token 变化（KiCad 重启）时插件能检测并安全退出或提示重启。
- **FR-PL-04（P0）独立进程生命周期宿主**：入口脚本在独立进程内创建 `wx.App` 与 `wx.Dialog`（会话生命周期锚），并在其生命周期内启动、监控、回收 Rust UI 子进程；KiCad 启动插件为异步，宿主进程在 UI 关闭前不得提前退出。
  - 验收：关闭 UI 窗口后 Rust 进程与 socket 服务在 2 秒内回收；Rust 进程异常退出时宿主给出可见错误提示并退出，不悬挂。
- **FR-PL-05（P0）双窗口关系明确**：Rust egui 窗口是**唯一产品主界面**；wx 对话框仅作生命周期锚/启动失败提示（默认不可见或最小化），避免出现两个竞争的主窗口或焦点抢占；模态行为与 KiCad 主窗口协调。
  - 验收：从 KiCad 点击入口后只出现一个产品主窗口且获得焦点；关闭主窗口后无残留可见窗口；Esc/关闭快捷键行为符合预期。
- **FR-PL-06（P0）Rust 二进制发现与启动**：按当前 OS/架构在插件目录内定位随包分发的 Rust 可执行文件；通过参数/环境变量传入 bridge socket 路径、会话 token、插件版本、日志目录；启动超时（如 10s）与握手超时（如 5s）可诊断。
  - 验收：Windows/macOS/Linux 对应二进制均可启动；缺失/无执行权限/握手失败有明确错误码与用户提示。
- **FR-PL-07（P1）单实例与会话恢复**：同一 KiCad 实例/项目重复点击入口时复用或前置已有窗口，不产生多个 UI 进程；KiCad 重启/关闭时安全收尾并清理 stale socket。
  - 验收：重复点击不会叠加多个窗口或重复执行应用操作。
- **FR-PL-08（P1）PCM 分发元数据**：如需上架 KiCad Plugin and Content Manager，另提供 `metadata.json`（KiCad 10 使用 schema v2，并按 schema 声明 IPC runtime；与 `plugin.json` 是两个文件），以及各平台 Rust 二进制打包。
  - 验收：PCM 安装后插件可被识别、创建 IPC 虚拟环境并正常启动。

### 4.2 UI/UX（模仿嘉立创 EDA 元件选择界面）

- **FR-UI-01（P0）主界面布局**：左侧分类树（一级/二级分类，含元件数量）；顶部关键词搜索框 + 筛选栏；中部结果列表；右侧/底部详情面板；底部主操作栏（选用、取消）。
  - 验收：1024×720 及以上窗口完整可用；主要区域可拖拽调整并记忆布局。
- **FR-UI-02（P0）结果列表**：展示缩略图、LCSC 编号、型号、制造商、封装、库类型（Basic/Extended/Preferred）、库存、价格、描述；支持列排序、虚拟滚动/分页、多选、双击/回车选用；列显隐与宽度可配置并持久化。
  - 验收：万级结果集滚动流畅（无卡顿）；排序/多选/键盘操作正常。
- **FR-UI-03（P0）筛选条件**：支持关键词、分类、封装、库存状态、库类型和价格区间。LCSC 编号精确匹配优先，参数文本检索以目录已有描述为限。筛选条件可清空或组合，结果计数随筛选更新。
  - 验收：任意筛选组合结果与本地 SQLite 查询一致；重置按钮恢复默认。
- **FR-UI-04（P0）状态与反馈**：加载中、空结果、离线、接口限流/超时、数据库未下载/损坏等状态均有明确 UI 文案和可执行操作（重试、下载、切换离线库）；长任务显示进度/可取消。
  - 验收：断网/接口 500/数据库删除等异常下 UI 不崩溃且错误文案可指导下一步。
- **FR-UI-05（P0）详情页签/面板**：展示参数表、价格阶梯（LCSC/JLC）、库存/最小起订量、装配限制、数据手册打开/下载、LCSC 页面链接、图片；封装/符号/3D 预览入口。
  - 验收：详情字段与 `API.md` 接口 4 字段对应；缺失字段不显示空行或显示 `-`。
- **FR-UI-06（P1）主题与国际化**：跟随系统的浅色/深色主题 + 可手动切换；i18n 至少 zh-CN 与 en-US，可扩展；数字/价格/日期本地化。
  - 验收：两语言无硬编码界面文本缺失；切换语言无需重启（或提示后生效）。
- **FR-UI-07（P0 基础确认，P1 增强预览）资产匹配确认**：基础界面逐项展示符号、封装和 3D 的来源、置信度、理由与备选，支持改绑、重试和跳过。中低置信度及冲突项必须先确认。高置信度且无冲突时，一个主操作即可确认并进入当前编辑器的应用流程。卡片式布局和展开预览列为 P1。
  - 验收：中低置信度及冲突项未确认时无法提交。用户可逐项改绑，主操作使用最终结果。KiCad 11 原理图界面明确区分“放置到原理图”和替代操作。
- **FR-UI-08（P1）键盘与效率**：Enter 搜索、方向键导航结果、快捷复制 LCSC 编号、搜索历史、最近使用/收藏；快捷键说明可查。
  - 验收：纯键盘可完成“搜索→选型→确认应用”主流程（细节可放宽到除鼠标确认外的快捷键）。
- **FR-UI-09（P1）设置界面**：数据源与库更新、缓存与存储路径、匹配阈值/自动应用策略、3D 开关、语言/主题、网络代理/超时、日志级别。
  - 验收：设置持久化并立即生效（需重启项明确标注）。
- **FR-UI-10（P2）相似/替代料与收藏同步**：基于分类/参数推荐替代料（可利用接口返回的 `componentAlternativesCode` 等字段）；收藏夹/历史导出导入。

### 4.3 元件数据与搜索

- **FR-DATA-01（P0）本地目录库**：采用 [接口 9](API.md#10-接口-9预构建元件-sqlite-数据库下载) 作为 v1 默认目录源。支持下载、校验、拼接、解压和启用预构建 SQLite FTS5，提供 `current-parts`（默认）、`all-parts`、`basic-preferred`、`empty` 四种档位。首次启动展示体积和分块进度。
  - 验收：断点续传可用（中途取消后再继续）；校验失败可重下；启用后本地搜索可用。
- **FR-DATA-02（P0）检索能力**：支持按 LCSC 编号（精确优先）、型号、制造商、封装和描述检索，以及分类浏览、相关度/库存/价格排序、分页或游标加载。可检索描述里已有的参数文本，结构化数值或范围筛选按 FR-DATA-07 扩展。
  - 验收：C25804、0603 10k 等典型查询结果正确；空关键词+分类可浏览；查询 P95 ≤ 200 ms（100 万级库）。
- **FR-DATA-03（P0）数据更新与一致性**：用 `chunk_num_*.txt` 确定下载分块数。M0 验证是否能通过远端版本清单或全部分块的可靠验证标识识别更新。没有可靠标识时，允许手动重新下载完整候选库，再用候选内容指纹识别变化。校验通过后原子启用，保留可用旧库直至成功。显示 `meta` 表中的大小、元件数和日期。
  - 验收：覆盖分块数相同但内容变化、资源更新期间分块混用、校验失败和中断。分块数相同不能作为“已是最新”的依据。已完成分块只有在能确认仍属同一快照时才可跨请求重用，缺少可靠标识时一次重新获取全部分块。
- **FR-DATA-04（P0）在线详情补全**：选中元件时调用 `getComponentDetail`（接口 4）获取最新参数/价格/库存/手册/装配属性，写入详情缓存并显示抓取时间；详情请求超时/失败时回退缓存并标注“缓存数据”。
  - 验收：接口 4 返回 `code:400`/空 `data` 时归类为无效编号并提示；离线时展示最近缓存或明确无缓存。
- **FR-DATA-05（P0）本地库损坏恢复**：启动时校验 SQLite 可打开且 schema 版本兼容；损坏/缺失时提示重新下载或切换 `empty` 库，不得静默崩溃。
  - 验收：人为破坏数据库文件后启动有明确提示并可恢复。
- **FR-DATA-06（P1）在线精确编号补查**：本地库无结果且关键词形如 LCSC 编号时，允许调用在线接口（接口 2/4 或入口校验）补查该编号并引导加入（对应 `kicad-jlcpcb-tools` 的“Enter LCSC”体验）；不支持的编号需明确说明。
  - 验收：输入 `C` + 数字且本地无记录时给出“在线查询”按钮，查询结果可继续详情/匹配流程。
- **FR-DATA-07（P1）参数级筛选**：对阻容感等常见品类解析 `attributes`（如 Resistance、Capacitance、Voltage、Tolerance、Power）提供范围/档位筛选；通用器件退化为关键词+描述过滤。
  - 验收：典型电阻（10k/0603/1%）筛选结果与预期一致；未识别属性不影响基础筛选。
- **FR-DATA-08（P1）图片/手册缓存**：缩略图与数据手册按 LCSC 编号 + 资源 id 缓存到用户数据目录，带大小上限与 LRU 清理；下载内容做类型/魔数校验（PDF `%PDF-`、图片文件头）与大小上限。
  - 验收：重复查看不重复下载；缓存超限自动清理最旧项；错误内容不会覆盖有效缓存。

### 4.4 元件详情与预览

- **FR-DETAIL-01（P0）详情字段**：完整展示并本地缓存接口 4 的：LCSC 编号、品牌、型号、名称、封装、描述、参数表（`attributes[]`）、一级/二级分类、位号前缀、库类型（base→Basic / expand→Extended）、库存、最小起订量/起订价、价格阶梯（`prices` / `jlcPrices`）、装配工艺与产品类型（`assemblyProcess` / `componentProductType`）、数据手册、LCSC 链接、图片。
  - 验收：字段为空/接口返回 null 时安全处理（`jlcPrices`、`buyPrices`、`dataManualUrl`、`minImage` 等允许为空）。
- **FR-DETAIL-02（P0）数据手册**：优先用 `https://jlcpcb.com/api/file/downloadByFileSystemAccessId/{dataManualFileAccessId}` 下载，失败再尝试 `dataManualUrl` 并校验 `%PDF-`；保存到项目可配置目录，文件名安全化（去除路径分隔符/非法字符）。
  - 验收：成功/两个来源都失败时分别提示；文件内容不是 PDF 时判定失败。
- **FR-DETAIL-03（P0）图片**：按接口 4 的候选优先级加载（`minImage` 替换 `96x96`→`900x900` → 文件服务 `productBigImageAccessId` → `minImage`），校验位图魔数，失败显示占位图。
  - 验收：CDN 返回 HTML/JSON 错误页时不会当作图片显示。
- **FR-DETAIL-04（P1）封装/符号 2D 预览**：基于 EasyEDA Pro 文档 `dataStr`（`PAD` / `POLY` / `PIN` 等）渲染焊盘、外形与引脚示意；多 pad 编号与尺寸正确缩放，支持旋转查看。
  - 验收：C25804、SOT-23、SOIC-8 等典型封装预览与 EasyEDA 一致；无法解析的封装给出占位和错误信息。
- **FR-DETAIL-05（P1）3D 预览与下载状态**：若 3D 资源可得，展示“已获取/缺失/下载中/失败”状态；eGUI 内嵌 3D 渲染可作为增强（非阻塞）。
  - 验收：3D 不可得时不影响主流程与“应用”按钮。

### 4.5 KiCad 资产优先匹配引擎

> 核心需求：对每个资产（Symbol、Footprint、3D Model）**分别独立**执行“KiCad 优先，失败回滚 JLC”的解析链；不是全有或全无。每个结果必须带来源、置信度、证据摘要与用户可覆盖能力。

- **FR-MATCH-01（P0）KiCad 库索引**：建立并增量更新 KiCad 库索引（只读解析，不修改源库）：官方符号库（`.kicad_sym`）、封装库（`.kicad_lib_list` / `.pretty` 内 `.kicad_mod`）、3D 模型库（`.step/.stp/.wrl` 等）。索引包含：库名、符号名/别名、引脚编号与名称/电气类型、位号前缀、封装名、焊盘数/编号/相对坐标/尺寸、模型文件路径等。
  - 验收：能自动探测 KiCad 9、10、11 的默认库路径并允许覆盖。官方全量库索引可分批完成并复用缓存。
- **FR-MATCH-02（P0）“KiCad 侧库”范围与优先级**：匹配候选来源优先级为：当前项目库 > 用户库（配置的本地/自定义库） > KiCad 官方库；允许用户在设置中调整“官方库优先/用户库优先”。用户显式绑定（历史偏好或本次手动选择）始终覆盖自动匹配。
  - 验收：同名冲突时按优先级选择且在 UI 标明来源；用户改绑后结果与记忆生效。
- **FR-MATCH-03（P0）Symbol 匹配**：综合 EasyEDA 符号引脚信息（`PIN` 的 `NUMBER`/`NAME`）、器件类别/位号前缀、封装名与型号参数，在 KiCad 符号库中匹配候选；硬约束：引脚编号集合/数量必须一致（或由用户显式确认例外）；按引脚名/电气类型/符号名相似度评分；通用无源符号（R/C/L 等）走标准符号映射表优先匹配。
  - 验收：基准集上 Symbol 自动命中项不得出现引脚编号不一致；低置信度项不自动应用，进入确认页。
- **FR-MATCH-04（P0）Footprint 匹配**：以封装名规范化（大小写/空格/连字符/厂商前缀后缀/英制公制别名映射）生成候选，并用 EasyEDA 封装 `PAD` 几何（焊盘数、编号、间距、尺寸、旋转）与 KiCad 封装焊盘做对齐验证（可复用 `jlcfootprint` 的焊盘配对/刚体对齐思想）；硬约束：焊盘编号集合与数量必须一致，极性/一脚标识冲突必须拒绝自动匹配。不得仅凭名称相似度高就高置信度直接采用。
  - 验收：提供封装名相同但焊盘数或间距不符的反例测试，必须判为拒绝/低置信度；典型阻容 0402/0603/0805 与 SOT-23/SOIC-8 命中正确。
- **FR-MATCH-05（P0）3D Model 匹配**：依据已匹配/选定的 footprint 名称与 KiCad 3D 模型命名映射查找 3D 模型（优先同 footprint 名、其次模型库映射/别名表），支持 `.step/.stp/.wrl`；未命中时回滚 JLC/EasyEDA（若可用），否则标记 `MISSING` 且不阻塞应用。
  - 验收：KiCad 官方模型命中时直接引用原路径；无模型时 UI 明示“缺失”，不生成坏引用。
- **FR-MATCH-06（P0）匹配结果模型与确认**：每个资产返回：状态（`KICAD_MATCHED` / `JLC_FALLBACK` / `USER_BOUND` / `MISSING`）、来源库与资产名、置信度（high/medium/low）、得分与理由、候选列表（Top-N）；高置信度且无冲突可默认选中，中/低置信度或存在硬约束冲突必须由用户在确认页确认；允许“重新匹配/手动选择/跳过”。
  - 验收：确认页可改变单个资产选择并应用到最终结果；任何被拒绝的候选不会进入应用。
- **FR-MATCH-07（P1）匹配偏好记忆**：将 `(LCSC, 资产类型, 选定库/资产, KiCad 版本/库指纹)` 映射持久化；下次相同元件自动复用并在 UI 显示“来自偏好”；支持“记住此选择”开关、导入/导出、删除偏好；偏好不因库更新而静默失效（资产不存在时回退自动匹配并提示）。
  - 验收：重启后偏好生效；手动删除后恢复自动匹配。
- **FR-MATCH-08（P0 基准回归，P1 诊断增强）匹配基准与可解释性**：维护至少 8 类器件的离线正反例，调整算法或阈值时跑基准回归，记录误匹配、漏匹配与基本证据。逐次匹配的详细诊断展示为 P1。
  - 验收：同输入同版本离线结果确定；基准回归作为发布门禁。
- **FR-MATCH-09（P2）用户自定义映射规则**：允许用户按封装名/型号模式添加别名映射规则（类似 `kicad-jlcpcb-tools` 的 corrections），并可在 UI 管理。

### 4.6 JLC/EasyEDA 资产回滚生成与入库

- **FR-ASSET-01（P0）EasyEDA 数据获取**：Symbol/Footprint 通过接口 6（`searchByCodes`，≤200 编号/次、限速与退避）取 uuid 后，经接口 7 取文档；处理 `success:false/404`、空结果、非法 JSON、HTTP 403/429/5xx、`Retry-After`、`result` 为数组或 `{"lists":[...]}` 的包装；解析失败不崩溃、可重试、可缓存。
  - 验收：断网/限流/404/损坏响应均按错误分类处理；已获取的 uuid/文档缓存到本地避免重复请求。
- **FR-ASSET-02（P0）Symbol → `.kicad_sym`**：将 EasyEDA Pro `SYMBOL` 文档的 `dataStr` 转换成目标 KiCad 版本可读的 S-expression。保留引脚编号、名称、电气类型、方向和首批支持的图形，以及 `Reference`、`Value`、`Footprint`、`Datasheet`、`Description`、`LCSC`、`MPN` 和 `Manufacturer` 字段。超出支持矩阵的多单元或特殊图元须报告原因。
  - 验收：生成的 `.kicad_sym` 可被 KiCad 9、10、11 的目标版本打开，引脚编号与源文档 `ATTR NUMBER` 一致，基准符号集转换通过。
- **FR-ASSET-03（P0）Footprint → `.kicad_mod`**：将 EasyEDA Pro `FOOTPRINT` 文档转换为 KiCad 封装（`.kicad_mod`，置于项目/用户 `.pretty` 库）：`PAD`（编号、形状 RECT/ROUND/ELLIPSE/POLY、尺寸、旋转、通孔、层）、轮廓/丝印/装配/ courtyard 的合理映射、位号/值文本层；单位换算（Pro：mil、Y 向上 → mm、Y 向下；经典格式：10 mil、Y 向下）必须统一且写测试；保留焊盘编号规则（去前导零仅用于配对，不改变源编号语义需谨慎验证）。
  - 验收：生成的 `.kicad_mod` 可被 KiCad 9、10、11 的目标版本打开。焊盘数量、编号、中心位置和尺寸与源数据在容差内一致（建议 ≤0.01 mm），层映射通过目视和几何校验。
- **FR-ASSET-04（P0）3D 模型回滚**：**[待验证]** 通过 EasyEDA 文档 `model_3d.uri`/相关资源获取 3D 模型（或确认可行替代来源），转换为/保存为 KiCad 可引用的 3D 模型（STEP/WRL 优先 STEP）；路径写入 footprint 的 3D 模型引用；获取/转换失败时标记 `MISSING`，不得阻塞符号/封装应用。
  - 验收：M0 spike 给出可行路径或明确降级策略；成功项在 KiCad 3D 查看器可见。
- **FR-ASSET-05（P0）资产入库规则**：所有生成资产写入项目级或用户级库（可配置，默认项目内 `lcsc-picker/` 下的库目录），绝不修改 KiCad 安装目录；命名规范固定且可逆（示例：符号/封装名 `LCSC_{编号}` 或 `{型号}_LCSC{编号}`，冲突时加哈希后缀）；按 LCSC 编号+资产类型幂等更新（内容未变不重复写入），变化时原子替换并保留旧版本备份/记录。
  - 验收：同一元件重复应用不产生重复库条目/重复文件；更新内容后可回滚到上一版本。
- **FR-ASSET-06（P0）库表维护**：自动维护**项目级** `sym-lib-table` / `fp-lib-table` 条目（先备份、原子写入、幂等添加，不重复添加）；全局库表修改必须用户显式确认；若项目文件被 KiCad 占用/只读，给出可执行提示，不强行写入。
  - 验收：新项目应用回滚资产后，KiCad 符号/封装选择器能看到对应库；重复应用不产生重复表项。
- **FR-ASSET-07（P0 基本校验，P1 报告导出）资产品质校验**：转换后检查文件可解析、必要字段就绪、焊盘与引脚非空且数量和坐标合规，并在放置前检查实际要使用的资产可读。CLI 或测试模式导出报告列为 P1。
  - 验收：畸形/缺字段的 EasyEDA 文档被拒绝并报告原因，不生成半成品库。
- **FR-ASSET-08（P0 来源记录，P1 界面查询）来源与许可元数据**：生成资产须保存 LCSC 编号、来源类型和资产标识、源版本时间（如有）、抓取时间及生成器版本。记录可存于 sidecar 或插件数据库。第三方数据声明为发布材料，界面内来源查询列为 P1。
  - 验收：生成资产可用记录回溯到源符号或封装及生成时间。库表、资源和元数据的引用相符，发布材料包含第三方数据声明。

### 4.7 KiCad 集成动作（IPC 与降级）

> **[待验证]** M0 按版本与编辑器验证新增封装、字段更新、替换、撤销、项目库刷新，以及 KiCad 11 原理图的图页识别和放置交接。公开 API 文档、实机结果和产品体验目标须在能力矩阵中分别记录。

- **FR-IPC-01（P0）连接与上下文读取**：读取 KiCad 版本、入口所属编辑器、项目与文档身份。PCB 入口读取选中的封装。11 原理图入口识别当前文档及目标图页，区分重复层次图页实例。写入前重新确认实例、文档、图页与工程可写状态，条件不满足时提供选型、预览与可执行提示。
  - 验收：覆盖两个 KiCad 实例、不同项目、重复层次图页、切换文档、未保存项目和只读路径。发生切换时要求重新确认目标，保留当前选型，禁止误写旧目标。
- **FR-IPC-02（P0）PCB 放置 footprint**：对已解析完成的元件，允许将 footprint 放置到当前 PCB（默认交给 KiCad 进入放置状态由用户点击落点，或按 API 能力在指定坐标放置），同时写入字段：`Reference`、`Value`、`LCSC`、`Manufacturer Part`（MPN）、`Manufacturer`、`Datasheet`、`Description` 等（具体字段名可配置且与参考插件兼容）。
  - 验收：放置后 footprint 在 PCB 中可见、字段完整、封装与所选资产一致；用户取消放置时 PCB 无残留修改。
- **FR-IPC-03（P0）已选 footprint 字段/料号更新**：支持将选中 LCSC 编号及参数写入当前选中的一个或多个 footprint 字段（不改变已布局的几何位置）；此动作应无需重排即可完成。
  - 验收：多选 footprint 批量写入字段成功；无选中时按钮禁用并提示。
- **FR-IPC-04（P0 降级，受能力约束）替换或改绑现有封装**：原位替换须经用户确认，并验证网络、焊盘映射和撤销事务。各目标版本分别验证，能力不足时提供库资产和手动替换引导。
  - 验收：取消/失败不破坏现有布局；支持的操作可一次 Ctrl+Z 撤销。
- **FR-IPC-05（P0）撤销与事务**：所有对 PCB 的修改尽量合并为 KiCad 单次可撤销操作（检查 kipy 的 commit/undo 能力）；若无法合并，插件需记录本次变更清单，在失败时按逆序尝试回滚，并向用户报告已生效/未生效项。任何写入类操作必须有明确的成功/部分成功/失败反馈。
  - 验收：应用一次后按一次 Ctrl+Z 能恢复到应用前状态（或给出与 API 能力一致的明确说明并由验证用例确认）。
- **FR-IPC-06（P0）项目符号库放置引导**：9/10 从 PCB 入口准备带 LCSC 字段及封装绑定的符号并维护项目 `sym-lib-table`。11 在原理图入口也可使用该流程。界面提供完整的 `库名:符号名`、复制入口和必要的库刷新说明，用户在 KiCad 符号选择器中打开后点击落点。
  - 验收：9/10 及 11 的替代流程均能在原理图中找到并放置正确符号，字段与封装绑定保留。UI 分别提示库已准备、待刷新和用户手动放置。
- **FR-IPC-07（P0 安全处理，P1 自动恢复）KiCad 忙、超时与重启**：设置有限超时，显示忙碌和可取消状态。读取可有限重试，写入时遇到响应丢失，先核对当前文档与请求结果，状态未知时禁止自动重发。实例 token 变化时结束该会话或要求重新确认，自动恢复会话列为 P1。
  - 验收：KiCad 模态操作时选择器仍可响应。超时、切换工程、重启、重复触发均不会造成重复落件或跨工程写入。
- **FR-IPC-08（P0）KiCad 11 原理图内选型与放置**：从 Schematic Editor 打开选择器。确认元件后切回同一原理图窗口和当前图页，由 KiCad 原生工具进行光标预览、网格吸附、旋转、镜像与点击落点。一个点击生成一个符号实例，Esc 取消未落点的符号，已落点符号由 KiCad 撤销。没有可靠 App 内交接能力时，启用通过实机验收的原生粘贴入口，或使用 FR-IPC-06。
  - 验收：根图页与重复层次图页各通过有效落点、Esc、撤销、保存重开、离线和焦点切换用例。符号放置前后 `LCSC`、`MPN`、`Manufacturer`、`Datasheet`、`Description`、`Value` 和 `Footprint` 绑定一致。未点击落点时文档中无新增符号，选型状态可恢复。使用替代入口时展示实际用户操作。
- **FR-IPC-09（P1）放置效率增强**：原生路径验证通过后提供可选的同料连续放置、多单元顺序放置和最近选用快捷入口。复用同一份已确认资产，每次落点仍由用户操作，位号及单元由 KiCad 规则管理。超出转换支持矩阵的多单元器件按明确提示处理。
  - 验收：连续落点对应独立实例，Esc 停止本轮，已落点项保留且可撤销。常见已验证多单元器件单元、位号和绑定正确，取消部分单位后文档一致。

#### KiCad 11 放置路径与能力边界

官方文档确认 11 支持原理图插件入口。`kipy` 文档中的 `place_symbol_from_library` 接收明确的坐标和图页，适用于坐标放置。原理图编辑器的原生放置工具具有跟随光标、旋转、镜像和点击落点能力。把插件选中的符号直接交给该工具仍需验证，不能以坐标插入和事后移动模拟取消语义。[插件开发文档](https://dev-docs.kicad.org/en/apis-and-binding/ipc-api/for-addon-developers/) · [Schematic API](https://docs.kicad.org/kicad-python/schematic.html#kipy.schematic.Schematic.place_symbol_from_library) · [原理图放置手册](https://docs.kicad.org/master/en/eeschema/eeschema.html#placing-symbols)

Windows M0 在 `11.0.0-rc1-260-g57c10c0b43` 验证了真实工具栏入口、焦点交还、根图页和子图页原生粘贴。在两个独立 KiCad 进程各自使用临时目录的条件下，两个工程也都通过复制、焦点交还和 `Ctrl+V` 落点验证。默认共享临时目录的双实例仍会在本构建中发生 IPC 端点冲突。原生交互候选命令返回 `AS_UNHANDLED`。版本、条件和证据见第 8 节。

| 顺序 | 路径 | 启用条件与行为 |
|------|------|----------------|
| 1 | 原生交互交接 | 目标 KiCad 11 与固定版本的 `kipy` 提供可验证的受支持接口。应用后将焦点还给原窗口，进入当前图页的原生放置。临时资产在工具完成前保持可读。 |
| 2 | 原生粘贴交接 | 指定 Windows RC 构建的根图页、单实例子图页及 IPC 端点隔离后的双实例子图页已实测通过。用户点击“复制待放置符号”，插件核对原窗口和图页实例后交还焦点，再由用户使用 KiCad 的“粘贴”进入预览与落点。若焦点交还失败或图页变化，提示用户确认目标后再操作。剪贴板使用系统共享的选区片段，包含顶层 `(lib_symbols …)` 和 `(symbol …)`。 |
| 3 | 项目库手动放置 | 项目库就绪后显示完整库标识，用户用 KiCad 原生符号选择器选取并放置。若库尚未刷新，按验证结果提示重新加载。 |

- 交互交接或粘贴开始前，准备已校验的项目符号及封装绑定。原生库匹配成功时优先复用其图形、引脚和封装。需要持久化料号专属字段时，使用确认过的实例字段能力，或基于已匹配资产生成项目级料号符号。KiCad 自带与用户源库保持只读。`Reference` 沿用源前缀和 KiCad 注释规则，`Footprint` 使用有效的 `库名:封装名`，源数据缺失的可选字段按缺失处理。
- 默认单件放置，同时只接受一次待放置交接。Host 回复只代表已接收交接或准备好资源。若当前版本无法观察落点或取消，插件提示“请在 KiCad 完成放置”，由画布反馈，待用户再次发起明确操作后才开始下一轮。Esc 和 Ctrl+Z 作用于原理图实例，已准备的可复用项目库可保留。
- 发布说明按版本列出命中的放置路径。依赖未公开的内部 action 名称、全局输入模拟、直接改写打开的 `.kicad_sch` 或先插入临时实例的方案均不作为发布路径。

### 4.8 配置、离线与日志

- **FR-CFG-01（P0）配置持久化**：跨平台用户数据目录存放配置（库档位、库路径列表、库优先级、缓存路径、匹配阈值/自动应用策略、3D 开关、语言、主题、网络代理/超时、日志级别）；带 schema 版本与迁移逻辑。
  - 验收：重启后设置保留；旧版本配置可迁移；损坏配置回退默认值并提示。
- **FR-CFG-02（P0）KiCad 库路径探测**：自动探测各平台 KiCad 9、10、11 的默认库路径，允许用户增删或覆盖，并提示缺失路径。
  - 验收：Windows/macOS/Linux 常见安装路径均可识别（可配合 KiCad 环境变量/配置文件）。
- **FR-CFG-03（P0）目录与文件权限**：所有写操作限定在项目目录（用户确认）与用户数据目录；对路径做规范化与白名单校验，拒绝 `..`/非法字符；文件名清理/截断规则明确。
  - 验收：构造恶意 LCSC 编号/封装名/文件名不会越界写入；只读目录报错可读。
- **FR-CFG-04（P1）网络配置**：支持系统代理或手动代理、可配置超时/重试次数；对第三方请求设置清晰 UA 与限速（遵循 `API.md` 第 1.3 节）。
  - 验收：代理开启/关闭下请求行为符合设置；限流不会导致 UI 卡死。
- **FR-CFG-05（P1）偏好/映射导入导出**：匹配偏好、映射规则可导出 JSON 文件并导入（带冲突策略：覆盖/跳过/合并），便于多机迁移。
  - 验收：导出再导入结果一致；版本不兼容时给出版本错误提示。
- **FR-OFF-01（P0）离线模式**：无网络或用户选择离线时，清晰标识各功能可用性；本地搜索、已缓存详情、已下载/已生成资产可用；在线接口自动禁用或排队重试；恢复网络后可手动/自动刷新。
  - 验收：断网启动不崩溃；在线按钮有合理禁用/重试提示；详情标明缓存时间。
- **FR-LOG-01（P0）分层日志**：Python 宿主、bridge、Rust UI、KiCad IPC 调用、网络请求分别记录（时间戳、会话 id、LCSC 编号、请求 id、耗时、结果/错误码）；本地按大小轮转存储，默认不含敏感设计文件内容；不默认上传遥测。
  - 验收：用户可从设置中打开日志目录/导出诊断包；诊断包包含版本、OS、KiCad 版本、插件版本、最近错误与日志（脱敏）。
- **FR-LOG-02（P0）错误码与用户提示**：统一错误码（插件启动、连接、协议不匹配、网络、限流、数据库、匹配低置信度、资产转换、文件权限、KiCad busy 等），用户可见文案包含“发生了什么 + 下一步操作”，日志保留技术细节。
  - 验收：关键错误场景均有非空、可执行的用户提示与日志定位信息。
- **FR-LOG-03（P1）诊断/健康检查**：设置页提供“运行环境自检”：KiCad 连接、socket/token、GPU/渲染、库路径、数据库可读性、磁盘空间、网络可达性。
  - 验收：自检结果逐项显示通过/失败与修复建议。

---

## 5. 非功能需求（NFR）

### 5.1 性能

| 项 | 指标（建议） |
|----|--------------|
| Rust UI 冷启动到可交互 | ≤ 1.5 s（本机；不含数据库首次下载） |
| 已打开 UI 再次唤起（单实例） | ≤ 300 ms |
| 本地库搜索 P95（100 万级） | ≤ 200 ms |
| 详情接口在线拉取（网络正常） | P95 ≤ 2 s；超时 10 s 可取消 |
| 资产匹配（单 LCSC，含封装几何） | ≤ 300 ms（KiCad 索引已缓存） |
| 资产转换（Symbol/Footprint） | 单资产 ≤ 1 s |
| 内存占用（UI 空闲） | ≤ 250 MB；关闭后完全释放 |
| 大列表滚动 | 10 万级结果虚拟滚动保持 60 fps 目标（至少无明显卡顿） |

### 5.2 兼容性

- 操作系统：Windows 10/11 x64（优先，KiCad 主要用户群）、macOS 12+（Intel/Apple Silicon，Universal 或双包）、Linux x64（glibc 基线在 M0 确定）。
- KiCad：9.0.x、10.0.x 和 11.0.x 为 P0 验证目标。当前可用的 11.0.0-rc1 用于 M0，发布前对实际声明支持的构建回归。按编辑器及实测 capability 启用动作，版本号用于兼容判断。
- 高 DPI（100%~200% 缩放）下 egui 窗口与字体清晰可用；浅色/深色主题可读。
- KiCad 默认 Python 版本/venv 由 KiCad 管理；`requirements.txt` 固定兼容版本。

### 5.3 可靠性与可恢复性

- 进程隔离：Rust UI 崩溃/被杀不影响 KiCad；Python 宿主异常退出时 KiCad 不崩溃，下次启动可恢复。
- 写入原子性：数据库/配置/库文件/库表均采用“临时文件 + fsync + rename”策略；关键修改前备份。
- 断点与幂等：数据库分块下载可续传；重复应用同一元件不产生重复资产/重复库表项。
- 网络容错：遵守 `API.md` 的分级退避与熔断；单请求超时/取消；避免 UI 线程阻塞。
- 数据校验：外部响应（JSON/protobuf/文件）严格校验与大小上限；解析失败不 panic（Rust 错误处理 + Python 异常捕获）。

### 5.4 安全性

- 不信任下载内容：限制下载大小（PDF/图片/3D 文件/数据库分块/zip 解压），校验魔数；zip 解压防 Zip Slip 与解压炸弹（限制条目与总解压大小）；禁止执行下载文件。
- 本地 bridge socket：仅绑定用户私有目录/命名管道（权限 0600 或等价），握手校验随机 session token；不接受外部网络连接；protobuf 帧长度上限与超时；限制并发连接。
- 不存储任何 KiCad/LCSC 账号凭证；不将用户板卡/原理图内容发送到第三方，仅发送 LCSC 编号/搜索词到 JLC/LCSC/EasyEDA。
- 依赖供应链：锁定 Rust `Cargo.lock` 与 Python 依赖版本；CI 做审计（`cargo audit` / `pip-audit`）与跨平台构建。

### 5.5 隐私与合规

- 默认无遥测/无分析上报；日志与诊断包仅本地保存，由用户主动导出。
- 明确展示第三方数据来源与版权/许可声明：KiCad 官方库（CC-BY-SA 4.0 及 KiCad 例外条款）、EasyEDA/JLC/LCSC 数据归其各自权利人所有；插件不将 LCSC/EasyEDA 数据打包进安装包分发，仅在用户操作时按需拉取与转换，是否随工程再分发由用户自行判断并在文档说明。
- 插件自身开源协议在项目启动时确定（建议与 KiCad 生态兼容的 GPL-3.0-or-later 或 MIT/Apache-2.0，需法律/团队确认）。

### 5.6 可维护性与可测试性

- Rust workspace 分 crate（UI、domain/matching、catalog/db、api-client、assets-convert、bridge-proto）；禁止 UI 层直接做 IO/网络。
- 协议（`bridge.proto`）版本化：字段号不复用、只做向后兼容增删、握手校验 `protocol_version` 与最小支持版本。
- 离线测试夹具：复用 `API.md` 中的响应样例与 EasyEDA 夹具（C25804 等）；匹配/转换/协议均有单测与黄金文件测试。
- 所有网络请求可注入 mock；UI 逻辑与 domain 解耦，支持无 KiCad 环境启动（dev 模式）。

---

## 6. 技术架构设计

### 6.1 进程与组件拓扑

```text
┌────────────────────────────────────────────────────────────┐
│ KiCad PCB Editor / KiCad 11 Schematic Editor（GUI 主线程）  │
│   IPC API Server：Protobuf over NNG（Unix socket / NamedPipe）│
│   env: KICAD_API_SOCKET / KICAD_API_TOKEN                  │
└───────────────▲────────────────────────────────────────────┘
                │ kipy（官方 kicad-python，单连接，GUI 同步调用）
┌───────────────┴────────────────────────────────────────────┐
│ Python Host（KiCad 托管的插件 venv，入口 bridge.py）          │
│  ├─ wx.App + wx.Dialog（生命周期锚 / 启动错误提示）            │
│  ├─ KiCadBridge：连接 kipy、能力探测、RPC 执行、超时/重试      │
│  ├─ 启动/监控 Rust UI 子进程                                  │
│  └─ Bridge Server：本地 socket，Protobuf 帧协议（Host ↔ Rust） │
└───────────────▲────────────────────────────────────────────┘
                │ 长度前缀 Protobuf（UDS / Windows 命名管道；session token）
┌───────────────┴────────────────────────────────────────────┐
│ Rust UI 进程（egui/eframe，唯一产品主界面）                    │
│  ├─ UI：搜索/筛选/详情/匹配确认/设置                          │
│  ├─ Catalog/DB：rusqlite + FTS5（本地元件库、缓存、偏好）       │
│  ├─ API Client：reqwest 访问 JLCPCB / LCSC / EasyEDA          │
│  ├─ Matching Engine：KiCad 库索引、符号/封装/3D 匹配           │
│  └─ Asset Converter：EasyEDA → .kicad_sym/.kicad_mod/3D       │
└───────────────┬────────────────────────────────────────────┘
                │ HTTPS（仅 LCSC 编号/搜索词/资源请求）
  JLCPCB / LCSC / EasyEDA API
```

### 6.2 职责边界（必须遵守）

| 组件 | 负责 | 不负责 |
|------|------|--------|
| Python Host | `plugin.json` 入口、`KICAD_API_SOCKET`/`TOKEN` 读取、kipy 连接、KiCad 能力探测、IPC RPC 执行、wx.App/Dialog 生命周期、启动/监控 Rust 进程、本地 bridge server | 业务逻辑、UI 渲染、元件数据库、网络请求、资产转换 |
| Rust UI 进程 | 全部产品 UI、本地库/缓存、在线 API、匹配引擎、资产生成与校验、偏好、设置、日志 | 直接访问 KiCad IPC socket（统一经 Host 代理） |
| KiCad | 提供 IPC、持有工程/板卡/库表状态、执行修改与撤销 | 不感知插件内部协议与 UI 实现 |

设计理由：kipy 已是官方维护的 KiCad 协议客户端，Host 作为唯一连接者符合 KiCad “不要多连接”的建议，并集中处理 token、重启、超时、能力探测；Rust 专注高体验 UI 与计算密集/IO 密集任务。

> **备选方案（记录在案，不在本期默认范围）**：`plugin.json` 支持 `runtime.type: "exec"`，由 KiCad 直接启动 Rust 可执行文件，Rust 自行用 NNG + KiCad protobuf 连接（需自行维护官方 proto/协议），可去掉 Python/wx/venv 层。若 M0 发现 KiCad 的 Python venv 首次加载过慢或 wx 打包限制严重，可重新评估。

### 6.3 插件清单与依赖示例

`plugin.json`（示例，字段以目标 KiCad 版本的 schema 为准）：

```json
{
  "$schema": "https://go.kicad.org/api/schemas/v1",
  "identifier": "com.example.lcsc-picker",
  "name": "LCSC Component Picker",
  "description": "LCSC/JLC component picker with KiCad-first asset matching",
  "version": "0.1.0",
  "author": {
    "name": "Your Team",
    "contact": { "web": "https://example.com" }
  },
  "license": "GPL-3.0-or-later",
  "runtime": {
    "type": "python",
    "min_version": "3.10"
  },
  "actions": [
    {
      "identifier": "open-picker",
      "name": "LCSC Component Picker",
      "description": "Open the LCSC component selector",
      "entrypoint": "bridge.py",
      "scopes": ["pcb"],
      "show-button": true,
      "icons-light": ["resources/icon-24.png"],
      "icons-dark": ["resources/icon-24-dark.png"]
    }
  ]
}
```

`requirements.txt`（示意，版本在 M0 后固定）：

```text
kicad-python==<pinned>
wxPython==<pinned>
protobuf==<pinned>
```

> 上例是 PCB action。KiCad 11 增加独立 `open-schematic-picker` action，scope 为 `schematic`。宿主可通过独立的轻量入口脚本传入编辑器类型，M0 验证同一清单在 9/10 忽略原理图 action 的行为，必要时按版本分发清单。入口由 KiCad 托管的 Python 环境启动，资源路径以脚本目录解析。[插件清单文档](https://dev-docs.kicad.org/en/apis-and-binding/ipc-api/for-addon-developers/)

### 6.4 通信协议设计

#### A. KiCad ↔ Python Host（官方协议）

- 使用 `kipy.KiCad(socket_path=os.environ["KICAD_API_SOCKET"], kicad_token=os.environ.get("KICAD_API_TOKEN"))`；不自行拼装 KiCad protobuf。
- **单连接**；调用只在后台工作线程执行，wx 主线程只跑事件循环与调度，避免阻塞。
- KiCad GUI 事件同步，可能因用户模态操作/忙碌而超时：每次调用带超时（如 2s 基础可配置），超时重试有限次，向 UI 推送“KiCad 忙”事件并允许取消。
- 启动时探测 KiCad 版本、编辑器和能力，使用注入的 socket/token 连接发起动作的实例。`AS_TOKEN_MISMATCH` 使插件动作停止并提示端点冲突或实例失效，禁止清空 token、重试默认端点、切换到其他工程或继续复制。文档切换后重新获取上下文，token 变化使旧会话失效。KiCad IPC 回复和 Host 推送是不同通道，Host 事件只能基于实际可观察状态发出。
- 实现文件：`bridge.py` + `kicad_bridge/` 小包（连接、能力、RPC 分发、错误映射）。

#### B. Python Host ↔ Rust UI（自定义 `bridge.proto`）

- 传输：Unix domain socket（macOS/Linux）或 Windows 命名管道，位于用户私有运行时目录；socket 路径与一次性的 `session_token` 由 Host 生成并通过子进程参数/环境变量传给 Rust（同时通过握手校验）。
- 帧格式：4 字节大端长度 + Protobuf 二进制消息；单帧大小上限（如 8 MB）+ 读超时；不监听 TCP 端口（避免本机其他用户/进程接入）。
- 握手：Rust 启动后首帧 `Handshake{protocol_version, client_version, session_token, capabilities}` → Host 回 `HandshakeAck{host_version, kicad_version, capabilities, min_supported_version}`；不兼容时 Host 终止子进程并记录错误码。
- 请求/响应均带 `request_id`、`trace_id`；支持 `Cancel{request_id}`；Host 主动事件（`KiCadBusy`、`TokenChanged`、`BoardChanged`、`ShutdownRequested`）。
- 概念 IDL（字段在实现阶段细化，仅用于对齐契约）：

```proto
syntax = "proto3";
package lcscpicker.bridge.v1;

service Bridge {
  rpc Handshake(HandshakeRequest) returns (HandshakeResponse);
  rpc GetKiCadContext(GetContextRequest) returns (GetContextResponse);
  rpc AddFootprint(AddFootprintRequest) returns (OperationResult);
  rpc UpdateFootprints(UpdateFootprintsRequest) returns (OperationResult);
  rpc ReplaceFootprint(ReplaceFootprintRequest) returns (OperationResult);
  rpc SyncProjectLibraries(SyncLibrariesRequest) returns (OperationResult);
  rpc Ping(PingRequest) returns (PingResponse);
}

message Error {
  string code = 1;          // E_xxx
  string message = 2;       // 技术信息
  string user_message_key = 3;
  string details_json = 4;
  bool retryable = 5;
}
message OperationResult {
  string request_id = 1;
  bool ok = 2;
  Error error = 3;
  repeated string affected_ids = 4;   // 例如 footprint uuid / 库表项
  string payload_json = 5;
}
// GetContextResponse: kicad_version, project_path, board_path, board_dirty,
//   selected_footprints[], library_paths, capabilities{ipc_actions...}
// AddFootprintRequest: footprint_lib_path, footprint_name, lcsc, fields_json,
//   reference, value, placement{hint|interactive}, commit_group
```

- 初始版本 RPC 清单（按 capability 返回 `E_UNSUPPORTED`，UI 据此禁用/降级）：

| RPC | 方向 | 说明 | 版本和能力 |
|-----|------|------|-----------|
| `Handshake` | Rust→Host | 协议/版本/能力协商 | 必须 |
| `GetKiCadContext` | Rust→Host | 版本、编辑器类型、项目、文档、目标图页或选中封装、库路径、能力位图 | 必须，按编辑器填充 |
| `AddFootprint` | Rust→Host | 放置新 footprint 并写字段 | 需 M0 验证 kipy 能力 |
| `UpdateFootprints` | Rust→Host | 批量更新选中 footprints 字段 | 需 M0 验证 |
| `ReplaceFootprint` | Rust→Host | 为已有 footprint 改绑封装（高警告） | 若不可安全实现则禁用 |
| `SyncProjectLibraries` | Rust→Host | 原子维护项目级 sym/fp-lib-table（或由 Rust 改文件 + Host 仅提供项目路径与通知） | 注意 KiCad 内存中的库表可能需重启/刷新，需验证 |
| `BeginSchematicPlacement` | Rust→Host | 提交已校验的符号、库标识、请求 ID、文档和图页标识，返回实际可用的交接路径及状态 | 自定义桥接动作，限 KiCad 11 原理图。由 M0 验证底层交接能力，响应不代表实例已落点 |
| `Ping` / `Cancel` / 事件推送 | 双向 | 保活/取消/状态 | 必须 |

> M0 选择唯一的项目库与库表写入者。默认候选是 Rust 执行原子写入与备份，Host 提供上下文、通知 KiCad 并报告占用。若 KiCad 11 使用受支持的库管理 API，相关目标文件仍须由同一条路径写入。记录 9/10/11 分编辑器刷新行为。

### 6.5 生命周期状态机与错误码

```text
[KiCad 启动插件]
   → 读取 KICAD_API_SOCKET/TOKEN（缺失→E_SOCKET_MISSING，开发模式可覆盖）
   → 创建 wx.App（必需在主线程）
   → 连接 kipy（失败→E_API_DISABLED/E_KICAD_BUSY，展示启动错误对话框）
   → 检测 KiCad 版本/能力（过旧→E_UNSUPPORTED_KICAD）
   → 创建 bridge socket + session_token
   → spawn Rust UI（失败→E_RUST_SPAWN_FAILED）
   → 握手超时/失败（→E_PROTO_MISMATCH / E_HANDSHAKE_TIMEOUT，杀子进程并退出）
   → 运行：wx 主循环 + bridge 事件循环 + IPC 工作线程
   → 退出：Rust 发关闭/用户关窗 → Host 通知并等待最多 N 秒 → 必要时终止子进程
        → 关闭 socket、断开 kipy、wx.App 退出（→E_CLEANUP_TIMEOUT 记日志）
```

错误码前缀建议：`E_ENV_*`（环境/入口）、`E_IPC_*`（连接/KiCad API/超时/能力）、`E_PROTO_*`（握手/编解码）、`E_NET_*`（网络/限流/响应）、`E_DB_*`（库/缓存/迁移）、`E_MATCH_*`（低置信度/冲突）、`E_ASSET_*`（转换/校验/写入）、`E_CONFIG_*`、`E_PERM_*`、`E_INTERNAL_*`。每个错误必须含 `code`、技术 `message`、`retryable`、用户文案 key。

### 6.6 参考目录结构

```text
# 1) 插件安装包（位于 KiCad plugins 目录）
lcsc-picker/
├─ plugin.json
├─ requirements.txt
├─ bridge.py                    # 入口脚本：env、kipy、wx.App/Dialog、bridge server
├─ kicad_bridge/                # Python 宿主内部模块
├─ proto/bridge.proto
├─ proto/gen/py/                # 生成的 Python stub（注：Host 侧可按需只做 framing/转发）
├─ bin/
│  ├─ win-x64/lcsc-picker-ui.exe
│  ├─ linux-x64/lcsc-picker-ui
│  └─ macos-<arch>/lcsc-picker-ui
├─ resources/                   # 图标等
└─ README / LICENSE / THIRD_PARTY_NOTICES

# 2) 用户数据目录（跨平台 app data）
<app_data>/lcsc-picker/
├─ config.json
├─ catalog.db                   # 下载的 FTS5 元件库（可多个档位）
├─ detail-cache.db              # 详情/封装/符号文档缓存（TTL + 大小上限）
├─ mappings.db                  # 匹配偏好/手动绑定
├─ logs/
├─ image-cache/ ; datasheets/   # 可配置
└─ diagnostics/

# 3) 项目内生成物（默认，可配置为用户库目录）
<project>/lcsc-picker/
├─ symbols/lcsc-picker.kicad_sym
├─ footprints/lcsc-picker.pretty/*.kicad_mod
├─ 3d/*.step | *.wrl
├─ datasheets/*.pdf
├─ metadata/<lcsc>.json         # 来源、时间、生成器版本、许可声明
└─ backups/                     # 库/库表修改前备份
```

> 是否直接修改项目根目录的 `sym-lib-table`/`fp-lib-table`，还是要求用户把 `lcsc-picker/` 作为独立库目录加入工程，需在 M0 验证 KiCad 刷新行为后确定（见 D6）。

### 6.7 匹配与回滚流水线（详细）

```text
选中 LCSC 元件（本地记录 + 在线详情）
        │
        ├─ 1. 规范化：LCSC 编号、封装名、型号、品类（阻容感/二极管/IC/连接器…）
        ├─ 2. 获取 EasyEDA 器件：接口 6 searchByCodes → footprint.uuid / Symbol uuid / display_title
        │      （网络失败→仅用本地数据匹配，标记 JLC 不可用）
        ├─ 3. 并行（各项独立）：
        │      Symbol  : KiCad 符号索引候选 → 引脚集合/名称/电气类型/位号/品类评分 → 阈值判定
        │      Footprint: 封装别名映射候选 → 用 EasyEDA PAD 几何与 KiCad pads 做配对/对齐/编号检查 → 阈值判定
        │      3D Model : 按选定 footprint 名/路径/别名表查模型 → 命中 or 回滚 or MISSING
        ├─ 4. 每项结果：高置信度自动采用；中/低置信度/硬冲突→用户确认；全部结果进确认页
        └─ 5. 未命中项回滚：接口 7 取文档 → 转换器生成 .kicad_sym/.kicad_mod/3D →
               自检 → 写入项目/用户库 + 元数据 → 库表维护 → 标记来源 JLC_FALLBACK
```

评分与阈值（建议初始值，基于 M1 基准集校准；设置中可调但要标“专家选项”）：

| 资产 | 硬约束（违反即拒绝自动匹配） | 打分因子（示意权重） | 自动采用阈值 |
|------|------------------------------|----------------------|--------------|
| Symbol | 引脚编号集合/数量不一致且未确认；多单元/电源引脚异常 | 引脚编号匹配 0.4 + 引脚名匹配 0.25 + 电气类型/方向 0.1 + 位号前缀/品类 0.15 + 名称/封装关联 0.1 | ≥ 0.85 且无冲突 |
| Footprint | 焊盘编号集合/数量不一致；通孔/SMD 类型不符；极性/一脚标识冲突 | 封装名规范化/别名 0.25 + 焊盘编号 0.2 + 几何对齐残差 0.35 + 外形/ courtyard/3D 兼容 0.1 + 引脚数 0.1 | ≥ 0.85 且无冲突 |
| 3D Model | 封装名/模型映射不存在；模型加载失败 | footprint 名精确/映射 0.7 + 封装尺寸/路径兼容 0.3 | 命中即采用（只读引用） |

- 置信度分级建议：high ≥ 0.85；medium 0.60–0.85（必须确认）；low < 0.60（建议回滚 JLC 或手动选择）。硬约束冲突直接判为不可自动采用。
- 失败原因可解释：例如“焊盘数 5 vs 6”“引脚编号 A1/B1 缺失”“极性标识相反”。
- 每次匹配记录引擎版本、KiCad 库索引摘要（库版本/哈希）、结果到本地诊断日志，便于回溯。

### 6.8 数据/缓存设计（Rust 侧）

| 存储 | 内容 | 关键策略 |
|------|------|----------|
| `catalog.db` | 预构建 FTS5 元件库（接口 9 原样使用） | 只读查询；更新时下载新文件校验后替换；支持多档位文件并存 |
| `detail-cache.db` | 接口 4 详情 JSON、接口 6/7 响应、封装/符号文档 | 详情 TTL（建议 24h，可配置）；封装/符号文档按 uuid+版本缓存；LRU 清理 |
| `mappings.db` | `(lcsc, asset_type, target_lib, target_asset)` 偏好与手动绑定、最近使用/收藏 | 记录库指纹；目标缺失时回退自动匹配并提示 |
| `config.json` | 设置 | schema 版本 + 迁移；原子写入 |
| 文件缓存 | 图片、数据手册、3D 模型 | 大小上限、魔数校验、路径白名单 |

- SQLite 使用 WAL 模式与 busy timeout；所有写操作事务化。
- 用户数据目录按平台约定：Windows `%LOCALAPPDATA%`（或 `%APPDATA%`，二选一并在文档写明）、macOS `~/Library/Application Support/`、Linux `$XDG_DATA_HOME` / `~/.local/share/`。

---

## 7. 验收标准与测试计划

### 7.1 验收门禁（v1 发布前必须通过）

1. **入口与生命周期**：目标平台上的 9/10 PCB 入口、11 PCB 和原理图入口均通过干净安装和退出测试。API 未启用、socket 缺失或 Rust 二进制缺失有可执行提示。
2. **选型主流程**：离线库搜索/筛选/详情/安装；在线详情刷新与缓存；断网降级；首次数据库下载/断点续传。
3. **匹配正确性**：基准集覆盖至少 8 类器件（电阻、电容、电感、二极管、三极管/MOSFET、IC（SOIC/QFN）、连接器、晶振），每类含正例与反例；**高置信度误匹配数 = 0**；中/低置信度必须停留在确认页。
4. **回滚转换**：基准集中生成的 `.kicad_sym` 和 `.kicad_mod` 在目标 KiCad 9、10、11 中可打开且通过几何检验。3D 缺失时可继续，来源元数据可追溯。
5. **KiCad 动作**：按 M0 冻结的 capability 清单逐项通过：放置 footprint、更新选中 footprint 字段、撤销、多选批量、替换封装（若启用）；失败/取消不污染工程；不修改 KiCad 安装目录。
6. **安全与健壮**：恶意文件名/路径、畸形 JSON/文档、超时/限流、数据库损坏、KiCad 忙模态等异常用例均安全处理。
7. **性能**：满足第 5.1 节指标（或经评审调整后的指标）。
8. **文档**：安装、使用和第三方数据声明齐全。按版本列出 KiCad 11 原理图可用的交接路径、9/10 手动放置步骤与 3D 限制。
9. **KiCad 11 原理图放置**：在目标版本验证插件入口、当前图页与焦点交接、光标预览、落点、字段和封装绑定、Esc、撤销、保存重开与选型状态保留。原生自动交接无法通过时，发布标注实际通过的粘贴或项目库路径，并明确额外操作。至少一次实机演示完整放置流程，记录操作次数及所使用的路径。

### 7.2 测试层级

| 层级 | 范围 | 方式 |
|------|------|------|
| Rust 单元测试 | 规范化、FTS 查询、评分、焊盘对齐、单位换算、S-expr 序列化、proto 编解码 | `cargo test`，数据全部来自离线夹具 |
| 转换黄金测试 | EasyEDA 样例（C25804 等）生成预期的 `.kicad_sym` 和 `.kicad_mod`，比较结构、焊盘数量、坐标和尺寸 | 夹具回放和容差断言 |
| Python Host 测试 | 握手、RPC 转发与错误映射、子进程监管、wx 生命周期（可用 headless mock wx/kipy） | pytest + mock kipy/wx |
| 协议测试 | Host↔Rust 跨语言互操作（protobuf 兼容、版本不匹配、超大帧、断连） | 集成测试脚本 |
| E2E（人工 + 可脚本化） | 按发布平台和版本矩阵验证入口、选型、匹配、回源、放置、撤销、重启、离线和无 API 权限。11 增加原理图交接专项。 | 测试用例清单和录屏或日志证据 |
| 基准回归 | 匹配精度/误匹配/耗时 | 随 CI 运行，作为发布门禁 |

### 7.3 测试矩阵（核心维度）

- 平台：Windows 11（主）、Linux（Ubuntu LTS，主）、macOS（至少 1 个版本，次优先，视团队资源）。
- KiCad：9.0.x、10.0.x 的 PCB 和入库引导，11.0.x 的 PCB、原理图入口及实际支持的放置路径。M0 记录 RC 与 `kipy` 精确版本，M3 核对发布宣称所覆盖的版本和平台。
- 场景：首次安装/已缓存、在线/离线/限流/超时、KiCad 忙/重启、数据库缺失/损坏、项目已保存/未保存/只读、单选/多选 footprint、无选中、已有 LCSC 字段/无字段、低置信度/回滚/手动改绑。
- 资产：阻容感、SOT-23、SOIC-8、QFN、连接器（多焊盘/通孔）、带 3D/无 3D。
- 11 原理图：根图页与重复层次图页、同项目 PCB 和原理图同时打开、并行项目、放置期间切换图页、离线已缓存器件、旋转和镜像、首点前 Esc、落点后撤销、保存关闭再打开、必要时降级到粘贴或项目库。

---

## 8. M0–M3 开发计划

### M0 · 技术验证与需求冻结

**依赖**为 KiCad 9.0.x、10.0.x 和 11.0.0-rc1 测试环境，可重复使用的项目副本，层次图页、封装和第三方响应样例。离线夹具与匹配基准可并行准备。

| 任务 | 验收标准 |
|------|----------|
| 验证双编辑器入口、Python 环境、wx 宿主、Rust UI、本地桥与焦点 | 记录各版本 schema、清单分发方式和 `kipy` 版本。11 两个编辑器及并行实例均连到正确宿主。只显示一个产品窗口，关闭后 2 秒内回收。 |
| 验证 9、10、11 的 PCB 操作和 11 的原理图交接 | 按版本/平台/编辑器记录上下文、放置、字段、撤销、取消、替换以及库刷新。11 对原生交互、粘贴和项目库分别记录可用性及实测步骤，确定默认路径与最低支持版本。 |
| 验证项目库表和访问控制 | 确定唯一写入者、原子更新与刷新方式。验证项目库在 9/10 和 11 的原理图中可手动查找、落点及保留字段，覆盖未保存、只读与运行中占用。 |
| 验证目录数据、转换与 3D | 确认接口 9 的字段与版本识别，实测同分块数更新的处理。形成首批转换支持矩阵，给出 3D 可行路径或缺失策略。 |

**退出条件**为能力矩阵、清单和依赖基线、放置路径、目录和库表写入约定、转换支持矩阵及冻结的发布门禁。未通过的能力须给出可实测的替代路径或发布限制。

#### M0 实测与版本能力矩阵

2026-12-18，Windows x64，系统构建 `10.0.26200.0`。使用隔离配置、空白 `M0Target` 和两页层次工程 `M0Hierarchy`。KiCad 11 的完整版本由正在运行的编辑器通过 `GetVersion` 返回。KiCad 10 本轮仅查询二进制版本。

| KiCad 版本 | 原理图上下文与入口 | 从已知符号直接进入光标放置 | 原生粘贴、点击落点、Esc、撤销 |
|------------|----------------------|------------------------------|---------------------------------|
| `11.0.0-rc1-260-g57c10c0b43`（`eeschema.exe` 文件版本 `11.0.0.57010`） | **单实例通过，双实例独立端点通过，双实例默认端点失败。** 真实 `schematic` 工具栏入口使用托管 Python venv 与注入的 socket/token。默认双实例收到同一端点，后启动的 B 返回 token 不匹配。独立端点下，两个选择器均回到各自启动时的 HWND/PID 和图页实例。 | 运行中的编辑器对 `kiapi.schematic.commands.InteractivePlaceSymbol` 返回 `AS_UNHANDLED`。该候选未进入光标模式，根图页回读仍为 0 个符号。 | **单实例根/子图页和独立端点下双实例子图页通过。** 单实例 Esc → 0、落点 → 1、撤销 → 0。双实例 A/B 分别落下 `10k-M0-A` / `10k-M0-B`，各工程根页为 0，两份网表分别归属 `/M0ChildA/` 和 `/M0ChildB/`。 |
| `10.0.9`（Windows x64） | `kicad-cli version` 已确认。9/10 原理图插件入口不在官方支持范围，未做 GUI 与 IPC 回归。 | 未测试。 | 未测试。 |
| `9.0.x` | 本轮未核对安装构建，文档中的 PCB 入口和原理图手动引导仍待实测。 | 未测试。 | 未测试。 |

- 本轮探针使用 PyPI `kicad-python==0.9.3`。在同一隔离依赖中，基础 IPC 可用，但导入 `kipy.schematic.Schematic` 时提示 `kipy.common_types` 缺少 `PageSettings`。原理图的上下文和对象计数通过该包的底层消息接口读取。M0 后续须验证与目标构建配套的绑定版本，再冻结依赖。[PyPI 发布版本](https://pypi.org/project/kicad-python/0.9.3/)
- 标签源码注册了 `PlaceSymbolFromLibrary`，公开客户端方法要求 `position`。它可作为坐标操作的独立对照，本轮未调用。上述 `AS_UNHANDLED` 的范围限于本机构建和所测的交互命令。[KiCad RC1 原理图处理器](https://github.com/KiCad/kicad-source-mirror/blob/11.0.0-rc1/eeschema/api/api_handler_sch.cpp) · [Schematic API](https://docs.kicad.org/kicad-python/schematic.html#kipy.schematic.Schematic.place_symbol_from_library)
- 首版辅助选择器把完整 `.kicad_sch` 文档写入剪贴板，用户实测画布回退为普通文本。KiCad 的粘贴解析按选区片段读取，完整图纸头部不适用于该入口。修正时用本机 KiCad 将样本归一化为文件格式 `20261130`，再提取唯一的顶层 `lib_symbols` 和符号实例，作为剪贴板文本使用。退出选择器后须把输入焦点交回画布。[KiCad 粘贴解析与文本回退](https://docs.kicad.org/doxygen/sch__editor__control_8cpp_source.html) · [KiCad 选区序列化](https://docs.kicad.org/doxygen/sch__io__kicad__sexpr_8cpp_source.html)
- 点击时电阻从预览位置移动到指定落点，KiCad 自动将 `R?` 编为 `R1`。落点快照中的 `Value`、`LCSC`、`MPN`、`Manufacturer`、`Datasheet`、`Description` 及 `Footprint` 与样本一致。KiCad CLI 重新读取该快照，导出的网表保留 `C25804` 与 `Resistor_SMD:R_0603_1608Metric`。证据文件为 `M0ClipboardFragment.txt`、`M0AfterEscape.kicad_sch`、`M0AfterClick.kicad_sch` 和 `M0AfterUndo.kicad_sch`。
- 子图页使用 `com.lcscpicker.m0probe` 的 `open-m0-selector` action，运行于 KiCad 托管的 Python 3.14.7 venv。探针用 Tk 作为最小选择器，复核 `GetOpenDocuments` 返回的项目目录和有序图页 UUID，再写入剪贴板并请求 `SetForegroundWindow`。复制后独立回读前台 HWND/PID 及图页 UUID，确认返回启动时的窗口和 `/M0Child/`。随后直接按 `Ctrl+V` 即进入放置，中间无需另点画布来取得焦点。探针未替用户触发粘贴。[KiCad 插件入口文档](https://dev-docs.kicad.org/en/apis-and-binding/ipc-api/for-addon-developers/) · [Win32 前台窗口切换](https://learn.microsoft.com/en-us/windows/desktop/api/winuser/nf-winuser-setforegroundwindow)
- 子图页证据包含 `hierarchy/toolbar-focus.jsonl` 和 `hierarchy/evidence/{baseline,after-esc,after-click,after-undo}` 下两份 `.kicad_sch`。Esc、落点及撤销后的根图页文件 SHA-256 一致。落点时保存的实例路径末尾为 `20436289-001a-4b86-be4f-c90b25cc5fc3`。`after-click/hierarchy.net` 中 `R1` 的 `sheetpath` 为 `/M0Child/`。保存文件保留 LCSC、MPN、制造商、数据手册、描述、值和封装引用。
- 层次测试覆盖各工程的普通子图页。重复引用同一子图文件的实例区分、复制后用户切换图页、旋转与镜像、正式 wx/Rust 宿主和其他版本与平台仍待回归。原生交互 IPC 的结论仍限于所测试的构建与命令。

##### 2026-12-19 补测 · KiCad 11 坐标放置

| 构建与入口 | 测得能力 | 限制 |
|---|---|---|
| Windows 11.0.0-rc1-260-g57c10c0b43，`kicad-cli api-server` | 使用开发版绑定、真实元件库和独立临时工程。根图页与普通子图页均可按坐标放置 C25804、C14663。强制失败撤回后符号数为零，重复坐标被拒绝，保存并重开后字段一致。双元件网表的两条 sheetpath 都为 `/Child/`。 | 仅用于已核实的两个映射。当前接口要求毫米坐标。前述交互工具的 AS_UNHANDLED 结论仍有效。 |
| egui 确认框 → Python → KiCad 11 | 全量目录检索 C14663，测试框架触发实际确认按钮，KiCad 在子图页 (127, 76.2) mm 保存并回读 C1。 | 坐标模式通过模拟活动图页切换验证拒绝。 |
| Windows 中文 KiCad 11.0.0-rc1-260-g57c10c0b43，M2 真实原理图工具栏 | 子图页 /Child/ 选用 C25804 后自动返回并进入原生粘贴。Esc 后 0 个符号。R 旋转后单击得到 R1 (100.33, 76.2) mm、90°。直接单击得到 (133.35, 86.36) mm、0°。两次均可单步撤销，根页不变。 | RunAction 返回无处理器，通过 Windows 原理图窗口菜单交接。依赖系统剪贴板。一次额外复测未观察到预览，未确定原因，后续复测成功。[详见证据](docs/m2-cursor/README.md)。重复层次实例与双开尚待新入口回归。 |

实测同一提交内先 `PlaceSymbolFromLibrary` 再 `UpdateItems` 返回 `ISC_NONEXISTENT`。现先读取原生实例并丢弃草稿，再将完整字段随 `CreateItems` 一起提交。宿主只使用启动时注入的端点和 token，提交前复核工程与有序图页 UUID。选择器通过子进程管道返回一次性 JSON，尚未接入完整 Protobuf 宿主协议。工具栏路径不自动保存。操作步骤见[测试记录](MANUAL_TEST_M1.md#13-kicad-11-原理图坐标放置)。

##### Windows 双实例端点冲突复现与回归

两个测试工程 `M0ProjectA`、`M0ProjectB` 使用不同的工程目录、配置目录、窗口、进程及根/子图页 UUID。两组实验均从各自子图页的真实工具栏启动同一探针，并显式使用各自收到的 `KICAD_API_SOCKET` 与 `KICAD_API_TOKEN`。诊断记录端点与 HWND/PID，仅记录 token 是否存在。

| 启动条件 | IPC 与焦点实测 | 对两个工程的影响 |
|----------|----------------|------------------|
| 两个 KiCad 进程使用默认共享临时目录 | A（PID `25796`）和 B（PID `17788`）的入口都收到同一 `…\kicad\api.sock`，系统只枚举到一个同名 KiCad 管道。A 的 token 返回 `/M0ChildA/`。B 的 token 被该地址拒绝，报告 `AS_TOKEN_MISMATCH`。 | B 在复制前中止，没有把交接继续到另一个工程。 |
| 为每个 KiCad 进程传入独立的 `TMP` 与 `TEMP` | A（PID `33224`）和 B（PID `19324`）各有独立 `…\A\kicad\api.sock` / `…\B\kicad\api.sock`。两个选择器可以同时打开。分别复制后，Win32 前台窗口与入口 HWND/PID 相同，`GetOpenDocuments` 返回各自原来的 `/M0ChildA/`、`/M0ChildB/`。 | A 粘贴并保存后只有 A 子页有一个 `10k-M0-A`，B 两页都为 0。B 粘贴并保存后只有 B 子页新增一个 `10k-M0-B`，A 子页 SHA-256 未变。两份根图页始终为 0，两份网表重新读取后分别确认正确的图页路径。 |

- **原因**为 Windows 上这两个实例公布了相同的 NNG 命名管道地址，后启动的插件用 B 的 token 到达了 A 的服务端。KiCad 公开服务端源码以普通路径 `socket.Exists()` 判定是否切换到 `api-<PID>.sock`，而 Windows NNG 监听的是命名管道。本机分开启动后的两条端点均能枚举为命名管道，但对应普通路径不是文件。这与默认路径未触发 PID 回退的实测一致。token 拒绝是现有实例校验的结果。[KiCad IPC 地址说明](https://dev-docs.kicad.org/en/apis-and-binding/ipc-api/for-addon-developers/) · [KiCad IPC 服务端源码](https://docs.kicad.org/doxygen/api__server_8cpp_source.html#l00101)
- **通过条件**为进程启动前隔离临时目录。M0 启动脚本只更改两个测试子进程的环境，原 KiCad 安装、用户配置和 token 校验均保留。单独分开 KiCad 配置目录并不足以隔离 IPC。正式插件不能在进程已启动后凭自身配置改变 KiCad 正在监听的地址，默认双开仍为该构建的发布限制。Windows 剪贴板是共享资源，回归覆盖每次复制、焦点返回后立即在原窗口原生粘贴；用户另行切换窗口后手动粘贴的目的地由 KiCad 当前前台窗口决定。
- 证据见 `instances/launches.jsonl`、`instances/toolbar-pair.jsonl` 和 `instances/evidence/{baseline,after-a,after-b}/summary.json`。`after-b` 下两份网表记录各自的 `Value` 与 `sheetpath`，四份原理图快照保留工程页隔离证据。

##### 2026-12-18 后续 M0 核对

- **目录数据源已实测。** 四个公开哨兵返回 `3 / 12 / 1 / 1`；`current-parts` 的三个分块实际下载、拼接、解压、SQLite/FTS5 校验并启用成功，得到 **840,505 行**、849,039,360 字节的 SQLite 文件，内容 SHA-256 为 `88b13a3043a4915edce870ed2ec4170bcde7f383094b3c81ace36fe65497ddab`。公开端点只提供 `ETag`/`Last-Modified`/`Content-Length`，没有内容哈希清单，因此更新仍采用完整候选校验后原子启用；续传状态只复用响应身份与 HEAD 完全一致的未完成分块。
- **真实目录字段与旧示例有差异。** 发布的 `Price` 列实际为 `1-199:0.018,200-599:0.015,...` 紧凑文本而非 JSON，`Solder Joint` 实际为 SQLite INTEGER。M1 解析器已同时兼容新旧价格格式并按 SQLite 动态标量类型读取。
- **EasyEDA 批量查询出现线上偏差。** 对公开样例编号复测 `searchByCodes` 返回 `success:true, code:0, result:[]`，而直接按夹具 UUID 请求接口 7 仍成功。该接口结果不能在未核实前被当作“无原生资产”的可靠依据；转换链先用公开夹具/直接文档验证，批量映射留作可重试的未解析状态。
- **依赖与本机约束。** 本机确认 `rustc/cargo 1.96.0`、Node `v24.22.3`、DSH Python `3.12.14`、KiCad 10 `kicad-cli 10.0.9`、KiCad 11 `kicad-cli 11.0.0`。默认 Rust MSVC 工具链缺少 `link.exe`，本轮实际使用已安装的 `1.96.0-x86_64-pc-windows-gnu` 与 MinGW gcc；构建临时目录设在项目 `target/tmp`，未修改系统临时目录权限。该选择只记录为本机实测条件，不改变正式发布仍需锁定跨平台工具链的要求。
- **仍未完成/仍有降级。** KiCad 9 未安装实测；10/11 的 PCB 放置、批量写字段、撤销与替换封装尚未回归；3D 回源仍未验证，按 P0 降级为缺失且不阻塞符号/封装。上述开放项不阻塞以离线库、原生只读索引和夹具为基础的 M1 核心实现。

### M1 · 本地选型、资产匹配与转换

**依赖**为 M0 的目录字段、转换范围与匹配验收口径，以及离线 SQLite、详情与 EasyEDA 文档夹具。

| 任务 | 验收标准 |
|------|----------|
| 实现四档本地目录、搜索和详情 | 分块续传、完整性校验、原子启用和损坏恢复通过。编号精确匹配优先，筛选正确，断网时可检索并读缓存。百万级本地搜索达到冻结阈值。 |
| 实现接口 4/5 详情补全和 6/7 回源 | 覆盖无效编号、限流、网络超时、缺失字段、错误下载内容以及缓存命中。 |
| 实现三类资产索引、硬约束验证和 P0 确认 | 至少 8 类器件均有正反例，高置信度误匹配为 0，中低置信度需确认，允许逐项改绑。 |
| 实现符号和封装转换、来源记录与项目准备 | 黄金夹具几何和引脚一致，输出可在目标 KiCad 9、10、11 打开。一个已匹配官方符号和一个回源符号均能生成正确的料号字段与封装绑定。 |

**退出条件**为无 KiCad 环境可演示离线选型、确认与资产生成，转换样本在每个目标 KiCad 版本通过打开检查。

#### M1 当前实现进度（2026-12-18）

本轮已建立可编译、可测试的 Rust workspace（`lcsc-domain`、`lcsc-catalog`、`lcsc-api-client`、`lcsc-kicad-index`、`lcsc-assets-convert`、`lcsc-bridge-proto` 与开发用 `lcsc-picker-cli`）。**优先级的实现口径是硬性状态机：先对目标几何匹配 KiCad 原生库；高置信度且无冲突才自动采用；中低置信度/分数接近/硬约束冲突保持 `PendingUser`，允许 `manual-search` 后 `bind` 为 `UserBound`；只有原生无候选或用户显式 `--decline-native` 才解锁 LCEDA 回滚。** 未完成原生匹配（缺目标文档/索引）同样不解锁自动回滚。

已通过的实测与门禁用例：

1. **真实目录与搜索**：对 840,505 行 `current-parts` 执行编号/关键词/分类前条件/库存/价格筛选和价格排序。`C25804` 编号精确命中；关键词 `0603 10k` 返回 788 条。15 次独立 CLI 搜索中首次含冷文件缓存为 2043.7 ms，其余 14 次为 62.1–98.5 ms（运行中的应用进程预热后满足 P95 ≤ 200 ms；CLI 首次冷启动不满足该指标）。
2. **真实官方库索引**：只读解析 KiCad 11 安装中的 `Device.kicad_sym`（532 个带引脚符号）与 `Resistor_SMD`、`Package_TO_SOT_SMD`（204 个封装）；二次运行 205 个文件全部缓存复用（`parsed_files=0, reused_files=205`）。
3. **原生优先与人工确认**：C25804 公开 EasyEDA 夹具在真实 Device 库得到 `Device:R`（评分 1.000，High）；其它同引脚兼容候选已降为 Medium/需确认。真实官方 `R0603` 焊盘经封装身份快车道自动采用 `R_0603_1608Metric`（0.973，High，最大残差 0.0716 mm，`[auto:fast]`）；同名不同焊盘数、同数目错误间距、通孔/表贴冲突均有强制拒绝测试。中低置信度、近似并列高分和显式改绑路径均有测试。
4. **封装身份规范化与 SOP-8 直配（新增）**：`PackageIdentity` 把片式封装解析为系列/类别/英制公制尺寸，把SOIC/SOP/SO解析为小外形系列、引脚数、系列拼写、EP 提示，并从焊盘中心推导间距/排距和表贴类型。只对同类别同尺寸的规范片式名或同系列规范小外形名开放直接快车道，其他别名/手焊变种必须原评分或人工确认。以 C7426 真实公开详情与公开经典文档中的真实焊盘几何派生 Pro 夹具，对真实 KiCad Package_SO 库匹配得到 `SOIC-8_3.9x4.9mm_P1.27mm`（0.954，High，`[auto:fast]`）；SO-8/SOP-8 近似别名字号降为 Medium，TSSOP-8 0.65 mm 间距、SOIC-8 宽体、EP 变体和手焊变种被拒绝快配。90°/270° 配准后按旋转方向交换候选焊盘宽高，修复了旋转底脚被误报尺寸偏差的问题。公开夹具来源与派生说明见 `tests/fixtures/README.md`。
5. **LCEDA 只作最后回滚**：原生已匹配时直接调用 `fallback` 被拒绝且不写项目；显式 `--decline-native` 后用 C25804 符号/封装夹具生成项目资产，包含 `LCSC`、`MPN`、`Manufacturer`、`Datasheet`、`Description`、`Value`、`Footprint` 及全部引脚/焊盘；来源 UUID、源更新时间、抓取时间、生成器版本与“JLCEDA/EasyEDA Official Library”署名写入 sidecar。重复安装返回 `Unchanged`，不产生重复符号/封装或覆盖备份。SOP-8 几何回滚另验证生成 8 个椭圆焊盘，KiCad 10/11 CLI 均能读取并导出 SVG。
6. **KiCad 可读性**：生成的项目级 `lcsc-picker.kicad_sym` 与 `LCSC_C25804.kicad_mod` 经 KiCad 10.0.9 和 11.0.0 的 `kicad-cli sym upgrade` / `fp export svg` 解析成功；升级副本保留自定义字段与 1/2 号引脚，两个版本均输出封装 SVG。派生 SOP-8 回滚生成的 `LCSC_C7426.kicad_mod` 也由 KiCad 10/11 成功读取并输出 SVG。KiCad 9 打开检查仍待补。
7. **离线与错误路径**：没有网络时使用缓存详情并标记“离线缓存”；详情过期在线刷新失败会回退缓存；EasyEDA 403/429/5xx、404、畸形 JSON、非 PDF/HTML 响应、图片魔数、ZIP 多数据库/可疑路径、SQLite 损坏和配置路径越界均有测试。只读目录连接强制 `temp_store=MEMORY`，避免受限临时目录下分类/排序临时 B-tree 报 `unable to open database file`。
8. **紧凑选择器（2026-12-19）**。左侧保留可调宽的中文分类树，右侧提供品牌、封装、容值、精度四列可折叠筛选。移除申请、反馈、空来源导航和无数据字段。搜索、价格区间、库存、库类型、排序、复制编号、手册及本地选用确认保留。内嵌 Noto Sans CJK SC。
9. **后台查询**。目录线程一次扫描生成分类计数及库存顺序索引，进程退出后释放。普通分类浏览按行号读取，首页和筛选采样可共享，保留最近 12 组筛选选项。重复请求合并，切换条件时中断旧 SQLite 语句，队列只保留最新请求，按序号忽略旧响应。全量库测试见 [复测记录](MANUAL_TEST_M1.md#10-egui-界面与分类性能复核)。
10. **刷新与对齐**。表头和定高虚拟列表共用列宽，长字段截断并提供悬停全文。有结果时刷新保留旧页，暂停选用，超过 120 ms 才显示更新提示。已通过长字段和连续切换回归，跨显卡连续闪烁仍需目视确认。
11. **SOT-23 族直配与转换覆盖（新增）**：`PackageIdentity` 新增 SOT-23（TO-236）同系列识别，结合名称前缀/尾随引脚数与真实焊盘数识别 3 脚表贴器件，规范名 `SOT-23-3` 进入快车道；`SOT-23` 通用别名、`SOT-23-3_HandSoldering`、`SOT-23-5`、SOT-23W/TSOT-23/SC-59 等相近名字被降为 Medium review。对真实 KiCad `Package_TO_SOT_SMD` 索引，C2132 的公开经典文档派生 Pro 几何（真实 3 个 RECT 焊盘与丝印）自动选中 `SOT-23-3`（0.946，High，`[auto:fast]`），SOT-23W 0.838、TSOT-23 0.821、SC-59 0.774 均为 review；SOT-23W/TSOT-23 曾是高置信度近似别名，已通过“身份已识别目标的非兼容候选限制 name 证据”降权，彻底消除接近分数导致的 PendingUser 及误配风险。回滚生成 `LCSC_C2132.kicad_mod`（3 个 RECT pad，尺寸 1.07×0.60 mm）通过 KiCad 10/11 CLI SVG 读取；派生来源记录于 `tests/fixtures/README.md`，样例在 `examples/C2132/`。
12. **中文分类和实窗截图**。保留 50 个一级分类和 671 个二级名称的中文映射。分类栏可调范围 160–360 逻辑像素，筛选列按比例调整。已在 Windows 125% 缩放下检查 [默认窗口](docs/ui-compact.png) 和 [最小窗口](docs/ui-compact-small.png)。
13. **实拍图悬停预览（2026-12-19，接手 Codex 未完成需求）**：新增 `crates/ui/src/app/preview.rs`。光标在缩略图上停留约 260 ms 后弹出实拍卡片；独立 `lcsc-picker-preview` 线程持有 `reqwest` 客户端，实时请求详情与图片、校验图片魔数、解码、按资源上限缩放（解码侧 ≤4096、纹理最长边 360）后经通道交回 UI。**不使用任何图片缓存**：不写 `detail-cache.db`、不落盘、不保留上一张图，仅当前弹出卡片持有 1 张纹理；移开/滚动离开/结果切换/对话框打开即 drop，代数编号 + `AtomicU64` 取消使过期响应不创建纹理、迟到的图片字节直接丢弃。离线 `--offline` 不发起网络请求并显示说明；无图或失败显示原因（如 `C42394221` 显示“该元件暂无在线实拍图”）。真实 JPEG 夹具（`tests/fixtures/images/C25804-front.jpg`、`C14663-front.jpg`）用于确定性解码测试；`live_hover_preview_shows_real_photo_and_releases_it_on_leave` 真网络端到端通过（C14663 360×360、离开后纹理立即释放）。
14. **快速移动鼠标闪烁定位与 wgpu/Vulkan 修复（2026-12-19）**：OpenGL/glow 下每次指针移动都会触发整窗重绘，快速移动鼠标在本机产生可见整窗闪烁；采集客户端区域 514 帧未发现典型黑白清屏帧，但用户实窗复核明确复现并仅在快速移动时出现。新增 `--renderer glow|wgpu`，默认改为 **wgpu**：配置 `WgpuConfiguration`，后端集合包含 Vulkan/Metal/DX12/GL，`native_adapter_selector` 过滤可呈现表面后按 Vulkan → Metal → DX12 → GL、独显 → 集显排序。本机实测选择 `backend=Vulkan, device_type=DiscreteGpu, NVIDIA GeForce RTX 5060 Laptop GPU`，trace 记录 `wgpu selected backend=Vulkan ...`；用户快速移动鼠标实窗复核确认闪烁消失。`--renderer glow` 保留为兼容回退。启用 wgpu 后首次构建需联网获取少量 crates（已锁定到 `Cargo.lock`）；图像解码仍为纯 Rust，跨平台不使用系统图像 API。
15. **显示设置菜单与自适应字体布局（2026-12-19 新增）**：顶栏新增“设置”浮动面板，实时预览缩略图模式（简易图标/实物图片）、统一行高滑杆（52–112 px，默认 62）与“自适应字体布局”开关，含恢复默认/完成/点击外部关闭；设置持久化进 `view-v1.json`，旧文件缺字段时使用默认值，非法/非有限行高被拒绝或钳制。`RowLayout` 将行高映射为内边距、字号倍率（自适应时 0.80–1.55）、列宽倍率（0.85–1.35）、按钮/链接尺寸与缩略图边长（28–88 px）；自适应关闭时保持基础字号与列宽，仅调整行高、内边距与缩略图。列宽与行内文本超宽时截断并可悬停全文；`long_fields` 与新增行高水平/设置持久化测试覆盖。
16. **实物图片缩略图模式（会话内存缓存）与即时放大升级**：`crates/ui/src/app/thumbs.rs` 以 4 个后台线程为当前可见行按需加载详情与实物图，解码为最长边 128 px 的小纹理；仅在本次进程内存保存，按最近使用保留最多 512 张并在超限时淘汰最久未用的就绪项，不写磁盘/详情缓存；切回简易图标仍保留于会话内，退出即释放；离线模式禁用且不排队请求。`preview.rs` 增加 `PreviewStage::Inline`：实物缩略图模式下光标悬停时立即放大显示会话内已解码实物图（无需等待网络），同时后台仍实时获取 360 px 高清图并在原卡片内替换；高清升级失败保留当前可用实物图；仅简易图标模式或无已缓存行内图时才显示加载提示。真实联网测试 `live_photo_mode_loads_session_thumbnails_and_keeps_them_across_mode_toggle` 通过（C14663 128×128，模式来回切换仍命中会话缓存，悬停阶段立即为 `inline`）；运行中应用 trace 显示多行 `thumb ready ... 128x128`；实窗关闭重开后从 `view-v1.json` 恢复 `thumbnail_mode=photo,row_height=83,adaptive_font=false` 并自动加载可见行缩略图；截图 `docs/ui-photo-mode.png`。
17. **测试与文档同步**：全量 `cargo test --workspace --offline` 通过 **91 项常规测试**，另有 5 项按需运行（1 项 KiCad 11 确认放置、2 项全量目录基准 + 2 项真实联网端到端：悬停预览、行内实物缩略图）；另有 KiCad 宿主侧 **19 项离线 Python 回归**。测试覆盖真实 JPEG 解码/缩放、预览与缩略图 worker 通道、取消不发请求、EasyEDA 会话恢复、无图/无效图片失败、离线/离开/对话框关闭、过期响应不创建纹理、纹理离开即释放、行内实物图即时放大与高清升级、真实 UI 指针命中缩略图与离屏、行高/自适应字体布局、最小/最大窗口宽度与行高组合下各列不相交及按钮尺寸安全、设置持久化与旧视图兼容、匹配状态缓存有效性、转换资产身份/坐标校验。文档新增渲染后端、悬停实拍图、设置与实物缩略图实测以及 M2 无界面实测；修正此前“73 项”与实际数量不一致的计数。

当前 **91 项常规自动测试** + **19 项 KiCad 宿主侧离线回归**通过，另有 5 项按需运行（1 项 KiCad 11 确认放置、2 项依赖本地全量目录的基准/矩阵，2 项依赖真实网络的端到端测试：悬停实拍图、行内实物缩略图）。

**尚未完成、不能宣称 M1 已达退出条件的部分**：Python/wx 宿主与启动生命周期、插件清单/安装流程、UI 与真实 KiCad 资产确认/匹配/放置的闭环（当前“选用”只进入确认窗口并记录选择，不写工程）、完整百万行搜索 P95 的进程内基准、8 类器件完整正反例基准集、更多符号图元/不规则焊盘/通孔封装转换矩阵、在线 `searchByCodes` 未命中的替代映射与 3D 回源、KiCad 9 及跨平台回归。快速移动鼠标的整窗闪烁已在 Windows + 本机 NVIDIA Vulkan 下复核通过；其它 GPU/平台与 `--renderer glow` 回退路径仍待矩阵验证。当前可运行形态是开发 CLI、核心库和 egui 界面初版，后续应继续补齐这些项后再宣布 M1 通过。

#### 下一阶段目标规划（2026-12-19 起，按优先级）

1. **P0 验证与收口实拍图预览**（本轮已完成主体，待跨环境复核）：补齐 `Vulkan` 不可用环境的降级路径与日志提示（例如 `--renderer glow`、DX12 自动回退）；对快速来回移动、滚动中离开、切换搜索结果、打开/关闭选用确认、窗口最小化再恢复等场景做人工与自动回归；采集 20 次悬停加载的 P50/P95。优化方向：解析详情中的 CDN 直链并优先直连、必要时把详情请求提前到缩略图初次悬停（仍在离开时取消），目标从当前约 2.4–3.4 s 降到 1.5 s 量级；任何优化仍须保持“不缓存、离开即释放”。
2. **P0 打通“选用”后的真实闭环**（数据侧已完成，待界面与发布构建复核）：`kicad/assets.py` 已把原生匹配、人工确认、`fallback --decline-native` 转换与项目库登记接入宿主，11 原理图沿用已验证的剪贴板交接；无界面实测完成 11 个真实料号的准备、6 个回滚转换与 30 次连续放置/保存重开。下一步：在真实工具栏上逐类复核（已匹配直接放置、中低置信度确认、转换后引用项目库、取消/切页/只读/忙），以及 9/10 的手动路径与 PCB 入口；错误、取消、项目只读、忙等状态必须可解释且不污染工程。
3. **P1 基准与性能门禁**：M2 已提供全量实测入口 `kicad/bench_m2.py`（冷/热匹配、回滚转换、连续放置、保存重开），下一步扩充到 8 类器件（电阻、电容、电感、二极管、三极管/MOSFET、IC、连接器、晶振）正反例基准集，并补 QFN/BGA/通孔/异形焊盘、多单元符号转换覆盖；把搜索、价格排序、组合筛选、实拍图与资产准备的进程内 P95 固化为可选 CI 门禁。
4. **P1 宿主与交互补齐**：实现 Python/wx 插件入口与生命周期（单实例、工具栏、关闭后 2 s 内回收）、安装/升级清单；UI 复用上次视图已实现，继续验证在真实“选用”后重开的恢复；完善键盘焦点、无障碍标签与 1024×720 最小窗口回归。
5. **P2 跨平台与发布**：在 Linux（Ubuntu LTS）与 macOS 实机验证 wgpu 后端选择（Linux Vulkan、macOS Metal）与退化到 GL 的路径；补 KiCad 9（若可获得）与 10/11 资产打开检查；确认第三方图片/数据分发条款；整理安装包、版本说明与已知限制。

### M2 · KiCad 工程集成与 11 原理图放置

**依赖**为 M0 的能力矩阵、库表写入与刷新约定，以及 M1 通过校验的资产和确认流程。

| 任务 | 验收标准 |
|------|----------|
| 实现项目资产和库表维护 | 备份、原子更新和重复应用通过。9/10 从 PCB 入口准备项目符号后，可在原理图里按引导放置。11 可使用同一手动路径。 |
| 实现已验证的 PCB 动作 | 封装放置、批量字段写入、取消和撤销按能力矩阵验收。替换封装仅在网络和焊盘映射安全时启用。 |
| 实现 KiCad 11 原理图选型与画布交接 | 从原理图工具栏选中料号后进入该版本实际支持的放置路径。根图页与重复层次图页完成点击、旋转、镜像、Esc、撤销和保存重开。引用与字段正确，无重复实例。 |
| 实现异常处理与操作诊断 | 忙碌、断连、重复点击、项目切换和部分成功均可解释，失败和取消不会向旧图页写入或重复提交。使用替代路径时选型结果可复用。 |

**退出条件**为 9/10 PCB 和原理图引导、11 PCB 和原理图内选型均通过端到端验收。11 实际的交接路径和每条路径所需操作已记录。

#### M2 当前实现进度（2026-12-19）

1. **工具栏闭环与资产准备**：`kicad/host.py` 使用启动注入的端点与 token 复核工程/图页，选择器（Rust egui）经子进程管道提交一次性 JSON。`kicad/assets.py` 把 M1 的原生匹配、人工绑定与 `fallback --decline-native` 转换接入同一准备流程：已匹配元件直接进入放置；中/低置信度或存在冲突的候选保留人工确认；重复请求拦截并复用已有匹配结果；转换资产原子入库并登记项目级 `sym-lib-table`/`fp-lib-table`（链接、禁用项、URI 不同即停止写入，写前备份）。
2. **转换资产可放置**：新增 `placement.place_asset` / `verify_asset`，原生与回滚资产共用“草稿丢弃 → 整字段 `CreateItems` 提交 → 回读校验 → 失败回滚丢弃提交”的路径；错误身份、错误坐标、缺字段与模板门禁有离线测试。实测 30 次连续放置 0 失败。
3. **本机全量索引**：以本机 KiCad 11 安装建立只读索引，含 10,533 个符号与 15,137 个封装（130 MB JSON），`index-kicad` 增量复用未变文件；索引解析是热路径主要成本（P50 417–448 ms）。
4. **无界面回归（19 项）**：覆盖原生匹配、回滚门禁、复核取消后重试、库表冲突与备份、缺文档不转换、手动绑定、工具栏选区片段与实机快照、匹配状态缓存有效性、转换资产身份/坐标校验。运行方式见 [人工测试 §15](MANUAL_TEST_M1.md#15-m2-无界面回归与全量实测2026-12-19)。
5. **全量实测（2026-12-19）**：冷启动联网准备 11 个真实料号 P50 2,101 ms / P95 2,595 ms（3 个原生直配、8 个回滚转换）；热路径本地匹配 558–624 ms；回滚转换+项目库登记 77–426 ms/料号；连续放置 30 次 P50 132.7 ms / P95 146.8 ms，保存 35.3 ms，重开回读 30/30 字段一致，网表 30 个唯一位号覆盖 9 个 LCSC 编号；二次选用已转换料号 3–4 ms、原生 28 ms。数据与工程快照见 [M2 无界面实测](docs/m2-bench/README.md)。
6. **本轮修复**：① EasyEDA `searchByCodes` 在无浏览器会话时返回空结果导致误判“无文档”，现先取 Pro 会话 Cookie 后重试一次（离线测试 `device_search_recovers_empty_session_with_home_cookies`，修复后新料号可直接原生匹配）；② 过期匹配状态被永久复用（封装提示 `C0603` 与 `0603` 不一致仍复用），现校验提示/时间戳/绑定/选中源文件，实测重新匹配 678 ms 后恢复 `Device:C`，随后复用 9.1 ms；③ `match` 并行获取两份 EasyEDA 文档并把全量索引解析与在线查询重叠；④ `LCSC_CLI_TIMING=1` 输出阶段耗时便于定位。
7. **KiCad 11 PCB 开发入口**已接入空选区常驻选择器、原生粘贴、批量字段更新及单封装替换。原生与 EasyEDA 转换封装共用放置和替换检查。按焊盘编号校验网络映射，拒绝已分配网络的焊盘中心或铜层几何变化。[原生回归](kicad/test_pcb.py)及[转换回归](kicad/test_assets.py)覆盖真实临时板上的封装生成、替换、字段、焊盘网络、失败回滚与保存重开。窗口与剪贴板交接使用模拟输入。实际工具栏返回、快捷键唤醒、光标跟随、旋转、取消、落点、撤销及端到端热放置低于 200 ms 仍待[手动验收](README.md#pcb-验收进度)。其余待办包括 KiCad 9 与跨平台、重复层次实例与默认双开端点、多单元/总线/异形焊盘转换、真实剪贴板交接稳定性、状态缓存跨目录迁移与索引冷加载优化。

8. **KiCad 11 Windows 多实例及重复层次**已加入独立临时目录启动器、IPC 服务进程及管道核验、按窗口与编辑器隔离的常驻唤醒、完整 UUID 链和剪贴板交接复核。[实例隔离验证](docs/m2-bench/instances.md)覆盖同名板、相同 UUID 的原理图副本、重复嵌套子页、错误 token 及交接中切换目标。同一子图文件在不同实例间共享内容，验收依据为实例路径、工程和共享文件边界。已启动进程共用默认端点时中止交接，仍需手测隔离启动后的桌面流程。

9. **常驻生命周期与安装**已接入 Windows 作业对象、安装版隐藏 wx 会话、启动超时、异常退出提示、匹配服务和临时板服务重建。两轮原理图与 PCB 无界面长测共 4,000 次写入，保存重开核验通过。[实测报告](docs/m2-bench/soak.md)区分选用准备、API 写入与真实画布交互。[Windows 安装器](kicad/INSTALL.md)已在隔离目录验证安装、校验、升级及回滚。当前使用本地 CPython 与随包依赖，KiCad 托管虚拟环境的自动安装、PCM、真实桌面退出时延及端到端 200 ms 仍未验收。

### M3 · 跨平台回归与发布

**依赖**为 M2 通过的工程流程、目标版本与平台矩阵，以及许可与分发决策。

| 任务 | 验收标准 |
|------|----------|
| 完成纳入发布的体验项 | 验收纳入范围的主题、语言、预览、快捷操作、连续放置与多单元支持。未通过原生交接验证的版本明确标注可用路径。 |
| 回归性能、稳定性与安装 | 各发布平台完成干净安装和真实工程回归。11 对实际声明支持的构建重新验证入口、图页、放置、Esc、撤销与字段。达到冻结的性能指标。 |
| 完成分发材料 | 验收安装包、第三方数据声明和用户指南。选择 PCM 时验证清单与安装流程。用户可按版本查到原理图放置的具体步骤与限制。 |

**退出条件**为所有 P0 与发布门禁均有证据，已延后的 P1 有记录，发布说明与实测结果一致。

---

## 9. 风险、开放问题与待拍板决策

| 编号 | 风险/问题 | 影响 | 建议/缓解 | 需要谁拍板 |
|------|-----------|------|-----------|------------|
| D1 | KiCad 11 Windows RC 默认双实例可能公布同一个 `api.sock`。M0 已验证按进程隔离临时目录。M2 提供隔离启动器，对服务进程或 token 不匹配的请求停止交接。 | 决定 11 放置路径和多实例支持范围 | 冻结前复核发布构建默认双开和隔离启动的真实工具栏、前台窗口及 IPC 路由。9/10 保留项目库引导。 | 技术负责人 |
| D2 | wx.App/Dialog 与 Rust egui 主窗口的关系（隐藏锚点 vs 可见容器 vs 原生窗口嵌入） | 焦点、模态、任务栏、关闭行为与开发复杂度 | v1 采用“wx 仅作隐藏生命周期锚点 + 致命错误对话框”，egui 为唯一主窗口；原生嵌入留待 P2 评估 | 技术负责人 |
| D3 | EasyEDA 3D 模型下载、格式和坐标变换仍待验证 | 部分资产可能没有 3D 模型 | 3D 缺失不阻塞为 P0，具体回源支持范围和 P1 预览由 M0 确定。 | 技术负责人 |
| D4 | 第三方接口非官方、无 SLA 与使用条款不明确；KiCad 生态/PCM 分发与资产许可 | 法律与可持续性风险 | `API.md` 分級退避与缓存；不打包第三方库；内置离线缓存与降级；确认 EasyEDA/JLC/LCSC 数据再分发条款；尽早确定插件开源协议 | 产品/法务 |
| D5 | 自动匹配误判导致错误封装（最严重质量风险） | 打样/贴片失败，信任受损 | 硬约束 + 置信度阈值 + 确认页 + 基准回归门禁；禁止高置信度静默替换；用户偏好可覆盖；错误可解释 | 技术负责人 |
| D6 | 项目库表（`sym-lib-table`/`fp-lib-table`）由谁写、KiCad 运行中是否缓存/覆盖 | 库不生效或工程文件损坏 | M0 验证 KiCad 行为；采用项目级库表 + 原子写入 + 备份 + 重启/刷新提示；不改全局库表除非用户显式确认 | 技术负责人 |
| D7 | 3D 预览与生成 3D 的技术栈选择（egui 3D 渲染、STEP 解析复杂度） | 范围膨胀 | v1 仅做状态展示/可选简易预览；3D 预览列 P1/P2 | 技术负责人 |
| D8 | 转换覆盖边界（多单元符号、总线、异形/槽孔、Keepout、多边形焊盘、大连接器等） | 有些 EasyEDA 资产无法无损转换 | 明确支持矩阵；不支持时拒绝并说明，不生成坏文件；优先保障阻容/分立/常见 IC | 产品+技术 |
| D9 | 首次下载体积与远端快照验证能力 | 首启与更新体验 | 默认 `current-parts`，可切换其他档位。M0 验证下载耗时和同分块数更新策略，内置小库方案视分发许可与实际体积决定。 | 产品+技术 |
| D10 | 依赖与分发：Python venv 首次创建耗时、wxPython 跨平台体积、Rust sidecar 签名/杀软误报、自动更新 | 安装成功率 | M0 实测；考虑 `runtime: exec` 备选；CI 跨平台构建+签名/公证；提供离线安装包/诊断 | 技术负责人 |
| D11 | 在线请求暴露搜索词/LCSC 编号给第三方，企业用户隐私顾虑 | 企业采用阻力 | 默认只用本地库+按需在线详情；提供离线模式；不发送板卡/原理图内容；文档披露 | 产品 |
| D12 | “优先使用 KiCad 自有库”是否包含用户库/项目库，及官方库版本差异导致匹配变化 | 结果一致性与预期 | 明确优先级“项目库 > 用户库 > 官方库（可调）”；记录库指纹；偏好映射以资产名+库标识保存；库更新后失效提示 | 产品+技术 |

### 9.1 P0/P1 冲突处理

| 草案冲突 | P0 交付 | P1 或待验证范围 |
|----------|---------|----------------|
| 确认页为 P1，但匹配门禁依赖确认 | 逐项展示来源与理由，拦截中低置信度，支持改绑 | 卡片布局和增强预览 |
| 原理图引导为 P1，但用户故事是 P0 | 9/10 项目符号库和手动放置引导，11 原理图内选型和可验收的放置路径 | 11 连续放置、多单元顺序放置。原生交接能力待 M0 验证。 |
| 匹配基准和来源元数据为 P1，但发布门禁要求两者 | 基本基准回归、生成物来源记录和发布声明 | 可视化诊断和界面内来源查询 |
| 资产品质校验为 P1，但转换和放置需要可用资产 | 文件结构、必要字段和几何校验 | 独立校验报告导出 |
| KiCad 忙和重启恢复为 P1，但异常测试为发布门禁 | 有界超时、取消、旧会话失效与防重复写入 | 自动恢复会话 |
| 3D 回源和替换封装为 P0，但依赖实际能力 | 可用的缺失提示、项目库或手动替换路径 | 具体可执行能力和发布版本由 M0 实测冻结 |

### 9.2 待确认项与截止点

- **M0** 确认 11 的原生交互或粘贴能力、最低构建及各平台范围，9/10/11 清单与依赖，库表唯一写入者和刷新行为，目录更新识别，转换和 3D 边界，以及性能门槛。
- **M3 分发前** 确认插件许可证、第三方数据与转换产物的分发条款、PCM 上架和安装包声明。

---

## 10. 附录

### 10.1 术语表

| 术语 | 含义 |
|------|------|
| LCSC / 立创商城 | 元件供应与数据来源，元件编号形如 `C25804` |
| JLC / 嘉立创 | 贴片/打样服务方，提供 `jlcpcb.com` 元件检索接口 |
| EasyEDA / 立创 EDA | 原理图/PCB 工具，其 Pro 接口提供元件符号/封装/3D 文档（`dataStr`） |
| 资产（Asset） | 本指 Symbol（符号）、Footprint（封装）、3D Model（三维模型）三类 KiCad 资源 |
| 回滚（Fallback） | KiCad 库匹配失败后，从 JLC/EasyEDA 拉取并转换为 KiCad 资产 |
| Host（宿主） | KiCad 启动的 Python 入口进程，负责 kipy 连接与 wx 生命周期 |
| UI 进程 | Rust + egui 独立可执行进程，提供产品主界面与业务逻辑 |
| Bridge | Host 与 Rust 进程之间的本地 Protobuf over socket 通信通道 |
| `plugin.json` | KiCad IPC 插件清单（动作、入口、runtime、作用域） |
| `metadata.json` | KiCad PCM 插件包元数据（与 `plugin.json` 是不同文件） |
| FTS5 | SQLite 全文检索模块，用于本地元件目录搜索 |

### 10.2 参考资料

- KiCad IPC API 开发文档（含插件清单、限制说明、KICAD_API_SOCKET/TOKEN）：<https://dev-docs.kicad.org/en/apis-and-binding/ipc-api/>
- KiCad Add-on 开发文档（`plugin.json`、PCM metadata）：<https://dev-docs.kicad.org/en/apis-and-binding/ipc-api/for-addon-developers/>、<https://dev-docs.kicad.org/en/addons/>
- kicad-python（kipy）文档：<https://docs.kicad.org/kicad-python/kicad.html>
- 接口细节与字段说明：本仓库 `API.md`
- 参考插件：<https://github.com/Bouni/kicad-jlcpcb-tools>（`common/jlcapi.py`、`lcsc_api.py`、`jlcfootprint/`、`library.py` 等）

### 10.3 待提交的验证产物

- M0 的 KiCad 9、10、11 IPC 能力矩阵与验证报告，含实测的 `kipy` 方法和版本、画布交接、层次图页、撤销及库表刷新行为。
- `bridge.proto` 完整字段定义与错误码表。
- 匹配基准集清单与初始准确率数据。
- 资产转换支持矩阵（EasyEDA 图元/焊盘类型/符号特性 → KiCad 支持状态）。
- 用户使用手册与第三方许可声明文档初稿。
