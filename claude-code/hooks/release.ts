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
