import { useEffect, useRef, type ReactNode } from "react";
import { hasNavigated } from "./router";

interface Props {
  children: ReactNode;
  /** Título de la pestaña. */
  title: string;
  /** La pantalla cambia sin cambiar de ruta, así que el foco se mueve siempre. */
  alwaysFocus?: boolean;
}

/** Encabezado principal: recibe el foco al cambiar de pantalla. */
export function ScreenHeading({ children, title, alwaysFocus = false }: Props) {
  const ref = useRef<HTMLHeadingElement>(null);

  useEffect(() => {
    document.title = `${title} · Cine Marquesina`;
  }, [title]);

  useEffect(() => {
    if (!alwaysFocus && !hasNavigated()) return;
    window.scrollTo(0, 0);
    ref.current?.focus({ preventScroll: true });
  }, [alwaysFocus]);

  return (
    <h1 ref={ref} tabIndex={-1}>
      {children}
    </h1>
  );
}
