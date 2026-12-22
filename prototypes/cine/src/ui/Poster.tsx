import { useId, type ReactNode } from "react";
import type { Poster as PosterData, PosterMotif } from "../domain";

type Motif = (poster: PosterData) => ReactNode;

const MOTIFS: Record<PosterMotif, Motif> = {
  faro: ({ from, accent }) => (
    <>
      <path d="M168 122 -20 40V196Z" fill={accent} opacity=".85" />
      <path d="M192 122 320 84V160Z" fill={accent} opacity=".4" />
      <path d="M0 312h300v88H0Z" fill={from} />
      <path d="M88 330c20-34 48-46 92-46s76 14 100 46Z" fill="#06182f" />
      <path d="m164 148-14 146h60l-14-146Z" fill="#f3f7f5" />
      <path d="m160 186-3 32h46l-3-32ZM154 250l-3 32h58l-3-32Z" fill="#c8452f" />
      <path d="M158 138h44v12h-44ZM166 104h28v34h-28ZM162 104l18-20 18 20Z" fill="#06182f" />
      <circle cx="180" cy="122" r="9" fill={accent} />
      <path d="M22 344h72l-12 18H36ZM52 344v-40l28 34Z" fill="#8fc3cf" opacity=".55" />
      <path d="M0 372q25-10 50 0t50 0 50 0 50 0 50 0 50 0" fill="none" stroke="#8fc3cf" strokeWidth="3" opacity=".5" />
    </>
  ),
  luna: ({ from, accent }) => (
    <>
      {[[34, 52], [250, 40], [276, 180], [22, 210], [120, 28], [60, 300], [262, 296]].map(([x, y]) => (
        <circle key={`${x}-${y}`} cx={x} cy={y} r="2.5" fill={accent} />
      ))}
      <circle cx="158" cy="164" r="104" fill={accent} />
      <path d="M158 60a104 104 0 0 1 104 104H158Z" fill={from} />
      <path d="M174 44a104 104 0 0 1 104 104H174Z" fill="#ff9f6b" />
      <circle cx="112" cy="140" r="20" fill="#cfc8e6" />
      <circle cx="136" cy="214" r="13" fill="#cfc8e6" />
      <circle cx="196" cy="206" r="24" fill="#cfc8e6" />
      <path d="M190 400 206 164M222 400 234 164M205 190h26M203 220h27M201 250h27M199 280h27M197 310h27M195 340h27M193 370h28" stroke="#ff9f6b" strokeWidth="5" fill="none" />
      <path d="M0 400V360q80-34 160-14t140-6v60Z" fill={from} />
      <path d="M202 274h34v-36q0-12-17-12t-17 12ZM204 270h12v34h-12ZM222 270h12v26h-12ZM204 244l-10-26 8-4 12 24ZM234 244l10-26-8-4-12 24Z" fill="#fff" />
      <circle cx="219" cy="212" r="17" fill="#fff" />
      <path d="M207 206h24v10q-12 8-24 0Z" fill={from} />
    </>
  ),
  tren: ({ from, accent }) => (
    <>
      <circle cx="232" cy="70" r="30" fill={accent} opacity=".9" />
      <path d="M0 128 70 84l54 40 60-52 116 66v60H0Z" fill={from} opacity=".6" />
      {[0, 1].map((row) => (
        <g key={row} transform={`translate(${row ? -46 : 0} ${156 + row * 112})`}>
          <rect x={row ? 0 : 18} width="400" height="88" rx="12" fill="#121014" />
          <rect x={row ? 0 : 18} y="66" width="400" height="6" fill={accent} />
          {[0, 1, 2, 3, 4].map((i) => (
            <g key={i} transform={`translate(${36 + i * 68} 14)`}>
              <rect width="50" height="42" rx="5" fill={accent} />
              <circle cx="25" cy="19" r="8" fill="#121014" />
              <path d="M10 42q2-15 15-15t15 15ZM14 13h22v-3h-5l-2-7h-8l-2 7h-5Z" fill="#121014" />
            </g>
          ))}
          {[60, 92, 196, 228, 332].map((x) => (
            <circle key={x} cx={x} cy="90" r="9" fill="#121014" stroke={accent} strokeWidth="2" />
          ))}
          <path d="M-20 101h440" stroke="#121014" strokeWidth="4" />
        </g>
      ))}
      <path d="M0 384h300" stroke={accent} strokeWidth="3" strokeDasharray="30 12" opacity=".7" />
    </>
  ),
  ola: ({ accent }) => (
    <>
      <circle cx="78" cy="96" r="46" fill="#fff3d6" />
      <path d="M0 236q90-46 300-22v90H0Z" fill="#ffe2ad" />
      <path d="M152 146h92v78h-92Z" fill="#fffaf0" />
      <path d="m138 150 60-50 60 50Z" fill="#b5402c" />
      <path d="M188 180h22v44h-22ZM162 166h16v18h-16ZM220 166h16v18h-16Z" fill={accent} />
      <path d="M226 100h12v28h-12Z" fill="#b5402c" />
      {[44, 78, 112].map((x) => (
        <g key={x} fill={accent}>
          <circle cx={x} cy="190" r="8" />
          <path d={`M${x} 198l13 34h-6v18h-14v-18h-6Z`} />
        </g>
      ))}
      <path d="M0 286q38-26 75 0t75 0 75 0 75 0v114H0Z" fill="#4f9c9a" />
      <path d="M0 322q38-24 75 0t75 0 75 0 75 0v78H0Z" fill="#2f7c7e" />
      <path d="M0 358q38-22 75 0t75 0 75 0 75 0v42H0Z" fill={accent} />
    </>
  ),
  teatro: ({ from, accent }) => (
    <>
      <path d="M150 0 62 320h176Z" fill={accent} opacity=".28" />
      <path d="M0 312h300v88H0Z" fill="#3b0208" />
      <ellipse cx="150" cy="326" rx="92" ry="17" fill={accent} />
      <path d="M128 226h44v50h-44ZM124 276h52v9h-52ZM128 285h7v40h-7ZM165 285h7v40h-7Z" fill="#3b0208" />
      <path d="M0 0h92Q86 180 34 236q26 40 22 104H0Z" fill={from} />
      <path d="M300 0h-92q6 180 58 236-26 40-22 104h56Z" fill={from} />
      <path d="M22 0q4 190-4 340M50 0q0 150-26 226M250 0q0 150 26 226M278 0q-4 190 4 340" stroke="#a50d1c" strokeWidth="6" fill="none" />
      <path d="M0 0h300v36q-25 26-50 0-25 26-50 0-25 26-50 0-25 26-50 0-25 26-50 0-25 26-50 0Z" fill="#8c0615" />
      {[30, 78, 126, 174, 222, 270].map((x) => (
        <path key={x} d={`M${x - 19} 400v-22a19 17 0 0 1 38 0v22Z`} fill="#160104" />
      ))}
    </>
  ),
  bosque: ({ from, accent }) => (
    <>
      <circle cx="218" cy="82" r="36" fill={accent} />
      {[[40, 130, "#a5d6ae"], [120, 104, "#a5d6ae"], [200, 146, "#a5d6ae"], [280, 116, "#a5d6ae"], [0, 196, "#4c9a6c"], [84, 176, "#4c9a6c"], [172, 206, "#4c9a6c"], [256, 184, "#4c9a6c"]].map(
        ([x, y, fill]) => (
          <g key={`${x}`} transform={`translate(${x} ${y})`}>
            <path d="M0 0 54 240H-54Z" fill={`${fill}`} />
            <path d="M0 0 54 240H0Z" fill="#0b2a1f" opacity=".16" />
          </g>
        ),
      )}
      <path d="M0 330 60 306l70 20 80-26 90 28v72H0Z" fill={from} />
      <path d="m128 300-6-34 20 14h20l20-14-6 34-24 26Z" fill="#e8743b" />
      <path d="m152 326-14-18 14 5 14-5Z" fill={accent} />
      <circle cx="142" cy="298" r="3" fill="#102a20" />
      <circle cx="162" cy="298" r="3" fill="#102a20" />
      <path d="M300 400h-70l70-60Z" fill={accent} />
      <path d="M230 400l22-44 48-16Z" fill="#d9d5b4" />
    </>
  ),
};

/** Cartel dibujado en local. Es decorativo: el título siempre está al lado en texto. */
export function Poster({ poster }: { poster: PosterData }) {
  const id = useId();
  return (
    <svg className="poster" viewBox="0 0 300 400" preserveAspectRatio="xMidYMid slice" aria-hidden="true">
      <linearGradient id={id} x1="0" y1="0" x2="0" y2="1">
        <stop stopColor={poster.from} />
        <stop offset="1" stopColor={poster.to} />
      </linearGradient>
      <rect width="300" height="400" fill={`url(#${id})`} />
      {MOTIFS[poster.motif](poster)}
    </svg>
  );
}
