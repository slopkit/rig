#!/usr/bin/env node
// The session view against a real T3 and a real runtime.
//
//   node layers/t3-env/e2e/view.mjs --t3 <t3> --runtime <rig-runtime> --rig <rig> [--bin <dir>] [--idle] [--keep]
//
// Everything runs in a folder of its own: a plain runtime (no sandbox) with the
// `echo` agent, T3 as its SSH launcher would leave it, and the helper, which
// starts that T3 and runs the adapter as its provider. `--bin` goes first on the
// PATH (the session root's /bin, for the layer's `git`). `--idle` also waits out
// T3's idle timeout, which takes three minutes.

import { execFileSync, spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import fs from 'node:fs'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { parseArgs } from 'node:util'
import { Runtime, T3 } from '../view/wire.mjs'

const { values: options } = parseArgs({
  options: {
    t3: { type: 'string' },
    runtime: { type: 'string' },
    rig: { type: 'string' },
    bin: { type: 'string' },
    idle: { type: 'boolean' },
    keep: { type: 'boolean' },
  },
})
for (const name of ['t3', 'runtime', 'rig']) if (!options[name]) throw new Error(`--${name} is missing`)

const VIEW = path.resolve(import.meta.dirname, '../view')
// Not in /tmp: the runtime takes no workdir there.
fs.mkdirSync(path.join(os.homedir(), '.cache'), { recursive: true })
const W = fs.mkdtempSync(path.join(os.homedir(), '.cache', 'rig-view-'))
const dir = (...parts) => {
  const at = path.join(W, ...parts)
  fs.mkdirSync(at, { recursive: true })
  return at
}
const HOME = dir('home')
const T3_HOME = path.join(HOME, '.t3')
const SESSIONS = dir('sessions')
const STATE = path.join(T3_HOME, 'rig-view')
const LAUNCH = dir('home/.t3/ssh-launch/e2e')
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))
const freePort = () =>
  new Promise((resolve) => {
    const probe = net.createServer().listen(0, '127.0.0.1', () => {
      const { port } = probe.address()
      probe.close(() => resolve(port))
    })
  })
const until = async (what, ms = 15_000) => {
  const end = Date.now() + ms
  for (;;) {
    const value = await Promise.resolve(what()).catch(() => undefined)
    if (value || Date.now() > end) return value
    await sleep(150)
  }
}
const file = (...parts) => {
  try {
    return fs.readFileSync(path.join(...parts), 'utf8').trim()
  } catch {
    return undefined
  }
}

const env = {
  HOME,
  PATH: [options.bin, process.env.PATH].filter(Boolean).join(':'),
  SHELL: '/bin/sh',
  T3CODE_HOME: T3_HOME,
  RIG_VIEW_SESSIONS: SESSIONS,
  RIG_VIEW_RIG: path.resolve(options.rig),
  RIG_VIEW_POLL_MS: '2000',
  RIG_VIEW_SETTLE_MS: '3000',
  RIG_SESSION_ID: 'home-of-t3',
  RIG_RUNTIME_URL: `http://127.0.0.1:${await freePort()}`,
  RIG_RUNTIME_TOKEN: randomUUID(),
}
Object.assign(process.env, { RIG_RUNTIME_URL: env.RIG_RUNTIME_URL, RIG_RUNTIME_TOKEN: env.RIG_RUNTIME_TOKEN })

const children = new Set()
const start = (name, command, args, extra = {}) => {
  const out = fs.openSync(path.join(W, `${name}.log`), 'a')
  const child = spawn(command, args, { cwd: W, env: { ...env, ...extra }, stdio: ['ignore', out, out] })
  children.add(child)
  child.on('exit', () => children.delete(child))
  return child
}
const startHelper = () => start('helper', process.execPath, [path.join(VIEW, 'service.mjs')])

const api = async (method, route, body) => {
  const answer = await fetch(`${env.RIG_RUNTIME_URL}/v1${route}`, {
    method,
    headers: { authorization: `Bearer ${env.RIG_RUNTIME_TOKEN}`, 'content-type': 'application/json' },
    body: body && JSON.stringify(body),
  })
  return { status: answer.status, body: await answer.json().catch(() => undefined) }
}
/** A session with a repository in its workdir, as a home would see it. */
const create = async (name, { remote, at = path.join(SESSIONS, name) } = {}) => {
  fs.mkdirSync(at, { recursive: true })
  execFileSync('git', ['init', '-q', '-b', 'main', at])
  if (remote) execFileSync('git', ['-C', at, 'remote', 'add', 'origin', remote])
  fs.writeFileSync(path.join(at, 'file.txt'), 'x')
  const { body } = await api('POST', '/sessions', { agent: 'echo:local', name, workdir: { kind: 'host', path: at } })
  const ready = await until(async () => ['idle', 'failed'].includes((await api('GET', `/sessions/${body.id}`)).body.status), 60_000)
  const { status, error } = ready ? (await api('GET', `/sessions/${body.id}`)).body : {}
  if (status !== 'idle') throw new Error(`session ${name} did not start: ${error ?? status}`)
  return body.id
}

/** What the echo agent does in a turn. */
const script = (...chunks) => JSON.stringify({ chunks: chunks.map((c) => (typeof c === 'number' ? { delay: c } : typeof c === 'string' ? { message: c } : c)) })
/** A turn somebody else asks for; resolves to its stop reason. */
const elsewhere = async (id, ...chunks) => {
  const client = await Runtime.open(env.RIG_RUNTIME_URL, env.RIG_RUNTIME_TOKEN)
  const reason = client.call('session/prompt', { sessionId: id, prompt: [{ type: 'text', text: script(...chunks) }] }).then(
    (result) => result.stopReason,
    (error) => `error: ${error.message}`,
  )
  void reason.finally(() => client.close())
  return { reason }
}

/** The prompts the session itself got. */
const received = async (id) => {
  const texts = []
  const client = await Runtime.open(env.RIG_RUNTIME_URL, env.RIG_RUNTIME_TOKEN, (method, params) => {
    if (params?.update?.sessionUpdate === 'user_message_chunk') texts.push(params.update.content.text)
  })
  await client.call('session/load', { sessionId: id, cwd: '/', mcpServers: [], _meta: { rig: { resume: false } } })
  client.close()
  return texts
}

let t3
const t3Port = await freePort()
const connect = async () => {
  await until(() => file(STATE, 'status')?.startsWith('on:'), 90_000)
  t3 = await T3.open(t3Port, file(STATE, 't3-token'))
}
const command = (type, fields) => t3.command(type, fields)
const projection = (thread) => t3.call('orchestration.getThreadProjection', { threadId: thread })
const shell = async () => {
  const other = await T3.open(t3Port, file(STATE, 't3-token'))
  const snapshot = await new Promise((resolve, reject) => {
    other.call('orchestration.subscribeShell', {}, (items) => items.forEach((i) => i.kind === 'snapshot' && resolve(i.snapshot))).catch(reject)
  })
  other.close()
  return snapshot
}
const threadOf = (id) => file(STATE, id, 'thread')
const answers = (p) =>
  p.messages
    .filter((m) => m.role === 'assistant')
    .map((m) => m.text)
    .join('|')
const count = (p, text) => answers(p).split(text).length - 1
const asked = (p, text) => p.messages.filter((m) => m.role === 'user' && m.text.includes(text)).length
const lastRun = (p) => [...p.runs].sort((a, b) => a.ordinal - b.ordinal).at(-1)
/**
 * T3 holds a thread's provider updates back for a few seconds while no client
 * has it open, and reading its projection does not count as open. Subscribe as
 * the desktop does, so a turn is seen while it runs.
 */
const viewers = new Map()
const watch = async (thread) => {
  const known = viewers.get(thread)
  if (known?.owner === t3) return
  known?.connection.close()
  const connection = await T3.open(t3Port, file(STATE, 't3-token'))
  connection.call('orchestration.subscribeThread', { threadId: thread }, () => {}).catch(() => {})
  viewers.set(thread, { owner: t3, connection })
}
const shows = async (thread, text, status, ms) => {
  await watch(thread)
  return until(async () => {
    const p = await projection(thread)
    return count(p, text) > 0 && (!status || lastRun(p).status === status) && p
  }, ms)
}

let failures = 0
let checks = 0
const check = (name, good, detail = '') => {
  checks++
  if (!good) failures++
  console.log(`${good ? 'ok  ' : 'FAIL'} ${name}${good || detail === '' ? '' : `: ${detail}`}`)
}

const test = async () => {
  // The agent of this checkout.
  const image = path.join(W, 'echo.rig')
  const data = { ...env, HOME: os.homedir(), RIG_DATA_DIR: dir('data') }
  execFileSync(env.RIG_VIEW_RIG, ['agent', 'export', 'echo', '-o', image], { cwd: path.resolve(VIEW, '../../..'), env: data, stdio: 'pipe' })
  execFileSync(env.RIG_VIEW_RIG, ['agent', 'import', image], { env: data, stdio: 'pipe' })
  start('runtime', path.resolve(options.runtime), [], {
    RIG_DATA_DIR: dir('data'),
    RIG_RUNTIME_PLAIN: '1',
    RIG_RUNTIME_PORT: new URL(env.RIG_RUNTIME_URL).port,
    // An hour in real life.
    RIG_LIFECYCLE_TICK_MS: '1000',
    RIG_SESSION_STOPPED_ARCHIVE_AFTER_MS: '1000',
  })
  if (!(await until(() => fetch(`${env.RIG_RUNTIME_URL}/healthz`).then((r) => r.ok), 30_000))) throw new Error('the runtime did not start')

  const adapter = path.join(dir('bin'), 'rig-t3')
  fs.writeFileSync(adapter, `#!/bin/sh\nexec ${process.execPath} ${VIEW}/adapter.mjs "$@"\n`, { mode: 0o755 })
  const provider = { driver: 'acpRegistry', displayName: 'Rig', enabled: true, config: { source: 'local', commandPath: adapter, commandArgs: ['acp'] } }
  const settings = path.join(dir('home/.t3/userdata'), 'settings.json')
  const providerInstances = { rig: provider, codex: { driver: 'codex', enabled: false }, claudeAgent: { driver: 'claudeAgent', enabled: false } }
  fs.writeFileSync(settings, JSON.stringify({ providerInstances }))
  fs.writeFileSync(path.join(LAUNCH, 'run-t3.sh'), `#!/bin/sh\nexec ${path.resolve(options.t3)} "$@"\n`, { mode: 0o755 })
  for (const [name, text] of [['managed', 'managed'], ['port', t3Port], ['pid', 999999999]]) fs.writeFileSync(path.join(LAUNCH, name), `${text}\n`)

  const remote = 'https://someone:secret@git.example.invalid/team/app.git'
  const [a, b, c, d] = [await create('a', { remote }), await create('b'), await create('c', { remote }), await create('d')]
  const own = [
    await create('own-1', { at: dir('data/sessions/home-of-t3/home/worktree') }),
    await create('own-2', { at: dir('data/workdirs/home-of-t3/app') }),
  ]
  await (await elsewhere(a, 'OLD')).reason

  let helper = startHelper()
  await connect()
  await until(() => [a, b, c, d].every(threadOf), 60_000)
  if (![a, b, c, d].every(threadOf)) throw new Error('the sessions were not imported')
  const [A, B, C, D] = [a, b, c, d].map(threadOf)

  let p = await shows(A, 'OLD')
  check('the history is there once', p && count(p, 'OLD') === 1)
  let now = await shell()
  const thread = (id) => now.threads.find((t) => t.id === id)
  const project = (id) => now.projects.find((x) => x.id === thread(id).projectId)
  check('sessions of one repository share a project', thread(A).projectId === thread(C).projectId && project(A).title === 'app', JSON.stringify(project(A)))
  check('its folder is a repository without the login', file(HOME, 'projects/git.example.invalid/team/app/.git/config')?.includes('url = https://git.example.invalid/team/app.git'))
  check('sessions without one are in no project', thread(B).projectId === thread(D).projectId && thread(B).projectId !== thread(A).projectId)
  check('a thread works in the files of its session', thread(A).worktreePath === path.join(SESSIONS, 'a'), JSON.stringify(thread(A)))
  check('it names the agent of the session', JSON.stringify(thread(A)).includes('"model":"echo"'), JSON.stringify(thread(A)))
  check('sessions that work in the home are not shown again', !own.some(threadOf))

  let turn = await elsewhere(a, 'LIVE1 ', 3500, { tool: { name: 'bash', kind: 'execute', title: 'ls', status: 'completed', output: 'a.txt' } }, 'LIVE2')
  p = await shows(A, 'LIVE1', 'running')
  check('a turn started elsewhere shows while it runs', p && count(p, 'LIVE2') === 0)
  await turn.reason
  p = await shows(A, 'LIVE2', 'completed')
  check('it completes, once', p && count(p, 'LIVE1') === 1 && count(p, 'LIVE2') === 1)
  check('with its tool calls', p && JSON.stringify(p.turnItems).includes('a.txt'))

  const say = async (thread, session, words) => {
    const before = (await received(session)).length
    await command('message.dispatch', {
      createdBy: 'user',
      creationSource: 'web',
      threadId: thread,
      messageId: randomUUID(),
      text: words,
      attachments: [],
      deliveryIntent: 'auto',
      dispatchMode: { type: 'queue_after_active' },
    })
    return until(async () => (await received(session))[before], 30_000)
  }
  let got = await say(C, c, script('FIRST'))
  check('the first prompt of a thread arrives as typed', got === script('FIRST'), got)
  p = await shows(C, 'FIRST', 'completed')
  check('and is answered', p)
  // Longer than the helper takes to send a turn it takes for somebody else's.
  await sleep(4000)
  p = await projection(C)
  check('T3 shows it once, as its own', asked(p, 'FIRST') === 1 && p.runs.length === 1, `${asked(p, 'FIRST')} messages, ${p.runs.length} runs`)
  await command('thread.interaction-mode.set', { threadId: C, interactionMode: 'plan' })
  got = await say(C, c, 'look around')
  check('Plan mode reaches the session, and none of T3\'s tools', got?.startsWith('look around\n\n## T3 Code interaction mode: Plan\n') && !/preview_|t3_|_info>/.test(got), got)
  await shows(C, 'suite is green', 'completed')
  await command('thread.interaction-mode.set', { threadId: C, interactionMode: 'default' })
  got = await say(C, c, 'go on')
  check('so does its end', got?.startsWith('go on\n\n## T3 Code interaction mode: Default\n') && !/preview_|t3_|_info>/.test(got), got)

  for (const how of ['queue', 'steer']) {
    turn = await elsewhere(a, `${how}1 `, 4000, `${how}2`)
    const running = lastRun(await shows(A, `${how}1`, 'running'))
    const before = count(await projection(A), 'ANSWER')
    await command('message.dispatch', {
      createdBy: 'user',
      creationSource: 'web',
      threadId: A,
      messageId: randomUUID(),
      text: script(`ANSWER to ${how}`),
      attachments: [],
      deliveryIntent: how === 'steer' ? 'steer' : 'auto',
      dispatchMode: how === 'steer' ? { type: 'steer_active', targetRunId: running.id } : { type: 'queue_after_active' },
    })
    const reason = await turn.reason
    check(`${how}: the running turn is not cut`, reason === 'end_turn', reason)
    p = await until(async () => {
      const q = await projection(A)
      return lastRun(q).status === 'completed' && count(q, 'ANSWER') > before && q
    })
    check(`${how}: the message from T3 is answered once`, p && count(p, 'ANSWER') === before + 1)
    p = await projection(A)
    check(`${how}: nothing is lost or doubled`, count(p, `${how}1`) === 1 && count(p, `${how}2`) === 1, answers(p).slice(-300))
    await sleep(4000)
    check(`${how}: T3 shows the message once`, asked(await projection(A), `ANSWER to ${how}`) === 1)
  }

  turn = await elsewhere(b, 'STOP1 ', 3000, 'STOP2 ', 3000, 'STOP3')
  let running = lastRun(await shows(B, 'STOP1', 'running'))
  await command('run.interrupt', { threadId: B, runId: running.id })
  let reason = await turn.reason
  check('Stop ends a turn started elsewhere', reason === 'cancelled', reason)
  check('and T3 shows it stopped', ['interrupted', 'cancelled'].includes(lastRun(await projection(B)).status))
  await (await elsewhere(b, 'AFTERSTOP')).reason
  check('the session goes on after a Stop', await shows(B, 'AFTERSTOP', 'completed'))

  let ended
  const watcher = await Runtime.open(env.RIG_RUNTIME_URL, env.RIG_RUNTIME_TOKEN, (method, params) => {
    if (method === '_rig/turn' && params.state === 'ended') ended = params.stopReason
  })
  await watcher.call('session/load', { sessionId: b, cwd: '/', mcpServers: [], _meta: { rig: { resume: false } } })
  await say(B, b, script('OWN1 ', 5000))
  running = lastRun(await shows(B, 'OWN1', 'running'))
  await command('run.interrupt', { threadId: B, runId: running.id })
  reason = await until(() => ended)
  watcher.close()
  check('Stop ends a turn T3 started', reason === 'cancelled', reason)
  check('and T3 shows that one stopped too', await until(async () => ['interrupted', 'cancelled'].includes(lastRun(await projection(B)).status)))

  turn = await elsewhere(b, 'ARCHIVE1 ', 5000, 'ARCHIVE2')
  await shows(B, 'ARCHIVE1', 'running')
  await command('thread.archive', { threadId: B })
  reason = await turn.reason
  check('archiving a thread leaves its turn alone', reason === 'end_turn', reason)
  await (await elsewhere(b, 'ARCHIVE3')).reason
  await sleep(1500)
  check('an archived thread stays archived', !!(await projection(B)).thread.archivedAt)
  await command('thread.unarchive', { threadId: B })
  check('and catches up when it comes back', await shows(B, 'ARCHIVE3', 'completed'))

  turn = await elsewhere(a, 'CUT1 ', 6000, 'CUT2')
  await shows(A, 'CUT1', 'running')
  process.kill(Number(file(LAUNCH, 'pid')))
  helper.kill()
  reason = await turn.reason
  check('a restart of T3 leaves the turn alone', reason === 'end_turn', reason)
  for (const text of ['MISSED1', 'MISSED2', 'MISSED3']) await (await elsewhere(a, text)).reason
  fs.rmSync(path.join(STATE, 'status'), { force: true })
  helper = startHelper()
  await connect()
  p = await shows(A, 'MISSED3', 'completed', 30_000)
  const said = p ? answers(p) : ''
  const order = ['MISSED1', 'MISSED2', 'MISSED3'].map((m) => said.indexOf(m))
  check('missed turns appear once and in order', p && ['MISSED1', 'MISSED2', 'MISSED3'].every((m) => count(p, m) === 1) && order[0] < order[1] && order[1] < order[2], said.slice(-300))
  check('the turn the restart cut is complete', p && count(p, 'CUT2') === 1 && count(p, 'CUT1') === 1, said.slice(-300))

  if (options.idle) {
    console.log('     waiting out T3\'s idle timeout')
    await sleep(150_000)
    turn = await elsewhere(a, 'IDLE1 ', 3000, 'IDLE2')
    check('a turn shows after the idle timeout', await shows(A, 'IDLE1', 'running'))
    check('which left the session alone', (await turn.reason) === 'end_turn')
  }

  const old = await create('old')
  await (await elsewhere(old, 'YOUNG')).reason
  const O = await until(() => threadOf(old), 20_000)
  await shows(O, 'YOUNG', 'completed')
  const status = async () => (await api('GET', `/sessions/${old}`)).body.status
  const settled = async () => JSON.stringify((await shell()).threads.find((t) => t.id === O) ?? '').includes('"settledAt":"')
  await api('POST', `/sessions/${old}/stop`)
  check('a session that rests is archived', await until(async () => (await status()) === 'archived', 20_000), await status())
  // Longer than the helper takes to look at the sessions again.
  await sleep(5000)
  check('its thread stays as it was', threadOf(old) === O && !(await settled()) && (await status()) === 'archived', await status())
  await say(O, old, script('AGAIN'))
  check('a message from T3 wakes it', await shows(O, 'AGAIN', 'completed'))
  await api('POST', `/sessions/${old}/stop`)
  await until(async () => (await status()) === 'archived', 20_000)
  // The agent's image says 23 hours.
  const db = new DatabaseSync(path.join(W, 'data/rigdb.sqlite'), { timeout: 5000 })
  db.prepare("UPDATE sessions SET record_json = json_set(record_json, '$.lifecycle.recycleAfterMs', 1) WHERE id = ?").run(old)
  db.close()
  check('a recycled one settles its thread', await until(settled, 40_000), await status())
  check('and keeps it', (await status()) === 'recycled' && threadOf(old) === O && count(await projection(O), 'AGAIN') === 1, await status())
  await say(O, old, script('ANEW'))
  check('a message starts it over', await shows(O, 'ANEW', 'completed', 60_000), await status())

  const late = await create('late')
  await (await elsewhere(late, 'LATE')).reason
  const L = await until(() => threadOf(late), 20_000)
  check('a new session gets a thread', L && (await shows(L, 'LATE')))

  await command('thread.delete', { threadId: L })
  check('deleting its thread deletes the session', await until(async () => (await api('GET', `/sessions/${late}`)).status === 404))
  await api('DELETE', `/sessions/${d}`)
  check('a session deleted elsewhere settles its thread', await until(async () => ((now = await shell()), JSON.stringify(thread(D)).includes('"settledAt":"')), 20_000), JSON.stringify(thread(D)))

  now = await shell()
  const removed = thread(A).projectId
  await t3.call('projects.mutate', { type: 'project.delete', commandId: randomUUID(), projectId: removed, force: true })
  await sleep(8000)
  check('removing a project keeps its sessions', (await api('GET', `/sessions/${a}`)).status === 200 && (await api('GET', `/sessions/${c}`)).status === 200)
  check('and does not bring it back', !(await shell()).projects.some((x) => x.title === 'app'))

  providerInstances.rig = { ...provider, config: { ...provider.config, commandPath: '/bin/rig' } }
  fs.writeFileSync(settings, JSON.stringify({ providerInstances }))
  check('a provider without the adapter turns the view off', await until(() => file(STATE, 'status')?.startsWith('off:')))
}

try {
  await test()
} catch (error) {
  failures++
  console.log(`FAIL ${error.stack}`)
} finally {
  for (const child of children) child.kill()
  const pid = Number(file(LAUNCH, 'pid'))
  if (pid < 999999999) try { process.kill(pid) } catch {}
  await sleep(1000)
  console.log(`${checks - failures}/${checks}`)
  if (failures) {
    // CI keeps no files of a failed run.
    const logs = { status: [STATE, 'status'], helper: [STATE, 'helper.log'], adapter: [STATE, 'adapter.log'], T3: [LAUNCH, 'server.log'], runtime: [W, 'runtime.log'] }
    for (const [name, at] of Object.entries(logs)) console.log(`--- ${name}\n${(file(...at) ?? '(none)').split('\n').slice(-30).join('\n')}`)
  }
  if (failures || options.keep) console.log(`logs in ${W}`)
  else {
    // Stores are read-only and overlay work folders have no rights at all.
    execFileSync('chmod', ['-R', 'u+rwX', W])
    fs.rmSync(W, { recursive: true, force: true })
  }
}
process.exit(failures ? 1 : 0)
