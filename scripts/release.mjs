#!/usr/bin/env node
// Builds, signs and publishes xfer for Windows, macOS and Linux. See docs/release.md.
//
//   node scripts/release.mjs --lane beta [--version 0.0.1] [--sha <40-hex>] [--dry-run] [--os windows,macos,linux]
//   node scripts/release.mjs --lane release --from v0.0.1-beta [--dry-run] [--os ...]
import { copyFileSync, createWriteStream, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { parseArgs } from 'node:util'
import { FEED_TAG, buildManifest, isBetaTag, isStableTag, keyId, nextVersion, parseTag, readJson, run, say, sha256File, verifyMinisign, versionOrder } from './release-lib.mjs'
import { buildRemote, download, expandHome, putFile, remote, remoteHome } from './release-remote.mjs'
import { assertAzureLogin, assertSigned, assertTempOffC, assertToolCacheOffC, buildWindows, readSignCommand } from './release-windows.mjs'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const TAR = process.platform === 'win32' ? join(process.env.SystemRoot ?? 'C:/Windows', 'System32', 'tar.exe') : 'tar'
const ALL_OS = ['windows', 'macos', 'linux']
const VERSION_FILES = ['Cargo.toml', 'Cargo.lock']

const { values: args } = parseArgs({
  options: {
    lane: { type: 'string' },
    version: { type: 'string' },
    sha: { type: 'string' },
    from: { type: 'string' },
    os: { type: 'string', default: ALL_OS.join(',') },
    'dry-run': { type: 'boolean', default: false },
    'keep-work': { type: 'boolean', default: false },
  },
})

const git = (...a) => run('git', a, { cwd: root }).then((out) => out.trim())
const gh = (...a) => run('gh', a, { cwd: root }).then((out) => out.trim())

function loadConfig() {
  const path = process.env.XFER_RELEASE_CONFIG ?? join(root, 'release.local.json')
  const file = existsSync(path) ? readJson(path) : {}
  const env = process.env
  const config = {
    scratch: env.XFER_RELEASE_SCRATCH ?? file.scratch,
    targetDir: file.targetDir,
    updaterKey: env.XFER_UPDATER_KEY ?? file.updaterKey,
    windows: { signCommand: env.XFER_SIGN_COMMAND ?? file.windows?.signCommand, toolCache: file.windows?.toolCache, allowToolCacheOnC: file.windows?.allowToolCacheOnC ?? false },
    macos: { ssh: env.XFER_MACOS_SSH ?? file.macos?.ssh, shell: file.macos?.shell ?? 'zsh -l -s', scratch: file.macos?.scratch, appleEnv: file.macos?.appleEnv, keychain: file.macos?.keychain, keychainPassFile: file.macos?.keychainPassFile, buildLock: file.macos?.buildLock, arch: file.macos?.arch ?? 'universal' },
    linux: { ssh: env.XFER_LINUX_SSH ?? file.linux?.ssh, shell: file.linux?.shell ?? 'bash -l -s', scratch: file.linux?.scratch, command: file.linux?.command ?? '' },
  }
  if (!config.scratch) throw new Error('Set scratch in release.local.json (or XFER_RELEASE_SCRATCH): where builds and artifacts go.')
  if (!config.updaterKey) throw new Error('Set updaterKey in release.local.json (or XFER_UPDATER_KEY): the private updater key file.')
  return config
}

async function repoSlug() {
  const match = /github\.com[/:]([^/]+\/[^/.]+)(?:\.git)?$/.exec(await git('remote', 'get-url', 'origin'))
  if (!match) throw new Error('origin is not a GitHub remote.')
  return match[1]
}

async function listTags(repo) {
  const refs = await git('ls-remote', '--tags', 'origin', 'refs/tags/v*')
  const tags = refs.split('\n').map((line) => line.split('\t')[1]?.replace('refs/tags/', '').replace(/\^\{\}$/, '')).filter(Boolean)
  try {
    const drafts = JSON.parse(await gh('release', 'list', '-R', repo, '--limit', '1000', '--json', 'tagName'))
    tags.push(...drafts.map((release) => release.tagName))
  } catch (error) {
    if (!args['dry-run']) throw error
    say(`could not list releases (${error.message.split('\n')[0]}); using tags only`)
  }
  return [...new Set(tags)]
}

async function makePlan(repo) {
  const lane = args.lane
  if (lane !== 'beta' && lane !== 'release') throw new Error('--lane must be beta or release')
  if (args.sha && !/^[0-9a-f]{40}$/.test(args.sha)) throw new Error('--sha must be 40 lowercase hex characters')
  await git('fetch', '--quiet', '--tags', 'origin', 'main')
  const tags = await listTags(repo)
  let base
  let sha
  let promotedFrom = null
  if (lane === 'beta') {
    if (args.from) throw new Error('--from is for --lane release')
    base = args.version ?? nextVersion(tags)
    if (!/^\d+\.\d+\.\d+$/.test(base)) throw new Error(`--version must look like 0.0.1, not "${base}"`)
    if (tags.includes(`v${base}-beta`)) throw new Error(`A beta of ${base} already exists (v${base}-beta). Pass a newer --version, or leave it out.`)
    sha = args.sha ?? (args['dry-run'] ? await git('rev-parse', 'HEAD') : await git('rev-parse', 'origin/main'))
  } else {
    if (args.sha || args.version) throw new Error('--lane release rebuilds the commit of --from; it takes no --sha or --version')
    if (!args.from || !isBetaTag(args.from)) throw new Error('--lane release needs --from v<x.y.z>-beta')
    promotedFrom = args.from
    if (!tags.includes(promotedFrom)) throw new Error(`${promotedFrom} is not a tag of ${repo}. Cut that beta first, or pass a beta that exists.`)
    base = args.from.slice(1, -'-beta'.length)
    if (tags.includes(`v${base}`)) throw new Error(`Release v${base} already exists. Delete it on GitHub first if it must be redone.`)
    sha = await git('rev-parse', `${promotedFrom}^{commit}`)
  }
  sha = await git('rev-parse', '--verify', `${sha}^{commit}`)
  const onMain = await git('merge-base', '--is-ancestor', sha, 'origin/main').then(() => true, () => false)
  if (!onMain) {
    if (!args['dry-run']) throw new Error(`${sha} is not on origin/main, so it cannot be released.`)
    say(`dry run: building ${sha.slice(0, 12)}, which is not on origin/main`)
  }
  const version = lane === 'beta' ? `${base}-beta` : base
  const earlier = (tag) => (lane === 'release' ? isStableTag(tag) : parseTag(tag) !== null) && versionOrder(tag.slice(1)) < versionOrder(version)
  const previous = tags.filter(earlier).sort((a, b) => versionOrder(a.slice(1)).localeCompare(versionOrder(b.slice(1)))).pop() ?? null
  const range = previous && (await git('merge-base', '--is-ancestor', previous, sha).then(() => true, () => false)) ? `${previous}..${sha}` : sha
  const titles = (await git('log', '--no-merges', '--max-count=60', '--format=- %s (%h)', range)).split('\n').filter(Boolean)
  return { lane, version, tag: `v${version}`, sha, promotedFrom, previous, titles }
}

function makeNotes(plan, names) {
  const install = `Install: run ${names.setup} on Windows, open ${names.dmg} on macOS, or install ${names.deb} or run ${names.appimage} on Linux.`
  const lead = plan.lane === 'beta'
    ? `Beta of ${plan.version.replace('-beta', '')}. Try it, then promote it with \`node scripts/release.mjs --lane release --from ${plan.tag}\`.`
    : `Promoted from ${plan.promotedFrom}: the same commit, rebuilt at ${plan.version}.`
  return `${[lead, '', install, '', `Commit: ${plan.sha}`, '', plan.previous ? `Changes since ${plan.previous}` : 'Changes', ...plan.titles].join('\n')}\n`
}

function stampVersion(dir, version) {
  const toml = join(dir, 'Cargo.toml')
  const text = readFileSync(toml, 'utf8')
  const stamped = text.replace(/(\[workspace\.package\][^[]*?\nversion = ")0\.0\.0-dev(")/, `$1${version}$2`)
  if (stamped === text) throw new Error('Cargo.toml has no [workspace.package] version = "0.0.0-dev" to stamp.')
  writeFileSync(toml, stamped)
  const lock = join(dir, 'Cargo.lock')
  const lockText = readFileSync(lock, 'utf8')
  const lockStamped = lockText.replace(/(name = "xfer[\w-]*"\nversion = ")0\.0\.0-dev(")/g, `$1${version}$2`)
  if (lockStamped.includes('0.0.0-dev')) throw new Error('Cargo.lock still holds 0.0.0-dev after stamping.')
  writeFileSync(lock, lockStamped)
}

async function exportSource(plan, work) {
  const src = join(work, 'src')
  rmSync(work, { recursive: true, force: true })
  mkdirSync(src, { recursive: true })
  const archive = join(work, 'export.tar')
  await run('git', ['archive', '--format=tar', '-o', archive, plan.sha], { cwd: root })
  await run(TAR, ['-xf', archive, '-C', src])
  rmSync(archive)
  stampVersion(src, plan.version)
  const tarFile = join(work, 'src.tar')
  await run(TAR, ['-cf', tarFile, '-C', src, '.'])
  return { src, tarFile }
}

async function signForUpdater(file, keyFile, pubkey) {
  await run('cargo', ['tauri', 'signer', 'sign', '-f', keyFile, '-p', '', file])
  const signature = readFileSync(`${file}.sig`, 'utf8').trim()
  verifyMinisign(readFileSync(file), signature, pubkey)
  return signature
}

async function assertUpdaterKey(keyFile, pubkey, work) {
  if (!existsSync(keyFile)) throw new Error(`The updater key ${keyFile} does not exist (docs/release.md).`)
  const probe = join(work, 'key-probe.txt')
  writeFileSync(probe, 'probe')
  try {
    await signForUpdater(probe, keyFile, pubkey)
  } catch (error) {
    throw new Error(`${keyFile} is not the key of the public key in app/tauri.conf.json (${error.message.split('\n')[0]}), so no installed xfer would accept this update.`)
  } finally {
    rmSync(probe, { force: true })
    rmSync(`${probe}.sig`, { force: true })
  }
}

async function verifyWindowsPayload(setup, linux, version, work) {
  const home = await remoteHome(linux.ssh, linux.shell)
  const dir = `${expandHome(linux.scratch, home)}/payload-${version}`
  await putFile(linux.ssh, setup, `${dir}/setup.exe`)
  const local = join(work, 'payload')
  mkdirSync(local, { recursive: true })
  const rows = []
  try {
    await remote(linux.ssh, linux.shell, `cd '${dir}' && 7z x -y -ox setup.exe >/dev/null`)
    for (const name of ['xfer-app.exe', 'xfer.exe', 'xfer_shell.dll', 'uninstall.exe']) {
      await download(linux.ssh, `${dir}/x/${name}`, join(local, name))
      rows.push(`setup payload ${name} signed by ${await assertSigned(join(local, name))}`)
    }
  } finally {
    await remote(linux.ssh, linux.shell, `rm -rf '${dir}'`).catch(() => {})
  }
  return rows
}

async function updateBetaFeed(repo, plan, manifestPath) {
  let exists = true
  try {
    await gh('release', 'view', FEED_TAG, '-R', repo)
  } catch {
    exists = false
  }
  if (!exists) {
    await gh('release', 'create', FEED_TAG, manifestPath, '-R', repo, '--prerelease', '--latest=false', '--target', plan.sha, '--title', 'xfer beta update feed', '--notes', 'The Beta track of the xfer app reads latest.json from this release. It names the newest beta or release. There is nothing to install from here.')
    return 'created'
  }
  const current = JSON.parse(await gh('release', 'download', FEED_TAG, '-R', repo, '-p', 'latest.json', '-O', '-'))
  if (versionOrder(plan.version) <= versionOrder(current.version)) return `kept ${current.version}`
  await gh('release', 'upload', FEED_TAG, manifestPath, '-R', repo, '--clobber')
  return 'replaced'
}

async function assertReleaseFeed(repo, version) {
  let named = 'nothing'
  for (let attempt = 0; attempt < 6; attempt++) {
    try {
      const response = await fetch(`https://github.com/${repo}/releases/latest/download/latest.json`)
      if (response.ok) {
        named = (await response.json()).version
        if (named === version) return
      }
    } catch {}
    await new Promise((done) => setTimeout(done, 5000))
  }
  throw new Error(`The release feed of ${repo} names ${named}, not ${version}.`)
}

async function waitForDraft(repo, tag, names) {
  const [owner, name] = repo.split('/')
  const query = 'query($owner:String!,$name:String!){repository(owner:$owner,name:$name){releases(first:30,orderBy:{field:CREATED_AT,direction:DESC}){nodes{tagName isDraft databaseId releaseAssets(first:30){nodes{name}}}}}}'
  for (let attempt = 0; attempt < 12; attempt++) {
    const found = JSON.parse(await gh('api', 'graphql', '-f', `owner=${owner}`, '-f', `name=${name}`, '-f', `query=${query}`))
    const draft = found.data.repository.releases.nodes.find((node) => node.tagName === tag && node.isDraft)
    if (draft) {
      const present = draft.releaseAssets.nodes.map((asset) => asset.name)
      const missing = names.filter((asset) => !present.includes(asset))
      if (missing.length) throw new Error(`The draft ${tag} is missing ${missing.join(', ')}; it stays a draft for inspection.`)
      return draft.databaseId
    }
    await new Promise((done) => setTimeout(done, 10_000))
  }
  throw new Error(`The draft ${tag} is not on ${repo} 120 seconds after creating it.`)
}

async function verifyPublished(repo, plan, out, files, pubkey) {
  const back = join(out, 'downloaded')
  rmSync(back, { recursive: true, force: true })
  await gh('release', 'download', plan.tag, '-R', repo, '-D', back)
  const tagSha = (await gh('api', `repos/${repo}/git/ref/tags/${plan.tag}`, '--jq', '.object.sha')).trim()
  if (tagSha !== plan.sha) throw new Error(`Tag ${plan.tag} points at ${tagSha}, not the built commit ${plan.sha}.`)
  for (const line of readFileSync(join(back, 'SHA256SUMS.txt'), 'utf8').trim().split('\n')) {
    const [hash, name] = line.split(/\s+/)
    const got = await sha256File(join(back, name))
    if (got !== hash) throw new Error(`${name} downloaded with SHA-256 ${got}, not ${hash}.`)
  }
  for (const artifact of files.updaterPayloads) {
    verifyMinisign(readFileSync(join(back, artifact)), readFileSync(join(back, `${artifact}.sig`), 'utf8'), pubkey)
  }
  say(`downloaded setup signed by ${await assertSigned(join(back, files.setup))}`)
  if (readFileSync(join(back, 'latest.json'), 'utf8') !== readFileSync(join(out, 'latest.json'), 'utf8')) throw new Error('The downloaded latest.json differs from the one built.')
}

async function publish({ repo, plan, out, files, pubkey }) {
  const assets = readdirSync(out).filter((name) => statSync(join(out, name)).isFile() && !['build.log', 'evidence.txt', 'notes.md'].includes(name) && !name.endsWith('.log')).map((name) => join(out, name))
  const create = ['release', 'create', plan.tag, ...assets, '-R', repo, '--draft', '--target', plan.sha, '--title', `xfer ${plan.version}`, '--notes-file', join(out, 'notes.md')]
  if (plan.lane === 'beta') create.push('--prerelease')
  say(`creating draft ${plan.tag} on ${repo}`)
  await gh(...create)
  const id = await waitForDraft(repo, plan.tag, assets.map((asset) => asset.split(/[\\/]/).pop()))
  say(`publishing ${plan.tag}`)
  await gh('api', '-X', 'PATCH', `repos/${repo}/releases/${id}`, '-F', 'draft=false', '-f', `make_latest=${plan.lane === 'release'}`)
  try {
    await verifyPublished(repo, plan, out, files, pubkey)
  } catch (error) {
    await gh('api', '-X', 'PATCH', `repos/${repo}/releases/${id}`, '-F', 'draft=true')
    throw new Error(`Published ${plan.tag}, but checking it after download failed, so it is a draft again: ${error.message}`)
  }
  say(`beta feed: ${await updateBetaFeed(repo, plan, join(out, 'latest.json'))}`)
  if (plan.lane === 'release') {
    await assertReleaseFeed(repo, plan.version)
  }
  say(`https://github.com/${repo}/releases/tag/${plan.tag}`)
}

async function main() {
  const config = loadConfig()
  const dry = args['dry-run']
  const oses = args.os.split(',').map((name) => name.trim())
  if (oses.some((name) => !ALL_OS.includes(name))) throw new Error(`--os takes ${ALL_OS.join(', ')}`)
  if (!dry && oses.length !== ALL_OS.length) throw new Error('A published release carries all three operating systems; pass --os only with --dry-run.')
  if ((await git('status', '--porcelain')) !== '') throw new Error('The working tree is not clean. Commit or stash first: a release is built from a commit.')
  const repo = await repoSlug()
  if (!dry) await gh('auth', 'status')

  const plan = await makePlan(repo)
  const out = join(config.scratch, plan.version)
  const work = join(config.scratch, 'work', plan.version)
  say(`${plan.lane} ${plan.version} from ${plan.sha.slice(0, 12)}${dry ? ' (dry run)' : ''}`)

  const { src, tarFile } = await exportSource(plan, work)
  rmSync(out, { recursive: true, force: true })
  mkdirSync(join(out, 'logs'), { recursive: true })
  const pubkey = readJson(join(src, 'app', 'tauri.conf.json')).plugins.updater.pubkey
  if (!pubkey) throw new Error('app/tauri.conf.json has no plugins.updater.pubkey, so the app cannot verify an update.')
  await assertUpdaterKey(config.updaterKey, pubkey, work)
  say(`updater key ${keyId(pubkey)} matches the app`)

  const names = {
    setup: `xfer_${plan.version}_x64-setup.exe`,
    dmg: `xfer_${plan.version}_macos.dmg`,
    appTar: `xfer_${plan.version}_macos.app.tar.gz`,
    deb: `xfer_${plan.version}_amd64.deb`,
    appimage: `xfer_${plan.version}_amd64.AppImage`,
  }
  const evidence = []
  const log = (name) => createWriteStream(join(out, 'logs', `${name}.log`))
  const jobs = []
  const remoteBuild = (label, host, script, env, command, artifacts, stream) => {
    const dir = join(work, `fetched-${label}`)
    return buildRemote({ label, host: host.ssh, shell: host.shell, scratch: host.scratch, version: plan.version, tarFile, script, env, command, files: [...artifacts, 'evidence.txt'], out: dir, log: stream, keep: args['keep-work'] })
      .then(() => {
        for (const file of artifacts) copyFileSync(join(dir, file), join(out, file))
        evidence.push([label, readFileSync(join(dir, 'evidence.txt'), 'utf8').trim().split('\n')])
      })
      .finally(() => stream.end())
  }

  if (oses.includes('windows')) {
    assertTempOffC()
    assertToolCacheOffC(config.windows.toolCache, config.windows.allowToolCacheOnC)
    const sign = readSignCommand(config.windows.signCommand)
    await assertAzureLogin()
    const stream = log('windows')
    jobs.push(buildWindows({ src, out, work, version: plan.version, targetDir: config.targetDir ?? join(config.scratch, 'target-windows'), sign, log: stream }).then((result) => evidence.push(['windows', result.evidence])).finally(() => stream.end()))
  }
  if (oses.includes('macos')) {
    const { macos } = config
    if (!macos.ssh) throw new Error('Set macos.ssh in release.local.json (or XFER_MACOS_SSH): the Mac that builds and notarizes.')
    const stream = log('macos')
    const home = await remoteHome(macos.ssh, macos.shell)
    const env = { XFER_APPLE_ENV: expandHome(macos.appleEnv ?? '', home), XFER_APPLE_KEYCHAIN: expandHome(macos.keychain ?? '', home), XFER_APPLE_KEYCHAIN_PASS_FILE: expandHome(macos.keychainPassFile ?? '', home), XFER_BUILD_LOCK: expandHome(macos.buildLock ?? '', home) }
    jobs.push(remoteBuild('macos', macos, 'build-macos.sh', env, '', [names.dmg, names.appTar], stream))
  }
  if (oses.includes('linux')) {
    const { linux } = config
    if (!linux.ssh) throw new Error('Set linux.ssh in release.local.json (or XFER_LINUX_SSH): the Linux build host.')
    const stream = log('linux')
    jobs.push(remoteBuild('linux', linux, 'build-linux.sh', {}, linux.command, [names.deb, names.appimage], stream))
  }

  const settled = await Promise.allSettled(jobs)
  const failed = settled.filter((job) => job.status === 'rejected')
  if (failed.length) {
    for (const job of failed) process.stderr.write(`${job.reason?.stack ?? job.reason}\n`)
    throw new Error(`${failed.length} build(s) failed; the logs are in ${join(out, 'logs')}`)
  }

  if (oses.includes('windows') && config.linux.ssh) evidence.push(['windows payload', await verifyWindowsPayload(join(out, names.setup), config.linux, plan.version, work)])

  say('signing the update payloads with the updater key and verifying every signature')
  const payloads = [oses.includes('windows') && names.setup, oses.includes('macos') && names.appTar, oses.includes('linux') && names.appimage, oses.includes('linux') && names.deb].filter(Boolean)
  const signatures = {}
  for (const name of payloads) signatures[name] = await signForUpdater(join(out, name), config.updaterKey, pubkey)
  const sample = readFileSync(join(out, payloads[0]))
  sample[Math.floor(sample.length / 2)] ^= 1
  let rejected = false
  try {
    verifyMinisign(sample, signatures[payloads[0]], pubkey)
  } catch {
    rejected = true
  }
  if (!rejected) throw new Error('The signature check accepted a changed file; it proves nothing.')
  const verified = payloads.map((name) => `${name}.sig verifies against key ${keyId(pubkey)}`)
  evidence.push(['updater', [...verified, 'a copy of the first payload with one byte changed is rejected']])

  const base = `https://github.com/${repo}/releases/download/${plan.tag}`
  const entry = (name) => ({ signature: signatures[name], url: `${base}/${name}` })
  const platforms = {}
  if (oses.includes('windows')) platforms['windows-x86_64'] = entry(names.setup)
  if (oses.includes('macos')) {
    platforms['darwin-aarch64'] = entry(names.appTar)
    if (config.macos.arch === 'universal') platforms['darwin-x86_64'] = entry(names.appTar)
  }
  if (oses.includes('linux')) {
    platforms['linux-x86_64'] = entry(names.appimage)
    platforms['linux-x86_64-appimage'] = entry(names.appimage)
    platforms['linux-x86_64-deb'] = entry(names.deb)
  }
  const notes = makeNotes(plan, names)
  writeFileSync(join(out, 'notes.md'), notes)
  writeFileSync(join(out, 'latest.json'), buildManifest({ version: plan.version, notes, platforms }))

  const summed = readdirSync(out).filter((name) => statSync(join(out, name)).isFile() && /\.(exe|dmg|deb|AppImage|gz|sig)$/.test(name)).sort()
  const lines = []
  for (const name of summed) lines.push(`${await sha256File(join(out, name))}  ${name}`)
  writeFileSync(join(out, 'SHA256SUMS.txt'), `${lines.join('\n')}\n`)
  writeFileSync(join(out, 'evidence.txt'), `${evidence.map(([os, rows]) => `[${os}]\n${rows.join('\n')}`).join('\n\n')}\n`)

  const files = { setup: names.setup, updaterPayloads: payloads }
  if (!dry) await publish({ repo, plan, out, files, pubkey })
  if (!args['keep-work']) rmSync(work, { recursive: true, force: true })
  say(dry ? `dry run done; nothing was tagged or uploaded. Files are in ${out}` : 'done')
  for (const name of readdirSync(out).filter((file) => statSync(join(out, file)).isFile())) say(`${name}  ${statSync(join(out, name)).size} bytes`)
  say(`latest.json names: ${Object.keys(platforms).join(', ')}`)
}

main().catch((error) => {
  process.stderr.write(`release failed: ${error.message}\n`)
  process.exit(1)
})
