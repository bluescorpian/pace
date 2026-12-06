// Which release binary the mod fetches when it finds no pace, and how it
// checks what it got (decision 32). Pure: no engine calls, so it can be
// tested on its own. The archive names and the `.sha256` files are made by
// .github/workflows/release.yml; the README's Install table lists them.

/** Where the releases are. */
export const RELEASES = 'https://github.com/bluescorpian/pace/releases/download'

/** The operating systems `$.session.info()` names. */
export type Platform = 'macos' | 'windows' | 'wsl' | 'linux' | 'unknown'

/** The release archive for this OS and CPU, or `undefined` when no release
 *  is built for it. `arch` is what `uname -m` prints, or Windows'
 *  `PROCESSOR_ARCHITECTURE` (`AMD64`, `ARM64`). */
export function archiveName(platform: Platform | undefined, arch: string): string | undefined {
  const cpu = cpuOf(arch)
  if (cpu === undefined) return undefined
  switch (platform) {
    case 'linux':
    case 'wsl':
      return `pace-${cpu}-unknown-linux-musl.tar.gz`
    case 'macos':
      return `pace-${cpu}-apple-darwin.tar.gz`
    case 'windows':
      return cpu === 'x86_64' ? 'pace-x86_64-pc-windows-msvc.zip' : undefined
    default:
      return undefined
  }
}

function cpuOf(arch: string): 'x86_64' | 'aarch64' | undefined {
  switch (arch.trim().toLowerCase()) {
    case 'x86_64':
    case 'amd64':
    case 'x64':
      return 'x86_64'
    case 'aarch64':
    case 'arm64':
      return 'aarch64'
    default:
      return undefined
  }
}

/** The binary's name inside the archive. */
export function binaryName(platform: Platform | undefined): string {
  return platform === 'windows' ? 'pace.exe' : 'pace'
}

/** The URL of a file of release `v<version>`: the tag the plugin's own
 *  version names, so the mod and the binary it fetches match. */
export function releaseUrl(version: string, file: string): string {
  return `${RELEASES}/v${version}/${file}`
}

/** The SHA-256 a `.sha256` file gives for `archive`, lower-case hex, or
 *  `undefined` when it gives none. The file is `sha256sum`'s or
 *  `shasum -a 256`'s output: `<hex>  <name>`, or `<hex> *<name>` in binary
 *  mode; a line naming another file is not this archive's. */
export function parseChecksum(text: string, archive: string): string | undefined {
  for (const line of text.split(/\r?\n/)) {
    const match = /^([0-9a-fA-F]{64})(?:\s+\*?(.+?))?\s*$/.exec(line.trim())
    if (match === null) continue
    const name = match[2]
    if (name === undefined || name === archive) return match[1]!.toLowerCase()
  }
  return undefined
}

/** Bytes as lower-case hex, to compare a digest with `parseChecksum`'s. */
export function hex(bytes: Uint8Array): string {
  return Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('')
}

/** Whether `pace --version`'s output names exactly `version`. */
export function isVersion(stdout: string, version: string): boolean {
  return stdout.trim() === `pace ${version}`
}

/** Whether `other` is a semantic version strictly lower than `version`, by
 *  semver precedence (build metadata ignored). False when either does not
 *  parse: a folder the mod cannot order is not its to remove. */
export function isOlderVersion(other: string, version: string): boolean {
  const a = parseSemver(other)
  const b = parseSemver(version)
  return a !== undefined && b !== undefined && compareSemver(a, b) < 0
}

type Semver = { core: [number, number, number]; pre: (number | string)[] }

function parseSemver(text: string): Semver | undefined {
  const match =
    /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/.exec(
      text,
    )
  if (match === null) return undefined
  const core = [Number(match[1]), Number(match[2]), Number(match[3])] as [number, number, number]
  if (!core.every(Number.isSafeInteger)) return undefined
  const pre: (number | string)[] = []
  for (const id of match[4]?.split('.') ?? []) {
    if (!/^\d+$/.test(id)) pre.push(id)
    else if (/^(0|[1-9]\d*)$/.test(id) && Number.isSafeInteger(Number(id))) pre.push(Number(id))
    else return undefined
  }
  return { core, pre }
}

/** Semver precedence: the core numbers, then a pre-release below none, then
 *  its identifiers in turn (numbers below words, numbers by value, words by
 *  ASCII), then the shorter list below the longer. */
function compareSemver(a: Semver, b: Semver): number {
  for (let i = 0; i < 3; i++) if (a.core[i] !== b.core[i]) return a.core[i]! - b.core[i]!
  if (a.pre.length === 0 || b.pre.length === 0) return b.pre.length - a.pre.length
  for (let i = 0; i < Math.min(a.pre.length, b.pre.length); i++) {
    const x = a.pre[i]!
    const y = b.pre[i]!
    if (x === y) continue
    if (typeof x === 'number' && typeof y === 'number') return x - y
    if (typeof x === 'number') return -1
    if (typeof y === 'number') return 1
    return x < y ? -1 : 1
  }
  return a.pre.length - b.pre.length
}
