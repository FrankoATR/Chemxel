# Chemxel

Sandbox de **microvóxeles** con física y química emergentes. Cada bloque de 1 m está
formado por 16×16×16 microvóxeles, y cada uno es de un material con propiedades propias:
la arena cae y se apila, el agua fluye, el calor se difunde, la madera arde, la piedra se
funde en lava y las estructuras sin soporte se desprenden.

Inspiración: Noita (simulación celular), Teardown (render y destrucción de vóxeles) y
Minecraft (mundo por chunks, construcción).

> La especificación completa (visión, arquitectura, hoja de ruta) está en
> [PROMPT.md](PROMPT.md).

## Estado

| Hito | Estado |
|---|---|
| 0 — Esqueleto | ✅ Completado |
| 1 — Chunk raymarcheado | ✅ Completado |
| 2 — Mundo y edición | ✅ Completado |
| 3 — Autómata celular | ✅ Completado |
| 4 — Temperatura | ✅ Completado |
| 5 — Reacciones y fuego | ✅ Completado |
| 6 — Integridad y rígidos | ✅ Completado |
| 7 — Iluminación | ✅ Completado |
| 8 — Jugador y guardado | ✅ Completado |

Hoy el juego genera un mundo procedural infinito (colinas, montañas, playas y mar) que se
carga y descarga alrededor de la cámara en segundo plano, con 16 chunks (64 m) de distancia
de render. Se puede excavar y construir con un pincel esférico en tiempo real, y un overlay
de depuración (F3) muestra rendimiento, memoria y herramientas. La arena cae y forma
montículos, el agua fluye y se nivela, los gases suben. El calor se difunde y viaja con el
material: la lava funde el hielo, el agua hierve, el vapor sube y se condensa lejos, y la
lava se solidifica en piedra al enfriarse (vista de calor con F5). Hay química: la lava
que toca agua se apaga en obsidiana, el ácido disuelve la roca y el fuego se propaga por
madera y hojas, sube en llamas, deja un poco de ceniza y humo, y se apaga con agua. Los
líquidos (agua, lava, ácido) llevan un nivel de llenado por vóxel: un estanque queda con la
superficie plana y lisa, el agua se derrama por los bordes y se reparte, y un charco deja
de extenderse en vez de temblar; al caer salpica espuma (o chispas, la lava). Las
películas finas se evaporan, suben y forman nubes que
se desvanecen; la lava fina hace costra de basalto. Lo que queda
suelto cae: al excavar la base de una torre, quemar un tronco o disolver un apoyo con
ácido, la pieza se convierte en un cuerpo rígido (rapier3d) que cae, vuelca, choca y,
al quedarse quieta, vuelve a formar parte del mundo. Solo se simulan las zonas que
cambian, en paralelo, a 30 Hz fijos y desacoplado del render. El render es raymarching en
GPU sobre brickmaps.

La imagen tiene sombras del sol, oclusión ambiental, lava y fuego que brillan e iluminan
lo que tienen cerca, agua, vapor y vidrio translúcidos, y niebla (F6 alterna la calidad).
Las normales se suavizan con la pendiente cercana y el ruido de color es suave, para que
los escalones de vóxeles no se lean como cubos grandes (`render.smooth_normals` y
`color_noise` en `assets/config.ron`).
El mundo generado tiene prados con hierba alta y manchas de flores, acantilados con
vetas de roca, rocas sueltas y bosques de árboles verdes, de otoño y dorados.
Se camina con colisión (saltar, subir escalones, nadar; la hierba alta se atraviesa) o se
vuela (F), y el mundo se guarda solo: al salir y volver a entrar todo sigue como estaba.
Las partidas creadas antes de este paisaje conservan su terreno; para verlo, crea un mundo
nuevo con `--world=NOMBRE`.

Referencia (RTX 5060 Laptop, 1080p, sin vsync): ~240 FPS volando a 20 m/s sobre el
terreno con toda la iluminación (~470 sin ella). El detalle y las métricas de cada hito están en
la sección "Estado del proyecto" de [PROMPT.md](PROMPT.md#12-estado-del-proyecto).

## Requisitos

- [Rust](https://rustup.rs/) stable (el repo fija el canal con `rust-toolchain.toml`).
- Drivers de GPU con Vulkan, DirectX 12 o Metal.
- **Windows:** Visual Studio Build Tools con el componente "Desarrollo de escritorio con C++".
- **Linux:** `libx11-dev libxkbcommon-dev libwayland-dev` (o equivalentes).

## Compilar y ejecutar

```bash
cargo run --release              # ejecuta el juego
cargo test --workspace           # tests
cargo bench -p mv_benches        # benchmarks (Criterion)
./scripts/ci.sh                  # chequeos completos (Windows: .\scripts\ci.ps1)
```

Materiales y reacciones: `assets/materials/*.ron` y `assets/reactions/*.ron` (esquema en
[crates/mv_materials/README.md](crates/mv_materials/README.md)). En builds de debug (o con
`--hot-reload`) el juego los vuelve a cargar al guardarlos; si un archivo no es válido, lo
dice en el log y sigue con la versión anterior.

Profiling con [Tracy](https://github.com/wolfpld/tracy):

```bash
cargo run --profile profiling -p mv_game --features profile
```

Aceptación del autómata (100k vóxeles de arena y agua, ms por tick):

```bash
cargo bench -p mv_benches --bench sim_drop   # sin ventana, en una cuenca de piedra
cargo run --release -- --bench-drop          # en el juego, sobre el terreno real
cargo bench -p mv_benches --bench sim_thermal # temperatura: lava sobre hielo, sin ventana
cargo run --release -- --bench-heat          # lo mismo en el juego, con la vista de calor
cargo bench -p mv_benches --bench sim_fire    # incendio de un bosque 6×6, sin ventana
cargo run --release -- --bench-fire          # lo mismo en el juego, sobre el terreno real
cargo run --release -- --bench-tower         # torre con la base excavada (cuerpos rígidos)
```

Para medir, el portátil debe estar enchufado: con batería la CPU baja de frecuencia y los
tiempos se duplican.

Benchmark de streaming en el juego real (espera a que cargue el mundo, vuela en línea recta
y escribe en el log percentiles de tiempo de frame y memoria; usar con `vsync: false`):

```bash
cargo run --release -- --bench-fly        # 20 s; --bench-fly=60 para 60 s
cargo run --release -- --bench-fly --lighting=off   # o shadows / full: coste de la iluminación
```

Partidas: `saves/<mundo>/` en la carpeta del proyecto (o `CHEMXEL_SAVES_DIR`), tanto con `cargo run` como abriendo `target/release/chemxel.exe`. Se guarda cada minuto y al salir. Si el juego no arranca, el motivo queda en `chemxel-error.log` junto al ejecutable.

```bash
cargo run --release -- --world=isla      # otra partida (por defecto: default)
cargo run --release -- --creative        # esta sesión en creativo (sin límites)
cargo run --release -- --time=0.0        # empezar a esa hora: 0 medianoche, 0.25 amanecer, 0.5 mediodía
cargo run --release -- --no-save         # no guardar nada esta vez
cargo run --release -- --spawn=-260,-1800 # empezar sobre esa columna (en microvóxeles)
```

Los benchmarks no guardan, salvo que se indique `--world=`.

Logs: variable `RUST_LOG`, p. ej. `RUST_LOG=chemxel=debug cargo run --release`.
Backend gráfico forzado: `WGPU_BACKEND=dx12` (o `vulkan`).

## Configuración

`assets/config.ron` contiene los parámetros ajustables. Todos los campos son opcionales:

- **Ventana:** tamaño, título.
- **Render:** vsync, distancia horizontal y vertical, memoria del brick pool, slots de
  chunk, presupuesto de subida por frame, campo de visión, dirección del sol, distancia
  de sombras, intensidad de la oclusión ambiental, aspecto de los vóxeles y número máximo
  de partículas.
- **Mundo:** semilla, nivel del mar, forma del terreno (colinas, rugosidad,
  acantilados, roca), densidad de hierba, flores, árboles y rocas, margen de descarga,
  trabajos de generación en paralelo.
- **Controles:** velocidad de la cámara, sensibilidad del ratón.
- **Pincel:** radio inicial y máximo, alcance, repeticiones por segundo.
- **Jugador:** velocidad al caminar, salto, gravedad, altura de escalón, tamaño, empezar
  caminando o volando; cada cuántos segundos se autoguarda (`world.autosave_seconds`).
- **Integridad y física:** tamaño mínimo y máximo de las piezas que caen, profundidad del
  ancla bajo el terreno, gravedad, criterio de reposo, número máximo de cuerpos. Para medir FPS reales, pon
`vsync: false`. Para usar otra carpeta de assets: variable de entorno `CHEMXEL_ASSETS_DIR`.

## Supervivencia

Los mundos nuevos son de supervivencia (ADR 017 y 018); las partidas anteriores
siguen en creativo. Empiezas con pico, pala y hacha de madera:

- **Romper:** se alcanza hasta 4 m. Cada material tiene una dureza y una herramienta
  (la piedra necesita pico). Se rompe por grupos pequeños, del vóxel más cercano hacia
  el fondo, y el grupo en curso se va agrietando.
- **Herramientas:** se gastan con el uso (barra bajo la casilla) y se rompen. Las de
  piedra duran 4 veces más y rompen el doble de rápido que las de madera.
- **Fabricar:** en la mochila (`Enter`), el panel de recetas muestra lo que falta en
  rojo. Hay herramientas de madera y de piedra, el cubo y vidrio
  (`assets/recipes.ron`).
- **Cubo:** los líquidos solo se recogen con él, y luego se colocan como cualquier
  material.
- **Objetos caídos:** de lo roto, una parte se pierde y el resto cae como cubitos con
  el borde blanco intermitente. Ruedan por las pendientes, y al acercarte vuelan a tu
  inventario.
- **Colocar:** se coloca por grupos desde el fondo hacia ti, descontando del
  inventario, y para cuando se acaba.
- **Salud y hambre:**
  - el hambre baja en 20 minutos, y si está llena se recupera salud;
  - hacen daño la lava, el fuego, el ácido, las caídas de más de unos 6 m y quedarse
    sin aire bajo el agua (15 s);
  - las hojas dan a veces manzanas: con una seleccionada, mantén el clic derecho para
    comer;
  - al morir reapareces en el inicio, y tus materiales quedan donde caíste.
- **Día y noche (ADR 019):** un día dura 20 minutos. De noche la luna ilumina poco,
  y el cielo se llena de estrellas. En el overlay (`F3`) se ve la hora, y se puede
  moverla o pararla.
- **Sombras:** de noche aparecen criaturas oscuras con ojos brillantes que te
  persiguen y golpean.
  - Haz clic izquierdo sobre ellas para golpearlas; el hacha y las herramientas de
    piedra pegan más fuerte.
  - Al sol se queman si no tienen techo, y la lava, el fuego y el ácido también las
    dañan.
  - Al morir sueltan polvo de sombra. Con polvo y vidrio se fabrican lámparas, que
    alumbran la noche.
- **Ajustes:** en `assets/config.ron` (`survival`, `day`, `enemies`) y en cada material (`hardness`,
  `tool`, `needs_tool`, `drop_chance`, `food`, `contact_damage`, `bonus_drop`).

## Controles

| Tecla | Acción |
|---|---|
| `Click izq.` (ratón suelto) | Capturar el ratón (mirar con el ratón) |
| `WASD` | Moverse |
| `Espacio` | Saltar (caminando; nadar hacia arriba en el agua) · subir (volando) |
| `Ctrl izq.` | Bajar (volando) |
| `Shift` | Correr / volar más rápido |
| `F` | Caminar ↔ volar (volando no hay colisión) |
| `Click izq.` sobre una sombra | Golpearla (supervivencia) |
| `Click izq.` (mantener) | Romper (supervivencia: por grupos, del más cercano al fondo, según dureza y herramienta; creativo: todo el volumen de golpe) |
| `Click der.` (mantener) | Colocar el material seleccionado (supervivencia: por grupos, del fondo hacia ti, descontando del inventario; no pisa sólidos ni polvos). Con comida seleccionada, comer |
| `Rueda` | Radio del pincel |
| `V` | Forma del pincel: esfera ↔ cubo |
| `1`–`8` | Casilla de la barra rápida (material o herramienta) |
| `Tab` (mantener) | Rueda de selección: mover el ratón hacia una casilla y soltar `Tab` (o clic); `1`–`8` también |
| `Enter` | Inventario. Supervivencia: mochila de 24 casillas sobre la barra, arrastrar entre casillas, y recetas para fabricar. Creativo: todos los materiales por categorías (8×8); arrastrar a la barra rápida, entre casillas o fuera para vaciar; clic derecho vacía. `Enter`/`Esc` cierra |
| `F3` | Mostrar/ocultar el overlay de depuración (con los escenarios "Drop 100k sand + water", "Lava on ice", "Forest fire" y "Tower collapse") |
| `P` | Pausar/reanudar la simulación |
| `F5` | Vista de calor (azul frío · gris ambiente · amarillo 100 °C · naranja · blanco) |
| `F6` | Calidad de iluminación: completa → completa con iluminación global → solo sombras → sin iluminación |
| `Esc` | Soltar el ratón; si ya está suelto, salir |


## Estructura

```
crates/
  mv_core       tipos base: coordenadas, constantes, timestep fijo, configuración
  mv_materials  materiales y reacciones (RON)
  mv_world      chunks por bricks, mundo, terreno procedural, streaming, picking, edición
  mv_sim        simulación (autómata celular, temperatura, reacciones) — sin render
  mv_physics    cuerpos rígidos (rapier3d)
  mv_render     render con wgpu (brickmaps + raymarching)
  mv_game       binario del juego: loop, cámara, editor, overlay egui
benches/        benchmarks
assets/         configuración, materiales, reacciones, shaders
docs/decisions/ registro de decisiones de arquitectura (ADR)
```

## Stack

Rust · winit · wgpu (WGSL) · glam · rayon · serde + RON · egui · rapier3d · tracing + Tracy.
