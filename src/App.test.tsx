/// <reference lib="es2024.promise" />

import { fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library"
import { createAgent } from "@ui-sdk/solid/agent"
import userEvent from "@testing-library/user-event"
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest"
import { App } from "./App"
import * as armoryApi from "./lib/armory-api"
import {
  getSettings,
  installPackages,
  listRepos,
  loginAccount,
  resetBrowserFallbackState,
  setRepo,
} from "./lib/armory-api"
import type { InstallTaskResult, PackageItem, RepoEntry } from "./lib/types"
import { CATALOG_ROW_STRIDE } from "./views/PackagesView"

const agent = createAgent()

const catalogPackage: PackageItem = {
  namespace: "qa", name: "pkg", version: "1.0.0", installable: true,
  description: "", labels: [], userName: "", publishedTime: "",
}

function seedPagedCatalog() {
  const key = "armory-desktop-fallback-state-v1"
  const raw = localStorage.getItem(key)
  if (!raw) throw new Error("浏览器回退配置没有初始化")
  const state: { packagesByRepo: Record<string, PackageItem[]> } = JSON.parse(raw)
  state.packagesByRepo.default = Array.from({ length: 36 }, (_, i) => ({
    ...catalogPackage, name: `pkg-${i + 1}`,
  }))
  localStorage.setItem(key, JSON.stringify(state))
}

function setCatalogViewport(list: HTMLElement) {
  Object.defineProperty(list, "clientHeight", { configurable: true, value: 4 * CATALOG_ROW_STRIDE })
}

function scrollCatalog(list: HTMLElement, firstRow: number) {
  list.scrollTop = firstRow * CATALOG_ROW_STRIDE
  fireEvent.scroll(list)
}

describe("Armory Desktop", () => {
  beforeEach(async () => {
    resetBrowserFallbackState()
    await listRepos()
    const key = "armory-desktop-fallback-state-v1"
    const raw = localStorage.getItem(key)
    if (!raw) throw new Error("浏览器回退配置没有初始化")
    const state: { repos: RepoEntry[]; packagesByRepo: Record<string, PackageItem[]> } = JSON.parse(raw)
    const packageFixture = (
      namespace: string,
      name: string,
      version: string,
      installable: boolean
    ): PackageItem => ({ namespace, name, version, installable, description: "", labels: [], userName: "fixture", publishedTime: "" })
    state.repos.push(
      { alias: "internal", url: "https://internal.example.test", current: false, healthy: true },
      { alias: "staging", url: "https://staging.example.test", current: false, healthy: true }
    )
    state.packagesByRepo.internal = [
      packageFixture("armory", "inventory-archive", "1.2.3", false),
      packageFixture("acoinfo", "vsoa-gateway", "1.8.0", true),
    ]
    state.packagesByRepo.staging = [packageFixture("staging", "rk3568-ota-agent", "0.9.4-beta", true)]
    localStorage.setItem(key, JSON.stringify(state))
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  test("keeps grouped navigation and the active page when the sidebar collapses", async () => {
    const user = userEvent.setup()
    render(() => <App />)
    const nav = within(screen.getByRole("navigation", { name: "功能分区" }))
    const usage = within(nav.getByRole("group", { name: "使用" }))
    const config = within(nav.getByRole("group", { name: "配置" }))
    expect(usage.getByRole("button", { name: "制品仓库" }).getAttribute("aria-current")).toBe("page")
    await user.click(config.getByRole("button", { name: "镜像配置" }))
    const toggle = screen.getByRole("button", { name: "收起侧栏" })
    toggle.focus()
    await user.keyboard("{Enter}")
    expect(screen.getByRole("button", { name: "展开侧栏" })).toBe(toggle)
    expect(toggle.getAttribute("aria-expanded")).toBe("false")
    expect(document.activeElement).toBe(toggle)
    expect(config.getByRole("button", { name: "镜像配置" }).getAttribute("aria-current")).toBe("page")
    await user.click(config.getByRole("button", { name: "设备配置" }))
    await screen.findByRole("heading", { name: "设备" })
    await user.click(nav.getByRole("button", { name: "设置" }))
    await user.click(toggle)
    expect(toggle.getAttribute("aria-expanded")).toBe("true")
    expect(nav.getByRole("button", { name: "设置" }).getAttribute("aria-current")).toBe("page")
  })

  test("navigates sidebar sections, switches mirror tabs, searches packages, and installs onto multiple devices", async () => {
    const user = userEvent.setup()
    render(() => <App />)

    await waitFor(() => {
      expect(screen.getByText("@sylixos-middleware/libfftw3")).toBeTruthy()
    })

    const internalTab = screen.getByRole("tab", { name: "internal" })
    await user.click(internalTab)

    await waitFor(() => {
      expect(screen.getByText("@acoinfo/vsoa-gateway")).toBeTruthy()
    })

    const stagingTab = screen.getByRole("tab", { name: "staging" })
    await user.click(stagingTab)

    await waitFor(() => {
      expect(screen.getByText("@staging/rk3568-ota-agent")).toBeTruthy()
    })

    await user.click(screen.getByRole("tab", { name: "internal" }))
    await waitFor(() => {
      expect(screen.getByText("@acoinfo/vsoa-gateway")).toBeTruthy()
    })

    const searchInput = screen.getByLabelText("搜索制品")
    await user.type(searchInput, "vsoa")
    await user.click(screen.getByRole("button", { name: "搜索" }))

    await waitFor(() => {
      expect(screen.getByText("@acoinfo/vsoa-gateway")).toBeTruthy()
      expect(screen.queryByText("@armory/inventory-archive")).toBeNull()
    })

    const rowInstallBtn = screen.getByRole("button", {
      name: "安装 @acoinfo/vsoa-gateway@1.8.0",
    })
    await user.click(rowInstallBtn)

    const dialog = await screen.findByRole("dialog", { name: "安装软件包到设备" })
    expect(within(dialog).getByText("@acoinfo/vsoa-gateway@1.8.0")).toBeTruthy()
    expect(within(dialog).getByText("198.51.100.10")).toBeTruthy()
    expect(dialog.textContent).not.toMatch(/remote:\/\/|待探测|--dry-run|--force|模拟执行|ARMORY_REPO=/)
    expect(within(dialog).queryByRole("switch")).toBeNull()

    await user.click(within(dialog).getByRole("checkbox", { name: "全选" }))
    const startBtn = within(dialog).getByRole("button", {
      name: /开始安装 \(3\)/,
    })
    await user.click(startBtn)

    await waitFor(() => {
      expect(within(dialog).getAllByText("预览完成")).toHaveLength(3)
      expect(dialog.textContent).not.toMatch(/成功 \d|失败 0|已装同版 0|项任务/)
      expect(dialog.textContent).not.toContain("模拟安装完成：")
    })

    expect(within(dialog).getByRole("heading", { name: "安装结果" })).toBeTruthy()
    expect(within(dialog).queryByRole("button", { name: /开始安装|检查安装/ })).toBeNull()
    expect(within(dialog).queryByRole("checkbox", { name: "全选" })).toBeNull()
    await user.click(within(dialog).getByRole("button", { name: "关闭" }))
    await waitFor(() => {
      expect(document.activeElement).toBe(rowInstallBtn)
    })
  })

  test("starts every install dialog with no device selected even when only one is configured", async () => {
    const user = userEvent.setup()
    const devices = await armoryApi.listRemoteDevices()
    vi.spyOn(armoryApi, "listRemoteDevices").mockResolvedValue(devices.slice(0, 1))
    render(() => <App />)
    const install = await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" })
    for (let opening = 0; opening < 2; opening++) {
      await user.click(install)
      const dialog = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
      expect(dialog.getByText("目标设备（0/1）")).toBeTruthy()
      expect(dialog.getByRole("checkbox", { name: "全选", checked: false })).toBeTruthy()
      expect(dialog.getByRole("checkbox", { name: devices[0]!.alias, checked: false })).toBeTruthy()
      expect(dialog.getByRole("button", { name: "开始安装 (0)" }).hasAttribute("disabled")).toBe(true)
      await user.click(dialog.getByRole("checkbox", { name: "全选" }))
      expect(dialog.getByRole("button", { name: "开始安装 (1)" }).hasAttribute("disabled")).toBe(false)
      expect(dialog.queryByRole("button", { name: "关闭" })).toBeNull()
      if (opening === 0) await user.click(dialog.getByRole("button", { name: "关闭安装窗口" }))
      else await user.keyboard("{Escape}")
      await waitFor(() => expect(screen.queryByRole("dialog", { name: "安装软件包到设备" })).toBeNull())
    }
  })

  test("checks only on request, discards obsolete device results and never starts installation", async () => {
    const user = userEvent.setup()
    const check = vi.spyOn(armoryApi, "checkInstall")
    const install = vi.spyOn(armoryApi, "installPackages")
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" }))
    const dialog = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    const board = dialog.getByRole("checkbox", { name: "sylix-demo-01" })
    await user.click(board)
    expect(check).not.toHaveBeenCalled()
    let finish!: (rows: Awaited<ReturnType<typeof armoryApi.checkInstall>>) => void
    check.mockReturnValueOnce(new Promise((resolve) => { finish = resolve }))
    await user.click(dialog.getByRole("button", { name: "检查安装" }))
    const result = { repoAlias: "default", repoUrl: "https://armory.acoinfo.com", package: "@sylixos/vsoa-core@1.4.2", device: "sylix-demo-01",
      status: "ready" as const, platform: "SylixOS", arch: "arm64-generic", alreadyInstalled: false, dependencies: ["@ns/lib@1"] }
    await user.click(board)
    finish([result])
    await user.click(board)
    expect(dialog.queryByText(/预检通过/)).toBeNull()
    check.mockResolvedValueOnce([result])
    await user.click(dialog.getByRole("button", { name: "检查安装" }))
    expect(await dialog.findByText("预检通过 · SylixOS / arm64-generic")).toBeTruthy()
    expect(dialog.getByText("依赖：@ns/lib@1")).toBeTruthy()
    expect(install).not.toHaveBeenCalled()
    await user.click(board)
    expect(dialog.queryByText(/预检通过/)).toBeNull()
  })

  test("keeps device selection and same-version overwrite independent", async () => {
    const user = userEvent.setup()
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" }))
    const dialog = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    expect(dialog.getByText("已选中")).toBeTruthy()
    const selectAll = dialog.getByRole("checkbox", { name: "全选" })
    const overwrite = dialog.getByRole("checkbox", { name: "覆盖安装同版本" })
    const board = dialog.getByRole("checkbox", { name: "sylix-demo-01" })

    await user.click(dialog.getByText("全选", { exact: true }))
    expect(selectAll.getAttribute("aria-checked")).toBe("true")
    expect(overwrite.getAttribute("aria-checked")).toBe("false")
    await user.click(board)
    expect(selectAll.getAttribute("aria-checked")).toBe("mixed")

    const result = await agent.act({ steps: [{ ref: "覆盖安装同版本", action: "setChecked", args: [true] }] })
    expect(result.ok, result.error?.message).toBe(true)
    expect(overwrite.getAttribute("aria-checked")).toBe("true")
    expect(selectAll.getAttribute("aria-checked")).toBe("mixed")
    expect(board.getAttribute("aria-checked")).toBe("false")

    selectAll.focus()
    await user.keyboard(" ")
    expect(selectAll.getAttribute("aria-checked")).toBe("true")
    await user.keyboard(" ")
    expect(selectAll.getAttribute("aria-checked")).toBe("false")
    expect(overwrite.getAttribute("aria-checked")).toBe("true")
  })

  test("opts into overwriting an installed version for this batch only", async () => {
    const user = userEvent.setup()
    const spec = "@sylixos/vsoa-core@1.4.2"
    const device = "sylix-demo-01"
    const check = vi.spyOn(armoryApi, "checkInstall").mockResolvedValue([{
      repoAlias: "default", repoUrl: "https://armory.acoinfo.com", package: spec, device,
      status: "ready", platform: "SylixOS", arch: "arm64-generic", alreadyInstalled: true, dependencies: [],
    }])
    const install = vi.spyOn(armoryApi, "installPackages")
    render(() => <App />)
    const trigger = await screen.findByRole("button", { name: `安装 ${spec}` })
    const title = "安装软件包到设备"
    const label = "覆盖安装同版本"
    await user.click(trigger)
    const dialog = within(await screen.findByRole("dialog", { name: title }))
    const overwrite = dialog.getByRole("checkbox", { name: label })
    expect(overwrite.getAttribute("aria-checked")).toBe("false")
    await user.click(dialog.getByRole("checkbox", { name: device }))
    await user.click(dialog.getByRole("button", { name: "检查安装" }))
    expect(await dialog.findByText(/已装同版，将跳过/)).toBeTruthy()

    overwrite.focus()
    await user.keyboard(" ")
    expect(dialog.getByText(/已装同版，将覆盖/)).toBeTruthy()
    expect(check).toHaveBeenCalledTimes(1)
    const refused = await agent.act({ steps: [{ ref: title, action: "press", args: ["开始安装 (1)"] }] })
    expect(refused.error?.message).toMatch(/person/i)
    expect(install).not.toHaveBeenCalled()

    await user.click(dialog.getByRole("button", { name: "开始安装 (1)" }))
    expect(await dialog.findByText("预览完成")).toBeTruthy()
    expect(install.mock.calls[0]?.[0].options.reinstallSameVersion).toBe(true)
    await user.click(dialog.getByRole("button", { name: "关闭安装窗口" }))
    await user.click(trigger)
    const reopened = within(await screen.findByRole("dialog", { name: title }))
    expect(reopened.getByRole("checkbox", { name: label }).getAttribute("aria-checked")).toBe("false")
  })

  test("shows a failed task's reason without rendering raw output for any device", async () => {
    const user = userEvent.setup()
    const task = {
      repoAlias: "default", repoUrl: "https://armory.acoinfo.com", package: "@sylixos/vsoa-core@1.4.2",
      alreadyInstalled: false,
      stdout: "正在通过 Telnet 连接设备…", stderr: "log4js.logger - defaultParseCallStack error",
    }
    vi.spyOn(armoryApi, "installPackages").mockResolvedValueOnce({
      batchId: "test", total: 2, succeeded: 0, alreadyInstalled: 1, failed: 1, unconfirmed: 0, cancelled: 0, simulated: 0,
      results: [
        { ...task, device: "sylix-demo-01", status: "already_installed", alreadyInstalled: true, message: "package already installed" },
        { ...task, device: "sylix-demo-02", status: "failed", message: "连接设备超时" },
      ],
    })
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" }))
    const dialog = await screen.findByRole("dialog", { name: "安装软件包到设备" })
    expect(within(dialog).getByRole("button", { name: "开始安装 (0)" }).hasAttribute("disabled")).toBe(true)
    await user.click(within(dialog).getByRole("checkbox", { name: /sylix-demo-01/ }))
    await user.click(within(dialog).getByRole("checkbox", { name: /sylix-demo-02/ }))
    await user.click(within(dialog).getByRole("button", { name: "开始安装 (2)" }))
    expect(await within(dialog).findByText("连接设备超时")).toBeTruthy()
    expect(within(dialog).getByText("同版已跳过")).toBeTruthy()
    expect(dialog.textContent).not.toMatch(/log4js|正在通过 Telnet|armory install --json|package already installed/)
  })

  test("shows retained file paths on a successful installation receipt", async () => {
    const user = userEvent.setup()
    const retainedFiles = ["/opt/old-a", "/opt/old-b", "/opt/old-c", "/opt/old-d"]
    vi.spyOn(armoryApi, "installPackages").mockImplementationOnce(async ({ packages: [pkg], devices: [device] }) => ({
      batchId: "kept", total: 1, succeeded: 1, alreadyInstalled: 0, failed: 0, unconfirmed: 0, cancelled: 0, simulated: 0,
      results: [{ repoAlias: pkg!.repoAlias, repoUrl: pkg!.repoUrl, package: pkg!.spec, device: device!.alias,
        status: "succeeded", alreadyInstalled: false, message: "已核对设备安装记录", retainedFiles }],
    }))
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" }))
    const dialog = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    await user.click(await dialog.findByRole("checkbox", { name: /sylix-demo-01/ }))
    await user.click(dialog.getByRole("button", { name: "开始安装 (1)" }))
    const summary = await dialog.findByText("已保留 4 个文件")
    expect(dialog.getByText("已安装", { exact: true })).toBeTruthy()
    expect(summary.closest("details")?.open).toBe(false)
    await user.click(summary)
    expect(dialog.getByRole("region", { name: "保留文件路径" }).textContent).toBe(retainedFiles.join("\n"))
  })

  test("shows each device's install stage and requires a new batch after mixed results", async () => {
    const user = userEvent.setup()
    const tasks = Promise.withResolvers<Awaited<ReturnType<typeof installPackages>>>()
    let update!: (task: InstallTaskResult) => void
    let resultRows: InstallTaskResult[] = []
    vi.spyOn(armoryApi, "listRemoteDevices").mockResolvedValue((await armoryApi.listRemoteDevices()).slice(0, 2))
    vi.spyOn(armoryApi, "installPackages").mockImplementationOnce(({ packages: [pkg], devices }, onProgress) => {
      update = onProgress!
      resultRows = devices.map(({ alias }) => ({
        repoAlias: pkg!.repoAlias, repoUrl: pkg!.repoUrl, package: pkg!.spec, device: alias,
        status: "failed", message: `连接 ${alias} 超时`, alreadyInstalled: false,
      }))
      return tasks.promise
    })
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" }))
    const dialog = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    await user.click(await dialog.findByRole("checkbox", { name: "全选" }))
    await user.click(dialog.getByRole("button", { name: "开始安装 (2)" }))
    const report = (index: number, phase: NonNullable<InstallTaskResult["phase"]>) =>
      update({ ...resultRows[index]!, status: "running", phase, message: "" })
    report(0, "read_inventory")
    report(1, "download")
    const progress = within(await dialog.findByRole("region", { name: "安装进度" }))
    expect(progress.getByText("[1/4] 正在检查设备已装版本")).toBeTruthy()
    expect(progress.getByText("[2/4] 正在下载制品")).toBeTruthy()
    report(0, "lock")
    await progress.findByText("[3/4] 正在获取设备锁")
    report(0, "verify_lock_owner")
    await progress.findByText("[3/4] 正在核实设备锁持有者")
    report(0, { read_records: { completed: 3, total: 7 } })
    await progress.findByText("[3/4] 正在读取设备安装记录（3/7）")
    report(0, { inspect_paths: { completed: 1, total: 12 } })
    await progress.findByText("[3/4] 正在检查目标文件路径（1/12）")
    expect(progress.getByText("[2/4] 正在下载制品")).toBeTruthy()
    report(0, "upload")
    report(1, "flush")
    await progress.findByText("[3/4] 正在上传到设备")
    report(0, { pack_files: { completed: 12, total: 24 } })
    await progress.findByText("[3/4] 正在打包安装文件（12/24）")
    report(0, { upload_archive: { completed: 3145728, total: 6291456 } })
    await progress.findByText("[3/4] 正在上传安装归档（50% · 共 6.0 MiB）")
    report(0, { backup_files: { completed: 3, total: 24 } })
    await progress.findByText("[3/4] 正在备份旧版本文件（3/24）")
    expect(progress.getByText("[4/4] 正在写入并核实设备记录")).toBeTruthy()
    expect(progress.queryByText("已安装")).toBeNull()
    expect(dialog.queryByRole("button", { name: "检查安装" })).toBeNull()
    await user.keyboard("{Escape}")
    expect(dialog.getByRole("button", { name: "关闭安装窗口" }).hasAttribute("disabled")).toBe(true)
    const results: InstallTaskResult[] = [{ ...resultRows[0]!, status: "succeeded", message: "" }, resultRows[1]!]
    tasks.resolve({ batchId: "test", total: 2, succeeded: 1, alreadyInstalled: 0, failed: 1, unconfirmed: 0, cancelled: 0, simulated: 0, results })
    const outcome = within(await dialog.findByRole("region", { name: "安装结果明细" }))
    expect(outcome.getByText("失败 1")).toBeTruthy()
    expect(outcome.getByText(results[1]!.message)).toBeTruthy()
    expect(outcome.getByText("已安装", { exact: true })).toBeTruthy()
    expect(outcome.queryByText(/\[4\/4\]/)).toBeNull()
    expect(dialog.queryByRole("button", { name: /开始安装|检查安装/ })).toBeNull()
    await user.click(dialog.getByRole("button", { name: "关闭安装窗口" }))
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "安装结果" })).toBeNull())
    await user.click(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" }))
    const reopened = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    expect(reopened.getByText("目标设备（0/2）")).toBeTruthy()
    expect(reopened.queryByRole("region", { name: "安装结果明细" })).toBeNull()
  })

  test("keeps selections from different mirrors and installs each source on both targets", async () => {
    const user = userEvent.setup()
    render(() => <App />)

    await waitFor(() => {
      expect(screen.getByText("@sylixos/vsoa-core")).toBeTruthy()
    })

    await user.click(
      screen.getByRole("checkbox", {
        name: "选择软件包 @sylixos/vsoa-core@1.4.2",
      })
    )
    await user.click(screen.getByRole("tab", { name: "internal" }))
    await user.click(
      await screen.findByRole("checkbox", {
        name: "选择软件包 @acoinfo/vsoa-gateway@1.8.0",
      })
    )
    expect((await getSettings()).repoUse).toBe("default")

    const batchBtn = screen.getByRole("button", { name: /安装选中 \(2\)/ })
    await user.click(batchBtn)

    const dialog = await screen.findByRole("dialog", { name: "安装软件包到设备" })
    await user.click(within(dialog).getByRole("checkbox", { name: /sylix-demo-01/ }))
    await user.click(within(dialog).getByRole("checkbox", { name: /sylix-demo-02/ }))

    await user.click(
      within(dialog).getByRole("button", { name: /开始安装 \(4\)/ })
    )

    await waitFor(() => {
      expect(within(dialog).getAllByText("预览完成")).toHaveLength(4)
      expect(within(dialog).getAllByText("@sylixos/vsoa-core@1.4.2")).toHaveLength(2)
      expect(within(dialog).getAllByText("@acoinfo/vsoa-gateway@1.8.0")).toHaveLength(2)
      expect(within(dialog).getAllByText("default")).toHaveLength(2)
      expect(within(dialog).getAllByText("internal")).toHaveLength(2)
    })
  })

  test("lets operators select explicitly installable releases one at a time", async () => {
    const user = userEvent.setup()
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "仅显示可安装", pressed: true }))

    await screen.findByText("@armory/diagnostic-archive")
    expect(screen.queryByRole("button", { name: "安装 @armory/diagnostic-archive@2.0.4" })).toBeNull()
    expect(screen.queryByRole("checkbox", { name: "选择软件包 @armory/diagnostic-archive@2.0.4" })).toBeNull()

    expect(screen.queryByRole("checkbox", { name: "全选已加载制品" })).toBeNull()
    await user.click(screen.getByRole("checkbox", { name: "选择软件包 @sylixos/vsoa-core@1.4.2" }))
    await user.click(screen.getByRole("checkbox", { name: "选择软件包 @sylixos-middleware/libfftw3@3.3.11" }))
    await user.click(screen.getByRole("button", { name: "安装选中 (2)" }))

    const dialog = await screen.findByRole("dialog", { name: "安装软件包到设备" })
    expect(within(dialog).getByText("@sylixos/vsoa-core@1.4.2")).toBeTruthy()
    expect(within(dialog).getByText("@sylixos-middleware/libfftw3@3.3.11")).toBeTruthy()
    expect(within(dialog).queryByText("@armory/diagnostic-archive@2.0.4")).toBeNull()
  })

  test("selects catalog rows from their content without changing what the row actions do", async () => {
    const user = userEvent.setup()
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "仅显示可安装", pressed: true }))

    const catalog = within(await screen.findByRole("region", { name: "制品列表" }))
    const spec = "@sylixos-middleware/libfftw3@3.3.11"
    const label = `选择软件包 ${spec}`
    const checkbox = catalog.getByRole("checkbox", { name: label })
    const batch = { name: /安装选中/ }

    await user.click(catalog.getByText("@armory/diagnostic-archive"))
    expect(screen.queryByRole("button", batch)).toBeNull()

    await user.click(catalog.getByText("@sylixos-middleware/libfftw3"))
    expect(checkbox.getAttribute("aria-checked")).toBe("true")
    expect(screen.getByRole("button", { name: "安装选中 (1)" })).toBeTruthy()

    await user.click(catalog.getByText("FFTW 快速傅里叶变换运行库"))
    expect(checkbox.getAttribute("aria-checked")).toBe("false")
    expect(screen.queryByRole("button", batch)).toBeNull()

    checkbox.focus()
    await user.keyboard(" ")
    expect(checkbox.getAttribute("aria-checked")).toBe("true")

    const result = await agent.act({ steps: [{ ref: label, action: "setChecked", args: [false] }] })
    expect(result.ok, result.error?.message).toBe(true)
    expect(screen.queryByRole("button", batch)).toBeNull()

    const install = catalog.getByRole("button", { name: `安装 ${spec}` })
    await user.click(install)
    const dialog = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    expect(dialog.getByText(spec)).toBeTruthy()
    expect(checkbox.getAttribute("aria-checked")).toBe("false")
    await user.click(dialog.getByRole("button", { name: "关闭安装窗口" }))
    await waitFor(() => expect(document.activeElement).toBe(install))
    expect(screen.queryByRole("button", batch)).toBeNull()
  })

  test("renders indexed actions without waiting for devices or checking rows without a version", async () => {
    let finish!: (devices: never[]) => void
    vi.spyOn(armoryApi, "listRemoteDevices").mockReturnValueOnce(new Promise((resolve) => { finish = resolve }))
    const check = vi.spyOn(armoryApi, "checkPackageInstallability")
    const search = armoryApi.searchPackages
    vi.spyOn(armoryApi, "searchPackages").mockImplementationOnce(async (...args) => {
      const page = await search(...args)
      return { ...page, packages: [...page.packages, { ...page.packages[0]!, name: "unpublished", version: null, installable: null }] }
    })
    const user = userEvent.setup()
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "仅显示可安装", pressed: true }))
    expect(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" })).toBeTruthy()
    expect(screen.getByRole("button", { name: "下载 @armory/diagnostic-archive@2.0.4" })).toBeTruthy()
    expect(screen.getByText("暂无版本")).toBeTruthy()
    expect(check).not.toHaveBeenCalled()
    finish([])
  })

  test("continues checking an earlier mirror after switching tabs and prunes only its unconfirmed selection", async () => {
    const user = userEvent.setup()
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "仅显示可安装", pressed: true }))
    await user.click(await screen.findByRole("checkbox", {
      name: "选择软件包 @sylixos/vsoa-core@1.4.2",
    }))
    await user.click(screen.getByRole("tab", { name: "internal" }))
    await user.click(await screen.findByRole("checkbox", {
      name: "选择软件包 @acoinfo/vsoa-gateway@1.8.0",
    }))

    const originalSearch = armoryApi.searchPackages
    vi.spyOn(armoryApi, "searchPackages").mockImplementationOnce(async (...args) => {
      const result = await originalSearch(...args)
      return {
        ...result,
        packages: result.packages.map((item) =>
          item.name === "vsoa-core" ? { ...item, installable: null } : item
        ),
      }
    })
    let resolveManifest: ((flags: (boolean | null)[]) => void) | undefined
    const manifest = new Promise<(boolean | null)[]>((resolve) => {
      resolveManifest = resolve
    })
    vi.spyOn(armoryApi, "checkPackageInstallability").mockReturnValueOnce(manifest)

    await user.click(screen.getByRole("tab", { name: "default" }))
    await screen.findByRole("progressbar", { name: "正在查询 @sylixos/vsoa-core@1.4.2 的安装能力" })
    await user.click(screen.getByRole("tab", { name: "internal" }))
    await screen.findByRole("checkbox", { name: "选择软件包 @acoinfo/vsoa-gateway@1.8.0" })
    const blocked = screen.getByRole("button", { name: "安装选中 (2)" })
    expect(blocked.getAttribute("aria-disabled")).toBe("true")
    await user.click(blocked)
    expect(screen.queryByRole("dialog")).toBeNull()

    resolveManifest?.([null])
    await user.click(await screen.findByRole("button", { name: "安装选中 (1)" }))
    const dialog = await screen.findByRole("dialog", { name: "安装软件包到设备" })
    expect(within(dialog).getByText("@acoinfo/vsoa-gateway@1.8.0")).toBeTruthy()
    expect(within(dialog).queryByText("@sylixos/vsoa-core@1.4.2")).toBeNull()
  })

  test("settles individual catalog rows before a slower manifest and ignores late updates after navigation", async () => {
    const user = userEvent.setup()
    const search = armoryApi.searchPackages
    vi.spyOn(armoryApi, "searchPackages").mockImplementationOnce(async (...args) => {
      const page = await search(...args)
      return { ...page, packages: page.packages.map((pkg) => ({ ...pkg, installable: null })) }
    })
    let notify: (index: number, flag: boolean | null) => void = () => { throw new Error("尚未查询") }
    let finish: (flags: (boolean | null)[]) => void = () => { throw new Error("尚未查询") }
    vi.spyOn(armoryApi, "checkPackageInstallability").mockImplementationOnce((_targets, callback) => {
      notify = callback
      return new Promise((resolve) => { finish = resolve })
    })
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "仅显示可安装", pressed: true }))
    const spec = "@sylixos/vsoa-core@1.4.2"
    await screen.findByRole("progressbar", { name: `正在查询 ${spec} 的安装能力` })
    const rows = () => Array.from(document.querySelectorAll<HTMLElement>(".package-list-scroll .list-row"))
    expect(rows()[4]?.textContent).toContain("@sylixos/vsoa-core")
    notify(4, true)
    expect(await screen.findByRole("button", { name: `安装 ${spec}` })).toBeTruthy()
    expect(rows()[4]?.textContent).toContain("@sylixos/vsoa-core")
    notify(0, null)
    expect(await screen.findByText("安装能力未知")).toBeTruthy()
    expect(screen.getAllByRole("progressbar")).toHaveLength(4)
    expect(screen.queryByRole("button", { name: /下载 @armory\/diagnostic-archive/ })).toBeNull()
    await user.click(screen.getByRole("tab", { name: "internal" }))
    await screen.findByText("@acoinfo/vsoa-gateway")
    notify(3, true)
    finish([null, false, false, true, true, false])
    await waitFor(() => {
      expect(screen.queryByText("@sylixos/vsoa-core")).toBeNull()
      expect(screen.getByRole("button", { name: "安装 @acoinfo/vsoa-gateway@1.8.0" })).toBeTruthy()
    })
  })

  test("preserves mirror order and downloads a non-installable version only once per click sequence", async () => {
    const user = userEvent.setup()
    let finish!: (path: string) => void
    const download = vi.spyOn(armoryApi, "downloadPackage").mockImplementationOnce(
      () => new Promise<string>((resolve) => { finish = resolve })
    )
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "仅显示可安装", pressed: true }))
    const spec = "@armory/diagnostic-archive@2.0.4"
    const button = await screen.findByRole("button", { name: `下载 ${spec}` })
    const actions = Array.from(document.querySelectorAll(".package-list-scroll .list-row button[aria-label]"))
      .map((el) => el.getAttribute("aria-label")).filter((label) => /^(安装|下载) /.test(label ?? ""))
    expect(actions).toEqual([
      `下载 ${spec}`,
      "下载 @realevo/realevo-stream@3.0.5",
      "下载 @realevo/realevo-stream-patch@3.0.5",
      "下载 @acohub-market/market-page@1.0.0",
      "安装 @sylixos/vsoa-core@1.4.2",
      "安装 @sylixos-middleware/libfftw3@3.3.11",
    ])
    const selected = screen.getByRole("checkbox", { name: "选择软件包 @sylixos/vsoa-core@1.4.2" })
    await user.click(selected)
    await user.click(button)
    await user.click(button)
    expect(selected.getAttribute("aria-checked")).toBe("true")
    expect(screen.getByRole("button", { name: "安装选中 (1)" })).toBeTruthy()
    expect(download).toHaveBeenCalledExactlyOnceWith(
      { repoAlias: "default", repoUrl: "https://armory.acoinfo.com", spec },
      expect.any(Function)
    )
    expect(button.getAttribute("aria-disabled")).toBe("true")
    expect(screen.queryByRole("dialog")).toBeNull()
    finish("Downloads/armory-fixture")
    await screen.findByText("已下载至 Downloads/armory-fixture")
    expect(button.getAttribute("aria-disabled")).not.toBe("true")
    download.mockRejectedValueOnce(new Error("文件下载失败"))
    await user.click(button)
    await screen.findByText("文件下载失败")
    expect(button.getAttribute("aria-disabled")).not.toBe("true")
  })

  test("asks per pending download and never treats Escape as approval", async () => {
    const user = userEvent.setup()
    const spec = "@armory/diagnostic-archive@2.0.4"
    const request = { kind: "redirect", id: "41", mirror: "http://mirror.test:8080", destination: "http://files.test:9090", package: spec, device: null } as const
    let finish!: (path: string) => void
    vi.spyOn(armoryApi, "downloadPackage").mockImplementationOnce((_target, update) => {
      update(request)
      update({ ...request, id: "42", destination: "http://files.test:9091" })
      update({ ...request, id: "43", destination: "http://files.test:9092" })
      return new Promise((resolve) => { finish = resolve })
    })
    const answer = vi.spyOn(armoryApi, "answerOperationApproval").mockResolvedValue(undefined)
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "仅显示可安装", pressed: true }))
    await user.click(await screen.findByRole("button", { name: `下载 ${spec}` }))
    const dialog = within(await screen.findByRole("alertdialog", { name: "允许明文 HTTP 取件？" }))
    expect(dialog.getByText(request.mirror)).toBeTruthy()
    expect(dialog.getByText(request.destination)).toBeTruthy()
    expect(dialog.getByText(spec)).toBeTruthy()
    expect(answer).not.toHaveBeenCalled()
    await waitFor(() => expect(document.activeElement).toBe(dialog.getByRole("button", { name: "取消取件" })))
    const refused = await agent.act({
      steps: [{ ref: "允许明文 HTTP 取件？", action: "press", args: ["仅允许本次"] }],
    })
    expect(refused.ok).toBe(false)
    expect(refused.error?.message).toMatch(/person/i)
    expect(answer).not.toHaveBeenCalled()
    await user.keyboard("{Escape}")
    expect(answer).toHaveBeenCalledExactlyOnceWith("41", false)
    await screen.findByText("http://files.test:9091")
    await user.click(screen.getByRole("button", { name: "仅允许本次" }))
    expect(answer.mock.calls).toEqual([["41", false], ["42", true]])
    await screen.findByText("http://files.test:9092")
    const remember = await agent.act({
      steps: [{ ref: "允许明文 HTTP 取件？", action: "press", args: ["允许并记住"] }],
    })
    expect(remember.ok).toBe(false)
    expect(remember.error?.message).toMatch(/person/i)
    expect(answer).toHaveBeenCalledTimes(2)
    await user.click(screen.getByRole("button", { name: "允许并记住" }))
    expect(answer).toHaveBeenLastCalledWith("43", true, true)
    finish("Downloads/verified-file")
    await screen.findByText("已下载至 Downloads/verified-file")
    expect(screen.queryByRole("alertdialog")).toBeNull()
  })

  test("shows the dependency and device in an install download prompt", async () => {
    const user = userEvent.setup()
    const device = "sylix-demo-01"
    const dependency = "@qa/dependency@2.0.0"
    let deny!: (reason: Error) => void
    vi.spyOn(armoryApi, "installPackages").mockImplementationOnce((_request, _progress, update) => {
      update?.({ kind: "redirect", id: "43", mirror: "http://mirror.test", destination: "http://files.test", package: dependency, device })
      return new Promise((_resolve, reject) => { deny = reject })
    })
    const answer = vi.spyOn(armoryApi, "answerOperationApproval").mockImplementation(async () => {
      deny(new Error("已取消 HTTP 取件"))
    })
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" }))
    const install = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    await user.click(install.getByRole("checkbox", { name: device }))
    await user.click(install.getByRole("button", { name: "开始安装 (1)" }))
    const prompt = within(await screen.findByRole("alertdialog", { name: "允许明文 HTTP 取件？" }))
    expect(prompt.getByText(`${dependency} · ${device}`)).toBeTruthy()
    await user.click(prompt.getByRole("button", { name: "取消取件" }))
    expect(answer).toHaveBeenCalledExactlyOnceWith("43", false)
    expect(await install.findByText("已取消 HTTP 取件")).toBeTruthy()
    expect(screen.queryByRole("alertdialog")).toBeNull()
  })

  test("runs lifecycle scripts without asking for a second approval", async () => {
    const user = userEvent.setup()
    const board = "sylix-demo-01"
    vi.spyOn(armoryApi, "installPackages").mockImplementationOnce(async () => new Promise(() => {}))
    const answer = vi.spyOn(armoryApi, "answerOperationApproval")
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" }))
    const install = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    await user.click(install.getByRole("checkbox", { name: board }))
    await user.click(install.getByRole("button", { name: "开始安装 (1)" }))
    await install.findByRole("button", { name: "安装中…" })
    expect(screen.queryByRole("alertdialog")).toBeNull()
    expect(answer).not.toHaveBeenCalled()
  })

  test.each([false, true])("requires one-time overwrite approval even on reinstall (allow=%s)", async (allow) => {
    const user = userEvent.setup()
    const board = "sylix-demo-01"
    const spec = "@sylixos/vsoa-core@1.4.2"
    const paths = ["/lib/libvsoa.so", "/etc/vsoa.conf", "/bin/vsoa", "/etc/vsoa.local"]
    vi.spyOn(armoryApi, "installPackages").mockImplementationOnce(async (request, _progress, update) => {
      expect(request.options.reinstallSameVersion).toBe(true)
      update?.({ kind: "overwrite", id: "46", device: board, package: spec, paths })
      return new Promise(() => {})
    })
    const answer = vi.spyOn(armoryApi, "answerOperationApproval").mockResolvedValue(undefined)
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: `安装 ${spec}` }))
    const install = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    await user.click(install.getByRole("checkbox", { name: board }))
    await user.click(install.getByRole("checkbox", { name: "覆盖安装同版本" }))
    await user.click(install.getByRole("button", { name: "开始安装 (1)" }))
    const title = "覆盖设备上已有的文件？"
    const prompt = within(await screen.findByRole("alertdialog", { name: title }))
    expect(prompt.getByText(`${spec} · ${board}`)).toBeTruthy()
    expect(prompt.queryByRole("button", { name: "允许并记住" })).toBeNull()
    const summary = prompt.getByText("将覆盖的文件 (4)")
    await user.click(summary)
    expect(prompt.getByRole("region", { name: "将覆盖的文件" }).textContent).toBe(paths.join("\n"))
    await user.click(summary)
    const result = await agent.act({ steps: [{ ref: title, action: "press", args: ["仅本次覆盖"] }] })
    expect(result.error?.message).toMatch(/person/i)
    expect(answer).not.toHaveBeenCalled()
    await user.click(prompt.getByRole("button", { name: allow ? "仅本次覆盖" : "取消安装" }))
    expect(answer).toHaveBeenCalledExactlyOnceWith("46", allow)
    expect(screen.queryByRole("alertdialog", { name: title })).toBeNull()
  })

  test.each([
    { isMain: true, dependents: ["@qa/app@1.0.0", "@qa/tool@2.0.0"], allow: false },
    { isMain: false, dependents: [], allow: false },
    { isMain: true, dependents: [], allow: true },
    { isMain: false, dependents: ["@qa/app@1.0.0"], allow: true },
  ])("offers an upgrade with the appropriate decline action: %j", async ({ isMain, dependents, allow }) => {
    const user = userEvent.setup()
    const board = (await armoryApi.listRemoteDevices())[0]!.alias
    const spec = "@sylixos/vsoa-core@1.4.2"
    const current = isMain ? "@sylixos/vsoa-core@1.3.0" : "@qa/lib@1.0.0"
    const target = isMain ? spec : "@qa/lib@2.0.0"
    const finish = Promise.withResolvers<Awaited<ReturnType<typeof installPackages>>>()
    vi.spyOn(armoryApi, "installPackages").mockImplementationOnce((request, _progress, update) => {
      expect(request.options.forceUpgrade).toBe(false)
      update?.({ kind: "upgrade", id: "upgrade-1", device: board, current, target, isMain, dependents })
      return finish.promise
    })
    const answer = vi.spyOn(armoryApi, "answerOperationApproval").mockResolvedValue(undefined)
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: `安装 ${spec}` }))
    const install = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    await user.click(install.getByRole("checkbox", { name: board }))
    await user.click(install.getByRole("button", { name: "开始安装 (1)" }))
    const title = "升级已安装的软件包？"
    const prompt = within(await screen.findByRole("alertdialog", { name: title }))
    expect(prompt.getByText(`${current} → ${target}`)).toBeTruthy()
    expect(prompt.getByText(`设备：${board}`)).toBeTruthy()
    expect(prompt.queryAllByRole("listitem").map((item) => item.textContent)).toEqual(dependents)
    expect(!!prompt.queryByRole("list")).toBe(dependents.length > 0)
    expect(!!prompt.queryByText(/可能破坏/)).toBe(dependents.length > 0)
    const negative = prompt.getByRole("button", { name: isMain ? "取消安装" : "跳过此升级" })
    const attempt = await agent.act({ steps: [{ ref: title, action: "press", args: ["确认升级"] }] })
    expect(attempt.error?.message).toMatch(/person/i)
    expect(answer).not.toHaveBeenCalled()
    await user.click(allow ? prompt.getByRole("button", { name: "确认升级" }) : negative)
    expect(answer).toHaveBeenCalledExactlyOnceWith("upgrade-1", allow)

    const cancelled = isMain && !allow
    finish.resolve({ batchId: "upgrade", total: 1, succeeded: +!cancelled, cancelled: +cancelled, alreadyInstalled: 0,
      failed: 0, unconfirmed: 0, simulated: 0, results: [{ repoAlias: "default", repoUrl: "https://armory.acoinfo.com",
        package: spec, device: board, alreadyInstalled: false, status: cancelled ? "cancelled" : "succeeded",
        message: cancelled ? "已取消主包升级" : "" }],
    })
    expect(await install.findByText(cancelled ? "已取消" : "已安装", { exact: true })).toBeTruthy()
    if (cancelled) {
      expect(install.getByText("已取消主包升级")).toBeTruthy()
      expect(install.getByText("已取消 1")).toBeTruthy()
      expect(screen.getByText("已取消 1", { selector: ".status-pill span" }).closest("[role=status]")?.getAttribute("data-tone")).toBe("neutral")
    }
  })

  test.each([false, true])("asks separately before executing the final dependency plan (allow=%s)", async (allow) => {
    const user = userEvent.setup()
    const board = (await armoryApi.listRemoteDevices())[0]!.alias
    const actions = ["升级 @qa/lib@1.0.0 → @qa/lib@2.0.0", "安装 @sylixos/vsoa-core@1.4.2"]
    vi.spyOn(armoryApi, "installPackages").mockImplementationOnce(async (_request, _progress, update) => {
      update?.({ kind: "upgradePlan", id: "plan", device: board, actions })
      return new Promise(() => {})
    })
    const reply = vi.spyOn(armoryApi, "answerOperationApproval").mockResolvedValue(undefined)
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" }))
    const install = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    await user.click(install.getByRole("checkbox", { name: board }))
    await user.click(install.getByRole("button", { name: "开始安装 (1)" }))
    const title = "执行最终安装计划？"
    const prompt = within(await screen.findByRole("alertdialog", { name: title }))
    expect(within(prompt.getByRole("list", { name: "最终安装计划" })).getAllByRole("listitem").map(item => item.textContent)).toEqual(actions)
    expect((await agent.act({ steps: [{ ref: title, action: "press", args: ["执行计划"] }] })).error?.message).toMatch(/person/i)
    expect(reply).not.toHaveBeenCalled()
    await user.click(prompt.getByRole("button", { name: allow ? "执行计划" : "取消安装" }))
    expect(reply).toHaveBeenCalledExactlyOnceWith("plan", allow)
  })

  test.each([false, true])("confirms a missing device tool and handles architecture selection (select=%s)", async (select) => {
    const user = userEvent.setup()
    const board = (await armoryApi.listRemoteDevices())[0]!.alias
    const tool = "@fixture/tool-uname@latest"
    vi.spyOn(armoryApi, "installPackages").mockImplementationOnce(async (_request, _progress, update) => {
      update?.({ kind: "bootstrapTool", id: "boot", device: board, command: "uname", package: tool })
      vi.spyOn(armoryApi, "answerOperationApproval").mockImplementation(async (id, allow) => {
        if (id === "boot" && allow) update?.({ kind: "bootstrapArchitecture", id: "arch", device: board,
          package: tool, architectures: ["arm32", "arm64-generic"] })
      })
      return new Promise(() => {})
    })
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" }))
    const install = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    await user.click(install.getByRole("checkbox", { name: board }))
    await user.click(install.getByRole("button", { name: "开始安装 (1)" }))
    const toolPrompt = within(await screen.findByRole("alertdialog", { name: "安装 SylixOS 工具 uname？" }))
    expect(toolPrompt.getByText(`${tool} · ${board}`)).toBeTruthy()
    await user.click(toolPrompt.getByRole("button", { name: "安装工具" }))
    const title = "选择 SylixOS 架构"
    const prompt = within(await screen.findByRole("alertdialog", { name: title }))
    await waitFor(() => expect(document.activeElement).toBe(prompt.getByRole("button", { name: "取消操作" })))
    const useArm64 = { ref: title, action: "press", args: ["arm64-generic"] }
    expect((await agent.act({ steps: [useArm64] })).error?.message).toMatch(/person/i)
    expect(armoryApi.answerOperationApproval).toHaveBeenCalledExactlyOnceWith("boot", true)
    if (select) {
      await user.click(prompt.getByRole("button", { name: "arm64-generic" }))
      expect(armoryApi.answerOperationApproval).toHaveBeenLastCalledWith("arch", true, undefined, 1)
    } else {
      await user.keyboard("{Escape}")
      expect(armoryApi.answerOperationApproval).toHaveBeenLastCalledWith("arch", false)
    }
  })

  test("automatically confirms upgrades for just one batch, independently of reinstallation", async () => {
    const user = userEvent.setup()
    const board = (await armoryApi.listRemoteDevices())[0]!.alias
    const run = vi.spyOn(armoryApi, "installPackages")
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" }))
    const title = "安装软件包到设备"
    const install = within(await screen.findByRole("dialog", { name: title }))
    const option = install.getByRole("checkbox", { name: "自动确认本批次升级" })
    expect(option.getAttribute("aria-checked")).toBe("false")
    await user.click(install.getByRole("checkbox", { name: board }))
    await user.click(option)
    expect(install.getByRole("checkbox", { name: "覆盖安装同版本" }).getAttribute("aria-checked")).toBe("false")
    const attempt = await agent.act({ steps: [{ ref: title, action: "press", args: ["开始安装 (1)"] }] })
    expect(attempt.error?.message).toMatch(/person/i)
    expect(run).not.toHaveBeenCalled()
    await user.click(install.getByRole("button", { name: "开始安装 (1)" }))
    await install.findByText("预览完成")
    expect(run.mock.calls[0]?.[0].options).toMatchObject({ forceUpgrade: true, reinstallSameVersion: false })
    await user.click(install.getByRole("button", { name: "关闭" }))
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "安装结果" })).toBeNull())
    await user.click(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" }))
    const next = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    expect(next.getByRole("checkbox", { name: "自动确认本批次升级", checked: false })).toBeTruthy()
  })

  test("uses install copy when a mismatched install record affects installation", async () => {
    const user = userEvent.setup()
    const board = "sylix-demo-01"
    vi.spyOn(armoryApi, "installPackages").mockImplementationOnce(async (_request, _progress, update) => {
      update?.({
        kind: "recordMismatch",
        id: "45",
        device: board,
        package: "@sylixos/vsoa-core@1.4.2",
        records: [{
          directory: "@sylixos-middleware/libjsoncpp@1.7.7",
          declared: "@sylixos-middleware/drogon@1.46.0",
          paths: ["/lib/libjsoncpp.so"],
        }],
      })
      return new Promise(() => {})
    })
    const answer = vi.spyOn(armoryApi, "answerOperationApproval").mockResolvedValue(undefined)
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "安装 @sylixos/vsoa-core@1.4.2" }))
    const install = within(await screen.findByRole("dialog", { name: "安装软件包到设备" }))
    await user.click(install.getByRole("checkbox", { name: board }))
    await user.click(install.getByRole("button", { name: "开始安装 (1)" }))
    const prompt = within(await screen.findByRole("alertdialog", { name: "安装记录不一致，继续安装？" }))
    expect(prompt.getByText("@sylixos/vsoa-core@1.4.2 · sylix-demo-01")).toBeTruthy()
    await user.click(prompt.getByRole("button", { name: "继续安装" }))
    expect(answer).toHaveBeenCalledExactlyOnceWith("45", true)
  })

  test("defaults to confirmed installable releases and restores the original rows without losing selection", async () => {
    const user = userEvent.setup()
    const search = armoryApi.searchPackages
    const run = vi.spyOn(armoryApi, "searchPackages").mockImplementationOnce(async (...args) => ({
      ...await search(...args), count: 5,
      packages: [
        { ...catalogPackage, name: "verified-later", installable: null },
        { ...catalogPackage, name: "ready" },
        { ...catalogPackage, name: "download-only", installable: false },
        { ...catalogPackage, name: "unknown", installable: null },
        { ...catalogPackage, name: "unpublished", version: null },
      ],
    }))
    const check = Promise.withResolvers<(boolean | null)[]>()
    let report!: Parameters<typeof armoryApi.checkPackageInstallability>[1]
    vi.spyOn(armoryApi, "checkPackageInstallability").mockImplementationOnce((_targets, notify) => {
      report = notify
      return check.promise
    })
    render(() => <App />)
    const toggle = await screen.findByRole("button", { name: "仅显示可安装", pressed: true })
    const first = await screen.findByRole("checkbox", { name: "选择软件包 @qa/ready@1.0.0" })
    expect(screen.queryByText("@qa/verified-later")).toBeNull()
    expect(screen.queryByText("@qa/download-only")).toBeNull()
    expect(screen.queryByText("@qa/unpublished")).toBeNull()
    await user.click(first)
    report?.(0, true)
    await screen.findByRole("checkbox", { name: "选择软件包 @qa/verified-later@1.0.0" })
    check.resolve([true, null])
    expect(screen.queryByText("@qa/unknown")).toBeNull()

    toggle.focus()
    await user.keyboard(" ")
    expect(toggle.getAttribute("aria-pressed")).toBe("false")
    expect(document.activeElement).toBe(toggle)
    expect(screen.getByRole("button", { name: "下载 @qa/download-only@1.0.0" })).toBeTruthy()
    expect(await screen.findByText("安装能力未知")).toBeTruthy()
    expect(screen.getByText("暂无版本")).toBeTruthy()
    expect(screen.getByRole("checkbox", { name: "选择软件包 @qa/ready@1.0.0", checked: true })).toBeTruthy()
    const reapply = await agent.act({ steps: [{ ref: "仅显示可安装", action: "setPressed", args: [true] }] })
    expect(reapply.ok, reapply.error?.message).toBe(true)
    expect(toggle.getAttribute("aria-pressed")).toBe("true")
    expect(screen.queryByText("@qa/download-only")).toBeNull()
    expect(run).toHaveBeenCalledTimes(1)
  })

  test("reveals filtered search results without clearing the search and keeps the choice across navigation", async () => {
    const user = userEvent.setup()
    render(() => <App />)
    await screen.findByText("@sylixos/vsoa-core")
    const input = screen.getByRole<HTMLInputElement>("combobox", { name: "搜索制品" })
    await user.type(input, "diagnostic-archive")
    await user.click(screen.getByRole("button", { name: "搜索" }))
    await screen.findByText("未找到可安装制品")
    await user.click(screen.getByRole("button", { name: "显示全部制品" }))
    expect(input.value).toBe("diagnostic-archive")
    expect(screen.getByRole("button", { name: "下载 @armory/diagnostic-archive@2.0.4" })).toBeTruthy()
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "仅显示可安装", pressed: false }))
    await user.click(screen.getByRole("button", { name: "设置" }))
    await user.click(screen.getByRole("button", { name: "制品仓库" }))
    expect(await screen.findByRole("button", { name: "仅显示可安装", pressed: false })).toBeTruthy()
  })

  test("continues across entirely filtered pages and retries a failed page in place", async () => {
    const user = userEvent.setup()
    const heldCheck = Promise.withResolvers<boolean[]>()
    vi.spyOn(armoryApi, "checkPackageInstallability").mockReturnValueOnce(heldCheck.promise)
    const original = armoryApi.searchPackages
    let pageTwoAttempts = 0
    const search = vi.spyOn(armoryApi, "searchPackages").mockImplementation(async (...args) => {
      const page = await original(...args)
      if (page.pageNum === 2 && pageTwoAttempts++ === 0) throw new Error("下一页暂不可用")
      return { ...page, count: 33, packages: page.pageNum === 3
        ? [{ ...catalogPackage, name: "last-installable" }]
        : Array.from({ length: 16 }, (_, index) => ({ ...catalogPackage,
          name: `page-${page.pageNum}-${index}`, installable: page.pageNum === 1 && index === 0 ? null : false,
        })) }
    })
    render(() => <App />)
    await screen.findByLabelText("正在加载制品列表")
    expect(screen.queryByText("未找到可安装制品")).toBeNull()
    heldCheck.resolve([false])
    await user.click(await screen.findByRole("button", { name: "重试加载" }))
    await screen.findByRole("checkbox", { name: "选择软件包 @qa/last-installable@1.0.0" })
    expect(search.mock.calls.map(([params]) => params?.pageNum)).toEqual([1, 2, 2, 3])
    expect(screen.queryByText(/@qa\/page-/)).toBeNull()
  })

  test("loads pages near the bottom, retries a failed page only on request, and resets scroll for a search", async () => {
    seedPagedCatalog()
    const search = vi.spyOn(armoryApi, "searchPackages")
    const requests = () => search.mock.calls.map(([params]) => [params?.pageNum, params?.pageSize])
    const user = userEvent.setup()
    render(() => <App />)
    const list = await screen.findByRole("region", { name: "制品列表" })
    const catalog = within(list)
    await catalog.findByText("@qa/pkg-16")
    expect(list.tabIndex).toBe(0)
    expect(requests()).toEqual([[1, 16]])
    expect(screen.queryByRole("button", { name: /显示更多/ })).toBeNull()
    expect(screen.queryByRole("spinbutton", { name: "页码" })).toBeNull()
    expect(screen.queryByRole("combobox", { name: "每页条数" })).toBeNull()

    const selection = { name: "选择软件包 @qa/pkg-2@1.0.0" }
    await user.click(catalog.getByRole("checkbox", selection))
    setCatalogViewport(list)
    scrollCatalog(list, 4)
    await waitFor(() => expect(catalog.queryByText("@qa/pkg-16")).toBeNull())
    expect(requests()).toEqual([[1, 16]])

    search.mockRejectedValueOnce(new Error("网络中断"))
    scrollCatalog(list, 11)
    await screen.findByRole("button", { name: "重试加载" })
    await screen.findAllByText(/网络中断/)
    expect(catalog.getByText("@qa/pkg-16")).toBeTruthy()
    expect(requests()).toEqual([[1, 16], [2, 16]])

    scrollCatalog(list, 0)
    await catalog.findByRole("checkbox", { ...selection, checked: true })
    scrollCatalog(list, 12)
    await catalog.findByText("@qa/pkg-16")
    expect(requests()).toEqual([[1, 16], [2, 16]])

    await user.click(await screen.findByRole("button", { name: "重试加载" }))
    await catalog.findByText("@qa/pkg-17")
    expect(screen.queryByRole("button", { name: "重试加载" })).toBeNull()
    scrollCatalog(list, 27)
    await catalog.findByText("@qa/pkg-33")
    scrollCatalog(list, 32)
    await catalog.findByText("@qa/pkg-36")
    expect(requests()).toEqual([[1, 16], [2, 16], [2, 16], [3, 16]])
    expect(screen.getByRole("button", { name: "安装选中 (1)" })).toBeTruthy()

    await user.type(screen.getByLabelText("搜索制品"), "pkg-7")
    await user.click(screen.getByRole("button", { name: "搜索" }))
    await screen.findByText("@qa/pkg-7")
    const filteredList = screen.getByRole("region", { name: "制品列表" })
    expect(filteredList.scrollTop).toBe(0)
    expect(within(filteredList).queryByText("@qa/pkg-8")).toBeNull()
    await user.click(within(filteredList).getByRole("checkbox", { name: "选择软件包 @qa/pkg-7@1.0.0" }))
    expect(screen.getByRole("button", { name: "安装选中 (2)" })).toBeTruthy()
  })

  test("keeps streamed rows live, requests a pending page once, and discards a late page after switching mirrors", async () => {
    const original = armoryApi.searchPackages
    const { promise: held, resolve: finishPage } = Promise.withResolvers<void>()
    const search = vi.spyOn(armoryApi, "searchPackages").mockImplementation(async (...args) => {
      const page = await original(...args)
      if (page.repoAlias !== "default") return page
      if (page.pageNum === 2) {
        await held
        return { ...page, count: 17, packages: [{ ...catalogPackage, name: "late-page" }] }
      }
      return { ...page, count: 17, packages: Array.from({ length: 16 }, (_, i) => ({
        ...catalogPackage, name: `held-${i}`, installable: i === 0 ? null : false,
      })) }
    })
    const { promise: check, resolve: finishCheck } = Promise.withResolvers<boolean[]>()
    vi.spyOn(armoryApi, "checkPackageInstallability").mockReturnValueOnce(check)
    const user = userEvent.setup()
    render(() => <App />)
    await user.click(await screen.findByRole("button", { name: "仅显示可安装", pressed: true }))
    const list = await screen.findByRole("region", { name: "制品列表" })
    const catalog = within(list)
    const checking = { name: "正在查询 @qa/held-0@1.0.0 的安装能力" }
    const loading = { name: "正在加载更多制品" }
    await catalog.findByRole("progressbar", checking)
    setCatalogViewport(list)
    scrollCatalog(list, 11)
    await screen.findByRole("status", loading)

    scrollCatalog(list, 0)
    await catalog.findByRole("progressbar", checking)
    scrollCatalog(list, 12)
    await catalog.findByText("@qa/held-15")
    scrollCatalog(list, 0)
    finishCheck([true])
    await catalog.findByRole("button", { name: "安装 @qa/held-0@1.0.0" })
    expect(screen.getByRole("status", loading)).toBeTruthy()
    const isHeldPage = ([params]: Parameters<typeof original>) =>
      params?.repoAlias === "default" && params.pageNum === 2
    expect(search.mock.calls.filter(isHeldPage)).toHaveLength(1)
    const pendingPage = search.mock.results[search.mock.calls.findIndex(isHeldPage)]!.value

    scrollCatalog(list, 12)
    await catalog.findByText("@qa/held-15")
    await user.click(screen.getByRole("tab", { name: "internal" }))
    await screen.findByText("@acoinfo/vsoa-gateway")
    expect(screen.getByRole("region", { name: "制品列表" }).scrollTop).toBe(0)
    finishPage()
    await pendingPage
    await Promise.resolve()
    expect(screen.getByText("@acoinfo/vsoa-gateway")).toBeTruthy()
    expect(screen.queryByText("@qa/late-page")).toBeNull()
    expect(screen.queryByRole("status", loading)).toBeNull()
    expect(search.mock.calls.filter(isHeldPage)).toHaveLength(1)
  })

  test("preserves offscreen selections when selecting another virtual row", async () => {
    seedPagedCatalog()
    const user = userEvent.setup()
    render(() => <App />)
    const list = await screen.findByRole("region", { name: "制品列表" })
    const catalog = within(list)
    const selection = { name: "选择软件包 @qa/pkg-2@1.0.0" }
    const selected = await catalog.findByRole("checkbox", selection)
    await user.click(selected)
    expect(document.activeElement).toBe(selected)

    setCatalogViewport(list)
    scrollCatalog(list, 12)
    await catalog.findByText("@qa/pkg-17")
    expect(selected.isConnected).toBe(false)
    expect(document.activeElement).toBe(list)
    expect(screen.getByRole("button", { name: "安装选中 (1)" })).toBeTruthy()
    const nextSelection = { name: "选择软件包 @qa/pkg-17@1.0.0" }
    await user.click(catalog.getByRole("checkbox", nextSelection))
    expect(screen.getByRole("button", { name: "安装选中 (2)" })).toBeTruthy()

    scrollCatalog(list, 0)
    await user.click(await catalog.findByRole("checkbox", { ...selection, checked: true }))
    expect(screen.getByRole("button", { name: "安装选中 (1)" })).toBeTruthy()
    scrollCatalog(list, 12)
    await catalog.findByRole("checkbox", { ...nextSelection, checked: true })
  })

  test("returns focus to the catalog when the install trigger scrolls out of its virtual window", async () => {
    seedPagedCatalog()
    const user = userEvent.setup()
    render(() => <App />)
    const list = await screen.findByRole("region", { name: "制品列表" })
    const trigger = await within(list).findByRole("button", { name: "安装 @qa/pkg-2@1.0.0" })
    await user.click(trigger)
    const dialog = await screen.findByRole("dialog", { name: "安装软件包到设备" })
    setCatalogViewport(list)
    scrollCatalog(list, 12)
    await waitFor(() => expect(trigger.isConnected).toBe(false))
    await user.click(within(dialog).getByRole("button", { name: "关闭安装窗口" }))
    await waitFor(() => expect(document.activeElement).toBe(list))
  })

  test("rejects unsupported and unconfirmed release requests before any progress event", async () => {
    const events: string[] = []
    const request = {
      devices: (await armoryApi.listRemoteDevices()).filter((d) => d.alias === "sylix-demo-01"),
      options: { dryRun: false, reinstallSameVersion: true, simulate: true },
    }
    const progress = (event: { package: string }) => events.push(event.package)

    await expect(installPackages({
      ...request,
      packages: [{ repoAlias: "default", repoUrl: "https://armory.acoinfo.com", spec: "@armory/diagnostic-archive@2.0.4" }],
    }, progress)).rejects.toThrow("不支持安装")
    await expect(installPackages({
      ...request,
      packages: [{ repoAlias: "default", repoUrl: "https://armory.acoinfo.com", spec: "@demo/unconfirmed@1.0.0" }],
    }, progress)).rejects.toThrow("无法确认")
    expect(events).toEqual([])
  })

  test("does not report a real installation outside the desktop runtime", async () => {
    const progress = vi.fn()
    await expect(installPackages({
      packages: [{ repoAlias: "default", repoUrl: "https://armory.acoinfo.com", spec: "@sylixos-middleware/libfftw3@3.3.11" }],
      devices: await armoryApi.listRemoteDevices(),
      options: { dryRun: false, reinstallSameVersion: false, simulate: false },
    }, progress)).rejects.toThrow("请在桌面端安装制品")
    expect(progress).not.toHaveBeenCalled()
  })

  test("does not install a queued release from a mirror whose address changed", async () => {
    const target = {
      repoAlias: "default",
      repoUrl: "https://armory.acoinfo.com",
      spec: "@sylixos-middleware/libfftw3@3.3.11",
    }
    await setRepo({
      alias: target.repoAlias,
      url: "https://replacement.example.test",
      previous: { alias: target.repoAlias, url: target.repoUrl },
    })
    const events: string[] = []

    await expect(installPackages({
      packages: [target],
      devices: (await armoryApi.listRemoteDevices()).filter((d) => d.alias === "sylix-demo-01"),
      options: { dryRun: true, reinstallSameVersion: false, simulate: true },
    }, (event) => events.push(event.status))).rejects.toThrow("地址已变化")
    expect(events).toEqual([])
  })

  test("does not install onto a replacement device that reused a selected alias", async () => {
    const devices = (await armoryApi.listRemoteDevices()).filter((d) => d.alias === "sylix-demo-01")
    expect(devices).toHaveLength(1)
    await armoryApi.setRemoteDevice({ alias: "sylix-demo-01", url: "remote://qa@replacement.test", preservePassword: false })
    const progress = vi.fn()
    await expect(installPackages({
      packages: [{ repoAlias: "default", repoUrl: "https://armory.acoinfo.com", spec: "@sylixos-middleware/libfftw3@3.3.11" }],
      devices,
      options: { dryRun: false, reinstallSameVersion: false, simulate: true },
    }, progress)).rejects.toThrow("设备地址已变化")
    expect(progress).not.toHaveBeenCalled()
  })

  test("renames the only mirror without a reserved alias and keeps its account and selected package", async () => {
    resetBrowserFallbackState()
    expect((await listRepos()).map((repo) => repo.url)).toEqual(["https://armory.acoinfo.com"])
    await loginAccount({ repoAlias: "default", username: "fixture-user", password: "fixture-password" })
    const user = userEvent.setup()
    render(() => <App />)
    await user.click(await screen.findByRole("checkbox", { name: "选择软件包 @sylixos/vsoa-core@1.4.2" }))
    await user.click(screen.getByRole("button", { name: "镜像配置" }))
    await user.click(await screen.findByRole("button", { name: "编辑镜像源 default" }))
    const editor = await screen.findByRole("dialog", { name: "编辑镜像源 · default" })
    const alias = within(editor).getByLabelText<HTMLInputElement>("别名")
    expect(alias.value).toBe("default")
    expect(within(editor).getByLabelText<HTMLInputElement>("仓库 URL").value).toBe("https://armory.acoinfo.com")
    await user.clear(alias)
    await user.type(alias, "Team Mirror")
    await user.click(screen.getByRole("button", { name: "保存镜像源" }))
    await screen.findByRole("button", { name: "管理镜像源账号 Team Mirror" })
    expect(screen.getByText("fixture-user")).toBeTruthy()
    expect((await listRepos()).map((repo) => repo.alias)).toEqual(["Team Mirror"])
    expect((await getSettings()).repoUse).toBe("Team Mirror")

    await user.click(screen.getByRole("button", { name: "制品仓库" }))
    await screen.findByRole("tab", { name: "Team Mirror", selected: true })
    await user.click(await screen.findByRole("button", { name: "安装选中 (1)" }))
    const dialog = await screen.findByRole("dialog", { name: "安装软件包到设备" })
    expect(within(dialog).getByText("Team Mirror")).toBeTruthy()
  })

  test("reserves account badge space independently until each mirror check settles", async () => {
    const user = userEvent.setup()
    await loginAccount({ repoAlias: "internal", username: "fixture-user", password: "fixture-password" })
    const getStatus = armoryApi.getAccountStatus
    const release = new Map<string, () => void>()
    vi.spyOn(armoryApi, "getAccountStatus").mockImplementation(async (alias, repos) => {
      await new Promise<void>((resolve) => release.set(alias!, resolve))
      if (alias === "staging") throw new Error("连接失败")
      return getStatus(alias, repos)
    })
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "镜像配置" }))
    const pending = (alias: string) => screen.queryByRole("progressbar", { name: `正在加载 ${alias} 的账号` })
    await waitFor(() => expect(screen.getAllByRole("progressbar")).toHaveLength(3))
    release.get("internal")!()
    await screen.findByText("fixture-user")
    expect(pending("internal")).toBeNull()
    expect(pending("default")).toBeTruthy()
    expect(pending("staging")).toBeTruthy()
    release.get("default")!()
    release.get("staging")!()
    await waitFor(() => expect(screen.queryAllByRole("progressbar")).toHaveLength(0))
    expect(screen.getByText("fixture-user")).toBeTruthy()
  })

  test("shows the row's signed-in username and clears it on logout", async () => {
    const user = userEvent.setup()
    render(() => <App />)

    await user.click(screen.getByRole("button", { name: "镜像配置" }))
    expect(screen.queryByRole("button", { name: "账号" })).toBeNull()
    expect(screen.queryByRole("button", { name: /设为当前镜像源/ })).toBeNull()
    await user.click(await screen.findByRole("button", { name: "登录镜像源 default" }))
    const login = await screen.findByRole("dialog", { name: "登录镜像源 · default" })
    await user.type(within(login).getByLabelText("用户名"), "fixture-user")
    await user.type(within(login).getByLabelText("密码"), "fixture-password")
    await user.click(within(login).getByRole("button", { name: "登录" }))

    const manage = await screen.findByRole("button", { name: "管理镜像源账号 default" })
    expect(screen.getByText("fixture-user")).toBeTruthy()
    expect(screen.getByRole("button", { name: "登录镜像源 staging" })).toBeTruthy()

    await user.click(manage)
    const account = await screen.findByRole("dialog", { name: "镜像源账号 · default" })
    await user.click(within(account).getByRole("button", { name: "退出登录" }))
    await screen.findByRole("button", { name: "登录镜像源 default" })
    await waitFor(() => expect(screen.queryByText("fixture-user")).toBeNull())
  })

  test("requires a fresh explicit identity-server confirmation after dismissing login", async () => {
    const signIn = armoryApi.loginAccount
    const origin = "https://id.example.test"
    vi.spyOn(armoryApi, "loginAccount").mockImplementation(async (request, repos) => {
      if (request.approvedOrigin !== origin) throw new armoryApi.ConfirmIdentityOrigin(origin)
      return signIn(request, repos)
    })
    const user = userEvent.setup()
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "镜像配置" }))
    for (const confirm of [false, true]) {
      await user.click(await screen.findByRole("button", { name: "登录镜像源 default" }))
      const dialog = within(await screen.findByRole("dialog", { name: "登录镜像源 · default" }))
      await user.type(dialog.getByLabelText("用户名"), "operator")
      await user.type(dialog.getByLabelText("密码"), "fixture-password")
      await user.click(dialog.getByRole("button", { name: "登录" }))
      expect((await dialog.findByRole("status")).textContent).toContain(origin)
      expect(screen.queryByRole("button", { name: "管理镜像源账号 default" })).toBeNull()
      await user.click(dialog.getByRole("button", { name: confirm ? "向此服务器登录" : "关闭" }))
    }
    expect(await screen.findByRole("button", { name: "管理镜像源账号 default" })).toBeTruthy()
  })

  test("allows deleting the former configured default without choosing a current mirror", async () => {
    const user = userEvent.setup()
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "镜像配置" }))

    await user.click(await screen.findByRole("button", { name: "删除镜像源 default" }))
    const confirm = await screen.findByRole("alertdialog", { name: "删除镜像源 default" })
    await user.click(within(confirm).getByRole("button", { name: "确认删除" }))

    await waitFor(() => expect(screen.queryByRole("button", { name: "删除镜像源 default" })).toBeNull())
    expect((await listRepos()).map((repo) => repo.alias)).toEqual(["internal", "staging"])
    await user.click(screen.getByRole("button", { name: "制品仓库" }))
    expect(await screen.findByRole("tab", { name: "internal", selected: true })).toBeTruthy()
  })

  test("syncs mirror config to package tabs, manages devices, account credentials, and desktop settings", async () => {
    const user = userEvent.setup()
    render(() => <App />)

    await waitFor(() => {
      expect(screen.getByText("@sylixos-middleware/libfftw3")).toBeTruthy()
    })

    await user.click(screen.getByRole("button", { name: "镜像配置" }))
    expect(screen.queryByLabelText("别名")).toBeNull()
    await user.click(screen.getByRole("button", { name: "新增镜像源" }))
    await screen.findByRole("dialog", { name: "新增镜像源" })
    await user.type(screen.getByLabelText("别名"), "partner")
    await user.type(
      screen.getByLabelText("仓库 URL"),
      "https://partner.example.com/armory"
    )
    await user.click(screen.getByRole("button", { name: "保存镜像源" }))

    await waitFor(() => {
      expect(
        screen.getByRole("button", { name: "编辑镜像源 partner" })
      ).toBeTruthy()
    })

    await user.click(screen.getByRole("button", { name: "制品仓库" }))
    await waitFor(() => {
      expect(screen.getByRole("tab", { name: "partner" })).toBeTruthy()
    })

    await user.click(screen.getByRole("button", { name: "设备配置" }))
    await user.click(screen.getByRole("button", { name: "新增设备" }))
    await user.type(screen.getByLabelText("设备别名"), "device-demo")
    await user.type(screen.getByLabelText("主机 IP / 域名"), "192.0.2.199")
    await user.click(screen.getByRole("button", { name: "保存设备" }))

    await waitFor(() => {
      expect(screen.getByText("device-demo")).toBeTruthy()
    })

    await user.click(screen.getByRole("button", { name: "镜像配置" }))
    await user.click(await screen.findByRole("button", { name: "登录镜像源 partner" }))
    const login = await screen.findByRole("dialog", { name: "登录镜像源 · partner" })
    await user.type(within(login).getByLabelText("Access Token"), "tok_test_123456")
    await user.click(within(login).getByRole("button", { name: "保存 Token" }))

    await waitFor(() => {
      expect(screen.getByText("token-user")).toBeTruthy()
      expect(screen.getByRole("button", { name: "管理镜像源账号 partner" })).toBeTruthy()
    })

    await user.click(screen.getByRole("button", { name: "设置" }))
    expect(screen.getByRole("textbox", { name: "本地缓存路径" })).toBeTruthy()
    expect(screen.queryByRole("button", { name: "检查更新" })).toBeNull()
  })

  test("starts with an empty password and leaves an existing device password unchanged", async () => {
    const save = vi.spyOn(armoryApi, "setRemoteDevice")
    const user = userEvent.setup()
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))

    expect(screen.queryByPlaceholderText("请输入设备名称")).toBeNull()
    const add = screen.getByRole("button", { name: "新增设备" })
    await user.click(add)
    await screen.findByRole("dialog", { name: "新增设备" })
    const name = screen.getByPlaceholderText("请输入设备名称")
    const host = screen.getByPlaceholderText("x.x.x.x")
    const username = screen.getByLabelText<HTMLInputElement>("用户名")
    const password = screen.getByLabelText<HTMLInputElement>("密码（可选）")
    expect(username.value).toBe("root")
    expect(password.value).toBe("")
    expect(password.type).toBe("password")
    expect(screen.queryByRole("switch", { name: "直接输入 Remote URL" })).toBeNull()

    await user.type(name, "local-device")
    await user.type(host, "127.0.0.1")
    await user.type(password, "test-device-password")
    expect(screen.getByText(/remote:\/\/root:\*\*\*@127\.0\.0\.1\?/)).toBeTruthy()
    expect(screen.queryByText(/test-device-password@/)).toBeNull()
    await user.click(screen.getByRole("button", { name: "保存设备" }))
    await screen.findByRole("button", { name: "编辑设备 local-device" })
    expect(save).toHaveBeenLastCalledWith({
      alias: "local-device",
      url: "remote://root:test-device-password@127.0.0.1?ftpPort=21&sshPort=22&telnetPort=23",
      preservePassword: false,
    })

    await user.click(screen.getByRole("button", { name: "编辑设备 linux-edge-01" }))
    const edit = await screen.findByRole("dialog", { name: "编辑设备 · linux-edge-01" })
    expect(within(edit).getByLabelText<HTMLInputElement>("用户名").value).toBe("admin")
    expect(within(edit).getByLabelText<HTMLInputElement>("密码（可选）").value).toBe("")
    await user.click(screen.getByRole("button", { name: "保存设备" }))
    expect(await screen.findByText("admin@192.0.2.45")).toBeTruthy()
    expect(save).toHaveBeenLastCalledWith(expect.objectContaining({ preservePassword: true }))
    await user.click(add)
    expect(screen.getByLabelText<HTMLInputElement>("密码（可选）").value).toBe("")
    await user.click(screen.getByRole("button", { name: "取消" }))
    await waitFor(() => expect(document.activeElement).toBe(add))
  })

  test("probes the configured Telnet port without exposing a default-device action or badge", async () => {
    const probe = vi.spyOn(armoryApi, "probeTelnetPort").mockResolvedValue("unreachable")
    await armoryApi.setRemoteDevice({
      alias: "sylix-demo-01",
      url: "remote://root@127.0.0.1?sshPort=2222&telnetPort=2323",
      preservePassword: false,
    })
    const user = userEvent.setup()
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    const deviceRow = () => {
      const row = screen.getByText("sylix-demo-01").closest<HTMLElement>(".list-row")
      if (!row) throw new Error("设备行不存在")
      return within(row)
    }
    const status = await deviceRow().findByRole("img", { name: "未确认在线" })
    expect(probe).toHaveBeenCalledWith("127.0.0.1", 2323)
    expect(status.childNodes.length).toBe(0)
    expect(status.hasAttribute("title")).toBe(false)
    expect(status.hasAttribute("data-online")).toBe(false)
    expect(status.previousElementSibling?.textContent.trim()).toBe("sylix-demo-01")
    expect(deviceRow().queryByText("默认")).toBeNull()
    expect(deviceRow().queryByRole("button", { name: /设为默认/ })).toBeNull()

    probe.mockResolvedValue("reachable")
    await user.click(screen.getByRole("button", { name: "刷新" }))
    await waitFor(() => {
      const online = deviceRow().getByRole("img", { name: "在线" })
      expect(online.hasAttribute("data-online")).toBe(true)
      expect(online.childNodes.length).toBe(0)
    })
  })

  test("persists the native cache location without a binary update source", async () => {
    const user = userEvent.setup()
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设置" }))
    const path = await screen.findByLabelText<HTMLInputElement>("本地缓存路径")
    await waitFor(() => expect(path.value).toBe("~/.armory/repository"))
    await user.clear(path)
    await user.type(path, "/tmp/fixture-cache")
    await user.click(screen.getByRole("button", { name: "保存路径" }))
    await screen.findByText("已保存设置")
    await user.click(screen.getByRole("button", { name: "制品仓库" }))
    await user.click(screen.getByRole("button", { name: "设置" }))
    expect(screen.getByLabelText<HTMLInputElement>("本地缓存路径").value).toBe("/tmp/fixture-cache")
    expect((await getSettings()).localRepoCachePath).toBe("/tmp/fixture-cache")
  })

  test("refreshes HTTP grants on entry and revokes only the chosen pair", async () => {
    const user = userEvent.setup()
    const initial = await getSettings()
    const first = { mirror: "http://mirror.test/one/", destination: "http://files.test:9090" }
    const second = { mirror: "http://mirror.test/two/", destination: "http://files.test:9091" }
    const load = vi.spyOn(armoryApi, "getSettings").mockResolvedValue(initial)
    const revoke = vi.spyOn(armoryApi, "revokeHttpRedirectGrant")
      .mockRejectedValueOnce(new Error("无法保存设置"))
      .mockResolvedValueOnce({ ...initial, httpRedirectGrants: [second] })
    render(() => <App />)
    const settingsButton = screen.getByRole("button", { name: "设置" })
    await user.click(settingsButton)
    await waitFor(() => expect(load).toHaveBeenCalledTimes(1))
    expect(screen.queryByRole("heading", { name: "HTTP 取件授权" })).toBeNull()
    await user.click(screen.getByRole("button", { name: "制品仓库" }))
    load.mockResolvedValue({ ...initial, httpRedirectGrants: [first, second] })
    await user.click(settingsButton)
    const revokeButton = (grant: typeof first) =>
      screen.getByRole("button", { name: `撤销授权 ${grant.mirror} → ${grant.destination}` })
    await screen.findByRole("heading", { name: "HTTP 取件授权" })
    await user.click(revokeButton(first))
    await screen.findByText("无法保存设置")
    expect(revokeButton(first)).toBeTruthy()
    await user.click(revokeButton(first))
    expect(revoke.mock.calls).toEqual([[first], [first]])
    await screen.findByText("已撤销 HTTP 取件授权")
    expect(screen.queryByText(first.mirror)).toBeNull()
    expect(revokeButton(second)).toBeTruthy()
  })

  test.each(["clear button", "keyboard"] as const)("clears the keyword without disabling the installability filter after clearing with the %s", async (method) => {
    const user = userEvent.setup()
    render(() => <App />)
    await screen.findByText("@sylixos-middleware/libfftw3")
    const input = screen.getByLabelText<HTMLInputElement>("搜索制品")
    await user.type(input, "vsoa")
    await user.click(screen.getByRole("button", { name: "搜索" }))
    await waitFor(() => {
      expect(screen.getByText("@sylixos/vsoa-core")).toBeTruthy()
      expect(screen.queryByText("@sylixos-middleware/libfftw3")).toBeNull()
    })

    if (method === "clear button") {
      await user.click(screen.getByRole("button", { name: "清空搜索关键词" }))
    } else {
      await user.clear(input)
    }

    expect(input.value).toBe("")
    await screen.findByText("@sylixos-middleware/libfftw3")
    expect(screen.getByRole("button", { name: "仅显示可安装", pressed: true })).toBeTruthy()
  })

  test("submits the visible search value after Tab, pointer selection or native autofill", async () => {
    const user = userEvent.setup()
    const search = vi.spyOn(armoryApi, "searchPackages")
    render(() => <App />)
    await screen.findByText("@sylixos/vsoa-core")
    const input = screen.getByLabelText<HTMLInputElement>("搜索制品")
    await user.type(input, "libf")
    await screen.findByRole("option", { name: "libfftw3" })
    await user.keyboard("{Tab}")
    expect(input.value).toBe("libfftw3")
    await user.click(screen.getByRole("button", { name: "搜索" }))
    await waitFor(() => expect(search.mock.lastCall?.[0]?.keyword).toBe("libfftw3"))
    await user.clear(input)
    await user.type(input, "libf")
    await user.click(await screen.findByRole("option", { name: "libfftw3" }))
    expect(input.value).toBe("libfftw3")
    await user.click(screen.getByRole("button", { name: "搜索" }))
    expect(search.mock.lastCall?.[0]?.keyword).toBe("libfftw3")
    input.value = "vsoa"
    await user.click(screen.getByRole("button", { name: "搜索" }))
    await waitFor(() => expect(search.mock.lastCall?.[0]?.keyword).toBe("vsoa"))
  })

  test("completes package names outside the loaded page from the active mirror", async () => {
    const key = "armory-desktop-fallback-state-v1"
    const state = JSON.parse(localStorage.getItem(key) ?? "{}")
    const pkg = { ...state.packagesByRepo.default[0], installable: true }
    state.packagesByRepo.default = [
      ...Array.from({ length: 16 }, (_, i) => ({ ...pkg, name: `visible-${i}` })),
      { ...pkg, name: "binutils", namespace: "sylixos" },
    ]
    localStorage.setItem(key, JSON.stringify(state))
    const user = userEvent.setup()
    render(() => <App />)
    await screen.findByText("@armory/visible-15")
    const input = screen.getByLabelText<HTMLInputElement>("搜索制品")
    await user.type(input, "binu")
    await screen.findByRole("option", { name: "binutils" })
    await user.keyboard("{Tab}{Enter}")
    expect(input.value).toBe("binutils")
    await screen.findByText("@sylixos/binutils")
  })

  test("only reads expanded devices, reuses pending and completed reads, and refreshes open groups", async () => {
    const user = userEvent.setup()
    const inventory = vi.spyOn(armoryApi, "listInstalledPackages")
    let finish!: () => void
    inventory.mockImplementationOnce(() => new Promise((resolve) => {
      finish = () => resolve([{ name: "tool", namespace: "qa", version: "1", description: "A tool" }])
    }))
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    const toggle = await screen.findByRole("button", { name: "sylix-demo-01 已安装软件包" })
    const other = screen.getByRole("button", { name: "sylix-demo-02 已安装软件包" })
    expect(toggle.getAttribute("aria-expanded")).toBe("false")
    expect(inventory).not.toHaveBeenCalled()
    toggle.focus()
    await user.keyboard(" ")
    await screen.findByRole("status", { name: "正在读取 sylix-demo-01 的已安装软件包" })
    await user.click(toggle)
    await user.click(toggle)
    finish()
    await screen.findByText("tool")
    await user.click(toggle)
    expect(screen.queryByText("tool")).toBeNull()
    await user.click(toggle)
    await screen.findByText("tool")
    expect(inventory).toHaveBeenCalledExactlyOnceWith("sylix-demo-01", expect.stringContaining("@198.51.100.10"))
    await user.click(screen.getByRole("button", { name: "刷新" }))
    await screen.findByRole("button", { name: "从 sylix-demo-01 卸载 @sylixos/vsoa-core@1.4.2" })
    expect(toggle.getAttribute("aria-expanded")).toBe("true")
    expect(other.getAttribute("aria-expanded")).toBe("false")
    expect(inventory.mock.calls.map(([alias]) => alias)).toEqual(["sylix-demo-01", "sylix-demo-01"])
  })

  test("pins an update source to one device without rereading its inventory or changing the default", async () => {
    const user = userEvent.setup()
    const inventory = vi.spyOn(armoryApi, "listInstalledPackages")
    const late = Promise.withResolvers<string>()
    vi.spyOn(armoryApi, "latestInstallableVersion").mockImplementation(async (repo, _namespace, name) => {
      if (repo.alias === "internal") return name === "vsoa-core" ? "2.0.0" : null
      return name === "vsoa-core" ? late.promise : "3.3.9"
    })
    const app = render(() => <App />)
    const openDevices = () => user.click(screen.getByRole("button", { name: "设备配置" }))
    const open = async (alias: string) => {
      await user.click(await screen.findByRole("button", { name: `${alias} 已安装软件包` }))
      return within(screen.getByRole("region", { name: `设备 ${alias}` }))
    }
    await openDevices()
    const board = await open("sylix-demo-01")
    expect(await board.findByText("已领先 · 源版本 v3.3.9")).toBeTruthy()
    await user.click(board.getByRole("combobox", { name: "更新源" }))
    await user.click(await screen.findByRole("option", { name: "internal" }))
    const upgrade = await board.findByRole("button", { name: "升级 @sylixos/vsoa-core@1.4.2 至 v2.0.0" })
    expect(await board.findByText("此源未收录")).toBeTruthy()
    expect(inventory).toHaveBeenCalledTimes(1)
    late.resolve("1.4.2")
    const second = await open("sylix-demo-02")
    expect(await second.findByRole("img", { name: "@sylixos/vsoa-core@1.4.2 已是最新版" })).toBeTruthy()
    await user.click(upgrade)
    const confirm = within(await screen.findByRole("alertdialog", { name: "升级软件包" }))
    expect(confirm.getByText("镜像源：internal · https://internal.example.test")).toBeTruthy()
    await user.click(confirm.getByRole("button", { name: "取消" }))
    app.unmount()
    const reopened = render(() => <App />)
    await openDevices()
    const restored = await open("sylix-demo-01")
    expect(await restored.findByRole("button", { name: "升级 @sylixos/vsoa-core@1.4.2 至 v2.0.0" })).toBeTruthy()
    expect((await listRepos()).find((repo) => repo.current)?.alias).toBe("default")
    const key = "armory-desktop-fallback-state-v1"
    const state = JSON.parse(localStorage.getItem(key)!)
    state.repos.find((repo: RepoEntry) => repo.alias === "internal").url = "https://replacement.example.test"
    localStorage.setItem(key, JSON.stringify(state))
    reopened.unmount()
    render(() => <App />)
    await openDevices()
    const changed = await open("sylix-demo-01")
    await waitFor(() => expect(changed.getByRole("combobox", { name: "更新源" }).textContent).toContain("原更新源不可用"))
    expect(changed.queryByRole("button", { name: /^升级 / })).toBeNull()
    await user.click(changed.getByRole("combobox", { name: "更新源" }))
    await user.click(await screen.findByRole("option", { name: "跟随默认 · default" }))
    expect(await changed.findByText("已领先 · 源版本 v3.3.9")).toBeTruthy()
  })

  test("can leave devices while probes and inventory are pending and ignores the old result", async () => {
    const user = userEvent.setup()
    vi.spyOn(armoryApi, "probeTelnetPort").mockImplementation(() => new Promise(() => {}))
    let finish!: () => void
    const inventory = vi.spyOn(armoryApi, "listInstalledPackages").mockImplementationOnce(
      () => new Promise((resolve) => { finish = () => resolve([]) })
    )
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    const label = "sylix-demo-01 已安装软件包"
    await user.click(await screen.findByRole("button", { name: label }))
    await screen.findByRole("status", { name: "正在读取 sylix-demo-01 的已安装软件包" })
    await user.click(screen.getByRole("button", { name: "设置" }))
    await screen.findByRole("heading", { name: "设置" })
    finish()
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    expect((await screen.findByRole("button", { name: label })).getAttribute("aria-expanded")).toBe("false")
    expect(screen.queryByText("暂无已安装软件包")).toBeNull()
    expect(inventory).toHaveBeenCalledExactlyOnceWith("sylix-demo-01", expect.stringContaining("@198.51.100.10"))
  })

  test("lets an agent open and close one named device without opening its neighbor", async () => {
    const user = userEvent.setup()
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    const label = "sylix-demo-01 已安装软件包"
    const trigger = await screen.findByRole("button", { name: label })
    const group = agent.snapshot().find((entry) => !entry.offPage && entry.component === "collapsible" &&
      (entry.label === label || entry.label === "设备 sylix-demo-01"))
    expect(group).toBeDefined()
    const open = await agent.act({ steps: [{ ref: group!.ref, action: "open" }] })
    expect(open.ok, open.error?.message).toBe(true)
    await screen.findByRole("button", { name: "从 sylix-demo-01 卸载 @sylixos/vsoa-core@1.4.2" })
    expect(trigger.getAttribute("aria-expanded")).toBe("true")
    expect(screen.getByRole("button", { name: "sylix-demo-02 已安装软件包" }).getAttribute("aria-expanded")).toBe("false")
    const close = await agent.act({ steps: [{ ref: group!.ref, action: "close" }] })
    expect(close.ok, close.error?.message).toBe(true)
    await waitFor(() => expect(screen.queryByText("vsoa-core")).toBeNull())
    expect(trigger.getAttribute("aria-expanded")).toBe("false")
  })

  test("retries a failed inventory read and shows the empty device without the previous error", async () => {
    const user = userEvent.setup()
    const inventory = vi.spyOn(armoryApi, "listInstalledPackages")
      .mockRejectedValueOnce(new Error("设备连接中断")).mockResolvedValueOnce([])
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    const device = within(await screen.findByRole("region", { name: "设备 sylix-demo-01" }))
    await user.click(device.getByRole("button", { name: "sylix-demo-01 已安装软件包" }))
    expect((await device.findByRole("alert")).textContent).toBe("设备连接中断")
    await user.click(device.getByRole("button", { name: "重试" }))
    await device.findByText("暂无已安装软件包")
    expect(device.queryByRole("alert")).toBeNull()
    expect(inventory.mock.calls.map(([alias]) => alias)).toEqual(["sylix-demo-01", "sylix-demo-01"])
  })

  test("shares description lookups by exact version across open devices and uses existing catalog text", async () => {
    const user = userEvent.setup()
    vi.spyOn(armoryApi, "listInstalledPackages").mockResolvedValue([
      { name: "vsoa-core", namespace: "sylixos", version: "1.4.2" },
      { name: "tool", namespace: "qa", version: "1" },
    ])
    let finish!: (text: string) => void
    const description = vi.spyOn(armoryApi, "installedDescription").mockImplementation(
      () => new Promise((resolve) => { finish = resolve })
    )
    render(() => <App />)
    await screen.findByText("@sylixos/vsoa-core")
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    await user.click(await screen.findByRole("button", { name: "sylix-demo-01 已安装软件包" }))
    await user.click(screen.getByRole("button", { name: "sylix-demo-02 已安装软件包" }))
    await waitFor(() => expect(description).toHaveBeenCalledTimes(1))
    finish("Shared tool")
    await waitFor(() => expect(screen.getAllByText("Shared tool")).toHaveLength(2))
    expect(screen.getAllByText("VSOA 微服务通信总线与服务发现基础库")).toHaveLength(2)
  })

  test("only loads missing descriptions when their package rows approach the viewport", async () => {
    const observed = new Map<Element, (visible: boolean) => void>()
    class Observer {
      constructor(private deliver: (entries: { target: Element; isIntersecting: boolean }[]) => void) {}
      observe(el: Element) { observed.set(el, (visible) => this.deliver([{ target: el, isIntersecting: visible }])) }
      unobserve(el: Element) { observed.delete(el) }
      disconnect() { observed.clear() }
    }
    vi.stubGlobal("IntersectionObserver", Observer)
    try {
      const user = userEvent.setup()
      vi.spyOn(armoryApi, "listInstalledPackages").mockResolvedValue([{ namespace: "qa", name: "offscreen", version: "2" }])
      const description = vi.spyOn(armoryApi, "installedDescription").mockResolvedValue("按需读取")
      render(() => <App />)
      await user.click(screen.getByRole("button", { name: "设备配置" }))
      const toggle = await screen.findByRole("button", { name: "sylix-demo-01 已安装软件包" })
      await user.click(toggle)
      const row = (await screen.findByText("v2")).closest("li")!
      expect(observed.has(row)).toBe(true)
      observed.get(row)!(false)
      expect(description).not.toHaveBeenCalled()
      observed.get(row)!(true)
      await screen.findByText("按需读取")
      expect(description).toHaveBeenCalledTimes(1)
      expect(observed.has(row)).toBe(false)
      await user.click(toggle)
    } finally {
      vi.unstubAllGlobals()
    }
  })

  test("groups installed packages by device and only removes the confirmed version from its group", async () => {
    const user = userEvent.setup()
    const uninstall = vi.spyOn(armoryApi, "uninstallPackage")
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    const device = within(await screen.findByRole("region", { name: "设备 sylix-demo-01" }))
    const other = within(screen.getByRole("region", { name: "设备 sylix-demo-02" }))
    await user.click(device.getByRole("button", { name: "sylix-demo-01 已安装软件包" }))
    await user.click(other.getByRole("button", { name: "sylix-demo-02 已安装软件包" }))
    const name = await device.findByText("vsoa-core")
    const row = within(name.closest("li")!)
    expect(row.getByText("v1.4.2")).toBeTruthy()
    expect(row.getByText("VSOA 微服务通信总线与服务发现基础库")).toBeTruthy()
    expect(device.queryByRole("button", { name: "软件包 @sylixos/vsoa-core" })).toBeNull()
    const label = "从 sylix-demo-01 卸载 @sylixos/vsoa-core@1.4.2"
    expect(row.getByRole("button", { name: label })).toBeTruthy()
    await user.click(device.getByRole("button", { name: label }))
    let dialog = await screen.findByRole("alertdialog", { name: "卸载软件包" })
    await user.click(within(dialog).getByRole("button", { name: "取消" }))
    expect(uninstall).not.toHaveBeenCalled()
    await user.click(device.getByRole("button", { name: label }))
    dialog = await screen.findByRole("alertdialog", { name: "卸载软件包" })
    uninstall.mockRejectedValueOnce(new Error("设备不可写"))
    await user.click(within(dialog).getByRole("button", { name: "确认卸载" }))
    expect((await within(dialog).findByRole("alert")).textContent).toBe("设备不可写")
    let cancel!: (reason: Error) => void
    uninstall.mockImplementationOnce((_device, _pkg, _request, _update, progress) => {
      progress("prepare")
      return new Promise((_resolve, reject) => { cancel = reject })
    })
    const decision = vi.spyOn(armoryApi, "answerOperationApproval")
    await user.click(within(dialog).getByRole("button", { name: "确认卸载" }))
    await waitFor(() => expect(cancel).toBeTypeOf("function"))
    expect(screen.queryByRole("alertdialog", { name: "允许在设备上运行脚本？" })).toBeNull()
    cancel(new Error("设备脚本执行中断"))
    expect((await within(dialog).findByRole("alert")).textContent).toBe("设备脚本执行中断")
    expect(within(dialog).getByRole("status", { name: "卸载进度" }).textContent).toBe("")
    expect(device.getByText("vsoa-core")).toBeTruthy()
    expect(decision).not.toHaveBeenCalled()
    await user.click(within(dialog).getByRole("button", { name: "确认卸载" }))
    await waitFor(() => expect(device.queryByText("vsoa-core")).toBeNull())
    expect(await device.findByText("libfftw3")).toBeTruthy()
    expect(other.getByText("vsoa-core")).toBeTruthy()
    expect(uninstall).toHaveBeenLastCalledWith(expect.objectContaining({ alias: "sylix-demo-01" }),
      expect.objectContaining({ namespace: "sylixos", name: "vsoa-core", version: "1.4.2" }),
      false, expect.any(Function), expect.any(Function))
  })

  test("keeps selected device packages independent and cancels without uninstalling", async () => {
    const user = userEvent.setup()
    const tool = { namespace: "qa", name: "tool", version: "1.0.0" }
    const viewer = { ...tool, name: "viewer" }
    vi.spyOn(armoryApi, "listInstalledPackages").mockResolvedValue([tool, viewer])
    const remove = vi.spyOn(armoryApi, "uninstallPackage")
    const removeSelection = vi.spyOn(armoryApi, "uninstallPackageSelection").mockResolvedValue({ completed: ["@qa/viewer@1.0.0"] })
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    const first = within(await screen.findByRole("region", { name: "设备 sylix-demo-01" }))
    const second = within(screen.getByRole("region", { name: "设备 sylix-demo-02" }))
    await user.click(first.getByRole("button", { name: "sylix-demo-01 已安装软件包" }))
    await user.click(second.getByRole("button", { name: "sylix-demo-02 已安装软件包" }))
    const toolLabel = "选择 @qa/tool@1.0.0"
    const viewerLabel = "选择 @qa/viewer@1.0.0"
    await user.click(await first.findByRole("checkbox", { name: toolLabel }))
    await user.click(await second.findByRole("checkbox", { name: viewerLabel }))
    expect(second.getByRole("checkbox", { name: toolLabel, checked: false })).toBeTruthy()
    expect(first.getByRole("checkbox", { name: viewerLabel, checked: false })).toBeTruthy()
    await user.click(first.getByRole("checkbox", { name: viewerLabel }))
    await user.click(first.getByRole("button", { name: /卸载所选/ }))
    let dialog = within(await screen.findByRole("alertdialog"))
    await user.click(dialog.getByRole("button", { name: "取消" }))
    expect(remove).not.toHaveBeenCalled()
    expect(removeSelection).not.toHaveBeenCalled()

    await user.click(second.getByRole("button", { name: /卸载所选/ }))
    dialog = within(await screen.findByRole("alertdialog"))
    await user.click(dialog.getByRole("button", { name: "确认卸载" }))
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull())
    expect(removeSelection).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ alias: "sylix-demo-02" }),
      viewer, { force: false, ignoreScripts: false }, expect.any(Function), expect.any(Function))
    expect(second.queryByRole("checkbox", { name: viewerLabel })).toBeNull()
    expect(second.getByRole("checkbox", { name: toolLabel })).toBeTruthy()
    expect(first.getByRole("checkbox", { name: viewerLabel })).toBeTruthy()
  })

  test("removes selected device packages serially and retries or forces only the stopped version", async () => {
    const user = userEvent.setup()
    const first = { namespace: "qa", name: "alpha", version: "1.0.0" }
    const stopped = { ...first, name: "tool" }
    const spare = { ...stopped, version: "2.0.0" }
    const last = { ...stopped, version: "3.0.0" }
    vi.spyOn(armoryApi, "listInstalledPackages").mockResolvedValue([first, stopped, spare, last])
    const pending = Promise.withResolvers<import("./lib/types").RemovalOutcome>()
    const remove = vi.spyOn(armoryApi, "uninstallPackageSelection")
      .mockImplementation(async (_device, pkg) => ({ completed: [armoryApi.formatPackageSpec(pkg)] }))
      .mockReturnValueOnce(pending.promise)
      .mockRejectedValueOnce(new Error("设备不可写"))
      .mockResolvedValueOnce({ completed: [], stopped: { kind: "dependents", package: "@qa/tool@1.0.0", packages: ["@qa/consumer@2.0.0"] } })
    const sent = () => remove.mock.calls.map(([, pkg, options]) => [pkg, options.force])
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    const device = within(await screen.findByRole("region", { name: "设备 sylix-demo-01" }))
    await user.click(device.getByRole("button", { name: "sylix-demo-01 已安装软件包" }))
    for (const spec of ["@qa/alpha@1.0.0", "@qa/tool@1.0.0", "@qa/tool@3.0.0"]) {
      await user.click(await device.findByRole("checkbox", { name: `选择 ${spec}` }))
    }
    await user.click(device.getByRole("button", { name: /卸载所选/ }))
    const dialog = within(await screen.findByRole("alertdialog"))
    const list = within(dialog.getByRole("list", { name: "所选卸载版本" }))
    expect(list.getAllByRole("listitem").map((item) => item.querySelector("code")?.textContent))
      .toEqual(["@qa/alpha@1.0.0", "@qa/tool@1.0.0", "@qa/tool@3.0.0"])
    await user.click(dialog.getByRole("button", { name: "确认卸载" }))
    expect(sent()).toEqual([[first, false]])
    pending.resolve({ completed: ["@qa/alpha@1.0.0"] })
    expect((await dialog.findByRole("alert")).textContent).toContain("设备不可写")
    expect(sent()).toEqual([[first, false], [stopped, false]])
    expect(device.queryByText("alpha")).toBeNull()

    await user.click(dialog.getByRole("button", { name: "确认卸载" }))
    await dialog.findByText("@qa/consumer@2.0.0")
    expect(sent()).toEqual([[first, false], [stopped, false], [stopped, false]])
    await user.click(dialog.getByText("卸载选项"))
    await user.click(dialog.getByRole("checkbox", { name: "强制卸载" }))
    await user.click(dialog.getByRole("button", { name: "仍要卸载" }))
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull())
    expect(sent()).toEqual([[first, false], [stopped, false], [stopped, false], [stopped, true], [last, false]])
    expect(device.getAllByRole("checkbox", { name: /^选择 @qa\// })).toHaveLength(1)
    expect(device.getByRole("checkbox", { name: "选择 @qa/tool@2.0.0" })).toBeTruthy()
  })

  test("skips only the version awaiting a dependency decision and keeps it installed", async () => {
    const user = userEvent.setup()
    const packages = ["first", "libpcap", "jsoncpp", "last"].map((name) => ({ namespace: "qa", name, version: "1.0.0" }))
    vi.spyOn(armoryApi, "listInstalledPackages").mockResolvedValue(packages)
    const remove = vi.spyOn(armoryApi, "uninstallPackageSelection")
      .mockResolvedValueOnce({ completed: ["@qa/first@1.0.0"] })
      .mockResolvedValueOnce({ completed: [], stopped: { kind: "dependents", package: "@qa/libpcap@1.0.0", packages: ["@qa/tcpdump@4.8.1"] } })
      .mockResolvedValueOnce({ completed: ["@qa/jsoncpp@1.0.0"] })
      .mockResolvedValueOnce({ completed: [], stopped: { kind: "dependencyCheckFailed", package: "@qa/last@1.0.0", reason: "镜像离线" } })
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    await user.click(await screen.findByRole("button", { name: "sylix-demo-01 已安装软件包" }))
    for (const pkg of packages) {
      await user.click(await screen.findByRole("checkbox", { name: `选择 @qa/${pkg.name}@1.0.0` }))
    }
    await user.click(screen.getByRole("button", { name: /卸载所选/ }))
    const dialog = within(await screen.findByRole("alertdialog"))
    expect(dialog.queryByRole("button", { name: "跳过此项" })).toBeNull()
    await user.click(dialog.getByRole("button", { name: "确认卸载" }))
    await dialog.findByText("@qa/tcpdump@4.8.1")
    await user.click(dialog.getByRole("button", { name: "跳过此项" }))
    await dialog.findByText("镜像离线")
    const rows = within(dialog.getByRole("list", { name: "所选卸载版本" })).getAllByRole("listitem")
    expect(rows.map((row) => row.textContent)).toEqual([
      "@qa/first@1.0.0已卸载", "@qa/libpcap@1.0.0已跳过", "@qa/jsoncpp@1.0.0已卸载", "@qa/last@1.0.0等待确认",
    ])
    await user.click(dialog.getByRole("button", { name: "跳过此项" }))
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull())
    expect(remove.mock.calls.map(([, pkg, options]) => [pkg.name, options.force])).toEqual([
      ["first", false], ["libpcap", false], ["jsoncpp", false], ["last", false],
    ])
    expect(screen.getAllByRole("checkbox", { name: /^选择 @qa\// }).map((box) => box.getAttribute("aria-label")))
      .toEqual(["选择 @qa/libpcap@1.0.0", "选择 @qa/last@1.0.0"])
    expect(screen.queryByRole("button", { name: /卸载所选/ })).toBeNull()
  })

  test("continues after a reported cleanup failure without replaying a completed uninstall", async () => {
    const user = userEvent.setup()
    const tool = { namespace: "qa", name: "tool", version: "1.0.0" }
    const viewer = { ...tool, name: "viewer" }
    vi.spyOn(armoryApi, "listInstalledPackages").mockResolvedValue([tool, viewer])
    const remove = vi.spyOn(armoryApi, "uninstallPackageSelection")
      .mockResolvedValueOnce({ completed: ["@qa/tool@1.0.0"], stopped: { kind: "unconfirmed", package: "@qa/tool@1.0.0", reason: "未确认释放设备锁" } })
      .mockResolvedValueOnce({ completed: ["@qa/viewer@1.0.0"] })
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    await user.click(await screen.findByRole("button", { name: "sylix-demo-01 已安装软件包" }))
    for (const spec of ["@qa/tool@1.0.0", "@qa/viewer@1.0.0"]) {
      await user.click(await screen.findByRole("checkbox", { name: `选择 ${spec}` }))
    }
    await user.click(screen.getByRole("button", { name: /卸载所选/ }))
    const dialog = within(await screen.findByRole("alertdialog"))
    await user.click(dialog.getByRole("button", { name: "确认卸载" }))
    expect((await dialog.findByRole("alert")).textContent).toContain("未确认释放设备锁")
    expect(remove).toHaveBeenCalledTimes(1)
    await user.click(dialog.getByRole("button", { name: "继续卸载" }))
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull())
    expect(remove.mock.calls.map(([, pkg]) => pkg)).toEqual([tool, viewer])
  })

  test("shows reported uninstall phases through retry and approval, closing only after completion", async () => {
    const user = userEvent.setup()
    const uninstall = vi.spyOn(armoryApi, "uninstallPackage")
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    const device = within(await screen.findByRole("region", { name: "设备 sylix-demo-01" }))
    await user.click(device.getByRole("button", { name: "sylix-demo-01 已安装软件包" }))
    const label = "从 sylix-demo-01 卸载 @sylixos/vsoa-core@1.4.2"
    await user.click(device.getByRole("button", { name: label }))
    const dialog = await screen.findByRole("alertdialog", { name: "卸载软件包" })
    const status = within(dialog).getByRole("status", { name: "卸载进度" })
    expect(status.textContent).toBe("")
    const first = Promise.withResolvers<import("./lib/types").RemovalReceipt>()
    const retry = Promise.withResolvers<import("./lib/types").RemovalReceipt>()
    uninstall.mockReturnValueOnce(first.promise).mockReturnValueOnce(retry.promise)
    await user.dblClick(within(dialog).getByRole("button", { name: "确认卸载" }))
    expect(uninstall).toHaveBeenCalledTimes(1)
    expect(status.textContent).toBe("正在连接设备…")
    const firstProgress = uninstall.mock.calls[0][4]
    firstProgress("read_inventory")
    await waitFor(() => expect(status.textContent).toBe("[1/7] 读取设备清单"))
    first.reject(new Error("读取安装记录失败"))
    expect((await within(dialog).findByRole("alert")).textContent).toBe("读取安装记录失败")
    expect(status.textContent).toBe("")

    await user.click(within(dialog).getByRole("button", { name: "确认卸载" }))
    expect(within(dialog).queryByRole("alert")).toBeNull()
    firstProgress("flush")
    await waitFor(() => expect(status.textContent).toBe("正在连接设备…"))
    const [, , , , progress] = uninstall.mock.calls[1]
    progress("read_inventory")
    await waitFor(() => expect(status.textContent).toBe("[1/7] 读取设备清单"))
    for (const [phase, text] of [
      ["check_script", "[2/7] 校验卸载脚本"],
      ["check_dependents", "[3/7] 核对依赖"],
      ["prepare", "[4/7] 准备卸载"],
      ["remove", "[5/7] 运行卸载脚本"],
      ["remove_registration", "[6/7] 清理安装记录"],
    ] as const) {
      progress(phase)
      await waitFor(() => expect(status.textContent).toBe(text))
    }
    progress({ registration_entries: { completed: 2, total: 3 } })
    expect(await within(dialog).findByText("2/3 项")).toBeTruthy()
    expect(status.textContent).toBe("[6/7] 清理安装记录")
    progress("flush")
    await waitFor(() => expect(status.textContent).toBe("[7/7] 刷盘"))
    expect(within(dialog).queryByText("2/3 项")).toBeNull()
    expect(screen.getByRole("alertdialog", { name: "卸载软件包" })).toBe(dialog)
    retry.resolve({ kind: "uninstalled" })
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull())
  })

  test("lists exact versions in installed order and requires explicit force when a package depends on one", async () => {
    const user = userEvent.setup()
    const first = { namespace: "cloudnative", name: "binutils", version: "1.0.9" }
    const second = { ...first, version: "1.0.8" }
    const other = { ...first, namespace: "sylixos", version: "1.0.16" }
    const untouched = { ...first, name: "other-package", version: "1.1.0" }
    const untouchedSecond = { ...untouched, version: "1.0.0" }
    const inventory = vi.spyOn(armoryApi, "listInstalledPackages")
      .mockResolvedValueOnce([first, other, untouched, second, untouchedSecond])
    const remove = vi.spyOn(armoryApi, "uninstallPackage")
      .mockResolvedValueOnce({ kind: "dependents", packages: ["@qa/consumer@2.0.0"] })
      .mockResolvedValueOnce({ kind: "uninstalled" })
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    const device = within(await screen.findByRole("region", { name: "设备 sylix-demo-01" }))
    await user.click(device.getByRole("button", { name: "sylix-demo-01 已安装软件包" }))
    const versions = within(await device.findByRole("list", { name: "sylix-demo-01 软件包清单" }))
    expect(versions.getAllByRole("listitem").map((li) => within(li).getByRole("checkbox").getAttribute("aria-label")))
      .toEqual([first, other, untouched, second, untouchedSecond].map((pkg) => `选择 ${armoryApi.formatPackageSpec(pkg)}`))
    const untouchedRow = device.getByRole("button", { name: /卸载 @cloudnative\/other-package@1\.1\.0/ })
    await user.click(versions.getByRole("button", { name: /卸载 @cloudnative\/binutils@1\.0\.9/ }))
    const dialog = within(await screen.findByRole("alertdialog", { name: "卸载软件包" }))
    expect(remove).not.toHaveBeenCalled()
    await user.click(dialog.getByRole("button", { name: "确认卸载" }))
    await dialog.findByText("@qa/consumer@2.0.0")
    expect(remove).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ alias: "sylix-demo-01" }), first,
      false, expect.any(Function), expect.any(Function))
    const action = await agent.act({ steps: [{ ref: "卸载软件包", action: "press", args: ["仍要卸载"] }] })
    expect(action.error?.message).toMatch(/person/i)
    expect(remove).toHaveBeenCalledTimes(1)
    await user.click(dialog.getByRole("button", { name: "仍要卸载" }))
    expect(remove).toHaveBeenLastCalledWith(expect.objectContaining({ alias: "sylix-demo-01" }), first,
      true, expect.any(Function), expect.any(Function))
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull())
    expect(device.queryByRole("button", { name: /卸载 @cloudnative\/binutils@1\.0\.9/ })).toBeNull()
    expect(await device.findByRole("button", { name: /卸载 @cloudnative\/binutils@1\.0\.8/ })).toBeTruthy()
    expect(device.getByRole("button", { name: /卸载 @sylixos\/binutils@1\.0\.16/ })).toBeTruthy()
    expect(device.getByRole("button", { name: /卸载 @cloudnative\/other-package@1\.1\.0/ })).toBe(untouchedRow)
    expect(inventory).toHaveBeenCalledTimes(1)
  })

  test("keeps an unconfirmed version visible when only part of a removal completed", async () => {
    const user = userEvent.setup()
    const first = { namespace: "qa", name: "tool", version: "1.0.0", description: "fixture" }
    const second = { ...first, version: "2.0.0" }
    const inventory = vi.spyOn(armoryApi, "listInstalledPackages").mockResolvedValue([first, second])
    vi.spyOn(armoryApi, "uninstallPackageSelection").mockResolvedValue({
      completed: ["@qa/tool@1.0.0"],
      stopped: { kind: "unconfirmed", package: "@qa/tool@2.0.0", reason: "回执丢失" },
    })
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    await user.click(await screen.findByRole("button", { name: "sylix-demo-01 已安装软件包" }))
    await user.click(await screen.findByRole("button", { name: /卸载 @qa\/tool@1\.0\.0/ }))
    const dialog = within(await screen.findByRole("alertdialog", { name: "卸载软件包" }))
    await user.click(dialog.getByText("卸载选项"))
    await user.click(dialog.getByRole("checkbox", { name: "卸载 @qa/tool 的全部版本" }))
    await user.click(dialog.getByRole("button", { name: "确认卸载" }))
    expect((await dialog.findByRole("alert")).textContent).toContain("已卸载 @qa/tool@1.0.0。@qa/tool@2.0.0：回执丢失")
    await user.click(dialog.getByRole("button", { name: "取消" }))
    expect(screen.queryByRole("button", { name: /卸载 @qa\/tool@1\.0\.0/ })).toBeNull()
    expect(await screen.findByRole("button", { name: /卸载 @qa\/tool@2\.0\.0/ })).toBeTruthy()
    expect(inventory).toHaveBeenCalledTimes(1)
  })

  test("uninstalls all versions by package name with explicit uninstall options", async () => {
    const user = userEvent.setup()
    vi.spyOn(armoryApi, "listInstalledPackages").mockResolvedValueOnce([
      { namespace: "qa", name: "tool", version: "1.0.0" },
      { namespace: "qa", name: "tool", version: "2.0.0" },
    ]).mockResolvedValue([])
    const remove = vi.spyOn(armoryApi, "uninstallPackageSelection").mockResolvedValue({
      completed: ["@qa/tool@1.0.0", "@qa/tool@2.0.0"],
    })
    render(() => <App />)
    await user.click(screen.getByRole("button", { name: "设备配置" }))
    await user.click(await screen.findByRole("button", { name: "sylix-demo-01 已安装软件包" }))
    await user.click(await screen.findByRole("button", { name: /卸载 @qa\/tool@1\.0\.0/ }))
    const dialog = within(await screen.findByRole("alertdialog", { name: "卸载软件包" }))
    await user.click(dialog.getByText("卸载选项"))
    await user.click(dialog.getByRole("checkbox", { name: "卸载 @qa/tool 的全部版本" }))
    await user.click(dialog.getByRole("checkbox", { name: "跳过卸载前后钩子" }))
    await user.click(dialog.getByRole("checkbox", { name: "强制卸载" }))
    await user.click(dialog.getByRole("button", { name: "确认强制卸载" }))
    expect(remove).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ alias: "sylix-demo-01" }),
      expect.objectContaining({ namespace: "qa", name: "tool", version: "" }),
      { force: true, ignoreScripts: true }, expect.any(Function), expect.any(Function))
    await screen.findByText("暂无已安装软件包")
  })

  test("agent snapshot validates accessible labels and acts cleanly", async () => {
    render(() => <App />)

    await waitFor(() => {
      expect(screen.getByText("@sylixos/vsoa-core")).toBeTruthy()
    })

    const components = agent
      .snapshot()
      .filter((entry) => !entry.offPage && entry.component !== "more")

    for (const entry of components) {
      expect(
        entry.label,
        `${entry.component} ${entry.ref} has no accessible label`
      ).toBeTruthy()
    }

    const searchResult = await agent.act({
      steps: [
        { ref: "搜索制品", action: "setValue", args: ["vsoa"] },
        { ref: "搜索", action: "press" },
      ],
    })
    expect(searchResult.ok, searchResult.error?.message).toBe(true)

    await waitFor(() => {
      expect(screen.getByText("@sylixos/vsoa-core")).toBeTruthy()
    })
  })
})
