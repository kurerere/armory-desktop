import type { JSX } from "@solidjs/web"

interface IconProps {
  class?: string
  size?: number
}

function baseProps(props: IconProps, fallback = 15): JSX.SvgSVGAttributes<SVGSVGElement> {
  const size = props.size ?? fallback
  return {
    width: size,
    height: size,
    viewBox: "0 0 16 16",
    fill: "none",
    stroke: "currentColor",
    "stroke-width": "1.5",
    "stroke-linecap": "round",
    "stroke-linejoin": "round",
    "aria-hidden": "true",
    class: props.class,
  }
}

export function SidebarIcon(props: IconProps) {
  return (
    <svg {...baseProps(props)}>
      <rect x="1.5" y="2" width="13" height="12" rx="2" />
      <path d="M6.25 2v12" />
    </svg>
  )
}

export function PackageIcon(props: IconProps) {
  return (
    <svg {...baseProps(props)}>
      <path d="M8 1.75L13.5 4.85V11.15L8 14.25L2.5 11.15V4.85L8 1.75Z" />
      <path d="M8 8L13.5 4.85M8 8L2.5 4.85M8 8V14.25" />
    </svg>
  )
}

export function AccountIcon(props: IconProps) {
  return (
    <svg {...baseProps(props)}>
      <circle cx="8" cy="5.25" r="2.5" />
      <path d="M3 13.5C3.55 10.9 5.5 9.5 8 9.5C10.5 9.5 12.45 10.9 13 13.5" />
    </svg>
  )
}

export function MirrorIcon(props: IconProps) {
  return (
    <svg {...baseProps(props)}>
      <ellipse cx="8" cy="3.75" rx="5.25" ry="1.85" />
      <path d="M2.75 3.75V12.25C2.75 13.27 5.1 14.1 8 14.1C10.9 14.1 13.25 13.27 13.25 12.25V3.75" />
      <path d="M2.75 8C2.75 9.02 5.1 9.85 8 9.85C10.9 9.85 13.25 9.02 13.25 8" />
    </svg>
  )
}

export function DeviceIcon(props: IconProps) {
  return (
    <svg {...baseProps(props)}>
      <rect x="2.25" y="2.75" width="11.5" height="8" rx="1.5" />
      <path d="M5.5 13.5H10.5M8 10.75V13.5" />
    </svg>
  )
}

export function SettingsIcon(props: IconProps) {
  return (
    <svg {...baseProps(props)}>
      <path d="M7 1.5h2l.25 1.6 1.35.6 1.25-1 1.45 1.45-1 1.25.6 1.35 1.6.25v2l-1.6.25-.6 1.35 1 1.25-1.45 1.45-1.25-1-1.35.6L9 14.5H7l-.25-1.6-1.35-.6-1.25 1-1.45-1.45 1-1.25-.6-1.35L1.5 9V7l1.6-.25.6-1.35-1-1.25L4.15 2.7l1.25 1 1.35-.6Z" />
      <circle cx="8" cy="8" r="2.2" />
    </svg>
  )
}

export function SearchIcon(props: IconProps) {
  return (
    <svg {...baseProps(props)}>
      <circle cx="7" cy="7" r="4.25" />
      <path d="M10.2 10.2L13.5 13.5" />
    </svg>
  )
}

export function FilterIcon(props: IconProps) {
  return (
    <svg {...baseProps(props)}>
      <path d="M2.25 3h11.5L9.5 8v4.5l-3 1V8z" />
    </svg>
  )
}

export function RefreshIcon(props: IconProps) {
  return (
    <svg {...baseProps(props)}>
      <path d="M13.25 7.5A5.25 5.25 0 1 0 11.9 11.2" />
      <path d="M13.5 3.75V7.5H9.75" />
    </svg>
  )
}

export function CheckIcon(props: IconProps) {
  return (
    <svg {...baseProps(props, 14)}>
      <path d="M3.25 8.25L6.5 11.5L12.75 4.5" />
    </svg>
  )
}

export function CrossIcon(props: IconProps) {
  return (
    <svg {...baseProps(props, 14)}>
      <path d="M4.25 4.25L11.75 11.75M11.75 4.25L4.25 11.75" />
    </svg>
  )
}

export function PlusIcon(props: IconProps) {
  return (
    <svg {...baseProps(props, 14)}>
      <path d="M8 3.25V12.75M3.25 8H12.75" />
    </svg>
  )
}

export function EditIcon(props: IconProps) {
  return (
    <svg {...baseProps(props, 14)}>
      <path d="M10.8 2.9L13.1 5.2L5.5 12.8L2.7 13.3L3.2 10.5L10.8 2.9Z" />
    </svg>
  )
}

export function TrashIcon(props: IconProps) {
  return (
    <svg {...baseProps(props, 14)}>
      <path d="M2.75 4.5H13.25M6 2.75H10M4.5 4.5L5.1 13.25H10.9L11.5 4.5" />
    </svg>
  )
}

export function EraseIcon(props: IconProps) {
  return (
    <svg {...baseProps(props)}>
      <path d="m2.5 9 6.7-6.7a1 1 0 0 1 1.4 0l3.1 3.1a1 1 0 0 1 0 1.4L7.5 13H5.8L2.5 9.7a.5.5 0 0 1 0-.7ZM5.5 6l4.5 4.5M7 13h6.5" />
    </svg>
  )
}

export function InstallIcon(props: IconProps) {
  return (
    <svg {...baseProps(props)}>
      <path d="M13.8 4.9a3.8 3.8 0 0 1-4.9 4.8l-4.5 4.5a1.5 1.5 0 0 1-2.1-2.1l4.5-4.5a3.8 3.8 0 0 1 4.8-4.9L9 5.3 11.2 7.5z" />
    </svg>
  )
}

export function DownloadIcon(props: IconProps) {
  return <svg {...baseProps(props)}><path d="M8 2v8m-3-3 3 3 3-3M2.5 10v3h11v-3" /></svg>
}

export function UpgradeIcon(props: IconProps) {
  return <svg {...baseProps(props)}><path d="M8 10.5v-8m-3.5 3.6L8 2.5l3.5 3.6M2.5 10v3.4h11V10" /></svg>
}

export function LatestIcon(props: IconProps) {
  return <svg {...baseProps(props)}><circle cx="8" cy="8" r="5.8" /><path d="m5.2 8 1.9 2 3.7-4" /></svg>
}

export function SpinnerIcon(props: IconProps) {
  return (
    <svg {...baseProps(props, 14)} class={`animate-spin ${props.class ?? ""}`}>
      <path d="M8 2.25A5.75 5.75 0 1 1 2.65 10.1" />
    </svg>
  )
}

export function ClearIcon(props: IconProps) {
  return <CrossIcon {...props} size={props.size ?? 13} />
}
