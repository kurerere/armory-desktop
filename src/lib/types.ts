export type NavSection =
  | "packages"
  | "mirrors"
  | "devices"
  | "settings"

export type ThemePreference = "system" | "light" | "dark"

export type CredentialValidity = boolean | null

export type ArmoryLang = "zh" | "en"

export type InstallTaskStatus =
  | "queued"
  | "running"
  | "succeeded"
  | "already_installed"
  | "unconfirmed"
  | "cancelled"
  | "failed"

export interface RepoEntry {
  alias: string
  url: string
  current: boolean
  healthy: boolean | null
}

export interface RepoMutationRequest {
  alias: string
  url: string
  previous?: Pick<RepoEntry, "alias" | "url">
}

export interface PackageItem {
  namespace: string
  name: string
  version: string | null
  description: string
  labels: string[]
  userName: string
  publishedTime: string
  tags?: string[]
  installable?: boolean | null
}

export interface PackageTarget {
  readonly repoAlias: string
  readonly repoUrl: string
  readonly spec: string
}

export type OperationApprovalEvent =
  | { kind: "redirect"; id: string; mirror: string; destination: string; package: string; device: string | null }
  | {
      kind: "recordMismatch"
      id: string
      device: string
      package: string
      records: { directory: string; declared: string; paths: string[] }[]
    }
  | { kind: "upgradePlan"; id: string; device: string; actions: string[] }
  | { kind: "installDependencies"; id: string; device: string; packages: string[] }
  | { kind: "bootstrapTool"; id: string; device: string; command: string; package: string }
  | { kind: "bootstrapArchitecture"; id: string; device: string; package: string; architectures: string[] }
  | { kind: "keepNewerDependency"; id: string; device: string; current: string; target: string }
  | { kind: "upgrade"; id: string; device: string; current: string; target: string; isMain: boolean; dependents: string[] }
  | { kind: "overwrite"; id: string; device: string; package: string; paths: string[] }
  | { kind: "closed"; id: string }

export type OperationApprovalHandler = (event: OperationApprovalEvent) => void

export interface SearchPackagesParams {
  repoAlias?: string
  keyword?: string
  pageNum?: number
  pageSize?: number
}

export interface SearchResponse {
  repoAlias: string
  repoUrl: string
  keyword: string
  count: number
  pageNum: number
  pageSize: number
  packages: PackageItem[]
}

export interface AccountStatus {
  repoAlias: string
  repoUrl: string
  loggedIn: boolean
  username: string | null
  namespace: string | null
  email: string | null
  authMode: string | null
  valid: CredentialValidity
  checked: boolean
  identitySource: string | null
  verificationOrigin?: string
  errorCode?: string | null
  message?: string | null
}

export interface LoginRequest {
  repoAlias?: string
  approvedOrigin?: string
  username: string
  password: string
}

export interface SaveTokenRequest {
  alias: string
  token: string
}

export interface RemoteDevice {
  alias: string
  url: string
  platform: string | null
  arch: string | null
  active: boolean
  host?: string | null
  username?: string | null
  online?: boolean | null
}

export interface RemoteDeviceInput {
  alias: string
  url: string
  preservePassword: boolean
}

export interface InstalledPackage {
  namespace: string
  name: string
  version: string
  description?: string | null
}

export type UninstallPhase =
  | "read_inventory" | "check_script" | "check_dependents" | "prepare"
  | "remove" | "remove_registration" | "flush"
  | { registration_entries: { completed: number; total: number } }
export type RemovalReceipt =
  | { kind: "uninstalled" }
  | { kind: "dependents"; packages: string[] }
  | { kind: "dependencyCheckFailed"; reason: string }

export interface RemovalOutcome {
  completed: string[]
  stopped?: { package: string } & (
    | { kind: "notInstalled" | "missingScript" }
    | { kind: "dependents"; packages: string[] }
    | { kind: "dependencyCheckFailed"; reason: string }
    | { kind: "rejected" | "unconfirmed"; reason: string }
  )
}

export type TelnetProbeResult = "reachable" | "unreachable" | "unavailable" | "desktop-only"

export interface BatchInstallOptions {
  dryRun: boolean
  simulate: boolean
  reinstallSameVersion: boolean
  upgradeFrom?: string
  forceUpgrade?: boolean
  force?: boolean
  ignoreScripts?: boolean
  skipUnpack?: boolean
  platform?: string
  arch?: string
}

export interface BatchInstallRequest {
  fromLocal?: string
  packages: readonly PackageTarget[]
  devices: readonly Pick<RemoteDevice, "alias" | "url">[]
  options: BatchInstallOptions
}

export type InstallPhase =
  | "check_manifest"
  | "read_inventory"
  | "pre_check"
  | "connect_for_install"
  | "prepare_lock_directory"
  | "open_lock_session"
  | "lock"
  | "verify_lock_owner"
  | "recheck_inventory"
  | { read_records: { completed: number; total: number } }
  | "check_install_plan"
  | { inspect_paths: { completed: number; total: number } }
  | "dependencies"
  | "download"
  | "collect"
  | "pack"
  | "authorize"
  | "upload"
  | "prepare_upload"
  | { pack_files: { completed: number; total: number } }
  | { upload_files: { completed: number; total: number } }
  | { upload_archive: { completed: number; total: number } }
  | "prepare_hooks"
  | { backup_files: { completed: number; total: number } }
  | "pre_install"
  | "unpack"
  | "post_install"
  | "finalize"
  | "flush"
  | "cleanup"

export interface InstallTaskResult {
  phase?: InstallPhase | null
  repoAlias: string
  package: string
  device: string
  status: InstallTaskStatus
  message: string
  alreadyInstalled: boolean
  retainedFiles?: string[]
  upgradeWarnings?: string[]
  repoUrl: string
  simulated?: boolean
}

export type InstallUpdate = InstallTaskResult & { batchId: string; taskId: number; seq: number }

export type InstallCheck = Pick<InstallTaskResult, "repoAlias" | "repoUrl" | "package" | "device"> & (
  | { status: "ready"; platform: string; arch: string; alreadyInstalled: boolean; dependencies: string[] }
  | { status: "failed"; message: string }
  | { status: "preview" }
)

export interface BatchInstallSummary {
  batchId: string
  total: number
  succeeded: number
  alreadyInstalled: number
  failed: number
  unconfirmed: number
  cancelled: number
  simulated: number
  results: InstallTaskResult[]
}

export interface HttpRedirectGrant {
  mirror: string
  destination: string
}

export interface DesktopSettings {
  repoUse: string
  remoteUse: string
  localRepoCachePath: string
  lang: ArmoryLang
  configPath: string
  httpRedirectGrants: HttpRedirectGrant[]
}

export interface DesktopSettingsPatch {
  localRepoCachePath?: string
}
