// The parts of view/ that need no T3: `node --test layers/t3-env/test-view.mjs`.
// The rest is e2e/view.mjs.
import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { test } from 'node:test'

process.env.T3CODE_HOME = fs.mkdtempSync(path.join(os.tmpdir(), 'rig-view-'))
const { parseRemote } = await import('./view/repository.mjs')
const { isShown } = await import('./view/service.mjs')
const state = await import('./view/state.mjs')

test('a remote names a repository, and nothing else of it is kept', () => {
  const app = { key: 'git.example.com/team/app', host: 'git.example.com', path: 'team/App', url: 'https://git.example.com/team/App.git' }
  for (const remote of [
    'https://git.example.com/team/App.git',
    'https://user:secret@git.example.com/team/App',
    'https://git.example.com/team/App/',
    'ssh://git@git.example.com:2222/team/App.git',
    'git@git.example.com:team/App.git',
  ]) {
    assert.deepEqual(parseRemote(remote), app, remote)
  }
  assert.equal(parseRemote('https://git.example.com:8443/a/b').url, 'https://git.example.com:8443/a/b.git')
})

test('a remote that is no web address of a repository is none', () => {
  for (const remote of [
    undefined,
    '',
    '/home/agent/projects/mine',
    'file:///home/agent/.git',
    'ext::sh -c touch% /tmp/x',
    '--upload-pack=touch x',
    'https://git.example.com/../../etc/passwd',
    'https://git.example.com/-x/app',
    'https://git.example.com/team/app?x=1',
    'https://git.example.com/app',
    'https://localhost/team/app',
    'https://git.example.com/team/a b',
    'https://git.example.com/team/.git',
    `https://git.example.com/${'a/'.repeat(300)}b`,
  ]) {
    assert.equal(parseRemote(remote), undefined, String(remote))
  }
})

test('homes and what runs in them are not shown', () => {
  const session = { id: 'a', status: 'idle' }
  assert.ok(isShown(session))
  assert.ok(isShown({ ...session, status: 'recycled', fs: { workdirHostPath: '/data/workdirs/a' } }))
  assert.ok(!isShown({ ...session, fs: { workdirHostPath: '/data/sessions/t3-1/home' } }))
  assert.ok(!isShown({ ...session, workdir: { kind: 'host', path: '/data/sessions/t3-1/home/projects/x' } }))
  assert.ok(!isShown({ ...session, fs: { workdirHostPath: '/data/workdirs/h1/app' } }, 'h1'))
  assert.ok(isShown({ ...session, fs: { workdirHostPath: '/data/workdirs/h11' } }, 'h1'))
  assert.ok(!isShown({ ...session, status: 'creating' }))
  assert.ok(!isShown({ ...session, id: '../x' }))
})

test('state files stay in their folder', () => {
  for (const id of ['..', '../x', 'a/b', '', '.hidden', undefined]) assert.throws(() => state.write(id, 'thread', 'x'))
  state.expect('s', 'two', 'second', 2)
  state.expect('s', 'one', 'first', 1)
  assert.deepEqual(state.expected('s').map((e) => e.turn), ['one', 'two'])
  state.markSeen('s', ['one'])
  assert.ok(state.seen('s').has('one'))
  assert.deepEqual(state.knownIds(), ['s'])
  state.forget('s')
  assert.deepEqual(state.knownIds(), [])
})

test('an announced message is known when T3 trims or wraps it', () => {
  assert.ok(state.sameMessage('  fix\nthe bug ', 'fix the bug'))
  assert.ok(state.sameMessage('<context>x</context>\nfix the bug', 'fix the bug'))
  assert.ok(!state.sameMessage('something else', 'fix the bug'))
  assert.ok(!state.sameMessage('anything', '  '))
})
