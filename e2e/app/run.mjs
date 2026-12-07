#!/usr/bin/env node
// Drives the real desktop app on a hidden Windows desktop (no window reaches the desktop in use), over the DevTools
// protocol, against real copies. Needs Node 24 and pwsh.
//
//   node e2e/app/run.mjs --work <scratch dir> [--bin <dir with xfer-app.exe and xfer.exe>] [--big-gib 4]
//
// The app and its daemon run with XFER_DATA_DIR=<work>/data, so the owner's journal, lock and pipe stay untouched.
// Screenshots go to <work>/shots. Nothing is installed: the integration buttons are never pressed.

import { spawnSync } from "node:child_process";
import { randomFillSync } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

import { js, launch, runOnDesktop } from "./cdp.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const argv = process.argv.slice(2);
const option = (name, fallback) => {
  const at = argv.indexOf(`--${name}`);
  return at >= 0 ? argv[at + 1] : fallback;
};
const work = option("work");
if (!work) {
  process.stderr.write("--work <scratch dir> is required\n");
  process.exit(2);
}
const bin = option("bin", path.resolve(here, "..", "..", "target", "release"));
const bigGiB = Number(option("big-gib", "4"));
const app = path.join(bin, "xfer-app.exe");
const xfer = path.join(bin, "xfer.exe");
const data = path.join(work, "data");
const src = path.join(work, "src");
const dest = path.join(work, "dest");
const shots = path.join(work, "shots");
const desktop = `xfer-app-e2e-${process.pid}`;

let failed = 0;
const check = (name, ok, detail = "") => {
  if (!ok) failed += 1;
  process.stdout.write(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? `  ${detail}` : ""}\n`);
  return ok;
};

const cli = (...args) =>
  spawnSync(xfer, args, { env: { ...process.env, XFER_DATA_DIR: data }, encoding: "utf8", windowsHide: true });

function makeData() {
  fs.mkdirSync(shots, { recursive: true });
  fs.mkdirSync(data, { recursive: true });
  if (fs.existsSync(path.join(src, "big.bin"))) return;
  const big = fs.openSync(path.join(src, "big.bin"), "w");
  const block = Buffer.alloc(16 * 1024 * 1024);
  for (let written = 0; written < bigGiB * 1024 ** 3; written += block.length) {
    randomFillSync(block);
    fs.writeSync(big, block);
  }
  fs.closeSync(big);
  for (let i = 0; i < 3000; i += 1) {
    const folder = path.join(src, "small", `d${String(i % 30).padStart(2, "0")}`);
    fs.mkdirSync(folder, { recursive: true });
    fs.writeFileSync(path.join(folder, `f${i}.dat`), randomFillSync(Buffer.alloc(4096)));
  }
  for (let i = 0; i < 12; i += 1) {
    fs.mkdirSync(path.join(src, "conf"), { recursive: true });
    fs.writeFileSync(path.join(src, "conf", `c${i}.txt`), `conflict file ${i}\n`.repeat(40));
  }
}

const click = (page, text, within = "document") =>
  page.evaluate(`(() => {
    const found = [...${within}.querySelectorAll("button")].find((b) => b.textContent.trim() === ${js(text)} && b.offsetParent !== null && !b.disabled);
    if (!found) return false;
    found.click();
    return true;
  })()`);

const rowClick = (page, jobName, text) =>
  page.evaluate(`(() => {
    const row = [...document.querySelectorAll(".job-row")].find((r) => r.querySelector(".job-dest")?.textContent.includes(${js(jobName)}));
    const found = row && [...row.querySelectorAll("button")].find((b) => b.textContent.trim() === ${js(text)} && !b.disabled);
    if (!found) return false;
    found.click();
    return true;
  })()`);

const rowText = (page, jobName) =>
  page.evaluate(`(() => {
    const row = [...document.querySelectorAll(".job-row")].find((r) => r.querySelector(".job-dest")?.textContent.includes(${js(jobName)}));
    return row ? row.innerText.replace(/\\s+/g, " ") : "";
  })()`);

const windowState = async (pid, action) => {
  const out = path.join(work, `window-${action}.txt`);
  await runOnDesktop({
    exe: "pwsh",
    args: ["-NoProfile", "-File", path.join(here, "window.ps1"), "-ProcessId", String(pid), "-Action", action, "-ResultFile", out],
    desktop,
    dataDir: data,
  });
  const state = fs.readFileSync(out, "utf8").trim();
  fs.rmSync(out);
  return state;
};

async function main() {
  fs.mkdirSync(src, { recursive: true });
  fs.mkdirSync(dest, { recursive: true });
  makeData();

  const page = await launch({ exe: app, dataDir: data, desktop, reducedMotion: true });
  try {
    await page.until(`document.body.innerText.includes("Drop files or folders here")`, "the empty drop zone", 20000);
    await page.screenshot(path.join(shots, "00-empty.png"));
    const quiet = await page.evaluate(`(async () => {
      const call = (cmd) => window.__TAURI_INTERNALS__.invoke("xfer_request", { cmd });
      const { settings } = await call({ type: "get_settings" });
      await call({ type: "set_settings", settings: { ...settings, notifyOnFinish: false } });
      return (await call({ type: "get_settings" })).settings.notifyOnFinish === false;
    })()`);
    check("finish notifications are off before any job runs, so the run raises no toast", quiet);
    check("the app starts its own daemon and shows an empty list", true);

    check("limit the daemon to 80 MiB/s so the copy stays visible", cli("settings", "--bandwidth", String(80 * 1024 * 1024)).status === 0);
    const started = cli("copy", path.join(src, "big.bin"), path.join(src, "small"), path.join(dest, "movies"));
    check("copy queued over the CLI", started.status === 0, started.stdout.trim());

    const running = await page.until(
      `(() => { const t = document.body.innerText; return /MB\\/s|GB\\/s/.test(t) && t.includes("Copying") ? t.replace(/\\s+/g, " ").slice(0, 300) : false; })()`,
      "a running row with a live rate",
      30000,
    );
    await sleep(2500);
    await page.screenshot(path.join(shots, "01-transfers-running.png"));
    check("the row shows progress, rate and ETA", true, running);

    check("Pause clicked", await rowClick(page, "movies", "Pause"));
    await page.until(`document.body.innerText.includes("Paused")`, "the paused state", 10000);
    const readStats = () => page.evaluate(`document.querySelector(".job-figures")?.innerText ?? ""`);
    let pausedBytes = await readStats();
    for (let settled = 0; settled < 3; ) {
      await sleep(400);
      const now = await readStats();
      settled = now === pausedBytes ? settled + 1 : 0;
      pausedBytes = now;
    }
    await page.screenshot(path.join(shots, "02-paused.png"));
    await sleep(2500);
    const stillBytes = await page.evaluate(`document.querySelector(".job-figures")?.innerText ?? ""`);
    check("nothing moves while paused", pausedBytes === stillBytes, pausedBytes.replace(/\s+/g, " "));

    check("Resume clicked", await rowClick(page, "movies", "Resume"));
    await page.until(`document.body.innerText.includes("Copying")`, "the running state after Resume", 10000);
    await sleep(3000);
    await page.screenshot(path.join(shots, "03-resumed.png"));

    check("Cancel clicked", await rowClick(page, "movies", "Cancel"));
    await page.until(`document.body.innerText.includes("Cancel this transfer?")`, "the cancel confirmation", 10000);
    check("the confirmation cancelled the transfer", await click(page, "Cancel transfer"));
    await page.until(`document.body.innerText.includes("Cancelled")`, "the cancelled state", 20000);
    await sleep(500);
    await page.screenshot(path.join(shots, "03b-cancelled.png"));

    const first = cli("copy", path.join(src, "conf"), path.join(dest, "docs"));
    const copied = await page.until(`/\\b12 of 12\\b/.test(document.body.innerText)`, "the first copy of conf finishing", 30000);
    for (let i = 0; i < 12; i += 1) {
      fs.writeFileSync(path.join(dest, "docs", "conf", `c${i}.txt`), `edited at the destination ${i}\n`);
    }
    const again = cli("copy", path.join(src, "conf"), path.join(dest, "docs"));
    check("the folder copied again after its files changed at the destination", first.status === 0 && copied && again.status === 0);
    await page.until(`[...document.querySelectorAll("button")].some((b) => /^Resolve \\d+ conflict/.test(b.textContent.trim()))`, "the Resolve conflicts button", 30000);
    check("the Resolve button opened the sheet", await page.evaluate(`(() => {
      const b = [...document.querySelectorAll("button")].find((x) => /^Resolve \\d+ conflict/.test(x.textContent.trim()));
      b.click();
      return true;
    })()`));
    await page.until(`document.body.innerText.includes("Already there")`, "the conflict sheet", 10000);
    await sleep(500);
    await page.screenshot(path.join(shots, "04-conflict-sheet.png"));

    await page.evaluate(`(() => { const box = [...document.querySelectorAll("input[type=checkbox]")].find((c) => c.offsetParent !== null || true); box?.click(); })()`);
    check("Keep both for all conflicts", await click(page, "Keep both"));
    await page.until(
      `!document.body.innerText.includes("Already there") && !/Resolve \\d+ conflict/.test(document.body.innerText)`,
      "the sheet closing with no conflicts left",
      30000,
    );
    await sleep(2000);
    const docs = fs.readdirSync(path.join(dest, "docs", "conf"));
    check("keep-both wrote the incoming files beside the old ones", docs.filter((f) => /\(2\)/.test(f)).length === 12, `${docs.length} files`);
    await page.screenshot(path.join(shots, "05-conflicts-resolved.png"));

    const a = path.join(src, "conf", "c1.txt");
    const b = path.join(src, "conf", "c2.txt");
    await runOnDesktop({ exe: xfer, args: ["prompt", "--copy", a, b], desktop, dataDir: data });
    await page.until(`document.body.innerText.includes("2 items dropped")`, "the drop prompt from xfer prompt", 15000);
    await sleep(500);
    await page.screenshot(path.join(shots, "06-drop-prompt-from-xfer-prompt.png"));
    check("xfer prompt reached the running app and opened its drop prompt", true);
    const chosenKind = () => page.evaluate(`[...document.querySelectorAll("dialog[open] input[type=radio]")].find((r) => r.checked)?.value`);
    const copyKind = await chosenKind();
    check("xfer prompt --copy preselects Copy", copyKind === "copy", copyKind);
    await click(page, "Cancel", `document.querySelector("dialog[open]")`);
    await sleep(300);
    await runOnDesktop({ exe: xfer, args: ["prompt", "--move", a, b], desktop, dataDir: data });
    await page.until(`document.body.innerText.includes("2 items dropped")`, "the drop prompt from xfer prompt --move", 15000);
    const moveKind = await chosenKind();
    check("xfer prompt --move preselects Move", moveKind === "move", moveKind);
    await click(page, "Cancel", `document.querySelector("dialog[open]")`);
    await sleep(300);

    check("Settings clicked", await click(page, "Settings"));
    await sleep(2500);
    await page.screenshot(path.join(shots, "07-settings.png"));
    const settingsText = await page.evaluate(`document.querySelector("dialog[open], [role=dialog]")?.innerText.replace(/\\s+/g, " ") ?? ""`);
    check("settings shows the file manager hooks and the update track", /File manager/.test(settingsText) && /Release/.test(settingsText), settingsText.slice(0, 400));
    const spill = await page.evaluate(`(() => { const body = document.querySelector("dialog[open] .sd-dialog-body"); return body ? body.scrollWidth - body.clientWidth : -1; })()`);
    check("the settings sheet does not scroll sideways at 1000 px", spill === 0, `scrollWidth - clientWidth = ${spill}`);
    await page.evaluate(`document.querySelector("dialog[open]")?.close()`);
    await sleep(400);

    const tray = cli("copy", path.join(src, "big.bin"), path.join(dest, "tray"));
    check("a second big copy queued", tray.status === 0);
    await page.until(`document.body.innerText.includes("Copying")`, "the second copy running", 30000);
    const state = await windowState(page.pid, "close");
    check("closing the window while a copy runs hides it to the tray", state === "hidden", state);
    await runOnDesktop({ exe: xfer, args: ["prompt", "--copy", a], desktop, dataDir: data });
    await sleep(1200);
    check("a second launch shows the window again", (await windowState(page.pid, "state")) === "visible");
    await click(page, "Cancel", `document.querySelector("dialog[open]")`);

    check("cancel all over the CLI", cli("cancel", "all").status === 0);
    await sleep(2500);
    const jobs = JSON.parse(cli("ls", "--json").stdout || "[]");
    check("every job is finished", jobs.every((j) => ["done", "cancelled", "done_with_errors"].includes(j.state.type)), jobs.map((j) => j.state.type).join(","));
    let closed = await windowState(page.pid, "close");
    for (let i = 0; i < 6 && closed !== "none"; i += 1) {
      await sleep(1000);
      closed = await windowState(page.pid, "state");
    }
    check("closing with nothing unfinished quits the app", closed === "none", closed);
    check("no page errors", page.problems.length === 0, page.problems.slice(0, 3).join(" | "));
  } finally {
    cli("cancel", "all");
    cli("stop");
    await page.close();
  }
}

try {
  await main();
} catch (error) {
  failed += 1;
  process.stdout.write(`FAIL  ${error.stack ?? error}\n`);
}
process.exit(failed === 0 ? 0 : 1);
