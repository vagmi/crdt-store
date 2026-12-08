import { type Page, expect, test } from "@playwright/test";

const editor = (page: Page) => page.locator(".editor-content");
const status = (page: Page) => page.getByTestId("sync-status");

test("two browsers edit the same document live and it persists", async ({ browser }) => {
  const id = `e2e-${Date.now()}`;

  // Create the doc through the UI.
  const a = await (await browser.newContext()).newPage();
  await a.goto("/");
  // Let React hydrate first, or the typed id can be lost.
  await a.waitForLoadState("networkidle");
  await a.getByLabel("Document id").fill(id);
  await a.getByRole("button", { name: "New document" }).click();
  await expect(a).toHaveURL(new RegExp(`/d/${id}$`));
  await expect(status(a)).toHaveText("Saved");

  // A second, independent browser joins.
  const b = await (await browser.newContext()).newPage();
  await b.goto(`/d/${id}`);
  await expect(status(b)).toHaveText("Saved");
  await expect(b.locator("[title$='(you)']")).toHaveCount(1);
  await expect(b.locator("span[title]").filter({ hasNotText: "(you)" })).toHaveCount(1, { timeout: 10_000 });

  // A types; B sees it.
  await editor(a).click();
  await a.keyboard.type("Hello from A");
  await expect(editor(b)).toContainText("Hello from A");
  await expect(status(a)).toHaveText("Saved");

  // B types; A sees it.
  await editor(b).click();
  await b.keyboard.press("End");
  await b.keyboard.type(" and B");
  await expect(editor(a)).toContainText("Hello from A and B");

  // Formatting goes through the toolbar and syncs too.
  await editor(a).click();
  await a.keyboard.press("Enter");
  await a.getByRole("button", { name: "H1" }).click();
  await a.keyboard.type("A heading");
  await expect(editor(b).locator("h1")).toHaveText("A heading");
  await expect(status(a)).toHaveText("Saved");
  await expect(status(b)).toHaveText("Saved");

  // A fresh page load reads it back from the server.
  const c = await (await browser.newContext()).newPage();
  await c.goto(`/d/${id}`);
  await expect(editor(c)).toContainText("Hello from A and B");
  await expect(editor(c).locator("h1")).toHaveText("A heading");

  // Clean up.
  await c.goto("/");
  c.on("dialog", (d) => d.accept());
  await c.locator("li", { hasText: id }).getByRole("button", { name: "Delete" }).click();
  await expect(c.locator("li", { hasText: id })).toHaveCount(0);
});
