import { flush } from "solid-js"
import { afterEach, expect, test, vi } from "vitest"
import * as api from "./armory-api"
import { createDeviceUpgrades } from "./device-upgrades"
import type { BatchInstallSummary, InstalledPackage, InstallTaskResult, RemoteDevice } from "./types"

const device: RemoteDevice = { alias: "board", url: "remote://qa@board.test", platform: null, arch: null, active: true }
const pkg: InstalledPackage = { namespace: "qa", name: "tool", version: "1.2.0" }
const next = { ...pkg, version: "1.10.0" }
const target = { repoAlias: "release", repoUrl: "https://mirror.test", spec: "@qa/tool@1.10.0" }
const available = { kind: "available" as const, target, version: next.version }
const receipt: InstallTaskResult = { repoAlias: target.repoAlias, repoUrl: target.repoUrl, package: target.spec,
  device: device.alias, alreadyInstalled: false, status: "succeeded", message: "" }
const summary: BatchInstallSummary = { batchId: "b", total: 1, succeeded: 1, alreadyInstalled: 0, cancelled: 0,
  unconfirmed: 0, simulated: 0, failed: 0, results: [receipt] }

function setup(isCurrent?: Parameters<typeof createDeviceUpgrades>[1]) {
  const native = vi.spyOn(api, "isTauriRuntime").mockReturnValue(true)
  const install = vi.spyOn(api, "installPackages").mockResolvedValue(summary)
  const inventory = vi.spyOn(api, "listInstalledPackages").mockResolvedValue([next])
  const approval = vi.fn()
  const controller = createDeviceUpgrades(approval, isCurrent)
  return { native, install, inventory, approval, controller }
}

afterEach(() => { vi.restoreAllMocks() })

test("request snapshots the exact inputs; cancelling a pending confirmation sends no IPC", async () => {
  const { controller, install, inventory } = setup()
  const remote = { ...device }, installed = { ...pkg }, check = { ...available, target: { ...target } }
  controller.request(remote, installed, check)
  remote.url = "changed"
  installed.version = "9.0.0"
  check.target.repoUrl = "changed"
  flush()
  expect(controller.plan()).toEqual({ device, pkg, target, version: next.version })
  expect(install).not.toHaveBeenCalled()
  controller.cancel()
  await controller.confirm()
  flush()
  expect(controller.plan()).toBeNull()
  expect(controller.state(device, pkg)).toEqual({ kind: "idle" })
  expect(install).not.toHaveBeenCalled()
  expect(inventory).not.toHaveBeenCalled()
})

test("single exact upgrade forwards approvals without force, tracks only valid archive bytes and waits for device proof", async () => {
  const { controller, install, inventory, approval } = setup()
  const task = Promise.withResolvers<BatchInstallSummary>()
  const read = Promise.withResolvers<InstalledPackage[]>()
  install.mockReturnValue(task.promise)
  inventory.mockReturnValue(read.promise)
  controller.request(device, pkg, available)
  const pending = controller.confirm()
  void controller.confirm()
  controller.request(device, pkg, available)
  flush()
  expect(controller.plan()).toBeNull()
  expect(controller.busy(device)).toBe(true)
  expect(install).toHaveBeenCalledTimes(1)
  expect(install).toHaveBeenCalledWith({
    packages: [target], devices: [{ alias: device.alias, url: device.url }],
    options: { upgradeFrom: "@qa/tool@1.2.0", dryRun: false, simulate: false, reinstallSameVersion: false },
  }, expect.any(Function), approval)
  const send = install.mock.calls[0]![1]!
  const row = { ...receipt, status: "running" as const }
  send({ ...row, phase: { upload_archive: { completed: 32, total: 64 } } })
  flush()
  expect(controller.state(device, pkg)).toMatchObject({ kind: "running", bytes: { completed: 32, total: 64 } })
  expect(controller.state({ ...device, url: "changed" }, pkg)).toEqual({ kind: "idle" })
  for (const count of [{ completed: 0, total: 0 }, { completed: -1, total: 10 }, { completed: 11, total: 10 },
    { completed: Number.NaN, total: 10 }, { completed: 1, total: Infinity }]) {
    send({ ...row, phase: { upload_archive: count } })
    flush()
    expect(controller.state(device, pkg)).toEqual({ kind: "running", label: "[3/4] 正在上传安装归档" })
  }
  send({ ...row, phase: "download" })
  send({ ...row, phase: "unpack", device: "other" })
  send({ ...row, phase: "unpack", repoUrl: "other" })
  send(receipt)
  flush()
  expect(controller.state(device, pkg)).toEqual({ kind: "running", label: "[2/4] 正在下载制品" })
  expect(inventory).not.toHaveBeenCalled()
  task.resolve(summary)
  await vi.waitFor(() => expect(inventory).toHaveBeenCalledWith(device.alias, device.url))
  send(row)
  flush()
  expect(controller.state(device, pkg)).toEqual({ kind: "running", label: "正在核实设备已装版本" })
  expect(controller.revision(device)).toBe(0)
  read.resolve([next])
  await pending
  send(row)
  flush()
  expect(controller.state(device, next)).toEqual({ kind: "notice", message: "已核实设备版本 v1.10.0" })
  expect(controller.busy(device)).toBe(false)
  expect(controller.revision(device)).toBe(1)
  expect(controller.revision({ ...device, url: "changed" })).toBe(0)
})

test.each([
  { status: "failed" as const, message: "脚本失败", kind: "error" },
  { status: "unconfirmed" as const, message: "刷盘结果未知", kind: "error" },
  { status: "cancelled" as const, message: "操作已取消", kind: "notice" },
  { status: "already_installed" as const, message: "", kind: "notice" },
])("$status never becomes a newly installed receipt", async ({ status, message, kind }) => {
  const { controller, install, inventory } = setup()
  install.mockResolvedValue({ ...summary, results: [{ ...receipt, status, message }] })
  controller.request(device, pkg, available)
  await controller.confirm()
  flush()
  expect(controller.state(device, pkg)).toEqual({ kind, message: expect.stringContaining(message || "跳过") })
  expect(inventory).not.toHaveBeenCalled()
  expect(controller.revision(device)).toBe(1)
})

test.each(["browser", "receipt", "summary"])("simulation (%s) never touches inventory or announces a device write", async (source) => {
  const { controller, install, inventory, native } = setup()
  native.mockReturnValue(source !== "browser")
  install.mockResolvedValue({ ...summary, simulated: Number(source === "summary"),
    results: [{ ...receipt, simulated: source === "receipt" }] })
  controller.request(device, pkg, available)
  await controller.confirm()
  flush()
  expect(controller.state(device, pkg)).toEqual({ kind: "notice", message: expect.stringContaining("未写入设备") })
  expect(inventory).not.toHaveBeenCalled()
  expect(controller.revision(device)).toBe(0)
})

test.each([{ rows: [pkg] }, { rows: [pkg, next] }, { rows: [{ ...next, namespace: "other" }] }])(
  "requires an unambiguous exact version in readback: $rows", async ({ rows }) => {
    const { controller, inventory } = setup()
    inventory.mockResolvedValue(rows)
    controller.request(device, pkg, available)
    await controller.confirm()
    flush()
    expect(controller.state(device, pkg)).toEqual({ kind: "error", message: expect.stringContaining("待核实") })
    expect(controller.revision(device)).toBe(1)
  },
)

test("stale plans never invoke; changed identity during readback cannot verify a different device", async () => {
  let current = false
  const { controller, install, inventory } = setup(() => current)
  controller.request(device, pkg, available)
  await controller.confirm()
  expect(install).not.toHaveBeenCalled()
  current = true
  inventory.mockImplementationOnce(async () => { current = false; return [next] })
  controller.request(device, pkg, available)
  await controller.confirm()
  flush()
  expect(controller.state(device, pkg)).toEqual({ kind: "error", message: expect.stringContaining("身份已变化") })
  expect(controller.revision(device)).toBe(0)
})

test("does not verify mismatched final receipts; propagates readback failures", async () => {
  const { controller, install, inventory } = setup()
  install.mockResolvedValueOnce({ ...summary, results: [{ ...receipt, repoAlias: "other" }] })
  controller.request(device, pkg, available)
  await controller.confirm()
  flush()
  expect(controller.state(device, pkg)).toEqual({ kind: "error", message: expect.stringContaining("回执") })
  expect(inventory).not.toHaveBeenCalled()
  inventory.mockRejectedValueOnce(new Error("连接中断"))
  controller.request(device, pkg, available)
  await controller.confirm()
  flush()
  expect(controller.state(device, pkg)).toEqual({ kind: "error", message: expect.stringContaining("连接中断") })
  expect(controller.revision(device)).toBe(2)
})
