# Conversión paralela, tarea 4b: puerta previa al pool (reparto del tiempo por bloque) — 03-12-2026

**Estado: medido.** Mide la primera condición de «Revisar si» del [ADR 0063](../../adr/0063-el-conversor-web-se-conduce-por-pasos.md): si el tiempo que se queda en el coordinador por bloque (leer el spool, copiar, escribir) es 2/3 o más del tiempo serie por bloque, ×1,5 en la fase de bloques es inalcanzable y no se construye el pool. Datos en bruto, scripts y parche de instrumentación en [`data/conversion-paralela-t4b-puerta-03-12-2026/`](data/conversion-paralela-t4b-puerta-03-12-2026/).

**Conclusión:** la puerta pasa. El coordinador se queda con 0,80 s de 35,96 s, el 2,2 % con medianas (por ejecución, 0,72–0,84 s; límite: 66,7 %). El 82,8 % de la fase es `encoder.prepare`, que es lo que la 4b reparte. La aceleración con N workers es **inferida**, no medida: la medirá el pool.

## Condiciones

| | |
| --- | --- |
| Revisión | `ecb768e` (`feat/conversion-paralela`), construida desde `git archive HEAD` en dos copias: sin tocar y con temporizadores |
| Perfil | wasm32 `--release`, `wasm-bindgen` 0.2.129 |
| Motor | Node v22.23.1 (V8), un worker, presupuesto de spools de 2 GiB, zonas en NVMe. **No es Chrome ni OPFS** |
| Dataset | Belvedere: 3.941 bloques |
| Equipo | El del propietario (Ryzen AI 9 365, 20 hilos); carga media 1,1–1,5 durante las ejecuciones (2,42 al empezar la primera) |
| Método | Temporizadores `performance.now()` por bloque (parche `probe.patch`, solo en la copia de medida); 3 ejecuciones sin temporizadores (U1–U3) y 3 con ellos (P1–P3), alternadas |

Los siete SHA de salida son iguales (`8518efc0…`), el mismo de [T3c](CONVERSION_PARALELA_T3C_28-11-2026.md).

## Reparto de la fase de bloques

Mediana (mínimo–máximo) de P1–P3, en ms sobre los 3.941 bloques.

| Parte | ms | Cuota |
| --- | --- | --- |
| (a) Leer del almacén las tramas guardadas, sin decodificar | 133 (133–141) | 0,4 % |
| (b) Decodificar tramas (LZ4 y transposición) | 2.986 (2.986–3.100) | 8,2 % |
| (c) `encoder.prepare` | 29.998 (29.826–31.056) | 82,8 % |
| (d) `write_prepared` (casi todo E/S del escritor) | 313 (274–336) | 0,9 % |
| (e) Resto de la lectura (`decode_point`, columnas) | 2.578 (2.568–2.744) | 7,1 % |
| Fuera de los temporizadores (bucle, progreso, cierre) | 225 (141–310) | 0,6 % |

Fase completa: 35.958 ms (35.819–36.268) sin temporizadores y 36.245 ms (36.107–37.495) con ellos: los temporizadores añaden un 0,8 %, que no se resta. Total de la conversión sin temporizadores: 162,0–164,6 s.

## Bytes por bloque

| | Mediana | p90 | Máximo | Total |
| --- | --- | --- | --- | --- |
| Tramas guardadas leídas | 298.131 | 624.802 | 1.538.083 | 1.259,2 MB |
| Bloque preparado escrito | 232.270 | 449.156 | 632.206 | 925,0 MB |
| Decodificado | 1.376.172 | 3.474.360 | 7.794.630 | 6.192,2 MB |

Una trama compartida por dos bloques vecinos cuenta una vez por cada bloque que la lee, como viajaría en el diseño.

## Coste de las copias

Microbenchmark de Node con esos tamaños reales, dos memorias wasm y un `worker_thread`; 5 ejecuciones, total de los 3.941 bloques.

| | ms, mediana (mín.–máx.) |
| --- | --- |
| Las cuatro copias (memoria wasm ↔ `ArrayBuffer`, ida y vuelta) | 183,7 (182,5–220,7) |
| Con `postMessage` transferido y ventana de 8: pared | 161,7 (151,9–175,7) |
| Con `postMessage` transferido y ventana de 8: hilo del coordinador ocupado | 127,3 (121,7–145,1) |
| Ventana de 1 (3 ejecuciones): pared | 286 (280,6–289,0) |

Las copias cuestan 0,04–0,07 ms por bloque frente a 9,1 ms de tiempo serie por bloque.

## Derivación

- T, fase de bloques en serie: 35,96 s.
- C, lo que se queda en el coordinador: (a) 0,133 + copias y transferencia en su hilo 0,127 + (d) 0,313 + resto fuera de temporizadores 0,225 = 0,80 s. C/T = 2,2 %.
- P, trabajo del pool: T − (a) − (d) + copias del worker 0,116 = 35,63 s.
- **Inferido**, con reparto perfecto: aceleración de la fase = T / máx(C, P/N), es decir ×2,02 con N = 2 y ×4,04 con N = 4; el techo que impone el coordinador es T/C ≈ ×45.

## Límites

- No está medido en Chrome ni con OPFS: (d) aquí es `fs` de Node sobre NVMe, y el coste de `postMessage` y de los handles síncronos puede diferir.
- No se ha medido la aceleración real con N = 2 y 4 (contención de memoria, núcleos de dos tipos), ni la PSS por worker añadido, ni el reparto de `ram_budget`.
- La fase de bloques es el 22 % del total de esta revisión (36,0 de 162–165 s): aunque se reparta bien, la conversión completa gana menos de un 22 %.
- Un perfil de CPU de la conversión entera (C1) no aísla la fase de bloques; no confirma ni contradice (b).
