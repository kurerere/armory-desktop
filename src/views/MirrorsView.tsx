import { Button } from "@ui-sdk/solid/button"
import {
  createDialogController, Dialog, DialogBackdrop, DialogClose, DialogContent, DialogTitle, DialogTrigger,
} from "@ui-sdk/solid/dialog"
import { Field, FieldLabel } from "@ui-sdk/solid/field"
import { Input } from "@ui-sdk/solid/input"
import { For, Show, createSignal } from "solid-js"
import type { RepoEntry, RepoMutationRequest } from "../lib/types"
import { PlusIcon, RefreshIcon } from "../components/Icons"
import { MirrorRepoRow } from "../components/MirrorRepoRow"
import { IconAction } from "../components/IconAction"

export interface MirrorsViewProps {
  repos: RepoEntry[]
  loading: boolean
  onRefresh: () => void
  onSaveRepo: (input: RepoMutationRequest) => Promise<void>
  onRemoveRepo: (alias: string) => Promise<void>
  onCredentialsChange: (alias: string) => void
}

export function MirrorsView(props: MirrorsViewProps) {
  const editor = createDialogController<RepoEntry>()
  const [alias, setAlias] = createSignal("")
  const [url, setUrl] = createSignal("")
  const [saving, setSaving] = createSignal(false)
  const [saveError, setSaveError] = createSignal("")

  function initForm(open: boolean) {
    if (!open) return
    const repo = editor.getPayload()
    setSaveError("")
    setAlias(repo?.alias ?? "")
    setUrl(repo?.url ?? "")
  }

  async function handleSubmit(event: SubmitEvent) {
    event.preventDefault()
    if (saving() || !alias().trim() || !url().trim()) return
    setSaving(true)
    setSaveError("")
    try {
      await props.onSaveRepo({
        alias: alias().trim(),
        url: url().trim(),
        previous: editor.getPayload(),
      })
      editor.close()
    } catch (reason) {
      setSaveError(reason instanceof Error ? reason.message : String(reason))
    } finally {
      setSaving(false)
    }
  }

  return (
    <div class="flex flex-col gap-5">
      <header class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex items-baseline gap-3">
          <h1 class="text-[20px] font-semibold tracking-tight text-[var(--fg)]">
            镜像源
          </h1>
          <span class="tabular text-[12px] text-[var(--ctl-fg)]">
            共 {props.repos.length} 个配置
          </span>
        </div>

        <div class="flex items-center gap-2">
          <IconAction label="刷新" disabled={props.loading} onClick={props.onRefresh}>
            <RefreshIcon class={props.loading ? "animate-spin" : ""} />
          </IconAction>
          <IconAction label="新增镜像源" render={(attrs) => <DialogTrigger {...attrs} controller={editor} />}>
            <PlusIcon />
          </IconAction>
        </div>
      </header>

      <div class="record-list">
        <For each={props.repos}>
          {(repo) => (
            <MirrorRepoRow
              repo={repo}
              canRemove={props.repos.length > 1}
              editor={editor}
              onRemove={props.onRemoveRepo}
              onCredentialsChange={props.onCredentialsChange}
            />
          )}
        </For>
      </div>

      <Dialog controller={editor} onOpenChange={initForm} dismissible={!saving()}>
        <DialogBackdrop />
        <DialogContent class="modal-panel">
          <div class="modal-header">
            <DialogTitle class="min-w-0 truncate text-[14px] font-semibold text-[var(--fg)]">
              {editor.getPayload() ? `编辑镜像源 · ${editor.getPayload()?.alias}` : "新增镜像源"}
            </DialogTitle>
          </div>
          <form class="flex min-h-0 flex-col" onSubmit={handleSubmit}>
            <div class="modal-body flex flex-col gap-3">
              <Field name="alias">
                <FieldLabel class="text-[12.5px] text-[var(--fg-secondary)]">别名</FieldLabel>
                <Input value={alias()} onValueChange={setAlias} autocomplete="off" required
                  placeholder="例如 team-mirror" disabled={saving()} class="field-input mono" />
              </Field>
              <Field name="url">
                <FieldLabel class="text-[12.5px] text-[var(--fg-secondary)]">仓库 URL</FieldLabel>
                <Input value={url()} onValueChange={setUrl} type="url" autocomplete="off" required
                  placeholder="https://repo.example.com" disabled={saving()} class="field-input mono" />
              </Field>
              <Show when={saveError()}>
                <div class="text-[12.5px] text-[var(--status-red)]" role="alert">{saveError()}</div>
              </Show>
            </div>
            <div class="modal-footer">
              <DialogClose type="button" class="ghost-btn" disabled={saving()}>取消</DialogClose>
              <Button type="submit" class="primary-btn" disabled={saving()}>
                {saving() ? "保存中…" : "保存镜像源"}
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  )
}
