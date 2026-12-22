import { useState } from "react";
import { findMovie, generateShowtimes } from "./domain";
import { createLocalStorageRepository, type ReservationRepository } from "./storage";
import { BookingScreen } from "./ui/BookingScreen";
import { ListingScreen } from "./ui/ListingScreen";
import { MessageScreen, ShowtimeGone } from "./ui/MessageScreen";
import { MovieScreen } from "./ui/MovieScreen";
import { useHash } from "./ui/router";
import { hrefs, parseHash, type Route } from "./ui/routes";

const localRepository = createLocalStorageRepository();

interface ScreenProps {
  route: Route;
  repository: ReservationRepository;
}

/** Se monta de nuevo en cada ruta, así que `now` es el momento en que se abrió la pantalla. */
function Screen({ route, repository }: ScreenProps) {
  const [now] = useState(() => new Date());

  if (route.screen === "cartelera") return <ListingScreen now={now} />;
  if (route.screen === "pelicula") {
    const movie = findMovie(route.movieId);
    if (movie) return <MovieScreen movie={movie} now={now} />;
  }
  if (route.screen === "funcion") {
    const showtime = generateShowtimes(now).find(({ id }) => id === route.showtimeId);
    const movie = showtime && findMovie(showtime.movieId);
    if (!movie) return <ShowtimeGone />;
    return <BookingScreen movie={movie} showtime={showtime} repository={repository} />;
  }
  return (
    <MessageScreen
      title="No encontramos esta página"
      text="La dirección no corresponde a ninguna película ni función de la cartelera."
    />
  );
}

export function App({ repository = localRepository }: { repository?: ReservationRepository }) {
  const hash = useHash();
  const route = parseHash(hash);
  return (
    <div className={route.screen === "funcion" ? "app app-dark" : "app"}>
      <p className="prototype" role="note">
        <strong>Prototipo:</strong> las reservas son de prueba y no se cobra nada.
      </p>
      <header className="marquee">
        <a href={hrefs.cartelera}>Cine Marquesina</a>
      </header>
      <main>
        <Screen key={hash} route={route} repository={repository} />
      </main>
    </div>
  );
}
