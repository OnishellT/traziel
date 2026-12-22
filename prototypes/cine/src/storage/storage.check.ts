import { describe, expect, it } from "vitest";
import { generateShowtimes, occupiedSeats, SEATS, type Reservation, type Showtime } from "../domain";
import { createLocalStorageRepository, STORAGE_KEY } from ".";

const now = () => new Date(2026, 11, 21, 10, 0);
const [first, second] = generateShowtimes(now()) as [Showtime, Showtime];

const freeIn = (...showtimes: Showtime[]) =>
  SEATS.map((s) => s.id).filter((id) => showtimes.every((s) => !occupiedSeats(s.id, []).has(id)));

function memoryStorage(initial?: string) {
  const data = new Map<string, string>();
  if (initial !== undefined) data.set(STORAGE_KEY, initial);
  return {
    data,
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => void data.set(key, value),
  };
}

const repositoryFor = (storage: Pick<Storage, "getItem" | "setItem">, random?: () => number) =>
  createLocalStorageRepository({ getStorage: () => storage, now, random });

async function saved(storage: Pick<Storage, "getItem" | "setItem">): Promise<Reservation[]> {
  const result = await repositoryFor(storage).list();
  if (!result.ok) throw new Error(result.error.type);
  return result.reservations;
}

async function validReservation(seats = freeIn(first).slice(0, 2)): Promise<Reservation> {
  const result = await repositoryFor(memoryStorage()).book({ showtime: first, name: "Ana", seats });
  if (!result.ok) throw new Error("reserva no válida");
  return result.reservation;
}

const envelope = (...reservations: unknown[]) => JSON.stringify({ version: 1, reservations });

describe("guardado", () => {
  it("guarda y relee desde otro repositorio", async () => {
    const storage = memoryStorage();
    const seats = freeIn(first).slice(0, 2);
    const result = await repositoryFor(storage).book({ showtime: first, name: " Ana ", seats });
    if (!result.ok) throw new Error("debía reservar");
    expect(await saved(storage)).toEqual([result.reservation]);
  });

  it("ocupa las butacas solo en la función reservada", async () => {
    const storage = memoryStorage();
    const seats = freeIn(first, second).slice(0, 1);
    const repository = repositoryFor(storage);
    expect((await repository.book({ showtime: first, name: "Ana", seats })).ok).toBe(true);
    expect(occupiedSeats(first.id, await saved(storage)).has(seats[0]!)).toBe(true);
    expect(occupiedSeats(second.id, await saved(storage)).has(seats[0]!)).toBe(false);
    expect((await repository.book({ showtime: second, name: "Luis", seats })).ok).toBe(true);
  });

  it("rechaza desde una vista antigua y no guarda nada", async () => {
    const storage = memoryStorage();
    const [a, b, c] = freeIn(first) as [string, string, string];
    const tabA = repositoryFor(storage);
    const tabB = repositoryFor(storage);
    await tabB.list();
    await tabA.book({ showtime: first, name: "Ana", seats: [a, b] });
    const before = storage.data.get(STORAGE_KEY);
    expect(await tabB.book({ showtime: first, name: "Luis", seats: [b, c] })).toEqual({
      ok: false,
      errors: [{ type: "seats-taken", seats: [b] }],
    });
    expect(storage.data.get(STORAGE_KEY)).toBe(before);
  });

  it("solo acepta una de dos reservas simultáneas", async () => {
    const storage = memoryStorage();
    const request = { showtime: first, name: "Ana", seats: freeIn(first).slice(0, 1) };
    const results = await Promise.all([
      repositoryFor(storage).book(request),
      repositoryFor(storage).book(request),
    ]);
    expect(results.map((r) => r.ok)).toEqual([true, false]);
    expect(await saved(storage)).toHaveLength(1);
  });

  it("evita repetir el código de una reserva guardada", async () => {
    const storage = memoryStorage();
    const [a, b] = freeIn(first) as [string, string];
    const repository = repositoryFor(storage, () => 0.5);
    await repository.book({ showtime: first, name: "Ana", seats: [a] });
    await repository.book({ showtime: first, name: "Luis", seats: [b] });
    const codes = (await saved(storage)).map((r) => r.code);
    expect(new Set(codes).size).toBe(2);
  });
});

describe("datos dañados", () => {
  it.each([
    "",
    "{no es json",
    "null",
    "42",
    "[]",
    "{}",
    '{"version":1}',
    '{"version":1,"reservations":{}}',
    '{"version":99,"reservations":[]}',
    '{"version":1,"reservations":[null,1,"x",[],{}]}',
  ])("ignora %j y permite reservar", async (raw) => {
    const storage = memoryStorage(raw);
    expect(await saved(storage)).toEqual([]);
    const seats = freeIn(first).slice(0, 1);
    expect((await repositoryFor(storage).book({ showtime: first, name: "Ana", seats })).ok).toBe(true);
    expect(await saved(storage)).toHaveLength(1);
  });

  it("conserva las válidas y descarta cada entrada corrupta", async () => {
    const [a, b, c] = freeIn(first) as [string, string, string];
    const valid = await validReservation([a, b]);
    const other = { ...valid, code: "CINE-222222", seats: [c], totalCents: first.priceCents };
    const broken = [
      { ...other, code: 7 },
      { ...other, code: "" },
      { ...other, code: valid.code },
      { ...other, name: "  " },
      { ...other, seats: "C5" },
      { ...other, seats: [] },
      { ...other, seats: ["Z99"] },
      { ...other, seats: [null] },
      { ...other, seats: [c, c], totalCents: first.priceCents * 2 },
      { ...other, seats: [b] },
      { ...other, totalCents: 1 },
      { ...other, createdAt: "ayer" },
      { ...other, showtime: null },
      { ...other, showtime: { ...first, id: "otra" } },
      { ...other, showtime: { ...first, movieId: "inexistente" } },
      { ...other, showtime: { ...first, date: "2026-02-31" } },
    ];
    for (const entry of broken) {
      expect(await saved(memoryStorage(envelope(valid, entry)))).toEqual([valid]);
    }
    expect(await saved(memoryStorage(envelope(valid, ...broken, other)))).toEqual([valid, other]);
  });
});

describe("fallos de almacenamiento", () => {
  const request = { showtime: first, name: "Ana", seats: freeIn(first).slice(0, 1) };
  const writeFailed = { ok: false, errors: [{ type: "storage-write-failed" }] };

  it("no anuncia una reserva si falla la escritura", async () => {
    const storage = memoryStorage();
    const failing = {
      ...storage,
      setItem: () => {
        throw new DOMException("lleno", "QuotaExceededError");
      },
    };
    expect(await repositoryFor(failing).book(request)).toEqual(writeFailed);
    expect(await saved(storage)).toEqual([]);
  });

  it("detecta una escritura ignorada", async () => {
    const silent = { ...memoryStorage(), setItem: () => {} };
    expect(await repositoryFor(silent).book(request)).toEqual(writeFailed);
  });

  it("devuelve un error si localStorage no está disponible", async () => {
    const repository = createLocalStorageRepository({
      getStorage: () => {
        throw new DOMException("bloqueado", "SecurityError");
      },
    });
    expect(await repository.list()).toEqual({ ok: false, error: { type: "storage-unavailable" } });
    expect(await repository.book(request)).toEqual({
      ok: false,
      errors: [{ type: "storage-unavailable" }],
    });
  });
});
