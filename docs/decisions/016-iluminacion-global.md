# 016 — Iluminación global de un rebote

- **Estado:** aceptada, como preset opcional (F6 / `--lighting=gi`)
- **Fecha:** 2026-12-13
- **Contexto:** PROMPT.md §7.3 («Futuro: GI de 1 rebote con acumulación temporal»).
  Pedida por el usuario tras comparar con demos de vóxeles con luz rebotada.

## Decisiones

1. **Un rayo de rebote por píxel**, con dirección al azar repartida según el coseno
   alrededor de la normal suavizada, de hasta `render.gi_distance` (96 vóxeles, 6 m).
   - **Si escapa:** recoge el cielo.
   - **Si choca:** recoge la superficie, iluminada por el sol (con un rayo de sombra de
     64 vóxeles) y por la luz de cielo barata. No hay segundo rebote.
   - **Emisivos:** si choca con uno, recoge su luz. La lava ilumina las paredes de
     verdad.
   - **Luciérnagas:** las muestras se limitan a 4 para evitarlas.
2. **Una cuarta parte de los píxeles por frame:** cada píxel lanza su rayo un frame
   de cada cuatro, en un patrón 2×2 que rota. Los demás frames reutiliza el historial.
   Con un rayo en cada píxel, el frame pasaba de 9 a 17 ms.
3. **Acumulación temporal:**
   - **Historial:** dos texturas `rgba16float` en ping-pong (bindings 10 y 11). En rgb
     va la luz indirecta acumulada; en a, la distancia a la cámara de ese frame.
   - **Reproyección:** cada píxel lleva su punto a la cámara del frame anterior. Esa
     cámara viaja en el uniform, relativa al origen actual de la ventana.
   - **Filtro:** promedio 3×3 de vecinos con una profundidad parecida, así que filtra
     en el tiempo y un poco en el espacio.
   - **Mezcla:** cada muestra nueva pesa un 20 % (`GI_BLEND`). Donde no hay historial
     (algo que se acaba de destapar), se usa la muestra tal cual.
4. **Sustituye** la luz de cielo plana y los 20 rayos cortos de AO (`ray_ambient`)
   del sombreado principal. Se conserva la AO de esquina (`corner_ao`) para los
   contactos. Lo que se ve a través de un translúcido sigue con el sombreado barato.
5. **Preset opcional.** F6 cicla entre «completa», «completa + GI», «solo sombras» y
   «sin iluminación». La GI no va por defecto porque cuesta 3–4 ms por frame y en campo
   abierto (la mayor parte del mundo) apenas cambia la imagen. Donde más se nota es en
   sitios cerrados, bajo copas densas y junto a emisivos.

## Coste (enchufado, modo de energía «Equilibrado» de Windows, 1080p)

| `--bench-fly` | Sin GI | Con GI |
|---|---|---|
| Media | 8,8–10,6 ms | 13,2–13,9 ms |
| p99 | 14,2–15,0 ms | 19,8–20,0 ms |

En escenas quietas, a 1600×900: el bosque pasa de 9,9 a 15,3 ms y la escena de lava
sobre hielo de 10,4 a 18,2 ms (gotas y vapor en el aire, muchos rayos cortos).

Ese día el equipo renderizaba en general el doble de lento que el 25 de noviembre: la
versión de ADR 013 midió 8,0–8,6 ms en vez de 4,5. Seguramente por el modo de energía.

## Limitaciones conocidas

- **Ruido y estelas:** al moverse rápido aparece algo de ruido en lo recién destapado,
  y las sombras de lo que se mueve dejan una estela breve (la historia pesa un 80 %).
- **Un solo rebote**, sin luz especular.
- **Sin comprobación visual sistemática:** al cerrar el cambio no se pudo comparar
  con y sin GI en la misma toma (la cámara del jugador no queda quieta entre
  ejecuciones). Queda pendiente evaluarla a la vista con F6.
