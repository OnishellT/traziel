export type PosterMotif = "faro" | "luna" | "tren" | "ola" | "teatro" | "bosque";

/** Datos para dibujar el cartel en local con CSS o SVG. */
export interface Poster {
  from: string;
  to: string;
  accent: string;
  motif: PosterMotif;
}

export interface Movie {
  id: string;
  title: string;
  synopsis: string;
  durationMinutes: number;
  genre: string;
  rating: string;
  poster: Poster;
}

export interface Showtime {
  /** Derivado de película, fecha, hora y sala. */
  id: string;
  movieId: string;
  /** Fecha local, AAAA-MM-DD. */
  date: string;
  /** Hora local, HH:MM. */
  time: string;
  room: number;
  /** Precio por butaca, en céntimos. */
  priceCents: number;
}

/** Fila y número, por ejemplo "C5". */
export type SeatId = string;

export interface Seat {
  id: SeatId;
  row: string;
  number: number;
}

export interface Reservation {
  code: string;
  name: string;
  showtime: Showtime;
  seats: SeatId[];
  totalCents: number;
  /** Fecha ISO. */
  createdAt: string;
}

export interface BookingRequest {
  showtime: Showtime;
  name: string;
  seats: readonly SeatId[];
}

export type BookingError =
  | { type: "name-required" }
  | { type: "seats-required" }
  | { type: "too-many-seats"; max: number; count: number }
  | { type: "duplicate-seats"; seats: SeatId[] }
  | { type: "unknown-seats"; seats: SeatId[] }
  | { type: "seats-taken"; seats: SeatId[] }
  | StorageError;

export type StorageError =
  | { type: "storage-unavailable" }
  | { type: "storage-write-failed" };

/** En caso de error, `errors` contiene todo lo que impide la reserva. */
export type BookingResult =
  | { ok: true; reservation: Reservation }
  | { ok: false; errors: BookingError[] };
