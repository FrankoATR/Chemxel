# 017 — Primer prototipo de supervivencia

- **Estado:** aceptada
- **Fecha:** 2026-12-13
- **Contexto:** petición del usuario: romper y colocar con alcance corto, por grupos,
  con dureza y herramientas, descontando del inventario, con objetos que caen al
  romper.

## Decisiones

1. **Modo por mundo.**
   - Los mundos nuevos son de supervivencia (`survival.enabled` en `config.ron`). El
     modo se guarda en `world.ron` (`survival`).
   - Las partidas anteriores no lo tienen y siguen en creativo.
   - `--creative` juega la sesión en creativo, y los benchmarks siempre van en
     creativo.
2. **Alcance y volumen.**
   - Alcance de `survival.reach` (64 vóxeles, 4 m), y radio del pincel hasta
     `survival.max_radius` (8).
   - El volumen es una esfera o un cubo (tecla `V`, también en creativo). La vista
     previa del pincel muestra la forma.
3. **Romper por grupos** (`mining::step_break`). Al mantener el clic izquierdo, el
   volumen se convierte en un trabajo:
   - **Orden:** las celdas se ordenan de la más cercana al ojo a la más lejana.
   - **Grupos:** se rompen de `survival.group` (24) en 24, cuando el tiempo
     acumulado paga la suma de lo que cuesta cada vóxel.
   - **Coste de un vóxel:** `hardness / 4096` segundos (la dureza va por bloque de
     1 m) con la herramienta del material. Con otra herramienta o a mano cuesta
     `1 / hand_speed` veces más (×4).
   - **Sin herramienta:** si el material tiene `needs_tool` y no se lleva su
     herramienta, el vóxel no se rompe y el HUD avisa («needs a pickaxe»).
   - **Siguiente volumen:** el trabajo sigue mientras la mira esté dentro del volumen.
     Al acabarlo, si el botón sigue pulsado, empieza el siguiente bajo la mira.
   - Solo se rompen sólidos y polvos.
4. **Caída de objetos.**
   - Cada vóxel roto se conserva con la probabilidad `drop_chance` de su material:
     roca 0,6, tierra 0,85, arena 0,9, madera 0,9, hojas 0,3, vidrio 0,2,
     vegetación 0,2–0,5. El resto se pierde.
   - Lo conservado de cada grupo cae como un objeto por material en el centro de lo
     roto (`drops.rs`). Se funde con objetos iguales a menos de 6 vóxeles.
   - **Física:** cae con gravedad y se posa sobre sólidos y polvos.
   - **Recogida:** a menos de `pickup_radius` (28 vóxeles) vuela hacia el jugador y
     entra al inventario; lo que no cabe se queda en el suelo.
   - **Vida:** desaparece a los `drop_lifetime` (600 s) y se guarda con la partida.
5. **Colocar por grupos** (`mining::step_place`):
   - **Orden:** del fondo hacia el jugador.
   - **Ritmo:** `place_rate` vóxeles por segundo (2 048), en grupos de 24.
   - **Inventario:** se descuenta de la casilla seleccionada y se para antes si se
     acaba.
6. **Inventario con cantidades.**
   - **Casillas:** barra de 8 y mochila de 24. Cada casilla guarda un material con su
     cantidad (en vóxeles; pilas de `stack_size` = 4 096, un bloque) o una
     herramienta.
   - **Al empezar:** pico, pala y hacha.
   - **`Enter`:** en supervivencia abre la mochila, donde se arrastra entre casillas;
     en creativo sigue el catálogo ilimitado.
   - **Guardado:** las casillas van a `world.ron` (`items`). El campo antiguo
     `hotbar` solo se lee.
7. **Materiales:** campos nuevos `hardness`, `tool` (`pickaxe` / `shovel` / `axe`),
   `needs_tool` y `drop_chance`. Necesitan pico la piedra, la arenisca, el basalto y
   la obsidiana.
8. **Render de los objetos caídos** (`drops.wgsl`).
   - **Forma:** cubitos del color del material, dibujados en la pasada de partículas
     (antes que ellas) y ocultos tras los vóxeles con la distancia del raymarch.
   - **Borde:** blanco brillante y semitransparente que parpadea. Mide unos 2 píxeles
     de pantalla, calculados con `fwidth` sobre la distancia al borde de la cara.
   - **Reloj:** el tiempo para el parpadeo va en `FrameUniform.gi.w`.

## Durezas (segundos por bloque con la herramienta adecuada)

| Material | Herramienta | Dureza | ¿Obligatoria? | Caída |
|---|---|---|---|---|
| Piedra | pico | 4 | sí | 0,6 |
| Arenisca / basalto | pico | 3 / 5 | sí | 0,65 / 0,6 |
| Obsidiana | pico | 12 | sí | 0,7 |
| Hielo / vidrio | pico | 2 / 1,5 | no | 0,5 / 0,2 |
| Tierra / hierba / arena / ceniza | pala | 1 / 1,2 / 0,8 / 0,3 | no | 0,85 / 0,8 / 0,9 / 0,9 |
| Madera | hacha | 2,5 | no | 0,9 |
| Hojas | — | 0,3 | — | 0,3 |
| Hierba alta / flores | — | 0,1 | — | 0,2 / 0,5 |

Ejemplo: una esfera de radio 6 (~900 vóxeles) de piedra con pico tarda unos 0,9 s;
de tierra a mano, ~0,9 s; con pala, ~0,2 s.

## Tests

- **`mining`:**
  - la dureza y las herramientas fijan el tiempo, y la piedra no se rompe a mano;
  - se rompe por grupos del ojo hacia el fondo y paga la dureza;
  - se conserva más o menos `drop_chance`;
  - se coloca desde el fondo y para al acabarse el inventario;
  - formas.
- **`inventory`:** las pilas se llenan, se toman y se guardan con las herramientas, y
  lo que no cabe se devuelve.
- **`drops`:** caen, se posan, se funden, se recogen, se guardan y caducan.
- **`save`:** la cabecera con modo, casillas y objetos caídos va y vuelve igual.
- **Shaders:** `drops.wgsl` se valida con naga.

## Limitaciones conocidas

- **Sin fabricación:** las herramientas no se gastan.
- **Sin salud, hambre ni enemigos.**
- **Sin animación de grietas:** el progreso de romper es un texto bajo la mira.
- **Objetos sin choque lateral:** caen recto y se posan, sin deslizarse por
  pendientes.
- **Líquidos:** no se pueden recoger (no hay cubo).
- **No se ha probado a mano:** al cerrar el cambio no se pudo jugar para comprobar
  la sensación (velocidades, tamaños de los objetos, parpadeo). Los valores están
  en `config.ron` y `basic.ron` para ajustarlos.
