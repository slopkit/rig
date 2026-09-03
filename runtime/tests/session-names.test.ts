import { describe, expect, test } from "bun:test";
import {
  allocateSessionName,
  imageNameBase,
  SESSION_NAME_SERIES,
} from "../src/session-names.ts";

describe("imageNameBase", () => {
  test("keeps a bare image name", () => {
    expect(imageNameBase("unslop")).toBe("unslop");
  });

  test("strips a tag and path", () => {
    expect(imageNameBase("s3://bucket/agents/unslop@0.1.0")).toBe("unslop");
  });

  test("uses the agent name, not a :tag", () => {
    expect(imageNameBase("repo.slopkit.dev/agents/deepwriter:latest")).toBe(
      "deepwriter",
    );
    expect(
      imageNameBase("https://repo.slopkit.dev/agents/deepwriter:latest"),
    ).toBe("deepwriter");
    expect(
      imageNameBase("https://repo.slopkit.dev/agents/deepwriter@latest"),
    ).toBe("deepwriter");
  });

  test("does not treat a URL port as the name", () => {
    expect(imageNameBase("https://host:443/agents/deepwriter")).toBe(
      "deepwriter",
    );
  });
});

describe("allocateSessionName", () => {
  test("first session is the image name", () => {
    expect(allocateSessionName("unslop", [])).toBe("unslop");
  });

  test("collisions walk the NATO series", () => {
    expect(allocateSessionName("unslop", ["unslop"])).toBe("unslop-alpha");
    expect(allocateSessionName("unslop", ["unslop", "unslop-alpha"])).toBe(
      "unslop-bravo",
    );
    expect(
      allocateSessionName("unslop", ["unslop", "unslop-alpha", "unslop-bravo"]),
    ).toBe("unslop-charlie");
  });

  test("after zulu, appends another NATO word", () => {
    const taken = ["unslop", ...SESSION_NAME_SERIES.map((w) => `unslop-${w}`)];
    expect(allocateSessionName("unslop", taken)).toBe("unslop-alpha-alpha");
    expect(
      allocateSessionName("unslop", [...taken, "unslop-alpha-alpha"]),
    ).toBe("unslop-alpha-bravo");
  });

  test("skips holes so a freed name is reused in order", () => {
    expect(allocateSessionName("unslop", ["unslop", "unslop-bravo"])).toBe(
      "unslop-alpha",
    );
  });
});
