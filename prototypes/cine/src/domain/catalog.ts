import type { Movie } from "./types";

export const MOVIES: readonly Movie[] = [
  {
    id: "faro-dormido",
    title: "El faro dormido",
    synopsis:
      "La última farera de una isla casi vacía recibe señales de un barco que naufragó hace cuarenta años.",
    durationMinutes: 118,
    genre: "Misterio",
    rating: "12",
    poster: { from: "#0b2545", to: "#13708a", accent: "#ffd166", motif: "faro" },
  },
  {
    id: "luna-de-repuesto",
    title: "Luna de repuesto",
    synopsis:
      "Dos mecánicas espaciales tienen una noche para cambiar la luna sin que nadie en la Tierra se dé cuenta.",
    durationMinutes: 104,
    genre: "Ciencia ficción",
    rating: "7",
    poster: { from: "#1b1035", to: "#5b3a9b", accent: "#f4f1de", motif: "luna" },
  },
  {
    id: "expreso-de-las-once",
    title: "El expreso de las once",
    synopsis:
      "Un revisor descubre que todos los pasajeros del tren nocturno viajan con el mismo nombre.",
    durationMinutes: 131,
    genre: "Suspense",
    rating: "16",
    poster: { from: "#1a1a1d", to: "#950740", accent: "#f2a65a", motif: "tren" },
  },
  {
    id: "verano-en-marea-baja",
    title: "Verano en marea baja",
    synopsis:
      "Tres hermanos vuelven al pueblo costero de su infancia para vender una casa que se resiste a ser vendida.",
    durationMinutes: 97,
    genre: "Comedia dramática",
    rating: "Todos los públicos",
    poster: { from: "#f4845f", to: "#f7b267", accent: "#1d5c63", motif: "ola" },
  },
  {
    id: "segundo-acto",
    title: "Segundo acto",
    synopsis:
      "Una compañía de teatro arruinada finge un gran éxito y, para su espanto, el público empieza a llegar.",
    durationMinutes: 109,
    genre: "Comedia",
    rating: "7",
    poster: { from: "#6a040f", to: "#d00000", accent: "#ffe8d6", motif: "teatro" },
  },
  {
    id: "bosque-de-papel",
    title: "El bosque de papel",
    synopsis:
      "Una niña dibuja un bosque para esconderse y encuentra en él a los animales que otros niños olvidaron.",
    durationMinutes: 88,
    genre: "Animación",
    rating: "Todos los públicos",
    poster: { from: "#1b4332", to: "#74c69d", accent: "#fefae0", motif: "bosque" },
  },
];

export function findMovie(id: string): Movie | undefined {
  return MOVIES.find((movie) => movie.id === id);
}
