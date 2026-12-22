import {
  findMovie,
  isReservationCode,
  isSeatId,
  MAX_SEATS,
  showtimeId,
  showtimeStart,
  sortSeats,
  toLocalDate,
  totalCents,
  type Reservation,
  type Showtime,
} from "../domain";

export const STORAGE_VERSION = 1;

type Fields = Record<string, unknown>;

const isObject = (value: unknown): value is Fields =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const isPositiveInteger = (value: unknown): value is number =>
  Number.isSafeInteger(value) && (value as number) > 0;

function parseShowtime(value: unknown): Showtime | null {
  if (!isObject(value)) return null;
  const { id, movieId, date, time, room, priceCents } = value;
  if (typeof movieId !== "string" || !findMovie(movieId)) return null;
  if (typeof date !== "string" || typeof time !== "string") return null;
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date) || !/^([01]\d|2[0-3]):[0-5]\d$/.test(time)) return null;
  // Descarta fechas inexistentes, como el 31 de febrero.
  if (toLocalDate(showtimeStart({ date, time })) !== date) return null;
  if (!isPositiveInteger(room) || !isPositiveInteger(priceCents)) return null;
  const showtime = { movieId, date, time, room, priceCents };
  return id === showtimeId(showtime) ? { id, ...showtime } : null;
}

function parseReservation(value: unknown): Reservation | null {
  if (!isObject(value)) return null;
  const { code, name, seats, createdAt } = value;
  const showtime = parseShowtime(value.showtime);
  if (!showtime) return null;
  if (typeof code !== "string" || !isReservationCode(code)) return null;
  if (typeof name !== "string" || name.trim() === "") return null;
  if (typeof createdAt !== "string" || Number.isNaN(Date.parse(createdAt))) return null;
  if (!Array.isArray(seats) || seats.length < 1 || seats.length > MAX_SEATS) return null;
  if (!seats.every((seat): seat is string => typeof seat === "string" && isSeatId(seat))) return null;
  if (new Set(seats).size !== seats.length) return null;
  const total = totalCents(showtime.priceCents, seats.length);
  if (value.totalCents !== total) return null;
  return { code, name: name.trim(), showtime, seats: sortSeats(seats), totalCents: total, createdAt };
}

/**
 * Lee el contenido guardado sin lanzar errores. Descarta lo inválido y también las
 * entradas que repiten un código o una butaca de otra reserva anterior.
 */
export function parseReservations(raw: string | null): Reservation[] {
  if (raw === null) return [];
  let data: unknown;
  try {
    data = JSON.parse(raw);
  } catch {
    return [];
  }
  if (!isObject(data) || data.version !== STORAGE_VERSION || !Array.isArray(data.reservations)) {
    return [];
  }

  const reservations: Reservation[] = [];
  const codes = new Set<string>();
  const taken = new Set<string>();
  for (const entry of data.reservations) {
    const reservation = parseReservation(entry);
    if (!reservation || codes.has(reservation.code)) continue;
    const keys = reservation.seats.map((seat) => `${reservation.showtime.id}/${seat}`);
    if (keys.some((key) => taken.has(key))) continue;
    codes.add(reservation.code);
    keys.forEach((key) => taken.add(key));
    reservations.push(reservation);
  }
  return reservations;
}

export function serializeReservations(reservations: readonly Reservation[]): string {
  return JSON.stringify({ version: STORAGE_VERSION, reservations });
}
