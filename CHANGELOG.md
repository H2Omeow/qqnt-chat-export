# 更新日志

本项目遵循语义化版本。发布在 [Releases](https://github.com/H2Omeow/qqnt-chat-export/releases)，
每个标签都会在 4 种原生 runner（Linux/Windows × x86_64/aarch64）上重新构建并附带 SHA256SUMS。

## v0.8.3

- 以 root 权限读取内存（可选）：
  - GUI 左侧新增「以 root 读取内存（授权）」按钮，通过 `pkexec`（Polkit 弹窗）或 `sudo -A`（zenity/kdialog 密码框）请求一次授权；只读取 QQ 进程内存，密钥以 0600 写入 `~/.qqnt-key` 并 chown 回当前用户。
  - 新增 root 助手命令 `sudo qqnt-desktop --cli --extract-key [--db-dir DIR] [--key-out FILE] [--owner UID:GID]`。
  - 密钥提取失败的提示里补充 Ubuntu `yama ptrace_scope` 的处理方式。

## v0.8.2

- 打包修复：GitHub Actions 的 artifact 会丢失可执行位，导致 tar.gz/AppImage 里的 `qqnt-desktop`
  没有执行权限（需要手动 `chmod +x`）。发布流程现在会在打包前恢复可执行位，并重建 `.deb`
  以确保 `/usr/bin/qqnt-desktop` 可执行。

## v0.8.1

- 密钥提取提速与可观测性：
  - 只扫描持有 `nt_db` 的主 QQ 进程（跳过 `--type=`/crashpad/zygote 等辅助进程），候选量大约减半。
  - 先尝试「长度恰为 16 的可打印字符串」（真实密钥的常见形态，通常几秒内命中），失败后才做全量滑动窗口，并每 20 万候选打印进度。
  - 仍未命中时提示检查 `kernel.yama.ptrace_scope`、用 `--key-file` 复用已保存密钥。
- 转发消息展开：详情面板可展开合并转发（JSON）与旧版转发（XML）的标题/正文。
- 修复密钥校验的页偏移错误：此前把第 1 页错当成 `data[16..4112]`（应为 `data[0..4096]`），导致内存提取永远无法命中；现在提取通常 1–3 秒完成，并新增该布局的回归测试。
- 修复列表行交互顺序（先绘制内容再注册点击/悬停）。

## v0.8.0 — 2026-12-06

- 消息列表改为**虚拟滚动**：只绘制可见行，长会话（数千条）滚动和搜索都保持流畅。
- 搜索增强：命中文本**黄色高亮**（当前命中更亮）、`▲/▼` 与回车在命中之间跳转，显示 `n/N`。
- **日期跳转**：侧栏按天按钮直接跳到该天第一条消息；消息详情里回复条目带「跳到原消息」。
- **CSV 导出**（Excel 兼容，带 BOM）与 `media.zip`（把 `media/` 里的媒体打包，便于分享）。
- 图片/语音/视频/文件条目支持「打开」与「目录」，消息详情可展开**原始数据**（JSON/XML/hex）。
- 修复长消息在固定行高下覆盖下一行的问题（改为单行截断）。
- 测试总数 16。

## v0.7.2 — 2026-12-06

- 修复 release 二进制兼容性：`ubuntu-latest` 已升级到 glibc 2.43，导致 v0.7.0/v0.7.1 的
  Linux x86_64 二进制在 Debian 12/13、Ubuntu 22.04/24.04 上报 `GLIBC_2.43 not found`。
  现在 x86_64 构建固定使用 `ubuntu-22.04`（glibc 2.35），AppImage/deb 同步。
- README 标注预编译二进制的 glibc 要求；其他发行版可从源码构建。

## v0.7.1 — 2026-12-06

- 「检测 QQ 数据目录」按钮改为循环切换多个候选账号目录（多开/多账号时会记录「候选目录 i/n」）。
- 导出器集成测试：TXT/JSON/HTML/stats 的往返校验（HTML 转义、媒体路径、日分段）与日期解析测试，测试总数 15。
- 新增 [docs/SECURITY.md](docs/SECURITY.md)：说明读取/不读取什么、密钥与明文文件的安全边界。

## v0.7.0 — 2026-12-06

- 新增 GUI **演示模式**（`QQNT_DEMO=1`）：合成会话与消息，无需任何真实数据库即可预览界面，也用于文档截图。
- GUI 记住上次使用的数据目录、工作目录与选中的会话，下次启动自动恢复。
- `strip_db` 增加 WAL 重放单元测试；测试总数 12。
- 文档更新：中英文 README 增加界面截图与演示模式说明。

## v0.6.2 — 2026-12-06

- **流式解密**：直接读取加密数据库，边读边重放 WAL，只写明文副本；不再生成 1024 字节头快照和整库 `.clear.db`，
  临时磁盘峰值从约 2× 降到约 1× 数据库大小（2 GB 库约 2 GB）。
- 明文缓存按 mtime/大小复用；磁盘检查改为 ~1.1× 估算。
- release 流程修复（读取版本号前先 checkout），修复 v0.6.1 的 release 作业失败。

## v0.6.1 — 2026-12-06

- 版本化发布资产：`qqnt-desktop-<version>-<platform>-<arch>.tar.gz/.zip`、deb、AppImage、`SHA256SUMS`。
- Windows 增加 **setup.exe 安装包**（Inno Setup，per-user 安装，无需管理员权限）。
- README 补充 4 架构说明与安装包用法。

## v0.6.0 — 2026-12-06

- 会话列表升级：头像色块、群/好友标签、条数、**最后一条消息预览**（带缓存）。
- 列表改为自绘行，支持悬停高亮与选中描边。

## v0.5.1 — 2026-12-05

- 消息列表内联**图片/视频缩略图**（Ori 优先、Thumb 兜底，110px 高，等宽等高）。
- 权限与隐私：`~/.qqnt-key`、`~/.config/qqnt-export/state.json` 收紧为 0600。

## v0.5.0 — 2026-12-05

- 过滤：结束日期、按类型（文本/图片/音视频/文件/系统/其它）、正则搜索；GUI 与 CLI 同步支持。
- GUI 中英切换；解析失败段统计；「退出时清理临时文件」。
- CLI 新增 `--end`、`--type`、`--regex`。

## v0.4.0 — 2026-12-05

- 媒体文件导出：把图片、语音、视频、文件复制到 `out/media/`，HTML 内联展示，TXT 标注媒体路径。
- 增量导出（`--since-last`，`~/.config/qqnt-export/state.json` 记录每个会话最后时间戳）。
- 只导出筛选结果；消息详情面板 + 图片预览。

## v0.3.3 — 2026-12-05

- 多架构发布：`ubuntu-24.04-arm`、`windows-11-arm` 原生构建，4 架构资产 + `SHA256SUMS`。

## v0.3.2 — 2026-12-05

- 磁盘检查按实际数据库大小 × 2 计算，准备前拒绝空间不足的操作。

## v0.3.1 — 2026-12-05

- GUI 标题与 `--version` 显示版本号。

## v0.3.0 — 2026-12-05

- 打包：deb、AppImage 与版本化 release 资产。

## v0.2.0 — 2026-12-05

- 首次 GitHub Actions 多平台构建 + 发布工作流。

## v0.1.0 — 2026-12-05

- 首次发布：Rust GUI + CLI，纯 Rust SQLCipher 页解密，群聊与好友私聊导出（TXT/JSON/HTML/stats）。
