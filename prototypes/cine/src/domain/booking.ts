import { isSeatId, MAX_SEATS, occupiedSeats, sortSeats } from "./seats";
import type { BookingError, BookingRequest, BookingResult, Reservation, SeatId } from "./types";

// Sin 0/O, 1/I/L, que se confunden al leerlos.
const CODE_ALPHABET = "23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const CODE_LENGTH = 6;
const CODE_SPACE = CODE_ALPHABET.length ** CODE_LENGTH;
const CODE_PATTERN = new RegExp(`^CINE-[${CODE_ALPHABET}]{${CODE_LENGTH}}$`);

export function isReservationCode(value: string): boolean {
  return CODE_PATTERN.test(value);
}

export function totalCents(priceCents: number, seatCount: number): number {
  return priceCents * seatCount;
}

function encodeCode(value: number): string {
  let code = "";
  for (let i = 0; i < CODE_LENGTH; i++) {
    code = CODE_ALPHABET[value % CODE_ALPHABET.length]! + code;
    value = Math.floor(value / CODE_ALPHABET.length);
  }
  return `CINE-${code}`;
}

/** Código al azar; si ya está usado, avanza hasta el siguiente libre. */
export function generateCode(used: ReadonlySet<string>, random: () => number = Math.random): string {
  let value = Math.floor(random() * CODE_SPACE);
  while (used.has(encodeCode(value))) value = (value + 1) % CODE_SPACE;
  return encodeCode(value);
}

/** Todo lo que impide la reserva; vacío si es válida. */
export function validateBooking(
  request: BookingRequest,
  occupied: ReadonlySet<SeatId>,
): BookingError[] {
  const errors: BookingError[] = [];
  const seats = [...new Set(request.seats)];

  if (request.name.trim() === "") errors.push({ type: "name-required" });
  if (seats.length === 0) errors.push({ type: "seats-required" });
  if (seats.length > MAX_SEATS) {
    errors.push({ type: "too-many-seats", max: MAX_SEATS, count: seats.length });
  }
  const duplicated = seats.filter((id) => request.seats.indexOf(id) !== request.seats.lastIndexOf(id));
  if (duplicated.length > 0) errors.push({ type: "duplicate-seats", seats: duplicated });
  const unknown = seats.filter((id) => !isSeatId(id));
  if (unknown.length > 0) errors.push({ type: "unknown-seats", seats: unknown });
  const taken = seats.filter((id) => occupied.has(id));
  if (taken.length > 0) errors.push({ type: "seats-taken", seats: sortSeats(taken) });

  return errors;
}

export interface BookingContext {
  /** Reservas guardadas en este momento, de todas las funciones. */
  reservations: readonly Reservation[];
  now: Date;
  random?: () => number;
}

/** Aplica las reglas y construye la reserva; no la guarda. */
export function createReservation(request: BookingRequest, context: BookingContext): BookingResult {
  const { showtime } = request;
  const errors = validateBooking(request, occupiedSeats(showtime.id, context.reservations));
  if (errors.length > 0) return { ok: false, errors };
  return {
    ok: true,
    reservation: {
      code: generateCode(new Set(context.reservations.map((r) => r.code)), context.random),
      name: request.name.trim(),
      showtime,
      seats: sortSeats(request.seats),
      totalCents: totalCents(showtime.priceCents, request.seats.length),
      createdAt: context.now.toISOString(),
    },
  };
}
