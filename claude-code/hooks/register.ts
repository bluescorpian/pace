// pace's Claude Code adapter (decisions 26, 27, 29 and 33 of docs/design/README.md).
//
// Claude Code approves every Bash call as the model typed it: the rules, the
// prompt and auto mode's classifier, untouched by this mod, which keeps no
// allow list and gives no verdict. `tool.run` fires only for a call that was
// allowed, never for a refusal. There, a line of the simple shape that
// matches a heavy pattern (./line.ts) is answered in the tool's place: the
// same call, with pace's absolute path before the heavy command, run through
// `$.tool.call`. Any other line runs as typed.
//
// `$.tool.call` runs in the session's loop, so a subagent's command would run
// in the main conversation's directory. A subagent's line is therefore run in
// a subshell that first enters the agent's own directory (`$.agent.list()`),
// which leaves the main conversation's shell where it was.
//
// With no pace to be found, the mod fetches the release binary of its own
// version into the plugin's data folder, in the background from the
// session's start (decision 33, ./release.ts); commands run as typed until
// it is there, and for good if the fetch fails.
//
// Fail-open: until the served call has started, any failure (no pace binary,
// an unknown agent, an error) runs the call as typed. Once it has started it
// is never run a second time.

import type { AgentInfo, EngineInterface, Register, ToolCallResult } from 'claude-code'
import { DEFAULT_PATTERNS, prefixAt, parsePatterns, rewrite, shellQuote } from './line'
import { archiveName, binaryName, hex, isOlderVersion, isVersion, parseChecksum, releaseUrl, type Platform } from './release'

/** Calls whose served run has started, by tool_use_id, with the pace binary
 *  they run under: never run again. */
const serving = new Map<string, string>()

export const register: Register = (on, options) => {
  const patterns =
    typeof options.patterns === 'string' && options.patterns.trim() !== ''
      ? parsePatterns(options.patterns)
      : DEFAULT_PATTERNS
  const configured = typeof options.binary === 'string' ? options.binary.trim() : ''
  let found: string | undefined
  const fetching = newFetching()

  // Look for pace as the session starts, and fetch it if there is none, so
  // that it is likely there by the first heavy command. Not awaited: the
  // session's start waits for none of it.
  on('session.start', async ($, e, next) => {
    const started = await next(e)
    void (async () => {
      try {
        if ((await $.env.get('PACE')) === '0') return
        found ??= await locate($, configured, fetching)
        if (found === undefined && configured === '') startFetch($, fetching, path => (found = path))
      } catch (err) {
        note($, fetching, 'failed', `pace: looking for the pace binary failed (${String(err)}).`)
      }
    })()
    return started
  })

  on('tool.run', { tool: 'Bash' }, async ($, e, next) => {
    if (e.tool !== 'Bash' || (await $.env.get('PACE')) === '0') return next(e)
    // Cheapest test first: most lines are not heavy.
    if (prefixAt(e.command, patterns) === undefined) return next(e)
    if (found === undefined || !(await isFile($, found))) found = await locate($, configured, fetching)
    if (found === undefined) {
      // A configured path that is not pace is the user's to fix: no fetch.
      if (configured === '') startFetch($, fetching, path => (found = path))
      if (fetching.isFetching) {
        note($, fetching, 'waiting', 'pace: still fetching the pace binary; heavy commands run unqueued until it is ready.')
      }
      return next(e)
    }
    const binary = found
    let command = rewrite(e.command, patterns, binary)!
    if (e.agentId !== undefined) {
      const agent = (await $.agent.list()).find((a: AgentInfo) => a.id === e.agentId)
      if (agent === undefined) return next(e)
      command = `(cd ${shellQuote(agent.cwd)} && ${command})`
    }
    const { tool: _tool, tool_use_id: id, agentId: _agent, requestMeta: _meta, ...args } = e
    // An interrupted turn: let the engine handle the call as typed.
    if (next.signal.aborted) return next(e)
    serving.set(id, binary)
    try {
      return answer(await $.tool.call({ tool: 'Bash', ...args, command }))
    } catch (err) {
      // `$.tool.call` rejects when the call is aborted, which may be after
      // the command started, and the rejection does not say which: so this is
      // never treated as "nothing ran".
      return { deny: mayStillRun(binary, String(err)) }
    } finally {
      serving.delete(id)
    }
  }).catch(($, e, next) => {
    // Before the served run starts, a failure runs the call as typed; after,
    // it is reported, since the command may already have run.
    const binary = serving.get(e.tool_use_id)
    return binary !== undefined ? { deny: mayStillRun(binary, next.error.message ?? next.error.kind) } : next(e)
  })
}

/** The error for a served call that ended without a result: the command may
 *  still be running under pace, so it must not be run again (decision 28). */
function mayStillRun(binary: string, cause: string): string {
  // By the path it ran under: a fetched pace is not on the agent's PATH.
  const pace = shellQuote(binary)
  return (
    `pace: this command was started under pace and its result was lost (${cause}). ` +
    `It may still be running or queued: do not run it again. \`${pace} status\` lists running and waiting jobs; ` +
    `\`${pace} history\` shows it once it has ended.`
  )
}

/** The served call's outcome as this call's own: the Bash record on success,
 *  the tool's error text as the call's error otherwise. */
function answer(inner: ToolCallResult<'Bash'>): ToolCallResult<'Bash'> {
  if (inner.deny !== undefined) return { deny: inner.deny }
  if (inner.isError === true) return { deny: inner.text ?? 'the command failed' }
  return inner.context === undefined ? { result: inner.result } : { result: inner.result, context: inner.context }
}

/** The pace binary: the configured path alone if there is one; else the
 *  first `pace` on PATH, then the one fetched for this plugin's version
 *  (decision 33). Each only if it says it is pace (as the repo shims check,
 *  src/init.rs), and the fetched one only if it names that version. */
async function locate($: EngineInterface, configured: string, state: Fetching): Promise<string | undefined> {
  if (configured !== '') return (await answers($, configured)) ? configured : undefined
  const { platform } = await $.session.info()
  const isWindows = platform === 'windows'
  const onPath = ((await $.env.get('PATH')) ?? '')
    .split(isWindows ? ';' : ':')
    .filter(dir => dir !== '')
    .map(dir => `${dir.replace(/[\\/]+$/, '')}${isWindows ? '\\pace.exe' : '/pace'}`)
  for (const path of onPath) if (await answers($, path)) return path
  try {
    const { path, version } = await fetchTarget($, state)
    if (await answers($, path, version)) return path
  } catch {
    // No data folder or manifest: there is nothing fetched to find.
  }
  return undefined
}

/** Whether `path` is an absolute path to a file whose `--version` says it is
 *  pace, and `version` exactly when given. */
async function answers($: EngineInterface, path: string, version?: string): Promise<boolean> {
  if (!path.startsWith('/') && !/^[A-Za-z]:[\\/]/.test(path)) return false
  if (!(await isFile($, path))) return false
  try {
    const { exitCode, stdout } = await $.process.run([path, '--version'], { timeoutMs: 5000 })
    return exitCode === 0 && (version === undefined ? stdout.startsWith('pace ') : isVersion(stdout, version))
  } catch {
    // Not runnable.
    return false
  }
}

/** Why a fetch failed; `isFinal` when trying again this session would fail
 *  the same way (no release for this platform, a 404, a bad checksum). */
class FetchError extends Error {
  readonly isFinal: boolean
  constructor(message: string, isFinal: boolean) {
    super(message)
    this.isFinal = isFinal
  }
}

/** Where a fetched binary lives: `<data>/bin/<version>/pace[.exe]`, a folder
 *  per plugin version so sessions on two versions never share one. */
type Target = { path: string; version: string; platform: Platform | undefined; data: string; sep: string }

/** One session's fetching (decision 33): at most one fetch at a time and at
 *  most two in all, the second only after a failure that may pass (offline,
 *  a 5xx); and which notices it has given. */
type Fetching = {
  isFetching: boolean
  attempts: number
  isDone: boolean
  noted: Set<string>
  target?: Promise<Target>
}

function newFetching(): Fetching {
  return { isFetching: false, attempts: 0, isDone: false, noted: new Set() }
}

/** Says `text` in the transcript, once per session for each `kind`. */
function note($: EngineInterface, state: Fetching, kind: string, text: string): void {
  if (state.noted.has(kind)) return
  state.noted.add(kind)
  $.ui.log(text)
}

function fetchTarget($: EngineInterface, state: Fetching): Promise<Target> {
  const target = (state.target ??= readTarget($))
  // A failure is not kept: the next call asks again.
  target.catch(() => (state.target = undefined))
  return target
}

async function readTarget($: EngineInterface): Promise<Target> {
  const manifest = JSON.parse(await $.fs.read(`${$.plugin.root}/.claude-plugin/plugin.json`)) as { version?: unknown }
  if (typeof manifest.version !== 'string') throw new FetchError('plugin.json names no version', true)
  const { platform } = await $.session.info()
  const data = (await $.process.hookEnv()).CLAUDE_PLUGIN_DATA
  if (data === undefined || data === '') throw new FetchError('the plugin has no data folder', true)
  const sep = platform === 'windows' ? '\\' : '/'
  const dir = data.replace(/[\\/]+$/, '')
  return {
    path: [dir, 'bin', manifest.version, binaryName(platform)].join(sep),
    version: manifest.version,
    platform,
    data: dir,
    sep,
  }
}

/** Starts a fetch unless one is running, one succeeded, or no more may. */
function startFetch($: EngineInterface, state: Fetching, onFetched: (path: string) => void): void {
  if (state.isFetching || state.isDone || state.attempts >= 2) return
  state.attempts += 1
  state.isFetching = true
  void fetchRelease($, state)
    .then(
      ({ path, version }) => {
        state.isDone = true
        onFetched(path)
        note($, state, 'fetched', `pace: fetched pace ${version} to ${path}; heavy commands now run under it.`)
      },
      (err: unknown) => {
        const isFinal = err instanceof FetchError ? err.isFinal : false
        if (isFinal) state.isDone = true
        const again = isFinal || state.attempts >= 2 ? '' : ' It will be tried once more at the next heavy command.'
        note(
          $,
          state,
          'failed',
          `pace: could not fetch the pace binary (${err instanceof Error ? err.message : String(err)}), ` +
            `so heavy commands run unqueued.${again} To queue them, install pace (README, Install) ` +
            'or set the `binary` option.',
        )
      },
    )
    .finally(() => (state.isFetching = false))
}

/**
 * Fetches, checks and places the release binary of this plugin's version.
 * Every step happens in a folder of its own, and the checked binary is
 * renamed into place in one step, so a session never runs a part-written
 * file and two sessions fetching at once each place a whole one.
 */
async function fetchRelease($: EngineInterface, state: Fetching): Promise<Target> {
  const target = await fetchTarget($, state)
  const { platform, version, sep } = target
  const arch =
    platform === 'windows'
      ? ((await $.env.get('PROCESSOR_ARCHITECTURE')) ?? '')
      : (await $.process.run(['uname', '-m'], { timeoutMs: 5000 })).stdout
  const archive = archiveName(platform, arch)
  if (archive === undefined) {
    throw new FetchError(`no release is built for ${platform ?? 'this OS'} on ${arch.trim() || 'this CPU'}`, true)
  }

  const sumsUrl = releaseUrl(version, `${archive}.sha256`)
  const sums = await $.http.fetch(sumsUrl, { timeoutMs: 30_000 }).catch(err => {
    throw new FetchError(`${sumsUrl}: ${String(err)}`, false)
  })
  if (!sums.ok) throw httpFailure(sums.status, sumsUrl)
  const want = parseChecksum(sums.text, archive)
  if (want === undefined) throw new FetchError(`${sumsUrl} holds no checksum for ${archive}`, true)

  const url = releaseUrl(version, archive)
  const bytes = await download($, url)
  const got = hex(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)))
  if (got !== want) {
    throw new FetchError(
      `${archive} does not match its .sha256 (or another plugin's hook on http.fetch changed its bytes)`,
      true,
    )
  }

  // Its own folder in the data folder: the rename below stays on one volume.
  const work = [target.data, `fetch-${crypto.randomUUID()}`].join(sep)
  const archivePath = [work, archive].join(sep)
  const name = binaryName(platform)
  const extracted = [work, name].join(sep)
  try {
    await $.fs.write(archivePath, { base64: toBase64(bytes) })
    // Windows' own bsdtar (System32, since Windows 10 1803) reads zip; a
    // GNU tar earlier on PATH, as Git for Windows puts there, does not.
    const tar =
      platform === 'windows' ? `${(await $.env.get('SystemRoot')) ?? 'C:\\Windows'}\\System32\\tar.exe` : 'tar'
    const unpacked = await $.process.run([tar, platform === 'windows' ? '-xf' : '-xzf', archive, name], {
      cwd: work,
      timeoutMs: 60_000,
    })
    if (unpacked.exitCode !== 0) throw new FetchError(`extracting ${archive}: ${unpacked.stderr.trim()}`, true)
    // Nothing but a regular file is made executable or run: not a link the
    // archive could carry to somewhere else.
    const unpackedStat = await $.fs.stat(extracted).catch(() => undefined)
    if (unpackedStat?.kind !== 'file' || unpackedStat.isLink) {
      throw new FetchError(`${name} in ${archive} is not a regular file`, true)
    }
    if (platform !== 'windows') {
      const chmod = await $.process.run(['chmod', '755', extracted], { timeoutMs: 5000 })
      if (chmod.exitCode !== 0) throw new FetchError(`chmod: ${chmod.stderr.trim()}`, true)
    }
    const { exitCode, stdout } = await $.process.run([extracted, '--version'], { timeoutMs: 5000 })
    if (exitCode !== 0 || !isVersion(stdout, version)) {
      throw new FetchError(`the fetched binary says ${JSON.stringify(stdout.trim())}, not pace ${version}`, true)
    }
    try {
      await $.fs.rename(extracted, target.path)
    } catch (err) {
      // Another session placed it first, and on Windows a running binary
      // cannot be replaced: theirs will do.
      if (!(await answers($, target.path, version))) throw err
    }
    await removeOlderVersions($, target)
    return target
  } finally {
    for (const path of [archivePath, extracted, work]) await $.fs.remove(path).catch(() => undefined)
  }
}

/** The most body `$.http.stream` reads: the engine's limit, not a choice. */
const BODY_LIMIT = 4 * 1024 * 1024

/**
 * A release file's body as bytes, or the reason it could not be had. A HEAD
 * first learns its size, when it can, to refuse one over the engine's body
 * limit before reading it, and to tell a body changed on the way from a bad
 * archive: where any plugin hooks `http.fetch` (or `http.*`, `*`), the engine
 * hands the body over as their text, re-encoded, and the module cannot ask
 * whether one does.
 */
async function download($: EngineInterface, url: string): Promise<Uint8Array> {
  const overLimit = (size: number) =>
    new FetchError(`${url} is ${size} bytes, over the ${BODY_LIMIT}-byte limit on a plugin's download`, true)
  const expected = await contentLength($, url)
  if (expected !== undefined && expected > BODY_LIMIT) throw overLimit(expected)

  const parts: Uint8Array[] = []
  let size = 0
  try {
    const stream = $.http.stream(url, { timeoutMs: 120_000 }, { as: 'bytes' })
    for await (const chunk of stream) {
      if (chunk.base64 === undefined) continue
      const part = fromBase64(chunk.base64)
      parts.push(part)
      size += part.length
    }
    const { ok, status } = await stream.result
    if (!ok) throw httpFailure(status, url)
  } catch (err) {
    if (err instanceof FetchError) throw err
    // Cut off at the engine's limit: the same again next time.
    if (size >= BODY_LIMIT) throw overLimit(size)
    throw new FetchError(`${url}: ${String(err)}`, false)
  }
  if (expected !== undefined && size !== expected) {
    throw new FetchError(
      `${url} arrived as ${size} bytes, not the ${expected} the server sent: another plugin's hook on ` +
        'http.fetch re-encodes downloads',
      true,
    )
  }
  const bytes = new Uint8Array(size)
  let at = 0
  for (const part of parts) {
    bytes.set(part, at)
    at += part.length
  }
  return bytes
}

/** The size a HEAD says `url` has, or `undefined` when it says none. Only a
 *  help: a server or proxy that refuses HEAD (a 405, a timeout) leaves the
 *  GET to go ahead, its size unchecked and the limit left to the stream. */
async function contentLength($: EngineInterface, url: string): Promise<number | undefined> {
  try {
    const head = await $.http.fetch(url, { method: 'HEAD', timeoutMs: 30_000 })
    if (!head.ok) return undefined
    const length = Number(head.headers['content-length'])
    return Number.isSafeInteger(length) && length > 0 ? length : undefined
  } catch {
    return undefined
  }
}

/** A non-2xx answer: final for most 4xx (a release not published, or assets
 *  of a private repository, which need a GitHub login); passing for a 5xx and
 *  for those that say "not now": 403 (GitHub's rate limit), 408 and 429. */
function httpFailure(status: number, url: string): FetchError {
  const why = status === 404 ? ': no such release, or the repository is private' : ''
  const mayPass = status >= 500 || status === 403 || status === 408 || status === 429
  return new FetchError(`${url} answered ${status}${why}`, !mayPass)
}

/** Takes out the binaries fetched for plugin versions older than this one,
 *  after this one's is in place; one that will not go (running, on Windows)
 *  stays. Only older: a session still on an older plugin, not yet reloaded
 *  after an update, would otherwise delete the newer session's binary, which
 *  would fetch it again and delete the older one's, in turn. A folder whose
 *  name is not a version is left alone. */
async function removeOlderVersions($: EngineInterface, target: Target): Promise<void> {
  const bin = [target.data, 'bin'].join(target.sep)
  const entries = await $.fs.list(bin).catch(() => [])
  for (const entry of entries) {
    if (!isOlderVersion(entry.name, target.version) || entry.kind !== 'dir' || entry.isLink) continue
    const dir = [bin, entry.name].join(target.sep)
    const inside = await $.fs.list(dir).catch(() => [])
    for (const file of inside) await $.fs.remove([dir, file.name].join(target.sep)).catch(() => undefined)
    await $.fs.remove(dir).catch(() => undefined)
  }
}

function fromBase64(text: string): Uint8Array {
  const binary = atob(text)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i)
  return bytes
}

function toBase64(bytes: Uint8Array): string {
  let binary = ''
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000))
  return btoa(binary)
}

async function isFile($: EngineInterface, path: string): Promise<boolean> {
  try {
    return (await $.fs.stat(path)).kind === 'file'
  } catch {
    return false
  }
}
