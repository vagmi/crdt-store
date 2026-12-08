import { describe, expect, it } from "vitest";
import { isSafeLink, normalizeLink } from "./links";

describe("normalizeLink", () => {
  it.each([
    ["https://example.com/a?b=1#c", "https://example.com/a?b=1#c"],
    ["example.com", "https://example.com/"],
    ["example.com/docs", "https://example.com/docs"],
    ["//example.com", "https://example.com/"],
    ["  http://example.com  ", "http://example.com/"],
    ["ada@example.com", "mailto:ada@example.com"],
    ["mailto:ada@example.com", "mailto:ada@example.com"],
    ["localhost:3000", null], // "localhost:" parses as a scheme
    ["http://localhost:3000/x", "http://localhost:3000/x"],
  ])("%s → %s", (input, expected) => {
    expect(normalizeLink(input)).toBe(expected);
  });

  it.each([
    "",
    "   ",
    "javascript:alert(1)",
    "JavaScript:alert(1)",
    "data:text/html,<script>alert(1)</script>",
    "vbscript:msgbox",
    "file:///etc/passwd",
    "not a link",
    "word",
    "https://",
  ])("rejects %j", (input) => {
    expect(normalizeLink(input)).toBeNull();
  });
});

describe("isSafeLink", () => {
  it("allows only http, https and mailto", () => {
    expect(isSafeLink("https://example.com")).toBe(true);
    expect(isSafeLink("http://example.com")).toBe(true);
    expect(isSafeLink("mailto:a@b.co")).toBe(true);
    expect(isSafeLink("javascript:alert(1)")).toBe(false);
    expect(isSafeLink(" javascript:alert(1)")).toBe(false);
    expect(isSafeLink("data:text/html,x")).toBe(false);
    expect(isSafeLink("/relative")).toBe(false);
    expect(isSafeLink("")).toBe(false);
  });
});
