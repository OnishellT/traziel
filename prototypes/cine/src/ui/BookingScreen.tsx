import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  formatPrice,
  generateShowtimes,
  MAX_SEATS,
  occupiedSeats,
  toggleSeat,
  totalCents,
  type BookingError,
  type BookingResult,
  type Movie,
  type Reservation,
  type SeatId,
  type Showtime,
} from "../domain";
import type { ReservationRepository } from "../storage";
import { ConfirmationScreen } from "./ConfirmationScreen";
import { capitalize, countSeats, formatDate, joinSeats } from "./format";
import { errorMessage, NAME_REQUIRED } from "./messages";
import { ShowtimeGone } from "./MessageScreen";
import { hrefs } from "./routes";
import { ScreenHeading } from "./ScreenHeading";
import { SeatMap } from "./SeatMap";

interface Props {
  movie: Movie;
  showtime: Showtime;
  repository: ReservationRepository;
}

/** `id` cambia con cada aviso para que se vuelva a leer aunque el texto sea el mismo. */
interface Notice {
  id: number;
  text: string;
}

export function BookingScreen({ movie, showtime, repository }: Props) {
  const [occupied, setOccupied] = useState<ReadonlySet<SeatId> | null>(null);
  const [selected, setSelected] = useState<SeatId[]>([]);
  const [name, setName] = useState("");
  const [errors, setErrors] = useState<BookingError[]>([]);
  const [attempt, setAttempt] = useState(0);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [reservation, setReservation] = useState<Reservation | null>(null);
  const [gone, setGone] = useState(false);
  // El estado llega tarde para un doble clic; la referencia bloquea el segundo envío al momento.
  const locked = useRef(false);
  const nameInput = useRef<HTMLInputElement>(null);
  const errorBox = useRef<HTMLDivElement>(null);

  const showNotice = (text: string) => setNotice((last) => ({ id: (last?.id ?? 0) + 1, text }));

  useEffect(() => {
    let ignore = false;
    void repository.list().then((result) => {
      if (ignore) return;
      setOccupied(occupiedSeats(showtime.id, result.ok ? result.reservations : []));
      if (!result.ok) {
        showNotice("No se pueden leer las reservas guardadas en este navegador. Puede haber más butacas ocupadas.");
      }
    });
    return () => {
      ignore = true;
    };
  }, [repository, showtime.id]);

  // Con el teclado, aparta la butaca enfocada si el aviso la taparía. Con el dedo o el ratón el
  // plano no se mueve, para que un segundo toque no caiga en otra butaca.
  useEffect(() => {
    if (notice) document.querySelector("button.seat:focus-visible")?.scrollIntoView({ block: "nearest" });
  }, [notice]);

  // Los errores aparecen encima del botón y podrían quedar fuera de la ventana.
  useEffect(() => {
    errorBox.current?.scrollIntoView({ block: "nearest" });
  }, [attempt]);

  function handleToggle(seat: SeatId) {
    if (!occupied || locked.current) return;
    const result = toggleSeat(selected, seat, occupied);
    if (result.rejected === "occupied") {
      showNotice(`La butaca ${seat} está ocupada. Elige otra.`);
    } else if (result.rejected === "limit") {
      showNotice(`Puedes reservar un máximo de ${MAX_SEATS} butacas. Quita una para elegir otra.`);
    } else {
      setSelected(result.seats);
      setNotice(null);
      if (result.seats.length > 0) clearError("seats-required");
    }
  }

  function handleName(value: string) {
    setName(value);
    if (value.trim() !== "") clearError("name-required");
  }

  const clearError = (type: BookingError["type"]) =>
    setErrors((current) => current.filter((error) => error.type !== type));

  async function handleSubmit(event: FormEvent) {
    event.preventDefault();
    if (locked.current || !occupied) return;
    if (!generateShowtimes(new Date()).some(({ id }) => id === showtime.id)) {
      setGone(true);
      return;
    }

    locked.current = true;
    setSubmitting(true);
    let result: BookingResult;
    try {
      result = await repository.book({ showtime, name, seats: selected });
    } catch {
      result = { ok: false, errors: [{ type: "storage-write-failed" }] };
    }
    if (result.ok) {
      setReservation(result.reservation);
      return;
    }

    const taken = result.errors.flatMap((error) => (error.type === "seats-taken" ? error.seats : []));
    if (taken.length > 0) {
      const latest = await repository.list().catch(() => null);
      const reserved = latest?.ok ? occupiedSeats(showtime.id, latest.reservations) : occupied;
      setOccupied(new Set([...reserved, ...taken]));
      setSelected(selected.filter((seat) => !taken.includes(seat)));
    }
    setNotice(null);
    setErrors(result.errors);
    setAttempt((count) => count + 1);
    setSubmitting(false);
    locked.current = false;
    if (result.errors.some((error) => error.type === "name-required")) nameInput.current?.focus();
  }

  if (reservation) return <ConfirmationScreen reservation={reservation} movie={movie} />;
  if (gone) return <ShowtimeGone alwaysFocus />;

  // El nombre que falta se avisa junto a su campo, que recibe el foco; el resto, sobre el botón.
  const nameMissing = errors.some((error) => error.type === "name-required");
  const formErrors = errors.filter((error) => error.type !== "name-required");

  return (
    <>
      <a className="back" href={hrefs.pelicula(movie.id)}>
        <span aria-hidden="true">←</span> {movie.title}
      </a>
      <div className="booking-head">
        <ScreenHeading title={`Butacas para ${movie.title}`}>Elige tus butacas</ScreenHeading>
        <p>
          <strong>{movie.title}</strong>
          <span>
            {capitalize(formatDate(showtime))}, {showtime.time} · Sala {showtime.room}
          </span>
        </p>
      </div>
      <div className="booking">
        <section aria-labelledby="plano">
          <h2 id="plano" className="sr-only">
            Plano de la sala
          </h2>
          <p id="instruccion" className="hint">
            Pulsa una butaca para elegirla, hasta {MAX_SEATS}. Con teclado: flechas para moverte y
            Enter o Espacio para elegir.
          </p>
          {occupied ? (
            <SeatMap
              occupied={occupied}
              selected={selected}
              describedBy="instruccion"
              onToggle={handleToggle}
            />
          ) : (
            <p>Cargando el plano…</p>
          )}
          <div className="notice" role="status" aria-label="Avisos del plano">
            {notice && <p key={notice.id}>{notice.text}</p>}
          </div>
        </section>
        <form className="checkout" noValidate onSubmit={handleSubmit} aria-labelledby="reserva">
          <h2 id="reserva">Tu reserva</h2>
          <div className="summary" role="status" aria-atomic="true" aria-label="Resumen">
            <p>
              {selected.length === 0
                ? "Ninguna butaca elegida"
                : `${capitalize(countSeats(selected.length))}: ${joinSeats(selected)}`}
            </p>
            <p className="total">
              <span>Total</span>{" "}
              <strong>{formatPrice(totalCents(showtime.priceCents, selected.length))}</strong>
            </p>
          </div>
          <p className="unit-price">{formatPrice(showtime.priceCents)} por butaca</p>
          <div className="field">
            <label htmlFor="nombre">Nombre</label>
            <input
              ref={nameInput}
              id="nombre"
              name="nombre"
              autoComplete="name"
              maxLength={80}
              required
              value={name}
              aria-invalid={nameMissing}
              aria-describedby={nameMissing ? "nombre-error" : undefined}
              onChange={(event) => handleName(event.target.value)}
            />
            {nameMissing && (
              <p id="nombre-error" className="field-error">
                {NAME_REQUIRED}
              </p>
            )}
          </div>
          <div role="alert">
            {formErrors.length > 0 && (
              <div key={attempt} ref={errorBox} className="errors">
                <p>
                  <strong>La reserva no se ha creado</strong>
                </p>
                <ul>
                  {formErrors.map((error) => (
                    <li key={error.type}>{errorMessage(error)}</li>
                  ))}
                </ul>
              </div>
            )}
          </div>
          <button type="submit" className="button" aria-disabled={submitting || undefined}>
            {submitting ? "Reservando…" : "Confirmar reserva"}
          </button>
        </form>
      </div>
    </>
  );
}
