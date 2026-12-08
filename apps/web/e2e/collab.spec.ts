import { expect, test } from "@playwright/test";
import { createDoc, deleteDoc, editor, status } from "./helpers";

test("two browsers edit the same document live and it persists", async ({ browser }) => {
  const id = `e2e-${Date.now()}`;
  const a = await (await browser.newContext()).newPage();
  await createDoc(a, id);

  // A second, independent browser joins.
  const b = await (await browser.newContext()).newPage();
  await b.goto(`/d/${id}`);
  await expect(status(b)).toHaveText("Saved");
  await expect(b.getByTestId("avatar-self")).toHaveCount(1);
  await expect(b.getByTestId("avatar-peer")).toHaveCount(1, { timeout: 10_000 });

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

  // Formatting (a "# " markdown shortcut) syncs too.
  await editor(a).click();
  await a.keyboard.press("End");
  await a.keyboard.press("Enter");
  await a.keyboard.type("# A heading");
  await expect(editor(b).locator("h1")).toHaveText("A heading");
  await expect(status(a)).toHaveText("Saved");
  await expect(status(b)).toHaveText("Saved");

  // A fresh page load reads it back from the server.
  const c = await (await browser.newContext()).newPage();
  await c.goto(`/d/${id}`);
  await expect(editor(c)).toContainText("Hello from A and B");
  await expect(editor(c).locator("h1")).toHaveText("A heading");

  // The document is listed, and can be deleted.
  await deleteDoc(c, id);
});
