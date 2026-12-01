import { Tooltip, TooltipContent, TooltipTrigger } from "@ui-sdk/solid/tooltip"
import { createSignal, onCleanup } from "solid-js"
import type { NavSection } from "../lib/types"
import {
  DeviceIcon,
  MirrorIcon,
  PackageIcon,
  SettingsIcon,
  SidebarIcon,
} from "./Icons"

export interface SidebarProps {
  activeSection: NavSection
  onSelectSection: (section: NavSection) => void
}

function updateTorchlight(event: PointerEvent) {
  const el = event.currentTarget as HTMLElement
  const rect = el.getBoundingClientRect()
  if (rect.width <= 0 || rect.height <= 0) return
  el.style.setProperty("--mx", `${Math.round(event.clientX - rect.left)}px`)
  el.style.setProperty("--my", `${Math.round(event.clientY - rect.top)}px`)
}

export function Sidebar(props: SidebarProps) {
  const narrow = window.matchMedia?.("(max-width: 639px)")
  const [collapsed, setCollapsed] = createSignal(narrow?.matches ?? false)
  const resize = (event: MediaQueryListEvent) => setCollapsed(event.matches)
  narrow?.addEventListener("change", resize)
  onCleanup(() => narrow?.removeEventListener("change", resize))

  function navItem(section: NavSection, label: string, Icon: typeof PackageIcon) {
    return (
      <Tooltip disabled={!collapsed()}>
        <TooltipTrigger
          class="sidebar-nav-item"
          aria-label={label}
          aria-current={props.activeSection === section ? "page" : undefined}
          onPointerMove={updateTorchlight}
          onClick={() => props.onSelectSection(section)}
        >
          <Icon class="shrink-0" />
          <span class="sidebar-item-label truncate">{label}</span>
        </TooltipTrigger>
        <TooltipContent side="right">{label}</TooltipContent>
      </Tooltip>
    )
  }

  return (
    <aside class="app-sidebar" aria-label="主导航" data-collapsed={collapsed() ? "" : undefined}>
      <div class="sidebar-header">
        <button
          type="button"
          class="icon-btn sidebar-toggle"
          aria-label={collapsed() ? "展开侧栏" : "收起侧栏"}
          title={collapsed() ? "展开侧栏" : "收起侧栏"}
          aria-expanded={collapsed() ? "false" : "true"}
          aria-controls="sidebar-navigation"
          onClick={() => setCollapsed((value) => !value)}
        >
          <SidebarIcon />
        </button>
      </div>

      <nav id="sidebar-navigation" class="sidebar-navigation" aria-label="功能分区">
        <div role="group" aria-label="使用">
          <div class="sidebar-group-label" aria-hidden="true">使用</div>
          {navItem("packages", "制品仓库", PackageIcon)}
        </div>
        <div role="group" aria-label="配置">
          <div class="sidebar-group-label" aria-hidden="true">配置</div>
          {navItem("mirrors", "镜像配置", MirrorIcon)}
          {navItem("devices", "设备配置", DeviceIcon)}
        </div>
        <div class="sidebar-footer">
          {navItem("settings", "设置", SettingsIcon)}
        </div>
      </nav>
    </aside>
  )
}
