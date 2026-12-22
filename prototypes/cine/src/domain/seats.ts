import type { Reservation, Seat, SeatId } from "./types";

export const ROWS = ["A", "B", "C", "D", "E", "F", "G", "H"] as const;
export const SEATS_PER_ROW = 10;
export const MAX_SEATS = 8;

/** Todas las butacas, de A1 a H10. */
export const SEATS: readonly Seat[] = ROWS.flatMap((row) =>
  Array.from({ length: SEATS_PER_ROW }, (_, i) => ({ id: `${row}${i + 1}`, row, number: i + 1 })),
);

const seatOrder = new Map<SeatId, number>(SEATS.map((seat, index) => [seat.id, index]));

export function isSeatId(id: string): boolean {
  return seatOrder.has(id);
}

/** Copia ordenada por fila y número (C9 antes que C10). */
export function sortSeats(seats: readonly SeatId[]): SeatId[] {
  return [...seats].sort((a, b) => (seatOrder.get(a) ?? 0) - (seatOrder.get(b) ?? 0));
}

/** Butacas ocupadas de ejemplo: entre 8 y 24, siempre las mismas para cada función. */
export function sampleOccupiedSeats(showtimeId: string): Set<SeatId> {
  let state = 2166136261;
  for (let i = 0; i < showtimeId.length; i++) {
    state = Math.imul(state ^ showtimeId.charCodeAt(i), 16777619);
  }
  // mulberry32 sembrado con el id
  const next = (limit: number) => {
    state = (state + 0x6d2b79f5) | 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) % limit;
  };
  const count = 8 + next(17);
  const occupied = new Set<SeatId>();
  while (occupied.size < count) occupied.add(SEATS[next(SEATS.length)]!.id);
  return occupied;
}

/** Butacas no disponibles de una función: las de ejemplo más las reservadas en ella. */
export function occupiedSeats(
  showtimeId: string,
  reservations: readonly Reservation[],
): Set<SeatId> {
  const occupied = sampleOccupiedSeats(showtimeId);
  for (const reservation of reservations) {
    if (reservation.showtime.id !== showtimeId) continue;
    for (const seat of reservation.seats) occupied.add(seat);
  }
  return occupied;
}

export interface ToggleResult {
  seats: SeatId[];
  /** Motivo por el que la selección no cambió. */
  rejected?: "occupied" | "limit" | "unknown";
}

/** Añade o quita una butaca de la selección, sin modificar la lista recibida. */
export function toggleSeat(
  selected: readonly SeatId[],
  seat: SeatId,
  occupied: ReadonlySet<SeatId>,
): ToggleResult {
  if (!isSeatId(seat)) return { seats: [...selected], rejected: "unknown" };
  if (occupied.has(seat)) return { seats: [...selected], rejected: "occupied" };
  if (selected.includes(seat)) return { seats: selected.filter((id) => id !== seat) };
  if (selected.length >= MAX_SEATS) return { seats: [...selected], rejected: "limit" };
  return { seats: sortSeats([...selected, seat]) };
}
