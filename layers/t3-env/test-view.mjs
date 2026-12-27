// The parts of view/ that need no T3: `node --test layers/t3-env/test-view.mjs`.
// The rest is e2e/view.mjs.
import assert from 'node:assert/strict'
import fs from 'node:fs'
import http from 'node:http'
import os from 'node:os'
import path from 'node:path'
import { test } from 'node:test'

process.env.T3CODE_HOME = fs.mkdtempSync(path.join(os.tmpdir(), 'rig-view-'))
process.env.RIG_VIEW_SETTLE_MS = '300'
const { parseRemote } = await import('./view/repository.mjs')
const { restart } = await import('./view/server.mjs')
const { isShown, View } = await import('./view/service.mjs')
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

test('a session gets what the holder typed, without the instructions T3 adds', () => {
  const text = (value) => ({ type: 'text', text: value })
  const mode = (name) => `## T3 Code interaction mode: ${name}\n\nRules of ${name}.\n\nMore of them.`
  const wrap = (words, name) => [
    text(`<user_request>\n${words}\n</user_request>\n\n<t3_code_instructions>\n${mode(name)}\n\n## T3 Code browser\n\nUse \`preview_open\`.\n</t3_code_instructions>`),
    { type: 'image', data: 'x' },
    text('<runtime_info>You are running in T3 Code.'),
  ]
  const image = { type: 'image', data: 'x' }
  assert.deepEqual(state.forSession('w', wrap('fix\n\nthe bug', 'Default')), [text('fix\n\nthe bug'), image])
  // An older T3 puts the instructions first.
  const older = [text(`<t3_code_instructions>\n${mode('Default')}\n</t3_code_instructions>\n\n<user_request>\nfix the bug\n</user_request>`)]
  assert.deepEqual(state.forSession('w', older), [text('fix the bug')])
  // What the holder typed about those tags is theirs.
  const quoted = [text('why is there </user_request>\n\n<t3_code_instructions>\nx in my log?')]
  assert.deepEqual(state.forSession('w', quoted), quoted)
  assert.deepEqual(state.forSession('w', []), [])

  // Plan mode is only a text, so losing it would let the agent edit.
  assert.deepEqual(state.forSession('w', wrap('look', 'Plan')), [text(`look\n\n${mode('Plan')}`), image])
  assert.deepEqual(state.forSession('w', [text('and there')]), [text('and there')])
  assert.deepEqual(state.forSession('w', wrap('do it', 'Default')), [text(`do it\n\n${mode('Default')}`), image])
  // T3 told it with a prompt that the session did not get, and then a command.
  state.forSession('w', wrap('of another client', 'Plan'), false)
  assert.deepEqual(state.forSession('w', [text('/compact')]), [text('/compact')])
  assert.deepEqual(state.forSession('w', [text('look')]), [text(`look\n\n${mode('Plan')}`)])
  state.forget('w')
})

test('an announced message is known when T3 trims or wraps it', () => {
  assert.ok(state.sameMessage('  fix\nthe bug ', 'fix the bug'))
  assert.ok(state.sameMessage('<context>x</context>\nfix the bug', 'fix the bug'))
  assert.ok(!state.sameMessage('something else', 'fix the bug'))
  assert.ok(!state.sameMessage('anything', '  '))
})

test('only a thread deleted for itself deletes its session', async () => {
  const deleted = []
  const runtime = http.createServer((request, response) => {
    deleted.push(`${request.method} ${request.url}`)
    response.writeHead(204).end()
  })
  await new Promise((resolve) => runtime.listen(0, '127.0.0.1', resolve))
  process.env.RIG_RUNTIME_URL = `http://127.0.0.1:${runtime.address().port}`
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))
  /** A view of one project with the sessions `ids`, each in the thread `t-<id>`. */
  const view = (...ids) => {
    const made = new View({}, {})
    const threads = ids.map((id) => ({ id: `t-${id}`, projectId: 'p' }))
    made.haveSnapshot = () => {}
    made.shell({ kind: 'snapshot', snapshot: { projects: [{ id: 'p' }], threads } })
    for (const id of ids) {
      state.write(id, 'thread', `t-${id}`)
      made.threads.set(id, `t-${id}`)
    }
    return made
  }
  const remove = (from, id) => from.shell({ kind: 'thread.removed', threadId: `t-${id}`, deleted: true })
  try {
    remove(view('one', 'two'), 'one')
    await sleep(600)
    assert.deepEqual(deleted.splice(0), ['DELETE /v1/sessions/one'])
    assert.ok(!state.known('one'))

    // A project of many threads takes longer to go than one wait.
    const slow = view('a', 'b', 'c')
    for (const id of ['a', 'b', 'c']) {
      remove(slow, id)
      remove(slow, id) // T3 may say it twice.
      await sleep(200)
    }
    slow.shell({ kind: 'project.removed', projectId: 'p' })
    const lost = view('d')
    remove(lost, 'd')
    lost.over = true
    const unknown = view('e')
    unknown.shells.clear()
    remove(unknown, 'e')
    await sleep(600)
    assert.deepEqual(deleted, [])
    for (const id of ['a', 'b', 'c', 'd', 'e']) assert.ok(state.has(id, 'hidden') && !state.has(id, 'thread'), id)
  } finally {
    runtime.close()
  }
})

test('the server starts again in the folder of the helper, not in the home', async () => {
  const launch = path.join(process.env.T3CODE_HOME, 'ssh-launch', 'one')
  const started = path.join(launch, 'started-in')
  fs.mkdirSync(launch, { recursive: true })
  fs.writeFileSync(path.join(launch, 'managed'), 'managed')
  fs.writeFileSync(path.join(launch, 'pid'), '0')
  fs.writeFileSync(path.join(launch, 'run-t3.sh'), `#!/bin/sh\npwd -P > '${started}'\nexit 1\n`, { mode: 0o755 })
  await restart(() => {})
  // rig refuses the session T3 looks at a provider with when it is in the home.
  assert.equal(fs.readFileSync(started, 'utf8').trim(), fs.realpathSync(process.cwd()))
})
