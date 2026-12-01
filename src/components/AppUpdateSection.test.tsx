/// <reference lib="es2024.promise" />

import { render, screen, waitFor } from "@solidjs/testing-library"
import { Channel } from "@tauri-apps/api/core"
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks"
import { createAgent } from "@ui-sdk/solid/agent"
import userEvent from "@testing-library/user-event"
import { afterEach, expect, test, vi } from "vitest"
import { createAppUpdater } from "../lib/app-updater"
import { AppUpdateSection } from "./AppUpdateSection"

const agent = createAgent()

afterEach(() => {
  clearMocks()
  vi.unstubAllGlobals()
})

function renderDesktop() {
  vi.stubGlobal("isTauri", true)
  render(() => {
    const updater = createAppUpdater()
    if (!updater) throw new Error("Expected the desktop runtime")
    return <AppUpdateSection updater={updater} />
  })
}

test("downloads a newer version, then installs only after a separate confirmation", async () => {
  const download = Promise.withResolvers<number>()
  const install = vi.fn()
  const restart = vi.fn()
  const user = userEvent.setup()
  mockIPC((command, args) => {
    switch (command) {
      case "plugin:app|version": return "0.1.0"
      case "plugin:updater|check": return { rid: 41, currentVersion: "0.1.0", version: "0.1.1", rawJson: {} }
      case "plugin:updater|download": {
        if (!args || !("onEvent" in args) || !(args.onEvent instanceof Channel)) throw new Error("Missing progress channel")
        args.onEvent.onmessage({ event: "Started", data: { contentLength: 400 } })
        args.onEvent.onmessage({ event: "Progress", data: { chunkLength: 100 } })
        return download.promise
      }
      case "plugin:updater|install": return install(args)
      case "plugin:resources|close": return undefined
      case "plugin:process|restart": return restart()
      default: throw new Error(`Unexpected command ${command}`)
    }
  })
  renderDesktop()

  await screen.findByText("v0.1.0")
  await user.click(screen.getByRole("button", { name: "检查更新" }))
  await screen.findByText("新版本 0.1.1")
  await user.click(screen.getByRole("button", { name: "下载更新" }))
  const progress = await screen.findByRole<HTMLProgressElement>("progressbar", { name: "更新下载进度" })
  await waitFor(() => expect(progress.value).toBe(25))
  expect(screen.queryByRole("button", { name: "安装并重启" })).toBeNull()
  download.resolve(82)

  const installButton = await screen.findByRole("button", { name: "安装并重启" })
  expect(install).not.toHaveBeenCalled()
  const automated = await agent.act({ steps: [{ ref: "安装并重启", action: "press" }] })
  expect(automated.ok).toBe(false)
  expect(automated.error?.message).toMatch(/person/i)
  expect(install).not.toHaveBeenCalled()
  await user.click(installButton)
  await waitFor(() => expect(restart).toHaveBeenCalledOnce())
  expect(install).toHaveBeenCalledExactlyOnceWith({ updateRid: 41, bytesRid: 82 })
})

test("distinguishes an unavailable release feed from an up-to-date app", async () => {
  const check = vi.fn().mockRejectedValueOnce(new Error("网络不可用")).mockResolvedValueOnce(null)
  mockIPC((command) => {
    if (command === "plugin:app|version") return "0.1.0"
    if (command === "plugin:updater|check") return check()
    throw new Error(`Unexpected command ${command}`)
  })
  renderDesktop()

  const user = userEvent.setup()
  await user.click(screen.getByRole("button", { name: "检查更新" }))
  expect((await screen.findByRole("alert")).textContent).toContain("检查更新失败")
  await user.click(screen.getByRole("button", { name: "重新检查" }))
  await screen.findByText("已是最新版本")
  expect(screen.queryByRole("alert")).toBeNull()
})
