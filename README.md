# QQNT 聊天记录导出（Linux / Windows · 只读）

[English](README.en.md) · [更新日志](CHANGELOG.md) · [隐私与安全](docs/SECURITY.md)

把自己电脑上 QQ NT 版（Linux QQ / Windows QQ）的聊天记录导出成 **TXT / JSON / HTML**——不需要重新登录、不修改 QQ 客户端、不实现任何 QQ 协议。工具只做一件事：在 QQ 运行时读取它自己写在本机的数据库文件，从进程内存里取出数据库密钥，解密后导出。

> 为什么做这个：2026 年 11 月，一批通过协议接入 QQ 的框架（NapCat、snowLuma 等）收到腾讯律师函后相继删库。本项目不碰协议、不依赖任何会被下线的外部服务，只依赖 [SQLCipher](https://github.com/sqlcipher/sqlcipher) 和你磁盘上本来就属于你的数据。

> ⚠️ 仅限个人备份自己的数据。不要传播他人聊天内容，并遵守当地法律与 QQ 用户协议。

## 界面预览

| 消息列表 | 图片查看器 |
|---|---|
| ![](docs/screenshot.png) | ![](docs/screenshots/viewer.png) |

> 截图由内置演示模式生成（`QQNT_DEMO=1 ./qqnt-desktop`），聊天内容为合成数据，不含任何真实记录。

## 功能

- **一条命令导出一个群**：快照 → 去 1024 字节头 → 重放 WAL → 解密 → 导出（`./qqnt-export.sh <群号> <起始日期>`）。
- **两种形态**：Python 脚本（`src/`，只依赖标准库 + 自编译 SQLCipher）和 **Rust 桌面 GUI / CLI**（`desktop/`，纯 Rust 实现解密，可跨平台）。
- **只读**：导出前把 QQ 主进程短暂暂停（Linux `SIGSTOP` / Windows `SuspendThread`）拷贝数据库，不会修改 `~/.config/QQ` 里的任何文件。
- **无需重新登录、无注入、全离线**，用你机器上正在使用的账号即可。
- **群聊 + 好友私聊**都支持（`group_msg_table` 与 `c2c_msg_table`）。
- 输出：可搜索的 **HTML**、纯文本 **TXT**、**Markdown**、**JSON**、**CSV**、**Excel (.xlsx)**、可选 **PDF**、单文件 HTML（图片内嵌）、统计 `stats.json`，以及打包媒体文件的 `media.zip`。
- 可选的脱敏导出（长数字打码）与合并转发展开。
- 覆盖常见消息类型：文本、图片、文件、语音、视频、表情、回复、合并转发、卡片、表情包、系统消息。
- 内置密钥提取（内存扫描 + 并行校验）；之后可复用 `~/.qqnt-key`。
- 阅读体验：图片查看器（缩放/平移/保存/切换）、GIF 动图、视频首帧、表情渲染、链接可点、可选中复制、@提及高亮。
- 搜索与成员：群成员面板（按成员筛选）、跨会话全局搜索（命中后一键跳转）。


- 设置与快捷键：主题（跟随/浅/深）、界面缩放、`Ctrl+F` 搜索、`Ctrl+↑/↓` 命中跳转、`Esc` 关闭、`F5` 重新加载、`Ctrl+E` 导出。
- 统计：每日/类型/发言人排行/活跃时段热力条。

## Windows / macOS

- **Windows 10/11**：下载 `qqnt-desktop-<ver>-windows-x86_64.zip` 解压即用，或 `...-setup.exe` 安装；首次运行 SmartScreen 可能提示，选择「更多信息 → 仍要运行」。实机步骤与验证清单见 [`docs/WINDOWS.md`](docs/WINDOWS.md)，签名说明见 [`docs/SIGNING.md`](docs/SIGNING.md)。
- **macOS**：暂无预编译包（CI 的 macOS runner 在当前账号下无法启动）；`cd desktop && cargo build --release` 自行构建，若 Gatekeeper 拦截可 `xattr -dr com.apple.quarantine qqnt-desktop`。

## 已知限制

- **SILK 语音**：QQ 的声音文件是腾讯 SILK v3（扩展名常为 `.amr`），需要 `silk_v3_decoder` 转 WAV；本程序会自动找 `PATH` 里的 `silk_v3_decoder`，转好 24 kHz 单声道 WAV 后交给系统播放器。未安装时给出提示（见下文「语音」）。
- 预编译包未做 Windows 代码签名，SmartScreen 会提示；macOS 暂无预编译包（可 `cargo build --release` 自建）。
- 数据库索引损坏时可用 `--cli --repair-index` 重建明文库（不可恢复真正损坏的表页，会跳过）。
- 解密参数自探测覆盖 `kdf_iter` 与 HMAC 算法；页面大小仍固定 4096（QQNT 常见取值）。
- **增量解密**：解密状态记录在 `工作目录/decrypt_state.json`（源库大小 + 已应用到的 WAL 偏移）。QQ 追加新 WAL 后只解密新增帧并写回明文库；库被 checkpoint/重写时自动回退到全量解密。
- 表情包：系统表情名（能在 `words.json` 里找到的）直接渲染为图片；表情商店里没有本地资源的贴纸回退为文字。

## 环境要求

- Linux（x86_64 / aarch64）或 Windows 10/11（x86_64 / arm64），已安装 QQ NT 并**正在运行、已登录**（密钥只存在内存里）。
- Python 版：Python 3.8+、`gcc`、`make`、OpenSSL 开发头文件（`libssl-dev`）、`git`。
- Rust 版：`cargo`（Windows 用 MSVC 工具链）。
- 官方 Linux x86_64 预编译二进制要求 glibc ≥ 2.35（Ubuntu 22.04+ / Debian 12+）；ARM64 为 glibc ≥ 2.39。其他发行版请自行 `cargo build --release`。
- 磁盘：按你的数据库实际大小估算——Rust 版采用流式解密（直接读加密库、边读边重放 WAL、只写明文副本），临时峰值约等于数据库总大小（例如 2 GB 的 `nt_msg.db` 峰值约 2 GB），准备数据前会按实际大小检查剩余空间；GUI 里有「清理临时文件」按钮。

## 下载与安装（预编译）

不想自己编译的话，从 [Releases](https://github.com/H2Omeow/qqnt-chat-export/releases) 下载对应平台的文件：

| 平台 | 文件 | 用法 |
| --- | --- | --- |
| Linux x86_64 | `qqnt-desktop-<ver>-linux-x86_64.tar.gz` | `tar xzf … && ./qqnt-desktop`（glibc ≥ 2.35） |
| Linux x86_64 | `qqnt-desktop_<ver>_amd64.deb` | `sudo apt install ./qqnt-desktop_<ver>_amd64.deb` |
| Linux x86_64 | `qqnt-desktop-<ver>-x86_64.AppImage` | `chmod +x … && ./…` |
| Linux arm64 | `qqnt-desktop-<ver>-linux-aarch64.tar.gz` | 同上（glibc ≥ 2.39） |
| Windows x86_64 | `qqnt-desktop-<ver>-windows-x86_64-setup.exe` | 双击安装（per-user，免管理员） |
| Windows x86_64 / arm64 | `qqnt-desktop-<ver>-windows-<arch>.zip` | 解压后运行 `qqnt-desktop.exe` |
| 校验 | `SHA256SUMS` | `sha256sum -c SHA256SUMS` |

> Windows 安装包未做代码签名，SmartScreen 可能提示「Windows 已保护你的电脑」，点「更多信息 → 仍要运行」即可。

## 快速开始（Python 版）

```bash
git clone https://github.com/H2Omeow/qqnt-chat-export.git
cd qqnt-chat-export

# 1) 编译 SQLCipher（只需一次）→ tools/sqlite3、tools/libsqlite3.so
./build_sqlcipher.sh

# 2) 导出某个群从某天起的记录（QQ 需在运行）
./qqnt-export.sh 123456789 2026-12-03
#   -> qq-export-123456789/messages.{txt,json,html}、stats.json
```

首次运行会从 QQ 内存中提取数据库密钥（扫约 20 GB 堆内存，几分钟；8 线程并行），成功后写入 `~/.qqnt-key`（权限 600），之后直接复用。只有 QQ 重置数据或更换账号时才需要重新提取。

指定账号目录：

```bash
QQ_ROOT=~/.config/QQ ./qqnt-export.sh 123456789 2026-12-03
```

## 桌面 GUI（Rust，跨平台；会话头像与最后消息预览/内联图片缩略图/过滤/中英切换/退出清理/演示模式）

`desktop/` 是独立的 Rust + `egui` 程序，同样的流程纯原生实现——不需要 Python、不需要系统 SQLCipher、不调用外部 `sqlite3`：

- 纯 Rust 的 SQLCipher 页解密（AES-256-CBC + HMAC-SHA1 + PBKDF2-HMAC-SHA512）；
- 暂停 QQ（`SIGSTOP` / `SuspendThread`）读取一致数据，并在解密时按 WAL 重放未落盘的提交；
- 内存取密钥（Linux 读 `/proc/<pid>/mem`，Windows 用 `ReadProcessMemory`）；
- **群 + 好友**会话列表、日期范围、搜索框、每日/类型/发言统计，一键导出 **TXT / JSON / HTML / CSV**，并把媒体打包成 `media.zip`；
- **搜索与跳转**：虚拟滚动长列表、命中黄色高亮与 `▲/▼` 跳转、侧栏按天跳到某日、回复消息「跳到原消息」；
- 消息详情可「▶ 播放」语音（SILK→WAV）、「打开」图片/视频/文件或定位所在目录，并可展开**原始数据**（JSON/XML/hex）；
- **媒体导出**：图片/语音/视频/文件按 `nt_data` 里的 md5 找本地文件，复制到 `media/` 并在 HTML 里内嵌显示（找不到的只留文件名）；
- **图片预览**：消息列表直接显示内联缩略图（v0.5.1+），点击消息可在右侧面板看大图；
- **会话列表**：头像圆标 + 最后一条消息预览（v0.6.0+）；
- **增量导出**：勾选「增量（接上次）」或 CLI `--since-last`，只导出上次之后的新消息；
- **只导出筛选结果**：搜索框过滤后勾选导出，只输出命中消息；
- **过滤**：内容/昵称搜索（可切正则）、起始+结束日期、按类型勾选（文本/图片表情/语音视频/文件/系统/其它）；
- **界面中英切换**（左下角「English UI」）、解析失败统计（`stats.json` 的 `unknown`、HTML 顶部提示）；
- **退出时清理**：勾选后关闭窗口自动删除解密副本；
- 解密后只保留明文副本（`nt_msg.db` 约 2 GB），加密副本立即删除；侧栏有「清理临时文件」按钮。

```bash
cd desktop
cargo build --release

./target/release/qqnt-desktop                    # 启动 GUI
QQNT_DEMO=1 ./target/release/qqnt-desktop        # 演示模式（合成数据，不读任何本地文件）
./target/release/qqnt-desktop --cli --list-chats # 列出所有群/好友会话
./target/release/qqnt-desktop --cli --group 123456789 --start 2026-12-03
./target/release/qqnt-desktop --cli --friend 42 --start 2026-12-03   # 会话 ID 见 --list-chats
./target/release/qqnt-desktop --cli --group 123456789 --start 2026-12-01 --since-last
./target/release/qqnt-desktop --cli --group 123456789 --start 2026-12-01 --like 卫戍 --no-media
./target/release/qqnt-desktop --cli --group 123456789 --start 2026-12-01 --end 2026-12-03 --type image
./target/release/qqnt-desktop --cli --group 123456789 --start 2026-12-01 --like "卫戍|发牌" --regex
```

`--since-last` 会在 `~/.config/qqnt-export/state.json` 里记录每个会话最后导出的时间戳；`--like` 只导出包含该文字的消息（加 `--regex` 按正则匹配）；`--end` 截止日期（含当天）；`--type` 只导出含指定类型段的消息（`text/image/voice/video/file/system/other`）；`--no-media` 跳过媒体复制。

GUI 使用步骤：点「检测 QQ 数据目录」→「准备数据」（流式解密+读会话列表）→ 左侧选群/好友 → 选起始日期 →「加载消息」→ 搜索/查看（点消息看右侧预览）→「导出 TXT / JSON / HTML」。

**Windows / 多架构**：GitHub Actions 在打 tag / 发 release 时自动产出——`linux-x86_64`、`linux-aarch64`（tar.gz + .deb/AppImage）、`windows-x86_64`、`windows-aarch64`（zip，x86_64 另有 setup.exe 安装包），以及 `SHA256SUMS`；跑在 GitHub 的 arm64 runner 上原生编译。也可以自行 `cargo build --release`。程序会自动探测 `Documents\Tencent Files\...\nt_db`，也可以在界面里手动选目录。

快速自检（不做完整导出，验证密钥与解密是否正确）：

```bash
./target/release/qqnt-desktop --cli --probe ~/.config/QQ/nt_qq_*/nt_db/settings.db --key-file ~/.qqnt-key
# probe ok: decrypted 4 pages, sqlite_master objects=3
```

## 导出结果示例

`messages.txt`

```
=== 2026-12-03 ===
[00:24:11] 群友: 谁有空？差一个组队
[01:48:02] 我: 晚安
[15:40:33] 群友: [图片] 5CB5EC8A9DD7F0E5A039AAD2DE896E78.jpg
```

`messages.html`——单个独立文件：按天分段、每天消息数、搜索框（前端过滤高亮）、明暗主题、发言者高亮。

`messages.json`——`[{ts, dir, uid, qq, card, nick, seq, reply, parts:[{kind,text,md5,name,rel}]}]`；有 `rel` 表示该媒体已复制到 `media/<md5>.<ext>`。

## 工作原理

1. **取密钥**：Linux QQ 首次启动时生成 16 字符 ASCII 口令，运行期间常驻内存（`sqlite3_key_v2`）。`find_key.py` / `find_key.rs` 扫描 QQ 主进程可读匿名内存，筛出可打印 16 字节串，再用真实 SQLCipher 对一小份 `settings.db` 做第 1 页 HMAC 校验——错一个字节都会失败，所以是精确验证而非猜测。
2. **一致性快照**：`nt_msg.db` 有 2 GB 且持续写入，短暂 `SIGSTOP` QQ 后同时拷贝 `db` 与 `db-wal`，避免读到撕裂页。
3. **去头 + WAL 重放**：QQ 在标准 SQLCipher 库前加了 1024 字节私有头（二进制布局见 [`docs/FORMAT.md`](docs/FORMAT.md)），去掉后按大端帧格式重放已提交的 WAL 帧，保证不丢最近消息。
4. **解密**：SQLCipher 参数为 `cipher_page_size=4096`、`kdf_iter=4000`、`HMAC_SHA1`、`PBKDF2_HMAC_SHA512`、AES-256-CBC；Rust 版直接实现了页布局（密文 4048 字节、IV 偏移 4048、HMAC 偏移 4064），不依赖 C 库。
5. **导出**：按 `40030`（群号）/`40027`（好友会话）查询，解析 `40800` 字段里的 protobuf 消息体，渲染成 TXT / JSON / HTML。

全程本地运行：不联网、不登录、不经过任何第三方服务。

## 手动流程（想要完全掌控时）

```bash
# 1) 取密钥（写入 ~/.qqnt-key）
python3 src/find_key.py --qq-root ~/.config/QQ

# 2) 一致性快照
kill -STOP $(pgrep -f '^/opt/QQ/qq$' | head -1)
cp ~/.config/QQ/nt_qq_*/nt_db/nt_msg.db{,-wal} /tmp/
kill -CONT $(pgrep -f '^/opt/QQ/qq$' | head -1)

# 3) 去 1024 头并重放 WAL
python3 src/strip_wal.py /tmp/nt_msg.db /tmp/nt_msg.clear.db

# 4) 解密（PRAGMA 顺序很重要：kdf_iter 等必须在 key 之后）
tools/sqlite3 /tmp/nt_msg.clear.db <<'SQL'
PRAGMA cipher_page_size=4096;
PRAGMA key = "你的16字符密钥";
PRAGMA kdf_iter=4000;
PRAGMA cipher_hmac_algorithm=HMAC_SHA1;
PRAGMA cipher_kdf_algorithm=PBKDF2_HMAC_SHA512;
ATTACH DATABASE '/tmp/plain.db' AS plaintext KEY '';
SELECT sqlcipher_export('plaintext');
DETACH DATABASE plaintext;
SQL

# 5) 导出某个群（TSV → TXT/JSON/HTML）
tools/sqlite3 /tmp/plain.db -separator '|' > /tmp/dump.tsv <<'SQL'
SELECT "40050","40013",
  replace(replace(replace("40020",'|',char(166)),char(10),' '),char(13),' '),
  replace(replace(replace("40033",'|',char(166)),char(10),' '),char(13),' '),
  replace(replace(replace("40090",'|',char(166)),char(10),' '),char(13),' '),
  replace(replace(replace("40093",'|',char(166)),char(10),' '),char(13),' '),
  "40011","40003","40850",hex("40800")
FROM group_msg_table
WHERE "40030"=123456789 AND "40050">=1764691200
ORDER BY "40050";
SQL
awk 'NR==1 && $0=="ok"{next} {print}' /tmp/dump.tsv > /tmp/dump2.tsv && mv /tmp/dump2.tsv /tmp/dump.tsv
python3 src/qqnt_export.py --input /tmp/dump.tsv --out-dir out --group 123456789 \
    --group-name "我的群" --start 2026-12-03
```

表结构、1024 字节头、`40800` protobuf 字段见 [`docs/FORMAT.md`](docs/FORMAT.md)。

## 语音（SILK → WAV）

QQ 的语音是腾讯 SILK v3（文件头 `\x02#!SILK_V3`），不是标准 AMR。播放需要 `silk_v3_decoder`：

```bash
git clone https://github.com/kn007/silk-v3-decoder
cd silk-v3-decoder/silk && make
# 把生成的 silk_v3_decoder 放进 PATH（或软链到 ~/.local/bin）
sudo cp silk_v3_decoder /usr/local/bin/
```

安装后在消息详情点「▶ 播放」：程序调用 `silk_v3_decoder <in> <pcm> -Fs_API 24000` → 写 24 kHz 单声道 WAV 到缓存 → 用系统播放器打开。缓存目录：`~/.cache/qqnt-desktop/voice/`。未安装时按钮会提示安装方法，语音文件仍可用「打开」。

## 常见问题

### 提取密钥时很慢/CPU 满载？

密钥提取会对内存里的候选字符串逐个做 PBKDF2(4000 轮) 校验，候选多时 CPU 满载是正常的。从 v0.8.1 起：
- 只扫描持有 `nt_db` 的主 QQ 进程；
- 先试「长度恰为 16 的字符串」，通常几秒命中，失败才做全量窗口扫描；
- 每 20 万个候选打印一次进度。

如果提示 0 个候选，多半是 `kernel.yama.ptrace_scope=1`（Ubuntu 默认）阻止读取 QQ 内存，可
`sudo sysctl -w kernel.yama.ptrace_scope=0` 后重试；若已成功提取过一次，可复用 `~/.qqnt-key` 或 `--key-file`。

不想改系统设置，也可以只提权一次内存读取：

```bash
sudo ./qqnt-desktop --cli --extract-key            # 提取并写入 ~/.qqnt-key
sudo ./qqnt-desktop --cli --extract-key --owner $(id -u):$(id -g)   # 自动 chown 回你的用户
```

GUI 左侧「以 root 读取内存（授权）」按钮会通过 pkexec/sudo 弹出系统授权窗口，效果相同。




**QQ 必须开着吗？**
取密钥时必须开着（密钥只在内存里）。已有 `~/.qqnt-key` 时 QQ 可以关着导出，此时脚本直接拷贝文件、不做暂停。

**密钥过期了？**
删掉 `~/.qqnt-key` 重跑即可。重置客户端数据或换账号会导致密钥变化。

**能导私聊吗？**
可以。Rust GUI/CLI 已同时列出群和好友（`c2c_msg_table`）；Python 版目前查询面向群，改 `group_msg_table` 为 `c2c_msg_table`、条件换成 `40027` 即可（欢迎 PR）。

**第一次取密钥为什么慢？**
要读完整个运行中 Electron 应用的可读匿名内存（约 20 GB）。验证本身约 3–4 ms/个密钥，可用 `--jobs` 匹配 CPU 核数。

**报 `file is not a database`？**
密钥或 SQLCipher 参数不匹配。重新取密钥，并核对 `docs/FORMAT.md` 里的常量。

**安全吗？合法吗？**
它只读取你本机上已经属于你的数据，不修改 QQ、不连接腾讯服务器、不上传任何内容。仍请遵循：个人备份自用、不传播他人消息、遵守当地法律与用户协议。本项目与腾讯无任何关联。

**磁盘占满了怎么办？**
Rust 版是流式解密：直接读加密库并套用 WAL 提交帧，只写明文副本，峰值约等于数据库大小（例如 2 GB 的 `nt_msg.db` 峰值约 2 GB；缓存目录里重复使用同一份明文副本，重复准备不会重复拷贝）。GUI 侧栏有「清理临时文件」按钮，准备数据前会按实际大小检查剩余空间。

## 目录结构

```
src/                  Python 版（find_key / strip_wal / qqnt_export / render）
desktop/              Rust 版（GUI + CLI，纯 Rust 解密）
docs/FORMAT.md        NTQQ 数据库格式说明
qqnt-export.sh        Python 版一键脚本
build_sqlcipher.sh    编译 SQLCipher
tests/                Python 单测；desktop/src/*.rs 内含 Rust 单测
```

## 合规声明

本项目仅用于导出**本人账号**在本机上的聊天记录，属于个人数据备份工具。请勿用于窃取他人隐私、批量爬取或再分发聊天内容。使用产生的一切后果由使用者自负。

## 致谢

- 格式细节与社区笔记交叉核对自 [QQBackup/nt_msg_db_util](https://github.com/QQBackup/nt_msg_db_util)。
- 密钥校验依赖 [SQLCipher](https://github.com/sqlcipher/sqlcipher)（BSD 风格许可，OpenSSL 加密后端）。

## 许可证

MIT，见 [LICENSE](LICENSE)。
