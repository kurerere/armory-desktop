import type { InstallPhase, InstallTaskResult } from "./types"

const phaseSteps: Record<Extract<InstallPhase, string>, readonly [1 | 2 | 3 | 4, string]> = {
  check_manifest: [1, "正在核对安装能力"],
  read_inventory: [1, "正在检查设备已装版本"],
  pre_check: [1, "正在检查兼容性"],
  dependencies: [1, "正在解析依赖"],
  download: [2, "正在下载制品"],
  collect: [2, "正在核对安装文件"],
  pack: [2, "正在打包"],
  connect_for_install: [3, "正在连接设备安装会话"],
  prepare_lock_directory: [3, "正在准备设备锁目录"],
  open_lock_session: [3, "正在建立设备锁会话"],
  lock: [3, "正在获取设备锁"],
  verify_lock_owner: [3, "正在核实设备锁持有者"],
  recheck_inventory: [3, "正在重新读取已安装版本清单"],
  check_install_plan: [3, "正在核对安装版本和依赖"],
  upload: [3, "正在上传到设备"],
  prepare_upload: [3, "正在准备设备上传目录和传输方式"],
  prepare_hooks: [3, "正在准备安装前脚本"],
  authorize: [3, "等待安装确认"],
  pre_install: [3, "正在执行安装前脚本"],
  unpack: [3, "正在发布制品文件"],
  post_install: [3, "正在执行安装后脚本"],
  finalize: [3, "正在更新设备安装记录"],
  flush: [4, "正在写入并核实设备记录"],
  cleanup: [4, "正在清理与解锁"],
}

function countedInstallStep(label: string, count: { completed: number; total: number }): string {
  return `[3/4] ${label}（${count.completed}/${count.total}）`
}

export function archiveBytes(phase: InstallTaskResult["phase"]) {
  if (!phase || typeof phase !== "object" || !("upload_archive" in phase)) return
  const { completed, total } = phase.upload_archive
  if (Number.isSafeInteger(total) && total > 0 && Number.isSafeInteger(completed) && completed >= 0 && completed <= total) {
    return { completed, total }
  }
}

export function taskDetail(task: InstallTaskResult): string {
  switch (task.status) {
    case "queued":
    case "running": {
      const phase = task.phase
      if (phase && typeof phase === "object") {
        if ("upload_archive" in phase) {
          const bytes = archiveBytes(phase)
          if (!bytes) return "[3/4] 正在上传安装归档"
          const { completed, total } = bytes
          const size = total >= 1048576 ? `${(total / 1048576).toFixed(1)} MiB` : `${Math.ceil(total / 1024)} KiB`
          return `[3/4] 正在上传安装归档（${Math.floor(100 * completed / total)}% · 共 ${size}）`
        }
        if ("read_records" in phase) return countedInstallStep("正在读取设备安装记录", phase.read_records)
        if ("pack_files" in phase) return countedInstallStep("正在打包安装文件", phase.pack_files)
        if ("upload_files" in phase) return countedInstallStep("正在逐项传输安装文件", phase.upload_files)
        if ("backup_files" in phase) return countedInstallStep("正在备份旧版本文件", phase.backup_files)
        return countedInstallStep("正在检查目标文件路径", phase.inspect_paths)
      }
      const step = phase && phaseSteps[phase]
      return step ? `[${step[0]}/4] ${step[1]}` : task.message
    }
    case "failed":
    case "cancelled":
    case "unconfirmed":
      return task.message
    default:
      return ""
  }
}
