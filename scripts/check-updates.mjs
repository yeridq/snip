// Run after npm run build:ui-test. The release bundle has no browser fixtures.
import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { chromium } from "playwright-core";

mkdirSync(".shots", { recursive: true });
const browser = await chromium.launch({ channel: "msedge", headless: true });
const page = await browser.newPage({ viewport: { width: 1080, height: 720 }, reducedMotion: "reduce" });
page.setDefaultTimeout(6000);
const errors = [];
page.on("pageerror", e => errors.push(String(e)));
const origin = "https://snip.test/";
await page.route(origin + "**", route => {
  const path = new URL(route.request().url()).pathname.slice(1);
  return route.fulfill({ path: join(".shots", "ui", path || "index.html") });
});
const button = name => page.getByRole("button", { name, exact: true });
const update = button("Update to Snip 0.2.0");
const toolbar = page.locator("header[data-tauri-drag-region]");
const shot = async name => {
  await page.evaluate(() => document.fonts.ready);
  await toolbar.screenshot({ path: ".shots/update-" + name + ".png" });
};
const manual = async () => {
  await button("More").click();
  await page.getByText("Check for updates", { exact: true }).click();
};
try {
  const remove = button("Uninstall…");
  const confirm = button("Uninstall Snip");
  const uninstall = page.getByRole("dialog", { name: "Uninstall Snip?" });
  await page.goto(origin + "?settings=general&recording=1");
  await remove.waitFor();
  assert.ok(await remove.isDisabled());
  await page.goto(origin + "?settings=general&uninstall=error");
  await remove.click();
  await uninstall.screenshot({ path: ".shots/uninstall-confirm.png" });
  assert.ok(await button("Cancel").evaluate(el => document.activeElement === el));
  await page.keyboard.press("Escape");
  await uninstall.waitFor({ state: "hidden" });
  await remove.click();
  await confirm.click();
  await uninstall.getByRole("alert").waitFor();
  assert.ok(await confirm.isEnabled());
  await button("Cancel").click();
  await page.goto(origin + "?settings=general");
  await remove.scrollIntoViewIfNeeded();
  await page.getByRole("region").filter({ has: remove }).screenshot({ path: ".shots/uninstall-settings.png" });
  await remove.click();
  await confirm.click();
  await button("Uninstalling…").waitFor();
  await uninstall.waitFor({ state: "hidden" });

  await page.goto(origin);
  await manual();
  await page.getByText("Snip is up to date").waitFor();
  assert.equal(await update.count(), 0);
  await shot("current");

  await page.goto(origin + "?update&replay=off");
  await update.waitFor();
  await shot("toolbar");
  await update.click();
  const dialog = page.getByRole("alertdialog");
  await dialog.screenshot({ animations: "disabled", path: ".shots/update-confirm.png" });
  await button("Cancel").click();
  assert.ok(await update.isVisible());
  await update.click();
  await button("Update and restart").click();
  await button("Updating…").waitFor();
  await update.waitFor({ state: "detached" });

  await page.goto(origin + "?update=error");
  await update.click();
  await button("Update and restart").click();
  await button("Updating…").waitFor();
  await dialog.waitFor({ state: "detached" });
  assert.equal(await page.getByRole("alert").count(), 0);
  assert.equal(await page.getByText(/Update download failed/).count(), 0);
  assert.ok(await update.isEnabled());
  await page.goto(origin + "?update=offline");
  await manual();
  await page.waitForTimeout(150); // The offline fixture rejects after 25–70 ms.
  assert.equal(await page.getByRole("alert").count(), 0);
  assert.equal(await page.getByText(/reach GitHub|up to date/).count(), 0);
  assert.equal(await update.count(), 0);

  for (const mode of ["replay=off", "game=1", "game=1&recording=1"]) {
    await page.goto(origin + "?update&" + mode);
    await update.waitFor();
    if (mode.includes("recording")) await page.waitForSelector("header button[title='Finish recording to update Snip']");
    assert.equal(await update.isDisabled(), mode.includes("recording"));
    await page.evaluate(() => document.fonts.ready);
    for (const width of [720, 840, 880, 920, 1000, 1040, 1080, 1140, 1280]) {
      await page.setViewportSize({ width, height: 640 });
      const layout = await toolbar.evaluate(el => {
        const rects = Array.from(el.children, child => child.getBoundingClientRect());
        const slot = el.querySelector("[aria-label^='Update to Snip']").parentElement;
        const button = slot.firstElementChild.getBoundingClientRect();
        const space = slot.getBoundingClientRect();
        return { right: rects.at(-1).right, center: (space.left + space.right - button.left - button.right) / 2,
          width: button.width, room: space.width };
      });
      if (width === 720 || width === 1080) await shot(mode.split("=").join("-").replace("&", "-") + "-" + width);
      assert.ok(layout.right <= width && Math.abs(layout.center) < 1 && layout.room >= layout.width,
        JSON.stringify({ mode, viewport: width, ...layout }));
    }
  }
  assert.deepEqual(errors, []);
  console.log("Update states, confirmation, recovery and 27 toolbar layouts passed.");
} finally {
  await browser.close();
}
