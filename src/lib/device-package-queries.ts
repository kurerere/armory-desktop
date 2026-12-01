import { getOwner, onCleanup } from "solid-js"
import { formatPackageSpec, installedDescription, latestInstallableVersion, listInstalledPackages } from "./armory-api"
import { compareSemVersions, parseSemVersion, type SemVersion } from "./semver"
import type { InstalledPackage, PackageTarget, RemoteDevice, RepoEntry, SearchResponse } from "./types"

export type UpgradeCheck =
  | { kind: "available"; target: PackageTarget; version: string }
  | { kind: "latest" }
  | { kind: "unavailable"; reason: string }

function createUpgradeQuery(current: RepoEntry | undefined) {
  const repo = current && { ...current }
  const versions = new Map<string, Promise<{ version: string; semver: SemVersion }>>()
  const waiting: (() => void)[] = []
  let active = 0
  let disposed = false

  if (getOwner()) onCleanup(() => {
    disposed = true
    versions.clear()
    for (const wake of waiting.splice(0)) wake()
  })

  async function load(repo: RepoEntry, namespace: string, name: string) {
    if (active < 4) active++
    else await new Promise<void>((wake) => waiting.push(wake))
    if (disposed) throw new Error("升级查询已结束")
    try {
      const version = await latestInstallableVersion(repo, namespace, name)
      const semver = parseSemVersion(version)
      if (!semver) throw new Error("latest 标签未指向有效的 SemVer 版本")
      return { version, semver }
    } finally {
      const next = waiting.shift()
      if (next) next()
      else active--
    }
  }

  return async ({ namespace: scope, name, version: installedVersion }: InstalledPackage): Promise<UpgradeCheck> => {
    if (disposed) return { kind: "unavailable", reason: "升级查询已结束" }
    if (!repo) return { kind: "unavailable", reason: "未配置当前镜像源" }
    const installed = parseSemVersion(installedVersion)
    if (!installed) return { kind: "unavailable", reason: "已装版本不是有效的 SemVer 版本" }
    const namespace = scope || "global"
    const key = JSON.stringify([namespace, name])
    let request = versions.get(key)
    if (!request) {
      request = load(repo, namespace, name)
      versions.set(key, request)
    }
    try {
      const { version, semver } = await request
      if (disposed) return { kind: "unavailable", reason: "升级查询已结束" }
      const order = compareSemVersions(semver, installed)
      if (order < 0) {
        if (versions.get(key) === request) versions.delete(key)
        return { kind: "unavailable", reason: `镜像版本 ${version} 低于已装版本 ${installedVersion}` }
      }
      if (!order) return { kind: "latest" }
      const target = { repoAlias: repo.alias, repoUrl: repo.url, spec: formatPackageSpec({ namespace, name, version }) }
      return { kind: "available", target, version }
    } catch (reason) {
      if (versions.get(key) === request) versions.delete(key)
      return { kind: "unavailable", reason: String(reason instanceof Error ? reason.message : reason) }
    }
  }
}

export function withoutRemovedPackages(items: InstalledPackage[], removed: ReadonlySet<string>) {
  return items.filter((pkg) => !removed.has(formatPackageSpec(pkg)))
}

export function createDevicePackageQueries(repos: RepoEntry[], catalog: () => SearchResponse | null) {
  const inventories = new WeakMap<RemoteDevice, Promise<InstalledPackage[]>>()
  const descriptions = new Map<string, Promise<string>>()
  const mirrors = [...repos].sort((a, b) => Number(b.current) - Number(a.current))

  return {
    upgrade: createUpgradeQuery(repos.find((repo) => repo.current)),
    invalidateInventory(device: RemoteDevice) {
      inventories.delete(device)
    },
    inventory(device: RemoteDevice) {
      const cached = inventories.get(device)
      if (cached) return cached
      const request = listInstalledPackages(device.alias, device.url).catch((reason: unknown) => {
        if (inventories.get(device) === request) inventories.delete(device)
        throw reason
      })
      inventories.set(device, request)
      return request
    },
    applyRemoval(device: RemoteDevice, removed: ReadonlySet<string>) {
      const cached = inventories.get(device)
      if (!cached) return
      const updated = cached.then((items) => withoutRemovedPackages(items, removed)).catch((reason: unknown) => {
        if (inventories.get(device) === updated) inventories.delete(device)
        throw reason
      })
      inventories.set(device, updated)
      void updated.catch(() => {})
    },
    description(pkg: InstalledPackage) {
      const spec = formatPackageSpec(pkg)
      const page = catalog()
      if (page && page.repoUrl === mirrors[0]?.url && page.repoAlias === mirrors[0]?.alias) {
        const text = page.packages.find((entry) => formatPackageSpec(entry) === spec)?.description
        if (text) return Promise.resolve(text)
      }
      const cached = descriptions.get(spec)
      if (cached) return cached
      const request = installedDescription(pkg, mirrors).then((text) => {
        if (!text) descriptions.delete(spec)
        return text
      }, () => {
        descriptions.delete(spec)
        return ""
      })
      descriptions.set(spec, request)
      return request
    },
  }
}

export type DevicePackageQueries = ReturnType<typeof createDevicePackageQueries>
