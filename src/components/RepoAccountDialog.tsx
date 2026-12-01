import { Button } from "@ui-sdk/solid/button"
import {
  Dialog,
  DialogBackdrop,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogTitle,
  DialogTrigger,
} from "@ui-sdk/solid/dialog"
import { Field, FieldLabel } from "@ui-sdk/solid/field"
import { Input } from "@ui-sdk/solid/input"
import { Show, createSignal } from "solid-js"
import { ConfirmIdentityOrigin, getAccountStatus, loginAccount, logoutAccount, saveRepoToken } from "../lib/armory-api"
import type { AccountStatus, RepoEntry } from "../lib/types"
import { AccountIcon, CrossIcon } from "./Icons"
import { IconAction } from "./IconAction"

interface RepoAccountDialogProps {
  readonly repo: RepoEntry
  readonly status: AccountStatus | null
  readonly statusError: string
  readonly onStatusChange: (status: AccountStatus) => void
}

export function RepoAccountDialog(props: RepoAccountDialogProps) {
  const [open, setOpen] = createSignal(false)
  const [username, setUsername] = createSignal("")
  const [password, setPassword] = createSignal("")
  const [token, setToken] = createSignal("")
  const [busy, setBusy] = createSignal(false)
  const [error, setError] = createSignal("")
  const [challenge, setChallenge] = createSignal<{ repo: string; url: string; origin: string } | null>(null)
  const loginOrigin = () => {
    const value = challenge()
    return value && value.repo === props.repo.alias && value.url === props.repo.url ? value.origin : undefined
  }
  const signedIn = () => props.status?.loggedIn && props.status.valid !== false

  function changeOpen(next: boolean) {
    if (!next) {
      setUsername("")
      setPassword("")
      setToken("")
      setChallenge(null)
      setError("")
    }
    setOpen(next)
  }

  async function submit(action: "password" | "token" | "logout" | "verify") {
    if (busy()) return
    setBusy(true)
    setError("")
    const repo = props.repo
    const stillCurrent = () => props.repo.alias === repo.alias && props.repo.url === repo.url
    try {
      const next =
        action === "password"
          ? await loginAccount(
              { repoAlias: repo.alias, username: username(), password: password(), approvedOrigin: loginOrigin() },
              [repo]
            )
          : action === "token"
            ? await saveRepoToken({ alias: repo.alias, token: token() }, [repo])
            : action === "verify"
              ? await getAccountStatus(repo.alias, [repo], props.status?.verificationOrigin)
              : await logoutAccount(repo.alias, [repo])
      if (!stillCurrent()) return
      props.onStatusChange(next)
      setChallenge(null)
      setPassword("")
      setToken("")
      if (action === "verify" && next.valid === null) {
        setError("未能确认凭据状态")
      } else if (action !== "logout" && (!next.loggedIn || next.valid === false)) {
        setError(next.message || "登录未通过，请检查凭据。")
      } else {
        changeOpen(false)
      }
    } catch (reason) {
      if (!stillCurrent()) return
      if (reason instanceof ConfirmIdentityOrigin) {
        setChallenge({ repo: repo.alias, url: repo.url, origin: reason.origin })
      } else {
        setError(reason instanceof Error ? reason.message : String(reason))
      }
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open={open()} onOpenChange={changeOpen} dismissible={!busy()}>
      <IconAction
        label={signedIn() ? `管理镜像源账号 ${props.repo.alias}` : `登录镜像源 ${props.repo.alias}`}
        tip={signedIn() ? "管理账号" : "登录"}
        render={(attrs) => <DialogTrigger {...attrs} />}
      >
        <AccountIcon />
      </IconAction>
      <DialogBackdrop />
      <DialogContent class="modal-panel" initialFocus={signedIn() ? "content" : undefined}>
        <div class="modal-header">
          <DialogTitle class="min-w-0 truncate text-[14px] font-semibold text-[var(--fg)]">
            {signedIn() ? "镜像源账号" : "登录镜像源"} · {props.repo.alias}
          </DialogTitle>
          <DialogDescription class="sr-only">{props.repo.url}</DialogDescription>
        </div>
        <div class="modal-body flex flex-col gap-4">
          <Show
            when={!signedIn()}
            fallback={
              <div class="flex flex-wrap items-center justify-between gap-3">
                <span class="mono min-w-0 break-all text-[13px] text-[var(--fg)]">
                  {props.status?.username || props.status?.namespace || "已保存凭据"}
                </span>
                <Show when={props.status?.verificationOrigin}>
                  {(origin) => <Button class="action-btn" disabled={busy()} onClick={() => void submit("verify")}>
                    向 {origin()} 验证凭据
                  </Button>}
                </Show>
              </div>
            }
          >
            <form
              class="flex flex-col gap-3"
              onSubmit={(event) => {
                event.preventDefault()
                void submit("password")
              }}
            >
              <Field name="username">
                <FieldLabel class="text-[12.5px] text-[var(--fg-secondary)]">用户名</FieldLabel>
                <Input
                  autocomplete="username"
                  class="field-input"
                  value={username()}
                  onValueChange={setUsername}
                  disabled={busy()}
                  required
                />
              </Field>
              <Field name="password">
                <FieldLabel class="text-[12.5px] text-[var(--fg-secondary)]">密码</FieldLabel>
                <Input
                  autocomplete="current-password"
                  type="password"
                  class="field-input"
                  value={password()}
                  onValueChange={setPassword}
                  disabled={busy()}
                  required
                />
              </Field>
              <Show when={loginOrigin()}>
                {(origin) => <div role="status" class="mono break-all text-[var(--fg-secondary)]">认证服务器：{origin()}</div>}
              </Show>
              <div class="flex justify-end">
                <Button type="submit" class="primary-btn" disabled={busy() || !username().trim() || !password()}>
                  {loginOrigin() ? "向此服务器登录" : "登录"}
                </Button>
              </div>
            </form>
            <form
              class="flex items-end gap-2 border-t border-[var(--line)] pt-4"
              onSubmit={(event) => {
                event.preventDefault()
                void submit("token")
              }}
            >
              <Field class="min-w-0 flex-1">
                <FieldLabel class="text-[12.5px] text-[var(--fg-secondary)]">Access Token</FieldLabel>
                <Input type="password" class="field-input mono" value={token()} onValueChange={setToken} disabled={busy()} required />
              </Field>
              <Button type="submit" class="action-btn shrink-0" disabled={busy() || !token().trim()}>
                保存 Token
              </Button>
            </form>
          </Show>
          <Show when={error() || (!props.status && props.statusError) || (props.status?.valid === false ? "凭据已失效" : "")}>
            {(message) => (
              <div class="flex items-start gap-2 text-[12.5px] text-[var(--status-red)]" role="status">
                <CrossIcon class="shrink-0" />
                <span class="min-w-0 break-words">{message()}</span>
              </div>
            )}
          </Show>
        </div>
        <div class="modal-footer">
          <Show when={props.status?.loggedIn}>
            <Button
              class="ghost-btn"
              data-variant="destructive"
              disabled={busy()}
              onClick={() => void submit("logout")}
            >
              退出登录
            </Button>
          </Show>
          <DialogClose class="ghost-btn ml-auto" disabled={busy()}>关闭</DialogClose>
        </div>
      </DialogContent>
    </Dialog>
  )
}
