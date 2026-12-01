import { TabsList, TabsTab } from "@ui-sdk/solid/tabs"
import { For, createEffect, createSignal } from "solid-js"
import type { RepoEntry } from "../lib/types"

interface RepoTabListProps {
  readonly repos: readonly RepoEntry[]
  readonly activeAlias: string | undefined
}

export function RepoTabList(props: RepoTabListProps) {
  const [tabList, setTabList] = createSignal<HTMLDivElement>()

  createEffect(
    () => ({ list: tabList(), activeAlias: props.activeAlias, repos: props.repos }),
    ({ list }) => {
      if (!list) return

      const revealActiveTab = () => {
        const activeTab = list.querySelector<HTMLElement>('[aria-selected="true"]')
        if (!activeTab) return

        const { left, right } = list.getBoundingClientRect()
        const bounds = activeTab.getBoundingClientRect()
        const offset =
          bounds.left < left ? bounds.left - left : Math.max(0, bounds.right - right)
        if (offset !== 0) list.scrollLeft += offset
      }

      revealActiveTab()
      window.addEventListener("resize", revealActiveTab)
      return () => window.removeEventListener("resize", revealActiveTab)
    }
  )

  return (
    <TabsList
      ref={setTabList}
      class="segmented-track package-repo-tabs w-fit shrink-0 overflow-y-hidden"
      aria-label="镜像源切换"
    >
      <For each={props.repos}>
        {(repo) => (
          <TabsTab value={repo.alias} class="segmented-thumb">
            <span class="mono">{repo.alias}</span>
          </TabsTab>
        )}
      </For>
    </TabsList>
  )
}
