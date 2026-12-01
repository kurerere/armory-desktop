import { cleanup, render, screen, waitFor } from "@solidjs/testing-library"
import { clearMocks, mockIPC, mockWindows } from "@tauri-apps/api/mocks"
import userEvent from "@testing-library/user-event"
import { afterEach, expect, test, vi } from "vitest"
import { WindowTitlebar } from "./WindowTitlebar"

afterEach(() => {
  clearMocks()
  vi.unstubAllGlobals()
})

function desktop(handler: Parameters<typeof mockIPC>[0]) {
  vi.stubGlobal("isTauri", true)
  mockWindows("main")
  mockIPC(handler)
}

function button(name: string) {
  return screen.getByRole<HTMLButtonElement>("button", { name })
}

test("keeps native controls outside the drag region and sends actions to the current window", async () => {
  let fullscreen = true
  const handler = vi.fn<Parameters<typeof mockIPC>[0]>((cmd, args) => {
    if (cmd === "plugin:window|is_fullscreen") return fullscreen
    if (cmd === "plugin:window|set_fullscreen" && args && "value" in args) fullscreen = Boolean(args.value)
  })
  desktop(handler)
  const user = userEvent.setup()
  const onError = vi.fn()
  render(() => <WindowTitlebar onError={onError} />)

  const header = screen.getByRole("banner", { name: "窗口标题栏" })
  const logo = screen.getByRole<HTMLImageElement>("img", { name: "Armory Desktop" })
  expect(header.querySelector(".window-drag-region[data-tauri-drag-region]")?.contains(logo)).toBe(true)
  expect(logo.draggable).toBe(false)
  for (const control of screen.getAllByRole("button")) {
    expect(control.closest("[data-tauri-drag-region]")).toBeNull()
    expect(control.getAttribute("title")).toBe(control.getAttribute("aria-label"))
  }
  const exit = await screen.findByRole("button", { name: "退出全屏" })
  const exitPath = exit.querySelector("path")?.getAttribute("d")
  await user.click(exit)
  expect(handler).toHaveBeenCalledWith("plugin:window|set_fullscreen", { label: "main", value: false })
  const enter = await screen.findByRole("button", { name: "全屏" })
  expect(enter.querySelector("path")?.getAttribute("d")).not.toBe(exitPath)
  await user.click(enter)
  expect(handler).toHaveBeenCalledWith("plugin:window|set_fullscreen", { label: "main", value: true })
  await user.click(button("最小化"))
  await user.click(button("关闭窗口"))
  expect(handler).toHaveBeenCalledWith("plugin:window|minimize", { label: "main" })
  expect(handler).toHaveBeenCalledWith("plugin:window|close", { label: "main" })
  expect(onError).not.toHaveBeenCalled()
})

test("rereads the native state after external changes and before toggling it", async () => {
  let fullscreen = false
  const handler = vi.fn<Parameters<typeof mockIPC>[0]>((cmd) => {
    if (cmd === "plugin:window|is_fullscreen") return fullscreen
  })
  desktop(handler)
  render(() => <WindowTitlebar onError={vi.fn()} />)
  fullscreen = true
  window.dispatchEvent(new Event("resize"))
  await screen.findByRole("button", { name: "退出全屏" })

  fullscreen = false
  await userEvent.setup().click(button("退出全屏"))
  expect(handler).toHaveBeenCalledWith("plugin:window|set_fullscreen", { label: "main", value: true })
  await screen.findByRole("button", { name: "全屏" })
  cleanup()
  handler.mockClear()
  window.dispatchEvent(new Event("resize"))
  window.dispatchEvent(new Event("focus"))
  expect(handler).not.toHaveBeenCalled()
})

test("reports a native rejection without switching the displayed state", async () => {
  desktop((cmd) => {
    if (cmd === "plugin:window|is_fullscreen") return false
    throw new Error("拒绝操作")
  })
  const onError = vi.fn()
  render(() => <WindowTitlebar onError={onError} />)
  await userEvent.setup().click(button("全屏"))
  await waitFor(() => expect(onError).toHaveBeenCalledWith("切换全屏失败：拒绝操作"))
  expect(button("全屏").title).toBe("全屏")
})

test("browser preview disables native controls and follows the document's fullscreen state", async () => {
  vi.stubGlobal("isTauri", false)
  const ipc = vi.fn()
  mockIPC(ipc)
  let element: Element | null = null
  const request = vi.fn(async () => { element = document.documentElement })
  const exit = vi.fn(async () => { element = null })
  Object.defineProperties(document, {
    fullscreenEnabled: { configurable: true, value: true },
    fullscreenElement: { configurable: true, get: () => element },
    exitFullscreen: { configurable: true, value: exit },
  })
  Object.defineProperty(document.documentElement, "requestFullscreen", { configurable: true, value: request })
  try {
    const user = userEvent.setup()
    render(() => <WindowTitlebar onError={vi.fn()} />)
    expect(button("最小化").disabled).toBe(true)
    expect(button("关闭窗口").disabled).toBe(true)
    await user.click(button("全屏"))
    expect(request).toHaveBeenCalledOnce()
    await user.click(await screen.findByRole("button", { name: "退出全屏" }))
    expect(exit).toHaveBeenCalledOnce()
    await screen.findByRole("button", { name: "全屏" })
    element = document.documentElement
    document.dispatchEvent(new Event("fullscreenchange"))
    await screen.findByRole("button", { name: "退出全屏" })
    element = null
    document.dispatchEvent(new Event("fullscreenchange"))
    await screen.findByRole("button", { name: "全屏" })
    expect(ipc).not.toHaveBeenCalled()
  } finally {
    Reflect.deleteProperty(document.documentElement, "requestFullscreen")
    for (const key of ["fullscreenEnabled", "fullscreenElement", "exitFullscreen"]) Reflect.deleteProperty(document, key)
  }
})
