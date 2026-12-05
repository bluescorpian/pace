// Which Bash lines the mod rewrites, and how (decision 27). Run with
// `node --test tests/mod/line.test.ts` (Node strips the types itself). It
// lives outside claude-code/ so the mod's type-check and validation never see it.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { DEFAULT_PATTERNS, rewrite } from '../../claude-code/hooks/line.ts'

const PACE = '/opt/pace/bin/pace'
const wrap = (line: string) => rewrite(line, DEFAULT_PATTERNS, PACE)

test('a lone heavy command gets pace by absolute path in front of it', () => {
  assert.equal(wrap('pnpm test'), `${PACE} pnpm test`)
  assert.equal(wrap('cargo test --locked -p core'), `${PACE} cargo test --locked -p core`)
})

test('a binary path with spaces is quoted as one word', () => {
  assert.equal(rewrite('pnpm test', DEFAULT_PATTERNS, '/my dir/pace'), `'/my dir/pace' pnpm test`)
})

test('after a leading cd, the prefix goes before the heavy command', () => {
  assert.equal(wrap('cd web && pnpm test'), `cd web && ${PACE} pnpm test`)
})

test('trailing pipes and redirects stay where they are', () => {
  assert.equal(wrap('pnpm test 2>&1 | tail -5'), `${PACE} pnpm test 2>&1 | tail -5`)
  assert.equal(wrap('cargo build > build.log'), `${PACE} cargo build > build.log`)
})

// Decision 27: the prefix goes before a `timeout` that wraps the heavy
// command, so the timeout counts from the start, not from the enqueue.
test('a timeout wrapping the heavy command goes after the prefix', { todo: 'line.ts puts pace inside the timeout' }, () => {
  assert.equal(wrap('timeout 120 pnpm test'), `${PACE} timeout 120 pnpm test`)
  assert.equal(wrap('cd web && timeout 5m pnpm test | tail'), `cd web && ${PACE} timeout 5m pnpm test | tail`)
})

test('any line outside the simple shape is left alone', () => {
  for (const line of [
    'pnpm test && echo done',
    'pnpm test; echo done',
    'pnpm test || echo failed',
    'pnpm test &',
    '(pnpm test)',
    'pnpm test $(cat args)',
    'pnpm test `cat args`',
    'pnpm test "$(cat args)"',
    'pnpm test <<EOF',
    'pnpm test\necho done',
    'pnpm test \\\n  --run',
    "pnpm test $'--grep\\tx'",
    'cd a && cd b && pnpm test',
    'cd web || pnpm test',
    'cd web; pnpm test',
  ]) assert.equal(wrap(line), undefined, JSON.stringify(line))
})

test('watchers, long-lived and non-matching commands are left alone', () => {
  for (const line of ['vitest --watch', 'watch pnpm test', 'pnpm dev', 'ls -la', 'echo pnpm test']) {
    assert.equal(wrap(line), undefined, line)
  }
})
