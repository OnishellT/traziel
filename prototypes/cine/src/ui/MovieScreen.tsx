import { formatPrice, generateShowtimes, type Movie, type Showtime } from "../domain";
import { capitalize, formatDate, formatDuration, formatRating, relativeDay } from "./format";
import { Poster } from "./Poster";
import { hrefs } from "./routes";
import { ScreenHeading } from "./ScreenHeading";

function groupByDay(showtimes: readonly Showtime[]): Showtime[][] {
  const days = new Map<string, Showtime[]>();
  for (const showtime of showtimes) {
    days.set(showtime.date, [...(days.get(showtime.date) ?? []), showtime]);
  }
  return [...days.values()];
}

export function MovieScreen({ movie, now }: { movie: Movie; now: Date }) {
  const days = groupByDay(generateShowtimes(now).filter((s) => s.movieId === movie.id));
  return (
    <>
      <a className="back" href={hrefs.cartelera}>
        <span aria-hidden="true">←</span> Cartelera
      </a>
      <article className="movie">
        <Poster poster={movie.poster} />
        <div className="movie-info">
          <ScreenHeading title={movie.title}>{movie.title}</ScreenHeading>
          <p className="movie-facts">
            {movie.genre} · {formatDuration(movie.durationMinutes)} · {formatRating(movie.rating)}
          </p>
          <p className="movie-synopsis">{movie.synopsis}</p>
        </div>
        <section className="showtimes" aria-labelledby="horarios">
          <h2 id="horarios">Horarios</h2>
          {days.map((day) => {
            const first = day[0]!;
            const relative = relativeDay(first, now);
            const date = formatDate(first);
            return (
              <div key={first.date} className="day">
                <h3>
                  {relative && <strong>{relative}</strong>}{" "}
                  {relative ? date : capitalize(date)}
                </h3>
                <ul>
                  {day.map((showtime) => (
                    <li key={showtime.id}>
                      <a className="showtime" href={hrefs.funcion(showtime.id)}>
                        <strong>{showtime.time}</strong>{" "}
                        <span>Sala {showtime.room}</span>{" "}
                        <span>{formatPrice(showtime.priceCents)}</span>
                        <span className="sr-only">, {date}</span>
                      </a>
                    </li>
                  ))}
                </ul>
              </div>
            );
          })}
        </section>
      </article>
    </>
  );
}
