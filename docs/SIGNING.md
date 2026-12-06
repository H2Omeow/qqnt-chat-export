# 代码签名说明

本项目目前**不附带**已签名的 Windows/macOS 产物，所有二进制由 GitHub Actions 从对应 tag 源码构建。

## Windows Authenticode

若要消除 SmartScreen 提示，需要一张代码签名证书（OV/EV，或 Azure Trusted Signing）：

```powershell
# 需要 Windows SDK 的 signtool.exe
signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /a qqnt-desktop.exe
signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /a qqnt-desktop-<ver>-windows-x86_64-setup.exe
```

在 CI 中签名需把证书放到 Secrets（Base64 PFX + 密码），并只在受保护的 tag 构建里启用；本项目仓库不保存证书。

## macOS codesign / notarize

```bash
codesign --force --deep --options runtime --sign "Developer ID Application: <name> (<TEAMID>)" qqnt-desktop
xcrun notarytool submit qqnt-desktop.zip --apple-id <id> --team-id <TEAMID> --password <app-password> --wait
xcrun stapler staple qqnt-desktop
```

需要 Apple Developer 账号与证书；当前账号无法启动托管 macOS runner，因此不提供预签名包。

## 校验下载内容

每次发布同时生成 `SHA256SUMS`：

```bash
sha256sum -c SHA256SUMS
```
