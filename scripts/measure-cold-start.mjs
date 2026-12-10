// Times Tawny from a cold launch to the first feed card on screen, for the
// release-to-feed comparisons (docs/android-performance.md).
//
//   node scripts/measure-cold-start.mjs <label> [--runs 5] [--serial S] [--package P]
//
// Each run stops the app, starts it with `am start`, and polls the page over
// the WebView's DevTools socket until a feed card exists. The polling costs
// the same in either build; the times include the WebView starting, the page
// loading and its first data.
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const args = process.argv.slice(2);
const label = args[0];
const option = (name, fallback) => (args.includes(name) ? args[args.indexOf(name) + 1] : fallback);
const runs = Number(option("--runs", "5"));
const pkg = option("--package", "net.gateway3.tawny");
const serial = option("--serial", null);
const adb = (...rest) =>
  execFileSync("adb", [...(serial ? ["-s", serial] : []), ...rest], { encoding: "utf8" }).trim();
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function cardsShown() {
  const pid = adb("shell", "pidof", pkg).split(/\s+/)[0];
  if (!pid) return false;
  const socket = adb("shell", "cat", "/proc/net/unix").match(
    new RegExp(`@(webview_devtools_remote_${pid})\\b`),
  )?.[1];
  if (!socket) return false;
  adb("forward", "tcp:9335", `localabstract:${socket}`);
  const pages = await (await fetch("http://127.0.0.1:9335/json")).json().catch(() => []);
  const page = pages.find(
    (p) => p.type === "page" && /^http:\/\/127\.0\.0\.1|^https:\/\/dioxus/.test(p.url),
  );
  if (!page) return false;
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  const answer = await new Promise((resolve) => {
    const timer = setTimeout(() => resolve(false), 1500);
    ws.onopen = () =>
      ws.send(
        JSON.stringify({
          id: 1,
          method: "Runtime.evaluate",
          params: {
            expression: `document.querySelectorAll(".video-card-swipe img").length`,
            returnByValue: true,
          },
        }),
      );
    ws.onmessage = (message) => {
      clearTimeout(timer);
      resolve((JSON.parse(message.data).result?.result?.value ?? 0) > 0);
    };
    ws.onerror = () => resolve(false);
  });
  ws.close();
  return answer;
}

const times = [];
for (let run = 0; run < runs; run++) {
  adb("shell", "am", "force-stop", pkg);
  await sleep(2000);
  const start = Date.now();
  adb("shell", "monkey", "-p", pkg, "-c", "android.intent.category.LAUNCHER", "1");
  let shown = null;
  while (Date.now() - start < 60_000) {
    if (await cardsShown().catch(() => false)) {
      shown = Date.now() - start;
      break;
    }
    await sleep(100);
  }
  times.push(shown);
  console.log(`${label} cold start #${run + 1}: ${shown ?? "timed out"} ms`);
}
const sorted = times.filter((t) => t != null).sort((a, b) => a - b);
const out = join(root, "test-results", "android-perf");
mkdirSync(out, { recursive: true });
writeFileSync(
  join(out, `${label}-cold-start.json`),
  JSON.stringify(
    { label, runs: times, medianMs: sorted[Math.floor(sorted.length / 2)] ?? null },
    null,
    2,
  ),
);
console.log(`median ${sorted[Math.floor(sorted.length / 2)]} ms`);
