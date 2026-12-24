const { test, expect, openPlaylistWithVideos } = require("./fixtures/app.cjs");

// One finger, as the browser sees it.
async function drag(page, from, by) {
  const session = await page.context().newCDPSession(page);
  const touch = (type, x, y) =>
    session.send("Input.dispatchTouchEvent", {
      type,
      touchPoints: type === "touchEnd" ? [] : [{ x, y, id: 1 }],
    });
  await touch("touchStart", from.x, from.y);
  for (let step = 1; step <= 12; step++) {
    await touch("touchMove", from.x, from.y + (by * step) / 12);
  }
  await touch("touchEnd");
}

test("a swipe down stays minimized after a sheet and the next video", async ({
  appPage,
}, testInfo) => {
  test.skip(testInfo.project.name !== "mobile-chromium", "a touch gesture");
  await appPage.setViewportSize({ width: 390, height: 844 });
  // Navigation only, whether or not YouTube answers.
  await appPage.route("**/api/v1/playback/*?*", (route) =>
    route.fulfill({
      json: {
        primary: {
          protocol: "Progressive",
          url: "/__player_minimize_test.mp4",
          mime_type: "video/mp4",
          po_token: null,
          expires_at: null,
        },
        fallback_url: "/__unused_embed_fallback",
      },
    }),
  );
  await appPage.route("**/__player_minimize_test.mp4", () => new Promise(() => {}));
  await openPlaylistWithVideos(appPage);
  await appPage.locator(".video-card-frame .g3-card-action").first().click();
  await expect(appPage).toHaveURL(/\/watch\//);
  const first = appPage.url();

  // The sheet leaves an entry of its own in history when it closes, and the
  // next video takes that one over rather than this page's.
  await appPage.getByRole("button", { name: /^Save/ }).first().click();
  const dismiss = appPage.locator("[data-g3-sheet-dismiss]");
  await expect(dismiss).toHaveCount(1);
  await dismiss.dispatchEvent("click");
  await expect(dismiss).toHaveCount(0);
  await appPage.locator('[aria-label^="Next"]').first().dispatchEvent("click");
  await expect.poll(() => appPage.url()).not.toBe(first);
  await expect(appPage).toHaveURL(/\/watch\//);
  await expect(appPage.locator("html[data-route-transition]")).toHaveCount(0);

  const stage = await appPage.locator("#tawny-player").boundingBox();
  await drag(appPage, { x: stage.x + stage.width / 2, y: stage.y + 70 }, 190);
  await expect(appPage).toHaveURL(/\/playlists\/favorites/);
  // Past the transition: the player used to open again as it ended.
  await appPage.waitForTimeout(1200);
  await expect(appPage).toHaveURL(/\/playlists\/favorites/);
  await expect(appPage.locator(".persistent-player")).toHaveClass(/\bmini\b/);
});

test("a removed card fades without its swipe actions", async ({ appPage }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-chromium", "a mouse layout");
  await openPlaylistWithVideos(appPage);
  await appPage.evaluate(() => {
    new MutationObserver((records) => {
      for (const node of records.flatMap((record) => [...record.addedNodes])) {
        if (!node.classList?.contains("video-card-ghost")) continue;
        for (const animation of node.getAnimations()) {
          animation.pause();
          animation.currentTime = 60;
        }
      }
    }).observe(document.body, { childList: true, subtree: true });
  });
  await appPage.locator(".video-card-remove-desktop button").first().click();
  const ghost = appPage.locator(".video-card-ghost");
  await expect(ghost).toHaveCount(1);
  await appPage.screenshot({ path: "target/removal-fade.png" });
  for (const actions of await ghost.locator(".g3-swipe-actions").all()) {
    await expect(actions).toBeHidden();
  }
});
