# Conversión paralela, tarea 3c: coste de los spools comprimidos en wasm — 28-11-2026

**Estado: medido.** Seguimiento de [CONVERSION_PARALELA_T3](CONVERSION_PARALELA_T3_28-11-2026.md), que midió los spools
comprimidos del navegador ×1,36 más lentos en Belvedere. El propietario pidió (28-11-2026) perfilar y reducir ese coste
antes del pool de workers. Datos en bruto en
[`data/conversion-paralela-t3c-28-11-2026/`](data/conversion-paralela-t3c-28-11-2026/).

**Conclusión:**

- **(a) Causa: la transposición a planos de bytes, no LZ4.** El perfil de CPU de Node (`--cpu-prof`) sobre B atribuye
  31,1 s de tiempo propio a `decode_frame` y 30,5 s a `encode_frame` (15 % cada uno); la compresión LZ4 aparece aparte
  con 11,5 s. En B, `transpose` está integrada en esas dos funciones y el perfil no la separa: que casi todo sea el
  bucle byte a byte (con comprobación de límites y acceso a saltos) se infiere de los perfiles posteriores, donde
  `transpose` sí aparece (23,2 s en la variante intermedia y 13,5 s con el arreglo) y `decode_frame` baja a 8,7 s. Que
  esos 8,7 s sean la descompresión LZ4, y que las decodificaciones repetidas del mismo frame no pesen, es también una
  inferencia.
- **(b) Arreglo (`c05adde`):** `transpose` por bloques de 64 registros con `chunks_exact`, sin comprobación de límites
  por byte. Mismo formato de frame y mismos bytes de salida (10 de 10 conversiones con la SHA del CLI).
- **(c) Efecto: E/B = 0,786 (mediana de 5 pares; rango 0,755–1,083).** Encadenado con B/A = 1,358 de T3, el coste que
  queda frente a los spools sin comprimir sería ×1,07 (inferido, no medido en un mismo par). Medido directamente contra
  la mediana de A de T3 (149,2 s, otra sesión con el equipo tranquilo), la mediana de E (183,7 s, equipo cargado) da
  ×1,23, y el único par limpio (204,7 → 165,0 s; jerarquía 98,9 → 68,4 s), ×1,11.
- **(d) Sin mejora visible, una ejecución cada una y sin repetir:** bloques de 256 registros (167,4 s, carga 1,92,
  frente a 166,9 s de E con carga 0,98) y `simd128` en wasm (171,7 s); no se conservan.
- **(e) Sin explicar:** la subida del pico de RSS de Majadas (5,27 GB frente a 4,66 GB de T0). En Belvedere el RSS no
  cambia con el arreglo (2,92 GB). Las candidatas (búferes `payload` y `frame` por lector abierto) no se han medido.

## Método

- Revisiones: B = `cd2da20` (spools comprimidos, T3) y E = `c05adde` (B con el arreglo); paquetes wasm fijos de cada
  una (`run.sh` copia el paquete antes de cada ejecución).
- Sonda: [`tools/convert_parity/time-bindings.mjs`](../../../tools/convert_parity/time-bindings.mjs) en Node 22.23.1,
  un worker, 2 GiB de presupuesto de spools, Belvedere; perfiles con `node --cpu-prof` (nombres de función wasm).
- 5 pares intercalados B, E. **El equipo no estaba tranquilo:** otras sesiones del propietario lo usaban y la carga al
  empezar fue de 1,2–14,7. Solo el par 1 (cargas 1,75 y 1,32) es limpio; el par 2 tuvo un pico de carga durante E.
- Equipo del propietario: AMD Ryzen AI 9 365, 4 núcleos Zen 5 (hasta 5,09 GHz) y 6 Zen 5c (hasta 3,32 GHz), SMT 2.
- Cifras válidas solo para estas revisiones, Node V8, Belvedere y este equipo.

## Pares (Belvedere, total y jerarquía)

| Par | B | E | E/B | Carga al empezar (B / E) |
| --- | --- | --- | --- | --- |
| 1 | 204,7 s (98,9) | 165,0 s (68,4) | 0,806 | 1,75 / 1,32 |
| 2 | 205,7 s (102,2) | 222,7 s (93,4) | 1,083 | 2,05 / 1,18 (pico durante E) |
| 3 | 243,2 s (124,8) | 183,7 s (87,0) | 0,755 | 14,66 / 5,34 |
| 4 | 249,9 s (135,7) | 194,7 s (82,1) | 0,779 | 2,81 / 4,35 |
| 5 | 226,1 s (114,7) | 177,8 s (83,9) | 0,786 | 3,87 / 4,19 |

Ejecuciones sueltas durante la búsqueda (sin par): iterador por planos 191,2 s; bloques con `step_by` 173,6 s; E
166,9 s; bloques de 256 registros 167,4 s; E con `simd128` 171,7 s.

## Límites

- El objetivo propuesto (≤ ×1,10 frente a A) no queda demostrado: ×1,07 inferido, ×1,11 en el único par limpio y
  ×1,23 con las medianas de sesiones distintas. Para afirmarlo hace falta una tanda A/E en un equipo tranquilo.
- No se midió Majadas con el arreglo ni el tiempo del CLI nativo, que usa la misma función. Que el nativo no empeore es
  una inferencia: el cambio solo quita trabajo del bucle.
