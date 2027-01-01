// The T3 project of a repository: a clone at ~/projects/<host>/<path>.

import { execFile } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { PROJECTS } from './state.mjs'

const git = (args, { cwd = '/', timeout = 20_000 } = {}) =>
  new Promise((resolve, reject) => {
    execFile('git', args, { cwd, timeout, maxBuffer: 1 << 20, env: { ...process.env, GIT_TERMINAL_PROMPT: '0' } }, (error, stdout) =>
      error ? reject(new Error(`git ${args[0]} failed`)) : resolve(stdout.trim()),
    )
  })

const HOST = /^[a-z0-9]([a-z0-9.-]*[a-z0-9])?(:[0-9]{1,5})?$/
const SEGMENT = /^[A-Za-z0-9_][A-Za-z0-9._~-]*$/

/**
 * The repository a remote names, `{ key, host, path, url }`, or undefined.
 *
 * A session writes its remotes, so nothing of the text survives but a checked host
 * and path: no user, password, option or other scheme.
 */
export const parseRemote = (remote) => {
  if (typeof remote !== 'string' || remote.length > 500) return undefined
  const match =
    /^(?:https?|ssh|git):\/\/(?:[^/@\s]*@)?([^/@\s]+)\/([^\s?#]+)$/i.exec(remote) ?? /^(?:[A-Za-z0-9._-]+@)([A-Za-z0-9.-]+):([^\s?#:]+)$/.exec(remote)
  if (!match) return undefined
  let host = match[1].toLowerCase()
  // An SSH port says nothing about the web address.
  if (!/^https?:/i.test(remote)) host = host.replace(/:\d+$/, '')
  const segments = match[2].replace(/\/+$/, '').replace(/\.git$/, '').split('/').filter(Boolean)
  if (!HOST.test(host) || !host.includes('.') || segments.length < 2 || segments.length > 12 || !segments.every((s) => SEGMENT.test(s))) return undefined
  const route = segments.join('/')
  return { key: `${host}/${route}`.toLowerCase(), host, path: route, url: `https://${host}/${route}.git` }
}

/** The repository a session works on: the one it was cloned from, else its `origin`. */
export const repositoryOf = async (session, view) => {
  const cloned = session.workdir?.kind === 'clone' && parseRemote(session.workdir.url)
  if (cloned) return cloned
  if (!view || !fs.existsSync(path.join(view, '.git'))) return undefined
  // `git` is the sandboxed one for a path in ~/sessions (git.sh).
  return parseRemote(await git(['config', '--local', '--get', 'remote.origin.url'], { cwd: view }).catch(() => undefined))
}

/** Make the project's folder. Without access to the repository it is an empty one with the remote. */
export const checkout = async (repository, log) => {
  const target = path.join(PROJECTS, repository.host.replace(':', '_'), ...repository.path.split('/'))
  if (fs.existsSync(target)) return target
  fs.mkdirSync(path.dirname(target), { recursive: true })
  const staging = fs.mkdtempSync(path.join(PROJECTS, '.new-'))
  try {
    const into = path.join(staging, 'repo')
    try {
      await git(['clone', '--quiet', '--filter=blob:none', '--', repository.url, into], { timeout: 300_000 })
    } catch (error) {
      log(`${repository.key}: ${error.message}; its project starts empty until this home can read it`)
      fs.rmSync(into, { recursive: true, force: true })
      await git(['init', '--quiet', into])
      await git(['-C', into, 'remote', 'add', 'origin', repository.url])
    }
    fs.renameSync(into, target)
  } finally {
    fs.rmSync(staging, { recursive: true, force: true })
  }
  return target
}
