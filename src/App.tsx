import { Match, Show, Switch, createEffect, createMemo, createSignal } from "solid-js"
import { useOperationApproval } from "./components/OperationApprovalDialog"
import { InstallDialog } from "./components/InstallDialog"
import { CheckIcon, ClearIcon, CrossIcon } from "./components/Icons"
import { Sidebar } from "./components/Sidebar"
import { WindowTitlebar } from "./components/WindowTitlebar"
import { UpgradePackageDialog } from "./components/UpgradePackageDialog"
import { createAppUpdater } from "./lib/app-updater"
import { createDeviceUpgrades } from "./lib/device-upgrades"
import {
  checkPackageInstallability,
  clearRemoteDeviceCache,
  downloadPackage,
  formatInstallIssues,
  formatPackageSpec,
  getSettings,
  listRemoteDevices,
  listRepos,
  removeRemoteDevice,
  removeRepo,
  revokeHttpRedirectGrant,
  searchPackages,
  setRemoteDevice,
  setRepo,
  saveSettings,
} from "./lib/armory-api"
import {
  applyThemePreference,
  initTheme,
  subscribeThemeStorage,
} from "./lib/theme"
import type {
  BatchInstallSummary,
  DesktopSettings,
  DesktopSettingsPatch,
  HttpRedirectGrant,
  NavSection,
  PackageTarget,
  RemoteDevice,
  RemoteDeviceInput,
  RepoEntry,
  RepoMutationRequest,
  SearchResponse,
  ThemePreference,
} from "./lib/types"
import { DevicesView } from "./views/DevicesView"
import { MirrorsView } from "./views/MirrorsView"
import { PackagesView } from "./views/PackagesView"
import { SettingsView } from "./views/SettingsView"

interface NoticeState {
  tone: "success" | "error" | "warning" | "neutral"
  message: string
}

function packageTargetKey(target: PackageTarget): string {
  return JSON.stringify([target.repoAlias, target.repoUrl, target.spec])
}

export function App() {
  const updater = createAppUpdater()
  const [activeSection, setActiveSection] = createSignal<NavSection>("packages")
  const [theme, setTheme] = createSignal<ThemePreference>("system")

  const [repos, setRepos] = createSignal<RepoEntry[]>([])
  const [loadingRepos, setLoadingRepos] = createSignal(false)
  const [activeRepoAlias, setActiveRepoAlias] = createSignal("")

  const [keyword, setKeyword] = createSignal("")
  const [installableOnly, setInstallableOnly] = createSignal(true)
  const [remainingPackages, setRemainingPackages] = createSignal(0)
  const [searchResult, setSearchResult] = createSignal<SearchResponse | null>(null)
  const [catalogLoading, setCatalogLoading] = createSignal<"initial" | "more" | null>(null)
  const [startBackgroundReads, setStartBackgroundReads] = createSignal(false)
  const [packagesError, setPackagesError] = createSignal("")
  const [selectedPackages, setSelectedPackages] = createSignal<readonly PackageTarget[]>([])
  const [downloads, setDownloads] = createSignal<ReadonlySet<string>>(new Set())
  const [pendingCatalogChecks, setPendingCatalogChecks] =
    createSignal<ReadonlyMap<string, number>>(new Map())
  const selectionChecking = createMemo(() =>
    selectedPackages().some((item) => pendingCatalogChecks().has(packageTargetKey(item)))
  )

  const [remotes, setRemotes] = createSignal<RemoteDevice[]>([])
  const [loadingRemotes, setLoadingRemotes] = createSignal(false)

  const [settings, setSettings] = createSignal<DesktopSettings | null>(null)
  const [settingsMutation, setSettingsMutation] = createSignal<"save" | "revoke" | null>(null)
  let settingsRevision = 0

  const [installOpen, setInstallOpen] = createSignal(false)
  const [installSource, setInstallSource] = createSignal<"local" | Pick<PackageTarget, "repoAlias" | "repoUrl">>()
  const [installQueue, setInstallQueue] = createSignal<readonly PackageTarget[]>([])
  const [installReturnFocus, setInstallReturnFocus] = createSignal<() => HTMLElement | null>()

  const [notice, setNotice] = createSignal<NoticeState | null>(null)
  let noticeTimer: number | undefined
  let searchSeq = 0

  function pushNotice(tone: NoticeState["tone"], message: string) {
    if (noticeTimer) {
      window.clearTimeout(noticeTimer)
    }
    setNotice({ tone, message })
    noticeTimer = window.setTimeout(() => {
      setNotice(null)
    }, 4200)
  }

  function handleThemeChange(next: ThemePreference) {
    setTheme(next)
    applyThemePreference(next)
  }

  function applyRepos(next: RepoEntry[], edit?: RepoMutationRequest) {
    const previous = repos()
    const viewed = previous.find((repo) => repo.alias === activeRepoAlias())
    const renamed = edit?.previous && edit.previous.alias !== edit.alias ? edit : undefined
    const nextViewedAlias = renamed?.previous?.alias === viewed?.alias ? renamed?.alias : viewed?.alias
    const nextViewed = next.find((repo) => repo.alias === nextViewedAlias) ?? next[0]
    setSelectedPackages((packages) =>
      packages
        .map((target) => renamed?.previous?.alias === target.repoAlias
          ? { ...target, repoAlias: renamed.alias }
          : target)
        .filter(({ repoAlias, repoUrl }) =>
          next.some((repo) => repo.alias === repoAlias && repo.url === repoUrl)
        )
    )
    setRepos(next)
    setActiveRepoAlias(nextViewed?.alias ?? "")
    if (!nextViewed) {
      setStartBackgroundReads(true)
      searchSeq += 1
      setSearchResult(null)
      setCatalogLoading(null)
      setRemainingPackages(0)
      setPackagesError("")
    } else if (nextViewed.alias !== viewed?.alias || nextViewed.url !== viewed.url) {
      void runPackageSearch(nextViewed.alias, keyword(), next)
    }
  }

  async function refreshReposList(): Promise<void> {
    setLoadingRepos(true)
    try {
      applyRepos(await listRepos())
    } catch (err) {
      pushNotice("error", err instanceof Error ? err.message : String(err))
    } finally {
      setLoadingRepos(false)
    }
  }

  async function refreshRemotesList() {
    setLoadingRemotes(true)
    try {
      const next = await listRemoteDevices()
      setRemotes(next)
    } catch (err) {
      pushNotice("error", err instanceof Error ? err.message : String(err))
    } finally {
      setLoadingRemotes(false)
    }
  }

  async function runPackageSearch(
    targetAlias = activeRepoAlias(),
    targetKeyword = keyword(),
    reposSnapshot = repos(),
    append = false
  ) {
    if (!targetAlias) return
    const previousPage = searchResult()
    if (append && (catalogLoading() || !previousPage || !remainingPackages())) return
    const targetPage = append && previousPage ? previousPage.pageNum + 1 : 1
    const seq = append ? searchSeq : ++searchSeq
    setCatalogLoading(append ? "more" : "initial")
    if (!append) {
      setSearchResult(null)
      setRemainingPackages(0)
    }
    setPackagesError("")
    try {
      const result = await searchPackages(
        {
          repoAlias: targetAlias,
          keyword: targetKeyword,
          pageNum: targetPage,
          pageSize: 16,
        },
        reposSnapshot
      )
      if (seq !== searchSeq) return
      const visible = append ? searchResult()?.packages ?? [] : []
      const seen = new Set(visible.map(formatPackageSpec))
      const added = result.packages.filter((pkg) => {
        const spec = formatPackageSpec(pkg)
        if (seen.has(spec)) return false
        seen.add(spec)
        return true
      })
      const candidates = added.map((item, index) => {
        const target = { repoAlias: targetAlias, repoUrl: result.repoUrl, spec: formatPackageSpec(item) }
        return { row: visible.length + index, target, key: packageTargetKey(target), installable: item.version ? item.installable : false }
      })
      const unresolved = candidates.filter((candidate) => candidate.installable == null)
      setPendingCatalogChecks((previous) => {
        const next = new Map(previous)
        for (const candidate of candidates) {
          if (candidate.installable == null) next.set(candidate.key, seq)
          else next.delete(candidate.key)
        }
        return next
      })
      const disallowed = new Set(candidates.filter((item) => item.installable === false).map((item) => item.key))
      if (disallowed.size > 0) {
        setSelectedPackages((items) => items.filter((item) => !disallowed.has(packageTargetKey(item))))
      }
      setSearchResult({ ...result, packages: visible.concat(added.map((item) =>
        item.installable === null ? { ...item, installable: undefined } : item
      )) })
      setRemainingPackages(result.packages.length ? Math.max(0, result.count - result.pageNum * result.pageSize) : 0)
      setCatalogLoading(null)
      setStartBackgroundReads(true)
      if (unresolved.length === 0) return

      function settle(index: number, installable: boolean | null) {
        const candidate = unresolved[index]
        if (!candidate || pendingCatalogChecks().get(candidate.key) !== seq) return
        if (installable !== true) {
          setSelectedPackages((items) => items.filter((item) => packageTargetKey(item) !== candidate.key))
        }
        setPendingCatalogChecks((previous) => {
          const next = new Map(previous)
          next.delete(candidate.key)
          return next
        })
        if (seq !== searchSeq) return
        setSearchResult((page) => {
          if (!page) return page
          const packages = [...page.packages]
          packages[candidate.row] = { ...packages[candidate.row]!, installable }
          return { ...page, packages }
        })
      }

      let flags: (boolean | null)[] = []
      try {
        flags = await checkPackageInstallability(unresolved.map(({ target }) => target), settle)
      } catch (err) {
        if (seq === searchSeq) {
          pushNotice("warning", err instanceof Error ? err.message : String(err))
        }
      }
      unresolved.forEach((_, index) => settle(index, flags[index] ?? null))
    } catch (err) {
      if (seq !== searchSeq) return
      const message = err instanceof Error ? err.message : String(err)
      setPackagesError(message)
      setCatalogLoading(null)
      setStartBackgroundReads(true)
    }
  }

  createEffect(
    () => undefined,
    () => {
      const initialTheme = initTheme()
      setTheme(initialTheme)
      const unsubscribeTheme = subscribeThemeStorage(setTheme)

      let mounted = true
      void listRepos(false).then((repoList) => {
        if (mounted) applyRepos(repoList)
      }).catch((err) => {
        if (mounted) {
          pushNotice("error", String(err))
          setStartBackgroundReads(true)
        }
      })

      return () => {
        mounted = false
        unsubscribeTheme()
        if (noticeTimer) window.clearTimeout(noticeTimer)
      }
    }
  )

  createEffect(startBackgroundReads, (ready) => {
    if (!ready) return
    let mounted = true
    void listRemoteDevices().then((items) => { if (mounted) setRemotes(items) })
      .catch((err) => { if (mounted) pushNotice("error", String(err)) })
    return () => { mounted = false }
  })

  createEffect(activeSection, (section) => {
    if (section !== "settings") return
    let current = true
    const revision = settingsRevision
    setSettings(null)
    void getSettings().then((cfg) => {
      if (current && revision === settingsRevision) setSettings(cfg)
    }).catch((err) => {
      if (current && revision === settingsRevision) pushNotice("error", String(err))
    })
    return () => { current = false }
  })

  function handleSelectSection(section: NavSection) {
    if (updater?.state().kind === "installing") return
    if (section !== "packages") setStartBackgroundReads(true)
    setActiveSection(section)
    if (section === "mirrors" && repos().some((repo) => repo.healthy == null)) {
      void refreshReposList()
    }
  }

  async function handleSelectRepoTab(alias: string) {
    setActiveRepoAlias(alias)
    await runPackageSearch(alias, keyword())
  }

  async function handleSearch(nextKeyword: string) {
    setKeyword(nextKeyword)
    await runPackageSearch(activeRepoAlias(), nextKeyword)
  }

  function handleOpenInstall(
    packages: readonly PackageTarget[],
    triggerEl?: HTMLElement | null,
    source?: "local" | Pick<PackageTarget, "repoAlias" | "repoUrl">,
  ) {
    if (packages.some((item) => pendingCatalogChecks().has(packageTargetKey(item)))) return
    const trigger = triggerEl ?? (document.activeElement as HTMLElement | null)
    const list = trigger?.closest<HTMLElement>(".catalog-scroll")
    setInstallReturnFocus(() => () => trigger?.isConnected ? trigger : list?.isConnected ? list : null)
    setInstallQueue(packages)
    setInstallSource(source)
    setInstallOpen(true)
  }

  const approval = useOperationApproval((reason) => pushNotice("error", reason))
  const upgrades = createDeviceUpgrades(approval.onEvent, (device, target) =>
    remotes().some((r) => r.alias === device.alias && r.url === device.url)
    && repos().some((r) => r.alias === target.repoAlias && r.url === target.repoUrl))

  async function handleDownload(target: PackageTarget) {
    const key = packageTargetKey(target)
    if (downloads().has(key)) return
    setDownloads((active) => new Set(active).add(key))
    try {
      const directory = await downloadPackage(target, approval.onEvent)
      pushNotice("success", `已下载至 ${directory}`)
    } catch (err) {
      pushNotice("error", err instanceof Error ? err.message : String(err))
    } finally {
      setDownloads((active) => {
        const next = new Set(active)
        next.delete(key)
        return next
      })
    }
  }

  function handleInstallCompleted(summary: BatchInstallSummary) {
    const tone =
      summary.failed > 0 && summary.succeeded === 0 && summary.alreadyInstalled === 0
        ? "error"
        : summary.failed > 0 || summary.unconfirmed > 0
          ? "warning"
          : summary.cancelled > 0 ? "neutral" : "success"
    const issues = formatInstallIssues(summary)
    pushNotice(tone, issues || (summary.simulated > 0 ? "预览完成" : "安装任务完成"))
  }

  async function handleSaveRepo(input: RepoMutationRequest) {
    applyRepos(await setRepo(input), input)
    pushNotice("success", `已保存镜像源 ${input.alias}`)
  }

  async function handleRemoveRepo(alias: string) {
    try {
      applyRepos(await removeRepo(alias))
      pushNotice("success", `已删除镜像源 ${alias}`)
    } catch (err) {
      pushNotice("error", err instanceof Error ? err.message : String(err))
    }
  }

  async function handleSaveRemote(input: RemoteDeviceInput) {
    const next = await setRemoteDevice(input)
    setRemotes(next)
    pushNotice("success", `已保存设备 ${input.alias}`)
  }

  async function handleRemoveRemote(alias: string) {
    const next = await removeRemoteDevice(alias)
    setRemotes(next)
    pushNotice("success", `已移除设备 ${alias}`)
  }

  async function handleClearRemoteCache(alias: string) {
    await clearRemoteDeviceCache(alias)
    await refreshRemotesList()
    pushNotice("success", `已清理设备 ${alias} 平台缓存`)
  }

  async function mutateSettings(
    kind: "save" | "revoke",
    update: () => Promise<DesktopSettings>,
    message: string,
  ) {
    if (settingsMutation() || !settings()) return
    setSettingsMutation(kind)
    try {
      const updated = await update()
      settingsRevision++
      setSettings(updated)
      pushNotice("success", message)
    } catch (err) {
      pushNotice("error", err instanceof Error ? err.message : String(err))
    } finally {
      setSettingsMutation(null)
    }
  }

  return (
    <div class="app-shell">
      <WindowTitlebar onError={(message) => pushNotice("error", message)} />
      <Sidebar
        activeSection={activeSection()}
        onSelectSection={handleSelectSection}
      />

      <main class="app-main">
        <div class="workspace-scroll" data-section={activeSection()}>
          <div class="workspace-inner">
            <Switch>
              <Match when={activeSection() === "packages"}>
                <PackagesView
                  repos={repos()}
                  activeRepoAlias={activeRepoAlias()}
                  searchResult={searchResult()}
                  loading={catalogLoading() === "initial"}
                  loadingMore={catalogLoading() === "more"}
                  remaining={remainingPackages()}
                  selectionChecking={selectionChecking()}
                  error={packagesError()}
                  keyword={keyword()}
                  installableOnly={installableOnly()}
                  onInstallableOnlyChange={setInstallableOnly}
                  selectedPackages={selectedPackages()}
                  onSelectionChange={setSelectedPackages}
                  onSelectRepoTab={(alias) => void handleSelectRepoTab(alias)}
                  onSearch={(kw) => void handleSearch(kw)}
                  onLoadMore={() => void runPackageSearch(activeRepoAlias(), keyword(), repos(), true)}
                  onRefresh={() => void runPackageSearch()}
                  onOpenInstall={handleOpenInstall}
                  onDownload={(target) => void handleDownload(target)}
                  isDownloading={(target) => downloads().has(packageTargetKey(target))}
                  onNavigateMirrors={() => handleSelectSection("mirrors")}
                />
              </Match>

              <Match when={activeSection() === "mirrors"}>
                <MirrorsView
                  repos={repos()}
                  loading={loadingRepos()}
                  onRefresh={() => void refreshReposList()}
                  onSaveRepo={handleSaveRepo}
                  onRemoveRepo={handleRemoveRepo}
                  onCredentialsChange={(alias) => {
                    if (alias === activeRepoAlias()) void runPackageSearch(alias)
                  }}
                />
              </Match>

              <Match when={activeSection() === "devices"}>
                <DevicesView
                  upgrades={upgrades}
                  repos={repos()}
                  catalog={searchResult()}
                  remotes={remotes()}
                  loading={loadingRemotes()}
                  onRefresh={() => void refreshRemotesList()}
                  onSaveRemote={handleSaveRemote}
                  onRemoveRemote={handleRemoveRemote}
                  onClearCache={handleClearRemoteCache}
                />
              </Match>

              <Match when={activeSection() === "settings"}>
                <SettingsView
                  settings={settings()}
                  theme={theme()}
                  pendingMutation={settingsMutation()}
                  onSaveSettings={(patch: DesktopSettingsPatch) => mutateSettings("save", () => saveSettings(patch), "已保存设置")}
                  onRevokeGrant={(grant: HttpRedirectGrant) => mutateSettings("revoke", () => revokeHttpRedirectGrant(grant), "已撤销 HTTP 取件授权")}
                  onThemeChange={handleThemeChange}
                  updater={updater}
                />
              </Match>
            </Switch>
          </div>
        </div>

        <Show when={notice()}>
          {(current) => (
            <div
              class="status-pill"
              data-tone={current().tone}
              role="status"
              aria-live="polite"
            >
              <Show when={current().tone === "success"}>
                <CheckIcon size={13} class="text-[var(--status-green)]" />
              </Show>
              <Show when={current().tone === "error"}>
                <CrossIcon size={13} class="text-[var(--status-red)]" />
              </Show>
              <span>{current().message}</span>
              <button
                type="button"
                class="rounded p-0.5 text-[var(--ctl-fg)] hover:text-[var(--fg)]"
                aria-label="关闭通知"
                onClick={() => setNotice(null)}
              >
                <ClearIcon size={11} />
              </button>
            </div>
          )}
        </Show>

        <InstallDialog
          open={installOpen()}
          onOpenChange={setInstallOpen}
          packages={installQueue()}
          source={installSource()}
          remotes={remotes()}
          onOpenDevicesConfig={() => handleSelectSection("devices")}
          onInstallCompleted={handleInstallCompleted}
          onApproval={approval.onEvent}
          approvalDialog={installOpen() ? approval.dialog : undefined}
          returnFocusTo={installReturnFocus()}
        />
        <Show when={!installOpen()}>{approval.dialog()}</Show>
        <UpgradePackageDialog upgrades={upgrades} />
      </main>
    </div>
  )
}
