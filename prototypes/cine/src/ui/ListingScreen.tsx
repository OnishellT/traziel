import { generateShowtimes, MOVIES } from "../domain";
import { formatDate, formatDuration, formatRating, relativeDay } from "./format";
import { Poster } from "./Poster";
import { hrefs } from "./routes";
import { ScreenHeading } from "./ScreenHeading";

export function ListingScreen({ now }: { now: Date }) {
  const showtimes = generateShowtimes(now);
  return (
    <>
      <div className="listing-intro">
        <ScreenHeading title="Cartelera">Cartelera</ScreenHeading>
        <p>Elige una película, mira sus horarios y reserva tus butacas.</p>
      </div>
      <ul className="listing">
        {MOVIES.map((movie) => {
          const next = showtimes.find((showtime) => showtime.movieId === movie.id);
          return (
            <li key={movie.id} className="card">
              <Poster poster={movie.poster} />
              <h2>
                <a href={hrefs.pelicula(movie.id)}>{movie.title}</a>
              </h2>
              <p>{movie.genre}</p>
              <p>{formatDuration(movie.durationMinutes)}</p>
              <p>{formatRating(movie.rating)}</p>
              {next && (
                <p className="card-next">
                  Próxima: {(relativeDay(next, now) ?? formatDate(next)).toLowerCase()}, {next.time}
                </p>
              )}
            </li>
          );
        })}
      </ul>
    </>
  );
}
