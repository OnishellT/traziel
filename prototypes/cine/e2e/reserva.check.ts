import {
  book,
  choose,
  confirmButton,
  confirmation,
  euros,
  expect,
  freeSeats,
  nameField,
  notices,
  openShowtime,
  plan,
  readCode,
  reopen,
  savedRaw,
  savedReservations,
  seat,
  seatsIn,
  showtimeLinks,
  STORAGE_KEY,
  summary,
  test,
  ticket,
} from "./cine";

test("1. de la cartelera a la ficha, con sus datos y el aviso de prototipo", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1, name: "Cartelera" })).toBeVisible();
  await page.getByRole("link", { name: "El faro dormido" }).click();

  await expect(page.getByRole("heading", { level: 1, name: "El faro dormido" })).toBeVisible();
  await expect(page.getByText("La última farera de una isla casi vacía")).toBeVisible();
  await expect(page.getByText("1 h 58 min")).toBeVisible();
  await expect(showtimeLinks(page).first()).toBeVisible();
  await expect(showtimeLinks(page).first()).toContainText(/\d\d:\d\d/);
  const notice = page.getByRole("note");
  await expect(notice).toBeInViewport();
  await expect(notice).toContainText("Prototipo");
  await expect(notice).toContainText("no se cobra nada");
});

test("2. reserva de dos butacas con resumen completo y códigos distintos", async ({ page }) => {
  const codes: string[] = [];
  for (const name of ["Lucía Pérez", "Íñigo Muñoz"]) {
    const showtime = await openShowtime(page, "Luna de repuesto");
    const seats = await freeSeats(page, 2);
    await choose(page, seats);
    const total = euros(showtime.priceCents * 2);
    await expect(summary(page)).toContainText(`2 butacas: ${seats[0]} y ${seats[1]}`);
    await expect(summary(page)).toContainText(total);
    await nameField(page).fill(name);
    await confirmButton(page).click();

    await expect(confirmation(page)).toBeVisible();
    await expect(ticket(page, "Película")).toHaveText("Luna de repuesto");
    await expect(ticket(page, "Fecha")).toHaveText(showtime.date, { ignoreCase: true });
    await expect(ticket(page, "Hora")).toHaveText(showtime.time);
    await expect(ticket(page, "Sala")).toHaveText(showtime.room);
    await expect(ticket(page, "Butacas")).toHaveText(`${seats[0]} y ${seats[1]}`);
    await expect(ticket(page, "Nombre")).toHaveText(name);
    await expect(ticket(page, "Total")).toHaveText(total);
    codes.push(await readCode(page));
  }
  expect(codes[0]).not.toBe(codes[1]);
  expect((await savedReservations(page)).map(({ code }) => code)).toEqual(codes);
});

test("3. las butacas siguen ocupadas al recargar, solo en su función", async ({ page }) => {
  const other = await openShowtime(page, "Segundo acto", 2);
  const freeInOther = await seatsIn(page, "libre");
  const booked = await openShowtime(page, "Segundo acto", 1);
  expect(booked.url).not.toBe(other.url);
  const seats = (await seatsIn(page, "libre")).filter((id) => freeInOther.includes(id)).slice(0, 2);
  expect(seats).toHaveLength(2);
  await book(page, seats, "Lucía");

  await reopen(page, booked.url);
  for (const id of seats) await expect(seat(page, id, "ocupada")).toBeVisible();
  await reopen(page, other.url);
  expect(await seatsIn(page, "libre")).toEqual(freeInOther);
});

test("4. pulsar una butaca ocupada no cambia la selección ni el total", async ({ page }) => {
  const { priceCents } = await openShowtime(page, "El expreso de las once");
  const [chosen] = await freeSeats(page, 1);
  const [taken] = await seatsIn(page, "ocupada");
  await choose(page, [chosen!]);
  const before = await summary(page).innerText();

  // `force`: Playwright no pulsa por sí solo un botón con aria-disabled; el clic es real.
  await seat(page, taken!, "ocupada").click({ force: true });

  await expect(notices(page)).toContainText(`La butaca ${taken} está ocupada`);
  await expect(seat(page, taken!, "ocupada")).toBeVisible();
  expect(await seatsIn(page, "seleccionada")).toEqual([chosen]);
  expect(await summary(page).innerText()).toBe(before);
  await expect(summary(page)).toContainText(euros(priceCents));
});

test("5. dos pestañas con la misma butaca: la segunda no reserva", async ({ page, context }) => {
  const { url } = await openShowtime(page, "Verano en marea baja");
  const [contested] = await freeSeats(page, 1);
  const second = await context.newPage();
  await second.goto(url);
  await choose(page, [contested!]);
  await choose(second, [contested!]);
  await nameField(page).fill("Primera");
  await nameField(second).fill("Segunda");

  await confirmButton(page).click();
  const code = await readCode(page);
  const before = await savedRaw(page);
  await confirmButton(second).click();

  await expect(second.getByRole("alert")).toContainText("La reserva no se ha creado");
  await expect(second.getByRole("alert")).toContainText(`La butaca ${contested} se acaba de reservar`);
  await expect(seat(second, contested!, "ocupada")).toBeVisible();
  await expect(summary(second)).toContainText("Ninguna butaca elegida");
  await expect(confirmation(second)).toBeHidden();
  expect(await savedRaw(second)).toBe(before);
  expect((await savedReservations(second)).map((saved) => saved.code)).toEqual([code]);
});

test("5. dos pestañas que confirman en el mismo instante crean una sola reserva", async ({ page, context }) => {
  const { url } = await openShowtime(page, "Verano en marea baja");
  const [contested] = await freeSeats(page, 1);
  const second = await context.newPage();
  await second.goto(url);
  for (const tab of [page, second]) {
    await choose(tab, [contested!]);
    await nameField(tab).fill("Lucía");
  }

  // Las dos páginas se citan a la misma hora: dos clics de Playwright llegarían uno tras otro.
  const instant = Date.now() + 200;
  await Promise.all(
    [page, second].map((tab) =>
      confirmButton(tab).evaluate((button, at) => {
        while (Date.now() < at);
        (button as HTMLButtonElement).click();
      }, instant),
    ),
  );

  const rejected = (tab: typeof page) => tab.getByRole("alert").getByText("La reserva no se ha creado");
  for (const tab of [page, second]) await expect(confirmation(tab).or(rejected(tab))).toBeVisible();
  const confirmed = await Promise.all([page, second].map((tab) => confirmation(tab).count()));
  expect(confirmed.toSorted()).toEqual([0, 1]);
  expect(await savedReservations(page)).toHaveLength(1);
});

test("6. la novena butaca no se añade y aparece el aviso del límite", async ({ page }) => {
  const { priceCents } = await openShowtime(page, "El bosque de papel");
  const seats = await freeSeats(page, 9);
  const eight = seats.slice(0, 8);
  await choose(page, eight);

  await seat(page, seats[8]!, "libre").click();

  await expect(notices(page).getByText("un máximo de 8 butacas")).toBeInViewport();
  await expect(seat(page, seats[8]!, "libre")).toBeVisible();
  expect(await seatsIn(page, "seleccionada")).toEqual(eight);
  await expect(summary(page)).toContainText("8 butacas");
  await expect(summary(page)).toContainText(euros(priceCents * 8));
});

test("7. sin butacas no se crea la reserva y se indica qué falta", async ({ page }) => {
  await openShowtime(page, "El faro dormido");
  await nameField(page).fill("Lucía");
  await confirmButton(page).click();

  const alert = page.getByRole("alert");
  await expect(alert).toContainText("La reserva no se ha creado");
  await expect(alert.getByText("Elige al menos una butaca")).toBeInViewport();
  await expect(page.getByText("Escribe el nombre")).toHaveCount(0);
  await expect(confirmation(page)).toBeHidden();
  expect(await savedRaw(page)).toBeNull();
});

for (const { title, name } of [
  { title: "con el nombre vacío", name: "" },
  { title: "con un nombre de solo espacios", name: "   " },
]) {
  test(`7. ${title} se avisa una sola vez, junto al campo, y se puede reintentar`, async ({ page }) => {
    await openShowtime(page, "El faro dormido");
    await choose(page, await freeSeats(page, 1));
    await nameField(page).fill(name);
    await confirmButton(page).click();

    await expect(page.getByText("Escribe el nombre")).toHaveCount(1);
    await expect(page.getByText("Escribe el nombre")).toBeInViewport();
    await expect(page.getByRole("alert")).toBeEmpty();
    await expect(nameField(page)).toBeFocused();
    await expect(nameField(page)).toBeInViewport();
    await expect(nameField(page)).toHaveAccessibleDescription(/Escribe el nombre/);
    await expect(confirmButton(page)).toBeInViewport();
    await expect(confirmation(page)).toBeHidden();
    expect(await savedRaw(page)).toBeNull();

    await nameField(page).fill("Lucía");
    await expect(page.getByText("Escribe el nombre")).toHaveCount(0);
    await confirmButton(page).click();
    await expect(confirmation(page)).toBeVisible();
  });
}

for (const { title, raw } of [
  { title: "JSON inválido", raw: '{"version":1,"reservations":[' },
  { title: "null", raw: "null" },
  { title: "una lista suelta", raw: "[1,2,3]" },
  { title: "reservas que no son una lista", raw: '{"version":1,"reservations":{"a":1}}' },
  {
    title: "entradas con campos inesperados",
    raw: '{"version":1,"reservations":[null,7,{},{"code":5,"seats":"A1","showtime":null},{"showtime":{"id":[]},"seats":[{}]}]}',
  },
]) {
  test(`8. con datos dañados (${title}) la página carga y permite reservar`, async ({ page }) => {
    await page.goto("/");
    await page.evaluate(([key, value]) => window.localStorage.setItem(key!, value!), [STORAGE_KEY, raw]);
    await page.reload();
    await expect(page.getByRole("heading", { level: 1, name: "Cartelera" })).toBeVisible();

    const { url } = await openShowtime(page, "Segundo acto");
    const seats = await freeSeats(page, 1);
    const code = await book(page, seats, "Lucía");
    expect((await savedReservations(page)).map((saved) => saved.code)).toEqual([code]);
    await reopen(page, url);
    await expect(seat(page, seats[0]!, "ocupada")).toBeVisible();
  });
}

test("11. la reserva completa no hace peticiones fuera del servidor local", async ({ page, context, baseURL }) => {
  const urls: string[] = [];
  context.on("request", (request) => urls.push(request.url()));
  page.on("websocket", (socket) => urls.push(socket.url()));

  await openShowtime(page, "Luna de repuesto");
  await book(page, await freeSeats(page, 2), "Lucía");
  await page.getByRole("link", { name: "Volver a la cartelera" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Cartelera" })).toBeVisible();
  await expect(plan(page)).toBeHidden();

  expect(urls.length).toBeGreaterThan(0);
  // Las URL data: van dentro de la propia página y no salen a la red.
  const external = urls.filter((url) => !url.startsWith("data:") && new URL(url).origin !== baseURL);
  expect(external).toEqual([]);
});
