// Which release binary the mod fetches and how it checks it (decision 33).
// The archive names are the ones .github/workflows/release.yml builds.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { archiveName, binaryName, isOlderVersion, isVersion, parseChecksum, releaseUrl } from '../../claude-code/hooks/release.ts'

test('each built target maps to the archive the release workflow names', () => {
  assert.equal(archiveName('linux', 'x86_64\n'), 'pace-x86_64-unknown-linux-musl.tar.gz')
  assert.equal(archiveName('linux', 'aarch64'), 'pace-aarch64-unknown-linux-musl.tar.gz')
  assert.equal(archiveName('wsl', 'x86_64'), 'pace-x86_64-unknown-linux-musl.tar.gz')
  assert.equal(archiveName('macos', 'x86_64'), 'pace-x86_64-apple-darwin.tar.gz')
  assert.equal(archiveName('macos', 'arm64'), 'pace-aarch64-apple-darwin.tar.gz')
  assert.equal(archiveName('windows', 'AMD64'), 'pace-x86_64-pc-windows-msvc.zip')
})

test('a platform with no release gets no archive', () => {
  assert.equal(archiveName('windows', 'ARM64'), undefined)
  assert.equal(archiveName('linux', 'riscv64'), undefined)
  assert.equal(archiveName('unknown', 'x86_64'), undefined)
  assert.equal(archiveName(undefined, 'x86_64'), undefined)
})

test('the binary is pace.exe on Windows and pace elsewhere', () => {
  assert.equal(binaryName('windows'), 'pace.exe')
  assert.equal(binaryName('linux'), 'pace')
})

test('the release fetched is the one tagged with the plugin version', () => {
  assert.equal(
    releaseUrl('0.3.1', 'pace-x86_64-apple-darwin.tar.gz'),
    'https://github.com/bluescorpian/pace/releases/download/v0.3.1/pace-x86_64-apple-darwin.tar.gz',
  )
})

const SUM = 'AB'.repeat(32)
const ARCHIVE = 'pace-x86_64-unknown-linux-musl.tar.gz'

test("the checksum is read from sha256sum's and shasum's output", () => {
  assert.equal(parseChecksum(`${SUM}  ${ARCHIVE}\n`, ARCHIVE), SUM.toLowerCase())
  assert.equal(parseChecksum(`${SUM} *${ARCHIVE}\r\n`, ARCHIVE), SUM.toLowerCase())
})

test('a checksum for another file, or a malformed one, is not taken', () => {
  assert.equal(parseChecksum(`${SUM}  pace-aarch64-apple-darwin.tar.gz\n`, ARCHIVE), undefined)
  assert.equal(parseChecksum(`${SUM.slice(2)}  ${ARCHIVE}\n`, ARCHIVE), undefined)
  assert.equal(parseChecksum('<html>Not Found</html>', ARCHIVE), undefined)
})

test('the fetched binary must print exactly pace <version>', () => {
  assert.equal(isVersion('pace 0.3.1\n', '0.3.1'), true)
  assert.equal(isVersion('pace 0.3.10', '0.3.1'), false)
  assert.equal(isVersion('pace 0.3.1-dev', '0.3.1'), false)
  assert.equal(isVersion('not pace 0.3.1', '0.3.1'), false)
})

// Folders of older versions are deleted: a wrong true deletes a binary a
// newer session may be running.
test('only a strictly lower semver counts as older', () => {
  assert.equal(isOlderVersion('0.3.0', '0.3.1'), true)
  assert.equal(isOlderVersion('0.9.0', '0.10.0'), true)
  assert.equal(isOlderVersion('1.0.0-rc.1', '1.0.0'), true)
  assert.equal(isOlderVersion('1.0.0-alpha.2', '1.0.0-alpha.10'), true)
  assert.equal(isOlderVersion('0.3.1', '0.3.1'), false)
  assert.equal(isOlderVersion('0.3.1+build', '0.3.1'), false)
  assert.equal(isOlderVersion('0.3.2', '0.3.1'), false)
  assert.equal(isOlderVersion('0.10.0', '0.9.0'), false)
  assert.equal(isOlderVersion('1.0.0', '1.0.0-rc.1'), false)
})

test('a name that is not semver is never older', () => {
  for (const other of ['v0.1.0', '00.1.0', '0.01.0', 'fetch-x', '0.1', '']) {
    assert.equal(isOlderVersion(other, '9.9.9'), false, other)
  }
  assert.equal(isOlderVersion('0.1.0', 'fetch-x'), false)
})
