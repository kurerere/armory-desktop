import { createSignal } from "solid-js"
import { formatPackageSpec, installPackages, isTauriRuntime, listInstalledPackages } from "./armory-api"
import type { UpgradeCheck } from "./device-package-queries"
import { archiveBytes, taskDetail } from "./install-progress"
import type { InstalledPackage, InstallTaskResult, OperationApprovalHandler, PackageTarget, RemoteDevice, RepoEntry } from "./types"

type Plan = Readonly<{
  device: Readonly<RemoteDevice>
  pkg: Readonly<InstalledPackage>
  target: PackageTarget
  version: string
}>

type State =
  | { kind: "idle" }
  | { kind: "running"; label: string; bytes?: { completed: number; total: number } }
  | { kind: "error"; message: string }
  | { kind: "notice"; message: string }

function deviceSlot() {
  return {
    active: null as Plan | null,
    rows: createSignal<Record<string, { state: State; target: PackageTarget }>>({}),
    revision: createSignal(0),
  }
}

export function createDeviceUpgrades(
  onApproval: OperationApprovalHandler,
  isCurrent: (device: Readonly<RemoteDevice>, target: Readonly<PackageTarget>) => boolean = () => true,
) {
  const devices = new Map<string, ReturnType<typeof deviceSlot>>()
  function slot(device: RemoteDevice) {
    const key = JSON.stringify([device.alias, device.url])
    let value = devices.get(key)
    if (!value) devices.set(key, value = deviceSlot())
    return value
  }

  const [plan, setPlan] = createSignal<Plan | null>(null)
  let pending: Plan | null = null
  function cancel() {
    setPlan(pending = null)
  }
  function request(device: RemoteDevice, pkg: InstalledPackage, check: Extract<UpgradeCheck, { kind: "available" }>) {
    if (pending || slot(device).active) return
    setPlan(pending = Object.freeze({
      device: Object.freeze({ ...device }), pkg: Object.freeze({ ...pkg }),
      target: Object.freeze({ ...check.target }), version: check.version,
    }))
  }

  async function confirm() {
    const selection = pending
    if (!selection) return
    cancel()
    const { device, pkg, target, version } = selection
    const entry = slot(device)
    if (entry.active) return
    const from = formatPackageSpec(pkg)
    function report(state: State) {
      const row = { state, target }
      entry.rows[1]((rows) => ({
        ...rows, [from]: row, ...(state.kind !== "running" ? { [target.spec]: row } : {}),
      }))
    }
    if (!isCurrent(device, target) || !version || target.spec !== formatPackageSpec({ ...pkg, version })) {
      report({ kind: "error", message: "升级目标已变化，请刷新后重新选择" })
      return
    }
    entry.active = selection
    report({ kind: "running", label: "正在发起升级" })
    const simulate = !isTauriRuntime()
    let refresh = !simulate
    let acceptingProgress = true
    const matches = (task: InstallTaskResult) => task.repoAlias === target.repoAlias && task.repoUrl === target.repoUrl
      && task.package === target.spec && task.device === device.alias
    try {
      const result = await installPackages({
        packages: [target], devices: [{ alias: device.alias, url: device.url }],
        options: { dryRun: false, simulate, reinstallSameVersion: false, upgradeFrom: from },
      }, (task) => {
        if (!acceptingProgress || !matches(task) || (task.status !== "running" && task.status !== "queued")) return
        if (simulate || task.simulated) {
          report({ kind: "running", label: "正在模拟升级" })
          return
        }
        const bytes = archiveBytes(task.phase)
        report({ kind: "running", label: taskDetail(task) || "等待安装进度", ...(bytes && { bytes }) })
      }, onApproval)
      acceptingProgress = false
      const receipt = result.results[0]
      if (!receipt || result.results.length !== 1 || !matches(receipt)) {
        throw new Error("升级回执与目标不一致，结果待核实")
      }
      const simulated = simulate || receipt.simulated || result.simulated > 0
      if (simulated) refresh = false
      switch (receipt.status) {
        case "cancelled":
          report({ kind: "notice", message: receipt.message || "已取消升级" })
          return
        case "failed":
          throw new Error(receipt.message || "升级失败")
        case "unconfirmed":
          throw new Error(`升级结果待核实${receipt.message ? `：${receipt.message}` : ""}`)
        case "already_installed":
          report({ kind: "notice", message: simulated ? "模拟完成，未写入设备" : "设备已装同版本，已跳过升级" })
          return
        case "succeeded":
          break
        default:
          throw new Error("未收到最终升级回执，结果待核实")
      }
      if (simulated) {
        report({ kind: "notice", message: "模拟完成，未写入设备" })
        return
      }
      const changed = "设备或镜像身份已变化，升级结果待核实"
      if (!isCurrent(device, target)) throw new Error(changed)
      report({ kind: "running", label: "正在核实设备已装版本" })
      const installed = await listInstalledPackages(device.alias, device.url).catch((reason: unknown) => {
        throw new Error(`无法核实设备已装版本：${reason instanceof Error ? reason.message : String(reason)}`)
      })
      if (!isCurrent(device, target)) throw new Error(changed)
      const family = formatPackageSpec({ ...pkg, version: null })
      const versions = installed.filter((item) => formatPackageSpec({ ...item, version: null }) === family)
      if (versions.length !== 1 || formatPackageSpec(versions[0]) !== target.spec) {
        throw new Error("设备清单未确认目标版本，升级结果待核实")
      }
      report({ kind: "notice", message: `已核实设备版本 v${version}` })
    } catch (reason) {
      report({ kind: "error", message: reason instanceof Error ? reason.message : String(reason) })
    } finally {
      acceptingProgress = false
      entry.active = null
      if (refresh && isCurrent(device, target)) entry.revision[1]((n) => n + 1)
    }
  }

  return {
    request, plan, cancel, confirm,
    state(device: RemoteDevice, pkg: InstalledPackage, source?: RepoEntry | null): State {
      const row = slot(device).rows[0]()[formatPackageSpec(pkg)]
      return row && (source === undefined || (source?.alias === row.target.repoAlias && source.url === row.target.repoUrl))
        ? row.state : { kind: "idle" }
    },
    busy(device: RemoteDevice) {
      return Object.values(slot(device).rows[0]()).some(({ state }) => state.kind === "running")
    },
    revision: (device: RemoteDevice) => slot(device).revision[0](),
  }
}

export type DeviceUpgrades = ReturnType<typeof createDeviceUpgrades>
