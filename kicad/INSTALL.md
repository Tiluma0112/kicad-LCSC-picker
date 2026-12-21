# LCSC Picker · KiCad 11 Windows 本地安装

适用于本项目测试的 Windows x64、常规 CPython 3.14 x64 和 KiCad 11。使用 KiCad 的 Python 工具栏入口，计算和界面使用 Release 程序。安装时选定的 Python 解释器需保留，运行依赖随版本目录独立保存。此包为本地测试包，未签名，未上架 PCM。不要从不可信来源运行安装脚本。

## 首次安装

保存工程并关闭旧版选择器和相关 KiCad 实例。将 ZIP 解压到普通目录，在解压目录打开 PowerShell。确认 KiCad 的插件 API 已启用，Python 解释器已配置。以下路径使用本机目录，可按实际位置调整。

~~~powershell
python .\install.py install --source '<数据目录，如 .\target\catalog-full-data>' --cli '<kicad-cli.exe 路径>'
python .\install.py verify
~~~

在开发仓库根目录可直接执行 `python .\kicad\install.py install`。安装器会从当前工作区组装同一套 Release 文件。解压包方式不需要 Rust 工具链和工作区源码。

安装位置默认为用户文档下的 KiCad\11.0\plugins\com.lcscpicker.kicad11，尊重 KICAD_DOCUMENTS_HOME。自定义插件父目录可加 --plugins，之后校验、升级和回滚也要传入同一目录。安装器不会更改 KiCad 安装目录、全局 Python 包和 API 开关。

目录数据独立存放在 %LOCALAPPDATA%\LCSC-Picker\data。首次安装从 --source 复制 catalog.db 和 kicad-index.json，如存在则同时复制 kicad-index.bin（LKI1 二进制加速侧车）、cache.db 和快捷键设置。SQLite 使用一致性备份。安装包不包含元件目录、远程文档、项目或用户凭据。已有完整数据目录可通过 --data 指定，安装不会覆盖其中的数据。换电脑时请按本机库路径重新生成索引。

日常操作、侧栏预览与常见问题排查请参见同目录的 [USAGE.md](USAGE.md)。

重开 KiCad 检查原理图和 PCB 工具栏。双开冲突时可在启动前使用同目录的 start-isolated.ps1。安装包内的版本指针和路径与本机绑定，移动插件应重新安装。

## 升级和回滚

先关闭旧选择器及相关 KiCad 实例，避免旧常驻进程继续接受唤醒。在新版包解压目录运行以下命令。

~~~powershell
python .\install.py upgrade
python .\install.py verify
~~~

安装器检查依赖导入、两个 Rust 程序的命令行入口和 KiCad CLI 主版本。检查通过后原子切换 active.json。校验失败保留旧指针。需要恢复上一版时运行以下命令。

~~~powershell
python .\install.py rollback
python .\install.py verify
~~~

回滚只切换程序版本。用户数据、工程和项目级库不会自动回退。已安装版本保留在 versions 下。升级后可在退出所有相关进程后归档不再被 active.json 引用的旧版本。卸载时仅移走插件目录，保留独立数据。入口错误可检查数据目录 logs\last-error.txt。
