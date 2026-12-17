# 018 — Supervivencia: fabricación, desgaste, salud y hambre, cubo

- **Estado:** aceptada
- **Fecha:** 2026-12-17
- **Contexto:** cierra las limitaciones del ADR 017: herramientas que se gastan y se
  fabrican, salud y hambre, animación de grietas, objetos que ruedan y un cubo para
  líquidos.

## Decisiones

1. **Herramientas con nivel y desgaste** (`inventory.rs`).
   - **Tipo:** `Item::Tool(ToolItem { kind, tier, left, max })`. El nivel es
     `Tier::Wood` o `Tier::Stone`.
   - **Durabilidad:** se cuenta en vóxeles rotos con la herramienta adecuada. Las de
     madera aguantan `wood_durability` (3 000) y las de piedra `stone_durability`
     (12 000).
   - **Velocidad:** las de madera rompen a `wood_speed` (×0,5) de lo que rompen las
     de piedra.
   - **Desgaste:** `Inventory::wear(n)` lo descuenta tras cada grupo y, al llegar a
     cero, la herramienta desaparece («your wood pickaxe broke»). El cubo no se gasta.
   - **Interfaz:** la casilla muestra una barra de durabilidad y la cabeza se pinta
     del color del nivel.
   - **Guardado:** `tool:<id>` (`stone_pickaxe`, `bucket`…) con la durabilidad
     restante en `count`. Los nombres antiguos sin nivel se leen como de piedra y
     nuevas.
   - **Al empezar:** pico, pala y hacha de madera.
2. **Fabricación** (`crafting.rs`, `assets/recipes.ron`).
   - **Receta:** nombre, salida (herramienta con nivel o material con cantidad) y
     entradas en vóxeles. Los nombres se resuelven contra el registro al cargar.
   - **Recetas incluidas:**
     - herramientas de madera: solo madera (1 024–1 536);
     - herramientas de piedra: 512 de madera y 1 024–1 536 de piedra;
     - cubo: 2 048 de piedra;
     - vidrio: 1 024 de arena y 256 de madera.
   - **Fabricar:** `craft` trabaja sobre una copia del inventario y solo la aplica si
     la salida cabe; si no cabe, no se gasta nada.
   - **Interfaz:** en supervivencia, la pantalla de `Enter` pone al lado de la
     mochila un panel con las recetas. Cada entrada sale en verde o en rojo según
     haya suficiente, y hay un botón para fabricar.
3. **Cubo y líquidos** (`mining.rs`).
   - **Quién los recoge:** los líquidos solo se rompen con el cubo (`Tool::Bucket`).
     Sin él, el HUD avisa («needs a bucket»).
   - **Niveles:** lo recogido se suma por niveles (un vóxel a medio llenar vale
     medio) y entra en el inventario como vóxeles enteros, sin pérdida y sin caer al
     suelo.
   - **Colocar:** el líquido del inventario se coloca como cualquier otro material, y
     la simulación lo reparte.
4. **Salud, hambre y aire** (`vitals.rs`).
   - **Hambre:** baja de 100 a 0 en `hunger_time` (20 min). En cero, se pierde 1 de
     salud por segundo.
   - **Regeneración:** con el hambre por encima de 70 se recupera 1 de salud por
     segundo, a costa de 0,5 de hambre por punto.
   - **Daño por contacto:** el campo `contact_damage` de los materiales (lava 40,
     fuego 15, ácido 10 por segundo). Se toma el mayor de lo que toca la caja del
     jugador.
   - **Caídas:** al tocar suelo por encima de `fall_safe_speed` (11 m/s, unos 6 m),
     el daño es de 6 por cada m/s de más.
   - **Ahogo:** con la cabeza en un líquido se gasta el aire (`breath`, 15 s). Sin
     aire se pierden 10 por segundo, y fuera del líquido el aire se recupera a 3 por
     segundo.
   - **Comer:** con un material con `food` seleccionado, mantener el clic derecho
     come un vóxel cada `eat_interval` (0,4 s), y solo si hay hambre. Los alimentos
     no se colocan.
   - **Muerte:** los materiales caen a los pies (las herramientas se conservan), y
     el jugador reaparece en el punto de inicio con la salud y el hambre llenas.
   - **HUD y guardado:** las barras van sobre la barra rápida, y el aire solo
     aparece cuando baja. La salud y el hambre se guardan en `world.ron`.
5. **Manzanas** (`bonus_drop`, `bonus_chance`).
   - Romper hojas da, con una probabilidad de 0,004 por vóxel, un vóxel de
     `apple` (material nuevo, al final de `basic.ron`), que alimenta 25.
   - El extra no depende de `drop_chance`.
6. **Grietas al romper.**
   - **Qué se dibuja:** el grupo que se está pagando (`Job::cracks`) se dibuja como
     cubos un poco mayores que el vóxel con el color de alfa negativo.
   - **Shader:** `drops.wgsl` interpreta ese alfa como el progreso y dibuja líneas
     quebradas negras. A partir de la mitad aparece una segunda serie de líneas, y la
     opacidad crece con el progreso.
   - **Coste:** no hay pasada ni buffer nuevos; las grietas van en las instancias de
     los objetos caídos.
7. **Objetos que ruedan** (`drops.rs`).
   - Al posarse, un objeto mira las cuatro direcciones horizontales. Si la celda de
     al lado está libre y la de debajo de ella también, sale rodando hacia allí y
     vuelve a caer.
   - Así baja por las pendientes y los escalones de un vóxel. En un escalón ancho
     se queda quieto, porque su borde está demasiado lejos.

## Tests

- **`inventory`:** las herramientas se gastan y se rompen; las pilas, las
  herramientas y el guardado van y vuelven igual.
- **`mining`:**
  - las herramientas de madera son más lentas;
  - el cubo recoge líquidos por niveles;
  - las hojas dan manzanas;
  - las grietas muestran el grupo que se paga.
- **`crafting`:**
  - las recetas incluidas cargan;
  - fabricar quita las entradas y da la salida, y no hace nada si faltan.
- **`vitals`:** el hambre baja y deja sin salud, comer la llena; caídas, ahogo y
  lava hasta morir.
- **`drops`:** los objetos ruedan por una pendiente de escalones.
- **`save`:** la salud y el hambre van y vuelven igual.

## Limitaciones conocidas

- **Sin enemigos ni día y noche.**
- **Fabricación sin mesa:** se fabrica desde la mochila, sin estaciones ni hornos.
- **Muerte:** los objetos que suelta caducan a los `drop_lifetime` como cualquier
  otro.
- **Rodar es simple:** sin inercia ni fricción por material, y solo en cuatro
  direcciones.
- **No se ha probado a mano.** Los valores (durabilidades, recetas, daño y hambre)
  están en `config.ron`, `recipes.ron` y `basic.ron` para ajustarlos.
