import { spawn } from 'node:child_process'
import { createHash, createPublicKey, verify } from 'node:crypto'
import { createReadStream, createWriteStream, readFileSync } from 'node:fs'
import { once } from 'node:events'
import { pipeline } from 'node:stream/promises'

export const FIRST_VERSION = '0.0.1'
export const FEED_TAG = 'beta-channel'
const BETA_TAG = /^v(\d+)\.(\d+)\.(\d+)-beta$/
const STABLE_TAG = /^v(\d+)\.(\d+)\.(\d+)$/

export function parseTag(tag) {
  const match = BETA_TAG.exec(tag) ?? STABLE_TAG.exec(tag)
  if (!match) return null
  return { numbers: match.slice(1, 4).map(Number), beta: BETA_TAG.test(tag) }
}

export function isBetaTag(tag) {
  return BETA_TAG.test(tag)
}

export function isStableTag(tag) {
  return STABLE_TAG.test(tag)
}

/** A string that sorts versions: x.y.z numerically, a beta before its release. */
export function versionOrder(version) {
  const match = /^(\d+)\.(\d+)\.(\d+)(-beta)?$/.exec(version)
  if (!match) throw new Error(`"${version}" is not x.y.z or x.y.z-beta`)
  const [major, minor, patch] = match.slice(1, 4).map((n) => String(Number(n)).padStart(6, '0'))
  return `${major}.${minor}.${patch}.${match[4] ? '0' : '1'}`
}

/** The highest x.y.z over every version tag (releases, betas, drafts) plus one patch; the first version with none. */
export function nextVersion(tags) {
  let top = null
  for (const tag of tags) {
    const parsed = parseTag(tag)
    if (!parsed) continue
    if (!top || compareNumbers(parsed.numbers, top) > 0) top = parsed.numbers
  }
  return top ? `${top[0]}.${top[1]}.${top[2] + 1}` : FIRST_VERSION
}

function compareNumbers(a, b) {
  for (let i = 0; i < 3; i++) if (a[i] !== b[i]) return a[i] - b[i]
  return 0
}

const SPKI_ED25519 = Buffer.from('302a300506032b6570032100', 'hex')

function decodeText(base64) {
  return Buffer.from(base64.trim(), 'base64').toString('utf8').split(/\r?\n/)
}

/** The 8-byte key id (hex) of a public key or signature in the base64 text Tauri uses for both. */
export function keyId(base64) {
  const lines = decodeText(base64).filter(Boolean)
  return Buffer.from(lines[1], 'base64').subarray(2, 10).toString('hex')
}

function readPublicKey(pubkeyBase64) {
  const raw = Buffer.from(decodeText(pubkeyBase64).filter(Boolean)[1], 'base64')
  if (raw.length !== 42 || raw.toString('latin1', 0, 2) !== 'Ed') throw new Error('not a minisign public key')
  return { id: raw.subarray(2, 10).toString('hex'), key: createPublicKey({ key: Buffer.concat([SPKI_ED25519, raw.subarray(10)]), format: 'der', type: 'spki' }) }
}

/**
 * Checks a Tauri updater signature the way the app does: the key id, the signature over the file (the file itself for
 * `Ed`, its BLAKE2b-512 hash for `ED`) and the global signature over the trusted comment. Throws on any mismatch.
 */
export function verifyMinisign(fileBytes, signatureBase64, pubkeyBase64) {
  const pub = readPublicKey(pubkeyBase64)
  const lines = decodeText(signatureBase64).filter(Boolean)
  const raw = Buffer.from(lines[1] ?? '', 'base64')
  const algorithm = raw.toString('latin1', 0, 2)
  if (raw.length !== 74 || (algorithm !== 'Ed' && algorithm !== 'ED')) throw new Error('not a minisign signature')
  if (raw.subarray(2, 10).toString('hex') !== pub.id) throw new Error('signed with another key than the app trusts')
  const signature = raw.subarray(10)
  const message = algorithm === 'ED' ? createHash('blake2b512').update(fileBytes).digest() : fileBytes
  if (!verify(null, message, pub.key, signature)) throw new Error('the signature does not match the file')
  const trusted = (lines[2] ?? '').replace(/^trusted comment: /, '')
  const global = Buffer.from(lines[3] ?? '', 'base64')
  if (!lines[2]?.startsWith('trusted comment: ') || !verify(null, Buffer.concat([signature, Buffer.from(trusted)]), pub.key, global)) {
    throw new Error('the trusted comment is not signed by the key')
  }
  return { trustedComment: trusted }
}

/** latest.json: the manifest the app's updater reads. `platforms` maps a target key to { signature, url }. */
export function buildManifest({ version, notes, platforms, now = new Date() }) {
  return `${JSON.stringify({ version, notes, pub_date: now.toISOString().replace(/\.\d+Z$/, 'Z'), platforms }, null, 2)}\n`
}

export async function sha256File(path) {
  const hash = createHash('sha256')
  await pipeline(createReadStream(path), hash)
  return hash.digest('hex')
}

export function readJson(path) {
  return JSON.parse(readFileSync(path, 'utf8'))
}

/**
 * Runs a program and resolves with its stdout. Rejects with its stderr on a non-zero exit. `log` is a write stream
 * that gets stdout and stderr as they come; `input` is written to stdin.
 */
export async function run(command, args, { cwd, env, input, log, shell = false, okCodes = [0] } = {}) {
  const child = spawn(command, args, { cwd, env: env ? { ...process.env, ...env } : process.env, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true, shell })
  let out = ''
  let err = ''
  child.stdout.on('data', (chunk) => {
    out += chunk
    log?.write(chunk)
  })
  child.stderr.on('data', (chunk) => {
    err += chunk
    log?.write(chunk)
  })
  child.stdin.on('error', () => {})
  child.stdin.end(input)
  const [code] = await once(child, 'close')
  if (!okCodes.includes(code)) {
    const tail = (err || out).trim().split('\n').slice(-12).join('\n')
    throw new Error(`${command} ${args.join(' ')} exited ${code}\n${tail}`)
  }
  return out
}

/** Streams a program's stdout to a file (binary safe). */
export async function runToFile(command, args, file) {
  const child = spawn(command, args, { stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true })
  let err = ''
  child.stderr.on('data', (chunk) => (err += chunk))
  const written = pipeline(child.stdout, createWriteStream(file))
  const [code] = await once(child, 'close')
  await written
  if (code !== 0) throw new Error(`${command} ${args.join(' ')} exited ${code}\n${err.trim()}`)
}

/** Streams a file into a program's stdin (binary safe). */
export async function runFromFile(command, args, file) {
  const child = spawn(command, args, { stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true })
  let err = ''
  child.stderr.on('data', (chunk) => (err += chunk))
  child.stdout.resume()
  const sent = pipeline(createReadStream(file), child.stdin).catch(() => {})
  const [code] = await once(child, 'close')
  await sent
  if (code !== 0) throw new Error(`${command} ${args.join(' ')} exited ${code}\n${err.trim()}`)
}

export function shellQuote(value) {
  return `'${String(value).replaceAll("'", `'\\''`)}'`
}

/** A script for a remote login shell: each variable exported, then the body. Values never reach the process list. */
export function remoteScript(env, body) {
  const exports = Object.entries(env).map(([key, value]) => `export ${key}=${shellQuote(value)}`)
  return `set -eu\n${exports.join('\n')}\n${body}\n`
}

export function say(message) {
  process.stdout.write(`==> ${message}\n`)
}
