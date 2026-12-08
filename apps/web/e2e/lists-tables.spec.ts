import { expect, test } from "@playwright/test";
import { createDoc, deleteDoc, editor, openHistory, saveVersion, settled, status } from "./helpers";

test("Tab nests list items and Shift+Tab lifts them out", async ({ browser }) => {
  const id = `e2e-lists-${Date.now()}`;
  const a = await (await browser.newContext()).newPage();
  await createDoc(a, id);
  const b = await (await browser.newContext()).newPage();
  await b.goto(`/d/${id}`);
  await expect(status(b)).toHaveText("Saved");

  await editor(a).click();
  const kb = a.keyboard;
  await kb.type("- one");
  await kb.press("Enter");
  await kb.press("Tab");
  await kb.type("two");
  await kb.press("Enter");
  await kb.press("Tab");
  await kb.type("three");
  await kb.press("Enter");
  await kb.press("Shift+Tab");
  await kb.type("four");
  await kb.press("Enter");
  await kb.press("Shift+Tab");
  await kb.type("five");
  await kb.press("Enter");
  await kb.press("Enter");
  await kb.type("1. first");
  await kb.press("Enter");
  await kb.press("Tab");
  await kb.type("nested");

  for (const page of [a, b]) {
    const ed = editor(page);
    // Depth 1, 2, 3 bullets; four is back at depth 2, five at depth 1.
    await expect(ed.locator(":scope > ul > li").filter({ hasText: /^one$/ })).toHaveCount(1);
    await expect(ed.locator(":scope > ul > li > ul > li").filter({ hasText: /^two$/ })).toHaveCount(1);
    await expect(ed.locator(":scope > ul > li > ul > li > ul > li").filter({ hasText: /^three$/ })).toHaveCount(1);
    await expect(ed.locator(":scope > ul > li > ul > li").filter({ hasText: /^four$/ })).toHaveCount(1);
    await expect(ed.locator(":scope > ul > li").filter({ hasText: /^five$/ })).toHaveCount(1);
    await expect(ed.locator(":scope > ol > li > ol > li").filter({ hasText: /^nested$/ })).toHaveCount(1);
  }

  // Tab outside a list is left alone (focus can still leave the editor).
  await kb.press("Enter");
  await kb.press("Shift+Tab");
  await kb.press("Enter");
  await kb.type("plain paragraph");
  await kb.press("Tab");
  await expect(editor(a).locator(":scope > p").filter({ hasText: "plain paragraph" })).toHaveCount(1);

  await settled(a);
  await deleteDoc(a, id);
});

test("insert and edit a table", async ({ browser }) => {
  const id = `e2e-tables-${Date.now()}`;
  const a = await (await browser.newContext()).newPage();
  await createDoc(a, id);
  const b = await (await browser.newContext()).newPage();
  await b.goto(`/d/${id}`);
  await expect(status(b)).toHaveText("Saved");

  await editor(a).click();
  await a.keyboard.type("Team");
  await a.keyboard.press("Enter");

  // "+" beside the empty line inserts a table in its place.
  await a.mouse.move(5, 5);
  await a.getByRole("button", { name: "Insert" }).click();
  await a.getByRole("menuitem", { name: "Table" }).click();
  const table = editor(a).locator("table");
  await expect(table.locator("tr")).toHaveCount(3);
  await expect(table.locator("th")).toHaveCount(3);
  await expect(table.locator("td")).toHaveCount(6);
  // The empty line was replaced: the table directly follows "Team".
  await expect(editor(a).locator(":scope > p + table")).toHaveCount(1);
  await expect(editor(a).locator(":scope > p").first()).toHaveText("Team");

  // Tab moves between cells.
  for (const cell of ["Name", "Role", "Since", "Ada", "Engineer", "1843"]) {
    await a.keyboard.type(cell);
    await a.keyboard.press("Tab");
  }
  await expect(table.locator("th").nth(1)).toHaveText("Role");
  await expect(table.locator("td").nth(2)).toHaveText("1843");

  // The other browser sees it.
  await expect(editor(b).locator("th").nth(0)).toHaveText("Name");
  await expect(editor(b).locator("td").nth(1)).toHaveText("Engineer");

  // Table tools.
  await table.locator("td").first().click();
  const tools = a.getByRole("toolbar", { name: "Table" });
  await tools.getByRole("button", { name: "+ Row" }).click();
  await expect(table.locator("tr")).toHaveCount(4);
  await tools.getByRole("button", { name: "+ Column" }).click();
  await expect(table.locator("tr").first().locator("th, td")).toHaveCount(4);
  await tools.getByRole("button", { name: "− Column" }).click();
  await expect(table.locator("tr").first().locator("th, td")).toHaveCount(3);
  // "− Row" removes the row the caret is in; put it in the row added above.
  await table.locator("tr").nth(2).locator("td").first().click();
  await tools.getByRole("button", { name: "− Row" }).click();
  await expect(table.locator("tr")).toHaveCount(3);
  await expect(editor(b).locator("tr")).toHaveCount(3);

  // A saved version renders the table.
  await settled(a);
  await openHistory(a);
  const seq = await saveVersion(a, id);
  await a.goto(`/d/${id}/v/${seq}`);
  const preview = a.locator(".editor-content table");
  await expect(preview.locator("th")).toHaveText(["Name", "Role", "Since"]);
  await expect(preview.locator("td").nth(1)).toHaveText("Engineer");

  // Deleting the table leaves an empty line.
  await a.goto(`/d/${id}`);
  await editor(a).locator("td").first().click();
  await a.getByRole("toolbar", { name: "Table" }).getByRole("button", { name: "Delete table" }).click();
  await expect(editor(a).locator("table")).toHaveCount(0);
  await expect(editor(b).locator("table")).toHaveCount(0);

  await settled(a);
  await deleteDoc(a, id);
});
