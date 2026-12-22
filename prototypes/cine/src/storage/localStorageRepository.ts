import { createReservation, type BookingRequest, type BookingResult } from "../domain";
import { parseReservations, serializeReservations, STORAGE_VERSION } from "./parse";
import type { ListResult, ReservationRepository } from "./repository";

export const STORAGE_KEY = `cine.reservas.v${STORAGE_VERSION}`;

/** Ejecuta la tarea sin que otra pestaña del mismo navegador ejecute la suya a la vez. */
export type Exclusive = <T>(task: () => T) => Promise<T>;

/** `navigator.locks` solo existe en contextos seguros, como 127.0.0.1 o HTTPS. */
const acrossTabs: Exclusive = async (task) => {
  const locks = globalThis.navigator?.locks as LockManager | undefined;
  return locks ? await locks.request(STORAGE_KEY, async () => task()) : task();
};

export interface LocalStorageRepositoryOptions {
  /** Función, porque el simple acceso a `localStorage` puede lanzar un error. */
  getStorage?: () => Pick<Storage, "getItem" | "setItem">;
  now?: () => Date;
  random?: () => number;
  exclusive?: Exclusive;
}

export function createLocalStorageRepository({
  getStorage = () => window.localStorage,
  now = () => new Date(),
  random,
  exclusive = acrossTabs,
}: LocalStorageRepositoryOptions = {}): ReservationRepository {
  // Sin `await`: ninguna otra reserva de la página puede colarse entre leer y escribir.
  function bookNow(request: BookingRequest): BookingResult {
    let storage: Pick<Storage, "getItem" | "setItem">;
    let raw: string | null;
    try {
      storage = getStorage();
      raw = storage.getItem(STORAGE_KEY);
    } catch {
      return { ok: false, errors: [{ type: "storage-unavailable" }] };
    }

    const reservations = parseReservations(raw);
    const result = createReservation(request, { reservations, now: now(), random });
    if (!result.ok) return result;

    const next = serializeReservations([...reservations, result.reservation]);
    try {
      storage.setItem(STORAGE_KEY, next);
      if (storage.getItem(STORAGE_KEY) === next) return result;
    } catch {
      // Se informa abajo, igual que una escritura que no quedó guardada.
    }
    return { ok: false, errors: [{ type: "storage-write-failed" }] };
  }

  return {
    async list(): Promise<ListResult> {
      try {
        return { ok: true, reservations: parseReservations(getStorage().getItem(STORAGE_KEY)) };
      } catch {
        return { ok: false, error: { type: "storage-unavailable" } };
      }
    },
    async book(request) {
      return exclusive(() => bookNow(request));
    },
  };
}
