// pace's Claude Code adapter (decisions 26, 27 and 29 of docs/design/spec.md).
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
// Fail-open: until the served call has started, any failure (no pace binary,
// an unknown agent, an error) runs the call as typed. Once it has started it
// is never run a second time.

import type { AgentInfo, EngineInterface, Register, ToolCallResult } from 'claude-code'
import { DEFAULT_PATTERNS, heavyStart, parsePatterns, rewrite, shellQuote } from './line'

/** Calls whose served run has started, by tool_use_id: never run again. */
const serving = new Set<string>()

export const register: Register = (on, options) => {
  const patterns =
    typeof options.patterns === 'string' && options.patterns.trim() !== ''
      ? parsePatterns(options.patterns)
      : DEFAULT_PATTERNS
  const configured = typeof options.binary === 'string' ? options.binary.trim() : ''
  let found: string | undefined

  on('tool.run', { tool: 'Bash' }, async ($, e, next) => {
    if (e.tool !== 'Bash' || (await $.env.get('PACE')) === '0') return next(e)
    // Cheapest test first: most lines are not heavy.
    if (heavyStart(e.command, patterns) === undefined) return next(e)
    if (found === undefined || !(await isFile($, found))) found = await locate($, configured)
    if (found === undefined) return next(e)
    let command = rewrite(e.command, patterns, found)!
    if (e.agentId !== undefined) {
      const agent = (await $.agent.list()).find((a: AgentInfo) => a.id === e.agentId)
      if (agent === undefined) return next(e)
      command = `(cd ${shellQuote(agent.cwd)} && ${command})`
    }
    const { tool: _tool, tool_use_id: id, agentId: _agent, requestMeta: _meta, ...args } = e
    // An interrupted turn: let the engine handle the call as typed.
    if (next.signal.aborted) return next(e)
    serving.add(id)
    try {
      return answer(await $.tool.call({ tool: 'Bash', ...args, command }))
    } catch (err) {
      // `$.tool.call` rejects when the call is aborted, which may be after
      // the command started, and the rejection does not say which: so this is
      // never treated as "nothing ran".
      return { deny: mayStillRun(String(err)) }
    } finally {
      serving.delete(id)
    }
  }).catch(($, e, next) =>
    // Before the served run starts, a failure runs the call as typed; after,
    // it is reported, since the command may already have run.
    serving.has(e.tool_use_id) ? { deny: mayStillRun(next.error.message ?? next.error.kind) } : next(e),
  )
}

/** The error for a served call that ended without a result: the command may
 *  still be running under pace, so it must not be run again (decision 28). */
function mayStillRun(cause: string): string {
  return (
    `pace: this command was started under pace and its result was lost (${cause}). ` +
    'It may still be running or queued: do not run it again. `pace status` lists running and waiting jobs; ' +
    '`pace history` shows it once it has ended.'
  )
}

/** The served call's outcome as this call's own: the Bash record on success,
 *  the tool's error text as the call's error otherwise. */
function answer(inner: ToolCallResult<'Bash'>): ToolCallResult<'Bash'> {
  if (inner.deny !== undefined) return { deny: inner.deny }
  if (inner.isError === true) return { deny: inner.text ?? 'the command failed' }
  return inner.context === undefined ? { result: inner.result } : { result: inner.result, context: inner.context }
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
