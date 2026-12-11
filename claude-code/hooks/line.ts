// Which Bash lines the mod wraps, and where the prefix goes (decision 27).
// Pure: no engine calls, so it can be tested on its own.
//
// A line is wrapped only when it has this shape, and is left alone otherwise:
//
//   [cd DIR &&] [timeout [OPTS] DURATION] HEAVY... [REDIRECTS] [| ANY...]...
//
// where HEAVY... matches one of the heavy patterns. The prefix goes after
// any `cd`, so the job starts in the directory `cd` chose, and before any
// `timeout`, so the timeout counts from the job's start, not from the
// enqueue (pace's history looks past `timeout` to the heavy command,
// src/identity.rs). Anything the lexer does not understand fully (command or process
// substitution, a heredoc, a newline, a comment, a subshell, `;`, `||`, `&`,
// a second `&&`) leaves the line alone, as does an environment assignment
// before the command.

/** One heavy pattern: words a command must start with. A word ending in `*`
 *  matches any word with that prefix. The first word also matches a path
 *  whose last component it is (`node_modules/.bin/vitest`). Not the
 *  character globs of pace's `priority` patterns (src/priority.rs). */
export type Pattern = readonly string[]

/**
 * The default heavy patterns: steps, not whole gates (decision 4), drawn from
 * the command classes in docs/design/research/session-workload.md. Gate
 * scripts (`pnpm gate`, `pnpm check`, `gate.mjs`) are left out on purpose: a
 * gate that sequences steps would hold its worst step's memory for its whole
 * run, and some gate scripts still run their own queue (both in decision 4).
 * Watchers and dev servers never belong here (docs/design/README.md, Non-goals).
 */
export const DEFAULT_PATTERNS: readonly Pattern[] = [
  // unit tests
  'vitest', 'jest', 'pytest',
  'npx vitest', 'npx jest', 'pnpm vitest', 'pnpm jest',
  'pnpm exec vitest', 'pnpm exec jest',
  'pnpm test', 'pnpm run test', 'npm test', 'npm run test', 'yarn test',
  'cargo test', 'cargo nextest', 'go test',
  // typecheck
  'tsc', 'tsgo', 'npx tsc', 'npx tsgo', 'pnpm tsc', 'pnpm tsgo',
  'pnpm exec tsc', 'pnpm exec tsgo',
  'pnpm typecheck', 'pnpm run typecheck', 'npm run typecheck',
  // lint
  'eslint', 'npx eslint', 'pnpm eslint', 'pnpm exec eslint',
  'pnpm lint', 'pnpm run lint', 'npm run lint', 'cargo clippy',
  // build
  'pnpm build', 'pnpm run build', 'npm run build', 'vite build', 'next build',
  'cargo build', 'go build',
  // end-to-end
  'playwright test', 'npx playwright test', 'pnpm playwright test',
  'pnpm exec playwright test',
].map(p => p.split(' '))

/** Patterns from text: one per line or comma-separated, words split on
 *  whitespace; blank entries dropped. */
export function parsePatterns(text: string): Pattern[] {
  return text
    .split(/[\n,]/)
    .map(entry => entry.trim().split(/\s+/).filter(w => w !== ''))
    .filter(words => words.length > 0)
}

/** The line with `binary` inserted before its heavy command or the
 *  `timeout` wrapping it, or `undefined` when the line is not of the simple
 *  shape or matches no pattern. */
export function rewrite(line: string, patterns: readonly Pattern[], binary: string): string | undefined {
  const at = prefixAt(line, patterns)
  if (at === undefined) return undefined
  return `${line.slice(0, at)}${shellQuote(binary)} ${line.slice(at)}`
}

/** Where the prefix goes in `line`: the start of its heavy command, or of
 *  the `timeout` wrapping it; `undefined` when the line is left alone (see
 *  the top of this file). */
export function prefixAt(line: string, patterns: readonly Pattern[]): number | undefined {
  const tokens = lex(line)
  if (tokens === undefined) return undefined
  let i = 0
  const word = (k: number): Word | undefined => {
    const t = tokens[k]
    return t?.kind === 'word' ? t : undefined
  }
  if (word(0)?.text === 'cd') {
    const op = tokens[2]
    if (word(1) === undefined || op?.kind !== 'op' || op.text !== '&&') return undefined
    i = 3
  }
  // The first command: its words, with redirections and their targets
  // skipped. Then only pipes to further commands may follow.
  const words: Word[] = []
  let isFirst = true
  for (; i < tokens.length; i++) {
    const t = tokens[i]!
    if (t.kind === 'word') {
      if (isFirst) words.push(t)
      continue
    }
    if (REDIRECTS.has(t.text.replace(/^\d+/, ''))) {
      if (word(i + 1) === undefined) return undefined
      i++
      continue
    }
    if (t.text === '|' || t.text === '|&') {
      if (word(i + 1) === undefined) return undefined
      isFirst = false
      continue
    }
    return undefined
  }
  const heavy = peelTimeout(words)
  if (heavy === undefined || heavy.length === 0) return undefined
  const texts = heavy.map(w => w.text)
  if (/^[A-Za-z_][A-Za-z0-9_]*=/.test(texts[0]!)) return undefined
  if (texts.some(isWatch)) return undefined
  if (!patterns.some(p => matches(p, texts))) return undefined
  return words[0]!.start
}

/** The words after a leading `timeout [OPTS] DURATION`, or all of them when
 *  there is none; `undefined` for a `timeout` this does not understand. */
function peelTimeout(words: Word[]): Word[] | undefined {
  if (words[0]?.text !== 'timeout') return words
  let j = 1
  while (words[j]?.text.startsWith('-')) {
    const opt = words[j]!.text
    j += opt === '-s' || opt === '-k' || opt === '--signal' || opt === '--kill-after' ? 2 : 1
  }
  if (!/^\d+(\.\d+)?[smhd]?$/.test(words[j]?.text ?? '')) return undefined
  return words.slice(j + 1)
}

function matches(pattern: Pattern, words: readonly string[]): boolean {
  if (pattern.length === 0 || words.length < pattern.length) return false
  return pattern.every((p, k) => {
    const w = k === 0 ? basename(words[0]!) : words[k]!
    return p.endsWith('*') ? w.startsWith(p.slice(0, -1)) : w === p
  })
}

function basename(path: string): string {
  return path.slice(Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\')) + 1)
}

/** A watcher runs until stopped and is never scheduled (design Non-goals). */
function isWatch(word: string): boolean {
  return word === 'watch' || word.startsWith('--watch')
}

/** `text` as one shell word for bash: bare when that is safe, else in single
 *  quotes. */
export function shellQuote(text: string): string {
  return /^[A-Za-z0-9_\/.:+@%=-]+$/.test(text) ? text : `'${text.replaceAll("'", `'\\''`)}'`
}

type Word = { kind: 'word'; text: string; start: number }
type Op = { kind: 'op'; text: string; start: number }
type Token = Word | Op

/** Operators that redirect, after any leading file descriptor number. Each
 *  takes the next word as its target. */
const REDIRECTS = new Set(['<', '>', '>>', '>|', '>&', '<&', '&>', '&>>'])

/** Operators the lexer reads, longest first. */
const OPS = ['&>>', '&&', '||', '|&', '>>', '>|', '>&', '<&', '&>', '|', '&', ';', '<', '>', '(', ')']

/**
 * Splits a line into words (quotes removed) and operators, each with where
 * it starts. `undefined` for anything outside the simple shape: a newline or
 * a backslash-newline, a comment, a heredoc, command or process substitution,
 * `$'...'` or `$"..."` quoting, or an unterminated quote.
 */
export function lex(line: string): Token[] | undefined {
  const tokens: Token[] = []
  let i = 0
  while (i < line.length) {
    const c = line[i]!
    if (c === ' ' || c === '\t') {
      i++
      continue
    }
    if (c === '\n' || c === '\r' || c === '#' || c === '`') return undefined
    if (line.startsWith('<<', i) || line.startsWith('<(', i) || line.startsWith('>(', i)) return undefined
    const op = OPS.find(o => line.startsWith(o, i))
    if (op !== undefined) {
      tokens.push({ kind: 'op', text: op, start: i })
      i += op.length
      continue
    }
    // A word: runs of bare, quoted and escaped characters up to a blank or
    // an operator.
    const start = i
    let text = ''
    while (i < line.length) {
      const d = line[i]!
      if (d === ' ' || d === '\t' || d === '\n' || d === '\r' || d === '`') break
      if (OPS.some(o => line.startsWith(o, i))) break
      // `$(...)` is a substitution; `$'...'` and `$"..."` quote by rules
      // this lexer does not read (ANSI-C escapes, locale translation).
      if (d === '$' && (line[i + 1] === '(' || line[i + 1] === "'" || line[i + 1] === '"')) return undefined
      if (d === '\\') {
        // A trailing backslash, or a backslash-newline (a line continuation).
        if (i + 1 >= line.length || line[i + 1] === '\n' || line[i + 1] === '\r') return undefined
        text += line[i + 1]
        i += 2
      } else if (d === "'") {
        const end = line.indexOf("'", i + 1)
        if (end < 0) return undefined
        text += line.slice(i + 1, end)
        i = end + 1
      } else if (d === '"') {
        i++
        for (;;) {
          if (i >= line.length) return undefined
          const q = line[i]!
          if (q === '"') break
          if (q === '`' || (q === '$' && line[i + 1] === '(')) return undefined
          if (q === '\\' && (line[i + 1] === '\n' || line[i + 1] === '\r')) return undefined
          if (q === '\\' && i + 1 < line.length) {
            text += line[i + 1]
            i += 2
          } else {
            text += q
            i++
          }
        }
        i++
      } else {
        text += d
        i++
      }
    }
    // A file descriptor number written against a redirection (`2>&1`)
    // belongs to the operator.
    const next = OPS.find(o => line.startsWith(o, i))
    if (/^\d+$/.test(line.slice(start, i)) && next !== undefined && /^[<>]/.test(next)) {
      tokens.push({ kind: 'op', text: line.slice(start, i) + next, start })
      i += next.length
      continue
    }
    tokens.push({ kind: 'word', text, start })
  }
  return tokens
}
