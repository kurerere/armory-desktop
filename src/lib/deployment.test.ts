import { expect, test, vi } from "vitest"
import { checkInstall, installPackages, uninstallPackage } from "./armory-api"
import type { InstallUpdate, UninstallPhase } from "./types"

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock("@tauri-apps/api/core", () => ({ invoke, isTauri: () => true, Channel: class {} }))

test("sends preflight policy and release overrides in the native options object", async () => {
  const options = { force: false, reinstallSameVersion: true, platform: "Linux", arch: "aarch64" }
  invoke.mockResolvedValueOnce([])
  await checkInstall([], ["board"], "/fixture/root", options)
  expect(invoke).toHaveBeenLastCalledWith("check_install", {
    packages: [], devices: ["board"], fromLocal: "/fixture/root", options,
  })
})

test("isolates overlapping install batches, ignores old events and closes the channel on return", async () => {
  const target = { repoAlias: "public", repoUrl: "https://example.test", spec: "@n/pkg@1" }
  const request = { packages: [target], devices: [{ alias: "board", url: "remote://qa:***@board.test" }], options: { dryRun: false, reinstallSameVersion: false, simulate: false } }
  const calls: { send: (task: InstallUpdate) => void; finish: (tasks: InstallUpdate[]) => void }[] = []
  invoke.mockImplementation((_command, { onProgress }) => new Promise((resolve) => {
    calls.push({ send: (task) => onProgress.onmessage(task), finish: resolve })
  }))
  const a = vi.fn(), b = vi.fn()
  const first = installPackages(request, a)
  const second = installPackages({ ...request, packages: [{ ...target, repoAlias: "other" }] }, b)
  const row: InstallUpdate = { batchId: "1", taskId: 0, seq: 2, repoAlias: target.repoAlias, repoUrl: target.repoUrl,
    package: target.spec, device: "board", status: "running", alreadyInstalled: false, message: "上传到设备" }
  const other = { ...row, batchId: "2", repoAlias: "other", status: "unconfirmed" as const }
  calls[0]!.send(row)
  calls[1]!.send(other)
  calls[0]!.send({ ...row, seq: 1 })
  calls[0]!.send(row)
  calls[1]!.finish([other])
  expect(await second).toMatchObject({ batchId: "2", unconfirmed: 1, succeeded: 0, failed: 0 })
  calls[1]!.send({ ...other, seq: 3 })
  expect(b.mock.calls).toEqual([[other]])
  expect(a.mock.calls).toEqual([[row]])
  calls[0]!.finish([{ ...row, status: "succeeded", seq: 3 }])
  expect(await first).toMatchObject({ batchId: "1", succeeded: 1 })
})

test.each([
  { forceUpgrade: undefined, reinstallSameVersion: true },
  { forceUpgrade: true, reinstallSameVersion: false },
])("passes only the selected upgrade option through IPC and counts cancelled tasks separately: %j", async (options) => {
  const target = { repoAlias: "public", repoUrl: "https://example.test", spec: "@qa/lib@2.0.0" }
  const device = { alias: "board", url: "remote://qa@board.test" }
  const onApproval = vi.fn()
  const prompt = { kind: "overwrite", id: "1", device: device.alias, package: target.spec, paths: ["/lib/file"] }
  invoke.mockImplementationOnce(async (_command, { onApproval: channel }) => {
    channel.onmessage(prompt)
    return [{ batchId: "1", taskId: 1, seq: 2, repoAlias: target.repoAlias, repoUrl: target.repoUrl,
      package: target.spec, device: device.alias, alreadyInstalled: false, status: "cancelled", message: "已取消安装" }]
  })
  const summary = await installPackages({ packages: [target], devices: [device], options: {
    simulate: false, dryRun: false, ...options,
  } }, undefined, onApproval)
  expect(invoke).toHaveBeenLastCalledWith("install_packages", expect.objectContaining({ request: {
    packages: [target], devices: [device], simulate: false, dryRun: false,
    forceUpgrade: options.forceUpgrade ?? false, reinstallSameVersion: options.reinstallSameVersion,
  } }))
  expect(onApproval).toHaveBeenCalledWith(prompt)
  expect(summary).toMatchObject({ total: 1, cancelled: 1, failed: 0, succeeded: 0, alreadyInstalled: 0, unconfirmed: 0, simulated: 0 })
})

test("uninstall verification progress is not a success receipt and late progress is ignored", async () => {
  const onProgress = vi.fn()
  let send!: (phase: UninstallPhase) => void
  const pending = Promise.withResolvers<void>()
  invoke.mockImplementationOnce((_command, channels) => {
    send = (phase) => channels.onProgress.onmessage(phase)
    return pending.promise
  })
  const result = uninstallPackage(
    { alias: "board", url: "remote://qa:***@board.test", active: false, platform: null, arch: null },
    { namespace: "qa", name: "tool", version: "1.0.0" },
    true, vi.fn(), onProgress,
  )
  expect(invoke).toHaveBeenLastCalledWith("uninstall_package", expect.objectContaining({
    spec: "@qa/tool@1.0.0", force: true,
  }))
  send("flush")
  expect(onProgress.mock.calls).toEqual([["flush"]])
  pending.reject(new Error("设备安装记录与预期不一致"))
  await expect(result).rejects.toThrow("设备安装记录与预期不一致")
  send("remove")
  expect(onProgress.mock.calls).toEqual([["flush"]])
})
