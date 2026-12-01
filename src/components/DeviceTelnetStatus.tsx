import { createEffect, createSignal } from "solid-js"
import { parseRemoteUrlParts, probeTelnetPort } from "../lib/armory-api"
import { StatusDot } from "./StatusDot"

export function DeviceTelnetStatus(props: { readonly url: string; readonly refreshing: boolean }) {
  const [online, setOnline] = createSignal(false)

  createEffect(
    () => ({ ...parseRemoteUrlParts(props.url), refreshing: props.refreshing }),
    ({ host, telnetPort, refreshing }) => {
      const port = Number(telnetPort)
      setOnline(false)
      if (refreshing || !host || !/^\d{1,5}$/.test(telnetPort) || port < 1 || port > 65535) return

      let current = true
      void probeTelnetPort(host, port).then(
        (result) => {
          if (current) setOnline(result === "reachable")
        },
        () => {
          if (current) setOnline(false)
        }
      )
      return () => { current = false }
    }
  )

  return <StatusDot active={online()} label={online() ? "在线" : "未确认在线"} />
}
