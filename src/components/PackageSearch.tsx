import {
  Autocomplete, AutocompleteClear, AutocompleteContent, AutocompleteInput, AutocompleteItem,
  AutocompleteLabel, AutocompleteList,
} from "@ui-sdk/solid/autocomplete"
import { createEffect, createMemo, createSignal, For } from "solid-js"
import { IconAction } from "./IconAction"
import { ClearIcon, SearchIcon } from "./Icons"
import { isInstallablePackage, searchPackages } from "../lib/armory-api"
import type { RepoEntry } from "../lib/types"

export function PackageSearch(props: {
  keyword: string
  names: readonly string[]
  repo?: RepoEntry
  installableOnly: boolean
  onSearch: (keyword: string) => void
}) {
  const [draft, setDraft] = createSignal(props.keyword)
  const [open, setOpen] = createSignal(false)
  const [highlight, setHighlight] = createSignal<string | null>(null)
  const [remote, setRemote] = createSignal<string[]>([])
  const localMatches = createMemo(() => {
    const q = draft().trim().toLowerCase()
    return q ? props.names.filter((name) => name.toLowerCase() !== q && name.toLowerCase().includes(q)).slice(0, 8) : []
  })
  const matches = createMemo(() => {
    return [...new Set([...localMatches(), ...remote()])].slice(0, 8)
  })
  createEffect(() => ({ q: draft().trim().toLowerCase(), repo: props.repo, open: open(), local: localMatches().length, installableOnly: props.installableOnly }),
    ({ q, repo, open, local, installableOnly }) => {
      setRemote([])
      if (!open || !repo || q.length < 2 || local) return
      let current = true
      const timer = window.setTimeout(() => {
        void searchPackages({ repoAlias: repo.alias, keyword: q, pageNum: 1, pageSize: 8 }, [repo]).then((page) => {
          if (!current) return
          const packages = installableOnly ? page.packages.filter(isInstallablePackage) : page.packages
          setRemote(packages.map((pkg) => q.startsWith("@") ? `@${pkg.namespace}/${pkg.name}` : pkg.name)
            .filter((name) => name.toLowerCase() !== q && name.toLowerCase().includes(q)))
        }, () => {})
      }, 220)
      return () => { current = false; window.clearTimeout(timer) }
    })
  createEffect(() => props.keyword, (keyword) => { setDraft(keyword) })
  return (
    <form class="flex min-w-0 flex-1 items-center gap-2" onSubmit={(event) => {
      event.preventDefault()
      const input = event.currentTarget.elements.namedItem("keyword")
      if (!(input instanceof HTMLInputElement)) return
      const text = input.value.trim()
      setDraft(text)
      setOpen(false)
      props.onSearch(text)
    }}>
      <Autocomplete value={draft()} onValueChange={(value) => {
        setDraft(value)
        if (!value && props.keyword) props.onSearch("")
      }} filter={false}
        open={open()} onOpenChange={setOpen} onHighlight={setHighlight}>
        <AutocompleteLabel class="sr-only">搜索制品</AutocompleteLabel>
        <div class="field-input flex min-w-0 flex-1 items-center gap-2">
          <AutocompleteInput name="keyword" autocomplete="off" spellcheck={false}
            autocorrect="off" writingsuggestions="false" class="min-w-0 flex-1"
            placeholder="搜索包名、命名空间或标签…" onKeyDown={(event) => {
              if (event.key !== "Tab" || event.shiftKey || event.isComposing || !open()) return
              const options = matches()
              const active = highlight()
              const next = active && options.includes(active) ? active : options[0]
              if (!next) return
              event.preventDefault()
              setDraft(next)
              setOpen(false)
            }} />
          <AutocompleteClear aria-label="清空搜索关键词"><ClearIcon /></AutocompleteClear>
        </div>
        <AutocompleteContent hidden={!matches().length} class="min-w-40 rounded-(--radius-popover) border border-[var(--line)] bg-[var(--card)] p-1">
          <AutocompleteList>
            <For each={matches()}>{(name) => (
              <AutocompleteItem value={name} class="cursor-pointer rounded px-2 py-1 text-[13px] data-highlighted:bg-[var(--pill)]">
                {name}
              </AutocompleteItem>
            )}</For>
          </AutocompleteList>
        </AutocompleteContent>
      </Autocomplete>
      <IconAction type="submit" label="搜索"><SearchIcon /></IconAction>
    </form>
  )
}
