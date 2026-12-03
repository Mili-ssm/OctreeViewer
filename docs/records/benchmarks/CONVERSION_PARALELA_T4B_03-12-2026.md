# Conversión paralela, tarea 4b: medida del pool de bloques (Node y Chromium) — 03-12-2026

**Estado: medido.** Cierra la tarea 12, pasos 1–3, del [plan 4b](../../plans/conversion-paralela-4b-pool-de-bloques.md). Datos en bruto, scripts y cargas en [`data/conversion-paralela-t4b-03-12-2026/`](data/conversion-paralela-t4b-03-12-2026/). Parte de la [puerta](CONVERSION_PARALELA_T4B_PUERTA_03-12-2026.md).

**Conclusión:** el pool cumple los cuatro criterios. (a) Con N = 4 la fase de bloques baja de 36,37 s a 13,13 s en Node (×2,77; el límite de parada es ×1,5) y de 38,0 s a 13,4 s en Chromium (×2,84). (b) Con N = 2 el renderer de Chromium llega a 3,35 GB de PSS (N = 4: 3,41 GB), por debajo de `ram_budget` (4 GB). (c) La memoria wasm del coordinador es 83.623.936 B con N = 1, 2 y 4 y en la ruta de una llamada: no crece con N. (d) `convert()` con N = 1 en Node: 36,37 s (36,22–36,82), un +1,1 % sobre los 35,96 s de la puerta (límite 37,04 s). No hace falta reciclar workers: la memoria de un worker no crece con los trabajos, solo sube cuando llega un bloque mayor que todos los anteriores. Valor medido para `workerPeakBytes`: máximo de memoria wasm de worker 24,1 MB; se propone 128 MiB (ver «Memoria»).

## Condiciones

| | |
| --- | --- |
| Revisión | `646e8de` (`feat/conversion-paralela`); paquete wasm de `target/convert_parity/pkg` construido por `scripts/check.sh` después del commit (19:32 frente a 19:14) |
| Perfil | wasm32 `--release`, `wasm-bindgen` 0.2.129 |
| Node | v22.23.1 (V8), `run-pool.mjs` (`worker_threads`) y `time-bindings.mjs`; presupuesto de spools de 2 GiB, `ram_budget` 4e9; zonas en NVMe |
| Chromium | 159.0.8154.6 (Playwright 1.65.2, `chromium.launch()` por defecto), OPFS, página `examples/web-host/index.html` por HTTP local, presupuesto de spools por defecto (2 GiB), `ram_budget` 4e9 |
| Dataset | Belvedere COPC (81.682.329 puntos, 3.941 bloques) |
| Equipo | El del propietario (Ryzen AI 9 365, 20 hilos; sin fijar núcleos: 0-3,10-13 Zen 5 a 5,09 GHz, 4-9,14-19 Zen 5c a 3,32 GHz) |
| Carga | Cada ejecución esperó a carga a 1 min < 1,5 (máx. 600 s). Al empezar, Node: 1,07–1,48; Chromium: 1,06–1,45. Al terminar, Node: 1,08–1,86; Chromium: 1,20–7,15 (ver «Valores atípicos») |
| Método Node | 5 rondas, orden rotado en cada una entre N = 1, 2, 4 (`run-pool.mjs --input`, ruta del pool) y la llamada única (`time-bindings.mjs`, `convert()`). Medidas de memoria por trabajo en 2 ejecuciones aparte con un precargador que solo anota `memoryBytes` |
| Método Chromium | 3 rondas, orden rotado entre N = 1, 2, 4; etapas de los mensajes `progress`/`complete` del worker; PSS de todos los procesos de Chromium (`/proc/<pid>/smaps_rollup`) cada 0,5 s |

Los 20 SHA de salida de Node (y los 9 de Chromium, descargados) son iguales: `8518efc0…` (.oct) y `20d08de0…` (.octattrs), los de la puerta. Todas las ejecuciones aplicaron 3.941 resultados.

## Node: fase de bloques y memoria

Mediana (mínimo–máximo) de 5 ejecuciones. «Una llamada» es `convert()` (la ruta del navegador con N = 1).

| | Una llamada | Pool N = 1 | Pool N = 2 | Pool N = 4 |
| --- | --- | --- | --- | --- |
| Fase de bloques, s | 36,37 (36,22–36,82) | 36,96 (36,41–38,05) | 21,60 (21,52–21,73) | 13,13 (13,00–13,69) |
| Aceleración frente a una llamada | ×1,00 | ×0,98 | ×1,68 | ×2,77 |
| Total, s | 162,4 (161,5–163,8) | 162,8 (162,1–164,9) | 148,4 (147,4–149,6) | 139,4 (139,1–140,3) |
| Pico de RSS del proceso, MB | 2.915 | 3.046 (3.044–3.048) | 3.108 (3.102–3.110) | 3.218 (3.214–3.222) |
| Memoria wasm del coordinador, B | 83.623.936 | 83.623.936 | 83.623.936 | 83.623.936 |
| Memoria wasm de worker (máx.), MB | — | 22,4 | 22,6 (22,6–24,1) | 23,1 (22,5–23,2) |

- El RSS incluye los workers (son hilos del mismo proceso): N = 2 − N = 1 = +62 MB y N = 4 − N = 1 = +173 MB, unos 58 MB por worker añadido.
- La fase de bloques es el 22 % del total en serie: con N = 4 la conversión completa baja un 14,2 % (162,4 → 139,4 s).

## Memoria de un worker a lo largo de los trabajos (Node)

Ejecuciones `H_N2` y `H_N4` (`memoryBytes()` de cada resultado, por hilo): el máximo se alcanza pronto y solo sube cuando llega un bloque mayor.

| Worker | Trabajos | Mín.–máx. MB | Valores distintos | Máx. alcanzado en el trabajo |
| --- | --- | --- | --- | --- |
| N = 2, w1 | 2.076 | 5,4–23,1 | 8 | 1.668 (bloque de 632.789 B, el mayor) |
| N = 2, w2 | 1.865 | 4,4–22,0 | 6 | 18 |
| N = 4, w1–w3 | 945–1.079 | 4,4–21,8 | 5 | 98–207 |
| N = 4, w4 | 915 | 8,5–23,1 | 6 | 732 (el mismo bloque mayor) |

La memoria wasm solo crece (no se devuelve), pero crece a escalones con el tamaño del mayor bloque visto, no con el número de trabajos: sin tendencia acumulativa.

## Chromium: etapas y PSS

Mediana (mínimo–máximo) de 3 rondas; PSS en MB.

| | N = 1 (una llamada) | N = 2 | N = 4 |
| --- | --- | --- | --- |
| Fase de bloques, s | 38,0 (36,6–41,2) | 21,1 (20,0–37,6) | 13,4 (13,1–13,6) |
| Total, s | 174,4 (172,8–194,5) | 158,2 (154,6–178,8) | 152,8 (148,8–157,8) |
| PSS del renderer, pico durante la fase de bloques | 3.099 (3.098–3.101) | 3.352 (3.349–3.353) | 3.413 (3.403–3.427) |
| PSS del renderer, media 5 s antes de la fase | 3.009 | 3.017 | 3.016 |
| PSS de todos los procesos, pico durante la fase | 4.377 | 4.399 | 4.386 |
| Añadido frente a N = 1 (renderer, pico) | — | +253 | +314 |

- El renderer aloja la página, el worker del conversor y sus workers anidados. N = 2 − N = 1 = +253 MB (126 MB por worker, cota superior: N = 1 no tiene pool). N = 4 − N = 2 = +61 MB para 2 workers más (≈30 MB cada uno): el primer pool cuesta más que los siguientes (módulo y pila compartidos).
- El PSS total de todos los procesos (navegador, GPU, utilidades) es el mismo con cualquier N (4,33–4,42 GB); lo que cambia es el renderer.
- Etapas con N = 4 frente a N = 1: solo cambia `writing`; `planning` (≈42 s) y `hierarchy` (≈64 s) son iguales. Chromium es más lento que Node en la fase serie (38,0 frente a 36,4 s) y tarda ≈3,5 s en `inspecting`.

## Memoria

- **Frente a `ram_budget` (4 GB):** el renderer con N = 2 llega a 3,35 GB y con N = 4 a 3,41 GB, un 84–85 % del presupuesto. El presupuesto no se supera, pero queda un margen de 0,6 GB, no amplio.
- **`workerPeakBytes` propuesto: 128 MiB** (hoy 256 MiB por defecto en `block-pool.mjs`). Medido: máximo de memoria wasm de worker 24,1 MB; trabajo y resultado en vuelo hasta ≈9 MB (bloque decodificado máximo 7,8 MB, resultado máximo 0,63 MB); coste de PSS por worker en Chromium 30–126 MB (cota superior 126 MB). 128 MiB cubre la cota superior medida; la memoria wasm de un worker escala con el mayor bloque, así que un dataset con bloques mucho mayores que los de Belvedere exige remedir. Con 256 MiB el pool sigue siendo seguro; bajar a 128 MiB solo sube el número de workers permitido por memoria y la ventana de bloques en vuelo.
- **Reciclar workers:** no hace falta. Ver la tabla por trabajos: sin crecimiento acumulativo en 945–2.076 trabajos por worker.

## Valores atípicos

| Ejecución | Valor | Mediana del caso | Carga al terminar |
| --- | --- | --- | --- |
| Chromium C1 N = 2 | bloques 37,6 s | 21,1 s (+78 %) | 7,15 (otra sesión del equipo) |
| Chromium C1 N = 1 | bloques 41,2 s | 38,0 s (+8 %, +12 % sobre el mínimo) | 4,35 |

Se dejan en las tablas (mínimo–máximo) y no cuentan para las conclusiones; sin C1 N = 2 la mediana de N = 2 sería 20,5 s. En Node ninguna ejecución pasa del 3 % sobre la mediana de su caso (peor: pool N = 1, 38,05 s, +2,9 %). La ejecución de memoria `H_N4` terminó con carga 9,31 (otra sesión); no entra en ninguna tabla de tiempos.

## Límites

- Chromium: 3 rondas por N; el PSS se muestrea cada 0,5 s y puede no recoger el pico exacto; la memoria por worker se deduce de diferencias entre N (no hay un contador por worker anidado en el navegador).
- En Chromium, N = 1 es la ruta de una llamada, no un pool de un worker; la diferencia con N = 2 incluye ese cambio de ruta.
- Chromium por defecto de Playwright (headless), un solo equipo y un solo dataset; las cifras no se trasladan a otro navegador, equipo o dataset. La advertencia «no GPU adapter supports this surface» de la página es ajena a la conversión.
- Las cifras de Node usan `fs` de NVMe; las de Chromium, OPFS. No son comparables entre sí en valor absoluto.
- Sin fijar núcleos: N = 4 puede caer en núcleos Zen 5c (3,32 GHz); el reparto concreto no se ha controlado.
- Las decisiones del paso 4 del plan (valor por defecto de `blockWorkers`, adopción de `workerPeakBytes`, 4c) son del propietario; este registro no cambia ningún valor.
