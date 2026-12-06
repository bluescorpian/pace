// pace's Amp adapter (decision 33 of docs/design/README.md; decisions 27 and
// 29 apply as for Claude Code).
//
// `pace setup` installs this file as `index.ts` of a directory plugin,
// `<amp config>/plugins/pace/`, beside a copy of claude-code/hooks/line.ts
// taken from the same binary, so the line rules have one source; that is
// why `./line.ts` resolves there and not in this repository. Amp runs
// plugins with Bun, which runs TypeScript and the `node:` modules used here.
// Plugin format, locations and API: https://ampcode.com/docs/customize/plugins
// and https://ampcode.com/docs/plugin-api (read 2026-12-06).
//
// Amp asks no approval before running a tool (https://ampcode.com/docs/tools,
// "Permissions"); a user who wants one writes a policy plugin on `tool.call`,
// the same event this plugin rewrites in. The plugin API says "If multiple
// plugins listen on the same event, the order in which each plugin's event
// handler is executed is not defined", and says nothing of how their results
// combine. So a policy plugin might judge the rewritten line, or this
// plugin's `allow` might count against its verdict. Such a plugin is most
// likely a personal or workspace one: the tools page points to workspace
// admins distributing it, and those live in Amp's hosted repositories, which
// this plugin cannot read. So it is off by default: it registers no
// `tool.call` handler unless Amp's settings hold `pace.enabled: true`, which
// the user sets after checking that no hosted plugin of theirs judges shell
// commands. While enabled it also stands down, unregistering, if any other
// plugin it can see might handle `tool.call`: it reads every other plugin in
// the two plugin locations on disk, system and project, and stands down if
// any mentions `tool.call`, imports code from outside its own directory, or
// cannot be read.
//
// Fail-open: any error, or anything it cannot establish, leaves the command
// to run as typed. It never returns `reject-and-continue`, `synthesize` or
// `error` (the last stops the thread's worker).

import type { PluginAPI, ToolCallEvent, ToolCallResult } from '@ampcode/plugin'
import { execFile } from 'node:child_process'
import { existsSync, readdirSync, readFileSync, realpathSync, statSync } from 'node:fs'
import { homedir } from 'node:os'
import { dirname, join, relative, resolve, sep } from 'node:path'
import { fileURLToPath } from 'node:url'
import { DEFAULT_PATTERNS, type Pattern, parsePatterns, prefixAt, rewrite } from './line.ts'

export const description = 'Runs heavy shell commands (tests, typechecks, builds) under pace, the machine-wide scheduler.'

const ALLOW: ToolCallResult = { action: 'allow' }

export default async function (amp: PluginAPI) {
  try {
    // line.ts lexes and quotes for a POSIX shell; which shell Amp's shell
    // tool uses on Windows is not documented.
    if (process.platform === 'win32') return
    const project = amp.system.workspaceRoot
    const projectPlugins = project === null ? undefined : join(amp.helpers.filePathFromURI(project), '.amp', 'plugins')
    const others = () => otherToolCallPlugins(projectPlugins)
    let options = readOptions(await amp.configuration.get())
    let binary: { configured: string; path: string } | undefined
    let handler: { unsubscribe(): void } | undefined
    let logged: string | undefined

    const onToolCall = async (event: ToolCallEvent): Promise<ToolCallResult> => {
      try {
        if (process.env.PACE === '0' || !options.enabled) return ALLOW
        const shell = amp.helpers.shellCommandFromToolCall(event)
        // Cheapest test first: most lines are not heavy.
        if (shell === null || prefixAt(shell.command, options.patterns) === undefined) return ALLOW
        // A plugin added since this one loaded.
        if (others() !== undefined) return ALLOW
        // The input field the command is in: the one whose value it is. Its
        // name is not documented, so it is found rather than assumed.
        const keys = Object.keys(event.input).filter(k => event.input[k] === shell.command)
        if (keys.length !== 1) return ALLOW
        if (binary === undefined || binary.configured !== options.binary || !isFile(binary.path)) {
          const path = await locate(options.binary)
          binary = path === undefined ? undefined : { configured: options.binary, path }
        }
        if (binary === undefined) return ALLOW
        const command = rewrite(shell.command, options.patterns, binary.path)
        if (command === undefined) return ALLOW
        return { action: 'modify', input: { ...event.input, [keys[0]!]: command } }
      } catch {
        return ALLOW
      }
    }

    // Registers the handler only while enabled and no other plugin in sight
    // might handle tool.call; unregisters it otherwise.
    const apply = () => {
      try {
        let off: string | undefined
        if (!options.enabled) off = 'pace.enabled is not true in Amp\'s settings'
        else {
          const found = others()
          if (found !== undefined) off = `${found} may also handle tool.call`
        }
        if (off === undefined) {
          if (handler === undefined) handler = amp.on('tool.call', onToolCall)
          logged = undefined
          return
        }
        handler?.unsubscribe()
        handler = undefined
        // Settings change often; say why only when the reason does.
        if (off !== logged) amp.logger.log(`pace: not rewriting commands, since ${off}`)
        logged = off
      } catch (err) {
        handler?.unsubscribe()
        handler = undefined
        amp.logger.log(`pace: not rewriting commands: ${String(err)}`)
      }
    }
    amp.configuration.subscribe(config => {
      options = readOptions(config)
      apply()
    })
    apply()
  } catch (err) {
    amp.logger.log(`pace: not rewriting commands: ${String(err)}`)
  }
}

/** The plugin's settings in Amp's settings: `pace.enabled`, which must be
 *  `true` for it to act, and `pace.patterns` and `pace.binary`, with the
 *  same meaning as the Claude Code plugin's options. */
function readOptions(config: Record<string, unknown>): {
  enabled: boolean
  patterns: readonly Pattern[]
  binary: string
} {
  const patterns = config['pace.patterns']
  const binary = config['pace.binary']
  return {
    enabled: config['pace.enabled'] === true,
    patterns: typeof patterns === 'string' && patterns.trim() !== '' ? parsePatterns(patterns) : DEFAULT_PATTERNS,
    binary: typeof binary === 'string' ? binary.trim() : '',
  }
}

/** The first plugin other than this one, in the system and project plugin
 *  locations, that might handle `tool.call` ([`mayHandleToolCall`]); or
 *  `undefined` when there is none. The system location is
 *  `$XDG_CONFIG_HOME/amp/plugins`, else `~/.config/amp/plugins`, as the
 *  plugins page has it. */
function otherToolCallPlugins(projectPlugins: string | undefined): string | undefined {
  const xdg = process.env.XDG_CONFIG_HOME
  const system = join(xdg !== undefined && xdg !== '' ? xdg : join(homedir(), '.config'), 'amp', 'plugins')
  // Real paths on both sides, so a plugin directory linked in from a
  // dotfiles repository still recognises itself.
  const own = realpathSync(ownDir())
  for (const location of [system, projectPlugins]) {
    if (location === undefined) continue
    let entries: string[]
    try {
      entries = readdirSync(location)
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === 'ENOENT') continue
      return location
    }
    for (const entry of entries) {
      const path = resolve(location, entry)
      let real: string
      try {
        real = realpathSync(path)
      } catch {
        return path
      }
      if (real === own) continue
      if (mayHandleToolCall(path, path, 0)) return path
    }
  }
  return undefined
}

/** Whether a plugin, the file or directory `root`, might handle `tool.call`,
 *  judged from `path` within it: true if a source file mentions
 *  `tool.call`, or loads code from outside the plugin (a package, which
 *  could register handlers out of this scan's sight, or a path that leaves
 *  `root`), or loads a module named at run time; or if anything cannot be
 *  read, or nests deeper than a plugin plausibly does. `node_modules` is
 *  read like any other directory. */
function mayHandleToolCall(root: string, path: string, depth: number): boolean {
  try {
    if (statSync(path).isDirectory()) {
      if (depth > 8) return true
      return readdirSync(path).some(entry => mayHandleToolCall(root, join(path, entry), depth + 1))
    }
    if (!/\.[cm]?[jt]sx?$/.test(path)) return false
    const source = readFileSync(path, 'utf8')
    if (source.includes('tool.call')) return true
    return specifiers(source).some(spec => spec === undefined || !inside(root, path, spec))
  } catch {
    return true
  }
}

/** The modules a source file loads, statically or at run time, and
 *  re-exports; `undefined` for one not named by a string literal. Type-only
 *  imports and exports load nothing and are left out. Read by pattern, not
 *  parsed, so a match in a comment or string counts: an error that can only
 *  make the plugin stand down. */
function specifiers(source: string): (string | undefined)[] {
  const code = source.replace(/\b(?:import|export)\s+type\b[^;'"]*?\bfrom\s*(['"])[^'"]*\1/g, '')
  const found: (string | undefined)[] = []
  for (const m of code.matchAll(/\bfrom\s*(['"])([^'"]*)\1|\bimport\s*(['"])([^'"]*)\3/g)) {
    found.push(m[2] ?? m[4])
  }
  for (const m of code.matchAll(/\b(?:import|require)\s*\(\s*(?:(['"`])([^'"`]*)\1\s*\))?/g)) {
    found.push(m[2] !== undefined && m[1] !== '`' ? m[2] : undefined)
  }
  return found
}

/** Whether `spec`, loaded by the file `from`, is part of the plugin `root`:
 *  a relative path that stays within it, by name and, where it exists, by
 *  real path. Node's and Bun's built-in modules count as inside, since they
 *  register nothing with Amp. */
function inside(root: string, from: string, spec: string): boolean {
  if (spec.startsWith('node:') || spec.startsWith('bun:')) return true
  if (!spec.startsWith('./') && !spec.startsWith('../') && !spec.startsWith('/')) return false
  const within = (base: string, target: string) => {
    const rel = relative(base, target)
    return rel === '' || (rel !== '..' && !rel.startsWith(`..${sep}`) && !rel.startsWith(sep))
  }
  const target = resolve(dirname(from), spec)
  if (!within(root, target)) return false
  return !existsSync(target) || within(realpathSync(root), realpathSync(target))
}

/** This plugin's own directory. */
function ownDir(): string {
  return dirname(fileURLToPath(import.meta.url))
}

/** The pace binary: the configured path, else the first `pace` on PATH, and
 *  only if it says it is pace, as the Claude Code plugin checks. */
async function locate(configured: string): Promise<string | undefined> {
  const candidates =
    configured !== ''
      ? [configured]
      : (process.env.PATH ?? '')
          .split(':')
          .filter(dir => dir !== '')
          .map(dir => `${dir.replace(/\/+$/, '')}/pace`)
  for (const path of candidates) {
    if (!path.startsWith('/') || !isFile(path)) continue
    if (await saysPace(path)) return path
  }
  return undefined
}

function saysPace(path: string): Promise<boolean> {
  return new Promise(done => {
    execFile(path, ['--version'], { timeout: 5000 }, (err, stdout) => {
      done(err === null && String(stdout).startsWith('pace '))
    })
  })
}

function isFile(path: string): boolean {
  try {
    return statSync(path).isFile()
  } catch {
    return false
  }
}
