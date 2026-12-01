export function StatusDot(props: { active: boolean; label: string }) {
  return <span class="status-dot" data-online={props.active ? "" : undefined} role="img" aria-label={props.label} />
}
