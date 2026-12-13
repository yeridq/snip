// Run after npm run build:ui-test. The release bundle has no browser fixtures.
import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { chromium } from "playwright-core";

mkdirSync(".shots", { recursive: true });
const browser = await chromium.launch({ channel: "msedge", headless: true });
const page = await browser.newPage({ viewport: { width: 1080, height: 720 }, reducedMotion: "no-preference" });
const errors = [];
page.on("pageerror", e => errors.push(String(e)));
const origin = "https://snip.test/";
await page.route(origin + "**", route => {
  const path = new URL(route.request().url()).pathname.slice(1);
  return route.fulfill({ path: join(".shots", "ui", path || "index.html") });
});
const shot = name => page.screenshot({ path: ".shots/" + name + ".png" });
const intro = page.locator(".launch-intro");
const tile = page.locator("[data-tile]").first();
const width = () => tile.evaluate(t => t.offsetWidth);
const wheel = async delta => {
  await page.keyboard.down("Control");
  await page.mouse.wheel(0, delta);
  await page.keyboard.up("Control");
};
try {
  await page.addInitScript(() => {
    document.addEventListener("animationstart", event => {
      if (event.animationName === "launch-reveal") performance.mark("gallery-opened");
    });
  });
  await page.goto(origin + "?intro");
  await page.waitForFunction(() => document.querySelector(".launch-intro video")?.currentTime > 1);
  await shot("launch");
  await page.waitForFunction(() => performance.getEntriesByName("gallery-opened").length > 0, null, { timeout: 8000 });
  await shot("launch-reveal");
  await intro.waitFor({ state: "detached" });
  await tile.waitFor();
  const original = await width();
  await page.mouse.move(158, 165);
  await wheel(120);
  await page.waitForFunction(w => document.querySelector("[data-tile]").offsetWidth < w, original);
  const smaller = await width();
  await shot("gallery-small");
  await page.goto(origin);
  await tile.waitFor();
  assert.equal(await width(), smaller);
  await wheel(-120);
  await page.waitForFunction(w => document.querySelector("[data-tile]").offsetWidth === w, original);
  await wheel(-120);
  await page.waitForFunction(w => document.querySelector("[data-tile]").offsetWidth > w, original);
  const larger = await width();
  await page.mouse.wheel(0, 440);
  await page.waitForFunction(() => document.querySelector("main .scroll-quiet").scrollTop > 0);
  assert.equal(await width(), larger);
  assert.equal(await page.evaluate(() => visualViewport.scale), 1);
  const dayHeader = page.locator("main section").first().locator("h2").locator("..");
  assert.match(await dayHeader.locator("button + span").innerText(), /^\d+(\.\d+)? (B|KB|MB|GB|TB)$/);
  console.log("Gallery Ctrl+wheel, saved size and plain scrolling passed", { smaller, original, larger });

  await page.getByRole("button", { name: "More", exact: true }).click();
  await page.getByText("Storage settings", { exact: true }).click();
  await page.getByRole("tab", { name: "Storage", selected: true }).waitFor();
  const storage = page.getByRole("region", { name: "Gallery storage" });
  await storage.getByText("Capture files", { exact: true }).waitFor();
  await storage.getByText("Largest captures", { exact: true }).click();
  assert.equal(await storage.getByRole("button", { name: "Open", exact: true }).count(), 5);
  await storage.getByRole("button", { name: "Review recordings" }).click();
  await page.getByRole("tab", { name: /^Recordings/, selected: true }).waitFor();
  await tile.waitFor();

  for (const [tab, name, media] of [["image", "Screenshot", "img"], ["video", "Recording", "video"], ["clip", "Clip", "video"]]) {
    await page.goto(origin + "?tab=" + tab);
    const open = tile.getByRole("button", { name: new RegExp("^" + name + ",") });
    await open.click();
    const viewer = page.getByRole("dialog", { name, exact: true });
    await viewer.waitFor();
    const animations = await viewer.evaluate(el => el.getAnimations({ subtree: true })
      .filter(a => a instanceof CSSAnimation && a.effect.getTiming().iterations === 1)
      .map(a => a.animationName));
    assert.deepEqual(animations, []);
    const item = viewer.locator(media).first();
    if (media === "img") await item.evaluate(el => el.decode());
    for (const [width, height] of [[1080, 720], [720, 480]]) {
      await page.setViewportSize({ width, height });
      const rect = await item.boundingBox();
      assert.ok(rect.width > 0 && rect.height > 0 && rect.x >= 60 && rect.y >= 48);
      assert.ok(rect.x + rect.width <= width - 60 && rect.y + rect.height <= height);
      if (width === 1080) await viewer.screenshot({ path: ".shots/viewer-" + tab + ".png" });
    }
    await page.setViewportSize({ width: 1080, height: 720 });
    if (tab === "image") {
      await page.keyboard.press("ArrowRight");
      await viewer.getByText(/^2 \/ \d+$/).waitFor();
      await page.keyboard.press("ArrowLeft");
      await viewer.getByText(/^1 \/ \d+$/).waitFor();
    }
    await page.keyboard.press("Escape");
    await viewer.waitFor({ state: "detached" });
    await page.waitForFunction(() => document.activeElement?.closest("[data-tile]") === document.querySelector("[data-tile]"));
  }
  console.log("Gallery opens screenshots, recordings and clips directly, resizes and restores focus");

  await page.goto(origin + "?intro&setup");
  await page.getByRole("button", { name: "Skip intro" }).click();
  await page.getByText("Welcome to Snip").waitFor();
  await page.getByRole("button", { name: "Continue", exact: true }).click();
  assert.equal(await page.locator(".privacy-step").evaluate(step => getComputedStyle(step).animationName), "privacy-step-in");
  await page.route("**/snip-intro.mp4", route => route.abort());
  await page.goto(origin + "?intro");
  await tile.waitFor({ timeout: 4000 });
  assert.equal(await intro.count(), 0);
  await page.unroute("**/snip-intro.mp4");
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto(origin + "?intro");
  await tile.waitFor();
  assert.equal(await intro.count(), 0);
  assert.deepEqual(errors, []);
  console.log("Playback, reveal, skip to onboarding, failed video and reduced motion passed");
} finally {
  await browser.close();
}
