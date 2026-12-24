const fs = require("node:fs");
const path = require("node:path");
const { expect, openPlaylistWithVideos } = require("./app.cjs");

const CLIP = fs.readFileSync(path.join(__dirname, "quiet.webm"));

// Every video plays this clip: a real one, so the player really runs, without
// depending on YouTube.
async function serveClip(page) {
  await page.route("**/api/v1/playback/*?*", (route) =>
    route.fulfill({
      json: {
        primary: {
          protocol: "Progressive",
          url: "/__quiet.webm",
          mime_type: "video/webm",
          po_token: null,
          expires_at: null,
        },
        fallback_url: "/__unused_embed_fallback",
      },
    }),
  );
  await page.route("**/__quiet.webm", (route) =>
    route.fulfill({ contentType: "video/webm", body: CLIP }),
  );
}

async function playClip(page) {
  await serveClip(page);
  await openPlaylistWithVideos(page);
  await page.locator(".video-card-frame .g3-card").first().click();
  await expect(page).toHaveURL(/\/watch\//);
  await expect
    .poll(() => page.locator("#tawny-player-media").evaluate((video) => video.currentTime))
    .toBeGreaterThan(0.3);
}

module.exports = { serveClip, playClip };
