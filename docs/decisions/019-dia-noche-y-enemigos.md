# 019 — Ciclo de día y noche, y criaturas nocturnas

- **Estado:** aceptada
- **Fecha:** 2026-12-17
- **Contexto:** petición del usuario: enemigos y un ciclo de día y noche para la
  supervivencia.

## Decisiones

1. **Hora del día** (`mv_game::daynight`).
   - **Tiempo:** la hora es la fracción de `DayCycle::time` (días desde que empezó
     el mundo): 0 es medianoche, 0,25 el amanecer, 0,5 el mediodía y 0,75 el
     atardecer.
   - **Duración:** un día dura `day.length` (1 200 s, 20 min) y los mundos nuevos
     empiezan a `day.start` (0,3, por la mañana).
   - **Guardado:** la hora se guarda en `world.ron` (`day_time`).
   - **Sol:** gira de este a oeste con una ligera inclinación (eje z).
   - **Modos:** el ciclo corre en supervivencia y en creativo. Los benchmarks lo
     apagan y usan el sol fijo de `render.sun_direction`, para que las mediciones
     sean comparables.
   - **`--time=T`:** arranca a esa hora.
   - **Overlay (F3):** muestra el día y la hora, tiene un deslizador de la hora y
     un botón para parar el tiempo.
2. **Cielo y luz** (`mv_render::Sky`, `Renderer::set_sky`).
   - **Uniform:** el `FrameUniform` gana tres `vec4`: el color de la luz
     direccional, el cénit con el nivel de noche y el horizonte con la fuerza de
     la luz ambiente.
   - **De día:** el sol, con su color blanco cálido, que se vuelve naranja cerca
     del horizonte.
   - **De noche:** la luna, opuesta al sol, proyecta las sombras con una luz azul
     tenue.
   - **Transición:** la intensidad de las dos llega a cero en el horizonte, así que
     el cambio de dirección no se nota.
   - **Cielo:** azul de día, naranja en el horizonte al amanecer y al atardecer, y
     azul muy oscuro de noche. Las estrellas son celdas al azar de una cuadrícula de
     direcciones y titilan.
   - **Luz ambiente:** de noche baja al 12 %, y la niebla y los reflejos de los
     líquidos la siguen porque usan el mismo `sky()`.
   - **Otros shaders:** `drops.wgsl` y `particles.wgsl` también se oscurecen. Las
     chispas que brillan no.
   - **Sin cambios:** `Sky::default()` es la luz fija de antes, la que siguen
     usando los benchmarks.
   - **Coste:** las estrellas solo se calculan en los píxeles de cielo y solo de
     noche. Lo demás son lecturas de uniform.
3. **Sombras: criaturas nocturnas** (`mv_game::enemies`). Solo en supervivencia.
   El diseño es original: cuerpo y cabeza oscuros con dos ojos que brillan.
   - **Aparición:** de noche, cada `spawn_interval` (4 s), mientras haya menos de
     `max` (6). Se prueban hasta 8 columnas al azar entre 18 y 32 m del jugador.
     Sirve la primera con suelo sólido y sitio libre encima; bajo un líquido no
     aparecen.
   - **Comportamiento:**
     - a menos de `sight` (20 m) persiguen al jugador a 2,8 m/s (él camina a 4,3);
     - saltan si una pared las para (hasta 1,3 m) y nadan hacia arriba si el
       jugador está más alto;
     - lejos del jugador deambulan;
     - se separan unas de otras para no amontonarse.
   - **Física:** una caja de 11 × 20 × 11 vóxeles movida con `collide::move_box`,
     como la del jugador, con escalones y gravedad.
   - **Ataque:** al tocar al jugador le quitan `damage` (12) cada `attack_interval`
     (1 s) y lo empujan. El daño entra en `Vitals` como «killed by a shade».
   - **Daño:**
     - los golpes del jugador;
     - el `contact_damage` de lo que tocan (lava, fuego, ácido), muestreado en 27
       puntos de la caja;
     - el sol: de día, sin nada sólido encima en 16 m, pierden `sun_damage` (5/s),
       humean y parpadean en naranja. Bajo un techo o en cuevas sobreviven.
   - **Lejanía:** a más de `despawn_distance` (64 m) desaparecen. No se guardan.
   - **Al morir:** sueltan `dust` (192) vóxeles de `shadow_dust` y una nube de
     partículas.
4. **Golpear.**
   - **Qué se golpea:** el clic izquierdo sobre una sombra al alcance (y antes que
     cualquier vóxel en la mira) golpea en vez de romper, como mucho cada 0,35 s.
   - **Daño:** 2 a mano, 4 con herramienta de madera y 7 con una de piedra. El
     hacha hace ×1,5.
   - **Efecto:** el golpe la empuja y la pone roja un instante, y gasta
     `hit_wear` (24) de durabilidad de la herramienta.
5. **Lámparas.**
   - **Material nuevo `lamp`:** un sólido emisivo que ilumina alrededor (la luz de
     los emisivos del ADR 010 y del 016) y no calienta.
   - **Receta:** 256 de `shadow_dust` y 256 de vidrio dan 512 de lámpara.
   - **Ciclo:** matar sombras sirve para alumbrar las noches siguientes.
6. **Dibujo.**
   - **Instancias:** las sombras son cubos de la pasada de `drops.wgsl`, en las
     mismas instancias que los objetos caídos.
   - **Alfa:** un alfa ≥ 2 marca una parte de criatura, sin borde parpadeante y
     autoiluminada en `alfa − 2` (los ojos).
   - **Orientación:** los cubos van alineados a los ejes, así que los ojos se ponen
     en la cara de la cabeza que mira más hacia donde va.

## Tests

- **`daynight`:**
  - el sol sale, culmina y se pone;
  - la luna ilumina la noche;
  - el atardecer es naranja;
  - la luz y el cielo cambian sin saltos durante todo el día;
  - el tiempo pasa, cuenta los días y se para.
- **`enemies`:**
  - solo aparecen de noche, en el suelo y cerca, y no más de `max`;
  - persiguen, golpean y empujan, y esperan entre golpes;
  - saltan a un escalón de 1 m;
  - el sol quema a la que está al aire y no a la que está bajo un techo;
  - la lava las mata;
  - los golpes las encuentran con un rayo, las empujan y las matan.
- **Config:** valida `day` y `enemies`.
- **Recetas:** cargan con la lámpara.
- **`save`:** `day_time` va y vuelve igual.
- **Shaders:** se validan con naga.

## Limitaciones conocidas

- **Aparecen aunque haya luz:** las lámparas no impiden que aparezcan cerca;
  solo ayudan a verlas.
- **Sin caminos:** no buscan rutas; van en línea recta y saltan.
- **No se guardan:** al salir y volver, las sombras desaparecen.
- **El tiempo no afecta a la simulación:** la temperatura ambiente es la misma de
  día que de noche.
- **Sin dormir:** no hay cama para saltarse la noche.
- **No se ha probado a mano:** se comprobó que el juego arranca de noche sin
  errores y que aparecen sombras, pero no la sensación de juego (oscuridad,
  dificultad). Los valores están en `config.ron` (`day`, `enemies`) y en
  `daynight.rs` (colores).
