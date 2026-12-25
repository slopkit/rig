// Runs a published page's pull-count script and prints what a visitor then
// sees, as a JSON list of `<element> <name or "all">[:<tag>] = <text>`. Run by
// the tests in `rig-cli/src/registry/card_html.rs`.
//
//   bun shown-pulls.mjs [<endpoint body>] < page.html
//
// Without a body the request fails. The page is parsed with bun's
// HTMLRewriter, so only what the script and the page's two hiding rules use of
// the DOM is modelled: `hidden`, and the `pulls-col` cells of a version table
// that lacks `has-pulls`.
const html = await Bun.stdin.text();
const body = process.argv[2];

const nodes = [];
let table = null;
let script = "";

await new HTMLRewriter()
  .on("table", {
    element(el) {
      table = { classList: new Set((el.getAttribute("class") ?? "").split(" ")) };
      el.onEndTag(() => {
        table = null;
      });
    },
  })
  .on("[data-pulls], .pulls-col", {
    element(el) {
      const owner = table;
      const attributes = Object.fromEntries(el.attributes);
      const node = {
        localName: el.tagName,
        counted: "data-pulls" in attributes,
        column: (attributes.class ?? "").split(" ").includes("pulls-col"),
        table: owner,
        dataset: { kind: attributes["data-kind"], name: attributes["data-name"], tag: attributes["data-tag"] },
        hidden: "hidden" in attributes,
        textContent: "",
        value: attributes.value,
        setAttribute(key, value) {
          this[key] = value;
        },
        closest: (selector) => (selector === "table" ? owner : null),
      };
      nodes.push(node);
    },
    text(chunk) {
      nodes.at(-1).textContent += chunk.text;
    },
  })
  .on('script[type="module"]', {
    text(chunk) {
      script += chunk.text;
    },
  })
  .transform(new Response(html))
  .text();

const document = { querySelectorAll: () => nodes.filter((node) => node.counted) };
const fetch = async () => {
  if (body === undefined) throw new Error("offline");
  return new Response(body);
};
// The page's other module script is one import statement, which a function body
// cannot hold.
new Function("document", "fetch", script.replace(/^\s*import '[^']*';/, ""))(document, fetch);
await Bun.sleep(10);

const decode = (text) => text.replaceAll("&ndash;", "–");
const shown = nodes.filter((node) => !node.hidden && !(node.column && !node.table.classList.has("has-pulls")));
console.log(
  JSON.stringify(
    shown.map(({ localName, counted, dataset, textContent, value }) => {
      const label = counted ? ` ${dataset.name ?? "all"}${dataset.tag ? `:${dataset.tag}` : ""}` : "";
      return `${localName}${label} = ${decode(localName === "vk-stat" ? value : textContent)}`;
    }),
  ),
);
