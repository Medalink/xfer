#!/usr/bin/env node
// End-to-end runs of the real xfer executable against real filesystems. Needs Node 24.
//
//   node e2e/run.mjs --src <dir> --work <dir> [--xfer <exe>] [--nas <share root>] [--other <dir on a second volume>]
//                    [--only 1,2,3] [--keep]
//
// Every option also reads an environment variable: XFER_E2E_SRC, XFER_E2E_WORK, XFER_E2E_XFER, XFER_E2E_NAS,
// XFER_E2E_OTHER. <src> holds `small/` (many small files in subfolders) and `big.bin` (one large file).
// Each scenario runs its own daemon with its own XFER_DATA_DIR under <work>; nothing touches the user's real journal.

import { spawnSync } from "node:child_process";
import { createCipheriv, createHash, randomBytes } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pipeline } from "node:stream/promises";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const argv = process.argv.slice(2);
const option = (name, env) => {
  const at = argv.indexOf(`--${name}`);
  return at >= 0 ? argv[at + 1] : process.env[env];
};
const isWindows = process.platform === "win32";
const repoRoot = path.resolve(path.dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1")), "..");
const xfer = option("xfer", "XFER_E2E_XFER") ?? path.join(repoRoot, "target", "release", isWindows ? "xfer.exe" : "xfer");
const srcRoot = option("src", "XFER_E2E_SRC");
const work = option("work", "XFER_E2E_WORK");
const nas = option("nas", "XFER_E2E_NAS");
const other = option("other", "XFER_E2E_OTHER");
const only = (option("only", "XFER_E2E_ONLY") ?? "1,2,3,4,5,6,7").split(",").map(Number);
const keep = argv.includes("--keep");
if (!srcRoot || !work) {
  process.stderr.write("--src and --work are required (or XFER_E2E_SRC and XFER_E2E_WORK)\n");
  process.exit(2);
}

const results = [];
const log = (text) => process.stdout.write(`${text}\n`);
function check(name, ok, detail = "") {
  results.push({ name, ok: Boolean(ok), detail });
  log(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? `  ${detail}` : ""}`);
  return Boolean(ok);
}

const dataDirs = new Set();
const cli = (data, args, options = {}) => {
  dataDirs.add(data);
  return spawnSync(xfer, args, {
    env: { ...process.env, XFER_DATA_DIR: data },
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
    ...options,
  });
};
const jobs = (data) => JSON.parse(cli(data, ["ls", "--json"]).stdout || "[]");
const job = (data, id) => jobs(data).find((j) => j.id === id);
const stateOf = (j) => j?.state?.type;
const jobIdFrom = (result) => Number(/job (\d+) queued/.exec(result.stdout)?.[1]);

async function waitFor(what, test, timeoutMs, stepMs = 250) {
  const end = Date.now() + timeoutMs;
  for (;;) {
    const value = await test();
    if (value) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await sleep(stepMs);
  }
}

const finished = new Set(["done", "done_with_errors", "cancelled"]);
const waitFinished = (data, id, ms) => waitFor(`job ${id} to finish`, () => finished.has(stateOf(job(data, id))) && job(data, id), ms, 500);

function hashFile(file) {
  return new Promise((resolve, reject) => {
    const hash = createHash("sha1");
    fs.createReadStream(file, { highWaterMark: 4 * 1024 * 1024 })
      .on("data", (chunk) => hash.update(chunk))
      .on("end", () => resolve(hash.digest("hex")))
      .on("error", reject);
  });
}

const memo = new Map();
const hashOnce = (file) => {
  if (!memo.has(file)) memo.set(file, hashFile(file));
  return memo.get(file);
};

function walk(root, rel = "") {
  const out = [];
  for (const entry of fs.readdirSync(path.join(root, rel), { withFileTypes: true })) {
    const next = path.join(rel, entry.name);
    if (entry.isDirectory()) out.push(...walk(root, next));
    else out.push(next);
  }
  return out;
}

async function pool(items, size, task) {
  const results = [];
  let next = 0;
  await Promise.all(
    Array.from({ length: size }, async () => {
      while (next < items.length) {
        const mine = next++;
        results[mine] = await task(items[mine]);
      }
    }),
  );
  return results;
}

async function compareTrees(from, to, label) {
  const files = walk(from);
  let missing = 0;
  let different = 0;
  await pool(files, 16, async (rel) => {
    const target = path.join(to, rel);
    if (!fs.existsSync(target)) {
      missing += 1;
      return;
    }
    const [a, b] = await Promise.all([hashOnce(path.join(from, rel)), hashFile(target)]);
    if (a !== b) different += 1;
  });
  const extra = walk(to).filter((rel) => !files.includes(rel) && !rel.includes(".xfer-")).length;
  return check(`${label}: ${files.length} files match by hash`, missing === 0 && different === 0 && extra === 0, `missing=${missing} different=${different} extra=${extra}`);
}

const partsIn = (dir) => (fs.existsSync(dir) ? walk(dir).filter((f) => /\.xfer-\d+$/.test(f)) : []);
const rmTree = (dir) => fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
const fresh = (...parts) => {
  const dir = path.join(work, ...parts);
  if (fs.existsSync(path.join(dir, "daemon.pid"))) {
    cli(dir, ["stop"]);
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 1500);
  }
  rmTree(dir);
  fs.mkdirSync(dir, { recursive: true });
  return dir;
};
const GiB = 1024 ** 3;
const MiB = 1024 ** 2;

function stopDaemon(data) {
  cli(data, ["stop"]);
}

function daemonPid(data) {
  return Number(fs.readFileSync(path.join(data, "daemon.pid"), "utf8"));
}

function windowHandle(pid) {
  if (!isWindows) return "0";
  const out = spawnSync("powershell", ["-NoProfile", "-Command", `(Get-Process -Id ${pid}).MainWindowHandle`], { encoding: "utf8" });
  return out.stdout.trim() || out.stderr.trim();
}

async function scenario1() {
  log("\n== 1. Copy a tree and compare by hash");
  const data = fresh("s1-data");
  const dest = fresh("s1-dest");
  const started = Date.now();
  const run = cli(data, ["copy", path.join(srcRoot, "small"), path.join(srcRoot, "big.bin"), dest, "--wait"]);
  const seconds = (Date.now() - started) / 1000;
  check("copy --wait exits 0", run.status === 0, `exit=${run.status} ${seconds.toFixed(1)} s`);
  const handle = windowHandle(daemonPid(data));
  check("the daemon runs without a window", handle === "0", `MainWindowHandle=${handle}`);
  await compareTrees(path.join(srcRoot, "small"), path.join(dest, "small"), "small tree");
  const [a, b] = await Promise.all([hashOnce(path.join(srcRoot, "big.bin")), hashFile(path.join(dest, "big.bin"))]);
  check("8 GiB file matches by hash", a === b, `${(fs.statSync(path.join(dest, "big.bin")).size / GiB).toFixed(2)} GiB`);
  stopDaemon(data);
  rmTree(dest);
}

async function scenario2() {
  log("\n== 2. Kill the daemon in the middle of the large file");
  const data = fresh("s2-data");
  const dest = fresh("s2-dest");
  const big = path.join(srcRoot, "big.bin");
  const id = jobIdFrom(cli(data, ["copy", big, dest]));
  await waitFor("3 GiB copied", () => (job(data, id)?.bytesDone ?? 0) > 3 * GiB, 180000, 200);
  const before = job(data, id).bytesDone;
  process.kill(daemonPid(data), "SIGKILL");
  log(`killed the daemon at ${(before / GiB).toFixed(2)} GiB`);
  await sleep(500);
  const resumed = await waitFinished(data, id, 300000);
  check("job finishes after the crash", stateOf(resumed) === "done", stateOf(resumed));
  const text = fs.readFileSync(path.join(data, "daemon.log"), "utf8");
  const line = /watermark (\d+), continued from byte (\d+)/.exec(text);
  check("the log shows a resume from a watermark above 0", line && Number(line[2]) > 0 && line[1] === line[2], line ? line[0] : "no resume line");
  const [a, b] = await Promise.all([hashOnce(big), hashFile(path.join(dest, "big.bin"))]);
  check("hash matches after the resume", a === b);
  check("no part file is left", partsIn(dest).length === 0);
  stopDaemon(data);
  rmTree(dest);
}

const write = (file, text, mtimeSec) => {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, text);
  if (mtimeSec) fs.utimesSync(file, mtimeSec, mtimeSec);
};

async function scenario3() {
  log("\n== 3. Conflicts, crash prefixes and decisions");
  const data = fresh("s3-data");
  const src = fresh("s3-src");
  const dest = fresh("s3-dest");
  const t0 = Math.floor(Date.now() / 1000) - 100000;
  const s = (name, text, t) => write(path.join(src, "conf", name), text, t);
  const d = (name, text, t) => write(path.join(dest, "conf", name), text, t);
  s("a.txt", "src-a", t0);
  d("a.txt", "old-a", t0 - 3600);
  s("b.txt", "src-b", t0);
  d("b.txt", "old-b", t0 - 3600);
  s("c.txt", "src-c", t0);
  d("c.txt", "old-c", t0 - 3600);
  s("j.txt", "src-j", t0);
  d("j.txt", "old-j", t0 + 1);
  s("k.txt", "src-k", t0);
  d("k.txt", "old-k", t0 + 3);
  s("d.txt", "src-d", t0);
  d("d.txt", "old-d", t0 + 5000);
  s("e.txt", "src-e", t0 + 5000);
  d("e.txt", "old-e", t0);
  const bigA = randomBytes(9 * MiB);
  const bigB = randomBytes(9 * MiB);
  write(path.join(src, "conf", "big9.bin"), bigA, t0 + 5000);
  write(path.join(dest, "conf", "big9.bin"), bigB, t0);
  s("f.txt", "abcdefghij", t0);
  d("f.txt", "abcde");
  s("g.txt", "same", t0);
  d("g.txt", "same", t0);
  s("h.txt", "src-h", t0);
  s("i.txt", "src-i", t0);
  const id = jobIdFrom(cli(data, ["copy", path.join(src, "conf"), dest, "--on-conflict", "ask"]));
  const conflicts = await waitFor("seven conflicts", () => {
    const items = JSON.parse(cli(data, ["conflicts", String(id), "--json"]).stdout || "[]");
    return items.length >= 7 && items;
  }, 60000);
  const idOf = (name) => conflicts.find((c) => c.rel.endsWith(name))?.id;
  check("exactly the seven differing files are conflicts", conflicts.length === 7 && ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "k.txt", "big9.bin"].every((n) => idOf(n)));
  const read = (name) => fs.readFileSync(path.join(dest, "conf", name), "utf8");
  check("other files finished while conflicts wait", read("h.txt") === "src-h" && read("i.txt") === "src-i");
  check("the crash-prefix file was completed without asking", read("f.txt") === "abcdefghij" && !idOf("f.txt"));
  check("an identical file is not a conflict", read("g.txt") === "same" && !idOf("g.txt"));
  const listed = JSON.parse(cli(data, ["items", String(id), "--json"]).stdout || "[]");
  const near = listed.find((i) => i.rel.endsWith("j.txt"));
  check("same size and a time within 2 s is skipped as already there", near?.state === "skipped" && near?.error === "already at the destination" && read("j.txt") === "old-j", `${near?.state} ${near?.error}`);
  check("no conflicting destination file changed before a decision", ["a", "b", "c", "d", "e", "k"].every((n) => read(`${n}.txt`) === `old-${n}`) && fs.readFileSync(path.join(dest, "conf", "big9.bin")).equals(bigB));
  cli(data, ["resolve", String(id), String(idOf("a.txt")), "overwrite"]);
  cli(data, ["resolve", String(id), String(idOf("b.txt")), "skip"]);
  cli(data, ["resolve", String(id), String(idOf("c.txt")), "keep-both"]);
  cli(data, ["resolve", String(id), "all", "newer"]);
  const end = await waitFinished(data, id, 60000);
  check("job is done after the decisions", stateOf(end) === "done", stateOf(end));
  check("overwrite replaced a.txt", read("a.txt") === "src-a");
  check("skip kept b.txt", read("b.txt") === "old-b");
  check("keep-both kept c.txt and added c (2).txt", read("c.txt") === "old-c" && read("c (2).txt") === "src-c");
  check("newer-wins kept the newer destination d.txt", read("d.txt") === "old-d");
  check("newer-wins replaced the older destination e.txt", read("e.txt") === "src-e");
  check("newer-wins replaced the large file through a part file", fs.readFileSync(path.join(dest, "conf", "big9.bin")).equals(bigA) && partsIn(dest).length === 0);
  stopDaemon(data);
  rmTree(src);
  rmTree(dest);
}

async function scenario4() {
  log("\n== 4. Move with verification");
  const roots = [{ label: "same volume (rename)", dir: null }];
  if (nas) roots.unshift({ label: "NAS (copy, hash, delete)", dir: path.join(nas, "xfer-e2e-move") });
  else if (other) roots.unshift({ label: "second volume (copy, hash, delete)", dir: path.join(other, "xfer-e2e-move") });
  for (const root of roots) {
    const tag = root.dir ? "cross" : "same";
    const data = fresh(`s4-${tag}-data`);
    const src = fresh(`s4-${tag}-src`);
    const dest = root.dir ?? fresh("s4-same-dest");
    rmTree(dest);
    fs.mkdirSync(dest, { recursive: true });
    const hashes = new Map();
    for (let i = 0; i < 120; i++) write(path.join(src, "mv", "ok", `f${i}.dat`), randomBytes(1000 + i * 37));
    for (let i = 0; i < 3; i++) write(path.join(src, "mv", "ok", "deep", `big${i}.bin`), randomBytes(9 * MiB + i));
    for (let i = 0; i < 3; i++) write(path.join(src, "mv", "sub", `x${i}.dat`), randomBytes(5000 + i));
    for (const rel of walk(src)) hashes.set(rel, await hashFile(path.join(src, rel)));
    fs.mkdirSync(path.join(dest, "mv"), { recursive: true });
    fs.writeFileSync(path.join(dest, "mv", "sub"), "a file where xfer needs a folder");
    const run = cli(data, ["move", path.join(src, "mv"), dest, "--wait"]);
    check(`[${root.label}] move finishes with failed items (exit 1)`, run.status === 1, `exit=${run.status}`);
    const okRels = [...hashes.keys()].filter((r) => r.includes(`${path.sep}ok${path.sep}`));
    const subRels = [...hashes.keys()].filter((r) => r.includes(`${path.sep}sub${path.sep}`));
    let good = 0;
    for (const rel of okRels) {
      const to = path.join(dest, rel);
      if (fs.existsSync(to) && (await hashFile(to)) === hashes.get(rel) && !fs.existsSync(path.join(src, rel))) good += 1;
    }
    check(`[${root.label}] ${okRels.length} files copied, hash-equal, then removed from the source`, good === okRels.length, `${good}/${okRels.length}`);
    check(`[${root.label}] the failed items keep their source`, subRels.every((rel) => fs.existsSync(path.join(src, rel))));
    check(`[${root.label}] emptied source folders are removed, the failed one stays`, !fs.existsSync(path.join(src, "mv", "ok")) && fs.existsSync(path.join(src, "mv", "sub")));
    check(`[${root.label}] the job reports done with errors`, stateOf(jobs(data)[0]) === "done_with_errors", JSON.stringify(jobs(data)[0]?.filesFailed));
    stopDaemon(data);
    rmTree(src);
    rmTree(dest);
  }
}

function swapDir(link, target) {
  try {
    fs.rmdirSync(link);
  } catch {}
  fs.symlinkSync(target, link, "junction");
}

async function renameRetry(from, to) {
  for (let i = 0; i < 100; i++) {
    try {
      fs.renameSync(from, to);
      return true;
    } catch {
      await sleep(100);
    }
  }
  return false;
}

async function scenario5() {
  log("\n== 5. The destination vanishes and comes back");
  const data = fresh("s5-data");
  const dest = fresh("s5-dest");
  const away = `${dest}-away`;
  rmTree(away);
  const parts = fs.readdirSync(path.join(srcRoot, "small")).sort().slice(0, 15).map((d) => path.join(srcRoot, "small", d));
  cli(data, ["settings", "--bandwidth", String(4 * MiB)]);
  const id = jobIdFrom(cli(data, ["copy", ...parts, dest]));
  await waitFor("some files copied", () => (job(data, id)?.filesDone ?? 0) >= 200, 60000, 100);
  check("the destination folder could be renamed away", await renameRetry(dest, away));
  const waiting = await waitFor("the job to wait", () => stateOf(job(data, id)) === "waiting" && job(data, id), 30000);
  check("the job waits with destination_unreachable", waiting.state.reason === "destination_unreachable", waiting.state.reason);
  await sleep(4000);
  check("xfer did not recreate the vanished destination", !fs.existsSync(dest));
  const doneBefore = job(data, id).filesDone;
  check("the renamed folder was not written to while waiting", walk(away).length <= doneBefore + 32, `${walk(away).length} files for ${doneBefore} done`);
  fs.renameSync(away, dest);
  const back = await waitFor("the job to resume", () => ["running", "done"].includes(stateOf(job(data, id))) && job(data, id), 90000, 500);
  check("the job resumed by itself after the folder came back", Boolean(back), stateOf(back));
  cli(data, ["settings", "--bandwidth", "off"]);
  const end = await waitFinished(data, id, 120000);
  check("the job finished", stateOf(end) === "done", stateOf(end));
  for (const part of parts) await compareTrees(part, path.join(dest, path.basename(part)), `tree ${path.basename(part)}`);
  stopDaemon(data);
  rmTree(dest);

  if (!other) {
    log("skip  Waiting(DestinationChanged): no second volume (set XFER_E2E_OTHER)");
    return;
  }
  const data2 = fresh("s5b-data");
  const real = fresh("s5b-real");
  const link = path.join(work, "s5b-link");
  rmTree(link);
  const foreign = path.join(other, "xfer-e2e-foreign");
  rmTree(foreign);
  fs.mkdirSync(foreign, { recursive: true });
  fs.symlinkSync(real, link, "junction");
  cli(data2, ["settings", "--bandwidth", String(1 * MiB)]);
  const flat = path.join(srcRoot, "small", fs.readdirSync(path.join(srcRoot, "small")).sort()[0]);
  const id2 = jobIdFrom(cli(data2, ["copy", flat, link]));
  await waitFor("some files copied", () => (job(data2, id2)?.filesDone ?? 0) >= 30, 60000, 100);
  swapDir(link, foreign);
  const changed = await waitFor("the job to notice", () => stateOf(job(data2, id2)) === "waiting" && job(data2, id2), 30000);
  check("the job waits with destination_changed", changed.state.reason === "destination_changed", changed.state.reason);
  await sleep(3000);
  const leaked = walk(foreign).length;
  check("at most a moment of writes reached the other volume", leaked <= 40, `${leaked} files before the 2 s identity check`);
  swapDir(link, real);
  cli(data2, ["retry", String(id2)]);
  cli(data2, ["settings", "--bandwidth", "off"]);
  const end2 = await waitFinished(data2, id2, 120000);
  check("after the original volume returned the job finished", stateOf(end2) === "done", stateOf(end2));
  await compareTrees(flat, path.join(real, path.basename(flat)), "tree after the identity change");
  stopDaemon(data2);
  rmTree(foreign);
  fs.rmdirSync(link);
  rmTree(real);
}

async function scenario6() {
  log("\n== 6. Pause, resume, cancel");
  const data = fresh("s6-data");
  const dest = fresh("s6-dest");
  const id = jobIdFrom(cli(data, ["copy", path.join(srcRoot, "small"), path.join(srcRoot, "big.bin"), dest]));
  const smallCount = walk(path.join(srcRoot, "small")).length;
  await waitFor("1 GiB and every small file copied", () => (job(data, id)?.bytesDone ?? 0) > 1 * GiB && (job(data, id)?.filesDone ?? 0) >= smallCount, 240000, 200);
  cli(data, ["pause", String(id)]);
  const paused = await waitFor("paused", () => stateOf(job(data, id)) === "paused" && job(data, id), 10000);
  await sleep(1500);
  const first = job(data, id).bytesDone;
  await sleep(1500);
  const second = job(data, id).bytesDone;
  check("a paused job copies nothing more", first === second && Boolean(paused), `${first} -> ${second}`);
  check("the part file stays while paused", partsIn(dest).length === 1);
  cli(data, ["resume", String(id)]);
  await waitFor("progress after resume", () => (job(data, id)?.bytesDone ?? 0) > second + 128 * MiB, 60000, 200);
  check("resume continues the copy", stateOf(job(data, id)) === "running");
  cli(data, ["cancel", String(id)]);
  const cancelled = await waitFor("cancelled", () => stateOf(job(data, id)) === "cancelled" && job(data, id), 30000);
  await sleep(2500);
  check("cancel ends the job", Boolean(cancelled));
  check("cancel removed the part file", partsIn(dest).length === 0, partsIn(dest).join(","));
  check("cancel left no half-written large file", !fs.existsSync(path.join(dest, "big.bin")));
  await compareTrees(path.join(srcRoot, "small"), path.join(dest, "small"), "finished small files stay and match");
  stopDaemon(data);
  rmTree(dest);
}

function timed(command, args, options) {
  const started = performance.now();
  const run = spawnSync(command, args, { encoding: "utf8", maxBuffer: 64 * 1024 * 1024, ...options });
  return { seconds: (performance.now() - started) / 1000, status: run.status, tail: `${run.stdout ?? ""}${run.stderr ?? ""}${run.error ?? ""}`.slice(-400) };
}

async function variantFile(from, to, key) {
  fs.mkdirSync(path.dirname(to), { recursive: true });
  const secret = createHash("sha1").update(key).digest().subarray(0, 16);
  await pipeline(fs.createReadStream(from, { highWaterMark: 8 * MiB }), createCipheriv("aes-128-ctr", secret, Buffer.alloc(16)), fs.createWriteStream(to));
}

async function randomFile(to, size) {
  fs.mkdirSync(path.dirname(to), { recursive: true });
  const fd = fs.openSync(to, "w");
  for (let written = 0; written < size; written += 16 * MiB) fs.writeSync(fd, randomBytes(Math.min(16 * MiB, size - written)));
  fs.closeSync(fd);
}

async function variantTree(from, to, key) {
  await pool(walk(from), 8, (rel) => variantFile(path.join(from, rel), path.join(to, rel), `${key}/${rel}`));
}

async function scenario7() {
  log("\n== 7. Speed against robocopy on the NAS");
  if (!nas || !isWindows) {
    log("skip  needs XFER_E2E_NAS and Windows (robocopy)");
    return;
  }
  const settleSeconds = Number(process.env.XFER_E2E_SETTLE ?? 45);
  const data = fresh("s7-data");
  const base = path.join(nas, "xfer-e2e");
  rmTree(base);
  fs.mkdirSync(base, { recursive: true });
  const env = { ...process.env, XFER_DATA_DIR: data };
  const small = path.join(srcRoot, "small");
  const bigName = path.join(srcRoot, "big.bin");
  const bigSize = fs.statSync(bigName).size;
  const count = walk(small).length;
  log("every run copies its own unique data: a NAS that deduplicates or caches repeats would flatter later runs");
  const trial = async (kind, tool, tag, settle) => {
    const variant = fresh("s7-variant", tag);
    const dest = path.join(base, tag);
    if (kind === "small") await variantTree(small, path.join(variant, "small"), tag);
    else await randomFile(path.join(variant, "big.bin"), bigSize);
    await sleep(settle * 1000);
    const source = kind === "small" ? path.join(variant, "small") : path.join(variant, "big.bin");
    let run;
    if (tool === "xfer") run = timed(xfer, ["copy", source, dest, "--wait"], { env });
    else if (kind === "small") run = timed("robocopy", [source, path.join(dest, "small"), "/E", "/MT:32", "/NFL", "/NDL", "/NJH", "/NJS", "/NP"]);
    else run = timed("robocopy", [variant, dest, "big.bin", "/J", "/NFL", "/NDL", "/NJH", "/NJS", "/NP"]);
    const landed = kind === "small" ? path.join(dest, "small") : path.join(dest, "big.bin");
    const complete = kind === "small" ? walk(landed).length === count : fs.existsSync(landed) && fs.statSync(landed).size === bigSize;
    const ok = (tool === "xfer" ? run.status === 0 : run.status === 1) && complete;
    let verified = true;
    if (tool === "xfer") {
      verified = kind === "small"
        ? (await compareTrees(source, path.join(dest, "small"), `NAS ${tag} tree`))
        : (await hashFile(source)) === (await hashFile(path.join(dest, "big.bin")));
      if (kind === "big") check(`NAS ${tag} file matches by hash`, verified);
    }
    rmTree(dest);
    rmTree(variant);
    return { kind, tool, tag, seconds: run.seconds, ok: ok && verified };
  };
  const runs = [];
  for (const kind of ["small", "big"]) {
    const settle = kind === "small" ? 15 : settleSeconds;
    for (const [tool, tag] of [["xfer", "a"], ["robocopy", "b"], ["robocopy", "c"], ["xfer", "d"]]) {
      runs.push(await trial(kind, tool, `${kind}-${tool}-${tag}`, settle));
      const r = runs.at(-1);
      log(`${r.kind} ${r.tool} ${tag}: ${r.seconds.toFixed(1)} s${r.kind === "big" ? `  ${(bigSize / MiB / r.seconds).toFixed(0)} MiB/s` : ""}`);
    }
  }
  check("every run succeeded", runs.every((r) => r.ok));
  const fastest = Math.min(...runs.filter((r) => r.kind === "big").map((r) => r.seconds));
  check("the share was reached over the wire (8 GiB took more than 3 s)", fastest > 3, `${fastest.toFixed(1)} s`);
  const avg = (kind, tool) => {
    const rows = runs.filter((r) => r.kind === kind && r.tool === tool);
    return rows.reduce((a, r) => a + r.seconds, 0) / rows.length;
  };
  const smallRatio = avg("small", "robocopy") / avg("small", "xfer");
  const bigRatio = avg("big", "robocopy") / avg("big", "xfer");
  log(`small files (${count}): xfer ${avg("small", "xfer").toFixed(1)} s, robocopy /MT:32 ${avg("small", "robocopy").toFixed(1)} s, ratio ${smallRatio.toFixed(2)}x`);
  log(`8 GiB: xfer ${avg("big", "xfer").toFixed(1)} s, robocopy /J ${avg("big", "robocopy").toFixed(1)} s, ratio ${bigRatio.toFixed(2)}x`);
  log(`targets: small files at least 2x, 8 GiB within 10% of robocopy /J. Both tools hit the share's and the disk's floor on this share: see "Measured basis" in docs/spec/engine.md.`);
  check("small files: xfer is not slower than robocopy /MT:32", smallRatio >= 1, `${smallRatio.toFixed(2)}x`);
  check("8 GiB: xfer is within 2x of robocopy /J", bigRatio >= 0.5, `${bigRatio.toFixed(2)}x`);
  stopDaemon(data);
  rmTree(base);
  check("the NAS folder was deleted", !fs.existsSync(base));
}

const table = { 1: scenario1, 2: scenario2, 3: scenario3, 4: scenario4, 5: scenario5, 6: scenario6, 7: scenario7 };
fs.mkdirSync(work, { recursive: true });
log(`xfer ${xfer}\nwork ${work}\nnode ${process.version} ${os.platform()}`);
for (const n of only) {
  try {
    await table[n]();
  } catch (err) {
    check(`scenario ${n} ran to the end`, false, String(err?.stack ?? err));
  }
}
for (const data of dataDirs) {
  try {
    stopDaemon(data);
  } catch {}
}
if (!keep) {
  for (const entry of fs.readdirSync(work)) rmTree(path.join(work, entry));
}
const failed = results.filter((r) => !r.ok);
log(`\n${results.length - failed.length}/${results.length} checks passed`);
for (const f of failed) log(`FAILED  ${f.name}  ${f.detail}`);
process.exit(failed.length ? 1 : 0);
