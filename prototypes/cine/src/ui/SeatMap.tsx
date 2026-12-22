import { useRef, useState, type KeyboardEvent } from "react";
import { ROWS, SEATS, SEATS_PER_ROW, type Seat, type SeatId } from "../domain";

interface Props {
  occupied: ReadonlySet<SeatId>;
  selected: readonly SeatId[];
  describedBy: string;
  onToggle: (seat: SeatId) => void;
}

type SeatState = "libre" | "seleccionada" | "ocupada";

const SYMBOL: Record<Exclude<SeatState, "libre">, string> = { seleccionada: "✓", ocupada: "×" };

/** Deja libre la columna del pasillo, en el centro. */
const columnOf = (number: number) => (number > SEATS_PER_ROW / 2 ? number + 2 : number + 1);

/** Índice de la butaca a la que lleva la tecla, o `undefined` si no mueve el foco. */
function moveFocus(index: number, event: KeyboardEvent): number | undefined {
  const column = index % SEATS_PER_ROW;
  const rowStart = index - column;
  switch (event.key) {
    case "ArrowLeft":
      return Math.max(index - 1, rowStart);
    case "ArrowRight":
      return Math.min(index + 1, rowStart + SEATS_PER_ROW - 1);
    case "ArrowUp":
      return index - SEATS_PER_ROW < 0 ? index : index - SEATS_PER_ROW;
    case "ArrowDown":
      return index + SEATS_PER_ROW >= SEATS.length ? index : index + SEATS_PER_ROW;
    case "Home":
      return event.ctrlKey ? 0 : rowStart;
    case "End":
      return event.ctrlKey ? SEATS.length - 1 : rowStart + SEATS_PER_ROW - 1;
    default:
      return undefined;
  }
}

export function SeatMap({ occupied, selected, describedBy, onToggle }: Props) {
  // Una sola parada de tabulación: solo la butaca activa tiene tabIndex 0.
  const [active, setActive] = useState<SeatId>(SEATS[0]!.id);
  const buttons = useRef(new Map<SeatId, HTMLButtonElement>());

  function handleKeyDown(event: KeyboardEvent) {
    if (event.altKey || event.metaKey) return;
    const target = moveFocus(SEATS.findIndex((seat) => seat.id === active), event);
    if (target === undefined) return;
    event.preventDefault();
    buttons.current.get(SEATS[target]!.id)?.focus();
  }

  function renderSeat({ id, row, number }: Seat) {
    const state: SeatState = occupied.has(id)
      ? "ocupada"
      : selected.includes(id)
        ? "seleccionada"
        : "libre";
    return (
      <span key={id} role="gridcell" style={{ gridColumn: columnOf(number) }}>
        <button
          ref={(element) => {
            if (element) buttons.current.set(id, element);
            else buttons.current.delete(id);
          }}
          type="button"
          className={`seat seat-${state}`}
          aria-label={`Fila ${row}, butaca ${number}, ${state}`}
          aria-disabled={state === "ocupada" || undefined}
          tabIndex={id === active ? 0 : -1}
          onFocus={() => setActive(id)}
          onClick={() => {
            setActive(id);
            onToggle(id);
          }}
        >
          {state === "libre" ? number : SYMBOL[state]}
        </button>
      </span>
    );
  }

  return (
    <div className="room">
      <div className="screen">
        <span>Pantalla</span>
      </div>
      <div
        className="seats"
        role="grid"
        aria-label="Plano de la sala"
        aria-describedby={describedBy}
        onKeyDown={handleKeyDown}
      >
        <div className="seat-row seat-numbers" aria-hidden="true">
          {Array.from({ length: SEATS_PER_ROW }, (_, i) => (
            <span key={i} style={{ gridColumn: columnOf(i + 1) }}>
              {i + 1}
            </span>
          ))}
        </div>
        {ROWS.map((row) => (
          <div key={row} className="seat-row" role="row">
            <span role="rowheader" aria-label={`Fila ${row}`}>
              {row}
            </span>
            {SEATS.filter((seat) => seat.row === row).map(renderSeat)}
          </div>
        ))}
      </div>
      <ul className="legend" aria-label="Leyenda">
        <li>
          <span className="seat seat-libre" aria-hidden="true">
            5
          </span>
          Libre
        </li>
        <li>
          <span className="seat seat-seleccionada" aria-hidden="true">
            {SYMBOL.seleccionada}
          </span>
          Seleccionada
        </li>
        <li>
          <span className="seat seat-ocupada" aria-hidden="true">
            {SYMBOL.ocupada}
          </span>
          Ocupada
        </li>
      </ul>
    </div>
  );
}
