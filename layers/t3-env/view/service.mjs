#!/usr/bin/env node
// The helper: runs in a T3 home as long as somebody uses it (`home.service`) and
// shows the owner's other rig sessions in T3.
//
// - It starts T3's server again after the runtime restarted (server.mjs).
// - It makes a T3 thread of each session, in the project of its repository.
// - When a turn starts that T3 did not ask for, it announces the turn to the
//   adapter and sends its prompt into the thread (adapter.mjs shows the rest).
// - Archiving a thread leaves the session alone, deleting one deletes it, and a
//   session whose files are gone settles its thread.
//
// T3's API is not a stable one. When T3 does not know a call this needs, the
// helper says so in ~/.t3/rig-view/status and leaves T3 to itself until another
// version of it runs: chats started in T3 do not depend on the helper.

import fs from 'node:fs'
import path from 'node:path'
import * as repository from './repository.mjs'
import * as server from './server.mjs'
import * as state from './state.mjs'
import { api, Refused, Runtime, T3 } from './wire.mjs'

const INSTANCE = 'rig'
const ADAPTER = 'rig-t3'
/** How often the list of sessions is read without a turn of an unknown one. */
const POLL = Number(process.env.RIG_VIEW_POLL_MS || 30_000)
/**
 * How long nothing may have gone from a project before a deleted thread counts as
 * deleted for itself. T3 deletes a project by deleting its threads one by one first.
 */
const SETTLE = Number(process.env.RIG_VIEW_SETTLE_MS || 30_000)
/** T3 takes messages up to 120,000 characters. */
const MESSAGE_LIMIT = 100_000
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))
const log = state.logger('helper')
let lastStatus
const say = (status) => {
  if (status === lastStatus) return
  lastStatus = status
  log(status)
  fs.mkdirSync(state.ROOT, { recursive: true, mode: 0o700 })
  fs.writeFileSync(path.join(state.ROOT, 'status'), `${status}\n`)
}

/**
 * Whether a session is one to show: not a home, nor one that works inside a home,
 * as those that T3 starts do: below the home itself or in its ~/workdir, which is
 * a folder of its own on the runtime.
 */
export const isShown = (session, home = process.env.RIG_SESSION_ID) => {
  if (['creating', 'unbound'].includes(session.status) || !state.isId(session.id)) return false
  const workdir = session.fs?.workdirHostPath ?? (session.workdir?.kind === 'host' ? session.workdir.path : '') ?? ''
  return !/\/sessions\/[^/]+\/home(\/|$)/.test(workdir) && !(home && `${workdir}/`.includes(`/workdirs/${home}/`))
}

export class View {
  constructor(t3, runtime) {
    this.t3 = t3
    this.runtime = runtime
    /** Session id → thread id. */
    this.threads = new Map()
    /** T3's projects and threads as its shell stream reports them. */
    this.projects = new Map()
    this.shells = new Map()
    /** Project id → when a thread of it last went. */
    this.removals = new Map()
    /** The connection to T3 ended: what this knows of its projects is old. */
    this.over = false
    this.busy = new Map()
    this.order = Date.now()
    /** Sessions whose cut turn T3 may still be asking for. */
    this.fresh = new Set()
    this.failed = new Promise((_, reject) => (this.fail = reject))
    this.failed.catch(() => {})
  }

  /** One thing at a time per session. A refusal of the API ends the view. */
  serial(id, work) {
    const next = (this.busy.get(id) ?? Promise.resolve()).then(work).catch((error) => {
      if (error instanceof Refused && error.unsupported) return this.fail(error)
      log('session', id, error.message)
    })
    this.busy.set(id, next)
    return next
  }

  async start() {
    const snapshot = new Promise((resolve) => (this.haveSnapshot = resolve))
    this.t3.call('orchestration.subscribeShell', {}, (items) => items.forEach((item) => this.shell(item))).catch((error) => this.fail(error))
    await Promise.race([snapshot, this.failed, sleep(60_000).then(() => Promise.reject(new Error('T3 sent no snapshot')))])
    for (const id of state.knownIds()) {
      const thread = state.read(id, 'thread')
      if (!thread) continue
      // A thread that went while nobody watched is no order to delete its session.
      if (!this.shells.has(thread)) state.remove(id, 'thread')
      else this.threads.set(id, thread)
      this.fresh.add(id)
    }
    await this.runtime.call('_rig/follow_turns')
    await this.refresh()
  }

  threadOwner(thread) {
    for (const [id, known] of this.threads) if (known === thread) return id
    return undefined
  }

  shell(item) {
    switch (item.kind) {
      case 'snapshot': {
        const { projects = [], threads = [], archivedThreads = [] } = item.snapshot
        for (const project of projects) this.projects.set(project.id, project)
        for (const thread of threads) this.shells.set(thread.id, { projectId: thread.projectId, archived: false })
        for (const thread of archivedThreads) this.shells.set(thread.id, { projectId: thread.projectId, archived: true })
        for (const id of state.knownIds()) this.noteArchived(id, this.shells.get(state.read(id, 'thread'))?.archived === true)
        return this.haveSnapshot()
      }
      case 'project.updated':
        return void this.projects.set(item.project.id, item.project)
      case 'project.removed':
        return void this.projects.delete(item.projectId)
      case 'thread.updated':
      case 'thread.patched': {
        const thread = item.thread?.id ?? item.threadId
        const archived = item.location === 'archive'
        this.shells.set(thread, { projectId: item.thread?.projectId ?? this.shells.get(thread)?.projectId, archived })
        const id = this.threadOwner(thread)
        if (id && this.noteArchived(id, archived) && !archived) void this.serial(id, () => this.catchUp(id))
        return
      }
      case 'thread.removed': {
        const id = this.threadOwner(item.threadId)
        const { projectId } = this.shells.get(item.threadId) ?? {}
        if (!item.deleted) return id && void this.noteArchived(id, true)
        this.shells.delete(item.threadId)
        if (projectId) this.removals.set(projectId, Date.now())
        if (id) void this.threadDeleted(id, projectId).catch((error) => log('session', id, error.message))
      }
    }
  }

  /** Whether that is news. */
  noteArchived(id, archived) {
    if (archived === state.has(id, 'archived') || !state.known(id)) return false
    if (archived) state.write(id, 'archived')
    else state.remove(id, 'archived')
    return true
  }

  /**
   * Delete the session of a thread the user deleted. Removing a project deletes its
   * threads too and is about T3 only, so in every doubt the session stays, hidden.
   */
  async threadDeleted(id, projectId) {
    // At once: T3 may report the same removal twice.
    this.threads.delete(id)
    state.remove(id, 'thread')
    state.write(id, 'hidden')
    const quiet = () => Date.now() - this.removals.get(projectId) >= SETTLE
    while (projectId && !this.over && this.projects.has(projectId) && !quiet()) await sleep(Math.min(SETTLE, 1000))
    if (!projectId || this.over || !this.projects.has(projectId)) return log('the thread of', id, 'went with its project, the session stays')
    const { status } = await api('DELETE', `/sessions/${id}`)
    log('deleted session', id, status)
    if (status < 300 || status === 404) state.forget(id)
  }

  /** Bring T3's threads in line with the sessions there are. */
  async refresh() {
    if (this.refreshing) return (this.again = true)
    this.refreshing = true
    try {
      do {
        this.again = false
        const { status, body } = await api('GET', '/sessions?include=all')
        if (status !== 200) throw new Error(`the runtime answered ${status} to the list of sessions`)
        const sessions = body.sessions.filter((session) => isShown(session))
        const at = (s) => Date.parse(s.lastActiveAt ?? s.createdAt) || 0
        // What the owner most likely looks for comes first.
        sessions.sort((a, b) => (a.status === 'recycled') - (b.status === 'recycled') || at(b) - at(a))
        const all = new Set(body.sessions.map((session) => session.id))
        for (const session of sessions) await this.serial(session.id, () => this.show(session))
        for (const id of state.knownIds()) if (!all.has(id)) await this.serial(id, () => this.gone(id))
      } while (this.again)
    } finally {
      this.refreshing = false
    }
  }

  async show(session) {
    const { id } = session
    if (state.has(id, 'hidden')) return
    if (!this.threads.has(id)) await this.importSession(session)
    const thread = this.threads.get(id)
    if (!thread) return
    const recycled = session.status === 'recycled'
    if (recycled && !state.has(id, 'settled')) {
      await this.catchUp(id)
      await this.t3.command('thread.settle', { threadId: thread }).catch((error) => log('settle', id, error.message))
      state.write(id, 'settled')
    } else if (!recycled) {
      state.remove(id, 'settled')
      if (this.fresh.has(id)) await this.catchUp(id)
    }
  }

  /** The session was deleted elsewhere. Its thread keeps the history. */
  async gone(id) {
    const thread = this.threads.get(id)
    if (thread) await this.t3.command('thread.settle', { threadId: thread }).catch((error) => log('settle', id, error.message))
    this.threads.delete(id)
    state.forget(id)
  }

  async importSession(session) {
    const { id } = session
    const view = [session.name, id].filter(Boolean).map((name) => path.join(state.SESSIONS, name)).find((dir) => fs.existsSync(dir))
    const projectId = await this.projectOf(session, view)
    if (view) {
      state.write(id, 'path', view)
      state.write(id, 'guest', session.fs?.guestWorkdir ?? '')
    }
    state.write(id, 'importing')
    let thread
    try {
      thread = await this.importThread({ instanceId: INSTANCE, projectId, sessionId: id, title: session.name || id })
    } finally {
      state.remove(id, 'importing')
    }
    // Without the adapter T3 would send a turn's prompt to the session a second time.
    if (!state.has(id, 'adapter')) throw new Error(`${id} was not read through the adapter`)
    state.write(id, 'thread', thread)
    this.threads.set(id, thread)
    this.fresh.delete(id)
    // T3 names its default agent; this session runs its own.
    const model = String(session.agent ?? '').replace(/^.*\//, '').replace(/[:#].*$/, '')
    if (model) {
      await this.t3
        .command('thread.model-selection.set', { threadId: thread, modelSelection: { instanceId: INSTANCE, model } })
        .catch((error) => log('model', id, error.message))
    }
    if (view) await this.t3.command('thread.metadata.update', { threadId: thread, worktreePath: view })
    log('imported', id)
    await this.catchUp(id)
  }

  async importThread(request) {
    for (let tries = 0; ; tries++) {
      try {
        return (await this.t3.call('server.importAcpRegistrySession', request)).threadId
      } catch (error) {
        // T3 has not looked at its providers yet.
        if (tries > 60 || !error.message.includes('session_resume_unsupported')) throw error
        if (tries % 30 === 0) await this.t3.call('server.refreshProviders', { instanceId: INSTANCE })
        await sleep(500)
      }
    }
  }

  async projectOf(session, view) {
    const repo = await repository.repositoryOf(session, view)
    if (!repo) return (await this.t3.call('projects.ensureScratch')).projectId
    const same = () => [...this.projects.values()].find((p) => !p.archivedAt && p.repositoryIdentity?.canonicalKey?.toLowerCase() === repo.key)
    if (same()) return same().id
    const workspaceRoot = await repository.checkout(repo, log)
    const there = [...this.projects.values()].find((p) => p.workspaceRoot === workspaceRoot)
    if (there) return there.id
    const projectId = crypto.randomUUID()
    await this.t3.call('projects.mutate', {
      type: 'project.create',
      commandId: crypto.randomUUID(),
      projectId,
      title: repo.path.split('/').at(-1),
      workspaceRoot,
    })
    this.projects.set(projectId, { id: projectId, workspaceRoot, repositoryIdentity: { canonicalKey: repo.key } })
    return projectId
  }

  /** Send the prompt of every turn T3 has not shown, in order. */
  async catchUp(id) {
    const thread = this.threads.get(id)
    if (!thread || state.has(id, 'archived')) return
    if (this.fresh.delete(id)) {
      // After a restart T3 first asks again for the turn it was showing.
      for (let i = 0; i < 60 && state.open(id).length > 0; i++) await sleep(250)
    }
    const seen = state.seen(id)
    for (const turn of await this.turnsOf(id)) {
      if (seen.has(turn.id)) continue
      const text = turn.text.trim().slice(0, MESSAGE_LIMIT) || '(a message without text)'
      state.expect(id, turn.id, text, this.order++)
      try {
        await this.t3.call('orchestration.dispatchCommand', {
          type: 'message.dispatch',
          // The same id every time: T3 carries a command out once, so one whose answer was lost is safe to repeat.
          commandId: `rig-turn-${turn.id}`,
          createdBy: 'user',
          creationSource: 'web',
          threadId: thread,
          messageId: `rig-turn-${turn.id}`,
          text,
          attachments: [],
          dispatchMode: { type: 'queue_after_active' },
        })
      } catch (error) {
        if (error instanceof Refused) state.unexpect(id, turn.id)
        throw error
      }
      state.markSeen(id, [turn.id])
      log('sent turn', turn.id, 'of', id)
    }
  }

  /** The turns in a session's transcript, read without starting it. */
  async turnsOf(id) {
    const turns = new Map()
    const reader = await Runtime.open(process.env.RIG_RUNTIME_URL, process.env.RIG_RUNTIME_TOKEN, (method, params) => {
      if (method !== 'session/update') return
      const { update } = params
      const turn = update._meta?.turnId
      if (!turn) return
      if (!turns.has(turn)) turns.set(turn, { id: turn, text: '' })
      if (update.sessionUpdate === 'user_message_chunk') turns.get(turn).text += update.content?.text ?? ''
    })
    try {
      await reader.call('session/load', { sessionId: id, cwd: '/', mcpServers: [], _meta: { rig: { resume: false } } })
    } finally {
      reader.close()
    }
    return [...turns.values()]
  }

  turnStarted(id) {
    if (state.has(id, 'hidden')) return
    // The prompt is written a moment after the turn starts.
    if (this.threads.has(id)) setTimeout(() => void this.serial(id, () => this.catchUp(id)), 50)
    else void this.refresh().catch((error) => log(error.message))
  }
}

/** Whether T3 runs the adapter. The user may have pointed the provider at something else. */
const usesAdapter = () => {
  try {
    const { providerInstances } = JSON.parse(fs.readFileSync(path.join(state.T3_HOME, 'userdata', 'settings.json'), 'utf8'))
    const { driver, enabled, config } = providerInstances[INSTANCE]
    return driver === 'acpRegistry' && enabled !== false && path.basename(config.commandPath) === ADAPTER
  } catch {
    return false
  }
}

/** Show the sessions until a connection ends. */
const run = async (owner) => {
  let t3
  try {
    t3 = await T3.open(owner.port, await server.token(owner))
  } catch (error) {
    server.forgetToken()
    throw error
  }
  let runtime
  let timer
  let view
  try {
    runtime = await Runtime.open(process.env.RIG_RUNTIME_URL, process.env.RIG_RUNTIME_TOKEN, (method, params) => {
      if (method === '_rig/turn' && params.state === 'running') view.turnStarted(params.sessionId)
    })
    view = new View(t3, runtime)
    await Promise.race([view.start(), view.failed])
    say('on: T3 shows your rig sessions')
    const poll = () =>
      (timer = setTimeout(async () => {
        if (!usesAdapter()) return t3.close()
        await view.refresh().catch((error) => log(error.message))
        poll()
      }, POLL))
    poll()
    await Promise.race([t3.closed, runtime.closed, view.failed])
  } finally {
    clearTimeout(timer)
    if (view) view.over = true
    t3.close()
    runtime?.close()
  }
}

const main = async () => {
  if (!process.env.RIG_RUNTIME_URL || !process.env.RIG_RUNTIME_TOKEN) {
    say('off: this home has no access to the runtime')
    return sleep(3_600_000)
  }
  /** The T3 server that refused a call. */
  let refused
  for (;;) {
    let owner = server.running()
    if (!owner) {
      say('off: no T3 server runs here; connect T3 Code to this home')
      await server.restart(log).catch((error) => log('restart', error.message))
      owner = server.running()
    }
    if (owner && !usesAdapter()) {
      say(`off: T3's "Rig" provider does not run ${ADAPTER}`)
    } else if (owner && owner.pid !== refused) {
      try {
        await run(owner)
      } catch (error) {
        if (error instanceof Refused && error.unsupported) {
          refused = owner.pid
          say(`off: this version of T3 does not know a call the session view needs (${error.message.slice(0, 200)})`)
        } else log(error.message)
      }
      // The runtime's address and token are this process's: a new one gets new ones.
      const { status } = await api('GET', '/sessions').catch(() => ({ status: 0 }))
      if (status === 401 || status === 0) return process.exit(1)
    }
    await sleep(2000)
  }
}

if (process.argv[1] && fs.realpathSync(process.argv[1]) === fs.realpathSync(new URL(import.meta.url))) await main()
