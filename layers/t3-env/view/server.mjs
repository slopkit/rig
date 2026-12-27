// T3's server in this home. T3 desktop's SSH launcher starts it
// (fixtures/launch-*.sh) and it keeps running between logins, but not across a
// restart of the runtime. Then this starts it again: the same release, state
// folder, log and records as the launcher, under the launcher's lock, so the next
// login finds a server it started.

import { execFile, spawn } from 'node:child_process'
import fs from 'node:fs'
import net from 'node:net'
import path from 'node:path'
import { ROOT, T3_HOME } from './state.mjs'

const LAUNCHES = path.join(T3_HOME, 'ssh-launch')
const LOCK = path.join(LAUNCHES, '.launch.lock')
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))
const text = (file) => {
  try {
    return fs.readFileSync(file, 'utf8').trim()
  } catch {
    return ''
  }
}
const alive = (pid) => {
  if (!(pid > 0)) return false
  try {
    process.kill(pid, 0)
  } catch {
    return false
  }
  return !/^State:\s*[ZX]/m.test(text(`/proc/${pid}/status`))
}

/** The server that owns this home now, `{ pid, port }`. */
export const running = () => {
  try {
    const { pid, port, origin } = JSON.parse(text(path.join(T3_HOME, 'userdata', 'server-runtime.json')))
    const { protocol, hostname } = new URL(origin)
    const local = protocol === 'http:' && ['127.0.0.1', 'localhost'].includes(hostname)
    return local && Number.isInteger(port) && alive(pid) ? { pid, port } : undefined
  } catch {
    return undefined
  }
}

const free = (port) =>
  new Promise((resolve) => {
    const probe = net.createServer().once('error', () => resolve(false))
    probe.listen(port, '127.0.0.1', () => probe.close(() => resolve(true)))
  })
const answers = (port) =>
  fetch(`http://127.0.0.1:${port}/`, { signal: AbortSignal.timeout(1000) }).then(
    async (answer) => (await answer.arrayBuffer(), answer.ok),
    () => false,
  )

/** The launch record of the server that ran last. */
const lastLaunch = () => {
  let last
  for (const name of fs.existsSync(LAUNCHES) ? fs.readdirSync(LAUNCHES) : []) {
    const dir = path.join(LAUNCHES, name)
    if (name.startsWith('.') || text(path.join(dir, 'managed')) !== 'managed') continue
    const at = fs.statSync(path.join(dir, 'pid'), { throwIfNoEntry: false })?.mtimeMs
    if (at && fs.existsSync(path.join(dir, 'run-t3.sh')) && !(last?.at >= at)) last = { dir, at }
  }
  return last?.dir
}

/** Start the last server again unless one runs or starts. Nothing when T3 was never here. */
export const restart = async (log) => {
  const dir = lastLaunch()
  if (!dir || running()) return
  try {
    fs.writeFileSync(LOCK, `${process.pid}\n`, { flag: 'wx' })
  } catch {
    // A login is starting one, or left the lock behind.
    const owner = Number(text(LOCK))
    if (owner && !alive(owner)) fs.rmSync(LOCK, { force: true })
    return
  }
  try {
    if (running()) return
    let port = Number(text(path.join(dir, 'port'))) || 3773
    while (!(await free(port))) port++
    const file = path.join(dir, 'server.log')
    fs.rmSync(file, { force: true })
    const out = fs.openSync(file, 'a', 0o600)
    // In this process's folder, the workdir, as a login does. T3 looks at its providers
    // from there, and the runtime starts no session in the home itself.
    const server = spawn(path.join(dir, 'run-t3.sh'), ['serve', '--host', '127.0.0.1', '--port', String(port), '--base-dir', T3_HOME], {
      detached: true,
      stdio: ['ignore', out, out],
      env: { ...process.env, T3CODE_NO_BROWSER: '1' },
    })
    fs.closeSync(out)
    let failed = false
    server.once('error', () => (failed = true)).once('exit', () => (failed = true))
    server.unref()
    if (!server.pid) return log('cannot start the T3 server')
    fs.writeFileSync(path.join(dir, 'pid'), `${server.pid}\n`)
    fs.writeFileSync(path.join(dir, 'port'), `${port}\n`)
    for (let waited = 0; waited < 90_000 && !failed; waited += 250) {
      if ((await answers(port)) && running()) return log(`started the T3 server on port ${port}`)
      await sleep(250)
    }
    log(`the T3 server did not start; see ${file}`)
    if (!failed) process.kill(-server.pid, 'SIGTERM')
  } finally {
    if (Number(text(LOCK)) === process.pid) fs.rmSync(LOCK, { force: true })
  }
}

const TOKEN = path.join(ROOT, 't3-token')
export const forgetToken = () => fs.rmSync(TOKEN, { force: true })
/** A token for the server's own API, from the release that runs. */
export const token = async ({ pid }) => {
  const kept = text(TOKEN)
  if (kept) return kept
  const t3 = fs.readlinkSync(`/proc/${pid}/exe`)
  const issued = await new Promise((resolve, reject) => {
    const args = ['auth', 'session', 'issue', '--base-dir', T3_HOME, '--ttl', '30d', '--label', 'Rig sessions', '--token-only']
    execFile(t3, args, { timeout: 60_000 }, (error, stdout) => (error ? reject(new Error('T3 gave no token')) : resolve(stdout.trim())))
  })
  fs.mkdirSync(ROOT, { recursive: true, mode: 0o700 })
  fs.writeFileSync(TOKEN, issued, { mode: 0o600 })
  return issued
}
