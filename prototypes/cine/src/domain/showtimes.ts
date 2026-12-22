import { MOVIES } from "./catalog";
import type { Movie, Showtime } from "./types";

export const DAYS_AHEAD = 5;

/** Horarios por sala; cada película tiene sala fija, así que no se solapan. */
const TIMES_BY_ROOM = [
  ["16:00", "18:45", "21:30"],
  ["16:30", "19:00", "22:15"],
  ["17:00", "20:00", "22:45"],
  ["16:15", "18:30", "20:45"],
  ["17:15", "19:45", "22:00"],
  ["12:00", "16:45", "18:50"],
] as const;

const pad = (value: number) => String(value).padStart(2, "0");

export function toLocalDate(date: Date): string {
  return `${String(date.getFullYear()).padStart(4, "0")}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

export function showtimeId(showtime: Pick<Showtime, "movieId" | "date" | "time" | "room">): string {
  return `${showtime.movieId}_${showtime.date}_${showtime.time.replace(":", "")}_s${showtime.room}`;
}

/** Instante de inicio en la zona horaria local. */
export function showtimeStart(showtime: Pick<Showtime, "date" | "time">): Date {
  return new Date(`${showtime.date}T${showtime.time}:00`);
}

function priceFor(day: Date, time: string): number {
  if (day.getDay() === 0 || day.getDay() === 6) return 990;
  return time < "18:00" ? 690 : 890;
}

/** Funciones posteriores a `now`, de hoy y los días siguientes, en orden cronológico. */
export function generateShowtimes(now: Date, movies: readonly Movie[] = MOVIES): Showtime[] {
  const showtimes: Showtime[] = [];
  for (let offset = 0; offset < DAYS_AHEAD; offset++) {
    const day = new Date(now.getFullYear(), now.getMonth(), now.getDate() + offset);
    const date = toLocalDate(day);
    movies.forEach((movie, index) => {
      const times = TIMES_BY_ROOM[index % TIMES_BY_ROOM.length]!;
      for (const time of times) {
        const key = { movieId: movie.id, date, time, room: index + 1 };
        if (showtimeStart(key) > now) {
          showtimes.push({ id: showtimeId(key), ...key, priceCents: priceFor(day, time) });
        }
      }
    });
  }
  return showtimes.sort((a, b) => showtimeStart(a).getTime() - showtimeStart(b).getTime());
}
