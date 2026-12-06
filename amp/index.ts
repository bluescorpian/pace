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
// plugin's `allow` might count against its verdict. To change neither what a
// policy judges nor how, this plugin acts only while it can see that no other
// plugin handles `tool.call`: it reads every other plugin in the two plugin
// locations on disk, system and project, and stands down, registering
// nothing, if any mentions `tool.call` or cannot be read. Personal and
// workspace plugins live in Amp's hosted repositories, which it cannot read:
// that limit is stated in the README and decision 33.
//
// Fail-open: any error, or anything it cannot establish, leaves the command
// to run as typed. It never returns `reject-and-continue`, `synthesize` or
// `error` (the last stops the thread's worker).

import type { PluginAPI, ToolCallEvent, ToolCallResult } from '@ampcode/plugin'
import { execFile } from 'node:child_process'
import { readdirSync, readFileSync, statSync } from 'node:fs'
import { homedir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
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
    const found = others()
    if (found !== undefined) {
      amp.logger.log(`pace: not rewriting commands, since ${found} may also handle tool.call`)
      return
    }
    let options = readOptions(await amp.configuration.get())
    amp.configuration.subscribe(config => {
      options = readOptions(config)
    })
    let binary: { configured: string; path: string } | undefined

    amp.on('tool.call', async (event: ToolCallEvent): Promise<ToolCallResult> => {
      try {
        if (process.env.PACE === '0') return ALLOW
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
    })
  } catch (err) {
    amp.logger.log(`pace: not rewriting commands: ${String(err)}`)
  }
}

/** The plugin's settings, `pace.patterns` and `pace.binary`, in Amp's
 *  settings, with the same meaning as the Claude Code plugin's options. */
function readOptions(config: Record<string, unknown>): { patterns: readonly Pattern[]; binary: string } {
  const patterns = config['pace.patterns']
  const binary = config['pace.binary']
  return {
    patterns: typeof patterns === 'string' && patterns.trim() !== '' ? parsePatterns(patterns) : DEFAULT_PATTERNS,
    binary: typeof binary === 'string' ? binary.trim() : '',
  }
}

/** The first plugin other than this one, in the system and project plugin
 *  locations, whose source mentions `tool.call` or cannot be read; or
 *  `undefined` when there is none. The system location is
 *  `$XDG_CONFIG_HOME/amp/plugins`, else `~/.config/amp/plugins`, as the
 *  plugins page has it. */
function otherToolCallPlugins(projectPlugins: string | undefined): string | undefined {
  const xdg = process.env.XDG_CONFIG_HOME
  const system = join(xdg !== undefined && xdg !== '' ? xdg : join(homedir(), '.config'), 'amp', 'plugins')
  const own = resolve(ownDir())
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
      if (path === own) continue
      if (mentionsToolCall(path, 0)) return path
    }
  }
  return undefined
}

/** Whether a plugin file, or any file in a plugin directory, mentions
 *  `tool.call`; true when it cannot be read, or nests deeper than a plugin
 *  plausibly does. */
function mentionsToolCall(path: string, depth: number): boolean {
  try {
    if (statSync(path).isDirectory()) {
      if (depth > 8) return true
      return readdirSync(path).some(entry => entry !== 'node_modules' && mentionsToolCall(join(path, entry), depth + 1))
    }
    if (!/\.[cm]?[jt]sx?$/.test(path)) return false
    return readFileSync(path, 'utf8').includes('tool.call')
  } catch {
    return true
  }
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
