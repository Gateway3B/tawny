(() => {
  const key = Symbol.for("tawny.video-grid-motion");
  if (window[key]) return;
  window[key] = true;

  // Only changes the reader made animate: a card they removed, and the cards
  // their undo put back. Every other change to a list holds still - new
  // uploads on top, a refetch reshuffling pages, the next card of a playlist
  // coming into view behind a removal - because cards sliding when the reader
  // did nothing is the list moving under their finger.
  //
  // Guessing which changes were removals from the shape of the change was
  // tried, and each guess was wrong somewhere: a playlist longer than a page
  // swaps the removed card for the next one, which looks exactly like a
  // refetch, so its removals did not animate at all. Now the app says so.
  // `AppState::expect_grid_motion` names the cards about to leave or come
  // back, and `VideoGrid` draws them into the grid, in the same render as the
  // change itself, as `.video-grid-motion[data-revision][data-ids]`.

  const grids = new Map();
  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
  const timing = { duration: 240, easing: "cubic-bezier(0.2, 0, 0, 1)" };
  const exitTiming = { duration: 180, easing: "cubic-bezier(0.3, 0, 1, 1)", fill: "forwards" };
  const containsCards = (node) =>
    node.nodeType === 1 &&
    !node.matches(".video-card-ghost") &&
    (node.matches(".video-card-frame, .video-grid, .video-grid-motion") ||
      node.querySelector(".video-card-frame, .video-grid"));

  // Where each scroller sat before the change being animated. Read from scroll
  // events rather than from the element: scroll memory (tawny_scroll_memory.js)
  // moves a scrolled view to keep its top card in place when the list changes,
  // in a mutation observer that may run before this one, and its own scroll
  // event only arrives afterwards. Animating in layout coordinates alone was
  // wrong by that correction, so removals below the top of a scrolled list
  // were not animated at all and the cards beneath just snapped up.
  const lastScroll = new WeakMap();
  document.addEventListener(
    "scroll",
    (event) => {
      if (event.target instanceof Element) lastScroll.set(event.target, event.target.scrollTop);
    },
    { capture: true, passive: true },
  );
  const scrollerOf = (grid) => grid.closest(".g3-content-scroll");
  // The grid's top within its scroller's content, which scrolling leaves alone.
  const contentTop = (grid, scroller) =>
    scroller
      ? grid.getBoundingClientRect().top -
        scroller.getBoundingClientRect().top -
        scroller.clientTop +
        scroller.scrollTop
      : 0;

  // A card's identity: its video id.
  const identity = (node) => node.dataset.scrollAnchor ?? node;

  // Requests already animated, and when each was first seen. A request is
  // good for a few seconds: a download's card leaves once the device has
  // deleted it, a moment after the tap, but a request left on the page must
  // not animate some unrelated change much later.
  const used = new Set();
  const firstSeen = new Map();
  const REQUEST_WINDOW = 4000;
  function request(grid) {
    const marker = grid.querySelector(":scope > .video-grid-motion");
    const revision = marker?.dataset.revision;
    if (!revision || revision === "0" || used.has(revision)) return null;
    const now = Date.now();
    if (!firstSeen.has(revision)) firstSeen.set(revision, now);
    if (now - firstSeen.get(revision) > REQUEST_WINDOW) return null;
    const ids = new Set((marker.dataset.ids ?? "").split(" ").filter(Boolean));
    return ids.size ? { revision, ids } : null;
  }

  // The removed card fades where it was, over the cards closing the gap.
  function fadeOut(grid, node, was, shift) {
    const ghost = node.cloneNode(true);
    // Still a `.video-card-frame`: that class is what lays the card out, and
    // without it g3-ui's own desktop swipe buttons came up beside the picture.
    ghost.classList.add("video-card-ghost");
    ghost.removeAttribute("data-scroll-anchor");
    ghost.setAttribute("aria-hidden", "true");
    ghost.inert = true;
    Object.assign(ghost.style, {
      position: "absolute",
      left: `${was.x}px`,
      top: `${was.y + shift}px`,
      width: `${was.width}px`,
      height: `${was.height}px`,
      margin: "0",
      pointerEvents: "none",
      zIndex: "0",
    });
    grid.append(ghost);
    const animation = ghost.animate(
      [
        { opacity: 1, transform: "scale(1)" },
        { opacity: 0, transform: "scale(0.94)" },
      ],
      exitTiming,
    );
    const done = () => ghost.remove();
    animation.addEventListener("finish", done);
    animation.addEventListener("cancel", done);
  }

  function measure(scrollBefore = new Map()) {
    for (const [grid] of grids) {
      if (!grid.isConnected) grids.delete(grid);
    }
    for (const grid of document.querySelectorAll(".video-grid")) {
      const previous = grids.get(grid);
      const scroller = scrollerOf(grid);
      const scroll = scroller?.scrollTop ?? 0;
      const visibleHeight = grid.getBoundingClientRect().height;
      for (const animation of grid.getAnimations()) animation.cancel();
      const height = grid.scrollHeight;
      const top = contentTop(grid, scroller);
      const cards = new Map(
        [...grid.children]
          .filter((node) => node.matches(".video-card-frame:not(.video-card-ghost)"))
          .map((node) => [
            node,
            {
              x: node.offsetLeft,
              y: node.offsetTop,
              width: node.offsetWidth,
              height: node.offsetHeight,
            },
          ]),
      );
      const wanted = previous && request(grid);
      let asked = false;
      if (wanted) {
        const before = new Set([...previous.cards.keys()].map(identity));
        const after = new Set([...cards.keys()].map(identity));
        for (const id of wanted.ids) {
          if (before.has(id) !== after.has(id)) asked = true;
        }
      }
      if (
        asked &&
        previous.width === grid.clientWidth &&
        !reducedMotion.matches &&
        !document.documentElement.dataset.routeTransition
      ) {
        used.add(wanted.revision);
        // How far the grid moved on screen: the view scrolled by scroll
        // memory, or clamped by a shorter page, and anything above it.
        const before = scrollBefore.get(scroller) ?? previous.scroll;
        const shift = previous.top - before - (top - scroll);
        for (const [node, was] of previous.cards) {
          if (!cards.has(node) && wanted.ids.has(identity(node))) fadeOut(grid, node, was, shift);
        }
        for (const [node, position] of cards) {
          const was = previous.cards.get(node);
          // A card that was not there before (the one restored, or the next
          // one coming onto the page) just appears in its place.
          if (!was) continue;
          const current = new DOMMatrixReadOnly(getComputedStyle(node).transform);
          const x = was.x - position.x + current.m41;
          const y = was.y - position.y + shift + current.m42;
          for (const animation of node.getAnimations()) animation.cancel();
          if (Math.abs(x) > 0.5 || Math.abs(y) > 0.5) {
            node.animate(
              [{ transform: `translate(${x}px, ${y}px)` }, { transform: "translate(0, 0)" }],
              timing,
            );
          }
        }
        if (previous.height !== height) {
          grid.animate([{ height: `${visibleHeight}px` }, { height: `${height}px` }], timing);
        }
      } else if (wanted && asked) {
        used.add(wanted.revision);
      }
      grids.set(grid, { cards, width: grid.clientWidth, height, top, scroll });
      if (scroller) lastScroll.set(scroller, scroll);
    }
  }

  // Measured in the next frame, once every observer has seen the change and
  // scroll memory has put the view back, but before it is painted.
  let pending = null;
  const schedule = () => {
    if (pending) return;
    pending = new Map();
    for (const grid of document.querySelectorAll(".video-grid")) {
      const scroller = scrollerOf(grid);
      if (scroller && !pending.has(scroller)) {
        pending.set(scroller, lastScroll.get(scroller) ?? scroller.scrollTop);
      }
    }
    requestAnimationFrame(() => {
      const scrollBefore = pending;
      pending = null;
      measure(scrollBefore);
    });
  };

  new MutationObserver((records) => {
    if (
      records.some((record) => [...record.addedNodes, ...record.removedNodes].some(containsCards))
    ) {
      schedule();
    }
  }).observe(document.body, { childList: true, subtree: true });
  window.addEventListener("resize", () => measure(), { passive: true });
  measure();
})();
