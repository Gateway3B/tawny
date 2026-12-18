(() => {
  const key = Symbol.for("tawny.video-grid-motion");
  if (window[key]) return;
  window[key] = true;

  const grids = new Map();
  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
  const timing = { duration: 240, easing: "cubic-bezier(0.2, 0, 0, 1)" };
  const containsCards = (node) =>
    node.nodeType === 1 &&
    (node.matches(".video-card-frame, .video-grid") ||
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

  // A card's identity across re-renders: a refetch draws a moved card as a
  // new element, in this grid or the next page's.
  const identity = (node) => node.dataset.scrollAnchor ?? node;
  // Cards taken out lately, so putting one back (undo) still animates.
  const removedAt = new Map();
  const RESTORE_WINDOW = 15000;

  // Only removals (and their undo) are animated. A video the feed had not
  // shown before arriving ahead of ones it had - new uploads on top - pushes
  // every card after it a place along, across every page's grid, and there
  // scroll memory holds the view still instead. Sliding all of them a column
  // across while the page underneath was corrected made the feed jump. New
  // cards after every known one (the next page) move nothing.
  //
  // A refetch is not a removal either. The feed's pages are separate reads
  // that land one at a time, so a page that lands before the one below it has
  // pushed its last cards nowhere for a moment, and pulls in cards the page
  // above still shows. Read as removals, those slid every card after them, a
  // whole screen at a time far down the feed, while scroll memory was holding
  // the view still. A removal shrinks the list and an undo grows it back; a
  // reshuffle moves as many cards out as in.
  function holdStill(grids) {
    const now = Date.now();
    for (const [key, time] of removedAt) if (now - time > RESTORE_WINDOW) removedAt.delete(key);
    const known = new Set();
    for (const [, state] of grids) for (const node of state.cards.keys()) known.add(identity(node));
    const present = [...document.querySelectorAll(".video-grid > .video-card-frame")];
    const presentKeys = new Set(present.map(identity));
    let left = 0;
    for (const key of known) {
      if (presentKeys.has(key)) continue;
      left += 1;
      removedAt.set(key, now);
    }
    let came = 0;
    for (const key of presentKeys) if (!known.has(key)) came += 1;
    if (left === came) return true;
    let fresh = false;
    for (const node of present) {
      const key = identity(node);
      if (!known.has(key) && !removedAt.has(key)) fresh = true;
      else if (known.has(key) && fresh) return true;
    }
    return false;
  }

  function measure(scrollBefore = new Map()) {
    // Before forgetting grids that left: a refetch can redraw a whole page.
    const still = holdStill(grids);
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
          .filter((node) => node.matches(".video-card-frame"))
          .map((node) => [node, { x: node.offsetLeft, y: node.offsetTop }]),
      );
      const changed =
        previous &&
        (previous.cards.size !== cards.size ||
          [...previous.cards.keys()].some((node) => !cards.has(node)));
      // A resize gets a fresh baseline.
      if (
        changed &&
        !still &&
        previous.width === grid.clientWidth &&
        !reducedMotion.matches &&
        !document.documentElement.dataset.routeTransition
      ) {
        // How far the grid moved on screen: the view scrolled by scroll
        // memory, or clamped by a shorter page, and anything above it.
        const before = scrollBefore.get(scroller) ?? previous.scroll;
        const shift = previous.top - before - (top - scroll);
        for (const [node, position] of cards) {
          const was = previous.cards.get(node);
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
