import { copyFileSync, existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, rmSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { run, say } from './release-lib.mjs'

const TIMESTAMP_URL = 'http://timestamp.acs.microsoft.com'
const PWSH = 'pwsh'
const AUTHENTICODE = join(dirname(fileURLToPath(import.meta.url)), 'authenticode.ps1')

/** The sign command file: {cmd, args} with one `%1`, timestamped, naming files that exist. Returns it parsed. */
export function readSignCommand(path) {
  if (!path || !existsSync(path)) throw new Error('Windows signing is not set up: set windows.signCommand in release.local.json or XFER_SIGN_COMMAND to a sign-command.json')
  const sign = JSON.parse(readFileSync(path, 'utf8'))
  if (typeof sign.cmd !== 'string' || !Array.isArray(sign.args) || sign.args.filter((a) => a === '%1').length !== 1) {
    throw new Error(`${path} must be {"cmd": "<tool>", "args": [..., "%1"]} with %1 as one argument`)
  }
  if (!existsSync(sign.cmd)) throw new Error(`The sign tool ${sign.cmd} does not exist.`)
  if (!sign.args.includes(TIMESTAMP_URL)) throw new Error(`${path} must timestamp with ${TIMESTAMP_URL}: Azure signing certificates last days, so an untimestamped signature expires.`)
  sign.args.forEach((arg, i) => {
    if ((arg === '/dlib' || arg === '/dmdf') && !existsSync(sign.args[i + 1])) throw new Error(`Signing needs ${sign.args[i + 1]} (named by ${path}), which does not exist.`)
  })
  return sign
}

/** Tauri downloads NSIS into %LOCALAPPDATA%\tauri; on a PC that keeps C: clean that must be a link to the tool cache. */
export function assertToolCacheOffC(toolCache, allowOnC) {
  if (allowOnC) return
  const dir = join(process.env.LOCALAPPDATA ?? '', 'tauri')
  try {
    const target = lstatSync(dir).isSymbolicLink() ? readlinkSync(dir) : ''
    if (toolCache && target.replaceAll('\\', '/').toLowerCase().startsWith(toolCache.replaceAll('\\', '/').toLowerCase())) return
  } catch {}
  throw new Error(`Tauri keeps its NSIS tools in ${dir}, which is not a link to ${toolCache ?? '(windows.toolCache)'}, so the build would write to C:. Link it, or set windows.allowToolCacheOnC.`)
}

export function assertTempOffC() {
  for (const name of ['TEMP', 'TMP']) {
    if ((process.env[name] ?? '').toUpperCase().startsWith('C:')) throw new Error(`${name} is on C: (${process.env[name]}). Point it at another drive first.`)
  }
}

/** The signing dlib asks the cached `az login` for a token at each signature; fail now, not after a long build. */
export async function assertAzureLogin() {
  try {
    const expiry = await run('az account get-access-token --resource https://codesigning.azure.net --query expiresOn -o tsv', [], { shell: true })
    if (new Date(expiry.trim()).getTime() < Date.now() + 30 * 60_000) {
      await run('az account get-access-token --resource https://management.azure.com --query expiresOn -o tsv', [], { shell: true })
    }
  } catch (error) {
    throw new Error(`Signing cannot get an Azure token: ${error.message.split('\n')[0]}. Run \`az login\` as the account that owns the signing profile, then rerun.`)
  }
}

export async function signFile(sign, file, log) {
  await run(sign.cmd, sign.args.map((arg) => (arg === '%1' ? file : arg)), { log })
}

/** Throws unless the file has a trusted, timestamped Authenticode signature; returns "<subject>". */
export async function assertSigned(file) {
  const [status, stamped, subject, message] = (await run(PWSH, ['-NoProfile', '-File', AUTHENTICODE, file])).trim().split('|')
  const name = file.split(/[\\/]/).pop()
  if (status !== 'Valid') throw new Error(`${name} is not signed with a certificate Windows trusts: ${status}, ${message}`)
  if (stamped !== 'True') throw new Error(`${name} is signed without a timestamp, so it stops verifying when the certificate expires.`)
  return subject
}

/**
 * Builds the signed NSIS setup. Stages xfer.exe and xfer_shell.dll, signs them, points the bundle at the staged copies
 * and lets Tauri sign xfer-app.exe and the setup. Returns the setup path and what was verified.
 */
export async function buildWindows({ src, out, work, version, targetDir, sign, log }) {
  const evidence = []
  const env = { CARGO_TARGET_DIR: targetDir }
  say('windows: building the UI and the xfer CLI and shell')
  await run('pnpm install --frozen-lockfile', [], { cwd: join(src, 'ui'), log, shell: true })
  await run('pnpm build', [], { cwd: join(src, 'ui'), log, shell: true })
  await run('cargo', ['build', '--release', '--locked', '-p', 'xfer', '-p', 'xfer-shell'], { cwd: src, env, log })

  const stage = join(work, 'stage')
  rmSync(stage, { recursive: true, force: true })
  mkdirSync(stage, { recursive: true })
  for (const [file, name] of [['xfer.exe', 'xfer.exe'], ['xfer_shell.dll', 'xfer_shell.dll']]) {
    copyFileSync(join(targetDir, 'release', file), join(stage, name))
    await signFile(sign, join(stage, name), log)
    evidence.push(`${name} signed by ${await assertSigned(join(stage, name))}`)
  }

  const config = join(work, 'build.json')
  writeFileSync(config, JSON.stringify({
    version,
    build: { beforeBuildCommand: '' },
    bundle: {
      createUpdaterArtifacts: false,
      resources: { [join(stage, 'xfer.exe')]: 'xfer.exe', [join(stage, 'xfer_shell.dll')]: 'xfer_shell.dll' },
      windows: { signCommand: { cmd: sign.cmd, args: sign.args } },
    },
  }))
  rmSync(join(targetDir, 'release', 'bundle', 'nsis'), { recursive: true, force: true })
  say('windows: bundling and signing the NSIS setup')
  await run('cargo', ['tauri', 'build', '--ci', '--bundles', 'nsis', '--config', config, '--', '--locked'], { cwd: join(src, 'app'), env, log })

  const bundleDir = join(targetDir, 'release', 'bundle', 'nsis')
  const found = readdirSync(bundleDir).filter((name) => name.endsWith(`_${version}_x64-setup.exe`))
  if (found.length !== 1) throw new Error(`The build did not produce one setup for ${version} in ${bundleDir}`)
  const setup = join(out, found[0])
  copyFileSync(join(bundleDir, found[0]), setup)
  evidence.push(`${found[0]} signed by ${await assertSigned(setup)}`)
  const version0 = (await run(join(stage, 'xfer.exe'), ['version'])).trim()
  evidence.push(`xfer.exe version: ${version0}`)
  return { setup, evidence }
}
