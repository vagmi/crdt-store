import { expect, test } from "@playwright/test";
import { createDoc, deleteDoc, editor, openHistory, saveVersion, selectBack, settled, status } from "./helpers";

test("add, see, follow and remove links", async ({ browser }) => {
  const id = `e2e-links-${Date.now()}`;
  const a = await (await browser.newContext()).newPage();
  await createDoc(a, id);

  const b = await (await browser.newContext()).newPage();
  await b.goto(`/d/${id}`);
  await expect(status(b)).toHaveText("Saved");

  await editor(a).click();
  await a.keyboard.type("Read the docs please");
  await selectBack(a, " please".length, "docs".length);

  // The link button turns the toolbar into a URL field.
  const toolbar = a.getByRole("toolbar", { name: "Formatting" });
  await toolbar.getByRole("button", { name: "Link" }).click();
  const field = toolbar.getByLabel("Link URL");
  await expect(field).toBeFocused();

  // Unsafe or nonsense URLs are refused.
  await field.fill("javascript:alert(1)");
  await field.press("Enter");
  await expect(toolbar.getByRole("alert")).toHaveText("Not a valid link");
  await expect(editor(a).locator("a")).toHaveCount(0);

  // A bare domain gets https://.
  await field.fill("example.com/docs");
  await field.press("Enter");
  const linkA = editor(a).locator("a");
  await expect(linkA).toHaveText("docs");
  await expect(linkA).toHaveAttribute("href", "https://example.com/docs");
  await settled(a);

  // The other browser sees it.
  await expect(editor(b).locator("a")).toHaveAttribute("href", "https://example.com/docs");

  // Caret inside the link: a popover shows where it goes.
  await linkA.click();
  const popover = a.getByRole("dialog", { name: "Link" });
  await expect(popover.getByRole("link")).toHaveAttribute("href", "https://example.com/docs");
  await expect(popover.getByRole("link")).toHaveAttribute("target", "_blank");

  // Remove it from the popover.
  await popover.getByRole("button", { name: "Remove" }).click();
  await expect(editor(a).locator("a")).toHaveCount(0);
  await expect(editor(a)).toContainText("Read the docs please");
  await expect(editor(b).locator("a")).toHaveCount(0);
  await expect(popover).toBeHidden();

  // Markdown shortcut.
  await editor(a).click();
  for (let i = 0; i < 30; i++) await a.keyboard.press("ArrowRight");
  await a.keyboard.type(" or see [the site](https://example.org/)");
  await expect(editor(a).locator("a")).toHaveText("the site");
  await expect(editor(a).locator("a")).toHaveAttribute("href", "https://example.org/");

  // The link button on linked text removes the link.
  await editor(a).locator("a").dblclick();
  await expect(toolbar.getByRole("button", { name: "Remove link" })).toBeVisible();
  await toolbar.getByRole("button", { name: "Remove link" }).click();
  await expect(editor(a).locator("a")).toHaveCount(0);

  // Re-link and save a version: the preview renders the link.
  await editor(a).click();
  for (let i = 0; i < 60; i++) await a.keyboard.press("ArrowRight");
  await selectBack(a, 0, "site".length);
  await toolbar.getByRole("button", { name: "Link" }).click();
  await toolbar.getByLabel("Link URL").fill("https://example.net/");
  await toolbar.getByLabel("Link URL").press("Enter");
  await expect(editor(a).locator("a")).toHaveText("site");
  await settled(a);
  await openHistory(a);
  const seq = await saveVersion(a, id);
  expect(seq).toBeGreaterThan(0);
  await a.goto(`/d/${id}/v/${seq}`);
  const previewLink = a.locator(".editor-content a");
  await expect(previewLink).toHaveText("site");
  await expect(previewLink).toHaveAttribute("href", "https://example.net/");
  await expect(previewLink).toHaveAttribute("rel", "noopener noreferrer");

  await deleteDoc(a, id);
});
