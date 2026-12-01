import {
  AlertDialog,
  AlertDialogBackdrop,
  AlertDialogClose,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogTitle,
} from "@ui-sdk/solid/alert-dialog"
import { Show } from "solid-js"
import { isTauriRuntime } from "../lib/armory-api"
import type { DeviceUpgrades } from "../lib/device-upgrades"

export function UpgradePackageDialog(props: { upgrades: DeviceUpgrades }) {
  return <Show when={props.upgrades.plan()} keyed>{(plan) =>
    <AlertDialog open onOpenChange={(open, details) => {
      if (open) return
      if (details.returnValue === "confirm") void props.upgrades.confirm()
      else props.upgrades.cancel()
    }}>
      <AlertDialogBackdrop />
      <AlertDialogContent class="modal-panel" initialFocus="[data-upgrade-cancel]">
        <div class="modal-header">
          <AlertDialogTitle>升级软件包</AlertDialogTitle>
        </div>
        <div class="modal-body">
          <AlertDialogDescription class="flex flex-col gap-1.5 break-all">
            <span class="mono font-semibold">{plan.target.spec}</span>
            <span>设备：{plan.device.alias}</span>
            <span>镜像源：{plan.target.repoAlias} · {plan.target.repoUrl}</span>
            <span class="mono">v{plan.pkg.version} → v{plan.version}</span>
          </AlertDialogDescription>
        </div>
        <div class="modal-footer">
          <AlertDialogClose class="ghost-btn" value="cancel" data-upgrade-cancel>取消</AlertDialogClose>
          <AlertDialogClose class="primary-btn" value="confirm"
            data-agent-confirm={`在 ${plan.device.alias} 上升级至 ${plan.target.spec}`}>
            {isTauriRuntime() ? "开始升级" : "模拟升级"}
          </AlertDialogClose>
        </div>
      </AlertDialogContent>
    </AlertDialog>
  }</Show>
}
