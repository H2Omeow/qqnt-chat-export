# Windows 使用与实机验证

预编译包由 CI 的 `windows-latest`（x64）与交叉构建（arm64）生成：

- `qqnt-desktop-<ver>-windows-x86_64.zip` / `-windows-aarch64.zip`：解压即用，无需安装。
- `qqnt-desktop-<ver>-windows-x86_64-setup.exe`：Inno Setup 安装包（当前用户目录，无需管理员）。

## 首次运行

1. 解压/安装后运行 `qqnt-desktop.exe`。
2. SmartScreen 提示「Windows 已保护你的电脑」时：更多信息 → 仍要运行（本项目不做代码签名，见 `docs/SIGNING.md`）。
3. 数据目录默认自动探测：
   - `%APPDATA%\Tencent\QQ\nt_qq_*`
   - `%USERPROFILE%\Documents\Tencent Files\...\nt_qq`
   也可把 `nt_db` 目录直接拖进窗口，或点「数据目录…」选择。
4. 点击「准备数据」：程序会 `SuspendThread` 暂停 QQ、读取 `nt_msg.db`/`group_info.db`/`profile_info.db`、恢复 QQ，再流式解密并在内存中扫描 16 字节密钥。

## 密钥提取（Windows）

- 默认自动扫描 `qq.exe` 可读内存；若提示找不到密钥，先确认 QQ 正在运行且登录过。
- 「以管理员读取内存（授权）」按钮会通过 UAC 提权后重试（对 QQ 进程的 `ReadProcessMemory` 需要相应权限）。
- 也可自行拿到密钥后用 `--key-file key.txt`。

## 实机验证清单

- [ ] `qqnt-desktop.exe --version` 输出对应版本号
- [ ] 能探测到数据目录，点「准备数据」后群/好友列表出现
- [ ] 选择群 → 加载消息，列表可滚动、搜索高亮可用
- [ ] 打开图片查看器、上下张、保存
- [ ] `--cli --group <群号> --start <日期>` 能导出 txt/json/html/csv xlsx/pdf
- [ ] 退出时勾选「退出时清理」后，工作目录的 `*.plain.db` 被删除

## 已知差异

- Windows 下没有测试过 `silk_v3_decoder` 的一键安装；需要语音转 WAV 时，把 `silk_v3_decoder.exe` 放进 `PATH` 即可（README「语音」）。
- 未做代码签名，SmartScreen 提示属预期。
