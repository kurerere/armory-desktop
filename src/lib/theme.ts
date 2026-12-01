import type { ThemePreference } from "./types"

export const THEME_STORAGE_KEY = "armory-color-scheme"

function ensureColorSchemeMeta(): HTMLMetaElement | null {
  if (typeof document === "undefined") {
    return null
  }
  let meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]')
  if (!meta) {
    meta = document.createElement("meta")
    meta.name = "color-scheme"
    meta.content = "light dark"
    document.head.append(meta)
  }
  return meta
}

export function parseThemePreference(raw: string | null): ThemePreference {
  if (raw === "light" || raw === "dark") {
    return raw
  }
  return "system"
}

export function readStoredTheme(): ThemePreference {
  if (typeof window === "undefined") {
    return "system"
  }
  try {
    return parseThemePreference(window.localStorage.getItem(THEME_STORAGE_KEY))
  } catch {
    return "system"
  }
}

export function applyColorSchemeMeta(preference: ThemePreference): void {
  const meta = ensureColorSchemeMeta()
  if (!meta) {
    return
  }
  meta.content = preference === "system" ? "light dark" : preference
}

export function applyThemePreference(preference: ThemePreference): void {
  applyColorSchemeMeta(preference)
  if (typeof window === "undefined") {
    return
  }
  try {
    if (preference === "system") {
      window.localStorage.removeItem(THEME_STORAGE_KEY)
    } else {
      window.localStorage.setItem(THEME_STORAGE_KEY, preference)
    }
  } catch {
    // Storage access may be blocked in restricted contexts; meta still reflects the override.
  }
}

export function resolveEffectiveScheme(
  preference: ThemePreference
): "light" | "dark" {
  if (preference === "light" || preference === "dark") {
    return preference
  }
  if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
    return window.matchMedia("(prefers-color-scheme: dark)").matches
      ? "dark"
      : "light"
  }
  return "light"
}

export function initTheme(): ThemePreference {
  const stored = readStoredTheme()
  applyColorSchemeMeta(stored)
  return stored
}

export function subscribeThemeStorage(
  onChange: (preference: ThemePreference) => void
): () => void {
  if (typeof window === "undefined") {
    return () => {}
  }

  const handleStorage = (event: StorageEvent) => {
    if (event.key !== null && event.key !== THEME_STORAGE_KEY) {
      return
    }
    const next = parseThemePreference(event.newValue)
    applyColorSchemeMeta(next)
    onChange(next)
  }

  window.addEventListener("storage", handleStorage)
  return () => {
    window.removeEventListener("storage", handleStorage)
  }
}
