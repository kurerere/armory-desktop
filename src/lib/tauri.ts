import { invoke, isTauri } from "@tauri-apps/api/core"

export interface AppInfo {
  name: string
  version: string
  os: string
  arch: string
}

const browserFallbackInfo: AppInfo = {
  name: "armory-desktop",
  version: "0.1.0",
  os: "web",
  arch: "unknown",
}

export async function getAppInfo(): Promise<AppInfo> {
  if (!isTauri()) {
    return browserFallbackInfo
  }
  return invoke<AppInfo>("app_info")
}

export async function runEcho(input: string): Promise<string> {
  if (!isTauri()) {
    return `echo: ${input.trim()}`
  }
  return invoke<string>("echo_command", { input })
}
