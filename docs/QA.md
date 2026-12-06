# 发布前检查清单

- [ ] `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test` 全绿
- [ ] `./target/release/qqnt-desktop --version` 与 tag 一致
- [ ] Linux x86_64 tar.gz 解包后 `qqnt-desktop` 可执行（`-rwxr-xr-x`）且在 glibc 2.35 环境运行
- [ ] Windows zip/setup.exe 存在；setup.exe 为 Inno Setup 安装包
- [ ] `SHA256SUMS` 覆盖全部资产
- [ ] release notes 含「版本更新说明」与下载表
- [ ] README 截图与版本号同步；CHANGELOG 有对应条目
- [ ] 真机冒烟：演示模式启动 → 准备数据 → 加载 → 搜索/跳转 → 导出 TXT/MD/HTML/XLSX/PDF
- [ ] 已知限制文档化（SILK、Windows 签名、macOS 预编译、增量解密）
