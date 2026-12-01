import { Input } from "@ui-sdk/solid/input"
import { Button } from "@ui-sdk/solid/button"
import {
  Checkbox,
  CheckboxGroup,
  CheckboxIndicator,
} from "@ui-sdk/solid/checkbox"
import {
  Dialog,
  DialogBackdrop,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@ui-sdk/solid/dialog"
import {
  FieldLabel,
  FieldLegend,
  FieldSet,
} from "@ui-sdk/solid/field"
import { For, Show, createEffect, createMemo, createSignal, createUniqueId } from "solid-js"
import type { JSX } from "@solidjs/web"
import {
  checkInstall,
  formatInstallIssues,
  installPackages,
  isTauriRuntime,
  parseRemoteUrlParts,
} from "../lib/armory-api"
import type {
  BatchInstallSummary,
  OperationApprovalHandler,
  InstallCheck,
  InstallPhase,
  InstallTaskResult,
  PackageTarget,
  RemoteDevice,
} from "../lib/types"
import { ClearIcon, CrossIcon } from "./Icons"
import { RetainedFiles } from "./RetainedFiles"

export interface InstallDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  packages: readonly PackageTarget[]
  source?: "local" | Pick<PackageTarget, "repoAlias" | "repoUrl">
  remotes: RemoteDevice[]
  onOpenDevicesConfig: () => void
  onInstallCompleted?: (summary: BatchInstallSummary) => void
  onApproval: OperationApprovalHandler
  approvalDialog?: () => JSX.Element
  returnFocusTo?: () => HTMLElement | null
}

function taskKey(repoAlias: string, repoUrl: string, pkg: string, device: string): string {
  return JSON.stringify([repoAlias, repoUrl, pkg, device])
}

const phaseSteps: Record<Extract<InstallPhase, string>, readonly [1 | 2 | 3 | 4, string]> = {
  check_manifest: [1, "正在核对安装能力"],
  read_inventory: [1, "正在检查设备已装版本"],
  pre_check: [1, "正在检查兼容性"],
  dependencies: [1, "正在解析依赖"],
  download: [2, "正在下载制品"],
  collect: [2, "正在核对安装文件"],
  pack: [2, "正在打包"],
  connect_for_install: [3, "正在连接设备安装会话"],
  prepare_lock_directory: [3, "正在准备设备锁目录"],
  open_lock_session: [3, "正在建立设备锁会话"],
  lock: [3, "正在获取设备锁"],
  verify_lock_owner: [3, "正在核实设备锁持有者"],
  recheck_inventory: [3, "正在重新读取已安装版本清单"],
  check_install_plan: [3, "正在核对安装版本和依赖"],
  upload: [3, "正在上传到设备"],
  prepare_upload: [3, "正在准备设备上传目录和传输方式"],
  prepare_hooks: [3, "正在准备安装前脚本"],
  authorize: [3, "等待安装确认"],
  pre_install: [3, "正在执行安装前脚本"],
  unpack: [3, "正在发布制品文件"],
  post_install: [3, "正在执行安装后脚本"],
  finalize: [3, "正在更新设备安装记录"],
  flush: [4, "正在写入并核实设备记录"],
  cleanup: [4, "正在清理与解锁"],
}

function countedInstallStep(label: string, count: { completed: number; total: number }): string {
  return `[3/4] ${label}（${count.completed}/${count.total}）`
}

function taskDetail(task: InstallTaskResult): string {
  switch (task.status) {
    case "queued":
    case "running": {
      const phase = task.phase
      if (phase && typeof phase === "object") {
        if ("upload_archive" in phase) {
          const { completed, total } = phase.upload_archive
          const size = total >= 1048576 ? `${(total / 1048576).toFixed(1)} MiB` : `${Math.ceil(total / 1024)} KiB`
          return `[3/4] 正在上传安装归档（${Math.floor(100 * completed / total)}% · 共 ${size}）`
        }
        if ("read_records" in phase) return countedInstallStep("正在读取设备安装记录", phase.read_records)
        if ("pack_files" in phase) return countedInstallStep("正在打包安装文件", phase.pack_files)
        if ("upload_files" in phase) return countedInstallStep("正在逐项传输安装文件", phase.upload_files)
        if ("backup_files" in phase) return countedInstallStep("正在备份旧版本文件", phase.backup_files)
        return countedInstallStep("正在检查目标文件路径", phase.inspect_paths)
      }
      const step = phase && phaseSteps[phase]
      return step ? `[${step[0]}/4] ${step[1]}` : task.message
    }
    case "failed":
    case "cancelled":
    case "unconfirmed":
      return task.message
    default:
      return ""
  }
}

function statusLabel(status: InstallTaskResult["status"]): string {
  switch (status) {
    case "queued":
      return "排队中"
    case "running":
      return "安装中"
    case "succeeded":
      return "已安装"
    case "already_installed":
      return "同版已跳过"
    case "cancelled":
      return "已取消"
    case "unconfirmed":
      return "结果待核实"
    case "failed":
      return "失败"
  }
}

export function InstallDialog(props: InstallDialogProps) {
  const [sourceText, setSourceText] = createSignal("")
  const [targetPackages, setTargetPackages] = createSignal<readonly PackageTarget[]>([])
  const [selectedTargets, setSelectedTargets] = createSignal<Pick<RemoteDevice, "alias" | "url">[]>([])
  const selectedDevices = createMemo(() => selectedTargets().map(({ alias }) => alias))
  const [reinstallSameVersion, setReinstallSameVersion] = createSignal(false)
  const [forceUpgrade, setForceUpgrade] = createSignal(false)
  const [force, setForce] = createSignal(false)
  const [ignoreScripts, setIgnoreScripts] = createSignal(false)
  const [skipUnpack, setSkipUnpack] = createSignal(false)
  const [platform, setPlatform] = createSignal("")
  const [arch, setArch] = createSignal("")
  const [batch, setBatch] = createSignal<
    { status: "prepare" | "running" } | { status: "finished"; summary?: BatchInstallSummary }
  >({ status: "prepare" })
  const executing = () => batch().status === "running"
  const finished = () => batch().status === "finished"
  const [progressMap, setProgressMap] = createSignal<Record<string, InstallTaskResult>>({})
  const [errorMessage, setErrorMessage] = createSignal("")
  const [checks, setChecks] = createSignal<InstallCheck[]>([])
  const [checking, setChecking] = createSignal(false)
  let checkSequence = 0

  function invalidateCheck() {
    checkSequence++
    setChecks([])
    setChecking(false)
    setErrorMessage("")
  }

  let wasOpen = false

  createEffect(
    () => ({
      open: props.open,
      packages: props.packages,
    }),
    ({ open, packages }) => {
      if (open && !wasOpen) {
        invalidateCheck()
        setTargetPackages(packages)
        setSourceText("")
        setSelectedTargets([])
        setReinstallSameVersion(false)
        setForceUpgrade(false)
        setForce(false)
        setIgnoreScripts(false)
        setSkipUnpack(false)
        setPlatform("")
        setArch("")
        setProgressMap({})
        setBatch({ status: "prepare" })
        setErrorMessage("")
      }
      wasOpen = open
    }
  )

  const deviceListId = createUniqueId()
  const allDeviceAliases = createMemo(() => props.remotes.map((item) => item.alias))
  const allDevicesChecked = createMemo(() => {
    const selected = selectedDevices()
    const aliases = allDeviceAliases()
    if (aliases.every((alias) => selected.includes(alias))) return true
    return aliases.some((alias) => selected.includes(alias)) ? "indeterminate" : false
  })
  const sourceCount = createMemo(() => props.source ? Number(sourceText().trim().length > 0) : targetPackages().length)
  const taskCount = createMemo(() => sourceCount() * selectedDevices().length)
  const requestTargets = () => {
    const source = props.source
    return source ? source === "local" ? [] : [{ ...source, spec: sourceText().trim() }] : targetPackages()
  }
  const localPath = () => props.source === "local" ? sourceText().trim() : undefined
  const releaseOverride = () => {
    const os = platform().trim(), architecture = arch().trim()
    return os || architecture ? { ...(os ? { platform: os } : {}), ...(architecture ? { arch: architecture } : {}) } : undefined
  }
  const canExecute = createMemo(
    () =>
      sourceCount() > 0 &&
      selectedDevices().length > 0 &&
      batch().status === "prepare" && !checking()
  )

  const batchResults = createMemo(() => Object.values(progressMap()).map((row): InstallTaskResult =>
    finished() && (row.status === "queued" || row.status === "running")
      ? { ...row, status: "unconfirmed", message: "" }
      : row
  ))
  const issues = createMemo(() => {
    const current = batch()
    return current.status === "finished" && current.summary ? formatInstallIssues(current.summary) : ""
  })

  function changeDeviceSelection(aliases: string[]) {
    invalidateCheck()
    setSelectedTargets((old) => aliases.flatMap((alias) => {
      const device = old.find((d) => d.alias === alias) ?? props.remotes.find((d) => d.alias === alias)
      return device ? [{ alias, url: device.url }] : []
    }))
  }

  function handleRemovePackage(target: PackageTarget) {
    invalidateCheck()
    setTargetPackages((prev) => prev.filter((item) => item !== target))
  }

  async function handleCheck() {
    if (!canExecute()) return
    const seq = ++checkSequence
    setChecking(true)
    setErrorMessage("")
    setChecks([])
    try {
      const path = localPath()
      const override = releaseOverride()
      const rows = path || override
        ? await checkInstall(requestTargets(), selectedDevices(), path, override)
        : await checkInstall(requestTargets(), selectedDevices())
      if (seq === checkSequence) setChecks(rows)
    } catch (err) {
      if (seq === checkSequence) setErrorMessage(String(err))
    } finally {
      if (seq === checkSequence) setChecking(false)
    }
  }

  async function handleStartInstall() {
    if (!canExecute()) return
    invalidateCheck()
    setBatch({ status: "running" })
    setProgressMap({})

    try {
      const result = await installPackages(
        {
          packages: requestTargets(),
          ...(props.source === "local" ? { fromLocal: localPath() } : {}),
          devices: selectedTargets(),
          options: {
            dryRun: false,
            reinstallSameVersion: reinstallSameVersion(),
            forceUpgrade: forceUpgrade(),
            ...(force() ? { force: true } : {}),
            ...(ignoreScripts() ? { ignoreScripts: true } : {}),
            ...(skipUnpack() ? { skipUnpack: true } : {}),
            ...releaseOverride(),
            simulate: !isTauriRuntime(),
          },
        },
        (taskUpdate) => {
          setProgressMap((prev) => ({
            ...prev,
            [taskKey(taskUpdate.repoAlias, taskUpdate.repoUrl, taskUpdate.package, taskUpdate.device)]: taskUpdate,
          }))
        },
        props.onApproval
      )

      const completedMap: Record<string, InstallTaskResult> = {}
      for (const item of result.results) {
        completedMap[taskKey(item.repoAlias, item.repoUrl, item.package, item.device)] = item
      }
      setProgressMap(completedMap)
      setBatch({ status: "finished", summary: result })
      props.onInstallCompleted?.(result)
    } catch (err) {
      setErrorMessage(err instanceof Error ? err.message : String(err))
      setBatch({ status: "finished" })
    }
  }

  return (
    <Dialog
      open={props.open}
      dismissible={!executing()}
      onOpenChange={(next) => {
        if (!executing()) {
          if (!next) invalidateCheck()
          props.onOpenChange(next)
        }
      }}
    >
      <DialogBackdrop />
      <DialogContent
        class="modal-panel is-wide"
        style={{ overflow: "hidden" }}
        finalFocus={props.returnFocusTo}
      >
        <div class="modal-header shrink-0">
          <div class="min-w-0">
            <DialogTitle class="text-[14px] font-semibold tracking-tight text-[var(--fg)]">
              {finished() ? "安装结果" : "安装软件包到设备"}
            </DialogTitle>
            <DialogDescription class="sr-only">
              {finished() ? "查看本次安装结果" : "选择要安装软件包的设备"}
            </DialogDescription>
          </div>
          <DialogClose
            class="icon-btn"
            aria-label="关闭安装窗口"
            disabled={executing()}
          >
            <ClearIcon size={15} />
          </DialogClose>
        </div>

        <div
          class="modal-body flex flex-col gap-4"
          style={{ flex: "1", "min-height": "0", "overflow-y": "auto" }}
        >
          <Show when={!finished()}>
          <Show when={props.source}>
            <label class="flex flex-col gap-1.5 text-[13px] text-[var(--fg-secondary)]">
              <span>{props.source === "local" ? "本地制品路径" : "软件包标识"}</span>
              <Input class="field-input mono" value={sourceText()} disabled={executing()} autocomplete="off"
                onValueChange={(value) => { setSourceText(value); invalidateCheck() }}
                placeholder={props.source === "local" ? "目录或 armory.json" : "包名、包名@标签或包名@版本"} />
            </label>
          </Show>
          <Show when={!props.source}>
          <section class="flex flex-col gap-2">
            <div class="flex items-center justify-between gap-2">
              <span class="text-[12.5px] font-medium text-[var(--fg-secondary)]">
                已选中
              </span>
              <span class="tabular text-[12px] text-[var(--ctl-fg)]">
                共 {targetPackages().length} 项
              </span>
            </div>

            <div class="inset-panel flex flex-wrap items-center gap-1.5">
              <For each={targetPackages()}>
                {(item) => (
                  <span class="inline-flex max-w-full items-center gap-1.5 rounded-md border border-[var(--line)] bg-[var(--card)] px-2 py-1 text-[12px] text-[var(--fg)]">
                    <span class="badge-pill mono max-w-24 truncate" title={item.repoAlias}>{item.repoAlias}</span>
                    <span class="mono truncate" title={item.spec}>{item.spec}</span>
                    <button
                      type="button"
                      class="shrink-0 rounded p-0.5 text-[var(--ctl-fg)] hover:text-[var(--fg)]"
                      aria-label={`移除 ${item.repoAlias} 的制品 ${item.spec}`}
                      disabled={executing()}
                      onClick={() => handleRemovePackage(item)}
                    >
                      <ClearIcon size={11} />
                    </button>
                  </span>
                )}
              </For>
              <Show when={targetPackages().length === 0}>
                <span class="text-[12px] text-[var(--ctl-fg)]">
                  尚未选择任何软件包
                </span>
              </Show>
            </div>
          </section>
          </Show>

          <section>
            <Show
              when={props.remotes.length > 0}
              fallback={
                <div class="inset-panel flex items-center justify-between gap-3">
                  <div class="flex items-center gap-2 text-[13px] text-[var(--fg-secondary)]">
                    <CrossIcon class="text-[var(--status-red)]" />
                    <span>尚未配置目标设备</span>
                  </div>
                  <Button
                    class="action-btn"
                    onClick={() => {
                      props.onOpenChange(false)
                      props.onOpenDevicesConfig()
                    }}
                  >
                    配置设备
                  </Button>
                </div>
              }
            >
              <FieldSet class="gap-2" disabled={executing()}>
                <div class="flex flex-wrap items-center gap-x-4">
                  <FieldLegend
                    render={(props) => <span {...props} />}
                    class="mb-0 tabular whitespace-nowrap text-[12.5px] font-medium text-[var(--fg-secondary)]"
                  >
                    目标设备（{selectedDevices().length}/{props.remotes.length}）
                  </FieldLegend>
                  <div class="ms-auto flex flex-wrap justify-end gap-x-4 text-[12.5px] font-medium text-[var(--fg)]">
                    <FieldLabel class="inline-flex min-h-9 cursor-pointer items-center gap-2 whitespace-nowrap has-disabled:cursor-not-allowed">
                      <Checkbox
                        checked={reinstallSameVersion()}
                        onCheckedChange={(checked) => setReinstallSameVersion(checked === true)}
                      >
                        <CheckboxIndicator />
                      </Checkbox>
                      <span>覆盖安装同版本</span>
                    </FieldLabel>
                    <FieldLabel class="inline-flex min-h-9 cursor-pointer items-center gap-2 whitespace-nowrap has-disabled:cursor-not-allowed">
                      <Checkbox
                        checked={forceUpgrade()}
                        onCheckedChange={(checked) => setForceUpgrade(checked === true)}
                        data-agent-confirm="自动确认本批次的软件包升级"
                      >
                        <CheckboxIndicator />
                      </Checkbox>
                      <span>自动确认本批次升级</span>
                    </FieldLabel>
                    <FieldLabel class="inline-flex min-h-9 cursor-pointer items-center gap-2 whitespace-nowrap has-disabled:cursor-not-allowed">
                      <Checkbox
                        aria-controls={deviceListId}
                        checked={allDevicesChecked()}
                        onCheckedChange={(checked) => changeDeviceSelection(checked === true ? allDeviceAliases() : [])}
                      >
                        <CheckboxIndicator />
                      </Checkbox>
                      <span>全选</span>
                    </FieldLabel>
                  </div>
                </div>
                <details class="text-[12.5px] text-[var(--fg-secondary)]">
                  <summary class="cursor-pointer">安装选项</summary>
                  <div class="flex flex-wrap gap-x-4">
                    <FieldLabel class="inline-flex min-h-11 cursor-pointer items-center gap-2">
                      <Checkbox checked={force()} onCheckedChange={(value) => setForce(value === true)} data-agent-confirm="强制安装并自动确认文件覆盖"><CheckboxIndicator /></Checkbox>
                      <span>强制安装</span>
                    </FieldLabel>
                    <FieldLabel class="inline-flex min-h-11 cursor-pointer items-center gap-2">
                      <Checkbox checked={ignoreScripts()} onCheckedChange={(value) => setIgnoreScripts(value === true)}><CheckboxIndicator /></Checkbox>
                      <span>忽略生命周期脚本</span>
                    </FieldLabel>
                    <FieldLabel class="inline-flex min-h-11 cursor-pointer items-center gap-2">
                      <Checkbox checked={skipUnpack()} onCheckedChange={(value) => setSkipUnpack(value === true)}><CheckboxIndicator /></Checkbox>
                      <span>跳过解包</span>
                    </FieldLabel>
                  </div>
                  <div class="grid grid-cols-2 gap-2 pb-2">
                    <label class="grid gap-1">平台<Input class="field-input" value={platform()} onValueChange={(value) => {setPlatform(value); invalidateCheck()}} placeholder="自动" autocomplete="off" disabled={executing()} /></label>
                    <label class="grid gap-1">架构<Input class="field-input" value={arch()} onValueChange={(value) => {setArch(value); invalidateCheck()}} placeholder="自动" autocomplete="off" disabled={executing()} /></label>
                  </div>
                </details>

                <CheckboxGroup
                  id={deviceListId}
                  aria-label="目标设备列表"
                  value={selectedDevices()}
                  onValueChange={changeDeviceSelection}
                >
                  <div class="list-card">
                    <For each={props.remotes}>
                      {(device) => (
                        <FieldLabel class="list-row list-row-interactive cursor-pointer justify-between gap-3">
                          <div class="flex min-w-0 items-center gap-2.5">
                            <Checkbox value={device.alias} aria-label={device.alias}>
                              <CheckboxIndicator />
                            </Checkbox>
                            <span class="mono truncate text-[13px] font-medium text-[var(--fg)]">
                              {device.alias}
                            </span>
                          </div>
                          <span class="mono tabular min-w-0 truncate text-[12px] text-[var(--ctl-fg)]" translate="no">
                            {device.host || parseRemoteUrlParts(device.url).host}
                          </span>
                        </FieldLabel>
                      )}
                    </For>
                  </div>
                </CheckboxGroup>
              </FieldSet>
            </Show>
          </section>
          </Show>

          <Show when={errorMessage()}>
            <div role="alert" class="inset-panel flex items-center gap-2 text-[12.5px] text-[var(--status-red)]">
              <CrossIcon class="shrink-0" />
              <span>{errorMessage()}</span>
            </div>
          </Show>

          <Show when={checks().length > 0}>
            <section class="list-card" aria-label="安装预检结果">
              <For each={checks()}>{(row) => (
                <div class="list-row flex-col items-start gap-1">
                  <span class="mono break-all text-[12px]">{row.repoAlias} · {row.package} → {row.device}</span>
                  <span class="text-[12px]">{row.status === "ready"
                    ? `${row.alreadyInstalled
                      ? reinstallSameVersion()
                        ? "已装同版，将覆盖"
                        : row.dependencies.length > 0 ? "已装同版，但缺少依赖" : "已装同版，将跳过"
                      : "预检通过"} · ${row.platform} / ${row.arch}`
                    : row.status === "failed" ? row.message : "预览模式，未连接设备"}</span>
                  <Show when={row.status === "ready" && row.dependencies.length > 0}>
                    <span class="break-all text-[12px] text-[var(--fg-secondary)]">
                      依赖：{row.status === "ready" && row.dependencies.join("、")}
                    </span>
                  </Show>
                </div>
              )}</For>
            </section>
          </Show>

          <Show when={batchResults().length > 0}>
            <section class="flex flex-col gap-2" aria-label={finished() ? "安装结果明细" : "安装进度"}>
              <Show when={!finished() || issues()}>
              <div class="flex items-center justify-between gap-2 text-[12px] text-[var(--fg-secondary)]">
                <Show when={!finished()}><span class="font-medium">进度</span></Show>
                <Show when={issues()}>
                  {(text) => <span class="tabular">{text()}</span>}
                </Show>
              </div>
              </Show>
              <div class="list-card">
                <For each={batchResults()}>
                  {(item) => (
                    <div class="flex flex-col items-stretch gap-1 border-b border-[var(--line)] px-3.5 py-2.5 last:border-b-0">
                      <div class="flex items-center justify-between gap-2">
                        <div class="flex min-w-0 items-center gap-2">
                          <span class="badge-pill mono max-w-24 truncate" title={item.repoAlias}>{item.repoAlias}</span>
                          <span class="mono truncate text-[12.5px] font-medium text-[var(--fg)]" title={item.package}>
                            {item.package}
                          </span>
                          <span class="text-[var(--ctl-fg)]">→</span>
                          <span class="mono min-w-0 truncate text-[12.5px] text-[var(--fg-secondary)]" title={item.device}>
                            {item.device}
                          </span>
                        </div>
                        <div class="flex shrink-0 items-center gap-1.5">
                          <span
                            class="badge-pill"
                            data-tone={
                              item.status === "failed"
                                ? "red"
                                : item.status === "succeeded" ||
                                    item.status === "already_installed"
                                  ? "green"
                                  : item.status === "cancelled" ? undefined : "accent"
                            }
                          >
                            {item.simulated && item.status === "succeeded" ? "预览完成" : statusLabel(item.status)}
                          </span>
                        </div>
                      </div>
                      <Show when={taskDetail(item)}>
                        {(text) => <div class="break-words tabular text-[12px] text-[var(--fg-secondary)]">{text()}</div>}
                      </Show>
                      <Show when={item.upgradeWarnings?.length}>
                        <ul aria-label="升级可能影响其他软件包" class="break-words text-[12px] text-[var(--fg-secondary)]">
                          <For each={item.upgradeWarnings}>{(warning) => <li>{warning}</li>}</For>
                        </ul>
                      </Show>
                      <Show when={item.retainedFiles?.length}><RetainedFiles paths={item.retainedFiles!} /></Show>
                    </div>
                  )}
                </For>
              </div>
            </section>
          </Show>
        </div>

        <div class="modal-footer shrink-0">
          <span role="status" class="me-auto min-w-0 tabular text-[12px] text-[var(--ctl-fg)]">
            {checking() ? "正在检查安装条件" : executing()
              ? batchResults().length ? `已结束 ${batchResults().filter(r => r.status !== "running" && r.status !== "queued").length} / ${taskCount()}` : "正在核对安装能力"
              : ""}
          </span>
          <Show when={finished()} fallback={
          <div class="flex items-center gap-2">
            <Show when={!executing()}>
            <Button class="action-btn" disabled={!canExecute()} onClick={handleCheck}>
              检查安装
            </Button>
            </Show>
            <Button
              class="primary-btn"
              disabled={!canExecute()}
              onClick={handleStartInstall}
              data-agent-confirm={[
                reinstallSameVersion() && "覆盖目标设备上已安装的同版本软件包",
                forceUpgrade() && "自动确认本批次的软件包升级",
                force() && "强制安装，包括覆盖设备上已存在的文件",
              ].filter(Boolean).join("；") || undefined}
            >
              <span class="tabular">
                {executing() ? "安装中…" : `开始安装 (${taskCount()})`}
              </span>
            </Button>
          </div>
          }>
            <DialogClose class="primary-btn">关闭</DialogClose>
          </Show>
        </div>
        {props.approvalDialog?.()}
      </DialogContent>
    </Dialog>
  )
}
