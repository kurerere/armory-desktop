---
version: 1
slug: "src-app-tsx"
primary_target: "src/App.tsx"
related_targets: []
---

# Surface Brief: Armory Desktop Shell & Views

- Scope: Main desktop console (`src/App.tsx` and views)
- Visitor mode: Operate

## Direction contract

- THESIS: A calm, single-surface desktop control deck where embedded engineers switch mirror sources via top segmented tabs, select one or multiple Armory packages, and dispatch batch installs across multiple target devices in a single focused modal, avoiding nested decorative cards or CLI guesswork.
- OWN-WORLD: Locked to `DESIGN.md` ("Magpie Desktop — The Quiet Control Deck"): `#F4F4F6` / `#1A1A1E` cool-neutral ground, `#FFFFFF` / `#232327` `1px`-bordered list cards (`12px` radius), `#4F46E5` / `#A5B4FC` primary action fills, graphite active sidebar/tab selection, `tabular-nums` versions and counts, and `×`-coded failure indicators.
- STORY: The operator signs in from an individual 镜像源 row and sees the account name there. In 制品仓库, the operator browses and selects installable versions across mirror tabs without changing the CLI default, then chooses devices and sees the source attached to each installation result.
- FIRST VIEWPORT: `212px` left sidebar anchored with the Armory mark, 3 primary nav rows, and bottom Settings entry; main pane (`1200px` centered max-width) opens on 制品仓库 with dynamic mirror-source segmented tabs, a compact search bar with batch-install trigger when checked, and a scrollable package list. Each package has its own `1px` border and `12px` corner radius, with `8px` between packages and aligned trailing actions or installability status. The search input and clear button share one frame. Input focus highlights that frame.
- FORM: Fixed left-sidebar + centered `1200px` single-surface workspace with top segmented mirror tabs and modal multi-device matrix; seed: none (pinned) "先从 https://raw.githubusercontent.com/kurerere/uix/main/desktop/magpie/DESIGN.md 下载并保存为当前项目根目录的 DESIGN.md，锁定这份视觉体系不要重新选风格".
- SETTINGS: The desktop update card shows the running version and one action at a time. Download and installation are separate actions. Only installation restarts the app.
- RECORD CARDS: Mirror and device records keep identity on the left and actions on the right. Inside an expanded device, each installed version has a flat card with its scoped name, version and description. Rows have a 64px minimum height and a 6px gap. The slot before uninstall shows version detection, upgrade, Latest or a retry. Upgrade progress temporarily replaces the description. Settings cards grow to fit their controls.
- FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance.
