const { test, expect, openApp, openPlaylistWithVideos } = require("./fixtures/app.cjs");
const { serveClip } = require("./fixtures/clip.cjs");

const SETTINGS = "tawny-settings-v1";
const EPISODE = "M7lc1UVf-VE";
const stage = (page) => page.locator("#tawny-player");
const settings = (page) =>
  page.evaluate((key) => JSON.parse(localStorage.getItem(key) || "{}"), SETTINGS);
const openEpisode = (page) =>
  page.locator(`.video-card-frame[data-scroll-anchor="${EPISODE}"] .g3-card-action`).click();

/// Every answer with the video in it says its channel lists it as an episode,
/// as the server does once it has read the channel's Podcasts tab.
async function listAsEpisode(page) {
  const mark = (value) => {
    if (Array.isArray(value)) value.forEach(mark);
    else if (value && typeof value === "object") {
      if (value.id === EPISODE && "channel_id" in value) value.podcast = { Episode: "PLshow" };
      Object.values(value).forEach(mark);
    }
  };
  await page.route(/\/api\/v1\/(videos|playlists|feed)/, async (route) => {
    try {
      const response = await route.fetch();
      const json = await response.json();
      mark(json);
      await route.fulfill({ response, json });
    } catch {
      // The page moved on while it was asking.
      await route.abort().catch(() => {});
    }
  });
}

test("an episode opens as audio, and showing the picture settles its show", async ({ appPage }) => {
  await listAsEpisode(appPage);
  await serveClip(appPage);
  await openPlaylistWithVideos(appPage);
  await openEpisode(appPage);
  await expect(appPage.locator("#tawny-player-media")).toBeVisible();
  await expect(stage(appPage), "off until it is asked for").not.toHaveClass(/audio-only/);

  await openApp(appPage, "/settings");
  const toggle = appPage.getByRole("switch", { name: "Play podcasts as audio" });
  // A click before the page has its handlers does nothing.
  await expect(async () => {
    if ((await toggle.getAttribute("aria-checked")) !== "true") await toggle.click();
    await expect(toggle).toHaveAttribute("aria-checked", "true", { timeout: 1_000 });
  }).toPass();
  await expect.poll(async () => (await settings(appPage)).podcasts_as_audio).toBe(true);

  const saved = [];
  appPage.on("request", (request) => {
    if (request.method() === "POST" && request.url().includes("progress")) {
      saved.push(request.postData() || "");
    }
  });
  await openApp(appPage, "/playlists/favorites");
  await openEpisode(appPage);
  await expect(stage(appPage)).toHaveClass(/audio-only/);
  await expect(appPage.getByText("Playing as a podcast, without the picture")).toBeVisible();

  await appPage.getByRole("button", { name: "Show picture" }).click();
  await expect(stage(appPage)).not.toHaveClass(/audio-only/);
  await expect(appPage.locator("#tawny-player-media")).toBeVisible();
  await expect
    .poll(async () => (await settings(appPage)).podcast_answers)
    .toEqual({ PLshow: false });
  // Taken for a podcast on this device: never saved as the viewer's choice.
  expect(saved.filter((body) => body.includes('"audio_only":true'))).toEqual([]);

  await openApp(appPage, "/playlists/favorites");
  await openEpisode(appPage);
  await expect(appPage.locator("#tawny-player-media")).toBeVisible();
  await expect(stage(appPage)).not.toHaveClass(/audio-only/);
});
