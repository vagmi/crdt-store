import { expect, test } from "@playwright/test";
import { createDoc, deleteDoc, editor } from "./helpers";

test("theme toggle, zen fading and block counts", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const id = `e2e-zen-${Date.now()}`;
  await createDoc(page, id);
  const html = page.locator("html");

  // Theme: toggle to dark, survives a reload, and back.
  const wasDark = (await html.getAttribute("class"))?.includes("dark") ?? false;
  await page.getByRole("button", { name: wasDark ? "Switch to light" : "Switch to dark" }).click();
  await expect(html).toHaveClass(wasDark ? /^(?!.*dark)/ : /dark/);
  await page.reload();
  await expect(html).toHaveClass(wasDark ? /^(?!.*dark)/ : /dark/);
  await page.getByRole("button", { name: wasDark ? "Switch to dark" : "Switch to light" }).click();
  await expect(html).toHaveClass(wasDark ? /dark/ : /^(?!.*dark)/);

  // Zen: typing fades the chrome, moving the mouse brings it back.
  const rail = page.getByRole("navigation", { name: "Workspace" });
  await editor(page).click();
  await page.keyboard.type("Hello quiet world");
  await expect(html).toHaveAttribute("data-typing", "");
  await expect(rail).toHaveCSS("opacity", "0");
  await page.mouse.move(200, 200);
  await page.mouse.move(260, 260);
  await expect(html).not.toHaveAttribute("data-typing");
  await expect(rail).toHaveCSS("opacity", "1");

  // Hovering a paragraph shows its counts.
  await page.keyboard.press("Enter");
  await page.keyboard.type("One two");
  await page.mouse.move(10, 10);
  await editor(page).locator("p").first().hover();
  const stats = page.getByTestId("block-stats");
  await expect(stats).toContainText("3 words");
  await expect(stats).toContainText("17 characters");
  await editor(page).locator("p").nth(1).hover();
  await expect(stats).toContainText("2 words");
  await expect(stats).toContainText("7 characters");
  await page.mouse.move(5, 450);
  await expect(stats).toHaveCount(0);

  await deleteDoc(page, id);
});
