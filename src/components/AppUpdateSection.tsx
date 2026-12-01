import { getVersion } from "@tauri-apps/api/app"
import { Button } from "@ui-sdk/solid/button"
import { Show, createSignal, onCleanup } from "solid-js"
import type { AppUpdater } from "../lib/app-updater"

const actions = {
  idle: "检查更新",
  current: "检查更新",
  checking: "正在检查",
  "check-failed": "重新检查",
  available: "下载更新",
  downloading: "正在下载",
  ready: "安装并重启",
  installing: "正在安装",
  restart: "重新启动",
}

export function AppUpdateSection(props: { updater: AppUpdater }) {
  const [version, setVersion] = createSignal("")
  let active = true
  onCleanup(() => { active = false })
  void getVersion().then((value) => { if (active) setVersion(value) }, () => {})

  const state = () => props.updater.state()
  const busy = () => {
    const { kind } = state()
    return kind === "checking" || kind === "downloading" || kind === "installing"
  }
  const status = () => {
    const current = state()
    if (current.kind === "current") return "已是最新版本"
    if (current.kind === "available" || current.kind === "ready") return `新版本 ${current.update.version}`
    return ""
  }
  const error = () => {
    const current = state()
    if (!("message" in current) || !current.message) return ""
    const action = current.kind === "check-failed" ? "检查更新"
      : current.kind === "available" ? "下载更新"
      : current.kind === "ready" ? "安装更新" : "重启"
    return `${action}失败：${current.message}`
  }
  const progress = () => {
    const current = state()
    return current.kind === "downloading" ? current.percent : null
  }

  return (
    <section class="list-card flex flex-col gap-2 p-4" aria-labelledby="app-update-title">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex items-baseline gap-2.5">
          <h2 id="app-update-title" class="text-[14px] font-semibold text-[var(--fg)]">应用更新</h2>
          <Show when={version()}>{(value) => <span class="mono text-[12px] text-[var(--ctl-fg)]">v{value()}</span>}</Show>
        </div>
        <Button
          class="action-btn shrink-0"
          disabled={busy()}
          data-agent-confirm={state().kind === "ready" || state().kind === "restart" ? "安装更新或重启应用" : undefined}
          onClick={() => props.updater.run()}
        >
          {actions[state().kind]}
        </Button>
      </div>
      <div role="status" class="text-[12px] text-[var(--ctl-fg)] empty:sr-only">{status()}</div>
      <Show when={error()}>
        {(text) => <p role="alert" class="break-words text-[12px] text-[var(--status-red)]">{text()}</p>}
      </Show>
      <Show when={state().kind === "downloading"}>
        <progress class="w-full accent-[var(--accent)]" aria-label="更新下载进度" max={100} value={progress() ?? undefined} />
      </Show>
    </section>
  )
}
