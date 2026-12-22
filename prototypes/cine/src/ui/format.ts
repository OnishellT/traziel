import { showtimeStart, toLocalDate, type SeatId, type Showtime } from "../domain";

const longDate = new Intl.DateTimeFormat("es-ES", {
  weekday: "long",
  day: "numeric",
  month: "long",
});
/** Evita que una cifra quede separada de su unidad al partir la línea. */
const NBSP = "\u00a0";
const list = new Intl.ListFormat("es-ES", { type: "conjunction" });

export const formatDate = (showtime: Showtime) => longDate.format(showtimeStart(showtime));

/** «Hoy», «Mañana» o nada. */
export function relativeDay(showtime: Showtime, now: Date): string | undefined {
  if (showtime.date === toLocalDate(now)) return "Hoy";
  const tomorrow = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1);
  return showtime.date === toLocalDate(tomorrow) ? "Mañana" : undefined;
}

export const capitalize = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

export function formatDuration(minutes: number): string {
  const hours = Math.floor(minutes / 60);
  const text = hours === 0 ? `${minutes} min` : `${hours} h ${minutes % 60} min`;
  return text.replaceAll(" ", NBSP);
}

export const formatRating = (rating: string) =>
  /^\d+$/.test(rating) ? `Mayores de ${rating} años` : rating;

export const joinSeats = (seats: readonly SeatId[]) =>
  list.format(seats).replace(" y ", ` y${NBSP}`);

export const countSeats = (count: number) => (count === 1 ? "1 butaca" : `${count} butacas`);
