/**
 * Trigger templates render for a machine, not a browser: a Slack mention that
 * contains `<@U1>`, `&` or quotes must reach the harness (and a `respond` body)
 * byte-for-byte.
 */
import { describe, expect, test } from "bun:test";
import { renderTemplate } from "../src/triggers/mustache.ts";

const ctx = (payload: unknown) => ({
  payload,
  headers: { "x-probe": "a<b>c" },
  query: new URLSearchParams("session=a&b=1"),
  body: JSON.stringify(payload),
});

describe("trigger template rendering", () => {
  test("payload text is not HTML-escaped", () => {
    const text = `<@U0ABC> review "MR !42" & ship it — 5 > 3`;
    expect(
      renderTemplate("{{payload.event.text}}", ctx({ event: { text } })),
    ).toBe(text);
  });

  test("headers, query and raw body are not HTML-escaped", () => {
    expect(renderTemplate("{{headers.x-probe}}", ctx({}))).toBe("a<b>c");
    expect(renderTemplate("{{query.session}}", ctx({}))).toBe("a");
    const payload = { challenge: 'a"b&c' };
    expect(renderTemplate("{{body}}", ctx(payload))).toBe(
      JSON.stringify(payload),
    );
  });

  test("a respond body stays valid JSON with a quoted challenge", () => {
    const rendered = renderTemplate(
      '{"challenge":"{{payload.challenge}}"}',
      ctx({ challenge: "abc&def" }),
    );
    expect(JSON.parse(rendered)).toEqual({ challenge: "abc&def" });
  });

  test("triple mustache and sections still work", () => {
    expect(
      renderTemplate(
        "{{#payload.event}}[{{{text}}}]{{/payload.event}}{{^payload.missing}}none{{/payload.missing}}",
        ctx({ event: { text: "a&b" } }),
      ),
    ).toBe("[a&b]none");
  });

  test("missing paths render empty", () => {
    expect(renderTemplate("x{{payload.nope.deep}}y", ctx({}))).toBe("xy");
  });
});
