import { formatPrice, type Movie, type Reservation } from "../domain";
import { capitalize, formatDate, joinSeats } from "./format";
import { Poster } from "./Poster";
import { hrefs } from "./routes";
import { ScreenHeading } from "./ScreenHeading";

interface Props {
  reservation: Reservation;
  movie: Movie;
}

export function ConfirmationScreen({ reservation, movie }: Props) {
  const { showtime, seats, name, code } = reservation;
  return (
    <div className="confirmation">
      <ScreenHeading title="Reserva confirmada" alwaysFocus>
        Reserva confirmada
      </ScreenHeading>
      <p>Guarda el código: no se envía por correo.</p>
      <div className="ticket">
        <Poster poster={movie.poster} />
        <dl>
          <div className="wide ticket-movie">
            <dt>Película</dt>
            <dd>{movie.title}</dd>
          </div>
          <div className="wide">
            <dt>Fecha</dt>
            <dd>{capitalize(formatDate(showtime))}</dd>
          </div>
          <div>
            <dt>Hora</dt>
            <dd>{showtime.time}</dd>
          </div>
          <div>
            <dt>Sala</dt>
            <dd>{showtime.room}</dd>
          </div>
          <div className="wide">
            <dt>{seats.length === 1 ? "Butaca" : "Butacas"}</dt>
            <dd>{joinSeats(seats)}</dd>
          </div>
          <div className="wide">
            <dt>Nombre</dt>
            <dd>{name}</dd>
          </div>
          <div className="wide">
            <dt>Total</dt>
            <dd>{formatPrice(reservation.totalCents)}</dd>
          </div>
          <div className="wide ticket-code">
            <dt>Código</dt>
            <dd>{code}</dd>
          </div>
        </dl>
      </div>
      <a className="button" href={hrefs.cartelera}>
        Volver a la cartelera
      </a>
    </div>
  );
}
