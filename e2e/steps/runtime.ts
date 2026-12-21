import assert from "node:assert/strict";
import { After, Given, Then, When, type Context } from "@slopkit/hunt";

// The Environment under test. Never committed: RIG_RUNTIME_TOKEN is the
// runtime's administrative token, the one Settings asks for.
function required(name: string): string {
  const value = process.env[name];
  assert.ok(value, `${name} is not set: point it at the runtime under test (see e2e/README.md)`);
  return value;
}
const runtime = () => required("RIG_RUNTIME_URL").replace(/\/+$/, "");
const token = () => required("RIG_RUNTIME_TOKEN");

// What differs between runs and runtimes: the list of Sessions (a shared
// runtime has whatever others started), its counters and version, and this
// Session's name and status.
const MASK = ["#session-list", "#stats-row", ".session-id", "#session-status-chip"];

async function until<T>(what: string, ms: number, probe: () => Promise<T | undefined | false>): Promise<T> {
  const deadline = Date.now() + ms;
  let last: unknown;
  for (;;) {
    try {
      const found = await probe();
      if (found) return found;
    } catch (e) {
      last = e;
    }
    if (Date.now() > deadline) {
      throw new Error(`timed out waiting for ${what}${last ? `: ${(last as Error).message}` : ""}`);
    }
    await new Promise((r) => setTimeout(r, 500));
  }
}

// The chat is a web component with a shadow root: its messages are invisible
// to text selectors, so read the text of every open shadow root.
const DEEP_TEXT = `(() => {
  const out = [];
  const walk = (root) => {
    for (const el of root.querySelectorAll("*")) if (el.shadowRoot) walk(el.shadowRoot);
    out.push(root.textContent ?? "");
  };
  walk(document);
  return out.join("\\n");
})()`;
const pageText = (ctx: Context) => ctx.browser.eval<string>(DEEP_TEXT);

async function seeScreen(ctx: Context, screen: string, state?: string) {
  // The kit animates its dialogs and a saved token reloads the page: take the
  // screenshot once the page is loaded and has been still for a moment.
  await until("the page to load", 30_000, async () =>
    (await ctx.browser.eval<string>("document.readyState")) === "complete",
  );
  await new Promise((r) => setTimeout(r, 500));
  await ctx.screen(screen, state, { mask: MASK });
}

Given("the runtime's Sessions page is open", async (ctx) => {
  await ctx.browser.open(`${runtime()}/`);
  await ctx.browser.waitFor({ css: "h1.hero-title" });
});

Then("they see the {string} Screen", (ctx, screen: string) => seeScreen(ctx, screen));
Then("they see the {string} Screen in state {string}", (ctx, screen: string, state: string) =>
  seeScreen(ctx, screen, state),
);

When("they open Settings", async (ctx) => {
  // The page has a second Settings button in the start form's hint.
  await ctx.browser.click({ role: "button", name: "Settings" });
  await ctx.browser.waitFor({ css: "#api-token" });
});

When("they enter the runtime token", async (ctx) => {
  await ctx.browser.fill({ label: "API token" }, token());
  await ctx.browser.click({ role: "button", name: "Save" });
  // Saved: the page reloads with the start form enabled.
  await ctx.browser.waitFor({ css: ".start-btn:not([disabled])" });
  await until("the Settings dialog to close", 10_000, async () =>
    ctx.browser.eval<boolean>(`!document.getElementById("settings")?.hasAttribute("open")`),
  );
});

When("they start a Session of the {string} agent", async (ctx, agent: string) => {
  // The UI kit loads from its CDN and the list from the runtime's catalog, so
  // the picker can still be inert or empty right after the page loads: retry
  // the whole pick until the option is there to click.
  await until(`${agent} in the agent list`, 60_000, async () => {
    await ctx.browser.click({ role: "combobox", name: "Agent" });
    await ctx.browser.fill({ role: "combobox", name: "Agent" }, agent);
    await ctx.browser.click({ role: "option", name: agent });
    return true;
  });
  await ctx.browser.click({ role: "button", name: "Start" });
  await ctx.browser.waitFor({ url: "**/sessions/*" });
  // A first start can pull the image, so give it time. The chat takes input
  // once the Session is up.
  await until("the Session to be up", 5 * 60_000, async () => {
    const status = (await ctx.browser.text("#session-status-chip")).trim();
    assert.notEqual(status, "failed", "the Session failed to start");
    return status === "running" || status === "idle";
  });
  const path = new URL(await ctx.browser.url()).pathname;
  ctx.state.sessionPath = path;
});

When("they write {string} in the chat", async (ctx, message: string) => {
  await ctx.browser.fill({ role: "textbox", name: "Message" }, message);
  await ctx.browser.click({ role: "button", name: "Send" });
  await until("the message to appear in the chat", 30_000, async () =>
    (await pageText(ctx)).includes(message),
  );
});

Then("the agent replies {string}", async (ctx, reply: string) => {
  // The echo agent answers with a Session turn of scripted updates.
  await until(`the agent to reply "${reply}"`, 60_000, async () => (await pageText(ctx)).includes(reply));
});

When("they enter a wrong runtime token", async (ctx) => {
  await ctx.browser.fill({ label: "API token" }, "wrong-runtime-token");
  await ctx.browser.click({ role: "button", name: "Save" });
  // The runtime saves the offered token and reloads with Settings open saying
  // it is refused; wait for that page to replace the first one.
  await until("the runtime to refuse the token", 10_000, async () => {
    if ((await ctx.browser.eval<string>("document.readyState")) !== "complete") return false;
    return (await ctx.browser.text(".token-status")).trim() === "Token is invalid.";
  });
});

Then("the start form stays disabled", async (ctx) => {
  const disabled = await ctx.browser.eval<{
    agent: boolean;
    prompt: boolean;
    env: boolean;
    start: boolean;
  }>(`(() => ({
    agent: !!document.querySelector("#start-agent-combo")?.hasAttribute("disabled"),
    prompt: !!document.querySelector("#start-prompt")?.disabled,
    env: !!document.querySelector("#start-env")?.disabled,
    start: !!document.querySelector(".start-btn")?.disabled,
  }))()`);
  assert.deepEqual(disabled, { agent: true, prompt: true, env: true, start: true });
});

// Leave nothing running on the runtime: stop the Session the way the Stop
// button does, minus its confirm dialog.
After(async (ctx) => {
  const path = ctx.state.sessionPath as string | undefined;
  if (!path) return;
  await ctx.browser.eval(
    `fetch(${JSON.stringify(`${path}/stop`)}, { method: "POST", credentials: "same-origin", redirect: "manual" }).then(() => "stopped")`,
  );
});
