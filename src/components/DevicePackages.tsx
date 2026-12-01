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
import type { InstalledPackage, RemoteDevice, RemovalReceipt, UninstallPhase } from "../lib/types"
import { IconAction } from "./IconAction"
import { PackageIcon, TrashIcon } from "./Icons"
import { useOperationApproval } from "./OperationApprovalDialog"

type Inventory =
  | { status: "loading" }
  | { status: "failed"; message: string }
  | { status: "ready"; items: InstalledPackage[] }

type DependencyWarning = Exclude<RemovalReceipt, { kind: "uninstalled" }>
type Removal =
  | { status: "ready" }
  | { status: "running"; phase: UninstallPhase | "waiting" }
  | { status: "blocked"; warning: DependencyWarning }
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

export function DevicePackages(props: { device: RemoteDevice; queries: DevicePackageQueries }) {
  const [inventory, setInventory] = createSignal<Inventory>({ status: "loading" })
  const inventoryStatus = createMemo(() => inventory().status)
  const groups = createMemo(() => {
    const state = inventory()
    return state.status === "ready" ? groupPackages(state.items) : []
  })
  const [revision, refresh] = createSignal(0)
  const [selected, setSelected] = createSignal<InstalledPackage | null>(null)
  const [removal, setRemoval] = createSignal<Removal>({ status: "ready" })
  const [removeError, setRemoveError] = createSignal("")
  const [ignoreScripts, setIgnoreScripts] = createSignal(false)
  const [forceRemove, setForceRemove] = createSignal(false)
  const approval = useOperationApproval(setRemoveError)
  const removing = () => removal().status === "running"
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
    return uninstallStatus[typeof state.phase === "string" ? state.phase : "remove_registration"]
  }
  const progressEntries = () => {
    const state = removal()
    if (state.status !== "running" || typeof state.phase === "string") return ""
    const { completed, total } = state.phase.registration_entries
    return `${completed}/${total} 项`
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
  let removeTrigger: HTMLButtonElement | undefined
  function openRemoval(pkg: InstalledPackage) {
    setRemoveError("")
    setRemoval({ status: "ready" })
    setForceRemove(false)
    setIgnoreScripts(false)
    setSelected(pkg)
  }

  async function confirmRemove(force: boolean) {
    const pkg = selected()
    const blocked = warning()
    if (!pkg || removing()) return
    const { device, queries } = props
    const applyCompleted = (completed: string[]) => {
      if (!completed.length) return
      const removed = new Set(completed)
      queries.applyRemoval(device, removed)
      if (props.device === device && props.queries === queries) {
        setInventory((state) => state.status === "ready"
          ? { status: "ready", items: withoutRemovedPackages(state.items, removed) }
          : state)
      }
    }
    let active = true
    setRemoval({ status: "running", phase: "waiting" })
    setRemoveError("")
    try {
      const onProgress = (phase: UninstallPhase) => { if (active) setRemoval({ status: "running", phase }) }
      let result: RemovalReceipt = { kind: "uninstalled" }
      if (!pkg.version || ignoreScripts()) {
        const outcome = await uninstallPackageSelection(device, pkg, { force, ignoreScripts: ignoreScripts() }, approval.onEvent, onProgress)
        applyCompleted(outcome.completed)
        const stop = outcome.stopped
        if (stop?.kind === "dependents") result = { kind: "dependents", packages: stop.packages }
        else if (stop?.kind === "dependencyCheckFailed") result = { kind: "dependencyCheckFailed", reason: stop.reason }
        else if (stop) {
          const reason = "reason" in stop ? stop.reason : stop.kind === "missingScript" ? "缺少卸载脚本" : "设备不再包含所选版本"
          const completed = outcome.completed.length ? `已卸载 ${outcome.completed.join("、")}。` : ""
          setRemoveError(`${completed}${stop.package}：${reason}`)
          setRemoval({ status: "ready" })
          return
        }
      } else {
        result = await uninstallPackage(device, pkg, force, approval.onEvent, onProgress)
        if (result.kind === "uninstalled") applyCompleted([formatPackageSpec(pkg)])
      }
      if (result.kind !== "uninstalled") {
        setRemoval({ status: "blocked", warning: result })
        return
      }
      setRemoval({ status: "done" })
      setSelected(null)
    } catch (reason) {
      setRemoveError(errorMessage(reason))
      setRemoval(blocked ? { status: "blocked", warning: blocked } : { status: "ready" })
    } finally {
      active = false
    }
  }

  const branchState = new Map<string, boolean>()
  function VersionRow(row: { pkg: InstalledPackage; nested?: true }) {
    const pkg = row.pkg
    const [description, setDescription] = createSignal(pkg.description ?? undefined)
    let observed: Element | undefined
    onCleanup(() => {
      if (observed) {
        pending.delete(observed)
        observer?.unobserve(observed)
      }
    })
    function loadDescription(el: Element) {
      if (description()) return
      const load = () => { void props.queries.description(pkg).then(setDescription) }
      if (!observer) { load(); return }
      observed = el
      pending.set(el, load)
      observer.observe(el)
    }
    return (
      <li class="package-tree-row package-tree-leaf" ref={loadDescription}>
        <span class="package-tree-label mono" translate="no">
          <Show when={!row.nested}><PackageIcon size={14} class="shrink-0 text-[var(--ctl-fg)]" /></Show>
          <span class="truncate">{row.nested ? `v${pkg.version}` : pkg.name}</span>
        </span>
        <span class="package-tree-description truncate">
          <Show when={description() !== undefined} fallback={<span aria-hidden="true" class="skeleton-shimmer block h-2 w-24 max-w-full" />}>
            {description()?.trim()}
          </Show>
        </span>
        <Show when={!row.nested}>
          <span class="package-tree-meta mono truncate" translate="no">v{pkg.version}</span>
        </Show>
        <IconAction label={`从 ${props.device.alias} 卸载 ${formatPackageSpec(pkg)}`} tip="卸载" destructive
          onClick={(event) => { removeTrigger = event.currentTarget; openRemoval(pkg) }}>
          <TrashIcon />
        </IconAction>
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
      <ul class="package-tree" aria-label={`${props.device.alias} 软件包清单`}>
        <For each={groups()} keyed={(group) => group.namespace}>{(group) => {
          const namespace = group().namespace
          const ns = namespace === "global" ? "全局" : `@${namespace}`
          return (
            <li class="package-tree-group">
              <Collapsible aria-label={`命名空间 ${ns}`} defaultOpen={branchState.get(ns) ?? true}
                onOpenChange={(open) => branchState.set(ns, open)}>
                <CollapsibleTrigger class="package-tree-branch package-tree-namespace">
                  <BranchArrow /><span class="mono truncate" translate="no">{ns}</span>
                </CollapsibleTrigger>
                <CollapsiblePanel>
                  <ul class="package-tree-children" aria-label={`${ns} 软件包`}>
                    <For each={group().packages} keyed={([name]) => name}>{(pack) => {
                      const name = pack()[0]
                      const versions = () => pack()[1]
                      const id = namespace === "global" ? name : `@${namespace}/${name}`
                      return (
                        <Show when={versions().length > 1} fallback={<VersionRow pkg={versions()[0]} />}>
                        <li>
                          <Collapsible aria-label={`软件包 ${id}`} defaultOpen={branchState.get(id) ?? false}
                            onOpenChange={(open) => branchState.set(id, open)}>
                            <div class="package-tree-row">
                              <CollapsibleTrigger aria-label={`软件包 ${id}`} aria-description={`${versions().length} 个已安装版本`}
                                class="package-tree-label package-tree-branch min-h-8">
                                <BranchArrow /><span class="mono truncate" translate="no">{name}</span>
                              </CollapsibleTrigger>
                              <span class="package-tree-meta truncate">{versions().length} 个版本</span>
                              <IconAction label={`从 ${props.device.alias} 卸载 ${id} 的全部版本`} tip="卸载全部版本" destructive
                                onClick={(event) => { removeTrigger = event.currentTarget; openRemoval({ ...versions()[0], version: "" }) }}><TrashIcon /></IconAction>
                            </div>
                            <CollapsiblePanel>
                              <ul class="package-tree-children" aria-label={`${id} 已安装版本`}>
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
    <div class="border-t border-[var(--line)]" ref={inventoryStart} tabindex={-1}>
      {renderInventory()}
      <AlertDialog open={Boolean(selected())} onOpenChange={(open) => { if (!open && !removing()) setSelected(null) }}>
        <AlertDialogBackdrop />
        <AlertDialogContent class="modal-panel"
          finalFocus={() => removal().status !== "done" && removeTrigger?.isConnected ? removeTrigger : inventoryStart ?? null}>
          <div class="modal-header"><AlertDialogTitle>卸载软件包</AlertDialogTitle></div>
          <div class="modal-body">
            <AlertDialogDescription class="break-words"><code class="mono">{spec()}</code><Show when={selected() && !selected()?.version}>（全部版本）</Show> · {props.device.alias}</AlertDialogDescription>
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
                  <Checkbox aria-label="跳过卸载前后钩子" disabled={removing()} checked={ignoreScripts()} onCheckedChange={(value) => setIgnoreScripts(value === true)}><CheckboxIndicator /></Checkbox>
                  <span>跳过卸载前后钩子</span>
                </label>
                <label class="inline-flex min-h-11 cursor-pointer items-center gap-2">
                  <Checkbox aria-label="强制卸载" disabled={removing()} checked={forceRemove()} onCheckedChange={(value) => setForceRemove(value === true)}><CheckboxIndicator /></Checkbox>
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
                data-agent-confirm={`跳过依赖检查并卸载 ${props.device.alias} 上的 ${spec()}`}
                onClick={() => confirmRemove(true)}>仍要卸载</Button>
            </Show>
            <AlertDialogClose class="ghost-btn" disabled={removing()}>取消</AlertDialogClose>
            <Show when={!warning()}>
              <Button class="danger-btn" data-variant="solid" pendingAnnouncement="" disabled={removing()}
                data-agent-confirm={`卸载 ${props.device.alias} 上的 ${spec()}`}
                onClick={() => confirmRemove(forceRemove())}>{removing() ? "卸载中…" : forceRemove() ? "确认强制卸载" : "确认卸载"}</Button>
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
