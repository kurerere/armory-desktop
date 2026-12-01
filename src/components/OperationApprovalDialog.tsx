import { RetainedFiles } from "./RetainedFiles"
import {
  AlertDialog,
  AlertDialogBackdrop,
  AlertDialogClose,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogTitle,
} from "@ui-sdk/solid/alert-dialog"
import { For, Show, createSignal } from "solid-js"
import { answerOperationApproval } from "../lib/armory-api"
import type { OperationApprovalEvent } from "../lib/types"

type Request = Exclude<OperationApprovalEvent, { kind: "closed" }>
type Answer = (id: string, allow: boolean, remember?: true, choiceIndex?: number) => void

export function useOperationApproval(onError: (message: string) => void) {
  const [requests, setRequests] = createSignal<Request[]>([])

  function onEvent(event: OperationApprovalEvent) {
    setRequests((pending) => event.kind === "closed"
      ? pending.filter((item) => item.id !== event.id)
      : [...pending, event])
  }

  const answer: Answer = (id, allow, remember, choiceIndex) => {
    if (requests()[0]?.id !== id) return
    onEvent({ kind: "closed", id })
    const reply = choiceIndex === undefined
      ? remember ? answerOperationApproval(id, allow, remember) : answerOperationApproval(id, allow)
      : answerOperationApproval(id, allow, undefined, choiceIndex)
    void reply.catch((reason) => {
      onError(reason instanceof Error ? reason.message : String(reason))
    })
  }

  return {
    onEvent,
    dialog: () => (
      <Show when={requests()[0]} keyed>
        {(request) => <OperationApprovalDialog request={request} answer={answer} />}
      </Show>
    ),
  }
}

function actionCopy(request: Request) {
  if (request.kind === "redirect") return {
    title: "允许明文 HTTP 取件？",
    cancel: "取消取件",
    confirm: "仅允许本次",
    agent: `仅允许本次从 ${request.destination} 明文取件`,
  }
  if (request.kind === "bootstrapTool") return {
    title: `安装 SylixOS 工具 ${request.command}？`,
    cancel: "取消操作",
    confirm: "安装工具",
    agent: `在 ${request.device} 上安装缺失的工具 ${request.package}`,
  }
  if (request.kind === "bootstrapArchitecture") return {
    title: "选择 SylixOS 架构",
    cancel: "取消操作",
  }
  if (request.kind === "installDependencies") return {
    title: "安装依赖软件包？",
    cancel: "取消安装",
    confirm: "继续安装",
    agent: `在 ${request.device} 上安装列出的依赖软件包`,
  }
  if (request.kind === "keepNewerDependency") return {
    title: "保留较新的依赖版本？",
    cancel: "取消安装",
    confirm: "跳过此依赖",
    agent: `保留 ${request.device} 上的 ${request.current} 并继续安装`,
  }
  if (request.kind === "upgradePlan") return {
    title: "执行最终安装计划？",
    cancel: "取消安装",
    confirm: "执行计划",
    agent: `在 ${request.device} 上执行列出的 ${request.actions.length} 项安装计划操作`,
  }
  if (request.kind === "upgrade") return {
    title: "升级已安装的软件包？",
    cancel: request.isMain ? "取消安装" : "跳过此升级",
    confirm: "确认升级",
    agent: `在 ${request.device} 上将 ${request.current} 升级为 ${request.target}`,
  }
  if (request.kind === "overwrite") return {
    title: "覆盖设备上已有的文件？",
    cancel: "取消安装",
    confirm: "仅本次覆盖",
    agent: `允许 ${request.package} 本次覆盖 ${request.device} 上列出的 ${request.paths.length} 个文件`,
  }
  return {
    title: "安装记录不一致，继续安装？",
    cancel: "取消操作",
    confirm: "继续安装",
    agent: `按登记目录身份继续安装 ${request.package}`,
  }
}

function OperationApprovalDialog(props: { request: Request; answer: Answer }) {
  const request = props.request
  const redirect = request.kind === "redirect"
  const copy = actionCopy(request)
  return (
    <AlertDialog open onOpenChange={(next, details) => {
      if (next) return
      if (request.kind === "bootstrapArchitecture") {
        const result = details.returnValue
        const index = request.architectures.findIndex((_, idx) => result === `arch:${idx}`)
        if (index === -1) props.answer(request.id, false)
        else props.answer(request.id, true, undefined, index)
      } else if (redirect && details.returnValue === "remember") props.answer(request.id, true, true)
      else props.answer(request.id, details.returnValue === "confirm")
    }}>
      <AlertDialogBackdrop />
      <AlertDialogContent class="modal-panel" initialFocus="[data-approval-cancel]">
        <div class="modal-header">
          <AlertDialogTitle class="text-[14px] font-semibold text-[var(--fg)]">
            {copy.title}
          </AlertDialogTitle>
        </div>
        <div class="modal-body">
          {request.kind === "redirect" ? (
            <AlertDialogDescription class="flex flex-col gap-1.5 text-[13px] text-[var(--fg-secondary)]">
              <span class="break-all text-[var(--fg)]">
                {request.package}{request.device ? ` · ${request.device}` : ""}
              </span>
              <span>镜像：<span class="mono break-all">{request.mirror}</span></span>
              <span>取件服务器：<span class="mono break-all">{request.destination}</span></span>
              <span>连接未加密，不会转发镜像登录凭据。</span>
            </AlertDialogDescription>
          ) : request.kind === "bootstrapTool" ? (
            <AlertDialogDescription class="break-all text-[13px] text-[var(--fg)]">
              {request.package} · {request.device}
            </AlertDialogDescription>
          ) : request.kind === "bootstrapArchitecture" ? (
            <>
              <AlertDialogDescription class="break-all text-[13px] text-[var(--fg)]">
                {request.package} · {request.device}
              </AlertDialogDescription>
              <ul class="mt-3 flex flex-col gap-1.5" aria-label="候选架构">
                <For each={request.architectures}>
                  {(arch, index) => (
                    <li>
                      <AlertDialogClose class="ghost-btn mono w-full justify-start" value={`arch:${index()}`}
                        data-agent-confirm={`以 ${arch} 架构在 ${request.device} 上安装 ${request.package}`}>
                        {arch}
                      </AlertDialogClose>
                    </li>
                  )}
                </For>
              </ul>
            </>
          ) : request.kind === "installDependencies" ? (
            <>
              <AlertDialogDescription>设备：{request.device}</AlertDialogDescription>
              <ul class="mt-3 space-y-1.5 text-[13px]" aria-label="需要安装的依赖">
                <For each={request.packages}>{(spec) => <li class="mono break-all">{spec}</li>}</For>
              </ul>
            </>
          ) : request.kind === "keepNewerDependency" ? (
            <AlertDialogDescription class="flex flex-col gap-1.5 text-[13px] text-[var(--fg-secondary)]">
              <span>设备：{request.device}</span>
              <span class="break-all">已安装 <code>{request.current}</code></span>
              <span class="break-all">所需依赖 <code>{request.target}</code></span>
            </AlertDialogDescription>
          ) : request.kind === "upgradePlan" ? (
            <>
              <AlertDialogDescription class="text-[13px] text-[var(--fg-secondary)]">
                设备：{request.device}。计划开始执行后无法撤销。
              </AlertDialogDescription>
              <ol class="mt-3 list-decimal space-y-1.5 ps-5 text-[13px]" aria-label="最终安装计划">
                <For each={request.actions}>{(action) => <li class="mono break-all">{action}</li>}</For>
              </ol>
            </>
          ) : request.kind === "upgrade" ? (
            <>
              <AlertDialogDescription class="flex flex-col gap-1.5 text-[13px] text-[var(--fg-secondary)]">
                <span>设备：{request.device}</span>
                <span class="mono break-all text-[var(--fg)]">{request.current} → {request.target}</span>
                <Show when={request.dependents.length > 0}>
                  <span>以下已安装的软件包依赖当前版本，升级可能破坏它们的依赖关系。</span>
                </Show>
              </AlertDialogDescription>
              <Show when={request.dependents.length > 0}>
                <ul class="mt-3 space-y-1.5 text-[13px]" aria-label="依赖当前版本的已安装软件包">
                  <For each={request.dependents}>{(spec) => <li class="mono break-all">{spec}</li>}</For>
                </ul>
              </Show>
            </>
          ) : request.kind === "overwrite" ? (
            <>
              <AlertDialogDescription class="break-all text-[13px] text-[var(--fg)]">
                {request.package} · {request.device}
              </AlertDialogDescription>
              <RetainedFiles paths={request.paths} label="将覆盖的文件" />
            </>
          ) : (
            <>
              <AlertDialogDescription class="flex flex-col gap-1.5 text-[13px] text-[var(--fg-secondary)]">
                <span class="break-all text-[var(--fg)]">{request.package} · {request.device}</span>
                <span>本次安装涉及以下设备旧登记。登记目录与记录内的包身份不同。</span>
                <span>按登记目录识别版本。旧记录不会授权覆盖文件，也不会自动修复。</span>
              </AlertDialogDescription>
              <ul class="mt-3 space-y-1.5 text-[13px]" aria-label="不一致的安装记录">
                <For each={request.records}>
                  {(record) => <li class="break-all">
                    <span class="mono text-[var(--fg)]">{record.directory}</span>
                    <span class="block text-[var(--fg-secondary)]">记录内写成 <code class="mono">{record.declared}</code></span>
                    <Show when={record.paths.length > 0}>
                      <RetainedFiles paths={record.paths} label="本次涉及的文件" />
                    </Show>
                  </li>}
                </For>
              </ul>
            </>
          )}
        </div>
        <div class="modal-footer approval-footer">
          <AlertDialogClose class="ghost-btn" value="cancel" data-approval-cancel>{copy.cancel}</AlertDialogClose>
          <Show when={request.kind === "redirect" && request}>
            {(item) => (
              <AlertDialogClose class="ghost-btn" value="remember"
                data-agent-confirm={`记住从镜像 ${item().mirror} 到 ${item().destination} 的明文取件授权`}>
                允许并记住
              </AlertDialogClose>
            )}
          </Show>
          <Show when={copy.confirm}>
            <AlertDialogClose class={redirect || request.kind === "bootstrapTool" ? "primary-btn" : "danger-btn"}
              value="confirm" data-agent-confirm={copy.agent}>
              {copy.confirm}
            </AlertDialogClose>
          </Show>
        </div>
      </AlertDialogContent>
    </AlertDialog>
  )
}
