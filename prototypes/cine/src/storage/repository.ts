import type { BookingRequest, BookingResult, Reservation, StorageError } from "../domain";

export type ListResult =
  | { ok: true; reservations: Reservation[] }
  | { ok: false; error: StorageError };

/** Asíncrono para poder sustituir el almacenamiento local por un servidor. */
export interface ReservationRepository {
  /** Reservas guardadas, de todas las funciones. */
  list(): Promise<ListResult>;
  /** Solo devuelve `ok: true` si la reserva quedó guardada. */
  book(request: BookingRequest): Promise<BookingResult>;
}
