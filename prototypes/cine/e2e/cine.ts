import { expect, test as base, type Locator, type Page } from "@playwright/test";

export { expect };

export const STORAGE_KEY = "cine.reservas.v1";

/** Toda prueba falla si alguna página del contexto lanza un error o escribe uno en la consola. */
export const test = base.extend<{ pageErrors: string[] }>({
  pageErrors: [
    async ({ context }, use) => {
      const errors: string[] = [];
      context.on("weberror", (error) => errors.push(error.error().message));
      context.on("console", (message) => {
        if (message.type() === "error") errors.push(message.text());
      });
      await use(errors);
      expect(errors, "errores en la página").toEqual([]);
    },
    { auto: true },
  ],
});

export interface SavedReservation {
  code: string;
  name: string;
  seats: string[];
  totalCents: number;
  showtime: { id: string };
}

export const savedRaw = (page: Page) =>
  page.evaluate((key) => window.localStorage.getItem(key), STORAGE_KEY);

export async function savedReservations(page: Page): Promise<SavedReservation[]> {
  const raw = await savedRaw(page);
  return raw === null ? [] : (JSON.parse(raw) as { reservations: SavedReservation[] }).reservations;
}

export const plan = (page: Page) => page.getByRole("grid", { name: "Plano de la sala" });
export const summary = (page: Page) => page.getByRole("status", { name: "Resumen" });
export const notices = (page: Page) => page.getByRole("status", { name: "Avisos del plano" });
export const nameField = (page: Page) => page.getByRole("textbox", { name: "Nombre" });
export const confirmButton = (page: Page) => page.getByRole("button", { name: "Confirmar reserva" });
export const confirmation = (page: Page) =>
  page.getByRole("heading", { level: 1, name: "Reserva confirmada" });

export type SeatState = "libre" | "seleccionada" | "ocupada";

/** «C5» → butaca con su nombre accesible completo, incluido el estado. */
export const seat = (page: Page, id: string, state: SeatState) =>
  plan(page).getByRole("button", {
    name: `Fila ${id[0]}, butaca ${id.slice(1)}, ${state}`,
    exact: true,
  });

export async function seatsIn(page: Page, state: SeatState): Promise<string[]> {
  await expect(plan(page).getByRole("button")).toHaveCount(80);
  const names = await plan(page)
    .getByRole("button", { name: new RegExp(`, ${state}$`) })
    .evaluateAll((buttons) => buttons.map((button) => button.getAttribute("aria-label") ?? ""));
  return names.map((name) => name.replace(/^Fila (\w), butaca (\d+), .*$/, "$1$2"));
}

export async function freeSeats(page: Page, count: number): Promise<string[]> {
  const free = await seatsIn(page, "libre");
  expect(free.length).toBeGreaterThanOrEqual(count);
  return free.slice(0, count);
}

export const showtimeLinks = (page: Page): Locator =>
  page.getByRole("region", { name: "Horarios" }).getByRole("link");

export const euros = (cents: number) =>
  new Intl.NumberFormat("es-ES", { style: "currency", currency: "EUR" }).format(cents / 100);

export interface OpenShowtime {
  url: string;
  time: string;
  room: string;
  date: string;
  priceCents: number;
}

/** Lee del enlace de un horario los datos que ve el usuario. */
export async function readShowtime(link: Locator): Promise<Omit<OpenShowtime, "url">> {
  const text = ((await link.textContent()) ?? "").replace(/\s+/g, " ");
  const match = /^(\d\d:\d\d) Sala (\d+) (\d+),(\d\d) €, (.+)$/.exec(text);
  if (!match) throw new Error(`Horario con un formato inesperado: ${text}`);
  const [, time, room, whole, decimals, date] = match as unknown as string[];
  return {
    time: time!,
    room: room!,
    date: date!,
    priceCents: Number(whole) * 100 + Number(decimals),
  };
}

/**
 * Va de la cartelera a una función con el ratón. `fromEnd` cuenta desde la última función:
 * las del último día no empiezan mientras corre la prueba, sea la hora que sea.
 */
export async function openShowtime(page: Page, movie: string, fromEnd = 1): Promise<OpenShowtime> {
  await page.goto("/");
  await page.getByRole("link", { name: movie, exact: true }).click();
  await expect(page.getByRole("heading", { level: 1, name: movie })).toBeVisible();
  const link = showtimeLinks(page).nth(-fromEnd);
  const details = await readShowtime(link);
  await link.click();
  await expect(plan(page)).toBeVisible();
  return { url: page.url(), ...details };
}

/** Abre una función ya conocida cargando la página desde cero. */
export async function reopen(page: Page, url: string) {
  await page.goto(url);
  await page.reload();
  await expect(plan(page)).toBeVisible();
}

export async function choose(page: Page, ids: readonly string[]) {
  for (const id of ids) {
    await seat(page, id, "libre").click();
    await expect(seat(page, id, "seleccionada")).toBeVisible();
  }
}

/** Dato de la entrada en la pantalla de confirmación. */
export const ticket = (page: Page, term: string) =>
  page
    .getByRole("main")
    .locator("dl > div")
    .filter({ has: page.getByText(term, { exact: true }) })
    .getByRole("definition");

export async function readCode(page: Page): Promise<string> {
  await expect(ticket(page, "Código")).toHaveText(/^CINE-[2-9A-Z]{6}$/);
  return (await ticket(page, "Código").innerText()).trim();
}

export async function book(page: Page, ids: readonly string[], name: string): Promise<string> {
  await choose(page, ids);
  await nameField(page).fill(name);
  await confirmButton(page).click();
  await expect(confirmation(page)).toBeVisible();
  return readCode(page);
}
