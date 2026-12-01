import {
  AlertDialog, AlertDialogBackdrop, AlertDialogClose, AlertDialogContent,
  AlertDialogDescription, AlertDialogTitle,
} from "@ui-sdk/solid/alert-dialog"
import { Button } from "@ui-sdk/solid/button"
import { Checkbox, CheckboxIndicator } from "@ui-sdk/solid/checkbox"
import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from "@ui-sdk/solid/collapsible"
import { For, Show, createEffect, createMemo, createSignal, onCleanup } from "solid-js"
import { formatPackageSpec, uninstallPackage, uninstallPackageSelection } from "../lib/armory-api"
import { withoutRemovedPackages, type DevicePackageQueries } from "../lib/device-package-queries"
import type { InstalledPackage, RemoteDevice, RemovalOutcome, RemovalReceipt, UninstallPhase } from "../lib/types"
import { IconAction } from "./IconAction"
import { TrashIcon } from "./Icons"
import { useOperationApproval } from "./OperationApprovalDialog"

type Inventory =
  | { status: "loading" }
  | { status: "failed"; message: string }
  | { status: "ready"; items: InstalledPackage[] }

type DependencyWarning = Exclude<RemovalReceipt, { kind: "uninstalled" }>
type DevicePackagesProps = { device: RemoteDevice; queries: DevicePackageQueries }
type RemovalPlan = {
  device: RemoteDevice
  inventoryDevice: RemoteDevice
  queries: DevicePackageQueries
  items: InstalledPackage[]
  batch: boolean
}
type Removal =
  | { status: "ready" }
  | { status: "running"; phase: UninstallPhase | "waiting" }
  | { status: "blocked"; warning: DependencyWarning }
  | { status: "failed" | "unconfirmed" | "paused" }
  | { status: "done" }

const uninstallStatus: Record<Extract<UninstallPhase, string> | "waiting", string> = {
  waiting: "正在连接设备…",
  read_inventory: "[1/7] 读取设备清单",
  check_script: "[2/7] 校验卸载脚本",
  check_dependents: "[3/7] 核对依赖",
  prepare: "[4/7] 准备卸载",
  remove: "[5/7] 运行卸载脚本",
  remove_registration: "[6/7] 清理安装记录",
  flush: "[7/7] 刷盘",
}

function groupPackages(items: InstalledPackage[]) {
  const groups = new Map<string, Map<string, InstalledPackage[]>>()
  for (const item of items) {
    const namespace = item.namespace || "global"
    let packages = groups.get(namespace)
    if (!packages) groups.set(namespace, packages = new Map())
    let versions = packages.get(item.name)
    if (!versions) packages.set(item.name, versions = [])
    versions.push(item)
  }
  return [...groups].map(([namespace, packages]) => ({ namespace, packages: [...packages] }))
}

function BranchArrow() {
  return <svg aria-hidden="true" class="device-chevron" width="14" height="14" viewBox="0 0 16 16" fill="none">
    <path d="m6 4 4 4-4 4" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" />
  </svg>
}

export function DevicePackages(props: DevicePackagesProps) {
  return <Show when={JSON.stringify([props.device.alias, props.device.url])} keyed>
    {(_identity) => <DeviceInventory device={props.device} queries={props.queries} />}
  </Show>
}

function DeviceInventory(props: DevicePackagesProps) {
  const [inventory, setInventory] = createSignal<Inventory>({ status: "loading" })
  const inventoryStatus = createMemo(() => inventory().status)
  const groups = createMemo(() => {
    const state = inventory()
    return state.status === "ready" ? groupPackages(state.items) : []
  })
  const [revision, refresh] = createSignal(0)
  const [checked, setChecked] = createSignal(new Set<string>())
  const installed = createMemo(() => {
    const state = inventory()
    return new Map(state.status === "ready" ? state.items.map((pkg) => [formatPackageSpec(pkg), pkg] as const) : [])
  })
  const selectedItems = createMemo(() => [...checked()].flatMap((spec) => {
    const pkg = installed().get(spec)
    return pkg?.version ? [pkg] : []
  }))
  const [plan, setPlan] = createSignal<RemovalPlan | null>(null)
  const [index, setIndex] = createSignal(0)
  const [skipped, setSkipped] = createSignal(new Set<number>())
  const selected = () => plan()?.items[index()]
  const [removal, setRemoval] = createSignal<Removal>({ status: "ready" })
  const [removeError, setRemoveError] = createSignal("")
  const [ignoreScripts, setIgnoreScripts] = createSignal(false)
  const [forceRemove, setForceRemove] = createSignal(false)
  const approval = useOperationApproval(setRemoveError)
  const removing = () => removal().status === "running"
  const optionsLocked = () => removing() || Boolean(plan()?.batch && removal().status !== "ready")
  const warning = () => {
    const state = removal()
    return state.status === "blocked" ? state.warning : null
  }
  const spec = () => {
    const pkg = selected()
    return pkg ? formatPackageSpec(pkg) : ""
  }
  const progressText = () => {
    const state = removal()
    if (state.status !== "running") return ""
    const phase = uninstallStatus[typeof state.phase === "string" ? state.phase : "remove_registration"]
    return plan()?.batch ? `${spec()} · ${phase}` : phase
  }
  const progressEntries = () => {
    const state = removal()
    if (state.status !== "running" || typeof state.phase === "string") return ""
    const { completed, total } = state.phase.registration_entries
    return `${completed}/${total} 项`
  }
  function itemStatus(position: number) {
    if (skipped().has(position)) return "已跳过"
    if (position !== index()) return position < index() ? "已卸载" : "待卸载"
    if (removing()) return "卸载中"
    if (removal().status === "failed") return "卸载失败"
    if (removal().status === "unconfirmed") return "结果未确认"
    return warning() ? "等待确认" : "待卸载"
  }

  const pending = new Map<Element, () => void>()
  const observer = typeof IntersectionObserver === "undefined" ? null : new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue
      pending.get(entry.target)?.()
      pending.delete(entry.target)
      observer?.unobserve(entry.target)
    }
  }, { rootMargin: "160px 0px" })
  onCleanup(() => observer?.disconnect())

  createEffect(() => ({ device: props.device, queries: props.queries, revision: revision() }), (query) => {
    let current = true
    setInventory({ status: "loading" })
    void query.queries.inventory(query.device).then((items) => {
      if (current) setInventory({ status: "ready", items })
    }).catch((reason: unknown) => {
      if (current) setInventory({ status: "failed", message: errorMessage(reason) })
    })
    return () => { current = false }
  })

  let inventoryStart: HTMLDivElement | undefined
  let removeTrigger: HTMLElement | undefined
  let disposed = false
  let inFlight = false
  onCleanup(() => { disposed = true })
  function openRemoval(items: InstalledPackage[], trigger: HTMLElement, batch = false) {
    if (!items.length || inFlight) return
    removeTrigger = trigger
    setRemoveError("")
    setRemoval({ status: "ready" })
    setForceRemove(false)
    setIgnoreScripts(false)
    setIndex(0)
    setSkipped(new Set<number>())
    setPlan({
      device: { ...props.device }, inventoryDevice: props.device, queries: props.queries,
      items: items.map((pkg) => ({ ...pkg })), batch,
    })
  }

  function isCurrent(run: RemovalPlan) {
    return !disposed && plan() === run && props.device.alias === run.device.alias && props.device.url === run.device.url
  }

  function applyCompleted(run: RemovalPlan, completed: string[]) {
    if (!completed.length) return
    const removed = new Set(completed)
    if (run.inventoryDevice.alias === run.device.alias && run.inventoryDevice.url === run.device.url) {
      run.queries.applyRemoval(run.inventoryDevice, removed)
    }
    if (!isCurrent(run)) return
    if (props.device !== run.inventoryDevice || props.queries !== run.queries) props.queries.applyRemoval(props.device, removed)
    setInventory((state) => state.status === "ready"
      ? { status: "ready", items: withoutRemovedPackages(state.items, removed) }
      : state)
    setChecked((prev) => new Set([...prev].filter((spec) => !removed.has(spec))))
  }

  async function removeItem(run: RemovalPlan, pkg: InstalledPackage, options: { force: boolean; ignoreScripts: boolean },
    onProgress: (phase: UninstallPhase) => void): Promise<RemovalOutcome> {
    if (run.batch || !pkg.version || options.ignoreScripts) {
      return uninstallPackageSelection(run.device, pkg, options, approval.onEvent, onProgress)
    }
    const result = await uninstallPackage(run.device, pkg, options.force, approval.onEvent, onProgress)
    const spec = formatPackageSpec(pkg)
    return result.kind === "uninstalled" ? { completed: [spec] } : { completed: [], stopped: { ...result, package: spec } }
  }

  async function confirmRemove(decision: "confirm" | "force" | "skip" = "confirm") {
    const run = plan()
    if (!run || !isCurrent(run) || inFlight) return
    let start = index()
    const force = forceRemove()
    const skipScripts = ignoreScripts()
    let blocked = warning()
    if (decision === "skip") {
      if (!run.batch || !blocked) return
      const skippedSpec = formatPackageSpec(run.items[start])
      setSkipped((previous) => new Set(previous).add(start))
      setChecked((previous) => {
        const next = new Set(previous)
        next.delete(skippedSpec)
        return next
      })
      start++
      blocked = null
    }
    inFlight = true
    setRemoveError("")
    try {
      for (let i = start; i < run.items.length; i++) {
        if (!isCurrent(run)) return
        setIndex(i)
        setRemoval({ status: "running", phase: "waiting" })
        let active = true
        try {
          const options = { force: force || (decision === "force" && i === start), ignoreScripts: skipScripts }
          const { completed, stopped } = await removeItem(run, run.items[i], options, (phase) => {
            if (active && isCurrent(run)) setRemoval({ status: "running", phase })
          })
          applyCompleted(run, completed)
          if (!isCurrent(run)) return
          if (stopped) {
            if (stopped.kind === "dependents" || stopped.kind === "dependencyCheckFailed") {
              setRemoval({ status: "blocked", warning: stopped })
              return
            }
            const reason = "reason" in stopped ? stopped.reason : stopped.kind === "missingScript" ? "缺少卸载脚本" : "设备不再包含所选版本"
            setRemoveError(`${completed.length ? `已卸载 ${completed.join("、")}。` : ""}${stopped.package}：${reason}`)
            if (run.batch && completed.includes(formatPackageSpec(run.items[i]))) {
              setIndex(i + 1)
              setRemoval({ status: "paused" })
            } else {
              setRemoval({ status: stopped.kind === "unconfirmed" ? "unconfirmed" : "failed" })
            }
            return
          }
          blocked = null
        } finally {
          active = false
        }
      }
      setRemoval({ status: "done" })
      setPlan(null)
    } catch (reason) {
      if (!isCurrent(run)) return
      setRemoveError(errorMessage(reason))
      setRemoval(blocked ? { status: "blocked", warning: blocked } : { status: "failed" })
    } finally {
      inFlight = false
    }
  }

  const branchState = new Map<string, boolean>()
  function VersionRow(row: { pkg: InstalledPackage; nested?: true }) {
    const rowSpec = () => formatPackageSpec(row.pkg)
    const [description, setDescription] = createSignal(row.pkg.description ?? undefined)
    let observed: Element | undefined
    onCleanup(() => {
      if (observed) {
        pending.delete(observed)
        observer?.unobserve(observed)
      }
    })
    function loadDescription(el: Element) {
      if (description()) return
      const load = () => { void props.queries.description(row.pkg).then(setDescription) }
      if (!observer) { load(); return }
      observed = el
      pending.set(el, load)
      observer.observe(el)
    }
    return (
      <li class={row.nested ? "record-row package-tree-leaf" : "list-card record-row package-tree-leaf"} ref={loadDescription}>
        <label class="inventory-label">
          <Show when={row.pkg.version}>
            <Checkbox aria-label={`选择 ${rowSpec()}`} checked={checked().has(rowSpec())}
              onCheckedChange={(value) => {
                const spec = rowSpec()
                setChecked((prev) => {
                  const next = new Set(prev)
                  if (value === true) next.add(spec)
                  else next.delete(spec)
                  return next
                })
              }}><CheckboxIndicator /></Checkbox>
          </Show>
          <span class="record-summary">
            <span class="flex min-w-0 items-center gap-2 mono" translate="no">
              <span class="truncate font-semibold" title={rowSpec()}>{row.nested ? `v${row.pkg.version}` : row.pkg.name}</span>
              <Show when={!row.nested && row.pkg.version}>
                <span class="badge-pill record-version tabular" title={row.pkg.version}>v{row.pkg.version}</span>
              </Show>
            </span>
            <Show when={description()?.trim()} fallback={
              <Show when={description() === undefined}><span aria-hidden="true" class="skeleton-shimmer block h-2 w-24 max-w-full" /></Show>
            }>
              {(text) => <span class="truncate text-[13px] text-[var(--fg-secondary)]" title={text()}>{text()}</span>}
            </Show>
          </span>
        </label>
        <div class="record-actions">
          <IconAction label={`从 ${props.device.alias} 卸载 ${rowSpec()}`} tip="卸载" destructive
            onClick={(event) => openRemoval([row.pkg], event.currentTarget)}>
            <TrashIcon />
          </IconAction>
        </div>
      </li>
    )
  }

  function renderInventory() {
    const status = inventoryStatus()
    if (status === "loading") return (
      <div class="px-4 py-3" role="status" aria-label={`正在读取 ${props.device.alias} 的已安装软件包`}>
        <div class="skeleton-shimmer mb-2 h-3 w-36" /><div class="skeleton-shimmer h-3 w-52 max-w-full" />
      </div>
    )
    if (status === "failed") {
      const state = inventory()
      if (state.status !== "failed") return null
      return (
        <div class="flex items-center justify-between gap-3 px-4 py-2 text-[12px]">
          <span role="alert" class="break-words text-[var(--status-red)]">{state.message}</span>
          <Button class="ghost-btn shrink-0" onClick={() => refresh((n) => n + 1)}>重试</Button>
        </div>
      )
    }
    return (
      <Show when={groups().length > 0} fallback={<div class="px-4 py-3 text-[12px] text-[var(--ctl-fg)]">暂无已安装软件包</div>}>
      <Show when={selectedItems().length}>
        <div class="flex justify-end px-3 pt-2">
          <Button class="ghost-btn" onClick={(event) => openRemoval(selectedItems(), event.currentTarget, true)}>
            卸载所选（{selectedItems().length}）
          </Button>
        </div>
      </Show>
      <ul class="package-tree" aria-label={`${props.device.alias} 软件包清单`}>
        <For each={groups()} keyed={(group) => group.namespace}>{(group) => {
          const namespace = group().namespace
          const ns = namespace === "global" ? "全局" : `@${namespace}`
          return (
            <li>
              <Collapsible aria-label={`命名空间 ${ns}`} defaultOpen={branchState.get(ns) ?? true}
                onOpenChange={(open) => branchState.set(ns, open)}>
                <CollapsibleTrigger class="package-tree-branch package-tree-namespace">
                  <BranchArrow /><span class="mono truncate" translate="no">{ns}</span>
                </CollapsibleTrigger>
                <CollapsiblePanel>
                  <ul class="record-list" aria-label={`${ns} 软件包`}>
                    <For each={group().packages} keyed={([name]) => name}>{(pack) => {
                      const name = pack()[0]
                      const versions = () => pack()[1]
                      const id = namespace === "global" ? name : `@${namespace}/${name}`
                      return (
                        <Show when={versions().length > 1} fallback={
                          <Show when={versions()[0]} keyed>{(pkg) => <VersionRow pkg={pkg} />}</Show>
                        }>
                        <li class="list-card">
                          <Collapsible aria-label={`软件包 ${id}`} defaultOpen={branchState.get(id) ?? false}
                            onOpenChange={(open) => branchState.set(id, open)}>
                            <div class="record-row">
                              <CollapsibleTrigger aria-label={`软件包 ${id}`} aria-description={`${versions().length} 个已安装版本`}
                                class="inventory-label package-tree-branch">
                                <BranchArrow />
                                <span class="record-summary">
                                  <span class="mono truncate font-semibold" translate="no" title={name}>{name}</span>
                                  <span class="text-[12px] text-[var(--ctl-fg)]">{versions().length} 个版本</span>
                                </span>
                              </CollapsibleTrigger>
                              <div class="record-actions">
                                <IconAction label={`从 ${props.device.alias} 卸载 ${id} 的全部版本`} tip="卸载全部版本" destructive
                                  onClick={(event) => openRemoval([{ ...versions()[0], version: "" }], event.currentTarget)}><TrashIcon /></IconAction>
                              </div>
                            </div>
                            <CollapsiblePanel>
                              <ul class="package-versions" aria-label={`${id} 已安装版本`}>
                                <For each={versions()}>{(pkg) => <VersionRow pkg={pkg} nested />}</For>
                              </ul>
                            </CollapsiblePanel>
                          </Collapsible>
                        </li>
                        </Show>
                      )
                    }}</For>
                  </ul>
                </CollapsiblePanel>
              </Collapsible>
            </li>
          )
        }}</For>
      </ul>
      </Show>
    )
  }

  return (
    <div class="device-inventory" ref={inventoryStart} tabindex={-1}>
      {renderInventory()}
      <AlertDialog open={Boolean(plan())} onOpenChange={(open) => { if (!open && !inFlight) setPlan(null) }}>
        <AlertDialogBackdrop />
        <AlertDialogContent class="modal-panel"
          finalFocus={() => removal().status !== "done" && removeTrigger?.isConnected ? removeTrigger : inventoryStart ?? null}>
          <div class="modal-header"><AlertDialogTitle>卸载软件包</AlertDialogTitle></div>
          <div class="modal-body">
            <Show when={plan()?.batch} fallback={
              <AlertDialogDescription class="break-words"><code class="mono">{spec()}</code><Show when={selected() && !selected()?.version}>（全部版本）</Show> · {plan()?.device.alias}</AlertDialogDescription>
            }>
              <AlertDialogDescription>设备：{plan()?.device.alias}</AlertDialogDescription>
              <ol aria-label="所选卸载版本" class="mt-2 space-y-1.5 text-[13px]">
                <For each={plan()?.items}>{(pkg, pos) => (
                  <li class="flex items-baseline justify-between gap-2">
                    <code class="mono break-all">{formatPackageSpec(pkg)}</code>
                    <span class="shrink-0 text-[var(--fg-secondary)]">{itemStatus(pos())}</span>
                  </li>
                )}</For>
              </ol>
            </Show>
            <Show when={warning()} fallback={<p class="mt-2 text-[13px] text-[var(--fg-secondary)]">卸载脚本也可能删除其他包共用的文件。</p>}>
              {(issue) => {
                const checked = issue()
                return checked.kind === "dependents" ? (
                  <div class="mt-2 text-[13px] text-[var(--fg-secondary)]">
                    <p>以下软件包仍依赖此版本。卸载后可能无法运行。</p>
                    <ul aria-label="依赖此版本的软件包" class="list-disc ps-5"><For each={checked.packages}>{(pkg) => <li class="mono break-all">{pkg}</li>}</For></ul>
                  </div>
                ) : <p class="mt-2 text-[13px] text-[var(--fg-secondary)]">无法核对依赖。<span class="break-words">{checked.reason}</span></p>
              }}
            </Show>
            <details class="mt-2 text-[12.5px] text-[var(--fg-secondary)]">
              <summary class="cursor-pointer">卸载选项</summary>
              <div class="flex flex-wrap gap-x-4">
                <label class="inline-flex min-h-11 cursor-pointer items-center gap-2">
                  <Checkbox aria-label="跳过卸载前后钩子" disabled={optionsLocked()} checked={ignoreScripts()} onCheckedChange={(value) => setIgnoreScripts(value === true)}><CheckboxIndicator /></Checkbox>
                  <span>跳过卸载前后钩子</span>
                </label>
                <label class="inline-flex min-h-11 cursor-pointer items-center gap-2">
                  <Checkbox aria-label="强制卸载" disabled={optionsLocked()} checked={forceRemove()} onCheckedChange={(value) => setForceRemove(value === true)}><CheckboxIndicator /></Checkbox>
                  <span>强制卸载</span>
                </label>
              </div>
            </details>
            <div class="flex flex-wrap items-baseline gap-x-2 text-[13px] text-[var(--fg-secondary)]">
              <p role="status" aria-label="卸载进度" class="not-empty:mt-2">{progressText()}</p>
              <Show when={progressEntries()}><span class="mono">{progressEntries()}</span></Show>
            </div>
            <Show when={removeError()}><p role="alert" class="mt-2 break-words text-[var(--status-red)]">{removeError()}</p></Show>
          </div>
          <div class="modal-footer">
            <Show when={warning()}>
              <Button class="danger-btn me-auto" data-variant="solid" pendingAnnouncement=""
                data-agent-confirm={`跳过依赖检查并卸载 ${plan()?.device.alias} 上的 ${spec()}`}
                onClick={() => confirmRemove("force")}>仍要卸载</Button>
              <Show when={plan()?.batch}>
                <Button class="ghost-btn" data-agent-confirm={`保留 ${spec()} 并继续 ${plan()?.device.alias} 的卸载队列`}
                  onClick={() => confirmRemove("skip")}>跳过此项</Button>
              </Show>
            </Show>
            <AlertDialogClose class="ghost-btn" disabled={removing()}>{selected() ? "取消" : "关闭"}</AlertDialogClose>
            <Show when={selected() && !warning()}>
              <Button class="danger-btn" data-variant="solid" pendingAnnouncement="" disabled={removing()}
                data-agent-confirm={`卸载 ${plan()?.device.alias} 上的 ${plan()?.items.slice(index()).map(formatPackageSpec).join("、")}`}
                onClick={() => confirmRemove()}>{removing() ? "卸载中…" : removal().status === "paused" ? "继续卸载" : forceRemove() ? "确认强制卸载" : "确认卸载"}</Button>
            </Show>
          </div>
          {approval.dialog()}
        </AlertDialogContent>
      </AlertDialog>
    </div>
  )
}

function errorMessage(reason: unknown) {
  return reason instanceof Error ? reason.message : String(reason)
}
