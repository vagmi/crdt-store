import { type Page, expect } from "@playwright/test";

export const editor = (page: Page) => page.locator(".editor-content");
export const status = (page: Page) => page.getByTestId("sync-status");

/** Waits for edits to reach the server (Lexical hands them to Yjs asynchronously). */
export async function settled(page: Page) {
  await page.waitForTimeout(300);
  await expect(status(page)).toHaveText("Saved");
}

/** Creates a document from the rail's New tab and waits for the editor. */
export async function createDoc(page: Page, id: string) {
  await page.goto("/");
  // Let React hydrate first, or typed input can be lost.
  await page.waitForLoadState("networkidle");
  await page.getByRole("button", { name: "New document" }).click();
  await page.getByLabel("Name (optional)").fill(id);
  await page.getByRole("button", { name: "Create" }).click();
  await expect(page).toHaveURL(new RegExp(`/d/${id}$`));
  await expect(status(page)).toHaveText("Saved");
}

/** Deletes a document from the Documents panel (open by default on the home page). */
export async function deleteDoc(page: Page, id: string) {
  await page.goto("/");
  await page.waitForLoadState("networkidle");
  page.once("dialog", (d) => d.accept());
  await page.getByRole("button", { name: `Delete ${id}` }).click();
  await expect(page.getByRole("link", { name: new RegExp(id) })).toHaveCount(0);
}

/** Opens the History tab and returns its region. */
export async function openHistory(page: Page) {
  await page.getByRole("button", { name: "Version history" }).click();
  return page.getByRole("region", { name: "Version history" });
}

/** Clicks "Save version" and returns the saved version number (NaN if unchanged). */
export async function saveVersion(page: Page, id: string) {
  const history = page.getByRole("region", { name: "Version history" });
  const saved = page.waitForResponse(
    (r) => r.request().method() === "POST" && r.url().includes(`/d/${id}/versions`),
  );
  await history.getByRole("button", { name: "Save version" }).click();
  await saved;
  await expect(history.getByRole("button", { name: "Save version" })).toBeEnabled();
  const text = await history.getByRole("status").innerText();
  return Number(/Saved version (\d+)/.exec(text)?.[1]);
}

/** Selects `n` characters ending `back` characters before the caret. */
export async function selectBack(page: Page, back: number, n: number) {
  for (let i = 0; i < back; i++) await page.keyboard.press("ArrowLeft");
  await page.keyboard.down("Shift");
  for (let i = 0; i < n; i++) await page.keyboard.press("ArrowLeft");
  await page.keyboard.up("Shift");
}
