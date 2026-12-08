/**
 * Client for the DSH Computer Use native helper.
 *
 * Transport: a per-user unix socket. The helper is started with LaunchServices
 * (`open -g`) rather than spawned directly, because TCC attributes Accessibility
 * and Screen Recording to the *responsible* process — a directly spawned helper
 * would make the user grant those permissions to the DSH app instead of to
 * "Glint". LaunchServices also means the helper survives a plugin
 * reload, so the virtual cursor does not blink out between turns.
 *
 * Development escape hatch: set DSH_CU_TRANSPORT=stdio to spawn and talk over
 * pipes instead. That is faster to iterate on but inherits the parent's TCC
 * identity.
 */
import { spawn } from 'node:child_process'
import { connect } from 'node:net'
import { existsSync, readFileSync, unlinkSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const DEFAULT_CALL_TIMEOUT_MS = 60_000
const START_TIMEOUT_MS = 15_000
const CONNECT_TIMEOUT_MS = 3_000

export class HelperError extends Error {
  constructor(message, code = 'HELPER_ERROR', detail) {
    super(message)
    this.name = 'HelperError'
    this.code = code
    this.detail = detail
  }
}

/** Deterministic socket path; mirrors the helper's own computation. */
export function socketPathFor(env = process.env) {
  if (env.DSH_CU_SOCKET) return env.DSH_CU_SOCKET
  const base = env.TMPDIR || tmpdir()
  const normalised = base.endsWith('/') ? base : `${base}/`
  return `${normalised}dsh-computer-use-${process.getuid?.() ?? 0}.sock`
}

export function infoPathFor(env = process.env) {
  return `${socketPathFor(env)}.json`
}

function readInfo(env) {
  try {
    return JSON.parse(readFileSync(infoPathFor(env), 'utf8'))
  } catch {
    return undefined
  }
}

/** Whether a process with this pid is alive (signal 0 probe). */
function alive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    return error.code === 'EPERM'
  }
}

export class HelperClient {
  #helperPath
  #env
  #socket
  #transport
  #buffer = ''
  #pending = new Map()
  #nextId = 1
  #connecting
  #child
  #closed = false
  #stderrTail = ''

  constructor(options = {}) {
    this.#helperPath = options.helperPath
    this.#env = options.env ?? process.env
    this.#socket = socketPathFor(this.#env)
    this.#transport = options.transport ?? this.#env.DSH_CU_TRANSPORT ?? 'socket'
    if (!this.#helperPath) throw new HelperError('helper path is required', 'NO_HELPER_PATH')
  }

  get helperPath() { return this.#helperPath }
  get socketPath() { return this.#socket }

  // ---- Transport ------------------------------------------------------------

  /** Connect, starting the helper first if needed. */
  async ensureStarted() {
    if (this.#closed) throw new HelperError('helper client is closed', 'CLOSED')
    if (this.#socket && this.#connectedSocket) return this.#connectedSocket
    if (this.#child && this.#child.exitCode === null) return this.#child
    if (this.#connecting) return this.#connecting
    this.#connecting = this.#transport === 'stdio'
      ? this.#startStdio()
      : this.#startSocket()
    try {
      return await this.#connecting
    } finally {
      this.#connecting = undefined
    }
  }

  #connectedSocket

  async #startStdio() {
    if (!existsSync(this.#helperPath)) {
      throw new HelperError(
        `native helper is missing at ${this.#helperPath}. Run "npm run build:native".`,
        'HELPER_MISSING',
      )
    }
    return new Promise((resolve, reject) => {
      const child = spawn(this.#helperPath, ['--stdio'], {
        stdio: ['pipe', 'pipe', 'pipe'],
        env: { ...this.#env, DSH_CU_HELPER: '1' },
      })
      const timer = setTimeout(() => {
        reject(new HelperError('native helper did not report ready in time', 'HELPER_TIMEOUT'))
      }, START_TIMEOUT_MS)
      child.stdout.setEncoding('utf8')
      child.stdout.on('data', (chunk) => this.#onData(chunk))
      child.stderr.setEncoding('utf8')
      child.stderr.on('data', (chunk) => {
        this.#stderrTail = (this.#stderrTail + chunk).slice(-4000)
        if (this.#stderrTail.includes('ready')) {
          clearTimeout(timer)
          resolve(child)
        }
      })
      child.on('error', (error) => {
        clearTimeout(timer)
        reject(new HelperError(`could not start helper: ${error.message}`, 'HELPER_SPAWN_FAILED', error))
      })
      child.on('exit', (code, signal) => {
        clearTimeout(timer)
        this.#child = undefined
        for (const [, entry] of this.#pending) {
          entry.reject(new HelperError(
            `native helper exited (code ${code ?? 'null'}, signal ${signal ?? 'none'}). ${this.#stderrTail}`.trim(),
            'HELPER_EXITED',
          ))
        }
        this.#pending.clear()
      })
      this.#child = child
    })
  }

  async #startSocket() {
    // A stale socket file can outlive its process, and connecting to one succeeds
    // at the kernel level while no one ever answers. So liveness is decided by the
    // info file's pid, never by "the socket file exists".
    const info = readInfo(this.#env)
    const helperAlive = Boolean(info && alive(info.pid))
    if (!helperAlive) {
      if (info) {
        // The helper died without cleaning up: drop its metadata and its socket,
        // otherwise the next connect() hangs on a socket nobody is listening to.
        try { unlinkSync(infoPathFor(this.#env)) } catch { /* already gone */ }
      }
      try { unlinkSync(this.#socket) } catch { /* already gone */ }
      await this.#launchHelper()
    }

    const deadline = Date.now() + START_TIMEOUT_MS
    let lastError
    while (Date.now() < deadline) {
      // Probe on a throwaway connection so a probe reply can never be mistaken for
      // (or race with) a real call's response on the live socket.
      const probed = await this.#probeSocket()
      if (probed) {
        try {
          const socket = await this.#connect()
          this.#connectedSocket = socket
          return socket
        } catch (error) {
          lastError = error
        }
      } else {
        lastError = new Error('helper accepted the connection but did not answer')
      }
      await new Promise((resolve) => setTimeout(resolve, 180))
    }
    throw new HelperError(
      `could not connect to the computer-use helper at ${this.#socket}: ${lastError?.message ?? 'timeout'}`,
      'HELPER_CONNECT_FAILED',
    )
  }

  /**
   * Open a temporary connection, ask the helper to identify itself, and close it.
   *
   * This exists because a stale socket file accepts connections that nobody ever
   * answers. Without a liveness probe the first tool call would hang until its
   * timeout, which reads as "the plugin is broken" instead of "the helper is not
   * running".
   */
  #probeSocket(timeoutMs = 2500) {
    return new Promise((resolve) => {
      let settled = false
      let buffer = ''
      const socket = connect(this.#socket)

      const finish = (ok) => {
        if (settled) return
        settled = true
        clearTimeout(timer)
        socket.destroy()
        resolve(ok)
      }
      const timer = setTimeout(() => finish(false), timeoutMs)
      socket.setEncoding('utf8')
      socket.on('data', (chunk) => {
        buffer += chunk
        if (buffer.includes('"ok"')) finish(true)
      })
      socket.on('error', () => finish(false))
      socket.on('connect', () => {
        try {
          socket.write(JSON.stringify({ id: 0, method: 'permissions', params: {} }) + '\n')
        } catch {
          finish(false)
        }
      })
    })
  }

  async #launchHelper() {
    // `open -g -n` starts the bundle in the background without focusing it and
    // without reusing an existing instance, so TCC sees the bundle identity.
    // --env pins the socket path: NSTemporaryDirectory() is not guaranteed to
    // match the host's tmpdir for a LaunchServices-launched app.
    const bundle = this.#helperPath.replace(/\/Contents\/MacOS\/[^/]+$/u, '')
    if (!existsSync(bundle)) {
      throw new HelperError(
        `helper bundle not found at ${bundle}. Run "npm run build:native".`,
        'HELPER_MISSING',
      )
    }
    const args = ['-g', '-n', '--env', `DSH_CU_SOCKET=${this.#socket}`, bundle, '--args', '--socket']
    await new Promise((resolve, reject) => {
      const child = spawn('/usr/bin/open', args, { stdio: ['ignore', 'ignore', 'pipe'] })
      let stderr = ''
      child.stderr.on('data', (chunk) => { stderr += chunk })
      child.on('error', reject)
      child.on('exit', (code) => {
        if (code === 0) resolve()
        else reject(new HelperError(`could not launch helper: ${stderr.trim() || `open exited ${code}`}`, 'HELPER_LAUNCH_FAILED'))
      })
    })
  }

  #connect() {
    return new Promise((resolve, reject) => {
      const socket = connect(this.#socket)
      const timer = setTimeout(() => {
        socket.destroy()
        reject(new Error('connect timed out'))
      }, CONNECT_TIMEOUT_MS)
      socket.once('connect', () => {
        clearTimeout(timer)
        socket.setEncoding('utf8')
        socket.on('data', (chunk) => this.#onData(chunk))
        socket.on('error', (error) => {
          this.#connectedSocket = undefined
          for (const [, entry] of this.#pending) {
            entry.reject(new HelperError(`helper connection error: ${error.message}`, 'HELPER_CONNECTION_LOST'))
          }
          this.#pending.clear()
        })
        socket.on('close', () => {
          this.#connectedSocket = undefined
        })
        resolve(socket)
      })
      socket.once('error', (error) => {
        clearTimeout(timer)
        reject(error)
      })
    })
  }

  #onData(chunk) {
    this.#buffer += chunk
    let index
    while ((index = this.#buffer.indexOf('\n')) >= 0) {
      const line = this.#buffer.slice(0, index)
      this.#buffer = this.#buffer.slice(index + 1)
      if (!line.trim()) continue
      let message
      try {
        message = JSON.parse(line)
      } catch {
        continue
      }
      const entry = this.#pending.get(message.id)
      if (!entry) continue
      this.#pending.delete(message.id)
      clearTimeout(entry.timer)
      if (message.ok) entry.resolve(message.result)
      else {
        entry.reject(new HelperError(
          message.error?.message ?? 'native helper failed',
          message.error?.code ?? 'HELPER_ERROR',
          message.error,
        ))
      }
    }
  }

  // ---- Calls ---------------------------------------------------------------

  /**
   * Call one native method.
   * @param {string} method
   * @param {object} params
   * @param {{signal?: AbortSignal, timeoutMs?: number}} options
   */
  async call(method, params = {}, options = {}) {
    const transport = await this.ensureStarted()
    if (options.signal?.aborted) throw new HelperError('call aborted', 'ABORTED')
    const id = this.#nextId++
    const payload = JSON.stringify({ id, method, params }) + '\n'

    return new Promise((resolve, reject) => {
      const timeoutMs = options.timeoutMs ?? DEFAULT_CALL_TIMEOUT_MS
      const timer = setTimeout(() => {
        this.#pending.delete(id)
        reject(new HelperError(`native "${method}" timed out after ${timeoutMs}ms`, 'HELPER_TIMEOUT'))
      }, timeoutMs)

      const onAbort = () => {
        this.#pending.delete(id)
        clearTimeout(timer)
        reject(new HelperError('call aborted', 'ABORTED'))
      }
      options.signal?.addEventListener('abort', onAbort, { once: true })

      this.#pending.set(id, {
        resolve: (value) => {
          options.signal?.removeEventListener('abort', onAbort)
          resolve(value)
        },
        reject: (error) => {
          options.signal?.removeEventListener('abort', onAbort)
          reject(error)
        },
        timer,
      })

      try {
        if (this.#child && this.#child.exitCode === null) transport.stdin.write(payload)
        else if (transport.write) transport.write(payload)
        else throw new Error('no writable transport')
      } catch (error) {
        clearTimeout(timer)
        this.#pending.delete(id)
        reject(new HelperError(`could not reach native helper: ${error.message}`, 'HELPER_WRITE_FAILED', error))
      }
    })
  }

  /** Ask the helper to exit, then drop the connection. */
  async shutdown() {
    try {
      await this.call('shutdown', {}, { timeoutMs: 3000 })
    } catch {
      /* the helper may already be gone */
    }
    await this.close()
  }

  /**
   * Kill and relaunch the helper.
   *
   * macOS caches Screen Recording status inside a running process, so a grant
   * made while the helper is alive only takes effect after a restart. This is
   * the difference between "the user flipped the switch" and "capture works".
   */
  async restart() {
    const info = readInfo(this.#env)
    try {
      await this.call('shutdown', {}, { timeoutMs: 2000 })
    } catch {
      /* already gone */
    }
    this.#connectedSocket?.destroy()
    this.#connectedSocket = undefined
    this.#closed = false

    if (info?.pid) {
      const deadline = Date.now() + 6000
      while (Date.now() < deadline && alive(info.pid)) {
        await new Promise((resolve) => setTimeout(resolve, 120))
      }
      if (alive(info.pid)) {
        try { process.kill(info.pid, 'SIGKILL') } catch { /* ignore */ }
        await new Promise((resolve) => setTimeout(resolve, 250))
      }
    }
    try { (await import('node:fs')).unlinkSync(this.#socket) } catch { /* ignore */ }

    await this.ensureStarted()
    return this.call('permissions')
  }

  /** Detach. The helper keeps running so the cursor overlay stays alive. */
  async close() {
    this.#closed = true
    for (const [, entry] of this.#pending) {
      clearTimeout(entry.timer)
      entry.reject(new HelperError('helper client closed', 'CLOSED'))
    }
    this.#pending.clear()
    this.#connectedSocket?.destroy()
    this.#connectedSocket = undefined
    if (this.#child) {
      try { this.#child.stdin.end() } catch { /* ignore */ }
      this.#child = undefined
    }
  }
}

export { alive as processAlive }
