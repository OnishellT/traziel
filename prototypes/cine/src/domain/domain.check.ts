import { describe, expect, it } from "vitest";
import {
  createReservation,
  formatPrice,
  generateCode,
  generateShowtimes,
  isReservationCode,
  MOVIES,
  sampleOccupiedSeats,
  SEATS,
  showtimeStart,
  toggleSeat,
  toLocalDate,
  type BookingRequest,
} from ".";

const now = new Date(2026, 11, 21, 10, 0);
const showtime = generateShowtimes(now)[0]!;
const free = SEATS.map((s) => s.id).filter((id) => !sampleOccupiedSeats(showtime.id).has(id));
const book = (request: Partial<BookingRequest>) =>
  createReservation(
    { showtime, name: "Ana", seats: free.slice(0, 2), ...request },
    { reservations: [], now },
  );

describe("funciones", () => {
  it.each([
    ["mañana", new Date(2026, 11, 21, 10, 0)],
    ["casi medianoche", new Date(2026, 11, 21, 23, 59, 59)],
    ["medianoche", new Date(2026, 11, 22, 0, 0)],
    ["fin de año", new Date(2026, 11, 31, 23, 58)],
  ])("solo futuras, varios días y al menos dos por película: %s", (_, date) => {
    const showtimes = generateShowtimes(date);
    expect(showtimes.every((s) => showtimeStart(s) > date)).toBe(true);
    expect(new Set(showtimes.map((s) => s.date)).size).toBeGreaterThan(2);
    expect(new Set(showtimes.map((s) => s.id)).size).toBe(showtimes.length);
    for (const movie of MOVIES) {
      expect(showtimes.filter((s) => s.movieId === movie.id).length).toBeGreaterThanOrEqual(2);
    }
  });

  it("excluye la función que empieza justo ahora", () => {
    const start = showtimeStart(showtime);
    expect(generateShowtimes(start).some((s) => s.id === showtime.id)).toBe(false);
  });

  it("mantiene ids y datos al recargar, también tras medianoche", () => {
    const before = generateShowtimes(new Date(2026, 11, 21, 23, 59));
    const after = generateShowtimes(new Date(2026, 11, 22, 0, 1));
    const shared = before.filter((s) => s.date <= "2026-12-25");
    expect(shared.length).toBeGreaterThan(0);
    for (const s of shared) expect(after).toContainEqual(s);
  });

  it("usa la fecha local", () => {
    expect(toLocalDate(new Date(2026, 0, 5, 23, 59))).toBe("2026-01-05");
    expect(toLocalDate(new Date(2026, 0, 6, 0, 0))).toBe("2026-01-06");
  });

  it("no solapa funciones en una misma sala", () => {
    const all = generateShowtimes(now);
    for (const a of all) {
      const end =
        showtimeStart(a).getTime() +
        MOVIES.find((m) => m.id === a.movieId)!.durationMinutes * 60_000;
      const overlapping = all.filter(
        (b) =>
          b.room === a.room && showtimeStart(b) > showtimeStart(a) && showtimeStart(b).getTime() < end,
      );
      expect(overlapping).toEqual([]);
    }
  });
});

describe("butacas", () => {
  it("la sala tiene 80 butacas", () => {
    expect(SEATS).toHaveLength(80);
    expect(SEATS[24]).toEqual({ id: "C5", row: "C", number: 5 });
  });

  it("las ocupadas de ejemplo son deterministas y dejan muchas libres", () => {
    const patterns = new Set<string>();
    for (const s of generateShowtimes(now)) {
      const occupied = sampleOccupiedSeats(s.id);
      expect(sampleOccupiedSeats(s.id)).toEqual(occupied);
      expect(occupied.size).toBeGreaterThanOrEqual(8);
      expect(occupied.size).toBeLessThanOrEqual(24);
      patterns.add([...occupied].join());
    }
    expect(patterns.size).toBeGreaterThan(1);
  });

  it("alterna una butaca libre e ignora una ocupada", () => {
    expect(toggleSeat([], "C5", new Set())).toEqual({ seats: ["C5"] });
    expect(toggleSeat(["C5"], "C5", new Set())).toEqual({ seats: [] });
    expect(toggleSeat(["A1"], "C5", new Set(["C5"]))).toEqual({ seats: ["A1"], rejected: "occupied" });
  });

  it("no añade una novena, pero permite quitar una de las ocho", () => {
    const eight = SEATS.slice(0, 8).map((s) => s.id);
    expect(toggleSeat(eight, "B1", new Set())).toEqual({ seats: eight, rejected: "limit" });
    expect(toggleSeat(eight, "A1", new Set()).seats).toHaveLength(7);
  });
});

describe("reservar", () => {
  it("calcula el total y recorta el nombre", () => {
    const result = book({ name: "  Ana  ", seats: free.slice(0, 3) });
    expect(result).toMatchObject({
      ok: true,
      reservation: { name: "Ana", totalCents: showtime.priceCents * 3 },
    });
    expect(formatPrice(2670)).toMatch(/^26,70\s€$/);
  });

  it.each(["", "   ", "\t\n"])("rechaza el nombre vacío %j", (name) => {
    expect(book({ name })).toEqual({ ok: false, errors: [{ type: "name-required" }] });
  });

  it("indica a la vez todo lo que falta", () => {
    expect(book({ name: " ", seats: [] })).toEqual({
      ok: false,
      errors: [{ type: "name-required" }, { type: "seats-required" }],
    });
  });

  it("acepta 8 butacas y rechaza 9", () => {
    expect(book({ seats: free.slice(0, 8) }).ok).toBe(true);
    expect(book({ seats: free.slice(0, 9) })).toEqual({
      ok: false,
      errors: [{ type: "too-many-seats", max: 8, count: 9 }],
    });
  });

  it("rechaza butacas repetidas, inexistentes y ocupadas", () => {
    const seat = free[0]!;
    const taken = [...sampleOccupiedSeats(showtime.id)][0]!;
    expect(book({ seats: [seat, seat] })).toEqual({
      ok: false,
      errors: [{ type: "duplicate-seats", seats: [seat] }],
    });
    expect(book({ seats: ["Z99"] })).toEqual({
      ok: false,
      errors: [{ type: "unknown-seats", seats: ["Z99"] }],
    });
    expect(book({ seats: [seat, taken] })).toEqual({
      ok: false,
      errors: [{ type: "seats-taken", seats: [taken] }],
    });
  });

  it.each([0, 0.5, 0.9999999999999999])("resuelve colisiones de código (azar %d)", (value) => {
    const used = new Set<string>();
    for (let i = 0; i < 50; i++) {
      const code = generateCode(used, () => value);
      expect(isReservationCode(code)).toBe(true);
      expect(used.has(code)).toBe(false);
      used.add(code);
    }
  });
});
