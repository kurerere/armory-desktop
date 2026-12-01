import { Channel, invoke, isTauri } from "@tauri-apps/api/core"
import type {
  AccountStatus,
  BatchInstallRequest,
  BatchInstallSummary,
  DesktopSettings,
  DesktopSettingsPatch,
  HttpRedirectGrant,
  OperationApprovalEvent,
  OperationApprovalHandler,
  InstallCheck,
  InstallTaskResult,
  InstallUpdate,
  InstalledPackage,
  LoginRequest,
  PackageItem,
  PackageTarget,
  RemoteDevice,
  RemoteDeviceInput,
  RepoEntry,
  RepoMutationRequest,
  RemovalReceipt,
  RemovalOutcome,
  SaveTokenRequest,
  SearchPackagesParams,
  SearchResponse,
  TelnetProbeResult,
  UninstallPhase,
} from "./types"

const FALLBACK_STORAGE_KEY = "armory-desktop-fallback-state-v1"

interface FallbackState {
  repos: RepoEntry[]
  packagesByRepo: Record<string, PackageItem[]>
  accountsByRepo: Record<string, AccountStatus>
  remotes: RemoteDevice[]
  installedByDevice?: Record<string, InstalledPackage[]>
  config: Omit<DesktopSettings, "httpRedirectGrants">
}

const DEFAULT_REPOS: RepoEntry[] = [
  {
    alias: "default",
    url: "https://armory.acoinfo.com",
    current: true,
    healthy: true,
  },
]

const DEFAULT_PACKAGES_BY_REPO: Record<string, PackageItem[]> = {
  default: [
    {
      namespace: "armory",
      name: "diagnostic-archive",
      version: "2.0.4",
      description: "诊断归档示例",
      labels: ["archive", "armory", "tool"],
      userName: "buildacoinfo",
      publishedTime: "2026-03-19T07:57:47.000Z",
      tags: ["latest", "v2"],
      installable: false,
    },
    {
      namespace: "realevo",
      name: "realevo-stream",
      version: "3.0.5",
      description: "RealEvo-Stream 实时调试与部署服务包",
      labels: ["realevo-stream", "sylixos", "runtime"],
      userName: "buildacoinfo",
      publishedTime: "2026-09-20T07:50:54.000Z",
      tags: ["latest"],
      installable: false,
    },
    {
      namespace: "realevo",
      name: "realevo-stream-patch",
      version: "3.0.5",
      description: "RealEvo-Stream 运行时补丁与热修复组件",
      labels: ["realevo-stream-patch", "patch"],
      userName: "buildacoinfo",
      publishedTime: "2026-09-20T07:51:06.000Z",
      tags: ["latest"],
      installable: false,
    },
    {
      namespace: "acohub-market",
      name: "market-page",
      version: "1.0.0",
      description: "云枢市场宣传折页",
      labels: ["acohub", "市场材料"],
      userName: "buildacoinfo",
      publishedTime: "2026-09-20T11:51:35.000Z",
      tags: ["latest"],
      installable: false,
    },
    {
      namespace: "sylixos",
      name: "vsoa-core",
      version: "1.4.2",
      description: "VSOA 微服务通信总线与服务发现基础库",
      labels: ["vsoa", "arm64", "sylixos"],
      userName: "buildacoinfo",
      publishedTime: "2026-09-12T04:10:00.000Z",
      tags: ["latest", "lts"],
      installable: true,
    },
    {
      namespace: "sylixos-middleware",
      name: "libfftw3",
      version: "3.3.11",
      description: "FFTW 快速傅里叶变换运行库",
      labels: ["target", "libfftw3"],
      userName: "buildacoinfo",
      publishedTime: "2026-11-11T03:37:34.000Z",
      tags: ["latest"],
      installable: true,
    },
  ],
}

const DEFAULT_ACCOUNTS_BY_REPO: Record<string, AccountStatus> = {
  default: {
    repoAlias: "default",
    repoUrl: "https://armory.acoinfo.com",
    loggedIn: false,
    username: null,
    namespace: null,
    email: null,
    authMode: "oauth",
    valid: null,
    checked: false,
    identitySource: null,
    errorCode: "E_NOT_LOGGED_IN",
    message: "未登录公有 Armory 仓库",
  },
}

const DEFAULT_REMOTES: RemoteDevice[] = [
  {
    alias: "sylix-demo-01",
    url: "remote://root:***@198.51.100.10?ftpPort=21&sshPort=22&telnetPort=23",
    platform: "SylixOS",
    arch: "arm64",
    active: true,
    host: "198.51.100.10",
    username: "root",
    online: false,
  },
  {
    alias: "sylix-demo-02",
    url: "remote://root:***@198.51.100.11?ftpPort=21&sshPort=22&telnetPort=23",
    platform: "SylixOS",
    arch: "arm64",
    active: false,
    host: "198.51.100.11",
    username: "root",
    online: false,
  },
  {
    alias: "linux-edge-01",
    url: "remote://admin:***@192.0.2.45?sshPort=22",
    platform: "Linux",
    arch: "x86-64",
    active: false,
    host: "192.0.2.45",
    username: "admin",
    online: true,
  },
]

const DEFAULT_CONFIG: FallbackState["config"] = {
  repoUse: "default",
  remoteUse: "sylix-demo-01",
  localRepoCachePath: "~/.armory/repository",
  lang: "zh",
  configPath: "~/.armory/config.json",
}

let memoryFallbackState: FallbackState | null = null

function cloneDefaultState(): FallbackState {
  return structuredClone({
    repos: DEFAULT_REPOS,
    packagesByRepo: DEFAULT_PACKAGES_BY_REPO,
    accountsByRepo: DEFAULT_ACCOUNTS_BY_REPO,
    remotes: DEFAULT_REMOTES,
    config: DEFAULT_CONFIG,
  })
}

function isValidFallbackState(value: unknown): value is FallbackState {
  if (!value || typeof value !== "object") {
    return false
  }
  const candidate = value as Partial<FallbackState>
  return (
    Array.isArray(candidate.repos) &&
    !!candidate.packagesByRepo &&
    typeof candidate.packagesByRepo === "object" &&
    !!candidate.accountsByRepo &&
    typeof candidate.accountsByRepo === "object" &&
    Array.isArray(candidate.remotes) &&
    !!candidate.config &&
    typeof candidate.config === "object"
  )
}

function loadFallbackState(): FallbackState {
  if (typeof window !== "undefined") {
    try {
      const raw = window.localStorage.getItem(FALLBACK_STORAGE_KEY)
      if (raw) {
        const parsed: unknown = JSON.parse(raw)
        if (isValidFallbackState(parsed)) {
          return parsed
        }
      }
      const seeded = cloneDefaultState()
      window.localStorage.setItem(FALLBACK_STORAGE_KEY, JSON.stringify(seeded))
      return seeded
    } catch {
      // Storage may be unavailable in restricted contexts.
    }
  }
  if (!memoryFallbackState) {
    memoryFallbackState = cloneDefaultState()
  }
  return memoryFallbackState
}

function saveFallbackState(state: FallbackState): void {
  memoryFallbackState = state
  if (typeof window === "undefined") {
    return
  }
  try {
    window.localStorage.setItem(FALLBACK_STORAGE_KEY, JSON.stringify(state))
  } catch {
    // Ignore storage write failure.
  }
}

export function parseRemoteUrlParts(rawUrl: string): {
  host: string | null
  username: string | null
  port: string | null
  sshPort: string
  ftpPort: string
  telnetPort: string
} {
  try {
    const parsed = new URL(rawUrl)
    return {
      host: parsed.hostname || null,
      username: parsed.username || null,
      port: parsed.port || null,
      sshPort: parsed.searchParams.get("sshPort") ?? "22",
      ftpPort: parsed.searchParams.get("ftpPort") ?? "21",
      telnetPort: parsed.searchParams.get("telnetPort") ?? "23",
    }
  } catch {
    return {
      host: null,
      username: null,
      port: null,
      sshPort: "22",
      ftpPort: "21",
      telnetPort: "23",
    }
  }
}

export function buildRemoteUrl(input: {
  username: string
  password?: string
  host: string
  ftpPort?: string
  sshPort?: string
  telnetPort?: string
}, previousUrl?: string): string {
  const host = input.host.trim()
  const username = input.username.trim()
  if (!host || !username || /[\s/@?#\\]/.test(host)) return ""

  let address: URL
  let url: URL
  try {
    address = new URL(`remote://${host}`)
    url = previousUrl ? new URL(previousUrl) : address
  } catch {
    return ""
  }
  url.hostname = address.hostname
  if (address.port) url.port = address.port
  url.username = username
  url.password = input.password ?? ""
  if (input.ftpPort?.trim()) {
    url.searchParams.set("ftpPort", input.ftpPort.trim())
  }
  if (input.sshPort?.trim()) {
    url.searchParams.set("sshPort", input.sshPort.trim())
  }
  if (input.telnetPort?.trim()) {
    url.searchParams.set("telnetPort", input.telnetPort.trim())
  }
  return url.toString()
}

export function maskRemoteUrl(rawUrl: string, hasPassword = false): string {
  const url = new URL(rawUrl)
  if (url.password || hasPassword) url.password = "***"
  return url.toString()
}

function enrichRemoteDevice(device: RemoteDevice): RemoteDevice {
  const parts = parseRemoteUrlParts(device.url)
  return {
    ...device,
    host: device.host ?? parts.host,
    username: device.username ?? parts.username,
  }
}

export function resetBrowserFallbackState(): void {
  memoryFallbackState = null
  if (typeof window === "undefined") {
    return
  }
  try {
    window.localStorage.removeItem(FALLBACK_STORAGE_KEY)
  } catch {
    // Ignore storage removal failure.
  }
}

export function isTauriRuntime(): boolean {
  return isTauri()
}

export function isInstallablePackage(pkg: Pick<PackageItem, "version" | "installable">): boolean {
  return Boolean(pkg.version && pkg.installable === true)
}

export function formatPackageSpec(
  pkg: Pick<PackageItem, "namespace" | "name" | "version">
): string {
  const base =
    pkg.namespace && pkg.namespace !== "global"
      ? `@${pkg.namespace}/${pkg.name}`
      : pkg.name
  return pkg.version ? `${base}@${pkg.version}` : base
}

function currentPackageSource(state: FallbackState, target: PackageTarget): boolean {
  return state.repos.some((repo) => repo.alias === target.repoAlias && repo.url === target.repoUrl)
}

export async function listRepos(probe = true): Promise<RepoEntry[]> {
  if (isTauriRuntime()) {
    return invoke<RepoEntry[]>("list_repos", { probe })
  }
  return loadFallbackState().repos
}

export async function setRepo(input: RepoMutationRequest): Promise<RepoEntry[]> {
  const alias = input.alias.trim()
  const url = input.url.trim().replace(/\/+$/, "")
  if (!alias || alias.startsWith("-") || /[=\x00-\x1f\x7f]/.test(alias) ||
      ["__proto__", "prototype", "constructor"].includes(alias)) {
    throw new Error("请输入有效的镜像源别名")
  }
  let protocol: string
  try {
    protocol = new URL(url).protocol
  } catch {
    throw new Error("请输入有效的镜像源 URL")
  }
  if (protocol !== "http:" && protocol !== "https:") {
    throw new Error("镜像源地址必须使用 HTTP 或 HTTPS")
  }

  if (isTauriRuntime()) {
    return invoke<RepoEntry[]>("upsert_repo", { alias, url, previous: input.previous ?? null })
  }

  const state = loadFallbackState()
  const previous = input.previous
  const existingIndex = previous
    ? state.repos.findIndex((repo) => repo.alias === previous.alias)
    : -1
  const existing = state.repos[existingIndex]
  if (previous && (!existing || existing.url !== previous.url)) {
    throw new Error(`镜像源 ${previous.alias} 已变化，请刷新后再编辑`)
  }
  if (state.repos.some((repo, index) => repo.alias === alias && index !== existingIndex)) {
    throw new Error(`镜像源别名 ${alias} 已存在`)
  }
  const updatedEntry: RepoEntry = {
    alias,
    url,
    current: existing?.current ?? state.repos.length === 0,
    healthy: true,
  }

  if (existing) {
    const packages = state.packagesByRepo[existing.alias] ?? []
    const account = Object.hasOwn(state.accountsByRepo, existing.alias)
      ? state.accountsByRepo[existing.alias]
      : undefined
    delete state.packagesByRepo[existing.alias]
    delete state.accountsByRepo[existing.alias]
    if (existing.url === url) {
      state.packagesByRepo[alias] = packages
      if (account) state.accountsByRepo[alias] = { ...account, repoAlias: alias, repoUrl: url }
    } else {
      state.packagesByRepo[alias] = []
    }
    state.repos[existingIndex] = updatedEntry
  } else {
    state.repos.push(updatedEntry)
    state.packagesByRepo[alias] = []
  }
  if (updatedEntry.current) state.config.repoUse = alias

  saveFallbackState(state)
  return state.repos
}

export async function removeRepo(alias: string): Promise<RepoEntry[]> {
  const target = alias.trim()
  if (!target) {
    throw new Error("请指定要删除的镜像源别名")
  }

  if (isTauriRuntime()) {
    return invoke<RepoEntry[]>("remove_repo", { alias: target })
  }

  const state = loadFallbackState()
  const entry = state.repos.find((repo) => repo.alias === target)
  if (!entry) throw new Error(`未找到镜像源：${target}`)
  const remaining = state.repos.filter((repo) => repo.alias !== target)
  const fallback = remaining[0]
  if (!fallback) throw new Error("至少保留一个镜像源")
  state.repos = entry.current
    ? remaining.map((repo) => ({ ...repo, current: repo.alias === fallback.alias }))
    : remaining
  if (entry.current) state.config.repoUse = fallback.alias
  delete state.packagesByRepo[target]
  delete state.accountsByRepo[target]
  saveFallbackState(state)
  return state.repos
}

export async function searchPackages(
  params: SearchPackagesParams = {},
  reposSnapshot?: RepoEntry[]
): Promise<SearchResponse> {
  const keyword = (params.keyword ?? "").trim()
  const pageNum = Math.max(1, params.pageNum ?? 1)
  const pageSize = Math.max(1, params.pageSize ?? 20)

  if (isTauriRuntime()) {
    const matchedRepo = reposSnapshot?.find((r) =>
      params.repoAlias ? r.alias === params.repoAlias : r.current
    )
    const raw = await invoke<{
      count: number
      pageNum: number
      pageSize: number
      packages: PackageItem[]
    }>("search_packages", {
      repo: params.repoAlias ?? null,
      repoUrl: matchedRepo?.url ?? null,
      keyword,
      pageNum,
      pageSize,
    })
    return {
      repoAlias: params.repoAlias ?? matchedRepo?.alias ?? "default",
      repoUrl: matchedRepo?.url ?? "",
      keyword,
      count: raw.count,
      pageNum: raw.pageNum,
      pageSize: raw.pageSize,
      packages: raw.packages,
    }
  }

  const state = loadFallbackState()
  const activeRepo =
    state.repos.find((repo) =>
      params.repoAlias ? repo.alias === params.repoAlias : repo.current
    ) ?? state.repos[0]

  const repoAlias = params.repoAlias ?? activeRepo?.alias ?? "default"
  const repoUrl = activeRepo?.url ?? "https://armory.acoinfo.com"
  const needle = keyword.toLowerCase()

  const allPackages = state.packagesByRepo[repoAlias] ?? []
  const filtered = needle
    ? allPackages.filter((pkg) => {
        const spec = formatPackageSpec(pkg).toLowerCase()
        return (
          spec.includes(needle) ||
          pkg.name.toLowerCase().includes(needle) ||
          pkg.namespace.toLowerCase().includes(needle) ||
          pkg.description.toLowerCase().includes(needle) ||
          pkg.labels.some((label) => label.toLowerCase().includes(needle))
        )
      })
    : allPackages

  const start = (pageNum - 1) * pageSize
  return {
    repoAlias,
    repoUrl,
    keyword,
    count: filtered.length,
    pageNum,
    pageSize,
    packages: filtered.slice(start, start + pageSize),
  }
}

function fallbackInstallability(state: FallbackState, target: PackageTarget): boolean | null {
  if (!currentPackageSource(state, target)) return null
  const matches = (pkg: PackageItem) => formatPackageSpec(pkg) === target.spec
  const stored = state.packagesByRepo[target.repoAlias]?.find(matches)
  if (!stored) return null
  if (!stored.version) return false
  if (stored.installable !== undefined) {
    return typeof stored.installable === "boolean" ? stored.installable : null
  }
  return DEFAULT_PACKAGES_BY_REPO[target.repoAlias]?.find(matches)?.installable ?? null
}

export async function checkPackageInstallability(
  packages: readonly PackageTarget[],
  onChecked: (index: number, installable: boolean | null) => void
): Promise<(boolean | null)[]> {
  if (isTauriRuntime()) {
    const channel = new Channel<[number, boolean | null]>(([index, flag]) => onChecked(index, flag))
    return invoke<(boolean | null)[]>("check_package_installability", { packages, onChecked: channel })
  }
  const state = loadFallbackState()
  return packages.map((target, index) => {
    const flag = fallbackInstallability(state, target)
    onChecked(index, flag)
    return flag
  })
}

export class ConfirmIdentityOrigin extends Error {
  constructor(readonly origin: string) { super("请确认认证服务器") }
}

type AccountCommand = "get_account_status" | "login_account" | "save_repo_token" | "logout_account"

async function invokeAccount(command: AccountCommand, alias: string | undefined, snapshot: RepoEntry[] | undefined, fields: Record<string, string | null> = {}): Promise<AccountStatus> {
  const repos = snapshot ?? await listRepos(false)
  const mirror = repos.find((r) => alias ? r.alias === alias : r.current)
  if (!mirror) throw new Error("镜像源已变化，请刷新后重试")
  const key = command === "save_repo_token" ? "alias" : "repo"
  try {
    const status = await invoke<Omit<AccountStatus, "repoAlias" | "repoUrl">>(command, {
      ...fields, [key]: mirror.alias, expectedUrl: mirror.url,
    })
    return { ...status, repoAlias: mirror.alias, repoUrl: mirror.url }
  } catch (reason) {
    if (command === "login_account" && typeof reason === "object" && reason !== null && "confirmOrigin" in reason && typeof reason.confirmOrigin === "string") {
      throw new ConfirmIdentityOrigin(reason.confirmOrigin)
    }
    throw reason
  }
}

export async function getAccountStatus(
  repoAlias?: string,
  reposSnapshot?: RepoEntry[],
  approvedOrigin?: string
): Promise<AccountStatus> {
  if (isTauriRuntime()) {
    return invokeAccount("get_account_status", repoAlias, reposSnapshot, { approvedOrigin: approvedOrigin ?? null })
  }

  const state = loadFallbackState()
  const targetRepo =
    state.repos.find((repo) =>
      repoAlias ? repo.alias === repoAlias : repo.current
    ) ?? state.repos[0]
  const alias = repoAlias ?? targetRepo?.alias ?? "default"
  const existing = Object.hasOwn(state.accountsByRepo, alias) ? state.accountsByRepo[alias] : undefined
  if (existing) {
    return existing
  }
  return {
    repoAlias: alias,
    repoUrl: targetRepo?.url ?? "",
    loggedIn: false,
    username: null,
    namespace: null,
    email: null,
    authMode: null,
    valid: null,
    checked: false,
    identitySource: null,
    errorCode: "E_NOT_LOGGED_IN",
    message: "未登录当前仓库",
  }
}

export async function loginAccount(
  request: LoginRequest,
  reposSnapshot?: RepoEntry[]
): Promise<AccountStatus> {
  const username = request.username.trim()
  if (!username || !request.password) {
    throw new Error("请输入用户名和密码")
  }

  if (isTauriRuntime()) {
    return invokeAccount("login_account", request.repoAlias, reposSnapshot, { username, password: request.password, approvedOrigin: request.approvedOrigin ?? null })
  }

  const state = loadFallbackState()
  const targetRepo =
    state.repos.find((repo) =>
      request.repoAlias ? repo.alias === request.repoAlias : repo.current
    ) ?? state.repos[0]
  const alias = request.repoAlias ?? targetRepo?.alias ?? "default"

  const nextAccount: AccountStatus = {
    repoAlias: alias,
    repoUrl: targetRepo?.url ?? "",
    loggedIn: true,
    username,
    namespace: username.includes("@") ? username.split("@")[0] : username,
    email: username.includes("@") ? username : `${username}@acoinfo.com`,
    authMode: "gateway",
    valid: true,
    checked: true,
    identitySource: "local",
    errorCode: null,
    message: null,
  }
  state.accountsByRepo[alias] = nextAccount
  saveFallbackState(state)
  return nextAccount
}

export async function saveRepoToken(
  request: SaveTokenRequest,
  reposSnapshot?: RepoEntry[]
): Promise<AccountStatus> {
  const alias = request.alias.trim()
  const token = request.token.trim()
  if (!alias || !token) {
    throw new Error("仓库别名与 Token 不能为空")
  }

  if (isTauriRuntime()) {
    return invokeAccount("save_repo_token", alias, reposSnapshot, { token })
  }

  const state = loadFallbackState()
  const matchedRepo = state.repos.find((r) => r.alias === alias)
  const nextAccount: AccountStatus = {
    repoAlias: alias,
    repoUrl: matchedRepo?.url ?? "",
    loggedIn: true,
    username: "token-user",
    namespace: "token-user",
    email: null,
    authMode: "gateway",
    valid: true,
    checked: true,
    identitySource: "usercenter",
    errorCode: null,
    message: null,
  }
  state.accountsByRepo[alias] = nextAccount
  saveFallbackState(state)
  return nextAccount
}

export async function logoutAccount(
  repoAlias?: string,
  reposSnapshot?: RepoEntry[]
): Promise<AccountStatus> {
  if (isTauriRuntime()) {
    return invokeAccount("logout_account", repoAlias, reposSnapshot)
  }

  const state = loadFallbackState()
  const targetRepo =
    state.repos.find((repo) =>
      repoAlias ? repo.alias === repoAlias : repo.current
    ) ?? state.repos[0]
  const alias = repoAlias ?? targetRepo?.alias ?? "default"

  const nextAccount: AccountStatus = {
    repoAlias: alias,
    repoUrl: targetRepo?.url ?? "",
    loggedIn: false,
    username: null,
    namespace: null,
    email: null,
    authMode: null,
    valid: null,
    checked: false,
    identitySource: null,
    errorCode: "E_NOT_LOGGED_IN",
    message: "已退出登录",
  }
  state.accountsByRepo[alias] = nextAccount
  saveFallbackState(state)
  return nextAccount
}

export async function listRemoteDevices(): Promise<RemoteDevice[]> {
  if (isTauriRuntime()) {
    const devices = await invoke<RemoteDevice[]>("list_remotes")
    return devices.map(enrichRemoteDevice)
  }
  return loadFallbackState().remotes.map(enrichRemoteDevice)
}

export async function probeTelnetPort(host: string, port: number): Promise<TelnetProbeResult> {
  return isTauriRuntime()
    ? invoke<Exclude<TelnetProbeResult, "desktop-only">>("probe_telnet_port", { host, port })
    : "desktop-only"
}

export async function setRemoteDevice(
  input: RemoteDeviceInput
): Promise<RemoteDevice[]> {
  const alias = input.alias.trim()
  const url = input.url.trim()
  if (!alias || !url) {
    throw new Error("设备别名与远程连接地址不能为空")
  }

  if (isTauriRuntime()) {
    const devices = await invoke<RemoteDevice[]>("upsert_remote", {
      alias,
      url,
      preservePassword: input.preservePassword,
    })
    return devices.map(enrichRemoteDevice)
  }

  const state = loadFallbackState()
  const { host, username } = parseRemoteUrlParts(url)
  const existingIndex = state.remotes.findIndex(
    (device) => device.alias === alias
  )
  const previous = state.remotes[existingIndex]
  const isFirst = state.remotes.length === 0
  const nextDevice: RemoteDevice = {
    alias,
    url: maskRemoteUrl(url, Boolean(input.preservePassword && previous && new URL(previous.url).password)),
    platform:
      existingIndex >= 0 ? state.remotes[existingIndex].platform : "SylixOS",
    arch: existingIndex >= 0 ? state.remotes[existingIndex].arch : "arm64",
    active:
      existingIndex >= 0 ? state.remotes[existingIndex].active : isFirst,
    host,
    username,
    online: existingIndex >= 0 ? state.remotes[existingIndex].online : false,
  }

  if (existingIndex >= 0) {
    state.remotes[existingIndex] = nextDevice
  } else {
    state.remotes.push(nextDevice)
  }
  if (isFirst) {
    state.config.remoteUse = alias
  }
  saveFallbackState(state)
  return state.remotes.map(enrichRemoteDevice)
}

export async function removeRemoteDevice(
  alias: string
): Promise<RemoteDevice[]> {
  const target = alias.trim()
  if (!target) {
    throw new Error("请指定要删除的设备别名")
  }

  if (isTauriRuntime()) {
    const devices = await invoke<RemoteDevice[]>("remove_remote", {
      alias: target,
    })
    return devices.map(enrichRemoteDevice)
  }

  const state = loadFallbackState()
  const targetDevice = state.remotes.find((d) => d.alias === target)
  if (targetDevice?.active) {
    throw new Error("不能删除当前默认设备")
  }
  state.remotes = state.remotes.filter((device) => device.alias !== target)
  saveFallbackState(state)
  return state.remotes.map(enrichRemoteDevice)
}

export async function clearRemoteDeviceCache(
  alias: string
): Promise<RemoteDevice[]> {
  const target = alias.trim()
  if (!target) {
    throw new Error("设备别名不能为空")
  }

  if (isTauriRuntime()) {
    const devices = await invoke<RemoteDevice[]>("clear_remote_cache", {
      alias: target,
    })
    return devices.map(enrichRemoteDevice)
  }

  const state = loadFallbackState()
  state.remotes = state.remotes.map((device) =>
    device.alias === target
      ? { ...device, platform: null, arch: null }
      : device
  )
  saveFallbackState(state)
  return state.remotes.map(enrichRemoteDevice)
}

const DEMO_INSTALLED_VERSIONS: Record<string, Record<string, string>> = {
  "sylix-demo-01": { "@sylixos/vsoa-core": "1.4.2", "@sylixos-middleware/libfftw3": "3.3.10" },
  "sylix-demo-02": { "@sylixos/vsoa-core": "1.4.2" },
}

function previewInstalled(state: FallbackState, alias: string): InstalledPackage[] {
  if (state.installedByDevice && Object.hasOwn(state.installedByDevice, alias)) return state.installedByDevice[alias]!
  const versions = DEMO_INSTALLED_VERSIONS[alias]
  return DEFAULT_PACKAGES_BY_REPO.default.flatMap(({ namespace, name, description }) => {
    const version = versions?.[formatPackageSpec({ namespace, name, version: null })]
    return version ? [{ namespace, name, version, description }] : []
  })
}

export async function listInstalledPackages(alias: string, expectedUrl?: string): Promise<InstalledPackage[]> {
  if (isTauriRuntime()) return invoke<InstalledPackage[]>("list_installed_packages", { alias, expectedUrl })
  const state = loadFallbackState()
  if (expectedUrl !== undefined && !state.remotes.some((d) => d.alias === alias && d.url === expectedUrl)) {
    throw new Error("设备地址已变化，请重新选择目标设备")
  }
  return previewInstalled(state, alias)
}

export async function latestInstallableVersion(repo: RepoEntry, namespace: string, name: string): Promise<string | null> {
  if (isTauriRuntime()) {
    return invoke<string | null>("get_latest_installable_version", { repo: repo.alias, expectedUrl: repo.url, namespace, name })
  }
  const state = loadFallbackState()
  if (!state.repos.some((entry) => entry.alias === repo.alias && entry.url === repo.url)) {
    throw new Error("镜像源已变化，请刷新后重试")
  }
  const family = state.packagesByRepo[repo.alias]?.filter((pkg) =>
    (pkg.namespace || "global") === namespace && pkg.name === name)
  if (!family?.length) return null
  const matches = family.filter((pkg) => pkg.tags?.includes("latest"))
  if (matches.length !== 1) throw new Error("镜像未返回唯一的 latest 版本")
  const [pkg] = matches
  if (!pkg.version) throw new Error("镜像未返回 latest 的精确版本")
  if (pkg.installable !== true) {
    throw new Error(pkg.installable === false ? "latest 版本不可安装" : "镜像未返回 latest 版本的安装能力")
  }
  return pkg.version
}

export async function installedDescription(pkg: InstalledPackage, mirrors: readonly RepoEntry[]): Promise<string> {
  if (pkg.description) return pkg.description
  const spec = formatPackageSpec(pkg)
  for (const repo of mirrors) {
    if (!isTauriRuntime()) {
      const entry = loadFallbackState().packagesByRepo[repo.alias]?.find((item) => formatPackageSpec(item) === spec)
      if (entry?.description) return entry.description
      continue
    }
    try {
      const info = await invoke<{ package: InstalledPackage }>("get_package_info", { repo: repo.alias, expectedUrl: repo.url, packageSpec: spec })
      if (formatPackageSpec(info.package) === spec && info.package.description) return info.package.description
    } catch {
      // Installed packages can outlive their original mirror.
    }
  }
  return ""
}

export async function uninstallPackage(
  device: RemoteDevice,
  pkg: InstalledPackage,
  force: boolean,
  onApproval: OperationApprovalHandler,
  onProgress: (phase: UninstallPhase) => void,
): Promise<RemovalReceipt> {
  const spec = formatPackageSpec(pkg)
  if (isTauriRuntime()) {
    const progress = new Channel<UninstallPhase>()
    progress.onmessage = onProgress
    try {
      return await withOperationApproval(onApproval, (channel) => invoke<RemovalReceipt>("uninstall_package", {
        alias: device.alias, expectedUrl: device.url, spec, force, onApproval: channel, onProgress: progress,
      }))
    } finally {
      progress.onmessage = () => {}
    }
  }
  const state = loadFallbackState()
  const installed = previewInstalled(state, device.alias)
  if (!installed.some((item) => formatPackageSpec(item) === spec)) {
    throw new Error("设备不再包含所选版本")
  }
  state.installedByDevice = { ...state.installedByDevice, [device.alias]: installed.filter((item) => formatPackageSpec(item) !== spec) }
  saveFallbackState(state)
  return { kind: "uninstalled" }
}

export async function uninstallPackageSelection(
  device: RemoteDevice,
  pkg: InstalledPackage,
  options: { force: boolean; ignoreScripts: boolean },
  onApproval: OperationApprovalHandler,
  onProgress: (phase: UninstallPhase) => void,
): Promise<RemovalOutcome> {
  const spec = formatPackageSpec(pkg)
  if (isTauriRuntime()) {
    const progress = new Channel<UninstallPhase>()
    progress.onmessage = onProgress
    try {
      return await withOperationApproval(onApproval, (channel) => invoke<RemovalOutcome>("uninstall_package_selection", {
        alias: device.alias, expectedUrl: device.url, spec, ...options, onApproval: channel, onProgress: progress,
      }))
    } finally {
      progress.onmessage = () => {}
    }
  }
  const state = loadFallbackState()
  const installed = previewInstalled(state, device.alias)
  const matches = (item: InstalledPackage) => formatPackageSpec({ ...item, version: pkg.version ? item.version : null }) === spec
  const completed = installed.filter(matches).map(formatPackageSpec)
  if (!completed.length) return { completed, stopped: { kind: "notInstalled", package: spec } }
  state.installedByDevice = { ...state.installedByDevice, [device.alias]: installed.filter((item) => !matches(item)) }
  saveFallbackState(state)
  return { completed }
}

export function answerOperationApproval(id: string, allow: boolean, remember?: true, choiceIndex?: number): Promise<void> {
  return invoke<void>("answer_operation_approval", {
    id, allow,
    ...(allow && remember ? { remember } : {}),
    ...(allow && choiceIndex !== undefined ? { choiceIndex } : {}),
  })
}

async function withOperationApproval<T>(
  handler: OperationApprovalHandler | undefined,
  run: (channel: Channel<OperationApprovalEvent>) => Promise<T>
): Promise<T> {
  const channel = new Channel<OperationApprovalEvent>()
  const pending = new Set<string>()
  channel.onmessage = (event) => {
    if (event.kind !== "closed") {
      if (!handler) {
        void answerOperationApproval(event.id, false).catch(() => {})
        return
      }
      pending.add(event.id)
    } else {
      pending.delete(event.id)
    }
    handler?.(event)
  }
  try {
    return await run(channel)
  } finally {
    channel.onmessage = () => {}
    pending.forEach((id) => handler?.({ kind: "closed", id }))
  }
}

export async function downloadPackage(target: PackageTarget, onApproval: OperationApprovalHandler): Promise<string> {
  if (!isTauriRuntime()) throw new Error("请在桌面端下载制品")
  return withOperationApproval(onApproval, (channel) => invoke<string>("download_package", { target, onApproval: channel }))
}

export async function checkInstall(packages: readonly PackageTarget[], devices: string[], fromLocal?: string, options?: { platform?: string; arch?: string }): Promise<InstallCheck[]> {
  if (isTauriRuntime()) return invoke<InstallCheck[]>("check_install", { packages, devices, ...(fromLocal ? { fromLocal } : {}), ...(options ? { options } : {}) })
  if (fromLocal) throw new Error("请在桌面端检查本地制品")
  return devices.flatMap((device) => packages.map((p) => ({
    repoAlias: p.repoAlias, repoUrl: p.repoUrl, package: p.spec, device, status: "preview" as const,
  })))
}

export async function installPackages(
  request: BatchInstallRequest,
  onProgress?: (event: InstallTaskResult) => void,
  onApproval?: OperationApprovalHandler
): Promise<BatchInstallSummary> {
  if (request.packages.length === 0 && !request.fromLocal) {
    throw new Error("请至少选择一个软件包")
  }
  if (request.devices.length === 0) {
    throw new Error("请至少选择一个目标设备")
  }

  if (isTauriRuntime()) {
    const channel = new Channel<InstallUpdate>()
    const latest = new Map<number, number>()
    channel.onmessage = (task) => {
      if (task.seq <= (latest.get(task.taskId) ?? 0)) return
      latest.set(task.taskId, task.seq)
      onProgress?.(task)
    }
    try {
      const results = await withOperationApproval(onApproval, (approvalChannel) =>
        invoke<InstallUpdate[]>("install_packages", {
          request: { packages: request.packages, devices: request.devices, ...(request.fromLocal ? { fromLocal: request.fromLocal } : {}), ...request.options, forceUpgrade: request.options.forceUpgrade ?? false },
          onProgress: channel,
          onApproval: approvalChannel,
        })
      )
      if (!results[0]) throw new Error("安装批次没有返回任务结果")
      return summarizeResults(results[0].batchId, results, false)
    } finally {
      channel.onmessage = () => {}
    }
  }

  if (request.fromLocal) throw new Error("请在桌面端安装本地制品")
  if (!request.options.simulate) throw new Error("请在桌面端安装制品")
  const state = loadFallbackState()
  for (const target of request.packages) {
    if (!currentPackageSource(state, target)) {
      throw new Error(`镜像源 ${target.repoAlias} 的地址已变化，请刷新镜像源并重新选择制品`)
    }
    const installable = fallbackInstallability(state, target)
    const label = `${target.repoAlias} · ${target.spec}`
    if (installable === false) throw new Error(`${label} 不支持安装`)
    if (installable !== true) throw new Error(`无法确认 ${label} 的安装能力，请刷新后重试`)
  }
  const results: InstallTaskResult[] = []

  if (request.devices.some(({ alias, url }) => !state.remotes.some((device) => device.alias === alias && device.url === url))) {
    throw new Error("设备地址已变化，请重新选择目标设备")
  }
  for (const { alias: device } of request.devices) {
    for (const { repoAlias, repoUrl, spec: pkg } of request.packages) {
      onProgress?.({
        repoAlias,
        package: pkg,
        device,
        status: "running",
        message: "正在执行…",
        alreadyInstalled: false,
        repoUrl,
      })

      const taskResult: InstallTaskResult = {
        repoAlias, repoUrl, package: pkg, device,
        status: "succeeded", message: "预览完成",
        alreadyInstalled: false, simulated: true,
      }

      results.push(taskResult)
      onProgress?.(taskResult)
    }
  }

  return summarizeResults(`preview-${Date.now()}`, results, true)
}

export function formatInstallIssues({ failed, unconfirmed, cancelled }: Pick<BatchInstallSummary, "failed" | "unconfirmed" | "cancelled">): string {
  return [failed > 0 ? `失败 ${failed}` : "", unconfirmed > 0 ? `待核实 ${unconfirmed}` : "", cancelled > 0 ? `已取消 ${cancelled}` : ""]
    .filter(Boolean).join(" · ")
}

function summarizeResults(
  batchId: string,
  results: InstallTaskResult[],
  simulatedFlag: boolean
): BatchInstallSummary {
  let succeeded = 0
  let alreadyInstalled = 0
  let failed = 0
  let simulated = 0
  for (const r of results) {
    if (r.status === "failed") {
      failed += 1
    } else if (r.status === "already_installed") {
      alreadyInstalled += 1
    } else if (r.status === "succeeded") {
      succeeded += 1
    }
    if (simulatedFlag && r.status === "succeeded") {
      simulated += 1
    }
  }
  return {
    batchId,
    total: results.length,
    succeeded,
    alreadyInstalled,
    failed,
    unconfirmed: results.filter((r) => r.status === "unconfirmed").length,
    cancelled: results.filter((r) => r.status === "cancelled").length,
    simulated,
    results,
  }
}

interface NativeSettings {
  config?: Record<string, unknown> & { httpRedirectGrants?: HttpRedirectGrant[] }
}

function desktopSettings(raw: NativeSettings): DesktopSettings {
  const cfg = raw?.config ?? {}
  return {
    repoUse: String(cfg.repo_use ?? "default"),
    remoteUse: String(cfg.remote_use ?? "default"),
    localRepoCachePath: String(cfg.localRepoCachePath ?? "~/.armory/repository"),
    lang: cfg.lang === "en" ? "en" : "zh",
    configPath: "~/.armory/config.json",
    httpRedirectGrants: cfg.httpRedirectGrants ?? [],
  }
}

export async function getSettings(): Promise<DesktopSettings> {
  return isTauriRuntime()
    ? desktopSettings(await invoke<NativeSettings>("get_settings"))
    : { ...loadFallbackState().config, httpRedirectGrants: [] }
}

export async function revokeHttpRedirectGrant(grant: HttpRedirectGrant): Promise<DesktopSettings> {
  if (!isTauriRuntime()) throw new Error("浏览器预览不提供 HTTP 取件授权")
  return desktopSettings(await invoke<NativeSettings>("revoke_http_redirect_grant", { grant }))
}

export async function saveSettings(
  patch: DesktopSettingsPatch
): Promise<DesktopSettings> {
  if (isTauriRuntime()) {
    const pairs: [string, string][] = []
    if (patch.localRepoCachePath !== undefined) {
      pairs.push(["localRepoCachePath", patch.localRepoCachePath])
    }
    if (pairs.length > 0) {
      await invoke("set_settings", { pairs })
    }
    return getSettings()
  }

  const state = loadFallbackState()
  state.config = {
    ...state.config,
    ...patch,
  }
  saveFallbackState(state)
  return { ...state.config, httpRedirectGrants: [] }
}
