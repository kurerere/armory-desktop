import {
  AlertDialog, AlertDialogBackdrop, AlertDialogClose, AlertDialogContent,
  AlertDialogDescription, AlertDialogTitle,
} from "@ui-sdk/solid/alert-dialog"
import { Button } from "@ui-sdk/solid/button"
import { Checkbox, CheckboxIndicator } from "@ui-sdk/solid/checkbox"
import { Field, FieldLabel } from "@ui-sdk/solid/field"
import { Select, SelectContent, SelectItem, SelectItemIndicator, SelectTrigger, SelectValue } from "@ui-sdk/solid/select"
import { For, Show, createEffect, createMemo, createSignal, onCleanup } from "solid-js"
import { formatPackageSpec, uninstallPackage, uninstallPackageSelection } from "../lib/armory-api"
import { createUpgradeQuery, withoutRemovedPackages, type DevicePackageQueries, type UpgradeCheck } from "../lib/device-package-queries"
import type { DeviceUpgrades } from "../lib/device-upgrades"
import type { InstalledPackage, RemoteDevice, RemovalOutcome, RemovalReceipt, UninstallPhase } from "../lib/types"
import { IconAction } from "./IconAction"
import { DownloadIcon, LatestIcon, RefreshIcon, SpinnerIcon, TrashIcon, UpgradeIcon } from "./Icons"
import { useOperationApproval } from "./OperationApprovalDialog"

type Inventory =
  | { status: "loading" }
  | { status: "failed"; message: string }
  | { status: "ready"; items: InstalledPackage[] }

type DependencyWarning = Exclude<RemovalReceipt, { kind: "uninstalled" }>
type DevicePackagesProps = { device: RemoteDevice; queries: DevicePackageQueries; upgrades: DeviceUpgrades }
type RemovalPlan = {
  device: RemoteDevice
  inventoryDevice: RemoteDevice
  queries: DevicePackageQueries
  items: InstalledPackage[]
  batch: boolean
  scopeChoice?: InstalledPackage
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

const inventoryRevisions = new WeakMap<RemoteDevice, { queries: DevicePackageQueries; revision: number }>()

export function DevicePackages(props: DevicePackagesProps) {
  return <Show when={JSON.stringify([props.device.alias, props.device.url])} keyed>
    {(_identity) => <DeviceInventory device={props.device} queries={props.queries} upgrades={props.upgrades} />}
  </Show>
}

function DeviceInventory(props: DevicePackagesProps) {
  const storageKey = `armory-update-source:${JSON.stringify([props.device.alias, props.device.url])}`
  let saved: string | null = null
  try { saved = localStorage.getItem(storageKey) } catch { /* Storage may be unavailable in a restricted WebView. */ }
  const [choice, setChoice] = createSignal(saved ?? "default")
  const [storageError, setStorageError] = createSignal(false)
  const sources = createMemo(() => props.queries.mirrors.map((repo) => ({
    value: JSON.stringify([repo.alias, repo.url]), label: repo.alias, repo,
  })))
  const defaultSource = () => props.queries.mirrors.find((repo) => repo.current)
  const source = createMemo(() => choice() === "default" ? defaultSource() : sources().find((s) => s.value === choice())?.repo)
  const options = createMemo(() => [
    { value: "default", label: defaultSource() ? `跟随默认 · ${defaultSource()!.alias}` : "跟随默认" },
    ...sources(),
    ...(!source() && choice() !== "default" ? [{ value: choice(), label: "原更新源不可用" }] : []),
  ])
  const upgradeQuery = createMemo(() => createUpgradeQuery(source()))
  function chooseSource(value: string | null) {
    if (!value || props.upgrades.busy(props.device) || (value !== "default" && !sources().some((s) => s.value === value))) return
    setChoice(value)
    try {
      if (value === "default") localStorage.removeItem(storageKey)
      else localStorage.setItem(storageKey, value)
      setStorageError(false)
    } catch { setStorageError(true) }
  }
  const [inventory, setInventory] = createSignal<Inventory>({ status: "loading" })
  const inventoryStatus = createMemo(() => inventory().status)
  const packages = createMemo(() => {
    const state = inventory()
    return state.status === "ready" ? state.items : []
  })
  const [revision, refresh] = createSignal(0)
  const [checked, setChecked] = createSignal(new Set<string>())
  const installed = createMemo(() => new Map(packages().map((pkg) => [formatPackageSpec(pkg), pkg] as const)))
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

  createEffect(() => ({
    device: props.device, queries: props.queries, revision: revision(), upgradeRevision: props.upgrades.revision(props.device),
  }), (query) => {
    let current = true
    const last = inventoryRevisions.get(query.device)
    if (query.upgradeRevision && (!last || query.queries !== last.queries || query.upgradeRevision !== last.revision)) {
      query.queries.invalidateInventory(query.device)
      inventoryRevisions.set(query.device, { queries: query.queries, revision: query.upgradeRevision })
    }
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
    if (!items.length || inFlight || props.upgrades.busy(props.device)) return
    removeTrigger = trigger
    setRemoveError("")
    setRemoval({ status: "ready" })
    setForceRemove(false)
    setIgnoreScripts(false)
    setIndex(0)
    setSkipped(new Set<number>())
    const item = items[0]
    const hasOtherVersion = !batch && item.version && packages().some((pkg) =>
      pkg.namespace === item.namespace && pkg.name === item.name && pkg.version !== item.version)
    setPlan({
      device: { ...props.device }, inventoryDevice: props.device, queries: props.queries,
      items: items.map((pkg) => ({ ...pkg })), batch,
      scopeChoice: hasOtherVersion ? { ...item } : undefined,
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
    if (!run || !isCurrent(run) || inFlight || props.upgrades.busy(props.device)) return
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

  function VersionRow(row: { pkg: InstalledPackage }) {
    const rowSpec = () => formatPackageSpec(row.pkg)
    const [visible, setVisible] = createSignal(false)
    const [attempt, retry] = createSignal(0)
    const [check, setCheck] = createSignal<UpgradeCheck | { kind: "waiting" | "checking" }>({ kind: "waiting" })
    const [description, setDescription] = createSignal(row.pkg.description ?? undefined)
    const operation = () => props.upgrades.state(props.device, row.pkg, source() ?? null)
    const upgradeBlocked = () => Boolean(plan()) || props.upgrades.busy(props.device)
    let observed: Element | undefined
    onCleanup(() => {
      if (observed) {
        pending.delete(observed)
        observer?.unobserve(observed)
      }
    })
    function observe(el: Element) {
      if (!observer) { setVisible(true); return }
      observed = el
      pending.set(el, () => setVisible(true))
      observer.observe(el)
    }
    createEffect(() => visible() && { pkg: row.pkg, queries: props.queries }, (query) => {
      if (!query) return
      let current = true
      setDescription(query.pkg.description ?? undefined)
      if (!query.pkg.description) {
        void query.queries.description(query.pkg).then((text) => { if (current) setDescription(text) })
      }
      return () => { current = false }
    })
    createEffect(() => visible() && { pkg: row.pkg, upgrade: upgradeQuery(), attempt: attempt() }, (query) => {
      if (!query) return
      let current = true
      setCheck({ kind: "checking" })
      void query.upgrade(query.pkg).then((result) => {
        if (current) setCheck(result)
      }, (reason: unknown) => {
        if (current) setCheck({ kind: "unavailable", reason: errorMessage(reason) })
      })
      return () => { current = false }
    })

    function upgradeAction() {
      const result = check()
      const state = operation()
      if (state.kind === "running" || result.kind === "checking") {
        const label = state.kind === "running" ? state.label : "正在检测版本"
        return <Button class="inventory-slot inventory-checking" disabled aria-busy="true"
          aria-label={`${label}：${rowSpec()}`} title={label}><DownloadIcon size={12} /><SpinnerIcon size={24} /></Button>
      }
      if (result.kind === "waiting" || !source() || result.kind === "ahead" || result.kind === "notListed") return <span class="inventory-slot" />
      if (result.kind === "available") {
        const label = `${state.kind === "error" ? "重试升级" : "升级"} ${rowSpec()} 至 v${result.version}`
        return <Button class="inventory-slot inventory-upgrade" disabled={upgradeBlocked()} aria-label={label}
          title={label} onClick={() => {
            const mirror = source()
            if (!upgradeBlocked() && mirror?.alias === result.target.repoAlias && mirror.url === result.target.repoUrl) {
              props.upgrades.request(props.device, row.pkg, result)
            }
          }}><UpgradeIcon /></Button>
      }
      if (result.kind === "latest" && state.kind !== "error") {
        return <span class="inventory-slot" role="img" aria-label={`${rowSpec()} 已是最新版`} title="已是最新版（Latest）"><LatestIcon /></span>
      }
      return <IconAction label={`重新检测 ${rowSpec()}`} tip="重新检测版本"
        onClick={() => retry((n) => n + 1)}><RefreshIcon /></IconAction>
    }

    function details() {
      const state = operation()
      if (state.kind === "running") return <span class="inventory-progress" role="status">
        {state.label}
        <Show when={state.bytes && state.bytes.total > 0 && state.bytes}>{(bytes) =>
          <progress aria-label={state.label} max={bytes().total} value={bytes().completed} />
        }</Show>
      </span>
      if (state.kind === "error" || state.kind === "notice") {
        return <span class={state.kind === "error" ? "inventory-error" : undefined}
          role={state.kind === "error" ? "alert" : "status"}>{state.message}</span>
      }
      const result = check()
      return <>
        <Show when={description()?.trim()}>{(text) => <span>{text()}</span>}</Show>
        <Show when={result.kind === "ahead" && result.version}>
          {(version) => <span title={`更新源版本 v${version()}`}>已领先 · 源版本 v{version()}</span>}
        </Show>
        <Show when={result.kind === "notListed"}><span>此源未收录</span></Show>
        <Show when={source() && result.kind === "unavailable" && result.reason}>
          {(reason) => <span class="inventory-unavailable">无法检测版本：{reason()}</span>}
        </Show>
      </>
    }

    return (
      <li class="list-card inventory-row" ref={observe}>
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
          <span class="inventory-summary">
            <span class="inventory-id mono" translate="no">
              <span><Show when={row.pkg.namespace && row.pkg.namespace !== "global"}>
                <span class="inventory-scope">@{row.pkg.namespace}/</span><wbr />
              </Show><span>{row.pkg.name}</span></span>
              <Show when={row.pkg.version}><span class="inventory-version tabular">v{row.pkg.version}</span></Show>
            </span>
            <span class="inventory-detail">{details()}</span>
          </span>
        </label>
        <div class="inventory-actions">
          {upgradeAction()}
          <IconAction label={`从 ${props.device.alias} 卸载 ${rowSpec()}`} tip="卸载" destructive
            disabled={props.upgrades.busy(props.device)}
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
      <Show when={packages().length > 0} fallback={<div class="px-4 py-3 text-[12px] text-[var(--ctl-fg)]">暂无已安装软件包</div>}>
      <Show when={selectedItems().length}>
        <div class="flex flex-wrap justify-end gap-2 pb-2">
          <Button class="ghost-btn" onClick={() => setChecked(new Set<string>())}>清空选择</Button>
          <Button class="ghost-btn" disabled={props.upgrades.busy(props.device)} onClick={(event) => openRemoval(selectedItems(), event.currentTarget, true)}>
            卸载所选（{selectedItems().length}）
          </Button>
        </div>
      </Show>
      <ul class="inventory-list" aria-label={`${props.device.alias} 软件包清单`}>
        <For each={packages()} keyed={(pkg) => formatPackageSpec(pkg)}>{(pkg) => <VersionRow pkg={pkg()} />}</For>
      </ul>
      </Show>
    )
  }

  return (
    <div class="device-inventory" ref={inventoryStart} tabindex={-1}>
      <Field class="flex min-w-0 max-w-[19rem] flex-row items-center gap-2 pb-2">
        <FieldLabel class="shrink-0 text-[12px] text-[var(--fg-secondary)]">更新源</FieldLabel>
        <Select items={options()} value={choice()} disabled={props.upgrades.busy(props.device)} onValueChange={chooseSource}>
          <SelectTrigger class="min-w-0 max-w-full" title={source()?.url}><SelectValue class="truncate" /></SelectTrigger>
          <SelectContent>
            <For each={options()} keyed={(item) => item.value}>{(item) =>
              <SelectItem value={item().value}>{item().label}<SelectItemIndicator /></SelectItem>
            }</For>
          </SelectContent>
        </Select>
      </Field>
      <Show when={storageError()}><div role="alert">未能保存更新源，本次选择仅在当前清单生效</div></Show>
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
                <Show when={plan()?.scopeChoice}>
                  {(pkg) => <label class="inline-flex min-h-11 cursor-pointer items-center gap-2">
                    <Checkbox aria-label={`卸载 ${formatPackageSpec({ ...pkg(), version: "" })} 的全部版本`}
                      disabled={removal().status !== "ready"} checked={!selected()?.version}
                      onCheckedChange={(value) => setPlan((run) => run && run.scopeChoice
                        ? { ...run, items: [value === true ? { ...run.scopeChoice, version: "" } : run.scopeChoice] } : run)}>
                      <CheckboxIndicator />
                    </Checkbox>
                    <span>卸载全部版本</span>
                  </label>}
                </Show>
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
              <Button class="danger-btn" data-variant="solid" pendingAnnouncement="" disabled={removing() || props.upgrades.busy(props.device)}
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
