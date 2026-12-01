export function RetainedFiles(props: { paths: readonly string[]; label?: string }) {
  return (
    <details open={props.paths.length <= 3} class="mt-1 min-w-0 text-[12px] text-[var(--fg-secondary)]">
      <summary class="cursor-pointer">{props.label ? `${props.label} (${props.paths.length})` : `已保留 ${props.paths.length} 个文件`}</summary>
      <pre role="region" aria-label={props.label ?? "保留文件路径"} tabindex={0}
        class="mono mt-1 max-h-40 overflow-auto whitespace-pre-wrap break-all select-text"><code>{props.paths.join("\n")}</code></pre>
    </details>
  )
}
