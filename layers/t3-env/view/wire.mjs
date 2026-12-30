// The two servers the helper talks to: T3 (effect-rpc frames) and the runtime
// (ACP and HTTP).

const socket = (url, token) =>
  new Promise((resolve, reject) => {
    const ws = new WebSocket(url, { headers: { authorization: `Bearer ${token}` } })
    ws.onopen = () => resolve(ws)
    ws.onerror = (event) => reject(new Error(`cannot connect to ${new URL(url).host}: ${event.message ?? 'refused'}`))
  })

/** Requests by id over one socket, all failed when it closes. */
class Wire {
  constructor(ws) {
    this.ws = ws
    this.next = 0
    this.waiting = new Map()
    this.closed = new Promise((resolve) => {
      ws.onclose = () => {
        for (const { reject } of this.waiting.values()) reject(new Error('the connection closed'))
        this.waiting.clear()
        resolve()
      }
    })
    ws.onerror = () => {}
    ws.onmessage = (event) => {
      for (const frame of [JSON.parse(event.data)].flat()) this.receive(frame)
    }
  }
  request(frame, extra = {}) {
    const id = String(++this.next)
    return new Promise((resolve, reject) => {
      if (this.ws.readyState !== WebSocket.OPEN) return reject(new Error('the connection closed'))
      this.waiting.set(id, { resolve, reject, ...extra })
      this.ws.send(JSON.stringify({ ...frame, id }))
    })
  }
  close() {
    this.ws.close()
  }
}

/** T3 said no to a call: `message` holds its reason, `unsupported` that it does not know the call. */
export class Refused extends Error {
  constructor(tag, detail) {
    super(`${tag}: ${detail}`)
    this.unsupported = /"_tag":"(Die|SchemaError|ParseError)"|Unknown (request|rpc)|not found in group/i.test(detail)
  }
}

export class T3 extends Wire {
  static async open(port, token) {
    return new T3(await socket(`ws://127.0.0.1:${port}/ws?orchestrationProtocol=2`, token))
  }
  receive(frame) {
    const call = this.waiting.get(String(frame.requestId))
    switch (frame._tag) {
      case 'Chunk':
        call?.onValues?.(frame.values)
        return this.ws.send(JSON.stringify({ _tag: 'Ack', requestId: frame.requestId }))
      case 'Exit': {
        this.waiting.delete(String(frame.requestId))
        if (frame.exit._tag === 'Success') return call?.resolve(frame.exit.value)
        return call?.reject(new Refused(call.tag, JSON.stringify(frame.exit).slice(0, 1000)))
      }
      case 'Ping':
        return this.ws.send('{"_tag":"Pong"}')
      case 'Defect':
        // It names no request: whatever waits will not be answered.
        for (const [id, waiting] of this.waiting) {
          if (waiting.onValues) continue
          this.waiting.delete(id)
          waiting.reject(new Refused(waiting.tag, `"_tag":"Die" ${JSON.stringify(frame).slice(0, 1000)}`))
        }
    }
  }
  call(tag, payload = {}, onValues) {
    return this.request({ _tag: 'Request', tag, payload, headers: [] }, { tag, onValues })
  }
  command(type, fields) {
    return this.call('orchestration.dispatchCommand', { type, commandId: crypto.randomUUID(), ...fields })
  }
}

export class Runtime extends Wire {
  static async open(url, token, onNotification = () => {}) {
    const runtime = new Runtime(await socket(`${url.replace(/^http/, 'ws')}/v1/acp`, token))
    runtime.onNotification = onNotification
    await runtime.call('initialize', { protocolVersion: 1, clientCapabilities: {} })
    return runtime
  }
  receive(frame) {
    const call = frame.method === undefined && this.waiting.get(String(frame.id))
    if (call) {
      this.waiting.delete(String(frame.id))
      return frame.error ? call.reject(new Error(frame.error.message)) : call.resolve(frame.result)
    }
    if (frame.method && frame.id === undefined) this.onNotification(frame.method, frame.params)
  }
  call(method, params = {}) {
    return this.request({ jsonrpc: '2.0', method, params })
  }
}

/** `{ status, body }` of an API call as the home's owner. */
export const api = async (method, route) => {
  const answer = await fetch(`${process.env.RIG_RUNTIME_URL}/v1${route}`, {
    method,
    headers: { authorization: `Bearer ${process.env.RIG_RUNTIME_TOKEN}` },
    signal: AbortSignal.timeout(60_000),
  })
  const text = await answer.text()
  return { status: answer.status, body: text && answer.headers.get('content-type')?.includes('json') ? JSON.parse(text) : text }
}
