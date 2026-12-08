import { expect, test } from "@playwright/test";
import { createDoc, deleteDoc, openHistory, saveVersion, settled } from "./helpers";

test("save versions and preview them read-only", async ({ page }) => {
  const id = `e2e-history-${Date.now()}`;
  await createDoc(page, id);
  const history = await openHistory(page);
  await expect(history.getByText("No versions yet.")).toBeVisible();
  await page.getByRole("button", { name: "Close panel" }).click();

  const editor = page.locator(".editor-content");
  await editor.click();
  await page.keyboard.type("# Draft title");
  await page.keyboard.press("Enter");
  await page.keyboard.type("Some bold text");
  // Select "bold" and use the selection toolbar.
  for (let i = 0; i < " text".length; i++) await page.keyboard.press("ArrowLeft");
  await page.keyboard.down("Shift");
  for (let i = 0; i < "bold".length; i++) await page.keyboard.press("ArrowLeft");
  await page.keyboard.up("Shift");
  const toolbar = page.getByRole("toolbar", { name: "Formatting" });
  await toolbar.getByRole("button", { name: "Bold" }).click();
  await expect(toolbar.getByRole("button", { name: "Bold" })).toHaveAttribute("aria-pressed", "true");
  await expect(editor.locator("strong, .lexkit-text-bold")).toHaveText("bold");
  // Collapse the selection and move to the end of the line ("End" does not move the caret
  // on macOS).
  for (let i = 0; i <= " text".length; i++) await page.keyboard.press("ArrowRight");
  await expect(toolbar).toBeHidden();
  await settled(page);

  // The server may also save versions on its own (maintenance), so go by the version
  // number each save reports rather than by counting the list.
  await openHistory(page);
  const first = await saveVersion(page, id);
  expect(first).toBeGreaterThan(0);
  await expect(history.getByRole("link", { name: new RegExp(`^Version ${first}\\b`) })).toBeVisible();

  // Saving again without changes does not add a version.
  expect(await saveVersion(page, id)).toBeNaN();
  await expect(history.getByRole("status")).toHaveText("No changes since the last version");

  // Edit, save a second version.
  await page.getByRole("button", { name: "Close panel" }).click();
  await editor.click();
  await page.keyboard.press("Control+End");
  await page.keyboard.press("Meta+ArrowDown");
  await page.keyboard.press("Enter");
  await page.keyboard.type("Added later");
  await settled(page);
  await openHistory(page);
  const second = await saveVersion(page, id);
  expect(second).toBeGreaterThan(first);

  // The first version shows the first draft, with formatting, and not the later edit.
  await history.getByRole("link", { name: new RegExp(`^Version ${first}\\b`) }).click();
  await expect(page.getByText("(read-only)")).toBeVisible();
  const preview = page.locator(".editor-content");
  await expect(preview.locator("h1")).toHaveText("Draft title");
  await expect(preview.locator("strong")).toHaveText("bold");
  await expect(preview).toContainText("Some bold text");
  await expect(preview).not.toContainText("Added later");

  // The second one has it.
  await openHistory(page);
  await history.getByRole("link", { name: new RegExp(`^Version ${second}\\b`) }).click();
  await expect(page.locator(".editor-content")).toContainText("Added later");
  await page.getByRole("link", { name: "Back to editing" }).click();
  await expect(page).toHaveURL(new RegExp(`/d/${id}$`));

  await deleteDoc(page, id);
});
