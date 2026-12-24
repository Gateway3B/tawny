const { test, expect, openPlaylistWithVideos } = require("./fixtures/app.cjs");

const VIDEO = "M7lc1UVf-VE";

const comment = (id, text, more = {}) => ({
  id,
  author: `Author of ${id}`,
  author_avatar_url: null,
  author_channel_id: null,
  text,
  published_at: "1 day ago",
  like_count: 3,
  reply_count: 0,
  replies_page: null,
  pinned: false,
  hearted: false,
  creator: false,
  ...more,
});
const page = (comments, more = {}) => ({
  comments,
  total: null,
  next_page: null,
  disabled: false,
  remote_available: true,
  ...more,
});

async function openComments(appPage, comments) {
  if (appPage.viewportSize().width < 768) {
    await appPage.setViewportSize({ width: 390, height: 844 });
  }
  await openPlaylistWithVideos(appPage);
  const known = await appPage.request.post("/api/v1/videos/by-id", { data: { ids: [VIDEO] } });
  const [video] = await known.json();
  await appPage.route("**/api/v1/playback/*?*", (route) =>
    route.fulfill({ status: 503, body: "Playback omitted" }),
  );
  await appPage.route(`**/api/v1/videos/${VIDEO}`, (route) =>
    route.fulfill({
      json: {
        video,
        channel: null,
        description: "About it",
        like_count: 0,
        dislike_count: 0,
        captions: [],
        chapters: [],
        preview_frames: null,
        related_videos: [],
        comments,
        remote_available: true,
      },
    }),
  );
  await appPage.locator(`.video-card-frame[data-scroll-anchor="${VIDEO}"] .g3-card-action`).click();
}

test("the button counts the video's comments, not the loaded ones", async ({ appPage }) => {
  await openComments(appPage, page([comment("one", "First")], { total: 3758, next_page: "more" }));
  await expect(appPage.getByRole("button", { name: "Comments · 3.8K" })).toBeVisible();
});

test("replies open under their comment and load on", async ({ appPage }, testInfo) => {
  const asked = [];
  await appPage.route(`**/api/v1/videos/${VIDEO}/comments?*`, (route) => {
    const token = new URL(route.request().url()).searchParams.get("next_page");
    asked.push(token);
    return route.fulfill({
      json:
        token === "replies-1"
          ? page([comment("r1", "A first reply", { creator: true })], { next_page: "replies-2" })
          : // YouTube repeats some from the page before.
            page([comment("r1", "A first reply"), comment("r2", "A second reply")]),
    });
  });
  await openComments(
    appPage,
    page([comment("one", "First", { reply_count: 2, replies_page: "replies-1" })], { total: 1 }),
  );
  await appPage.getByRole("button", { name: "Comments · 1" }).click();
  const sheet = appPage.getByRole("dialog", { name: "Comments" });
  const replies = sheet.getByRole("button", { name: "2 replies" });
  await expect(replies).toHaveAttribute("aria-expanded", "false");
  await replies.click();
  await expect(sheet.getByText("A first reply")).toBeVisible();
  await sheet.getByRole("button", { name: "More replies" }).click();
  await expect(sheet.getByText("A second reply")).toBeVisible();
  await expect(sheet.getByText("A first reply")).toHaveCount(1);
  await expect(sheet.getByRole("button", { name: "More replies" })).toHaveCount(0);
  await appPage.screenshot({ path: `test-results/replies-${testInfo.project.name}.png` });

  await sheet.getByRole("button", { name: "Hide replies" }).click();
  await expect(sheet.getByText("A first reply")).toHaveCount(0);
  // Kept: opening them again asks for nothing.
  await sheet.getByRole("button", { name: "2 replies" }).click();
  await expect(sheet.getByText("A second reply")).toBeVisible();
  expect(asked).toEqual(["replies-1", "replies-2"]);
});
