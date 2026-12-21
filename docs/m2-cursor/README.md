# M2 原理图工具栏交互验收

2026-12-19，Windows，中文 KiCad 11.0.0-rc1-260-g57c10c0b43，独立 eeschema.exe，测试工程 M2Cursor，图页 /Child/。从本地全量目录选用 C25804，原生符号 Device:R，10k，封装 Resistor_SMD:R_0603_1608Metric。

## 复测

在项目根目录使用普通用户 PowerShell，准备工作见[本机依赖](../../MANUAL_TEST_M1.md#13-kicad-11-原理图坐标放置)。开发插件指向当前工作区。需要目录数据库、已构建的选择器、Python 3.14、开发版 kipy 和已配置的 KiCad 11。

```powershell
$env:PYTHONPATH = "$PWD\target\tmp\kicad-python-src;$PWD\target\kicad-deps"
python kicad/stage.py
python kicad/test_cursor.py
.\kicad\test-toolbar.ps1
```

启动器在 Windows 普通临时目录创建独立配置、插件、托管环境、选择器副本和两页测试工程。默认离线，首次预填 C25804。每次启动脚本生成新的目录。已有索引也会复制，约 164 MiB。普通临时目录应与 KiCad 处于同一完整性级别，本机不应将 TEMP 指向低完整性的工作区。没有改动系统 ACL、原有用户插件、全局库表或令牌校验。

1. 双击 Child，点击工具栏蓝色芯片图标。首次启动等待 KiCad 托管环境就绪。
2. 点击选用，核对 M2Cursor · /Child/ 和符号封装，确认跟随光标放置。系统剪贴板将被替换。无需手工 Ctrl+V，无需先点击画布取得焦点。
3. 第一轮按 Esc。第二轮重新启动选择器，按 R 后单击，再按一次 Ctrl+Z。第三轮直接单击，再按一次 Ctrl+Z。每个检查点由测试操作保存，插件自身不保存。
4. 使用 KiCad CLI 的 sch export netlist 读取旋转落点快照，检查 R1、C25804、MPN 0603WAF1002T5E、制造商、封装和 /Child/。本次导出均已核对。CLI 打印注册表写入权限警告，仍生成了网表。

| 保存检查点 | 子图页 | 根图页 |
|---|---|---|
| [Esc 取消](cancel/Child.kicad_sch) | 0 个符号，无粘贴文本 | [0 个符号](cancel/M2Cursor.kicad_sch) |
| [旋转后落点](rotated/Child.kicad_sch) | R1，100.33 × 76.20 mm，90° | [未变](rotated/M2Cursor.kicad_sch) |
| [一次撤销](undo/Child.kicad_sch) | 与取消快照逐字节相同 | [未变](undo/M2Cursor.kicad_sch) |
| [直接落点](plain/Child.kicad_sch) | R1，133.35 × 86.36 mm，0° | [未变](plain/M2Cursor.kicad_sch) |
| [再次单步撤销](plain-undo/Child.kicad_sch) | 与取消快照逐字节相同 | [未变](plain-undo/M2Cursor.kicad_sch) |

## 实现与限制

工作区内首个托管解释器为低完整性，KiCad 进程为中完整性，连接被拒绝。独立普通临时目录下 IPC 成功。该构建未处理 kiapi.common.commands.RunAction。宿主通过 IPC 校验项目和有序图页路径，核对前台窗口、进程和标题，再写入带新 UUID 的原生选区片段，回读剪贴板内容，动态查找编辑菜单并向原窗口提交粘贴命令。未注入全局快捷键。当前匹配中文简体或英文菜单及 Ctrl+V，找不到唯一命令时提示手动粘贴。

[最后一次交接日志](handoff.txt) 依次记录工程、图页、窗口句柄与进程、编号、动态命令 ID、交接后前台是否一致。命令入队本身不能证明已进入预览，验收采用画布观察与保存快照。中间一次额外确认未观察到预览，也没有新报错，原因未确定。增加交接日志后再次从工具栏启动，看到原有搜索和高亮，完成直接落点和撤销。系统剪贴板为共享资源，仍存在提交与编辑器读取之间被替换的可能。

当前工具栏只配置 C25804、C14663 两种模板。上述光标实测限于 C25804，C14663 已通过离线片段及独立坐标测试。未覆盖多个同时工作的编辑器、重复子页实例、镜像或其它构建。
