import { formatPackageSpec, installedDescription, listInstalledPackages } from "./armory-api"
import type { InstalledPackage, RemoteDevice, RepoEntry, SearchResponse } from "./types"

export function withoutRemovedPackages(items: InstalledPackage[], removed: ReadonlySet<string>) {
  return items.filter((pkg) => !removed.has(formatPackageSpec(pkg)))
}

export function createDevicePackageQueries(repos: RepoEntry[], catalog: () => SearchResponse | null) {
  const inventories = new WeakMap<RemoteDevice, Promise<InstalledPackage[]>>()
  const descriptions = new Map<string, Promise<string>>()
  const mirrors = [...repos].sort((a, b) => Number(b.current) - Number(a.current))

  return {
    inventory(device: RemoteDevice) {
      const cached = inventories.get(device)
      if (cached) return cached
      const request = listInstalledPackages(device.alias).catch((reason: unknown) => {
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
