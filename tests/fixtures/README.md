# 离线测试夹具来源

这些文件只用于离线测试，不是插件安装包。第三方内容版权归原权利人；公开响应中的版权声明保持原样。

| 文件 | 来源与说明 |
|---|---|
| `catalog/detail-C25804.json` | 2026-12-18 公共 LCSC `getComponentDetail` 对 C25804 的实际响应。 |
| `catalog/detail-C7426.json` | 2026-12-18 公共 LCSC `getComponentDetail` 对 C7426（NE5532DR，SOIC-8）的实际响应。 |
| `catalog/detail-C2132.json` | 2026-12-18 公共 LCSC `getComponentDetail` 对 C2132（2SA812，SOT-23，晶体管，Extended）的实际响应。 |
| `catalog/detail-invalid.json` | 对非法编号的实际 `code:400` 错误响应。 |
| `catalog/empty-parts-fts5.db.zip.001` | 上游公开 `empty-parts-fts5.db.zip.001`，用于 zip/SQLite/FTS5 schema 测试。 |
| `easyeda/fp-R0603.json` | 2026-12-18 直接按公开文档 UUID `b44c1b381d26462586b8a8d9fac22ec8` 获取的 EasyEDA Pro `FOOTPRINT` 文档。 |
| `easyeda/sym-R0603.json` | 同时按公开文档 UUID `1eab50de005c4ea7b3f97449e24958e7` 获取的 Pro `SYMBOL` 文档。 |
| `easyeda/classic-C7426.json` | 2026-12-18 从公开旧接口 `https://easyeda.com/api/products/C7426/components` 保存的原始响应，用于取证与派生；产品运行时不上线调用经典接口。 |
| `easyeda/fp-SOP8-C7426-derived.json` | **派生夹具，不是原始 Pro 文档。** 从 `classic-C7426.json` 中公开发布的 `packageDetail.dataStr` 取真实 8 个焊盘的中心/尺寸/编号/层与顶部丝印，按 Pro `FOOTPRINT` 文本格式转换坐标单位；另按标题体宽/长补一个 Fab 外框。`uuid` 明确写为 `derived-C7426-classic-pad-geometry`，`description` 标注了派生来源。它用于验证 SOP-8 原生直配和封装转换，不用于声称拿到了该器件的原始 Pro 响应。 |
| `easyeda/classic-C2132.json` | 从公开旧接口 `https://easyeda.com/api/products/C2132/components` 保存的 SOT-23 原始响应；`packageDetail.uuid` 为 `b3b82869fa924bae820e3a6cfb44d689`。 |
| `easyeda/fp-SOT23-3-C2132-derived.json` | **派生夹具。** 从 `classic-C2132.json` 的 `packageDetail.dataStr` 提取真实 3 个 SMD RECT 焊盘（位置、尺寸、编号、层）和丝印 TRACK，按 Pro `FOOTPRINT` 文本格式转换；`uuid` 明确为 `derived-C2132-classic-pad-geometry`，`description` 标注派生来源。用于验证 SOT-23-3 原生直配、近义封装降权与封装转换，不声称是原始 Pro 文档。 |
| `easyeda/searchByCodes-*.json` | 2026-12-18 复测批量接口的实际空结果，保留作为接口偏差证据；`request.json` 为请求体。 |
| `images/C25804-front.jpg` | 2026-12-19 从公开大图文件访问 ID `8821087581136486400`（C25804 详情 `productBigImageAccessId`）下载的真实正面商品图，74,747 字节 JPEG，仅用于实拍图解码/缩放与优先级测试。 |
| `images/C14663-front.jpg` | 2026-12-19 从公开大图文件访问 ID `8821089380031389696`（C14663 详情 `productBigImageAccessId`）下载的真实正面商品图，78,219 字节 JPEG，用于离线解码测试与真实联网预览对照。 |

派生算式：经典封装的 `x/y/width/height` 以 10 mil canvas 单位计，先减 `head.x/head.y`，乘 10 转为 mil，再将 Y 取反放到 Pro 的 Y 向上坐标；转换器读入后再按 Pro→KiCad 规则换算为毫米、Y 向下。因此 `fp-SOP8-C7426-derived.json` 的焊盘中心约在 `(±1.905, ±0.635)` 与 `(y=±2.599944)`，间距 1.27 mm，排距约 5.20 mm。

夹具中的 `Price` 紧凑格式、真实目录动态 SQLite 类型和 EasyEDA 批量接口偏差记录于 `API.md` 与 `DESIGN_REQUIREMENTS.md`。
