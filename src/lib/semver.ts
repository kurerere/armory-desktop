export interface SemVersion {
  core: bigint[]
  prerelease: string[]
}

const versionPattern = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/

export function parseSemVersion(raw: unknown): SemVersion | null {
  if (typeof raw !== "string" || raw.length > 256) return null
  const match = versionPattern.exec(raw)
  if (!match || match[0] !== raw) return null
  const prerelease = match[4]?.split(".") ?? []
  if (prerelease.some((id) => /^0\d+$/.test(id))) return null
  return { core: match.slice(1, 4).map(BigInt), prerelease }
}

function compare<T extends string | bigint>(a: T, b: T) {
  return a < b ? -1 : a > b ? 1 : 0
}

export function compareSemVersions(a: SemVersion, b: SemVersion): number {
  for (let i = 0; i < 3; i++) {
    const order = compare(a.core[i], b.core[i])
    if (order) return order
  }
  const left = a.prerelease, right = b.prerelease
  if (!left.length || !right.length) return Number(!left.length) - Number(!right.length)
  for (let i = 0; i < Math.min(left.length, right.length); i++) {
    if (left[i] === right[i]) continue
    const ln = /^\d+$/.test(left[i]), rn = /^\d+$/.test(right[i])
    if (ln !== rn) return ln ? -1 : 1
    return ln ? compare(BigInt(left[i]), BigInt(right[i])) : compare(left[i], right[i])
  }
  return left.length - right.length
}
