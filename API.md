# 嘉立创 / 立创商城 / EasyEDA 元件接口文档

> 参考实现：[Bouni/kicad-jlcpcb-tools](https://github.com/Bouni/kicad-jlcpcb-tools)（main 分支）
> 适用目标：KiCad 插件获取元件参数、价格、库存、数据手册及 EasyEDA 封装/符号数据，用于元件检索与封装匹配。
> 说明：以下接口均为各站点 Web 前端使用的**非官方内部接口**，没有公开 SLA，字段和地址可能随站点升级变化。本文中的示例响应来自 2026-12-18 的实际请求以及仓库中的测试夹具/解析代码。

本项目的 v1 目录采用接口 9，详情与资产回源分别使用接口 4/5 和 6/7。KiCad 11 原理图入口复用这些数据源，图页、字段写入与画布放置的约定见 [设计需求第 4.7 节](DESIGN_REQUIREMENTS.md#47-kicad-集成动作ipc-与降级)。

---

## 0. 接口总览

| # | 用途 | 方法 | URL | 调用方（插件内） |
|---|------|------|-----|------------------|
| 1 | 获取 JLCPCB XSRF Token | GET | `https://jlcpcb.com/api/overseas-pcb-order/v1/shoppingCart/smtGood/getXSRFToken` | `common/jlcapi.py` |
| 2 | 元件分类树 / 分类下元件列表 | POST | `https://jlcpcb.com/api/overseas-pcb-order/v1/shoppingCart/smtGood/selectSmtComponentList` | `common/jlcapi.py` |
| 3 | 分类的封装等筛选项计数 | POST | `https://jlcpcb.com/api/overseas-pcb-order/v1/componentSearch/filterComponentAttribute` | `common/jlcapi.py` |
| 4 | 单个元件详情（参数/价格/库存/封装/手册/图片） | GET | `https://cart.jlcpcb.com/shoppingCart/smtGood/getComponentDetail?componentCode={LCSC}` | `lcsc_api.py`、`partdetails.py`、`enrichment/providers.py` |
| 5 | JLCPCB 文件下载（数据手册/图片） | GET | `https://jlcpcb.com/api/file/downloadByFileSystemAccessId/{fileAccessId}` | `lcsc_api.py` |
| 6 | EasyEDA Pro 按 LCSC 批量查器件 | POST | `https://pro.easyeda.com/api/devices/searchByCodes` | `jlcfootprint/easyeda_client.py` |
| 7 | EasyEDA Pro 按 UUID 取封装或符号文档 | GET | `https://pro.easyeda.com/api/components/{uuid}` | `jlcfootprint/easyeda_client.py` |
| 8 | EasyEDA 经典接口（旧，仅夹具/兼容） | GET | `https://easyeda.com/api/products/{LCSC}/components`、`https://easyeda.com/api/components/{puuid}` | `tools/jlcfootprint/fetch_easyeda_fixture.py` |
| 9 | 预构建元件 SQLite 库（本项目 v1 默认目录源） | GET | `https://bouni.github.io/kicad-jlcpcb-tools/...` | `library.py`、`common/filemgr.py` |

### 参考插件的数据流

1. **批量检索 / 关键词搜索**：插件不在线搜索，而是下载别人（jlcparts / kicad-jlcpcb-tools）每日用接口 1~3 抓取全量数据后构建的 SQLite FTS5 数据库（接口 9），本地搜索；接口 1~3 主要供数据库构建端使用。
2. **单个元件详情**：选中元件后实时调用接口 4，取详情参数、价格、库存、封装名、手册链接、图片 id，以及 `assemblyProcess`、`componentProductType` 等装配属性（后两者缓存 30 天）。
3. **封装 / 符号获取**：通过接口 6（LCSC 编号 → 封装 uuid + 符号 uuid + 封装名），再通过接口 7 取 EasyEDA Pro 的封装/符号文档，解析 `dataStr` 中的 PAD/PIN 几何，与 KiCad 封装比对完成封装匹配、旋转角推导等。
4. **数据手册/图片下载**：通过接口 5 的 fileAccessId 下载最稳定，LCSC 直链作为兜底并校验 PDF 魔数。

---

## 1. 通用约定

### 1.1 请求头

- **浏览器 UA**：`User-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36`（LCSC/嘉立创服务会拦截明显的脚本 UA）。
- **EasyEDA**：额外带 `Accept: application/json, text/plain, */*`。
- **JLCPCB POST**：`Content-Type: application/json`，以及 `X-XSRF-TOKEN: <token>`（token 来自接口 1 的 Cookie）。

### 1.2 响应包装

- **JLCPCB `selectSmtComponentList`**：`{"code": 200, "data": {...}, "message": null}`；`code` 非 200 时按业务错误处理。
- **JLCPCB `filterComponentAttribute`**：`{"success": true, "code": 200, "message": null, "data": {...}}`。
- **LCSC 详情**：`{"code": 200, "data": {...}, "message": null}`。
- **EasyEDA**：`{"success": true, "code": 0, "result": ...}`；`success: false, code: 404` 表示不存在。

### 1.3 频率与重试（插件里的实践经验）

| 目标 | 限制 / 处理 |
|------|-------------|
| `jlcpcb.com` 列表抓取 | 每次翻页 1 请求 / 3 秒；失败重试 5 次，指数退避（delay=2s，backoff=2） |
| 分类抓取 | Token 缓存 180 秒（`TTLCache(maxsize=1, ttl=180)`） |
| EasyEDA Pro 批量查询 | 突发 2 次，之后 1 次 / 2 秒 |
| EasyEDA Pro 文档下载 | 突发 10 次，之后 1 次 / 1~1.2 秒（长期约 2.5 请求/秒会被限流） |
| EasyEDA 403/429/5xx | 优先按 `Retry-After`（上限 600 秒）等待，否则 60s → 120s → 240s 退避；3 次连续失败熔断 |
| EasyEDA 经典接口 | 约 1.5 秒间隔发 18 个请求即开始 403；建议 ≥10 秒间隔，能不调就不用 |
| LCSC 详情 | 单次超时 10 秒；批量补全时自带 `min_interval_seconds` 限速 |

---

## 2. 接口 1：获取 JLCPCB XSRF Token

### 请求

```
GET https://jlcpcb.com/api/overseas-pcb-order/v1/shoppingCart/smtGood/getXSRFToken
```

- 无需请求体。
- 需保留响应 Cookie（`requests.Session` / `CookieJar` 自动保存 `JLCPCB_SESSION_ID` 与 `XSRF-TOKEN`）。

### 响应

实测该地址返回 **HTTP 404**（空响应体），但响应头会设置 Cookie：

```http
Set-Cookie: XSRF-TOKEN=0129d223-3f01-4cfb-88bc-d7a3eae52ea7; Max-Age=1800; Expires=...; Path=/
Set-Cookie: JLCPCB_SESSION_ID=ba902fae-e009-4e5a-9c37-dc5148494c73; Path=/
```

插件逻辑：不检查 HTTP 状态码，直接从响应的 Cookie 中读取 `XSRF-TOKEN` 的值，作为后续 POST 的 `X-XSRF-TOKEN` 请求头；token 有效期 1800 秒。

---

## 3. 接口 2：元件分类与元件列表（`selectSmtComponentList`）

```
POST https://jlcpcb.com/api/overseas-pcb-order/v1/shoppingCart/smtGood/selectSmtComponentList
Content-Type: application/json
X-XSRF-TOKEN: <token>
```

同一个地址通过 `searchType` 区分两种查询。

### 3.1 `searchType = 1`：拉取分类树

#### 请求体

```json
{
  "searchType": 1,
  "presaleTypes": ["stock"]
}
```

- `presaleTypes`: 传 `["stock"]` 表示只统计/返回有库存的元件；空数组 `[]` 表示不限。

#### 响应

```json
{
  "code": 200,
  "data": {
    "sortAndCountVoList": [
      {
        "sortName": "Capacitors",
        "componentCount": 66089,
        "componentSortKeyId": 2,
        "childSortList": [
          {
            "sortName": "Aluminum Electrolytic Capacitors (Can - Screw Terminals)",
            "componentCount": 67,
            "componentSortKeyId": 2226
          }
        ]
      }
    ]
  },
  "message": null
}
```

插件读取：`data.sortAndCountVoList[].sortName`（一级分类）、`.childSortList[].sortName`、`.componentCount`、`.componentSortKeyId`（二级分类 id，接口 3 会用到）。

### 3.2 `searchType = 2`：按分类分页拉取元件

#### 请求体

```json
{
  "searchType": 2,
  "presaleTypes": ["stock"],
  "firstSortName": "Capacitors",
  "secondSortName": "Aluminum Electrolytic Capacitors (Can - Screw Terminals)",
  "currentPage": 1,
  "pageSize": 1000,
  "componentSpecificationList": ["0402", "0603"]
}
```

| 字段 | 说明 |
|------|------|
| `firstSortName` | **一级分类名**（请求里是 primary） |
| `secondSortName` | **二级分类名**（请求里是 secondary），可省略 |
| `currentPage` | 从 1 开始的页码 |
| `pageSize` | 每页条数，插件使用 1000（API 允许的最大值） |
| `componentSpecificationList` | 可选，封装过滤列表（如 `["0402","0603"]`，来自接口 3 的 `key`） |

> ⚠️ **命名陷阱**：请求中 `firstSortName` = 一级分类、`secondSortName` = 二级分类；但**返回的元件对象里两者是反的**：`item.firstSortName` 是二级分类，`item.secondSortName` 是一级分类。

#### 响应结构

```json
{
  "code": 200,
  "message": null,
  "data": {
    "componentPageInfo": {
      "total": 67,
      "pages": 34,
      "pageNum": 1,
      "pageSize": 2,
      "list": [ { /* Component */ } ]
    }
  }
}
```

- 分页字段：`componentPageInfo.list`、`.pages`、`.total`。
- 单次查询只提供前 **100,000** 条结果；超过后 `componentPageInfo` 返回 `null`（不再返回空列表）。插件按 `pages` 判断停止，不请求最后一页之后。
- 插件对每页都限速 1 次 / 3 秒。

#### Component 对象主要字段

| 字段 | 类型 | 含义 |
|------|------|------|
| `componentCode` | string | LCSC/嘉立创元件编号，如 `C25804` |
| `componentModelEn` | string | 厂家型号（MPN） |
| `componentBrandEn` | string | 制造商 |
| `componentSpecificationEn` | string | 封装/规格，如 `0603`、`Bolt,D50xL110mm` |
| `describe` | string | 描述 |
| `componentLibraryType` | string | `"base"` = 基础库(Basic)，`"expand"` = 扩展库(Extended) |
| `preferredComponentFlag` | bool | 是否 Preferred 元件 |
| `stockCount` | int | 库存数量 |
| `componentPrices` | array | JLCPCB 价格阶梯：`[{startNumber, endNumber, productPrice}]`，`endNumber = -1` 表示无上限 |
| `buyComponentPrices` | array | 另一个价格阶梯（同结构） |
| `dataManualUrl` | string | 数据手册链接（可能为空） |
| `dataManualFileAccessId` | string/null | 数据手册文件 id（接口 5 用） |
| `urlSuffix` | string | 拼接详情页：`https://jlcpcb.com/partdetail/{urlSuffix}` |
| `lcscGoodsUrl` | string | 立创商城商品页 |
| `firstSortName` / `secondSortName` | string | 二级分类 / 一级分类（注意反向） |
| `attributes` | array | 参数列表：`[{attribute_name_en, attribute_value_name}]` |
| `componentProductType` | int | 供货/装配类型：0 = 经济+标准，1 = 仅经济，2 = 仅标准 |
| `minImage`、`productBigImageAccessId`、`imageList` | string/array | 图片字段 |
| `componentId`、`category_id`、`manufacturer_id` 等 | - | 其余内部字段，插件原样存入 extra |

> 返回列表项实际约有 67 个字段；上表是插件与 KiCad 字段映射相关的核心字段。详情对象（接口 4）的字段更完整。

#### 业务错误码

插件 `_post` 的处理：

- 返回体 `code` ∈ `{563, 564, 404, 429}`：视为“无数据”，返回 `{}`（不抛异常、不重试）。
- 返回体 `code != 200`：抛 `RuntimeError(f"{code}: {message}")`，外层重试。
- HTTP 状态码 ≠ 200：抛 `RuntimeError(f"Cannot fetch {url}: ...")`。

---

## 4. 接口 3：筛选项/封装计数（`filterComponentAttribute`）

用于把超过 10 万条的大分类按封装拆成若干个 ≤9 万条的查询，避免触发 API 的 10 万条上限。

```
POST https://jlcpcb.com/api/overseas-pcb-order/v1/componentSearch/filterComponentAttribute
Content-Type: application/json
X-XSRF-TOKEN: <token>
```

### 请求体

```json
{
  "baseQueryDto": {
    "componentTypeIdList": [2980],
    "presaleTypes": ["stock"]
  },
  "catalogLevel": 2
}
```

- `componentTypeIdList`: 二级分类的 `componentSortKeyId` 数组（来自接口 2 的 `searchType=1`）。
- `catalogLevel`: 固定 `2`。

### 响应（实测）

```json
{
  "success": true,
  "code": 200,
  "message": null,
  "data": {
    "total": 67,
    "componentSpecificationList": [
      { "displayFlag": true, "key": "0603", "name": "0603", "docCount": 20, "subAggs": null },
      { "displayFlag": true, "key": "-", "name": "-", "docCount": 8, "subAggs": null }
    ]
  }
}
```

插件读取：`data.total` 和 `data.componentSpecificationList[].key` / `.docCount`（封装名 → 数量）；`key` 直接用于接口 2 的 `componentSpecificationList` 过滤。响应里还包含 `componentBrandList`、`paramList`、`componentTypeList` 等其它 facet 数据，插件未使用。

---

## 5. 接口 4：单个元件详情（`getComponentDetail`）

获取元件完整参数、库存、价格、封装名、数据手册与图片信息。这是插件做元件详情弹窗、装配属性补全的核心接口。

```
GET https://cart.jlcpcb.com/shoppingCart/smtGood/getComponentDetail?componentCode=C25804
User-Agent: <浏览器 UA>
```

| 参数 | 说明 |
|------|------|
| `componentCode` | LCSC 编号（`C` + 数字），如 `C25804` |

### 成功响应

```json
{
  "code": 200,
  "message": null,
  "data": {
    "componentCode": "C25804",
    "componentBrandEn": "UNI-ROYAL(Uniroyal Elec)",
    "componentModelEn": "0603WAF1002T5E",
    "componentName": "UNI-ROYAL 0603WAF1002T5E",
    "componentNameEn": "UNI-ROYAL 0603WAF1002T5E",
    "componentSpecificationEn": "0603",
    "describe": "-55℃~+155℃ 100mW 10kΩ 75V Thick Film Resistor ±1% ±100ppm/℃ 0603 Chip Resistor - Surface Mount ROHS",
    "componentLibraryType": "base",
    "componentProductType": 0,
    "assemblyProcess": "SMT",
    "stockCount": 41663044,
    "leastNumber": 20,
    "leastNumberPrice": 0.006,
    "componentDesignator": "R",
    "firstTypeNameEn": "Resistors",
    "secondTypeNameEn": "Chip Resistor - Surface Mount",
    "matchedPartDetail": "UNI-ROYAL(Uniroyal Elec)-55℃~+155℃ 100mW 10kΩ ...",
    "prices": [
      { "componentCode": "C25804", "startNumber": 1, "endNumber": 999, "productPrice": 0.0017 },
      { "componentCode": "C25804", "startNumber": 1000, "endNumber": 4999, "productPrice": 0.0013 }
    ],
    "jlcPrices": null,
    "buyPrices": null,
    "attributes": [
      { "attribute_name_en": "Resistance", "component_code": "C25804", "attribute_value_name": "10kΩ" },
      { "attribute_name_en": "Operating Temperature", "component_code": "C25804", "attribute_value_name": "-55℃~+155℃" },
      { "attribute_name_en": "Power(Watts)", "component_code": "C25804", "attribute_value_name": "100mW" }
    ],
    "dataManualUrl": "https://www.lcsc.com/datasheet/lcsc_datasheet_2206010045_UNI-ROYAL-Uniroyal-Elec-0603WAF1002T5E_C25804.pdf",
    "dataManualFileAccessId": "8579706381320323072",
    "lcscGoodsUrl": "https://www.lcsc.com/product-detail/chip-resistor-surface-mount_uni-royal-uniroyal-elec-0603waf1002t5e_C25804.html",
    "minImage": "",
    "minImageAccessId": "8821087579890913280",
    "productBigImageAccessId": "8821087581136486400",
    "imageList": [
      {
        "productImageAccessId": "8821087579890913280",
        "productBigImageAccessId": "8821087581136486400",
        "fileType": 1
      }
    ],
    "urlSuffix": "26547-0603WAF1002T5E/C25804"
  }
}
```

### 字段说明（重点）

| 字段 | 类型 | 说明 / 插件用途 |
|------|------|-----------------|
| `code` / `message` | int/string | 业务状态：200 成功；实测非法或不存在的编号返回 `{"code":400,"data":null,"message":"Parameter exception."}`（HTTP 仍为 200） |
| `componentCode` | string | LCSC 编号 → KiCad 的 `LCSC` 字段 |
| `componentBrandEn` | string | 制造商 → 制造商字段 |
| `componentModelEn` | string | 厂家型号 (MPN) |
| `componentName` / `componentNameEn` | string | 完整名称 |
| `componentSpecificationEn` | string | 封装/规格 |
| `describe` | string | 描述 |
| `attributes[]` | array | 元件参数，元素含 `attribute_name_en`（参数名）、`attribute_value_name`（参数值）、`component_code` |
| `firstTypeNameEn` / `secondTypeNameEn` | string | 一级 / 二级分类名 |
| `componentDesignator` | string | 默认位号前缀（如 `R`、`C`） |
| `componentLibraryType` | string | `"base"` = Basic（基础库），`"expand"` = Extended（扩展库） |
| `componentProductType` | int | `0` = 经济+标准均可，`1` = 仅经济（Economic Only），`2` = 仅标准（Standard Only）；插件用于判断装配限制 |
| `assemblyProcess` | string | 装配工艺，如 `"SMT"`；随 `componentProductType` 一起缓存 30 天 |
| `stockCount` | int | 库存 |
| `leastNumber` / `leastNumberPrice` | int/float | 最小起订量 / 起订价 |
| `prices[]` | array | LCSC 价格阶梯，`{startNumber, endNumber, productPrice}`，`endNumber = -1` 表示无上限 |
| `jlcPrices[]` | array/null | JLCPCB 价格阶梯（同结构，可能为 `null`） |
| `buyPrices[]` | array/null | 采购价阶梯（同结构，可能为 `null`） |
| `dataManualUrl` | string | 数据手册链接（LCSC 跳转页 / PDF 链接，不保证直出 PDF） |
| `dataManualFileAccessId` | string/null | 数据手册文件 id，走接口 5 下载（优先） |
| `lcscGoodsUrl` | string | 立创商城商品页链接（实测可能带重复的 `/?href=jlc-SMT` 尾巴，直接透传即可） |
| `minImage` | string | 小图链接（可能为空）；插件会把其中的 `96x96` 替换为 `900x900` |
| `minImageAccessId` | string/null | 小图文件 id |
| `productBigImageAccessId` | string/null | 大图文件 id，走接口 5 下载（优先于 `minImage`） |
| `imageList[]` | array | 各角度图片列表，每项含 `productImageAccessId`、`productBigImageAccessId`、`fileType`（1 正面、2 背面、3 白底、4 包装等） |
| `matchedPartDetail` | string | 品牌+描述拼接串 |
| `urlSuffix` | string | 可拼 `https://jlcpcb.com/partdetail/{urlSuffix}` |

### 插件对详情接口的具体使用

- **参数展示**：`partdetails.py` 依次展示 `componentCode`、`firstTypeNameEn`、`secondTypeNameEn`、`componentBrandEn`、`componentName`、`componentDesignator`、`componentModelEn`、`componentSpecificationEn`、`assemblyProcess`、`describe`、`matchedPartDetail`、`stockCount`、`leastNumber`、`leastNumberPrice`；再展示 `componentLibraryType`（base→Basic，expand→Extended）、`jlcPrices`、`prices`、`attributes`。
- **装配属性补全**：`enrichment/providers.py` 只取 `assemblyProcess` 和 `componentProductType`，结果缓存于全局库 `global.db`（30 天后后台刷新）。
- **图片下载优先级**：
  1. `minImage`（把 `96x96` 换成 `900x900`）
  2. `https://jlcpcb.com/api/file/downloadByFileSystemAccessId/{productBigImageAccessId}`
  3. `minImage`
- **数据手册下载优先级**：
  1. `https://jlcpcb.com/api/file/downloadByFileSystemAccessId/{dataManualFileAccessId}`
  2. `dataManualUrl`
  下载后必须校验内容以 `%PDF-` 开头，否则视为失败（LCSC 链接可能返回网页播放器页面而不是 PDF）。

---

## 6. 接口 5：JLCPCB 文件下载服务

```
GET https://jlcpcb.com/api/file/downloadByFileSystemAccessId/{fileAccessId}
User-Agent: <浏览器 UA>
```

| 路径参数 | 来源 |
|----------|------|
| `fileAccessId` | 详情接口的 `dataManualFileAccessId`（数据手册 PDF）或 `productBigImageAccessId`（元件大图）等 |

### 说明

- 数据手册：返回 PDF 字节流，需检查 `content.startswith(b"%PDF-")`。
- 图片：返回位图字节流，需检查文件头魔数：PNG(`89 50 4E 47...`)、JPEG(`FF D8 FF`)、GIF(`GIF87a/GIF89a`)、BMP(`BM`)、TIFF(`II*\0` / `MM\0*`)、ICO(`00 00 01 00`)、WEBP(`RIFF....WEBP`)。
- ⚠️ CDN 或文件服务对缺失/受限资源可能返回 **HTTP 200 的 HTML 页面或 JSON 错误**，不能只看状态码；非 2xx、网络错误、非预期内容都按失败处理（返回 `None`/失败结果，可重试下一个候选 URL）。
- 单次超时 10 秒。

---

## 7. 接口 6：EasyEDA Pro 批量查询器件（`searchByCodes`）

输入一批 LCSC 编号，返回每个编号对应的符号 uuid、封装 uuid 与封装名。这是接口 4 之外**获取封装信息的关键入口**。

```
POST https://pro.easyeda.com/api/devices/searchByCodes
User-Agent: <浏览器 UA>
Accept: application/json, text/plain, */*
Content-Type: application/json
```

### 请求体

```json
{
  "codes": ["C25804", "C2132"],
  "path": "0819f05c4eef4c71ace90d822a990e87"
}
```

| 字段 | 说明 |
|------|------|
| `codes` | LCSC 编号数组，**最多 200 个/次**（超过 200 插件直接抛 `ValueError`） |
| `path` | 固定 `0819f05c4eef4c71ace90d822a990e87`——LCSC 在 EasyEDA Pro 上的库路径 |

### 成功响应（实测）

```json
{
  "success": true,
  "code": 0,
  "result": [
    {
      "uuid": "b0602c6e20fc41faa226d9f001a9bead",
      "product_code": "C25804",
      "footprint": {
        "uuid": "b44c1b381d26462586b8a8d9fac22ec8",
        "display_title": "R0603",
        "title": "r0603"
      },
      "attributes": {
        "LCSC Part Name": "厚膜电阻 10kΩ ±1% 100mW",
        "Supplier Part": "C25804",
        "Manufacturer": "UNI-ROYAL(厚声)",
        "Manufacturer Part": "0603WAF1002T5E",
        "Supplier Footprint": "0603",
        "JLCPCB Part Class": "Basic Part",
        "Datasheet": "https://item.szlcsc.com/datasheet/0603WAF1002T5E/26547.html",
        "Supplier": "LCSC",
        "Symbol": "1eab50de005c4ea7b3f97449e24958e7",
        "Designator": "R?",
        "Footprint": "b44c1b381d26462586b8a8d9fac22ec8",
        "3D Model": "112863783b5b41f1b5254f87eedc7932",
        "3D Model Title": "R0603",
        "3D Model Transform": "31.8897,63.7794,0,90,0,0,0,0,0",
        "Type": "Thick Film Resistor",
        "Value": "10kΩ",
        "Tolerance": "±1%",
        "Power(Watts)": "100mW",
        "Voltage-Supply(Max)": "75V",
        "Temperature Coefficient": "±100ppm/℃",
        "Operating Temperature": "-55℃~+155℃",
        "Name": "={Value}"
      }
    }
  ]
}
```

### 解析规则（插件 `parse_devices_response`）

- `result` 正常是器件记录数组；也兼容 `{"lists": [...]}` 的包装（取 `result.lists`）。
- 每条记录：
  - `product_code` → LCSC 编号；
  - `footprint.uuid`（缺失时可退回 `attributes.Footprint`）→ 封装 uuid（puuid）；
  - `attributes.Symbol` → 符号 uuid；
  - `footprint.display_title`（或 `title`）→ 封装名（如 `R0603`、`SOT-23-3_L2.9-W1.6-P1.90-LS2.8-BR`）。
- **无封装 uuid 的记录按未命中处理**；请求中未被返回的编号即未命中。
- 未知编号不会报错：实测请求 `["C999999999"]` 返回 `{"success": true, "code": 0, "result": []}`。
- 若 `result` 不是数组（或 `lists` 也不是合法对象数组）、或 `success` 不是布尔值 → 视为服务端异常/暂时性失败，整批可重试，不能当成“未命中”。
- 重试状态：HTTP 403、429、500、502、503、504 按退避重试；HTTP 404 当作“没有该器件”；其它非 200 为最终失败。响应报文层面 `success:false` 且 code 不是 404 视为暂时性拒绝。
- 响应头可能设置 `lceda_pro_session` Cookie，但插件不依赖会话/账号/Cookie，仅发送上述请求头。

> **2026-12-18 M0 复测补充**：按上文请求体与浏览器请求头（含 `Origin`/`Referer`）对 `C25804`、`C2132` 及单编号 `C25804` 复测时，线上均返回 HTTP 200、`{"success":true,"code":0,"result":[]}`。同一时间直接按 UUID 调用接口 7 仍能返回完整文档。因此批量映射接口当前对已知编号也可能表现成“全部未命中”；客户端必须把空结果保留为未解析/可重试状态，不能据此断言 EasyEDA 没有该资产，也不能在未核实时自动回滚。M1 测试使用接口文档中的公开夹具 UUID 离线验证转换链。

---

## 8. 接口 7：EasyEDA Pro 按 UUID 获取封装/符号文档

```
GET https://pro.easyeda.com/api/components/{uuid}
User-Agent: <浏览器 UA>
Accept: application/json, text/plain, */*
```

`uuid` 是接口 6 返回的封装 uuid（取封装）或符号 uuid（取符号）。两者是同一 uuid 空间，用返回内容的 `docType` 区分：**`docType = 4` 为封装，`docType = 2` 为符号**。

### 响应（实测，封装 `b44c1b381d26462586b8a8d9fac22ec8`）

```json
{
  "success": true,
  "code": 0,
  "result": {
    "uuid": "b44c1b381d26462586b8a8d9fac22ec8",
    "title": "r0603",
    "display_title": "R0603",
    "docType": 4,
    "description": "0603;-;...",
    "tags": { "parent_tag": { "uuid": "...", "name": "RES-SMD", "name_cn": "" }, "child_tag": [] },
    "owner": { "uuid": "0819f05c4eef4c71ace90d822a990e87", "username": "LCSC", "nickname": "LCSC" },
    "model_3d": {
      "title": "R0603",
      "uri": "112863783b5b41f1b5254f87eedc7932",
      "transform": "31.8897,63.7794,0,90,0,0,0,0,0"
    },
    "dataStrId": "https://image-pro.easyeda.com/datastr/...",
    "dataStr": "[\"DOCTYPE\",\"FOOTPRINT\",\"1.8\"]\n[\"HEAD\",{...}]\n[\"PAD\",\"e7\",0,\"\",1,\"2\",29.66,0,0,null,[\"RECT\",31.751,34.016,0],[],...]\n..."
  }
}
```

### `dataStr` 格式（核心）

#### A. EasyEDA Pro 文本格式（插件实际消费的格式）

`result.dataStr` 是一个**按行分隔的 JSON 数组文本**（每行一个 JSON 数组）。

- 封装：第一行 `["DOCTYPE","FOOTPRINT","1.8"]`，包含 `HEAD`、`LAYER`、`PAD`、`POLY`、`ARC`、`CIRCLE`、`SOLIDREGION`、`VIA`、`TEXT`、`SVGNODE` 等记录。
- 符号：第一行 `["DOCTYPE","SYMBOL","1.1"]`，包含 `HEAD`、`PIN`、`ATTR`、`RECT`、`POLY` 等记录。

**封装 `PAD` 记录字段**（插件 `parse_pro_pads` 的读取方式）：

```text
["PAD", id, net, "", layer, number, x, y, rotation, hole, [shape, width, height, ...], ...]
```

| 索引 | 字段 | 说明 |
|------|------|------|
| 0 | `"PAD"` | 记录类型 |
| 1 | `e7` | 图元 id |
| 2 | `0` | net（无网络为 0） |
| 3 | `""` | 保留 |
| 4 | `layer` | 层代码：Pro 中 `1` = 顶层 TOP，`2` = 底层 BOTTOM，`12` = 多层 MULTI（通孔）等；经典格式中通孔层是 11 |
| 5 | `number` | **焊盘编号**（字符串，如 `"1"`、`"2"`、`"A1"`），用于与 KiCad 焊盘号配对；去掉前导零后比较 |
| 6 | `x` | 焊盘中心 X，单位 **mil** |
| 7 | `y` | 焊盘中心 Y，单位 **mil**，**Y 轴向上** |
| 8 | `rotation` | 焊盘自身旋转角度（度） |
| 9 | `hole` | 通孔信息，如 `null` 或 `["ROUND", diameter_mil, ...]` |
| 10 | `[shape, w, h, ...]` | 形状：`RECT`/`ROUND`/`ELLIPSE`/`POLY` 等；`shape[1]` 为宽(mil)、`shape[2]` 为高(mil)；`POLY` 时 `shape[1]` 是轮廓点数组（取包围盒作为宽高） |

示例（实测 C25804 的 R0603 封装）：

```json
["PAD","e7",0,"",1,"2",29.66,0,0,null,["RECT",31.751,34.016,0],[],-0.005,0,90,1,0,2,2,...]
["PAD","e8",0,"",1,"1",-29.66,0,0,null,["RECT",31.751,34.016,0],[],0.005,0,90,1,0,2,2,...]
```

**符号 `PIN` / `ATTR` 记录**：

```json
["PIN","e3",1,1,20,0,10,180,null,0,0]
["ATTR","e4","e3","NAME","2",0,0,5,-4.91498,0,"st2",0]
["ATTR","e5","e3","NUMBER","2",0,0,15,-0.91498,0,"st3",0]
```

- `PIN`：`["PIN", pin_id, ?, ?, x, y, ...]`，x/y 为该引脚的坐标（mil）。
- `ATTR`：`["ATTR", attr_id, pin_id, "NAME"|"NUMBER", text, ...]`，`NAME` 是引脚名（如 `A`/`K`/`G`），`NUMBER` 是显示的引脚号（与封装 `PAD.number` 对应）。插件以 `NUMBER` 为准，忽略未编号引脚。

#### B. 兼容的经典格式（旧封装文档或经典接口）

部分旧封装的 `dataStr` 是 JSON 对象字符串：

```json
{
  "head": { "docType": "4", "c_para": { "package": "SOT-23-3_...", "pre": "U?" }, "x": 4000.0005, "y": 3000, "uuid": "...", "uuid_3d": "..." },
  "canvas": "...",
  "shape": ["PAD~RECT~4004.863~3003.74~4.2126~2.3622~1~~1~0~...~gge1002~0~~Y~...", "..."],
  "layers": ["1~TopLayer~#FF0000~..."]
}
```

- 单位：**10 mil**（canvas unit，0.254 mm），Y 轴向下。
- `PAD~` 形状按 `~` 分割后的索引：`2`=x、`3`=y、`4`=width、`5`=height、`6`=layer、`8`=number、`9`=hole 半径、`11`=rotation。
- 焊盘坐标要减去 `head.x`、`head.y` 原点。
- 符号 `P~` 形状用 `^^` 分段：第 0 段 `P~show~locked~spice_number~x~y~rotation~gId~id`；第 3 段第 4 项为引脚名；第 4 段第 4 项为显示引脚号。
- 若 `head.x` / `head.y` 缺失，经典封装无法正确读取（视为错误）。

### 单位换算（供 KiCad 匹配用）

- EasyEDA Pro：坐标/尺寸单位是 mil，且 Y 向上。
  换算到 mm：`mm = mil × 0.0254`；转 KiCad 坐标需翻转 Y（`y_kicad = -y_pro`）。
  插件内部先转成经典 canvas unit（`canvas = mil / 10`，Y 取反），再按 `mm = canvas × 0.254` 转 mm。
- 经典格式：单位 10 mil，Y 向下：`mm = canvas × 0.254`。
- 封装名：取 `result.display_title`（或 `result.title`）；批量查询结果里取 `footprint.display_title`。
- 封装层号（Pro）：`1` 顶层、`2` 底层、`12` 多层（通孔）；封装本体轮廓在 Pro 为 layer `48`，经典格式为 layer `99`。

### 错误处理

- 不存在：HTTP 200 + `{"success": false, "code": 404, "message": "Component not found"}`（实测）；HTTP 404 同样按“无此文档”处理。
- 其它 `success: false` / 无布尔 `success` / 非 JSON / 非对象响应：暂时性失败，可重试。
- `success:true` 但 `result` 为空（`null` / `{}` / `[]` / `""`）→ 无该器件（`none`）。
- 解析封装时若读不到任何有效 PAD → 视为错误/不可用；解析符号时 `DOCTYPE` 不是 SYMBOL 或无有效编号 PIN → 视为不可用。

---

## 9. 接口 8：EasyEDA 经典接口（旧，不推荐线上使用）

插件当前**线上只用 Pro 接口（接口 6、7）**；经典接口只保留在开发夹具抓取脚本 `tools/jlcfootprint/fetch_easyeda_fixture.py` 与历史响应夹具中，用于对照/离线测试。

### 9.1 按 LCSC 编号取符号 + 封装（一次返回两者）

```
GET https://easyeda.com/api/products/{lcsc}/components
```

响应结构（`tests/fixtures/jlcfootprint/easyeda/C2132.json` 等）：

```json
{
  "success": true,
  "code": 0,
  "result": {
    "uuid": "ccf8e53d3ab4049768bfbb7ede581612",
    "title": "2SA812_C2132",
    "description": "2SA812 300~400",
    "docType": 2,
    "szlcsc": { "number": "C2132", "stock": 2500, "price": 0.089719, "url": "..." },
    "lcsc": { "number": "C2132", "stock": 0, "price": 0.0169, "url": "...", "image": "..." },
    "tags": ["Bipolar Transistors - BJT"],
    "updated_at": "...",
    "dataStr": { "head": { "c_para": { "pre": "Q?", "name": "2SA812_C2132", "package": "SOT-23-3_L2.9-W1.6-P1.90-LS2.8-BR", "Supplier Part": "C2132", ... }, "puuid": "b3b82869fa924bae820e3a6cfb44d689", "uuid": "..." }, "shape": ["P~...", "PAD~...", ...] },
    "packageDetail": {
      "uuid": "b3b82869fa924bae820e3a6cfb44d689",
      "title": "SOT-23-3_L2.9-W1.6-P1.90-LS2.8-BR",
      "docType": 4,
      "dataStr": { "head": { "x": 4000.0005, "y": 3000, "c_para": { "package": "...", "pre": "U?" } }, "shape": ["PAD~...", ...] }
    },
    "thumb": "//image.easyeda.com/components/{uuid}.png"
  }
}
```

- 符号：`result.dataStr`（经典对象：`head` + `shape` 字符串数组）。
- 封装：`result.packageDetail.dataStr`（`head.x/head.y` 为原点，`shape` 里 `PAD~` 记录焊盘；`packageDetail.uuid` 即 puuid）。
- 不存在：HTTP 200 + `{"success": false, "code": 404, "message": "Component not found"}`；`success:true` 但 `result` 为空 → 没有该器件。
- `result.dataStr.head.c_para` 里还有 `Manufacturer`、`Manufacturer Part`、`Supplier`、`Supplier Part`、`JLCPCB Part Class`、`Datasheet`、`3DModel` 等参数。

### 9.2 按 puuid 取封装的经典接口

```
GET https://easyeda.com/api/components/{puuid}
```

旧封装在该地址上返回经典对象格式（`result.dataStr` 为 `{head, shape}` 对象）；Pro 主机 `https://pro.easyeda.com/api/components/{puuid}` 的文档解析器同时兼容 Pro 文本与经典对象两种格式。

> 注：经典接口限流严格（约 1.5 秒间隔 18 次后 403），且插件 `easyeda_client.py` 明确不再调用经典主机；新开发直接使用 Pro 接口即可。

---

## 10. 接口 9：预构建元件 SQLite 数据库下载

本项目 v1 复用参考插件发布在 GitHub Pages 的 SQLite FTS5 数据库，支持约百万级目录的离线关键词搜索。接口 1–3 的批量采集流程用于参考上游目录来源。

### 10.1 文件与 URL 规则

基础地址：

```
https://bouni.github.io/kicad-jlcpcb-tools/
```

| 库名（`dblib.LIBRARY_CONFIGS`） | 数据库文件名 | 分块数哨兵文件 | 说明 |
|------|------|------|------|
| `current-parts`（默认） | `current-parts-fts5.db` | `chunk_num_current_parts_fts5.txt` | 近一年内有库存的元件 |
| `all-parts` | `parts-fts5.db` | `chunk_num_fts5.txt` | 全部历史元件 |
| `basic-preferred` | `basic-parts-fts5.db` | `chunk_num_basic_parts_fts5.txt` | 仅 Basic + Preferred |
| `empty` | `empty-parts-fts5.db` | `chunk_num_empty_parts_fts5.txt` | 空库 |

下载流程（参考 `library.py` + `common/filemgr.py`）：

1. `GET {base}{sentinel}` → 纯文本整数 N（当前实测：current=3、all=12、basic=1）。
2. 对 `i = 1..N` 依次下载分块：
   ```
   {base}{db_name.replace(".db", ".db.zip.")}{i:03d}
   ```
   例如：`https://bouni.github.io/kicad-jlcpcb-tools/current-parts-fts5.db.zip.001`、`.002`、`.003`。
3. 按序号**顺序拼接**所有分块 → 得到一个 zip 文件（内含同名 `.db` 文件）→ 解压得到 SQLite 文件。
4. 支持断点续传：进度文件记录已完成分块序号，已存在分块用 `HEAD` 的 `Content-Length` 校验大小。

**本项目更新约定**：`chunk_num_*.txt` 仅提供分块数量，`Content-Length` 仅校验大小。M0 验证远端版本清单或各分块是否提供足以标识同一快照的可靠标识。缺少可靠标识时，通过一次手动下载重新获取完整候选库，按内容指纹与当前库比较。续传仅重用可确认属于同一快照的分块。拼接、解压、SQLite 完整性及 schema 校验均通过后才原子启用，保留可用旧库直至切换成功。

### 10.2 FTS5 数据库表结构（`common/partsdb.py`）

```sql
CREATE VIRTUAL TABLE parts USING fts5 (
    'LCSC Part',
    'First Category',
    'Second Category',
    'MFR.Part',
    'Package',
    'Solder Joint' unindexed,
    'Manufacturer',
    'Library Type',
    'Description',
    'Datasheet' unindexed,
    'Price' unindexed,
    'Stock' unindexed
, tokenize="trigram");

CREATE TABLE mapping ( 'footprint', 'value', 'LCSC' );
CREATE TABLE meta ( 'filename', 'size', 'partcount', 'date', 'last_update' );
CREATE TABLE categories ( 'First Category', 'Second Category' );
```

- 插件搜索通过 FTS5 的 `MATCH` 在 `parts` 表上做关键词/编号/封装等过滤，支持 trigram 子串匹配。
- 目录没有 `attributes` 列。v1 基础搜索可以匹配 `Description` 已有的参数文本。结构化参数来自接口 4 的 `attributes[]`，范围筛选不应把未缓存详情的元件当作已验证匹配。
- `Price` 在 2026-12-18 实际发布的 `current-parts` 库中是**紧凑文本**，例如 `1-199:0.018,200-599:0.015,600-3999:0.013,4000-:0.011`；`-` 后留空表示无上限，多个档位用逗号分隔。参考实现旧版/文档中的 JSON 形式 `[{"qFrom":1,"qTo":999,"price":0.0017}, ...]` 仍可能出现在旧夹具中，解析器须同时兼容两种格式。
- `Solder Joint` 列在真实发布库中实际返回 SQLite INTEGER（样例均为 `0`），并非文本。其它列应按动态 SQLite 标量类型读取，不能假设所有列都是 TEXT；`Stock` 按整数处理。
- `Library Type` 取值：`Basic` / `Preferred` / `Extended`。
- 这套发布数据本身是每天由接口 1~3 抓取并转换生成的（`db_build/jlcparts_db_convert.py` + `.github/workflows/update_parts_database.yml`）；构建端还会从 `http://z2amiller.github.io/kicad-jlcpcb-tools` 拉取历史 `cache.sqlite3`（哨兵 `cache_chunk_num.txt`）增量更新。自建时只需关注上面的发布库即可。

#### 10.2.1 M0 对公开发布库的实测（2026-12-18）

- 哨兵实测：`current-parts=3`、`all-parts=12`、`basic-preferred=1`、`empty=1`（对应文件 `chunk_num_current_parts_fts5.txt`、`chunk_num_fts5.txt`、`chunk_num_basic_parts_fts5.txt`、`chunk_num_empty_parts_fts5.txt`）。
- 分块响应为 HTTP 200，带 `Content-Length`、`ETag`、`Last-Modified`、`Accept-Ranges: bytes`。`current-parts-fts5.db.zip.001` 当时 `Content-Length: 80000000`，`ETag: "6b253365-4c4b400"`，`Last-Modified: Fri, 18 Dec 2026 13:21:41 GMT`。这些头部只能作为单个进行中候选的续传保护，不是内容清单或快照哈希。
- 公开目录未发现可用的 `manifest.json`、`latest.json` 或分块 `.sha256`。因此“分块数相同/ETag 相同”不能作为“已是最新”的证明；更新一律下载完整候选、拼接解压、校验 SQLite 与 FTS5 schema，再原子启用。
- 完整下载并启用 `current-parts` 实测：840,505 行，SQLite 文件 849,039,360 字节；候选文件 SHA-256 为 `88b13a3043a4915edce870ed2ec4170bcde7f383094b3c81ace36fe65497ddab`。`meta` 中 `partcount=840505`、`date=2026-12-18`。

---

## 11. 字段映射：接口数据 → KiCad 元件字段

| 接口来源 | 字段 | KiCad / 匹配用途 |
|----------|------|------------------|
| 接口 2/4 | `componentCode` | 封装/符号的 `LCSC` 字段（如 `C25804`） |
| 接口 2/4 | `componentModelEn` | 厂家型号（`MFR.Part` / `MPN`） |
| 接口 2/4 | `componentBrandEn` | 制造商（`Manufacturer`） |
| 接口 2/4 | `componentSpecificationEn` | 封装名/规格（`Package`），用于筛选与封装匹配参考 |
| 接口 2/4 | `describe` | `Description` |
| 接口 2/4 | `componentLibraryType` | `Library Type`：`base`→Basic、`expand`→Extended |
| 接口 2 | `preferredComponentFlag` | Preferred |
| 接口 2/4 | `dataManualUrl` | `Datasheet` 链接（缺失时接口 2 用 `https://jlcpcb.com/partdetail/{urlSuffix}` 回退） |
| 接口 2/4 | `componentPrices`/`prices`/`jlcPrices` | `Price` 阶梯（`startNumber`/`endNumber`/`productPrice`，`endNumber=-1`→无上限） |
| 接口 2/4 | `stockCount` | `Stock` |
| 接口 4 | `attributes[]` | 额外参数（名称→值），可写自定义字段或详情展示 |
| 接口 4 | `componentProductType`、`assemblyProcess` | 装配限制判断（标准/经济、SMT 等） |
| 接口 6 | `product_code` | 与 `componentCode` 对应 |
| 接口 6 | `footprint.uuid` | EasyEDA 封装 uuid，用于接口 7 取封装几何 |
| 接口 6 | `footprint.display_title` | EasyEDA 封装名（如 `R0603`、`SOT-23-3_...-BR`，名字后缀可辅助判断 1 脚方向） |
| 接口 6 | `attributes.Symbol` | EasyEDA 符号 uuid，用于接口 7 取引脚定义 |
| 接口 6 | `attributes.Manufacturer Part`、`Supplier Footprint`、`JLCPCB Part Class`、`Datasheet`、各参数键 | 可与接口 4 的参数/型号交叉校验 |
| 接口 7 | `result.display_title`、`model_3d` | 封装名、3D 模型信息 |
| 接口 7 | `dataStr` 里的 `PAD` 记录（`number/x/y/rotation/hole/shape/layer`） | 与 KiCad 封装焊盘按编号配对，计算元件在 JLC 贴装视角下的旋转角/封装是否匹配/原点等 |
| 接口 7 | `dataStr` 里的 `PIN`/`ATTR` | 符号引脚编号与名称（`NAME`/`NUMBER`），用于引脚功能匹配与极性判断 |

### KiCad 11 原理图放置的数据约定

- 以 LCSC 编号关联本地记录、详情及 EasyEDA 文档。符号的图形和引脚、封装及 3D 引用取自用户确认的资产。EasyEDA UUID 用于源记录和追溯。
- 应用结果使用 `LCSC`、`MPN`、`Manufacturer`、`Datasheet`、`Description`、`Value` 和 `Footprint` 字段。`Footprint` 采用最终确认的 KiCad `库名:封装名`，`Reference` 由符号前缀及 KiCad 注释规则确定。采用原生库符号时，可在已验证的实例字段路径补充料号字段，或准备带这些字段的项目符号。
- 第三方请求只携带所需的料号、搜索词或资源标识。目标 KiCad 实例、原理图文档、图页、落点和放置结果由本地宿主与 KiCad 处理。验收覆盖官方库匹配和 EasyEDA 回源两种来源，以及字段在放置、撤销及保存重开后的行为。

---

## 12. 参考实现源码位置（kicad-jlcpcb-tools）

| 主题 | 文件 |
|------|------|
| JLCPCB Token、分类、列表、筛选计数、限速 | `common/jlcapi.py`（常量 `BASE_URL`、`FILTER_URL`） |
| LCSC 详情接口、文件下载、PDF/位图校验 | `lcsc_api.py`（`JLC_FILE_URL`） |
| 详情弹窗字段解析、图片/手册优先级 | `partdetails.py` |
| 装配属性补全（`assemblyProcess`、`componentProductType`） | `enrichment/providers.py`、`bom_estimation/assembly_mode.py` |
| EasyEDA Pro 批量查询与文档获取 | `jlcfootprint/easyeda_client.py` |
| EasyEDA 响应解析、`dataStr` 解析、PAD/PIN 字段 | `jlcfootprint/easyeda_parse.py`、`jlcfootprint/README.md` |
| EasyEDA 经典接口与夹具抓取 | `tools/jlcfootprint/fetch_easyeda_fixture.py`、`tests/fixtures/jlcfootprint/` |
| 全量数据库抓取与构建 | `db_build/jlcparts_db_convert.py`、`.github/workflows/update_parts_database.yml` |
| 客户端数据库下载/校验/解压、库配置 | `library.py`、`common/filemgr.py`、`dblib/__init__.py` |
| FTS5 表结构 | `common/partsdb.py` |

---

## 13. 风险与注意事项汇总

1. **非官方接口**：全部为 Web 内部接口，无版本承诺；上线前应做字段缺失/类型变化的容错，并缓存已获取数据（参考插件用 `global.db` / `jlcfootprint-cache.db` 缓存）。
2. **请求头**：尽量带浏览器 UA；JLCPCB POST 需带 `X-XSRF-TOKEN`；`getXSRFToken` 实测返回 404 但会下发 Cookie，不要因状态码丢弃 Cookie。
3. **10 万条上限**：`selectSmtComponentList` 单查询最多返回前 100,000 条；分类过大时用接口 3 按封装拆分（构建端 limit=90000）。
4. **分类名方向**：请求 `firstSortName`=一级/`secondSortName`=二级；响应元件对象 `firstSortName`=二级/`secondSortName`=一级。
5. **分页上限**：`pageSize` 最大 1000；按 `componentPageInfo.pages` 停止，勿请求窗口外页码。
6. **文件下载校验**：文件服务和 CDN 会用 HTTP 200 返回 HTML/JSON 错误体，PDF 校验 `%PDF-`，图片校验魔数。
7. **EasyEDA 批量上限**：`searchByCodes` 每次最多 200 个 LCSC 编号；未返回的编号即未命中（`success:true, result:[]` 不是错误）。
8. **EasyEDA 限流**：Pro 主机 2.5 文档请求/秒以内较稳；403/429/5xx 按 `Retry-After` 或 60/120/240 秒退避，连续 3 次失败应停手熔断。
9. **坐标与单位**：Pro `PAD` 是 mil、Y 向上；经典格式是 10 mil、Y 向下；插件统一转 mm 后与 KiCad 焊盘（mm、Y 向下）比对。
10. **字段可能为空**：`jlcPrices`、`buyPrices`、`dataManualUrl`、`minImage`、`dataManualFileAccessId`、`productBigImageAccessId` 等均可能为 `null` 或空字符串，需逐项判空；`componentProductType` 未知值不要强行归类。
11. **验证日期**：本文标注“实测”的响应基于 2026-12-18 的线上请求（示例编号 `C25804`）；接口行为可能随时调整。
