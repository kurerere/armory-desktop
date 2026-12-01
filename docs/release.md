# 发布 Armory Desktop

GitHub Actions 在收到 `vX.Y.Z` 标签时构建 Windows x64 MSI、Windows ARM64 NSIS、Intel Mac DMG 和 Apple Silicon Mac DMG。所有目标构建成功后，发布任务用客户端内置的公钥逐个验签，再将安装包、更新包、签名和 `latest.json` 一起发布到 GitHub Releases。

## 签名密钥

- `src-tauri/tauri.conf.json` 中的 `plugins.updater.pubkey` 是客户端信任的公钥。
- [仓库 Actions Secrets](https://github.com/kurerere/armory-desktop/settings/secrets/actions) 中的 `TAURI_SIGNING_PRIVATE_KEY` 保存与公钥配对的私钥。如果私钥设置了密码，同时配置 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。
- 安全备份私钥，不要提交到仓库。签名密钥必须跨版本保持一致。已安装的客户端不接受其他密钥签名的更新。

更新签名不等同于操作系统代码签名。当前流水线的 macOS 包使用 ad-hoc 签名，未通过 Apple 公证；Windows 安装包没有 Authenticode 签名。系统策略可能拦截首次安装。

macOS 的 SSH 组件静态链接 OpenSSL，不要求用户安装 Homebrew。发布前，两个 Mac 架构的任务分别挂载最终 DMG，检查应用签名和主程序的动态库依赖，再从映像中启动应用。若发现非系统动态库或进程在启动检查期间退出，流水线不会发布该版本。

## 发行版本

1. 更新 `src-tauri/tauri.conf.json` 的 `version` 并提交。使用递增的稳定版本号。
2. 先推送包含发布工作流的 `main`，再推送该提交上的同版本标签。例如 `version` 为 `0.1.0` 时，使用 `git tag v0.1.0` 和 `git push origin v0.1.0`。
3. 等待 [Desktop release](https://github.com/kurerere/armory-desktop/actions/workflows/release.yml) 成功。确认 [最新 Release](https://github.com/kurerere/armory-desktop/releases/latest) 包含四种架构及 `latest.json`。

如果推送标签后没有创建运行，用 `gh workflow run release.yml --ref main -f tag=v0.1.0` 手动触发已存在的标签。手动运行构建的是标签指向的提交，不是 `main` 当前的应用代码。

## 客户端更新

旧版未内置更新公钥，先从 GitHub Releases 安装一次对应平台的新版。后续在 **设置 → 应用更新** 中选择 **检查更新**、**下载更新**，再选择 **安装并重启**。下载完成不自动关闭应用。浏览器预览不提供更新入口。
