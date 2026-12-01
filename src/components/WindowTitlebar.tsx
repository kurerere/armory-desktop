import { isTauri } from "@tauri-apps/api/core"
import { getCurrentWindow } from "@tauri-apps/api/window"
import { Button } from "@ui-sdk/solid/button"
import { createSignal, onCleanup } from "solid-js"
import logo from "../../src-tauri/icons/64x64.png"

interface WindowControlProps {
  label: string
  path: string
  close?: boolean
  disabled?: boolean
  onClick: () => Promise<void> | undefined
}

function WindowControl(props: WindowControlProps) {
  return (
    <Button
      type="button"
      class={props.close ? "window-control window-close" : "window-control"}
      aria-label={props.label}
      title={props.label}
      disabled={props.disabled}
      onClick={props.onClick}
    >
      <svg aria-hidden="true" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.25">
        <path d={props.path} />
      </svg>
    </Button>
  )
}

export function WindowTitlebar(props: { onError: (message: string) => void }) {
  const appWindow = isTauri() ? getCurrentWindow() : undefined
  const [fullscreen, setFullscreen] = createSignal(!appWindow && Boolean(document.fullscreenElement))
  const fullscreenLabel = () => fullscreen() ? "退出全屏" : "全屏"
  let active = true
  let latestRead = 0

  function report(action: string, error: unknown) {
    if (active) props.onError(`${action}失败：${error instanceof Error ? error.message : String(error)}`)
  }

  async function syncFullscreen() {
    const read = ++latestRead
    try {
      const value = appWindow ? await appWindow.isFullscreen() : Boolean(document.fullscreenElement)
      if (active && read === latestRead) setFullscreen(value)
    } catch (error) {
      if (read === latestRead) report("读取全屏状态", error)
    }
  }

  if (appWindow) {
    window.addEventListener("resize", syncFullscreen)
    window.addEventListener("focus", syncFullscreen)
    void syncFullscreen()
  } else {
    document.addEventListener("fullscreenchange", syncFullscreen)
  }
  onCleanup(() => {
    active = false
    window.removeEventListener("resize", syncFullscreen)
    window.removeEventListener("focus", syncFullscreen)
    document.removeEventListener("fullscreenchange", syncFullscreen)
  })

  async function toggleFullscreen() {
    try {
      if (appWindow) {
        const current = await appWindow.isFullscreen()
        await appWindow.setFullscreen(!current)
      } else if (document.fullscreenElement) {
        await document.exitFullscreen()
      } else {
        await document.documentElement.requestFullscreen()
      }
      await syncFullscreen()
    } catch (error) {
      report("切换全屏", error)
    }
  }

  return (
    <header class="window-titlebar" aria-label="窗口标题栏">
      <div class="window-drag-region" data-tauri-drag-region="">
        <img class="window-logo" src={logo} alt="Armory Desktop" draggable="false" />
      </div>
      <div class="window-controls">
        <WindowControl
          label="最小化"
          path="M2 8h12"
          disabled={!appWindow}
          onClick={() => appWindow?.minimize().catch((error) => report("最小化", error))}
        />
        <WindowControl
          label={fullscreenLabel()}
          path={fullscreen() ? "M2 6h4V2m4 0v4h4m0 4h-4v4m-4 0v-4H2" : "M6 2H2v4m8-4h4v4m0 4v4h-4m-4 0H2v-4"}
          disabled={!appWindow && !document.fullscreenEnabled}
          onClick={toggleFullscreen}
        />
        <WindowControl
          label="关闭窗口"
          path="m3 3 10 10M13 3 3 13"
          close
          disabled={!appWindow}
          onClick={() => appWindow?.close().catch((error) => report("关闭窗口", error))}
        />
      </div>
    </header>
  )
}
