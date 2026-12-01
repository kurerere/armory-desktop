import { Dynamic } from "@solidjs/web"
import { Button } from "@ui-sdk/solid/button"
import { Checkbox, CheckboxGroup, CheckboxIndicator } from "@ui-sdk/solid/checkbox"
import { Tabs, TabsPanel } from "@ui-sdk/solid/tabs"
import { Toggle } from "@ui-sdk/solid/toggle"
import { Tooltip, TooltipContent, TooltipTrigger } from "@ui-sdk/solid/tooltip"
import { For, Show, createEffect, createMemo, createSignal } from "solid-js"
import { formatPackageSpec, isInstallablePackage, isTauriRuntime } from "../lib/armory-api"
import type { PackageTarget, RepoEntry, SearchResponse } from "../lib/types"
import { AccountIcon, ClearIcon, CrossIcon, DownloadIcon, FilterIcon, InstallIcon, RefreshIcon, SpinnerIcon } from "../components/Icons"
import { PackageSearch } from "../components/PackageSearch"
import { IconAction } from "../components/IconAction"
import { RepoTabList } from "../components/RepoTabList"

const ROW_HEIGHT = 88
const ROW_GAP = 8
export const CATALOG_ROW_STRIDE = ROW_HEIGHT + ROW_GAP
const OVERSCAN = 4
const PREFETCH_DISTANCE = 2 * CATALOG_ROW_STRIDE

export interface PackagesViewProps {
  repos: RepoEntry[]
  activeRepoAlias: string
  searchResult: SearchResponse | null
  loading: boolean
  selectionChecking: boolean
  error: string
  keyword: string
  installableOnly: boolean
  onInstallableOnlyChange: (pressed: boolean) => void
  remaining: number
  loadingMore: boolean
  selectedPackages: readonly PackageTarget[]
  onSelectionChange: (packages: readonly PackageTarget[]) => void
  onSelectRepoTab: (alias: string) => void
  onSearch: (keyword: string) => void
  onLoadMore: () => void
  onRefresh: () => void
  onOpenInstall: (packages: readonly PackageTarget[], triggerEl?: HTMLElement | null, source?: "local" | Pick<PackageTarget, "repoAlias" | "repoUrl">) => void
  onDownload: (target: PackageTarget) => void
  isDownloading: (target: PackageTarget) => boolean
  onNavigateMirrors: () => void
}

function formatDateLabel(raw: string): string {
  if (!raw) return "—"
  const parsed = Date.parse(raw)
  if (Number.isNaN(parsed)) return raw
  const d = new Date(parsed)
  const y = d.getFullYear()
  const m = String(d.getMonth() + 1).padStart(2, "0")
  const day = String(d.getDate()).padStart(2, "0")
  return `${y}-${m}-${day}`
}

export function PackagesView(props: PackagesViewProps) {
  const catalogPage = createMemo(() => {
    const page = props.searchResult
    return page?.repoAlias === props.activeRepoAlias ? page : null
  })
  const packages = createMemo(() => {
    const rows = catalogPage()?.packages ?? []
    return props.installableOnly ? rows.filter(isInstallablePackage) : rows
  })
  const checkingHiddenRows = createMemo(() => props.installableOnly &&
    !packages().length && Boolean(catalogPage()?.packages.some((pkg) => pkg.version && pkg.installable === undefined)))

  const [scrollRegion, setScrollRegion] = createSignal<HTMLDivElement>()
  const [viewport, setViewport] = createSignal({ top: 0, height: 0 })
  const firstRow = (top: number) => Math.max(0, Math.floor(top / CATALOG_ROW_STRIDE) - OVERSCAN)
  const lastRow = (top: number, height: number) =>
    height > 0 ? Math.ceil((top + height) / CATALOG_ROW_STRIDE) + OVERSCAN : 16 + OVERSCAN
  const start = createMemo(() => Math.min(packages().length, firstRow(viewport().top)))
  const end = createMemo(() => Math.min(packages().length, lastRow(viewport().top, viewport().height)))

  createEffect(scrollRegion, (list) => {
    if (!list) return
    const workspace = list.closest<HTMLElement>(".workspace-scroll")
    const measure = () => {
      let top = list.scrollTop
      let height = list.clientHeight
      if (workspace && getComputedStyle(workspace).overflowY === "auto") {
        const clipTop = workspace.getBoundingClientRect().top + workspace.clientTop
        const listTop = list.getBoundingClientRect().top + list.clientTop
        top = Math.max(0, clipTop - listTop)
        height = Math.max(0, clipTop + workspace.clientHeight - Math.max(clipTop, listTop))
      }
      const row = list.ownerDocument.activeElement?.closest<HTMLElement>("[data-catalog-row]")
      if (row && list.contains(row)) {
        const index = Number(row.dataset.catalogRow)
        if (index < firstRow(top) || index >= lastRow(top, height)) list.focus({ preventScroll: true })
      }
      setViewport((before) => before.top === top && before.height === height ? before : { top, height })
    }
    const resize = new ResizeObserver(measure)
    resize.observe(list)
    if (workspace) {
      resize.observe(workspace)
      workspace.scrollTop = 0
      workspace.addEventListener("scroll", measure, { passive: true })
    }
    list.addEventListener("scroll", measure, { passive: true })
    measure()
    return () => {
      list.removeEventListener("scroll", measure)
      workspace?.removeEventListener("scroll", measure)
      resize.disconnect()
    }
  })

  createEffect(
    () => {
      const page = catalogPage()
      if (!page || !props.remaining || props.loading || props.loadingMore || props.error) return
      const count = packages().length
      if (!count) return checkingHiddenRows() ? undefined : page.pageNum
      const { top, height } = viewport()
      if (scrollRegion() && height > 0 && count * CATALOG_ROW_STRIDE - top - height <= PREFETCH_DISTANCE) return page.pageNum
    },
    (pageNum) => { if (pageNum !== undefined) props.onLoadMore() }
  )

  let filterButton: HTMLButtonElement | undefined

  function changeInstallabilityFilter(pressed: boolean) {
    const list = scrollRegion()
    if (list?.isConnected) {
      list.scrollTop = 0
      const workspace = list.closest<HTMLElement>(".workspace-scroll")
      if (workspace) workspace.scrollTop = 0
      setViewport((current) => ({ ...current, top: 0 }))
    }
    props.onInstallableOnlyChange(pressed)
  }

  const activeRepo = createMemo(
    () => props.repos.find((r) => r.alias === props.activeRepoAlias) ?? props.repos[0]
  )
  const activeAlias = createMemo(() => props.activeRepoAlias || props.repos[0]?.alias)

  function isFromActiveRepo(target: PackageTarget) {
    const repo = activeRepo()
    return repo != null && target.repoAlias === repo.alias && target.repoUrl === repo.url
  }

  const selectedSpecs = createMemo(() => props.selectedPackages.filter(isFromActiveRepo).map((item) => item.spec))

  function changeRepoSelection(specs: string[]) {
    const repo = activeRepo()
    if (!repo) return
    props.onSelectionChange([
      ...props.selectedPackages.filter((item) => !isFromActiveRepo(item)),
      ...specs.map((spec) => ({ repoAlias: repo.alias, repoUrl: repo.url, spec })),
    ])
  }

  function renderCatalogBody() {
    return (
      <div class="flex min-h-0 flex-1 flex-col gap-4"
        style={{ "--catalog-row-height": `${ROW_HEIGHT}px`, "--catalog-row-gap": `${ROW_GAP}px` }}>
        <div class="flex shrink-0 flex-wrap items-center gap-2.5">
          <div class="flex min-w-0 flex-[1_1_17rem] items-center gap-2">
            <PackageSearch keyword={props.keyword} names={packages().map((pkg) => pkg.name)} repo={activeRepo()}
              installableOnly={props.installableOnly} onSearch={props.onSearch} />
            <Tooltip>
              <TooltipTrigger class="icon-btn catalog-filter" aria-label="仅显示可安装" ref={(element) => { filterButton = element }}
                render={(attrs) => <Toggle {...attrs} pressed={props.installableOnly} onPressedChange={changeInstallabilityFilter} />}>
                <FilterIcon />
              </TooltipTrigger>
              <TooltipContent>{props.installableOnly ? "仅显示可安装（已开启）" : "仅显示可安装（已关闭）"}</TooltipContent>
            </Tooltip>
          </div>

          <Show when={isTauriRuntime()}>
            <Button class="action-btn" onClick={(event) => props.onOpenInstall([], event.currentTarget, "local")}>从本地安装</Button>
            <Show when={activeRepo()}>{(repo) => (
              <Button class="action-btn" onClick={(event) => props.onOpenInstall([], event.currentTarget, { repoAlias: repo().alias, repoUrl: repo().url })}>按包名安装</Button>
            )}</Show>
          </Show>

          <Show when={props.selectedPackages.length > 0}>
            <div class="flex items-center gap-2">
              <Button class="primary-btn tabular" disabled={props.selectionChecking}
                onClick={(event) => props.onOpenInstall(props.selectedPackages, event.currentTarget)}>
                <Show when={props.selectionChecking} fallback={<InstallIcon />}><SpinnerIcon /></Show>
                安装选中 ({props.selectedPackages.length})
              </Button>
              <IconAction label="清空选择" onClick={() => {
                filterButton?.focus()
                props.onSelectionChange([])
              }}>
                <ClearIcon />
              </IconAction>
            </div>
          </Show>
        </div>

        <Show when={props.error && !catalogPage()}>
          <div class="list-state flex shrink-0 items-center justify-between gap-3">
            <div class="flex min-w-0 items-center gap-2 text-[13px] text-[var(--status-red)]">
              <CrossIcon class="shrink-0" />
              <span class="truncate">{props.error}</span>
            </div>
            <Button class="action-btn shrink-0" onClick={props.onRefresh}>
              重试
            </Button>
          </div>
        </Show>

        <Show
          when={!props.loading && !checkingHiddenRows()}
          fallback={
            <div
              class="package-list-scroll min-h-0"
              aria-busy="true"
              aria-label="正在加载制品列表"
            >
              <For each={[1, 2, 3, 4]}>
                {() => (
                  <div class="list-card list-row catalog-row">
                    <div class="flex min-w-0 flex-1 flex-col gap-2">
                      <div class="skeleton-shimmer h-4 w-48 max-w-full" />
                      <div class="skeleton-shimmer h-3 w-72 max-w-full" />
                    </div>
                    <div class="skeleton-shimmer h-7 w-16" />
                  </div>
                )}
              </For>
            </div>
          }
        >
          <Show when={catalogPage() && !packages().length && !props.remaining && !props.error}>
            <div class="list-state flex flex-wrap items-center justify-between gap-3 py-6">
              <span role="status" class="min-w-0 break-words text-[13px] text-[var(--fg-secondary)]">
                {props.installableOnly && catalogPage()?.packages.length
                  ? "未找到可安装制品"
                  : props.keyword ? `未找到匹配 “${props.keyword}” 的制品` : "当前镜像源暂无制品"}
              </span>
              <Show when={props.installableOnly && catalogPage()?.packages.length} fallback={
                <Show when={props.keyword}>
                  <Button class="ghost-btn" onClick={() => props.onSearch("")}>清除搜索</Button>
                </Show>
              }>
                <Button class="ghost-btn" onClick={() => {
                  filterButton?.focus()
                  changeInstallabilityFilter(false)
                }}>显示全部制品</Button>
              </Show>
            </div>
          </Show>
          <Show when={catalogPage() && (packages().length > 0 || props.remaining > 0 || props.error)}>
            <CheckboxGroup
              class="flex min-h-0 flex-1 flex-col"
              value={selectedSpecs()}
              onValueChange={changeRepoSelection}
              aria-label="选择批量安装的软件包"
            >
              <div
                ref={setScrollRegion}
                class="package-list-scroll catalog-scroll min-h-0 flex-1"
                role="region"
                aria-label="制品列表"
                tabindex={0}
              >
                <div aria-hidden="true" style={{ height: `${start() * CATALOG_ROW_STRIDE}px` }} />
                <For each={packages().slice(start(), end())}>
                  {(pkg, index) => {
                    const page = props.searchResult
                    if (!page) return null
                    const spec = formatPackageSpec(pkg)
                    const target: PackageTarget = { repoAlias: page.repoAlias, repoUrl: page.repoUrl, spec }
                    const downloading = () => props.isDownloading(target)
                    const tags = () => (pkg.labels?.length ? pkg.labels : pkg.tags ?? []).slice(0, 3)
                    const selectable = () => isInstallablePackage(pkg)
                    const name = () => `${pkg.namespace ? `@${pkg.namespace}/` : ""}${pkg.name}`
                    return (
                      <div class="list-card list-row record-row catalog-row catalog-result" data-catalog-row={start() + index()}>
                        <Dynamic component={selectable() ? "label" : "div"} class="record-body catalog-body">
                          <Show when={selectable()}>
                            <Checkbox class="catalog-selection" value={spec} aria-label={`选择软件包 ${spec}`}>
                              <CheckboxIndicator />
                            </Checkbox>
                          </Show>

                          <span class="record-summary">
                            <span class="flex min-w-0 items-center gap-2">
                              <span class="mono truncate text-[14px] font-semibold" dir="rtl" title={name()}>
                                <bdi dir="ltr">{name()}</bdi>
                              </span>
                              <Show when={pkg.version}>
                                {(version) => (
                                  <span class="badge-pill tabular mono record-version" title={version()}>
                                    v{version()}
                                  </span>
                                )}
                              </Show>
                            </span>
                            <Show when={pkg.description}>
                              <span class="truncate text-[13px] text-[var(--fg-secondary)]" title={pkg.description}>{pkg.description}</span>
                            </Show>
                          </span>
                          <Show when={pkg.userName || pkg.publishedTime || tags().length}>
                            <span class="catalog-metadata">
                              <Show when={pkg.userName || pkg.publishedTime}>
                                <span class="catalog-byline">
                                  <Show when={pkg.userName}>
                                    <AccountIcon size={12} class="shrink-0" />
                                    <span class="truncate" title={pkg.userName}>{pkg.userName}</span>
                                  </Show>
                                  <Show when={pkg.publishedTime}>
                                    <span class="catalog-date tabular truncate" title={pkg.publishedTime}>{formatDateLabel(pkg.publishedTime)}</span>
                                  </Show>
                                </span>
                              </Show>
                              <Show when={tags().length}>
                                <span class="catalog-tags">
                                  <For each={tags()}>
                                    {(tag) => <span class="badge-pill truncate" title={tag}>{tag}</span>}
                                  </For>
                                </span>
                              </Show>
                            </span>
                          </Show>
                        </Dynamic>

                        <div class="record-actions">
                          <Show
                            when={selectable()}
                            fallback={
                              <Show when={pkg.version && pkg.installable === undefined} fallback={
                                <Show when={pkg.version && pkg.installable === false} fallback={
                                  <span class="text-[12px] text-[var(--ctl-fg)]">
                                    {!pkg.version ? "暂无版本" : "安装能力未知"}
                                  </span>
                                }>
                                  <IconAction label={`下载 ${spec}`} tip={downloading() ? "下载中…" : "下载到本地"}
                                    disabled={downloading()} onClick={() => props.onDownload(target)}>
                                    <Show when={downloading()} fallback={<DownloadIcon />}>
                                      <SpinnerIcon />
                                    </Show>
                                  </IconAction>
                                </Show>
                              }>
                                <span class="skeleton-shimmer h-7 w-8">
                                  <progress class="sr-only" aria-label={`正在查询 ${spec} 的安装能力`} />
                                </span>
                              </Show>
                            }
                          >
                            <IconAction
                              label={`安装 ${spec}`} tip="安装"
                              onClick={(event) => props.onOpenInstall([target], event.currentTarget)}
                            >
                              <InstallIcon />
                            </IconAction>
                          </Show>
                        </div>
                      </div>
                    )
                  }}
                </For>
                <div aria-hidden="true" style={{ height: `${(packages().length - end()) * CATALOG_ROW_STRIDE}px` }} />
                <Show when={props.loadingMore}>
                  <div class="catalog-tail" role="status" aria-label="正在加载更多制品">
                    <SpinnerIcon class="shrink-0" />
                    <span>加载中…</span>
                  </div>
                </Show>
                <Show when={props.error}>
                  <div class="catalog-tail">
                    <span role="alert">{props.error}</span>
                    <Button class="ghost-btn shrink-0" onClick={() => {
                      scrollRegion()?.focus({ preventScroll: true })
                      props.onLoadMore()
                    }}>重试加载</Button>
                  </div>
                </Show>
              </div>
            </CheckboxGroup>
          </Show>
        </Show>
      </div>
    )
  }

  return (
    <div class="flex h-full flex-col gap-5">
      <header class="flex shrink-0 items-center justify-between gap-3">
        <div class="flex min-w-0 flex-wrap items-baseline gap-x-3 gap-y-1">
          <h1 class="shrink-0 text-[20px] font-semibold tracking-tight text-[var(--fg)]">
            制品仓库
          </h1>
          <Show when={activeRepo()}>
            {(repo) => (
              <span class="mono truncate text-[12px] text-[var(--ctl-fg)]" title={repo().url}>
                {repo().url}
              </span>
            )}
          </Show>
        </div>

        <div class="flex items-center gap-2">
          <IconAction
            label="刷新"
            disabled={props.loading}
            onClick={props.onRefresh}
          >
            <RefreshIcon class={props.loading ? "animate-spin" : ""} />
          </IconAction>
        </div>
      </header>

      <Show
        when={props.repos.length > 0}
        fallback={
          <div class="list-state flex items-center justify-between gap-3">
            <span class="text-[13px] text-[var(--fg-secondary)]">
              当前没有可用的镜像源配置
            </span>
            <Button class="primary-btn" onClick={props.onNavigateMirrors}>
              配置镜像源
            </Button>
          </div>
        }
      >
        <Tabs
          class="flex min-h-0 flex-1 flex-col"
          value={activeAlias()}
          onValueChange={(next) => {
            if (next && next !== props.activeRepoAlias) {
              props.onSelectRepoTab(next)
            }
          }}
        >
          <RepoTabList repos={props.repos} activeAlias={activeAlias()} />

          <For each={props.repos}>
            {(repo) => (
              <TabsPanel value={repo.alias} class="flex min-h-0 flex-1 flex-col pt-4">
                <Show when={repo.alias === activeAlias()}>
                  {renderCatalogBody()}
                </Show>
              </TabsPanel>
            )}
          </For>
        </Tabs>
      </Show>
    </div>
  )
}
