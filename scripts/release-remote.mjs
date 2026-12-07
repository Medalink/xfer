import { mkdirSync } from 'node:fs'
import { join } from 'node:path'
import { remoteScript, run, runFromFile, runToFile, say } from './release-lib.mjs'

const SSH = ['-o', 'BatchMode=yes', '-o', 'ConnectTimeout=15', '-o', 'ServerAliveInterval=30']

/** Runs a script on a remote host in its login shell (so tool paths are the ones a login sets up). */
export function remote(host, shell, script, log) {
  return run('ssh', [...SSH, host, shell], { input: script, log })
}

export async function remoteHome(host, shell) {
  return (await remote(host, shell, 'printf %s "$HOME"')).trim()
}

/** `~/x` as an absolute path on the remote host. */
export function expandHome(path, home) {
  return path.startsWith('~/') ? `${home}/${path.slice(2)}` : path
}

export async function upload(host, tarFile, dir) {
  await runFromFile('ssh', [...SSH, host, `rm -rf '${dir}' && mkdir -p '${dir}' && tar -x -C '${dir}'`], tarFile)
}

export async function putFile(host, file, remotePath) {
  const dir = remotePath.slice(0, remotePath.lastIndexOf('/'))
  await runFromFile('ssh', [...SSH, host, `mkdir -p '${dir}' && cat > '${remotePath}'`], file)
}

export async function download(host, remotePath, localFile) {
  await runToFile('ssh', [...SSH, host, `cat '${remotePath}'`], localFile)
}

/**
 * Builds one OS on a remote host: uploads the exported source, runs its build script from that source in a login
 * shell, downloads `files` from the output directory and removes the build tree.
 */
export async function buildRemote({ label, host, shell, scratch, version, tarFile, script, env, command, files, out, log, keep }) {
  const home = await remoteHome(host, shell)
  const base = `${expandHome(scratch, home)}/${version}`
  const src = `${base}/src`
  const remoteOut = `${base}/out`
  say(`${label}: uploading the source to ${base}`)
  await upload(host, tarFile, src)
  await remote(host, shell, `mkdir -p '${remoteOut}' '${base}/tmp'`)
  say(`${label}: building`)
  const body = remoteScript(
    { ...env, XFER_TARGET_DIR: `${base}/target`, XFER_CACHE_DIR: `${expandHome(scratch, home)}/cache`, TMPDIR: `${base}/tmp` },
    `${command} /bin/bash '${src}/scripts/${script}' --src '${src}' --version '${version}' --out '${remoteOut}'`,
  )
  try {
    await remote(host, shell, body, log)
    mkdirSync(out, { recursive: true })
    for (const file of files) await download(host, `${remoteOut}/${file}`, join(out, file))
  } finally {
    if (!keep) await remote(host, shell, `rm -rf '${base}'`).catch(() => {})
  }
}
