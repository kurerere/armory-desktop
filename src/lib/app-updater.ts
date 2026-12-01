import { isTauri } from "@tauri-apps/api/core"
import { relaunch } from "@tauri-apps/plugin-process"
import { check, type Update } from "@tauri-apps/plugin-updater"
import { createSignal } from "solid-js"

type UpdateState =
  | { kind: "idle" | "checking" | "current" | "installing" }
  | { kind: "check-failed"; message: string }
  | { kind: "available" | "ready"; update: Update; message?: string }
  | { kind: "downloading"; percent: number | null }
  | { kind: "restart"; message: string }

export interface AppUpdater {
  state: () => UpdateState
  run: () => Promise<void>
}

function message(error: unknown) {
  return error instanceof Error ? error.message : String(error)
}

export function createAppUpdater(): AppUpdater | undefined {
  if (!isTauri()) return undefined
  const [state, setState] = createSignal<UpdateState>({ kind: "idle" })

  async function restart() {
    try {
      await relaunch()
    } catch (error) {
      setState({ kind: "restart", message: message(error) })
    }
  }

  async function run() {
    const current = state()
    switch (current.kind) {
      case "idle":
      case "current":
      case "check-failed": {
        setState({ kind: "checking" })
        try {
          const update = await check({ timeout: 15_000 })
          setState(update ? { kind: "available", update } : { kind: "current" })
        } catch (error) {
          setState({ kind: "check-failed", message: message(error) })
        }
        break
      }
      case "available": {
        const { update } = current
        setState({ kind: "downloading", percent: null })
        let total = 0
        let received = 0
        let displayed: number | null = null
        let pending = true
        try {
          await update.download((event) => {
            if (!pending) return
            if (event.event === "Started") total = event.data.contentLength ?? 0
            if (event.event !== "Progress" || total <= 0) return
            received += event.data.chunkLength
            const percent = Math.min(100, Math.floor(received * 100 / total))
            if (percent !== displayed) {
              displayed = percent
              setState({ kind: "downloading", percent })
            }
          }, { timeout: 300_000 })
          setState({ kind: "ready", update })
        } catch (error) {
          setState({ kind: "available", update, message: message(error) })
        } finally {
          pending = false
        }
        break
      }
      case "ready": {
        const { update } = current
        setState({ kind: "installing" })
        try {
          await update.install()
        } catch (error) {
          setState({ kind: "ready", update, message: message(error) })
          break
        }
        await update.close().catch(() => {})
        await restart()
        break
      }
      case "restart":
        setState({ kind: "installing" })
        await restart()
        break
    }
  }

  return { state, run }
}
