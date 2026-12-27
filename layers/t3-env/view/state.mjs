// What the adapter and the helper tell each other, in files both can see:
//
//   ~/.t3/rig-view/<session id>/
//     thread           the T3 thread that shows the session
//     path             where its files are in this home
//     guest            the workdir path the session itself uses
//     adapter          T3 reads this session through the adapter
//     importing        T3 is reading the history now: what it reads counts as seen
//     seen             ids of the turns T3 has shown, one per line
//     expect-<turn>    T3 is about to ask for this turn: {text, order}
//     open-<turn>      T3 is showing this turn: how many updates it has so far
//     archived         the user archived the thread
//     hidden           the user removed the thread or its project: do not import it again
//     settled          the session's files are gone and the thread was settled
//
// A session without a directory here is one T3 started, and stays T3's.

import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'

const HOME = process.env.HOME || os.homedir()
export const T3_HOME = process.env.T3CODE_HOME || path.join(HOME, '.t3')
export const ROOT = path.join(T3_HOME, 'rig-view')
export const SESSIONS = process.env.RIG_VIEW_SESSIONS || path.join(HOME, 'sessions')
export const PROJECTS = path.join(HOME, 'projects')

const ID = /^[0-9A-Za-z][0-9A-Za-z._-]{0,127}$/
/** An id becomes a file name, so nothing else may pass for one. */
export const isId = (id) => typeof id === 'string' && ID.test(id)

const dirOf = (id) => {
  if (!isId(id)) throw new Error(`not an id: ${JSON.stringify(id)}`)
  return path.join(ROOT, id)
}

export const known = (id) => isId(id) && fs.existsSync(dirOf(id))
export const knownIds = () => {
  try {
    return fs.readdirSync(ROOT, { withFileTypes: true }).filter((e) => e.isDirectory() && isId(e.name)).map((e) => e.name)
  } catch {
    return []
  }
}
export const forget = (id) => fs.rmSync(dirOf(id), { recursive: true, force: true })

export const read = (id, name) => {
  try {
    return fs.readFileSync(path.join(dirOf(id), name), 'utf8')
  } catch {
    return undefined
  }
}
export const has = (id, name) => fs.existsSync(path.join(dirOf(id), name))

/** The file is there with all of `text` or not at all. */
export const write = (id, name, text = '') => {
  const dir = dirOf(id)
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 })
  const next = path.join(dir, `.${name}.${process.pid}`)
  fs.writeFileSync(next, text, { mode: 0o600 })
  fs.renameSync(next, path.join(dir, name))
}
export const remove = (id, name) => fs.rmSync(path.join(dirOf(id), name), { force: true })

export const seen = (id) => new Set((read(id, 'seen') ?? '').split('\n').filter(Boolean))
export const markSeen = (id, turns) => {
  if (turns.length === 0) return
  fs.mkdirSync(dirOf(id), { recursive: true, mode: 0o700 })
  fs.appendFileSync(path.join(dirOf(id), 'seen'), turns.map((turn) => `${turn}\n`).join(''), { mode: 0o600 })
}

const list = (id, prefix) => {
  try {
    return fs.readdirSync(dirOf(id)).filter((name) => name.startsWith(prefix)).map((name) => name.slice(prefix.length)).filter(isId)
  } catch {
    return []
  }
}

/** Turns the helper announced, oldest first. */
export const expected = (id) =>
  list(id, 'expect-')
    .map((turn) => {
      try {
        return { turn, ...JSON.parse(read(id, `expect-${turn}`)) }
      } catch {
        return undefined
      }
    })
    .filter(Boolean)
    .sort((a, b) => a.order - b.order)
export const expect = (id, turn, text, order) => write(id, `expect-${turn}`, JSON.stringify({ text, order }))
export const unexpect = (id, turn) => remove(id, `expect-${turn}`)

/** Turns T3 has not finished showing, with the number of updates it has. */
export const open = (id) => list(id, 'open-').map((turn) => ({ turn, count: Number(read(id, `open-${turn}`)) || 0 }))

const bare = (text) => text.replace(/\s+/g, '')
/** Whether T3's prompt `text` is the announced `wanted`. T3 may trim it or add context around it. */
export const sameMessage = (text, wanted) => {
  const [a, b] = [bare(text), bare(wanted)]
  return b !== '' && (a.includes(b) || (b.length > 200 && a.includes(b.slice(0, 200))))
}

/** A line in the home's own log. Never message text, never a token. */
export const logger = (name) => {
  const file = path.join(ROOT, `${name}.log`)
  return (...words) => {
    try {
      fs.mkdirSync(ROOT, { recursive: true, mode: 0o700 })
      if ((fs.statSync(file, { throwIfNoEntry: false })?.size ?? 0) > 5_000_000) fs.renameSync(file, `${file}.1`)
      fs.appendFileSync(file, `${new Date().toISOString()} ${process.pid} ${words.join(' ')}\n`, { mode: 0o600 })
    } catch {}
  }
}
