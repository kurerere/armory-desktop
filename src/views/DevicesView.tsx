import {
  AlertDialog,
  AlertDialogBackdrop,
  AlertDialogClose,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@ui-sdk/solid/alert-dialog"
import { Button } from "@ui-sdk/solid/button"
import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from "@ui-sdk/solid/collapsible"
import { createDialogController, Dialog, DialogBackdrop, DialogClose, DialogContent, DialogTitle, DialogTrigger } from "@ui-sdk/solid/dialog"
import { Field, FieldLabel } from "@ui-sdk/solid/field"
import { Input } from "@ui-sdk/solid/input"
import { For, Show, createMemo, createSignal } from "solid-js"
import { buildRemoteUrl, maskRemoteUrl, parseRemoteUrlParts } from "../lib/armory-api"
import type { RemoteDevice, RemoteDeviceInput, RepoEntry, SearchResponse } from "../lib/types"
import { createDevicePackageQueries } from "../lib/device-package-queries"
import type { DeviceUpgrades } from "../lib/device-upgrades"
import { DevicePackages } from "../components/DevicePackages"
import { EditIcon, EraseIcon, PlusIcon, RefreshIcon, TrashIcon } from "../components/Icons"
import { IconAction } from "../components/IconAction"
import { DeviceTelnetStatus } from "../components/DeviceTelnetStatus"

const DEFAULT_USERNAME = "root"

function connectionLabel(device: RemoteDevice) {
  const { username, host, port } = parseRemoteUrlParts(device.url)
  return host ? `${username ? `${username}@` : ""}${host}${port ? `:${port}` : ""}` : ""
}

export interface DevicesViewProps {
  repos: RepoEntry[]
  catalog: SearchResponse | null
  remotes: RemoteDevice[]
  loading: boolean
  upgrades: DeviceUpgrades
  onRefresh: () => void
  onSaveRemote: (input: RemoteDeviceInput) => Promise<void>
  onRemoveRemote: (alias: string) => Promise<void>
  onClearCache: (alias: string) => Promise<void>
}

export function DevicesView(props: DevicesViewProps) {
  const editor = createDialogController<RemoteDevice>()
  const packageQueries = createMemo(() => {
    // A refreshed device list must not reuse a previous mirror tag lookup.
    void props.remotes
    return createDevicePackageQueries(props.repos, () => props.catalog)
  })
  const [alias, setAlias] = createSignal("")
  const [host, setHost] = createSignal("")
  const [username, setUsername] = createSignal(DEFAULT_USERNAME)
  const [password, setPassword] = createSignal("")
  const [ftpPort, setFtpPort] = createSignal("21")
  const [sshPort, setSshPort] = createSignal("22")
  const [telnetPort, setTelnetPort] = createSignal("23")
  const [saving, setSaving] = createSignal(false)
  const [saveFailed, setSaveFailed] = createSignal(false)
  const [busyAlias, setBusyAlias] = createSignal<string | null>(null)
  const targetBusy = () => {
    const target = props.remotes.find((remote) => remote.alias === alias().trim())
    return Boolean(target && props.upgrades.busy(target))
  }

  const composedUrl = createMemo(() =>
    buildRemoteUrl({
      username: username().trim(),
      password: password() || undefined,
      host: host().trim(),
      ftpPort: ftpPort().trim() || "21",
      sshPort: sshPort().trim() || "22",
      telnetPort: telnetPort().trim() || "23",
    }, editor.getPayload()?.url)
  )

  function initForm(open: boolean) {
    if (!open) return
    const device = editor.getPayload()
    const parsed = device && parseRemoteUrlParts(device.url)
    setSaveFailed(false)
    setAlias(device?.alias ?? "")
    setHost(parsed?.host ?? "")
    setUsername(device ? parsed?.username ?? "" : DEFAULT_USERNAME)
    setPassword("")
    setFtpPort(parsed?.ftpPort || "21")
    setSshPort(parsed?.sshPort || "22")
    setTelnetPort(parsed?.telnetPort || "23")
  }

  async function handleSubmit(event: SubmitEvent) {
    event.preventDefault()
    if (saving() || targetBusy() || !alias().trim() || !composedUrl()) return
    setSaveFailed(false)
    setSaving(true)
    try {
      await props.onSaveRemote({
        alias: alias().trim(),
        url: composedUrl(),
        preservePassword: Boolean(editor.getPayload()) && !password(),
      })
      editor.close()
    } catch {
      setSaveFailed(true)
    } finally {
      setSaving(false)
    }
  }

  async function runRowAction(targetAlias: string, fn: () => Promise<void>) {
    setBusyAlias(targetAlias)
    try {
      await fn()
    } finally {
      setBusyAlias(null)
    }
  }

  return (
    <div class="record-list page-cards">
      <header class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex items-baseline gap-3">
          <h1 class="text-[20px] font-semibold tracking-tight text-[var(--fg)]">
            设备
          </h1>
          <span class="tabular text-[12px] text-[var(--ctl-fg)]">
            共 {props.remotes.length} 台设备
          </span>
        </div>

        <div class="flex items-center gap-2">
          <IconAction label="刷新" disabled={props.loading} onClick={props.onRefresh}>
            <RefreshIcon class={props.loading ? "animate-spin" : ""} />
          </IconAction>
          <IconAction label="新增设备" render={(attrs) => <DialogTrigger {...attrs} controller={editor} />}>
            <PlusIcon />
          </IconAction>
        </div>
      </header>

      <Show
        when={props.remotes.length > 0}
        fallback={
          <div class="list-state py-5 text-[13px] text-[var(--fg-secondary)]">
            暂无设备
          </div>
        }
      >
          <For each={props.remotes} keyed={(device) => device.alias}>
            {(device) => (
                <Collapsible class="device-record" aria-label={`设备 ${device().alias}`}
                  render={(attrs) => <section {...attrs} />}>
                  <header class="list-row device-header">
                    <CollapsibleTrigger class="device-disclosure" aria-label={`${device().alias} 已安装软件包`}>
                      <svg aria-hidden="true" class="device-chevron" width="14" height="14" viewBox="0 0 16 16" fill="none">
                        <path d="m6 4 4 4-4 4" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" />
                      </svg>
                      <span class="record-summary">
                        <span class="flex min-w-0 items-center gap-2">
                          <span class="mono truncate text-[14px] font-semibold" title={device().alias}>{device().alias}</span>
                          <DeviceTelnetStatus url={device().url} refreshing={props.loading} />
                        </span>
                        <span class="device-address mono">{connectionLabel(device())}</span>
                      </span>
                    </CollapsibleTrigger>

                    <div class="record-actions">
                      <IconAction
                        label={`清理设备缓存 ${device().alias}`} tip="清理缓存"
                        disabled={busyAlias() === device().alias || props.upgrades.busy(device())}
                        onClick={() =>
                          void runRowAction(device().alias, () =>
                            props.onClearCache(device().alias)
                          )
                        }
                      >
                        <EraseIcon />
                      </IconAction>
                      <IconAction label={`编辑设备 ${device().alias}`} tip="编辑" disabled={props.upgrades.busy(device())}
                        render={(attrs) => <DialogTrigger {...attrs} controller={editor} payload={device()} />}
                      >
                        <EditIcon />
                      </IconAction>

                      <AlertDialog>
                        <IconAction label={`删除设备 ${device().alias}`} tip="删除" destructive disabled={props.upgrades.busy(device())}
                          unavailable={device().active ? "不能删除当前默认设备" : undefined}
                          render={(attrs) => <AlertDialogTrigger {...attrs} />}
                        >
                          <TrashIcon />
                        </IconAction>
                        <AlertDialogBackdrop />
                        <AlertDialogContent class="modal-panel">
                          <div class="modal-header">
                            <AlertDialogTitle class="text-[14px] font-semibold text-[var(--fg)]">
                              删除设备 {device().alias}
                            </AlertDialogTitle>
                          </div>
                          <div class="modal-body">
                            <AlertDialogDescription class="text-[13px] text-[var(--fg-secondary)]">
                              确认移除远程设备{" "}
                              <span class="mono">{device().alias}</span> 吗？
                            </AlertDialogDescription>
                          </div>
                          <div class="modal-footer">
                            <AlertDialogClose class="ghost-btn" value="cancel">
                              取消
                            </AlertDialogClose>
                            <AlertDialogClose
                              class="danger-btn"
                              data-variant="solid"
                              value="confirm"
                              disabled={props.upgrades.busy(device())}
                              action={async () => {
                                if (!props.upgrades.busy(device())) await props.onRemoveRemote(device().alias)
                              }}
                            >
                              确认删除
                            </AlertDialogClose>
                          </div>
                        </AlertDialogContent>
                      </AlertDialog>
                    </div>
                  </header>
                  <CollapsiblePanel class="device-package-panel">
                    <div class="min-h-0 min-w-0 overflow-clip">
                      <Show when={!props.loading}>
                        <DevicePackages device={device()} queries={packageQueries()} upgrades={props.upgrades} />
                      </Show>
                    </div>
                  </CollapsiblePanel>
                </Collapsible>
            )}
          </For>
      </Show>

      <Dialog controller={editor} onOpenChange={initForm} dismissible={!saving()}>
        <DialogBackdrop />
        <DialogContent class="modal-panel">
          <div class="modal-header">
            <DialogTitle class="truncate text-[14px] font-semibold text-[var(--fg)]">
              {editor.getPayload() ? `编辑设备 · ${alias()}` : "新增设备"}
            </DialogTitle>
          </div>
          <form class="flex min-h-0 flex-col" method="post" onSubmit={handleSubmit}>
            <fieldset class="modal-body flex min-w-0 flex-col gap-4" disabled={saving()}>
              <Field name="alias">
                <FieldLabel class="text-[12.5px] text-[var(--fg-secondary)]">
                  设备别名
                </FieldLabel>
                <Input
                  value={alias()}
                  onValueChange={setAlias}
                  placeholder="请输入设备名称"
                  autocomplete="off"
                  disabled={Boolean(editor.getPayload())}
                  class="field-input mono"
                />
              </Field>

              <div class="grid gap-3 md:grid-cols-3">
                <Field name="host">
                  <FieldLabel class="text-[12.5px] text-[var(--fg-secondary)]">
                    主机 IP / 域名
                  </FieldLabel>
                  <Input
                    value={host()}
                    onValueChange={setHost}
                    placeholder="x.x.x.x"
                    autocomplete="off"
                    spellcheck={false}
                    autocapitalize="none"
                    class="field-input mono"
                  />
                </Field>

                <Field name="username">
                  <FieldLabel class="text-[12.5px] text-[var(--fg-secondary)]">
                    用户名
                  </FieldLabel>
                  <Input
                    value={username()}
                    onValueChange={setUsername}
                    autocomplete="username"
                    spellcheck={false}
                    autocapitalize="none"
                    class="field-input mono"
                  />
                </Field>

                <Field name="password">
                  <FieldLabel class="text-[12.5px] text-[var(--fg-secondary)]">
                    密码（可选）
                  </FieldLabel>
                  <Input
                    type="password"
                    value={password()}
                    onValueChange={setPassword}
                    autocomplete="current-password"
                    placeholder={editor.getPayload() ? "留空则保留原密码" : undefined}
                    class="field-input"
                  />
                </Field>
              </div>

              <div class="grid gap-3 md:grid-cols-3">
                <Field name="ftpPort">
                  <FieldLabel class="text-[12.5px] text-[var(--fg-secondary)]">
                    FTP 端口
                  </FieldLabel>
                  <Input
                    value={ftpPort()}
                    onValueChange={setFtpPort}
                    placeholder="21"
                    autocomplete="off"
                    inputmode="numeric"
                    class="field-input tabular mono"
                  />
                </Field>

                <Field name="sshPort">
                  <FieldLabel class="text-[12.5px] text-[var(--fg-secondary)]">
                    SSH 端口
                  </FieldLabel>
                  <Input
                    value={sshPort()}
                    onValueChange={setSshPort}
                    placeholder="22"
                    autocomplete="off"
                    inputmode="numeric"
                    class="field-input tabular mono"
                  />
                </Field>

                <Field name="telnetPort">
                  <FieldLabel class="text-[12.5px] text-[var(--fg-secondary)]">
                    Telnet 端口
                  </FieldLabel>
                  <Input
                    value={telnetPort()}
                    onValueChange={setTelnetPort}
                    placeholder="23"
                    autocomplete="off"
                    inputmode="numeric"
                    class="field-input tabular mono"
                  />
                </Field>
              </div>

              <Show when={composedUrl()}>
                {(url) => (
                  <div class="mono break-all rounded-lg border border-[var(--line)] bg-[var(--card-inset)] px-3 py-2 text-[12px] text-[var(--ctl-fg)]">
                    {maskRemoteUrl(url())}
                  </div>
                )}
              </Show>
            </fieldset>
            <div class="modal-footer">
              <span role="status" class="mr-auto text-[12px] text-[var(--status-red)]">
                {saveFailed() ? "保存失败，请检查设备配置后重试。" : ""}
              </span>
              <DialogClose type="button" class="ghost-btn" disabled={saving()}>取消</DialogClose>
              <Button
                type="submit"
                class="primary-btn"
                disabled={!alias().trim() || !composedUrl() || saving() || targetBusy()}
              >
                {saving() ? "保存中…" : "保存设备"}
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  )
}
