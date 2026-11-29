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
