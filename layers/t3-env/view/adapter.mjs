#!/usr/bin/env node
// T3's "Rig" provider command: `rig acp`, plus the turns T3 did not start.
//
// Of an ACP v1 agent T3 shows only turns it asked for. So the helper (service.mjs) sends the prompt
// of a turn somebody else started into the thread, and T3 asks the adapter for
// it like for any other. The adapter knows such a prompt from the helper's
// announcement and does not pass it on: it shows T3 the turn that already runs
// (or ran), and answers when that turn ends.
//
// Sessions T3 started itself, and everything else `rig acp` does, pass through
// unchanged. Design: docs/superpowers/specs/2026-12-27-t3-session-view-design.md

import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { createInterface } from 'node:readline'
import * as state from './state.mjs'

const log = state.logger('adapter')
/** The start of what T3 sends by itself after a restart cut a turn. */
const CONTINUE = 'Continue where you left off. Your last turn was cut short'
/** How long a Stop waits to learn that it was an archive. */
const ARCHIVE_GRACE = Number(process.env.RIG_VIEW_ARCHIVE_GRACE_MS || 2000)
/** How long an announced turn may stay without any sign of it. */
const LOST_AFTER = 60_000
const KEEP_TURNS = 100

const rig = spawn(process.env.RIG_VIEW_RIG || 'rig', process.argv.slice(2), { stdio: ['pipe', 'pipe', 'inherit'] })
rig.on('error', (error) => {
  process.stderr.write(`rig: ${error.message}\n`)
  process.exit(1)
})
rig.on('exit', (code) => process.exit(code ?? 1))
for (const signal of ['SIGTERM', 'SIGINT', 'SIGHUP']) process.on(signal, () => rig.kill(signal))
for (const stream of [rig.stdin, process.stdout]) stream.on('error', () => {})

const toRig = (frame) => rig.stdin.write(`${typeof frame === 'string' ? frame : JSON.stringify({ jsonrpc: '2.0', ...frame })}\n`)
const toT3 = (frame) => process.stdout.write(`${typeof frame === 'string' ? frame : JSON.stringify({ jsonrpc: '2.0', ...frame })}\n`)

/** The adapter's own requests, by id. T3's ids are numbers. */
const calls = new Map()
let nextCall = 0
const call = (method, params) =>
  new Promise((resolve, reject) => {
    const id = `rig-view-${++nextCall}`
    calls.set(id, { resolve, reject })
    toRig({ id, method, params })
  })

/** Imported sessions by id. */
const sessions = new Map()
const sessionOf = (id) => {
  if (!sessions.has(id)) sessions.set(id, { id, turns: new Map(), replay: null, now: null, stopping: null })
  return sessions.get(id)
}
const turnOf = (session, id) => {
  let turn = session.turns.get(id)
  if (!turn) {
    turn = { id, updates: [], ended: null, sink: null, onEnd: [], known: false }
    session.turns.set(id, turn)
    if (session.turns.size > KEEP_TURNS) {
      const old = [...session.turns.values()].find((t) => t.ended && !t.sink)
      if (old) session.turns.delete(old.id)
    }
  }
  return turn
}
const end = (turn, reason) => {
  turn.ended ??= reason
  for (const done of turn.onEnd.splice(0)) done()
}

/** Paths in the session's own workdir, as this home sees them. */
const localPaths = (id, value) => {
  const [guest, here] = [state.read(id, 'guest'), state.read(id, 'path')]
  if (!guest || !here) return value
  const local = (text) => (text === guest ? here : text.startsWith(`${guest}/`) ? here + text.slice(guest.length) : text)
  const walk = (node) => {
    if (Array.isArray(node)) return node.map(walk)
    if (node === null || typeof node !== 'object') return node
    return Object.fromEntries(
      Object.entries(node).map(([key, child]) => [key, key === 'path' && typeof child === 'string' ? local(child) : walk(child)]),
    )
  }
  return { ...value, ...(value.locations && { locations: walk(value.locations) }), ...(Array.isArray(value.content) && { content: walk(value.content) }) }
}
/** T3 may not change how somebody else's session runs, so it learns no settings of it. */
const isSetting = (update) => ['config_option_update', 'current_mode_update', 'current_model_update'].includes(update?.sessionUpdate)
const showUpdate = (session, frame) => {
  const update = frame.params?.update
  if (isSetting(update)) return
  toT3({ method: frame.method, params: { ...frame.params, update: localPaths(session.id, update) } })
}

/**
 * Show T3 the turn from its update number `skip` on; the promise is its stop
 * reason. `count` updates have gone from the kept ones already.
 */
const show = async (session, turnId, skip = 0, count = 0) => {
  const turn = turnOf(session, turnId)
  const file = `open-${turnId}`
  state.write(session.id, file, String(skip))
  const sink = (frame) => {
    // T3 has the prompt: it sent it.
    if (frame.params.update?.sessionUpdate === 'user_message_chunk') return
    if (++count <= skip) return
    showUpdate(session, frame)
    state.write(session.id, file, String(count))
  }
  turn.sink = sink
  for (const frame of turn.updates.splice(0)) sink(frame)
  if (!turn.ended) {
    const lost = setTimeout(() => {
      if (!turn.known && count === 0) end(turn, 'end_turn')
    }, LOST_AFTER)
    await new Promise((resolve) => turn.onEnd.push(resolve))
    clearTimeout(lost)
  }
  if (turn.sink === sink) {
    turn.sink = null
    state.remove(session.id, file)
  }
  return turn.ended === 'error' ? 'end_turn' : turn.ended
}

/** T3 asked for a turn that is not its own. */
const attach = async (session, frame, turnId, skip) => {
  const now = { turn: turnId, attached: true, stop: null }
  session.now = now
  const stopped = new Promise((resolve) => (now.stop = () => resolve('cancelled')))
  const stopReason = await Promise.race([show(session, turnId, skip), stopped])
  if (session.now === now) session.now = null
  toT3({ id: frame.id, result: { stopReason } })
}

const prompt = async (session, frame) => {
  const blocks = frame.params.prompt ?? []
  const text = blocks.map((block) => block?.text ?? '').join('')
  const wanted = state.expected(session.id).find((e) => state.sameMessage(text, e.text))
  if (wanted) {
    state.unexpect(session.id, wanted.turn)
    log('show', session.id, wanted.turn)
    state.forSession(session.id, blocks, false)
    return attach(session, frame, wanted.turn, 0)
  }
  if (text.includes(CONTINUE)) {
    const cut = state.open(session.id)[0]
    if (cut) {
      log('show again', session.id, cut.turn, 'after', cut.count)
      state.forSession(session.id, blocks, false)
      return attach(session, frame, cut.turn, cut.count)
    }
  }
  // What an adapter that died was showing, and T3 did not ask for again.
  for (const { turn } of state.open(session.id)) {
    if (!session.turns.get(turn)?.sink) state.remove(session.id, `open-${turn}`)
  }
  // T3's own turn. It carries an id, so neither side takes it for another's.
  const turnId = randomUUID()
  state.markSeen(session.id, [turnId])
  if (session.stopping) {
    // A message straight after a Stop is T3 steering, not stopping: the turn
    // goes on, and this one waits its turn in the session.
    clearTimeout(session.stopping.timer)
    void show(session, session.stopping.turn, session.stopping.count, session.stopping.count)
    session.stopping = null
  }
  const now = { turn: turnId, attached: false }
  session.now = now
  void show(session, turnId)
  const params = { ...frame.params, prompt: state.forSession(session.id, blocks), _meta: { ...frame.params._meta, rig: { ...frame.params._meta?.rig, turnId } } }
  try {
    const result = await call('session/prompt', params)
    toT3({ id: frame.id, result })
  } catch (error) {
    toT3({ id: frame.id, error })
  } finally {
    end(turnOf(session, turnId), 'end_turn')
    if (session.now === now) session.now = null
  }
}

const cancel = (session, line) => {
  const now = session.now
  if (!now?.attached) return toRig(line)
  // T3 cancels a turn when the user stops it, when a new message replaces it, and
  // when the thread is archived. Only the first one is meant for the session.
  const turn = turnOf(session, now.turn)
  const count = Number(state.read(session.id, `open-${now.turn}`)) || 0
  turn.sink = null
  state.remove(session.id, `open-${now.turn}`)
  now.stop()
  session.now = null
  const stopping = { turn: now.turn, count, timer: null }
  // Until it is known which, updates are kept for the case that the turn goes on.
  session.stopping = stopping
  stopping.timer = setTimeout(async () => {
    if (session.stopping === stopping) session.stopping = null
    if (state.has(session.id, 'archived')) return log('archived, the turn goes on', session.id, now.turn)
    log('stop', session.id, now.turn)
    await call('_rig/cancel_turn', { sessionId: session.id, turnId: now.turn }).catch((error) => log('stop failed', error.message))
  }, ARCHIVE_GRACE)
}

/** Read the session without starting it. */
const load = async (session, frame) => {
  session.replay = []
  state.write(session.id, 'adapter')
  let result
  try {
    result = await call(frame.method, {
      ...frame.params,
      // T3's own tools live in this home; the session could not start them, and their token is not for it.
      mcpServers: [],
      _meta: { ...frame.params._meta, rig: { ...frame.params._meta?.rig, resume: false } },
    })
  } catch (error) {
    session.replay = null
    return toT3({ id: frame.id, error })
  }
  const replay = session.replay
  session.replay = null
  const active = result?._meta?.rig?.activeTurn ?? null
  const importing = state.has(session.id, 'importing')
  const shown = new Set()
  for (const update of replay) {
    const id = update.params.update?._meta?.turnId
    if (id) {
      const turn = turnOf(session, id)
      turn.known = true
      if (turn.sink) turn.sink(update)
      else turn.updates.push(update)
      if (id !== active) end(turn, 'end_turn')
    }
    if (id && id === active) continue
    showUpdate(session, update)
    if (id) shown.add(id)
  }
  if (active) turnOf(session, active).known = true
  if (importing) state.markSeen(session.id, [...shown])
  const { configOptions, models, modes, ...rest } = result ?? {}
  toT3({ id: frame.id, result: rest })
}

createInterface({ input: process.stdin }).on('line', (line) => {
  if (!line.trim()) return
  let frame
  try {
    frame = JSON.parse(line)
  } catch {
    return toRig(line)
  }
  const id = frame.params?.sessionId
  if (frame.method === undefined || id === undefined || !(sessions.has(id) || state.known(id))) return toRig(line)
  const session = sessionOf(id)
  switch (frame.method) {
    case 'session/load':
    case 'session/resume':
      return void load(session, frame)
    case 'session/prompt':
      return void prompt(session, frame)
    case 'session/cancel':
      return cancel(session, line)
    case 'session/close':
      // T3 lets go of a session it did not start; the session goes on.
      sessions.delete(id)
      return toT3({ id: frame.id, result: {} })
    case 'session/set_config_option':
    case 'session/set_model':
    case 'session/set_mode':
      return toT3({ id: frame.id, error: { code: -32602, message: 'This session was started outside T3 and keeps its own settings.' } })
    default:
      return toRig(line)
  }
}).on('close', () => {
  // A Stop may still be waiting for its answer.
  setTimeout(() => rig.stdin.end(), [...sessions.values()].some((s) => s.stopping) ? ARCHIVE_GRACE + 500 : 0)
})

createInterface({ input: rig.stdout }).on('line', (line) => {
  let frame
  try {
    frame = JSON.parse(line)
  } catch {
    return toT3(line)
  }
  if (frame.method === undefined) {
    const waiting = calls.get(frame.id)
    if (!waiting) return toT3(line)
    calls.delete(frame.id)
    return frame.error ? waiting.reject(frame.error) : waiting.resolve(frame.result)
  }
  const id = frame.params?.sessionId
  if (!sessions.has(id)) return state.known(id) && frame.id === undefined ? undefined : toT3(line)
  const session = sessions.get(id)
  if (frame.method === '_rig/turn') {
    const turn = turnOf(session, frame.params.turnId)
    turn.known = true
    if (frame.params.state === 'ended') end(turn, frame.params.stopReason || 'end_turn')
    return
  }
  if (frame.method !== 'session/update') return toT3(line)
  if (session.replay) return void session.replay.push(frame)
  const turnId = frame.params.update?._meta?.turnId
  if (!turnId) return showUpdate(session, frame)
  const turn = turnOf(session, turnId)
  if (turn.sink) turn.sink(frame)
  else turn.updates.push(frame)
})
