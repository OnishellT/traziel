import type { Page } from "@playwright/test";
import {
  choose,
  confirmButton,
  confirmation,
  expect,
  freeSeats,
  nameField,
  notices,
  plan,
  seat,
  seatsIn,
  showtimeLinks,
  summary,
  test,
  ticket,
} from "./cine";

async function expectNoSidewaysScroll(page: Page, screen: string) {
  const { content, viewport } = await page.evaluate(() => ({
    content: Math.max(document.documentElement.scrollWidth, document.body.scrollWidth),
    viewport: window.innerWidth,
  }));
  expect(content, `ancho de «${screen}»`).toBeLessThanOrEqual(viewport);
}

/** Palabras inglesas habituales en una interfaz de reservas; ninguna existe en español. */
const ENGLISH =
  /\b(the|and|your|you|seats?|book(ing)?|movies?|showtimes?|screen|name|confirm(ed)?|back|loading|available|selected|occupied|today|tomorrow|(mon|tues|wednes|thurs|fri|satur|sun)day)\b/i;

async function expectSpanish(page: Page, texts: string[]) {
  await expect(page.locator("html")).toHaveAttribute("lang", "es");
  const body = page.locator("body");
  for (const text of texts) await expect(body).toContainText(text);
  expect(await body.innerText()).not.toMatch(ENGLISH);
  const labels = await page
    .locator("[aria-label]")
    .evaluateAll((elements) => elements.map((element) => element.getAttribute("aria-label")).join("\n"));
  expect(labels).not.toMatch(ENGLISH);
}

/** Los controles visibles no se pisan, no se salen de la página y su texto cabe dentro. */
async function expectControlsFit(page: Page, screen: string) {
  const problems = await page.getByRole("main").evaluate((main) => {
    const controls = [...main.querySelectorAll<HTMLElement>("a, button, input")]
      .map((element) => ({ element, box: element.getBoundingClientRect() }))
      .filter(({ box }) => box.width > 0 && box.height > 0);
    const name = (element: HTMLElement) =>
      (element.getAttribute("aria-label") ?? element.innerText ?? element.id).replace(/\s+/g, " ").trim();
    const found: string[] = [];
    controls.forEach(({ element, box }, index) => {
      if (box.left < -0.5 || box.right > window.innerWidth + 0.5) found.push(`«${name(element)}» se sale de la página`);
      // Se mide el texto pintado: scrollWidth no detecta lo que asoma por un borde sin recorte.
      const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
      while (walker.nextNode()) {
        if (walker.currentNode.parentElement?.closest(".sr-only")) continue;
        const range = document.createRange();
        range.selectNodeContents(walker.currentNode);
        for (const text of range.getClientRects()) {
          if (text.left < box.left - 0.5 || text.right > box.right + 0.5) {
            found.push(`el texto de «${name(element)}» no cabe`);
          }
        }
      }
      for (const other of controls.slice(index + 1)) {
        const wide = Math.min(box.right, other.box.right) - Math.max(box.left, other.box.left);
        const high = Math.min(box.bottom, other.box.bottom) - Math.max(box.top, other.box.top);
        if (wide > 0.5 && high > 0.5) found.push(`«${name(element)}» pisa «${name(other.element)}»`);
      }
    });
    return [...new Set(found)];
  });
  expect(problems, `controles de «${screen}»`).toEqual([]);
}

async function expectFits(page: Page, screen: string) {
  await expectNoSidewaysScroll(page, screen);
  await expectControlsFit(page, screen);
}

for (const viewport of [
  { width: 320, height: 640 },
  { width: 375, height: 812 },
  { width: 767, height: 1024 },
  { width: 768, height: 1024 },
  { width: 820, height: 1180 },
  { width: 900, height: 800 },
  { width: 1024, height: 768 },
  { width: 1280, height: 800 },
]) {
  test(`9. flujo completo a ${viewport.width} px, en español y sin nada cortado ni solapado`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await page.goto("/");
    await expect(page.getByRole("heading", { level: 1, name: "Cartelera" })).toBeVisible();
    await expectSpanish(page, ["Elige una película", "Mayores de 12 años", "Próxima:", "no se cobra nada"]);
    await expectFits(page, "cartelera");

    await page.getByRole("link", { name: "El expreso de las once" }).click();
    await expect(page.getByRole("heading", { level: 1, name: "El expreso de las once" })).toBeVisible();
    await expectSpanish(page, ["Suspense", "Horarios", "Mañana", "Sala 3"]);
    await expectFits(page, "ficha");

    await showtimeLinks(page).last().click();
    await expect(plan(page)).toBeVisible();
    await expectSpanish(page, ["Elige tus butacas", "Pantalla", "Ocupada", "Tu reserva", "por butaca"]);
    await expectFits(page, "plano");

    await confirmButton(page).click();
    await expect(page.getByRole("alert")).toContainText("La reserva no se ha creado");
    await expectSpanish(page, ["Elige al menos una butaca", "Escribe el nombre"]);
    await expectFits(page, "plano con errores");

    const seats = await freeSeats(page, 9);
    await choose(page, seats.slice(0, 8));
    await seat(page, seats[8]!, "libre").click();
    await expect(notices(page)).toContainText("un máximo de 8 butacas");
    await expectSpanish(page, ["8 butacas", "Total"]);
    await expectFits(page, "plano con 8 butacas y aviso");

    // Un nombre largo y sin espacios es lo que más fácilmente ensancha la entrada.
    const name = "Ñ".repeat(80);
    await nameField(page).fill(name);
    await confirmButton(page).click();
    await expect(confirmation(page)).toBeVisible();
    await expect(ticket(page, "Nombre")).toHaveText(name);
    await expectSpanish(page, ["Película", "Fecha", "Butacas", "Código", "Volver a la cartelera"]);
    await expectFits(page, "confirmación");
  });
}

/** El elemento con foco cumple :focus-visible y dibuja un contorno, propio o en su ::after. */
async function expectVisibleFocus(page: Page) {
  const visible = await page.evaluate(() => {
    const element = document.activeElement;
    if (!element || element === document.body || !element.matches(":focus-visible")) return false;
    const drawn = (style: CSSStyleDeclaration) =>
      style.outlineStyle !== "none" && parseFloat(style.outlineWidth) >= 2;
    return (
      drawn(getComputedStyle(element)) ||
      drawn(getComputedStyle(element, "::after")) ||
      getComputedStyle(element).boxShadow !== "none"
    );
  });
  expect(visible, "foco visible").toBe(true);
}

/** Pulsa Tab hasta llegar al control, comprobando el foco en cada parada. */
async function tabTo(page: Page, target: ReturnType<Page["getByRole"]>) {
  await expect(target).toBeVisible();
  for (let presses = 0; presses < 40; presses++) {
    await page.keyboard.press("Tab");
    await expectVisibleFocus(page);
    if (await target.evaluate((element) => element === document.activeElement)) {
      await expect(target).toBeInViewport();
      return;
    }
  }
  throw new Error("No se llega al control con el tabulador");
}

/** Mueve el foco por el plano con las flechas. */
async function arrowTo(page: Page, from: string, to: string) {
  const rows = to.charCodeAt(0) - from.charCodeAt(0);
  const columns = Number(to.slice(1)) - Number(from.slice(1));
  for (let i = 0; i < Math.abs(rows); i++) await page.keyboard.press(rows > 0 ? "ArrowDown" : "ArrowUp");
  for (let i = 0; i < Math.abs(columns); i++) {
    await page.keyboard.press(columns > 0 ? "ArrowRight" : "ArrowLeft");
  }
}

test("10. flujo completo solo con el teclado", async ({ page }) => {
  await page.goto("/");
  await tabTo(page, page.getByRole("link", { name: "El bosque de papel" }));
  await page.keyboard.press("Enter");

  await expect(page.getByRole("heading", { level: 1, name: "El bosque de papel" })).toBeFocused();
  await expectVisibleFocus(page);
  await tabTo(page, showtimeLinks(page).last());
  await page.keyboard.press("Enter");

  await expect(page.getByRole("heading", { level: 1, name: "Elige tus butacas" })).toBeFocused();
  const [taken] = await seatsIn(page, "ocupada");
  const [first, second] = await freeSeats(page, 2);
  // El plano es una sola parada del tabulador, que empieza en A1.
  await tabTo(page, plan(page).getByRole("button", { name: /^Fila A, butaca 1, / }));

  await arrowTo(page, "A1", first!);
  await expect(seat(page, first!, "libre")).toBeFocused();
  await expectVisibleFocus(page);
  await page.keyboard.press("Enter");
  await expect(seat(page, first!, "seleccionada")).toBeFocused();

  await arrowTo(page, first!, taken!);
  await expect(seat(page, taken!, "ocupada")).toBeFocused();
  await expect(seat(page, taken!, "ocupada")).toBeDisabled();
  await expectVisibleFocus(page);
  await page.keyboard.press("Enter");
  await expect(notices(page)).toContainText(`La butaca ${taken} está ocupada`);
  expect(await seatsIn(page, "seleccionada")).toEqual([first]);

  await arrowTo(page, taken!, second!);
  await page.keyboard.press("Space");
  await expect(seat(page, second!, "seleccionada")).toBeFocused();
  await expect(summary(page)).toContainText(`2 butacas: ${first} y ${second}`);

  // Cada estado se distingue también por su símbolo, no solo por el color.
  await expect(seat(page, first!, "seleccionada")).toHaveText("✓");
  await expect(seat(page, taken!, "ocupada")).toHaveText("×");

  await tabTo(page, nameField(page));
  await page.keyboard.type("Lucía Pérez");
  await tabTo(page, confirmButton(page));
  await page.keyboard.press("Enter");

  await expect(confirmation(page)).toBeFocused();
  await expectVisibleFocus(page);
  await expect(ticket(page, "Butacas")).toHaveText(`${first} y ${second}`);
  await expect(ticket(page, "Nombre")).toHaveText("Lucía Pérez");
  await tabTo(page, page.getByRole("link", { name: "Volver a la cartelera" }));
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { level: 1, name: "Cartelera" })).toBeFocused();
});
