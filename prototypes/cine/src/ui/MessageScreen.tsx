import { hrefs } from "./routes";
import { ScreenHeading } from "./ScreenHeading";

interface Props {
  title: string;
  text: string;
  alwaysFocus?: boolean;
}

export function MessageScreen({ title, text, alwaysFocus }: Props) {
  return (
    <div className="message">
      <ScreenHeading title={title} alwaysFocus={alwaysFocus}>
        {title}
      </ScreenHeading>
      <p>{text}</p>
      <a className="button" href={hrefs.cartelera}>
        Volver a la cartelera
      </a>
    </div>
  );
}

export function ShowtimeGone({ alwaysFocus }: { alwaysFocus?: boolean }) {
  return (
    <MessageScreen
      alwaysFocus={alwaysFocus}
      title="Esta función ya no está disponible"
      text="Puede que ya haya empezado o que el enlace sea antiguo. En la cartelera están todas las funciones que quedan."
    />
  );
}
