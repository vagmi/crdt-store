import { expect, test } from "@playwright/test";

test("save versions and preview them read-only", async ({ page }) => {
  const id = `e2e-history-${Date.now()}`;
  await page.goto("/");
  await page.waitForLoadState("networkidle");
  await page.getByLabel("Document id").fill(id);
  await page.getByRole("button", { name: "New document" }).click();
  await expect(page).toHaveURL(new RegExp(`/d/${id}$`));
  const status = page.getByTestId("sync-status");
  await expect(status).toHaveText("Saved");
  // Lexical hands edits to Yjs asynchronously after the keystrokes, so "Saved" can show
  // briefly before the last edit was even sent. Let it settle before relying on it.
  const settled = async () => {
    await page.waitForTimeout(300);
    await expect(status).toHaveText("Saved");
  };
  await expect(page.getByText("No versions yet.")).toBeVisible();

  const editor = page.locator(".editor-content");
  await editor.click();
  await page.getByRole("button", { name: "H1" }).click();
  await page.keyboard.type("Draft title");
  await page.keyboard.press("Enter");
  await page.keyboard.type("Some ");
  await page.getByRole("button", { name: "B", exact: true }).click();
  await page.keyboard.type("bold");
  await page.getByRole("button", { name: "B", exact: true }).click();
  await page.keyboard.type(" text");
  await settled();

  // The server may also save versions on its own (maintenance), so go by the version
  // number each save reports rather than by counting the list.
  const history = page.getByRole("region", { name: "Version history" });
  const saveVersion = async () => {
    const saved = page.waitForResponse(
      (r) => r.request().method() === "POST" && r.url().includes(`/d/${id}`),
    );
    await history.getByRole("button", { name: "Save version" }).click();
    await saved;
    await expect(history.getByRole("button", { name: "Save version" })).toBeEnabled();
    const text = await history.getByRole("status").innerText();
    return Number(/Saved version (\d+)/.exec(text)?.[1]);
  };
  const first = await saveVersion();
  expect(first).toBeGreaterThan(0);
  await expect(history.getByRole("link", { name: `Version ${first}`, exact: true })).toBeVisible();

  // Saving again without changes does not add a version.
  expect(await saveVersion()).toBeNaN();
  await expect(history.getByRole("status")).toHaveText("No changes since the last version");

  // Edit, save a second version.
  await editor.click();
  await page.keyboard.press("Control+End");
  await page.keyboard.press("Meta+ArrowDown");
  await page.keyboard.press("Enter");
  await page.keyboard.type("Added later");
  await settled();
  const second = await saveVersion();
  expect(second).toBeGreaterThan(first);

  // The first version shows the first draft, with formatting, and not the later edit.
  await history.getByRole("link", { name: `Version ${first}`, exact: true }).click();
  await expect(page.getByText("(read-only)")).toBeVisible();
  const preview = page.locator(".editor-content");
  await expect(preview.locator("h1")).toHaveText("Draft title");
  await expect(preview.locator("strong")).toHaveText("bold");
  await expect(preview).toContainText("Some bold text");
  await expect(preview).not.toContainText("Added later");

  // The second one has it.
  await page.goBack();
  await history.getByRole("link", { name: `Version ${second}`, exact: true }).click();
  await expect(page.locator(".editor-content")).toContainText("Added later");

  // Clean up.
  await page.goto("/");
  page.on("dialog", (d) => d.accept());
  await page.locator("li", { hasText: id }).getByRole("button", { name: "Delete" }).click();
  await expect(page.locator("li", { hasText: id })).toHaveCount(0);
});
