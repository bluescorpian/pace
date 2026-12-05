// pace's Claude Code adapter (decisions 26, 27 and 29 of docs/design/spec.md).
//
// A Bash call whose line has the simple shape and matches a heavy pattern
// (./line.ts) is run under pace, by absolute path, but only when the user's
// own rules allow the line as typed: the mod asks the engine's verdict on the
// original call with `$.tool.check`, and anything the rules would ask about or
// deny passes through untouched, to run unqueued under the normal flow.
//
// The engine judges the rewritten line afresh, and no rule names it, so it
// would meet a prompt the original did not (seen in the slice 4 probe, in
// default and auto mode alike). The `tool.check` hook below therefore gives
// the rewritten call the original's allow, and only that: a deny stands, and
// so does an ask raised by a settings hook or another plugin, which judged the
// call as it will run.
//
// Every failure leaves the call as typed: a hook that throws is skipped by
// the engine and the call runs untouched (the fail-open constraint).

import type { EngineInterface, Register } from 'claude-code'
import { DEFAULT_PATTERNS, heavyStart, parsePatterns, rewrite } from './line'

/** Rewritten calls in flight: tool_use_id to the line as rewritten. */
const rewritten = new Map<string, string>()

export const register: Register = (on, options) => {
  const patterns =
    typeof options.patterns === 'string' && options.patterns.trim() !== ''
      ? parsePatterns(options.patterns)
      : DEFAULT_PATTERNS
  const configured = typeof options.binary === 'string' ? options.binary.trim() : ''
  let found: string | undefined

  on('tool.call', { tool: 'Bash' }, async ($, e, next) => {
    if (e.tool !== 'Bash' || (await $.env.get('PACE')) === '0') return next(e)
    // Cheapest test first: most lines are not heavy.
    if (heavyStart(e.command, patterns) === undefined) return next(e)
    if (found === undefined || !(await isFile($, found))) found = await locate($, configured)
    if (found === undefined) return next(e)
    const command = rewrite(e.command, patterns, found)!
    const { tool: _tool, tool_use_id: _id, agentId: _agent, requestMeta: _meta, ...input } = e
    const { decision } = await $.tool.check({ tool: 'Bash', input })
    if (decision !== 'allow') return next(e)
    rewritten.set(e.tool_use_id, command)
    try {
      return await next({ ...e, command })
    } finally {
      rewritten.delete(e.tool_use_id)
    }
  }).catch(($, e, next) => next(e)) // not a guard: on failure the call runs as typed

  on('tool.check', { tool: 'Bash' }, async ($, e, next) => {
    const verdict = await next(e)
    const id = e.tool_use_id
    if (id === undefined || verdict.decision !== 'ask') return verdict
    if (verdict.hook !== undefined || verdict.plugin !== undefined) return verdict
    if (rewritten.get(id) !== (e.input as { command?: unknown }).command) return verdict
    return { decision: 'allow', reason: `${$.plugin.name}: the command as typed is allowed; this runs it under pace` }
  }).catch(($, e, next) => next(e)) // on failure the engine's own verdict stands
}

/** The pace binary: the configured path, else the first `pace` on PATH, and
 *  only if it says it is pace (as the repo shims check, src/init.rs). */
async function locate($: EngineInterface, configured: string): Promise<string | undefined> {
  const { platform } = await $.session.info()
  const isWindows = platform === 'windows'
  const candidates =
    configured !== ''
      ? [configured]
      : ((await $.env.get('PATH')) ?? '')
          .split(isWindows ? ';' : ':')
          .filter(dir => dir !== '')
          .map(dir => `${dir.replace(/[\\/]+$/, '')}${isWindows ? '\\pace.exe' : '/pace'}`)
  for (const path of candidates) {
    if (!path.startsWith('/') && !/^[A-Za-z]:[\\/]/.test(path)) continue
    if (!(await isFile($, path))) continue
    try {
      const { exitCode, stdout } = await $.process.run([path, '--version'], { timeoutMs: 5000 })
      if (exitCode === 0 && stdout.startsWith('pace ')) return path
    } catch {
      // Not runnable: try the next one.
    }
  }
  return undefined
}

async function isFile($: EngineInterface, path: string): Promise<boolean> {
  try {
    return (await $.fs.stat(path)).kind === 'file'
  } catch {
    return false
  }
}
