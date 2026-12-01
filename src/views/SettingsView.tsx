import { Button } from "@ui-sdk/solid/button"
import { Field, FieldLabel } from "@ui-sdk/solid/field"
import { Input } from "@ui-sdk/solid/input"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectItemIndicator,
  SelectTrigger,
  SelectValue,
} from "@ui-sdk/solid/select"
import { For, Show, createEffect, createSignal } from "solid-js"
import type {
  DesktopSettings,
  DesktopSettingsPatch,
  HttpRedirectGrant,
  ThemePreference,
} from "../lib/types"
import { AppUpdateSection } from "../components/AppUpdateSection"
import type { AppUpdater } from "../lib/app-updater"

export interface SettingsViewProps {
  settings: DesktopSettings | null
  theme: ThemePreference
  pendingMutation: "save" | "revoke" | null
  onSaveSettings: (patch: DesktopSettingsPatch) => Promise<void>
  onRevokeGrant: (grant: HttpRedirectGrant) => Promise<void>
  onThemeChange: (theme: ThemePreference) => void
  updater?: AppUpdater
}

const themeOptions: { value: ThemePreference; label: string }[] = [
  { value: "system", label: "跟随系统" },
  { value: "light", label: "浅色模式" },
  { value: "dark", label: "深色模式" },
]

export function SettingsView(props: SettingsViewProps) {
  const [cachePathDraft, setCachePathDraft] = createSignal("")
  const grants = () => props.settings?.httpRedirectGrants ?? []

  createEffect(
    () => props.settings?.localRepoCachePath,
    (cachePath) => {
      setCachePathDraft(cachePath ?? "")
    }
  )

  function handleSaveCachePath(event: SubmitEvent) {
    event.preventDefault()
    void props.onSaveSettings({ localRepoCachePath: cachePathDraft().trim() })
  }

  return (
    <div class="record-list page-cards">
      <header class="flex items-center justify-between gap-3">
        <h1 class="text-[20px] font-semibold tracking-tight text-[var(--fg)]">
          设置
        </h1>
      </header>

      <section class="list-card settings-card">
        <h2 class="text-[14px] font-semibold text-[var(--fg)]">
          制品下载
        </h2>

        <form class="flex items-end gap-2.5" onSubmit={handleSaveCachePath}>
          <Field class="min-w-0 flex-1">
            <FieldLabel class="text-[12.5px] text-[var(--fg-secondary)]">
              本地缓存路径
            </FieldLabel>
            <Input
              value={cachePathDraft()}
              onValueChange={setCachePathDraft}
              disabled={!props.settings}
              placeholder="默认路径"
              class="field-input mono"
            />
          </Field>
          <Button
            type="submit"
            class="action-btn shrink-0"
            disabled={!props.settings || props.pendingMutation !== null}
          >
            {props.pendingMutation === "save" ? "保存中..." : "保存路径"}
          </Button>
        </form>

        <Show when={grants().length > 0}>
          <div class="border-t border-[var(--line)] pt-4">
            <h3 class="text-[13px] font-semibold text-[var(--fg)]">HTTP 取件授权</h3>
            <ul class="mt-2 divide-y divide-[var(--line)]">
              <For each={grants()}>
                {(grant) => (
                  <li class="flex items-center gap-3 py-2.5">
                    <dl class="grid min-w-0 flex-1 grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 text-[12.5px]">
                      <dt class="text-[var(--fg-secondary)]">镜像</dt>
                      <dd class="mono wrap-anywhere text-[var(--fg)]">{grant.mirror}</dd>
                      <dt class="text-[var(--fg-secondary)]">取件服务器</dt>
                      <dd class="mono wrap-anywhere text-[var(--fg)]">{grant.destination}</dd>
                    </dl>
                    <Button
                      class="ghost-btn shrink-0"
                      aria-label={`撤销授权 ${grant.mirror} → ${grant.destination}`}
                      disabled={props.pendingMutation !== null}
                      onClick={() => void props.onRevokeGrant(grant)}
                    >
                      撤销授权
                    </Button>
                  </li>
                )}
              </For>
            </ul>
          </div>
        </Show>
      </section>

      <section class="list-card settings-card">
        <Field class="flex flex-row items-center justify-between gap-3">
          <FieldLabel class="shrink-0 text-[14px] font-semibold text-[var(--fg)]">
            外观
          </FieldLabel>
          <Select
            items={themeOptions}
            value={props.theme}
            onValueChange={(next) => {
              if (
                next === "system" ||
                next === "light" ||
                next === "dark"
              ) {
                props.onThemeChange(next)
              }
            }}
          >
            <SelectTrigger class="w-40 max-w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <For each={themeOptions}>
                {(option) => (
                  <SelectItem value={option.value}>
                    {option.label}
                    <SelectItemIndicator />
                  </SelectItem>
                )}
              </For>
            </SelectContent>
          </Select>
        </Field>
      </section>

      <Show when={props.updater}>
        {(updater) => <AppUpdateSection updater={updater()} />}
      </Show>
    </div>
  )
}
