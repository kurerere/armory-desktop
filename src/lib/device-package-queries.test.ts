import { createRoot } from "solid-js"
import { afterEach, beforeEach, expect, test, vi } from "vitest"
import { listRemoteDevices, listRepos, resetBrowserFallbackState } from "./armory-api"
import { createDevicePackageQueries, createUpgradeQuery } from "./device-package-queries"
import type { RepoEntry } from "./types"

const { invoke, isTauri } = vi.hoisted(() => ({ invoke: vi.fn(), isTauri: vi.fn() }))
vi.mock("@tauri-apps/api/core", () => ({ invoke, isTauri, Channel: class {} }))

const repo = { alias: "main", url: "https://main.example.test", current: true, healthy: true }
const other = { ...repo, alias: "spare", url: "https://spare.example.test", current: false }
const pkg = { namespace: "qa", name: "kit", version: "1.0.0" }
const device = { alias: "board", url: "remote://board.test", active: true, platform: null, arch: null }
const queries = (repos: RepoEntry[] = [other, repo]) => ({
  ...createDevicePackageQueries(repos, () => null), upgrade: createUpgradeQuery(repos.find((r) => r.current)),
})

beforeEach(() => {
  invoke.mockReset()
  isTauri.mockReturnValue(true)
})
afterEach(() => {
  resetBrowserFallbackState()
  vi.unstubAllGlobals()
})

test("uses only the configured current mirror and pins exact scope, name, version and URL", async () => {
  invoke.mockResolvedValueOnce("1.10.0+build.1")
  const q = queries()
  await expect(q.upgrade({ ...pkg, version: "1.9.9" })).resolves.toEqual({
    kind: "available", version: "1.10.0+build.1",
    target: { repoAlias: "main", repoUrl: repo.url, spec: "@qa/kit@1.10.0+build.1" },
  })
  expect(invoke).toHaveBeenCalledExactlyOnceWith("get_latest_installable_version", {
    repo: "main", expectedUrl: repo.url, namespace: "qa", name: "kit",
  })
  await expect(queries([other]).upgrade(pkg)).resolves.toMatchObject({ kind: "unavailable" })
  expect(invoke).toHaveBeenCalledTimes(1)
})

test("a missing or unparseable latest is retryable, never latest and never a fallback to another mirror", async () => {
  invoke.mockRejectedValueOnce("未找到标签").mockResolvedValueOnce("invalid").mockResolvedValueOnce("1.0.0")
  const q = queries()
  await expect(q.upgrade(pkg)).resolves.toEqual({ kind: "unavailable", reason: "未找到标签" })
  await expect(q.upgrade(pkg)).resolves.toMatchObject({ kind: "unavailable" })
  await expect(q.upgrade(pkg)).resolves.toEqual({ kind: "latest" })
  expect(invoke.mock.calls.map(([, args]) => args.repo)).toEqual(["main", "main", "main"])
})

test.each([
  ["1.0.0-alpha", "1.0.0-alpha.1", "available"],
  ["1.0.0-1", "1.0.0-alpha", "available"],
  ["1.0.0-beta.2", "1.0.0-beta.11", "available"],
  ["1.0.0-rc.1", "1.0.0", "available"],
  ["1.0.0", "1.0.0-rc.1", "ahead"],
  ["2.0.0", "1.12.0", "ahead"],
  ["1.0.0+local", "1.0.0+remote", "latest"],
  ["1.0.0-alpha+local", "1.0.0-alpha+remote", "latest"],
  ["01.0.0", "1.0.0", "unavailable"],
  ["1.0.0-pre.01", "1.0.0", "unavailable"],
  ["1.0.0", " v1.0.1", "unavailable"],
  ["1.0", "1.0.0", "unavailable"],
  ["1.0.0", "1.0.1+", "unavailable"],
])("%s against latest %s is %s", async (installed, latest, kind) => {
  invoke.mockResolvedValue(latest)
  await expect(queries().upgrade({ ...pkg, version: installed })).resolves.toMatchObject({ kind })
})

test("deduplicates by namespace and name across installed versions and limits concurrent lookups", async () => {
  const gates = Array.from({ length: 5 }, () => Promise.withResolvers<string>())
  let started = 0
  invoke.mockImplementation(() => gates[started++].promise)
  const q = queries()
  const first = q.upgrade(pkg)
  const same = q.upgrade({ ...pkg, version: "2.0.0" })
  const others = ["global", "x", "y", "z"].map((namespace) => q.upgrade({ ...pkg, namespace }))
  expect(started).toBe(4)
  gates[0].resolve("2.0.0")
  await expect(first).resolves.toMatchObject({ kind: "available" })
  await expect(same).resolves.toEqual({ kind: "latest" })
  expect(started).toBe(5)
  for (const gate of gates.slice(1)) gate.resolve("3.0.0")
  expect((await Promise.all(others))[0]).toMatchObject({ target: { spec: "kit@3.0.0" } })
  expect(invoke.mock.calls.map(([, args]) => args.namespace)).toEqual(["qa", "global", "x", "y", "z"])
})

test("disposing the owning view skips queued requests and discards stale completions", async () => {
  const gate = Promise.withResolvers<string>()
  invoke.mockReturnValue(gate.promise)
  const { q, dispose } = createRoot((dispose) => ({ q: queries(), dispose }))
  const pending = Array.from({ length: 8 }, (_, i) => q.upgrade({ ...pkg, name: `kit-${i}` }))
  expect(invoke).toHaveBeenCalledTimes(4)
  dispose()
  gate.resolve("1.0.0")
  expect((await Promise.all(pending)).every((item) => item.kind === "unavailable")).toBe(true)
  expect(invoke).toHaveBeenCalledTimes(4)
})

test("an invalidated inventory is read again even if the previous read is still in flight", async () => {
  const stale = Promise.withResolvers<never>()
  invoke.mockReturnValueOnce(stale.promise).mockResolvedValueOnce([{ ...pkg, version: "2.0.0" }])
  const q = queries()
  const old = q.inventory(device)
  q.invalidateInventory(device)
  const updated = q.inventory(device)
  stale.reject("旧请求失败")
  await expect(old).rejects.toBe("旧请求失败")
  expect(q.inventory(device)).toBe(updated)
  await expect(updated).resolves.toEqual([{ ...pkg, version: "2.0.0" }])
})

test("the offline demo has one real upgrade candidate and never contacts a mirror", async () => {
  isTauri.mockReturnValue(false)
  const fetch = vi.fn()
  vi.stubGlobal("fetch", fetch)
  const [mirror] = await listRepos()
  const q = queries([mirror])
  const board = (await listRemoteDevices()).find((item) => item.alias === "sylix-demo-01")!
  const installed = await q.inventory(board)
  await expect(q.inventory({ ...board, url: device.url })).rejects.toThrow("设备地址已变化")
  const fft = installed.find((entry) => entry.name === "libfftw3")!
  expect(fft.version).toBe("3.3.10")
  await expect(q.upgrade(fft)).resolves.toEqual({
    kind: "available", version: "3.3.11",
    target: { repoAlias: mirror.alias, repoUrl: mirror.url, spec: "@sylixos-middleware/libfftw3@3.3.11" },
  })
  await expect(q.upgrade(installed.find((entry) => entry.name === "vsoa-core")!)).resolves.toEqual({ kind: "latest" })
  await expect(q.upgrade({ ...fft, namespace: "another" })).resolves.toEqual({ kind: "notListed" })
  await expect(q.upgrade({ namespace: "armory", name: "diagnostic-archive", version: "2.0.4" }))
    .resolves.toMatchObject({ kind: "unavailable" })
  await expect(queries([{ ...mirror, url: other.url }]).upgrade(fft)).resolves.toMatchObject({ kind: "unavailable" })
  expect(fetch).not.toHaveBeenCalled()
  expect(invoke).not.toHaveBeenCalled()
})

test("preview resolves the tag, not the first, greatest or similarly named version", async () => {
  isTauri.mockReturnValue(false)
  const [mirror] = await listRepos()
  const key = "armory-desktop-fallback-state-v1"
  const state = JSON.parse(localStorage.getItem(key)!)
  state.packagesByRepo[mirror.alias] = [
    { ...pkg, version: "9.0.0", tags: ["next"], installable: true },
    { ...pkg, name: "kit-extra", version: "5.0.0", tags: ["latest"], installable: true },
    { ...pkg, namespace: "other", version: "4.0.0", tags: ["latest"], installable: true },
    { ...pkg, version: "2.0.0", tags: ["latest"], installable: true },
  ]
  localStorage.setItem(key, JSON.stringify(state))
  await expect(queries([mirror]).upgrade(pkg)).resolves.toMatchObject({ kind: "available", version: "2.0.0" })
  state.packagesByRepo[mirror.alias][0].tags = ["latest"]
  localStorage.setItem(key, JSON.stringify(state))
  await expect(queries([mirror]).upgrade(pkg)).resolves.toMatchObject({ kind: "unavailable" })
})
