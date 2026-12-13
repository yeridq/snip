#!/usr/bin/env node
/**
 * Screenshots of the Snip UI running against the mock backend (Playwright + the installed Edge, headless: no real
 * mouse or keyboard is touched).
 *
 *   node scripts/shot.mjs --all                      the whole set below, in one browser
 *   node scripts/shot.mjs <name> [query] [--size 1080x720] [--dpr 1] [--motion reduce] [--steps "..."]
 *   npm run shot -- settings-audio "settings=audio"
 *
 * `query` is the app's URL query (mock only): empty=1, recording=1, tab=image|video|clip, select=N, view=N,
 * settings=<general|shortcuts|screenshots|recording|clips|audio|performance|storage>, hotkeyDelay=ms,
 * game=1 (a fullscreen game is in front: instant replay runs, buffer full), replay=off|games|always.
 * Steps (`;` separated): wait:ms, key:Control+a, click:css, hover:css, move:x,y, eval:js, scroll:px (the gallery).
 * In PowerShell, quote selectors with single quotes inside the steps: "click:[aria-label='More']".
 * Output: .shots/<name>.png. Needs a server on port 1430 (`npm run dev`, or `npm run preview`).
 * Set BASE_URL to point elsewhere.
 */
import { mkdirSync } from "node:fs";

import { chromium } from "playwright-core";

/** the set the UI is checked against */
const ALL = [
  { name: "gallery", q: "" },
  { name: "gallery-hover", q: "", steps: "move:560,190" },
  { name: "gallery-lower", q: "", steps: "scroll:900" },
  { name: "selection", q: "select=3" },
  { name: "viewer-image", q: "view=0" },
  { name: "viewer-video", q: "view=1", wait: 5500 },
  { name: "viewer-tall", q: "view=3" },
  { name: "empty", q: "empty=1" },
  { name: "recording", q: "recording=1" },
  { name: "tab-recordings", q: "tab=video" },
  { name: "tab-clips", q: "tab=clip" },
  { name: "tab-clips-empty", q: "tab=clip&empty=1" },
  { name: "tab-clips-empty-off", q: "tab=clip&empty=1&replay=off" },
  { name: "viewer-clip", q: "tab=clip&view=0", wait: 5500 },
  { name: "replay", q: "game=1" },
  { name: "replay-saving", q: "game=1", steps: "click:[aria-label^='Instant replay: save']", wait: 300 },
  { name: "replay-saved", q: "game=1&tab=video", steps: "click:[aria-label^='Instant replay: save']", wait: 1600 },
  { name: "confirm", q: "select=3", steps: "key:Delete" },
  { name: "settings-general", q: "settings=general" },
  { name: "settings-shortcuts", q: "settings=shortcuts" },
  { name: "settings-screenshots", q: "settings=screenshots" },
  { name: "settings-recording", q: "settings=recording" },
  { name: "settings-clips", q: "settings=clips" },
  { name: "settings-clips-live", q: "settings=clips&game=1" },
  { name: "settings-clips-off", q: "settings=clips&replay=off" },
  { name: "settings-audio", q: "settings=audio" },
  { name: "settings-performance", q: "settings=performance" },
  { name: "settings-storage", q: "settings=storage" },
  { name: "hotkey-listen", q: "settings=shortcuts&hotkeyDelay=60000", steps: "click:button:has-text('Change') >> nth=0" },
  { name: "hotkey-done", q: "settings=shortcuts&hotkeyDelay=300", steps: "click:button:has-text('Change') >> nth=0;wait:400" },
  { name: "toast-saved", q: "select=2", steps: "click:[title='Save to the default folder']" },
  { name: "menu-more", q: "", steps: "click:[aria-label='More']" },
  { name: "menu-record", q: "", steps: "click:[aria-label='More ways to record']" },
  { name: "narrow", q: "", size: "720x480" },
  { name: "narrow-replay", q: "game=1", size: "720x480" },
  { name: "narrow-replay-recording", q: "game=1&recording=1&tab=image", size: "720x480" },
  { name: "narrow-viewer", q: "view=0", size: "720x480" },
  { name: "narrow-settings", q: "settings=clips&game=1", size: "720x480" },
  { name: "narrow-settings-recording", q: "settings=recording", size: "720x480" },
  { name: "narrow-settings-storage", q: "settings=storage", size: "720x480" },
];

const args = process.argv.slice(2);
const flag = (n, d) => {
  const i = args.indexOf(`--${n}`);
  if (i < 0) return d;
  const v = args[i + 1];
  args.splice(i, 2);
  return v;
};
const all = args.includes("--all");
if (all) args.splice(args.indexOf("--all"), 1);
const size = flag("size", "1080x720");
const steps = flag("steps", "");
const dpr = Number(flag("dpr", "1"));
const motion = flag("motion", "no-preference");
const [name = "shot", query = ""] = args;
const base = process.env.BASE_URL ?? "http://localhost:1430";

mkdirSync(".shots", { recursive: true });
const browser = await chromium.launch({
  channel: "msedge",
  headless: true,
  args: ["--disable-features=CalculateNativeWinOcclusion"],
});

async function take(shot) {
  const [w, h] = (shot.size ?? "1080x720").split("x").map(Number);
  const ctx = await browser.newContext({
    viewport: { width: w, height: h },
    colorScheme: "dark",
    deviceScaleFactor: shot.dpr ?? 1,
    reducedMotion: shot.motion === "reduce" ? "reduce" : "no-preference",
  });
  const page = await ctx.newPage();
  const problems = [];
  page.on("pageerror", (e) => problems.push(`[pageerror] ${e.message}`));
  page.on("console", (m) => {
    // the mock's recordings point at files that do not exist until its clip is made
    if (m.type() === "error" && !m.text().includes("Not allowed to load local resource")) problems.push(`[console] ${m.text()}`);
  });
  const q = shot.q ? (shot.q.startsWith("?") ? shot.q : `?${shot.q}`) : "";
  // generous: a cold dev server on a busy machine can take a while to transform everything
  await page.goto(`${base}/${q}`, { waitUntil: "domcontentloaded", timeout: 300000 });
  await page.waitForSelector(".app", { timeout: 300000 });
  await page.waitForTimeout(1600);
  for (const raw of (shot.steps ?? "").split(";").map((s) => s.trim()).filter(Boolean)) {
    const i = raw.indexOf(":");
    const cmd = i < 0 ? raw : raw.slice(0, i);
    const arg = i < 0 ? "" : raw.slice(i + 1);
    if (cmd === "wait") await page.waitForTimeout(Number(arg));
    else if (cmd === "key") await page.keyboard.press(arg);
    else if (cmd === "click") await page.click(arg);
    else if (cmd === "hover") await page.hover(arg);
    else if (cmd === "move") await page.mouse.move(...arg.split(",").map(Number));
    else if (cmd === "eval") await page.evaluate(arg);
    else if (cmd === "scroll")
      await page.evaluate((px) => document.querySelector(".app main .scroll-quiet")?.scrollTo({ top: px }), Number(arg));
    else console.warn("unknown step", raw);
    await page.waitForTimeout(250);
  }
  await page.waitForTimeout(shot.wait ?? 800);
  await page.screenshot({ path: `.shots/${shot.name}.png` });
  console.log(`.shots/${shot.name}.png${problems.length ? `\n  ${problems.join("\n  ")}` : ""}`);
  await ctx.close();
}

if (all) for (const shot of ALL) await take(shot);
else await take({ name, q: query, size, steps, dpr, motion });
await browser.close();
