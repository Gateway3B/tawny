const { test, expect } = require("@playwright/test");
const path = require("node:path");

test.beforeEach(async ({ page }, testInfo) => {
  if (testInfo.project.name === "mobile-chromium") {
    await page.setViewportSize({ width: 390, height: 844 });
  }
});

// A grid as `VideoGrid` draws it: the motion request first, then the cards.
async function openGrid(page, count = 6) {
  await page.setContent(`
    <style>
      .video-grid { display: grid; position: relative; align-content: start;
        grid-template-columns: repeat(auto-fit, minmax(280px, 1fr)); gap: 24px; }
      .video-card-frame { height: 180px; position: relative; }
    </style>
    <div class="video-grid"><div class="video-grid-motion" hidden data-revision="0" data-ids=""></div>${Array.from(
      { length: count },
      (_, i) => `<article class="video-card-frame" data-scroll-anchor="v${i}">${i}</article>`,
    ).join("")}</div>
  `);
  await page.addScriptTag({ path: path.resolve("assets/tawny_video_grid.js") });
  await page.evaluate(() => {
    window.revision = 0;
    // What `AppState::expect_grid_motion` renders, in the same change.
    window.ask = (...ids) => {
      const marker = document.querySelector(".video-grid-motion");
      marker.dataset.revision = String(++window.revision);
      marker.dataset.ids = ids.join(" ");
    };
    window.card = (id) => {
      const node = document.createElement("article");
      node.className = "video-card-frame";
      node.dataset.scrollAnchor = id;
      return node;
    };
    window.frames = async () => {
      await new Promise(requestAnimationFrame);
      await new Promise(requestAnimationFrame);
    };
  });
}

const cardAnimations = (page) =>
  page.evaluate(
    () =>
      [...document.querySelectorAll(".video-card-frame:not(.video-card-ghost)")].filter(
        (node) => node.getAnimations().length,
      ).length,
  );

test("a removal the reader asked for closes the gap and fades the card out", async ({ page }) => {
  await openGrid(page);
  const positions = await page
    .locator(".video-card-frame")
    .evaluateAll((nodes) => nodes.map((node) => ({ x: node.offsetLeft, y: node.offsetTop })));
  const result = await page.evaluate(async () => {
    window.removedCard = document.querySelector(".video-card-frame");
    window.ask("v0");
    window.removedCard.remove();
    await window.frames();
    const next = document.querySelector(".video-card-frame");
    return {
      moving: next.getAnimations()[0]?.effect.getKeyframes()[0].transform,
      ghosts: document.querySelectorAll(".video-card-ghost").length,
    };
  });
  expect(result.moving).toBe(
    `translate(${positions[1].x - positions[0].x}px, ${positions[1].y - positions[0].y}px)`,
  );
  expect(result.ghosts).toBe(1);
  await expect(page.locator(".video-card-ghost")).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => document.getAnimations().length)).toBe(0);
});

test("the fading copy keeps the card's class, and with it the card's layout", async ({ page }) => {
  // Without it, g3-ui's desktop swipe buttons came up beside the picture.
  await openGrid(page);
  await page.addStyleTag({
    content:
      ".swipe-buttons { display: block } .video-card-frame > .swipe-buttons { display: none }",
  });
  const shown = await page.evaluate(async () => {
    const removed = document.querySelector('[data-scroll-anchor="v0"]');
    const buttons = document.createElement("div");
    buttons.className = "swipe-buttons";
    removed.append(buttons);
    window.ask("v0");
    removed.remove();
    await window.frames();
    return getComputedStyle(document.querySelector(".video-card-ghost > .swipe-buttons")).display;
  });
  expect(shown).toBe("none");
});

test("undo puts the card back and makes room for it", async ({ page }) => {
  await openGrid(page);
  await page.evaluate(async () => {
    window.removedCard = document.querySelector(".video-card-frame");
    window.ask("v0");
    window.removedCard.remove();
    await window.frames();
  });
  await expect.poll(() => page.evaluate(() => document.getAnimations().length)).toBe(0);
  const restoring = await page.evaluate(async () => {
    window.ask("v0");
    document.querySelector(".video-grid-motion").after(window.removedCard);
    await window.frames();
    return document.querySelectorAll(".video-card-frame")[1].getAnimations().length;
  });
  expect(restoring).toBe(1);
});

test("a removal from a long playlist animates though the next card comes in", async ({ page }) => {
  // A playlist lays out a page at a time, so taking one card out brings the
  // next one onto the page: as many cards in as out, like a refetch.
  await openGrid(page);
  const moving = await page.evaluate(async () => {
    window.ask("v2");
    document.querySelector('[data-scroll-anchor="v2"]').remove();
    document.querySelector(".video-grid").append(window.card("v6"));
    await window.frames();
    return document.querySelector('[data-scroll-anchor="v3"]').getAnimations().length;
  });
  expect(moving).toBe(1);
});

test("a change nobody asked for holds still", async ({ page }) => {
  await openGrid(page);
  await page.evaluate(async () => {
    // A refetch dropping a card the server no longer has.
    document.querySelector('[data-scroll-anchor="v1"]').remove();
    await window.frames();
  });
  expect(await cardAnimations(page)).toBe(0);
});

test("new uploads arriving on top do not slide the cards below", async ({ page }) => {
  await openGrid(page);
  const animations = await page.evaluate(async () => {
    document.querySelector(".video-grid-motion").after(window.card("fresh-upload"));
    await window.frames();
    return document.getAnimations().length;
  });
  expect(animations).toBe(0);
});

test("a request is used once", async ({ page }) => {
  await openGrid(page);
  await page.evaluate(async () => {
    window.ask("v0");
    document.querySelector('[data-scroll-anchor="v0"]').remove();
    await window.frames();
  });
  await expect.poll(() => page.evaluate(() => document.getAnimations().length)).toBe(0);
  await page.evaluate(async () => {
    // The same request still on the page; a refetch puts v0 back.
    document.querySelector(".video-grid-motion").after(window.card("v0"));
    await window.frames();
  });
  expect(await cardAnimations(page)).toBe(0);
});

test("video grid honors reduced motion", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await openGrid(page);
  const animations = await page.evaluate(async () => {
    window.ask("v0");
    document.querySelector(".video-card-frame").remove();
    await window.frames();
    return document.getAnimations().length;
  });
  expect(animations).toBe(0);
});

test("rapid removals settle without leftover transforms or grid height", async ({ page }) => {
  await openGrid(page);
  for (let i = 0; i < 3; i++) {
    await page.evaluate((i) => {
      window.ask(`v${i}`);
      document.querySelector(`[data-scroll-anchor="v${i}"]`).remove();
    }, i);
    await page.waitForTimeout(40);
  }
  await expect.poll(() => page.evaluate(() => document.getAnimations().length)).toBe(0);
  await expect(page.locator(".video-card-ghost")).toHaveCount(0);
  const settled = await page.locator(".video-grid").evaluate((grid) => {
    const cards = [...grid.querySelectorAll(".video-card-frame")];
    return {
      height: grid.getBoundingClientRect().height,
      bottom: Math.max(...cards.map((node) => node.offsetTop + node.offsetHeight)),
      transforms: cards.map((node) => getComputedStyle(node).transform),
    };
  });
  expect(settled.height).toBe(settled.bottom);
  expect(settled.transforms).toEqual(["none", "none", "none"]);
});
