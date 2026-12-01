# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Engineers working with Armory artifact repositories and target devices across Windows and macOS. They browse and search internal and public repositories, manage credentials and mirror aliases, configure remote target devices, and batch-install packages onto one or more devices.

## Product Purpose

Armory Desktop uses its Rust backend to browse mirrors, verify accounts, download exact versions and deploy to remote devices.

## Operating Context

- Reads and atomically updates `~/.armory/config.json`, preserving the existing Armory schema and unknown fields. Browsing a mirror does not change the configured default.
- Targets Windows (`x86_64` / `arm64`) and macOS (`arm64` / `x86_64`).
- Fresh configurations include only `https://armory.acoinfo.com`; existing mirror configurations are preserved and every mirror can be renamed.

## Capabilities and Constraints

- Navigation: 使用 → 制品仓库; 配置 → 镜像配置, 设备配置; 设置 contains download cache and appearance preferences.
- 镜像配置: configure endpoints and credentials per source. Changing a mirror address does not carry the old credentials across. Offline identity is not a verified login.
- 设备配置: the status dot probes the configured Telnet TCP port, not ICMP, login or installability. Package lists expand independently and start collapsed. Clearing the device cache forgets its detected platform and architecture, not its installed packages.
- Device inventories check the selected update source's `latest` tag. Each device follows the default mirror unless the operator pins a mirror on this desktop. Pins bind device and mirror aliases and URLs; a removed or replaced mirror requires a new choice. Neither switching update sources nor browsing the catalog changes Armory's default mirror. An upgrade binds the device, installed version and exact target release at confirmation. Transfer percentages describe archive bytes, not the whole installation. Browser simulation never changes the installed inventory.
- In a device's package list, select exact versions and choose “卸载所选”. One confirmation starts the queue on that device. A dependency warning or failure pauses at the affected version. At a dependency warning, “跳过此项” keeps that version installed and continues with the next one. Retrying does not repeat completed removals.
- 制品仓库: display packages in mirror response order. Submit nonempty keywords to filter the list. Clear the search field to reload the unfiltered list for the current mirror. Render rows near the viewport and load the next page as the user scrolls. Select individual installable versions for batch installation. Use installability to choose row actions, not row order. Verify unknown installability before deployment. Each selected exact version retains its mirror and target device.
- Native deployment uses Linux SSH/SFTP or SylixOS FTP/Telnet. It reports actual phases and distinguishes success, already-installed, failure and an unconfirmed device state. Browser preview does not install on a device.
- Installation skips an exact version already installed by default. Preflight then checks only the root release or local package files. Selecting “覆盖安装同版本” or “强制安装” requests a reinstall and a full dependency check; “自动确认本批次升级” alone does not. Source checks, file ownership checks and script approvals still apply.
- Signed desktop releases can check for updates in Settings. Download an update before choosing to install and restart. The browser preview does not perform desktop updates.
- Visual design system is locked to [DESIGN.md](./DESIGN.md) ("Magpie Desktop — The Quiet Control Deck").
- Must run cleanly in both Tauri desktop WebView and standalone Vite browser/Vitest environments.

## Brand Commitments

- Name: Armory Desktop
- Design system: Magpie Desktop (`DESIGN.md`), calm cool-neutral canvas, crisp tabular metrics, graphite active navigation, shape-over-color status indicators.

## Evidence on Hand

- Windows x64: verified native startup in an empty HOME, persisted cache settings, login/logout, a checksummed download, installation, same-version skip and exact uninstall via the packaged UI. The inspected MSI file table contains only `armory-desktop.exe`.
- Native protocol tests use isolated OpenSSH and disposable SylixOS environments. Run the standard checks with `pnpm typecheck`, `pnpm test`, `pnpm build`, and `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib`.

## Product Principles

- Artifact downloads follow HTTP redirects from an HTTP mirror to its file server without prompting. Never forward mirror credentials across origins, allow HTTPS downgrades, or skip content verification. Legacy download grants are ignored.
- Preserve exact source, version and device identity in all results. An ambiguous write is not a successful installation.
- Honor the locked Magpie Desktop ergonomics: dense scannable lists, fixed-column action alignment, zero-reflow scrollbars, and clear contrast.
