import type { BookingError } from "../domain";
import { countSeats, joinSeats } from "./format";

export const NAME_REQUIRED = "Escribe el nombre para la reserva.";

export function errorMessage(error: BookingError): string {
  switch (error.type) {
    case "name-required":
      return NAME_REQUIRED;
    case "seats-required":
      return "Elige al menos una butaca en el plano.";
    case "too-many-seats":
      return `Has elegido ${countSeats(error.count)} y el máximo es ${error.max}.`;
    case "seats-taken":
      return error.seats.length === 1
        ? `La butaca ${joinSeats(error.seats)} se acaba de reservar y ya no está libre. La hemos quitado de tu selección.`
        : `Las butacas ${joinSeats(error.seats)} se acaban de reservar y ya no están libres. Las hemos quitado de tu selección.`;
    case "duplicate-seats":
    case "unknown-seats":
      return `Revisa estas butacas de tu selección: ${joinSeats(error.seats)}.`;
    case "storage-unavailable":
      return "No se puede acceder al almacenamiento del navegador, así que la reserva no se ha creado. Tus datos siguen aquí: revisa los permisos del sitio e inténtalo de nuevo.";
    case "storage-write-failed":
      return "No se ha podido guardar la reserva. Tus datos siguen aquí: inténtalo de nuevo.";
  }
}
