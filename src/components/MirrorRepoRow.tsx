import {
  AlertDialog,
  AlertDialogBackdrop,
  AlertDialogClose,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@ui-sdk/solid/alert-dialog"
import { DialogTrigger, type createDialogController } from "@ui-sdk/solid/dialog"
import { Show, createEffect, createSignal } from "solid-js"
import { getAccountStatus } from "../lib/armory-api"
import type { AccountStatus, RepoEntry } from "../lib/types"
import { AccountIcon, EditIcon, TrashIcon } from "./Icons"
import { StatusDot } from "./StatusDot"
import { IconAction } from "./IconAction"
import { RepoAccountDialog } from "./RepoAccountDialog"

interface MirrorRepoRowProps {
  readonly repo: RepoEntry
  readonly canRemove: boolean
  readonly editor: ReturnType<typeof createDialogController<RepoEntry>>
  readonly onRemove: (alias: string) => Promise<void>
  readonly onCredentialsChange: (alias: string) => void
}

export function MirrorRepoRow(props: MirrorRepoRowProps) {
  const [account, setAccount] = createSignal<AccountStatus | null>()
  const [statusError, setStatusError] = createSignal("")
  const username = () => {
    const current = account()
    return current?.loggedIn && current.valid !== false && (current.username || current.namespace)
  }

  createEffect(
    () => props.repo,
    (repo) => {
      let current = true
      setAccount(undefined)
      setStatusError("")
      void getAccountStatus(repo.alias, [repo]).then(
        (next) => {
          if (current) setAccount((existing) => existing ?? next)
        },
        (reason: unknown) => {
          if (current && !account()) {
            setStatusError(reason instanceof Error ? reason.message : String(reason))
            setAccount(null)
          }
        }
      )
      return () => { current = false }
    }
  )

  return (
    <div class="list-row list-row-interactive">
      <div class="min-w-0 flex-1">
        <div class="flex flex-wrap items-center gap-2">
          <span class="inline-flex min-w-0 max-w-full items-center gap-1">
            <span class="mono truncate text-[13.5px] font-semibold text-[var(--fg)]">
              {props.repo.alias}
            </span>
            <StatusDot active={props.repo.healthy === true}
              label={props.repo.healthy == null ? "镜像源状态未知" : props.repo.healthy ? "镜像源正常" : "镜像源异常"} />
          </span>
          <Show when={account() === undefined}>
            <span
              class="badge-pill skeleton-shimmer w-14 max-w-full"
              role="progressbar"
              aria-label={`正在加载 ${props.repo.alias} 的账号`}
            >
              <span class="h-[1lh]" />
            </span>
          </Show>
          <Show when={username()}>
            {(name) => (
              <span class="badge-pill mono max-w-full" title={name()}>
                <AccountIcon class="shrink-0" size={11} />
                <span class="truncate">{name()}</span>
              </span>
            )}
          </Show>
        </div>
        <div class="mono mt-1 truncate text-[12px] text-[var(--ctl-fg)]">
          {props.repo.url}
        </div>
      </div>
      <div class="flex shrink-0 items-center gap-1.5">
        <RepoAccountDialog
          repo={props.repo}
          status={account() ?? null}
          statusError={statusError()}
          onStatusChange={(status) => {
            setAccount(status)
            props.onCredentialsChange(props.repo.alias)
          }}
        />
        <IconAction label={`编辑镜像源 ${props.repo.alias}`} tip="编辑"
          render={(attrs) => <DialogTrigger {...attrs} controller={props.editor} payload={props.repo} />}
        >
          <EditIcon />
        </IconAction>
        <AlertDialog>
          <IconAction label={`删除镜像源 ${props.repo.alias}`} tip="删除" destructive
            unavailable={props.canRemove ? undefined : "至少保留一个镜像源"}
            render={(attrs) => <AlertDialogTrigger {...attrs} />}
          >
            <TrashIcon />
          </IconAction>
          <AlertDialogBackdrop />
          <AlertDialogContent class="modal-panel">
            <div class="modal-header">
              <AlertDialogTitle class="text-[14px] font-semibold text-[var(--fg)]">
                删除镜像源 {props.repo.alias}
              </AlertDialogTitle>
            </div>
            <div class="modal-body">
              <AlertDialogDescription class="text-[13px] text-[var(--fg-secondary)]">
                确认移除镜像源 <span class="mono">{props.repo.alias}</span>（
                <span class="mono">{props.repo.url}</span>）吗？
              </AlertDialogDescription>
            </div>
            <div class="modal-footer">
              <AlertDialogClose class="ghost-btn" value="cancel">取消</AlertDialogClose>
              <AlertDialogClose
                class="danger-btn"
                data-variant="solid"
                value="confirm"
                action={() => props.onRemove(props.repo.alias)}
              >
                确认删除
              </AlertDialogClose>
            </div>
          </AlertDialogContent>
        </AlertDialog>
      </div>
    </div>
  )
}
