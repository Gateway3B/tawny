const { test, expect } = require("./fixtures/app.cjs");
const { playClip } = require("./fixtures/clip.cjs");

const media = (page) => page.locator("#tawny-player-media");
const paused = (page) => media(page).evaluate((video) => video.paused);
const notice = (page) => page.locator("[data-player-sleep-notice]");

test("the sleep timer is set from the watch page and turned off again", async ({ appPage }) => {
  await playClip(appPage);
  await appPage.getByRole("button", { name: "Sleep timer", exact: true }).click();
  const sheet = appPage.getByRole("dialog", { name: "Sleep timer" });
  await expect(sheet).toBeVisible();

  const minutes = sheet.getByRole("spinbutton", { name: "Minutes" });
  await expect(minutes).toHaveAttribute("aria-valuetext", "20 min");
  await minutes.press("ArrowDown");
  await expect(minutes).toHaveAttribute("aria-valuetext", "25 min");
  await sheet.getByRole("button", { name: "Start", exact: true }).click();
  await expect(sheet).toBeHidden();

  // The length is remembered, and the time left shows where it was started.
  const running = appPage.getByRole("button", { name: "Sleep timer, 25 minutes left" });
  await running.click();
  await expect(sheet.getByText(/^Pausing in 24:\d\d$/)).toBeVisible();
  await expect(minutes).toHaveAttribute("aria-valuetext", "25 min");
  await sheet.getByRole("button", { name: "Turn off", exact: true }).click();
  await expect(appPage.getByRole("button", { name: "Sleep timer", exact: true })).toBeVisible();
  expect(await paused(appPage)).toBe(false);
});

test("the sleep timer warns, then pauses for good", async ({ appPage }) => {
  await playClip(appPage);
  await appPage.evaluate(() => window.TawnySleepTimer.start(0.15));
  await expect(notice(appPage)).toBeVisible();
  await expect(notice(appPage)).toContainText(/Pausing in \ds/);

  await expect.poll(() => paused(appPage), { timeout: 15_000 }).toBe(true);
  await expect(notice(appPage)).toBeHidden();
  // Nothing that recovers playback may start it again.
  await appPage.waitForTimeout(3_000);
  expect(await paused(appPage)).toBe(true);
  expect(await media(appPage).evaluate((video) => video.volume)).toBe(1);

  await appPage.locator('[data-player-action="toggle"]').click();
  await expect.poll(() => paused(appPage)).toBe(false);
});

test("Keep watching carries on without pausing or toggling the video", async ({ appPage }) => {
  await playClip(appPage);
  await appPage.evaluate(() => window.TawnySleepTimer.start(0.15));
  await notice(appPage).click();
  await expect(notice(appPage)).toBeHidden();
  await expect(appPage.getByRole("button", { name: "Sleep timer", exact: true })).toBeVisible();
  await appPage.waitForTimeout(9_000);
  expect(await paused(appPage)).toBe(false);
});

test("an untouched video is paused, and a touch puts it off", async ({ appPage }) => {
  await playClip(appPage);
  await appPage.evaluate(() => window.TawnySleepTimer.setScreenOff(0.1));
  await expect(notice(appPage)).toBeVisible();
  await appPage.waitForTimeout(3_000);
  await appPage.keyboard.press("Shift");
  await appPage.waitForTimeout(4_500);
  expect(await paused(appPage)).toBe(false);
  await expect.poll(() => paused(appPage), { timeout: 8_000 }).toBe(true);
});
