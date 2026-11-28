# Conversión paralela, tarea 3: spools comprimidos en el navegador — 28-11-2026

**Estado: medido.** Tarea 3 del [plan de conversión paralela](../../plans/conversion-paralela.md): los spools del
`HybridSpoolStore` (navegador) usan los mismos frames LZ4 por planos que el almacén nativo desde #108. Línea base en
[CONVERSION_PARALELA_T0](CONVERSION_PARALELA_T0_21-11-2026.md) (navegador, un worker). Datos en bruto en
[`data/conversion-paralela-t3-28-11-2026/`](data/conversion-paralela-t3-28-11-2026/).

**Conclusión:**

- **(a) Bytes idénticos.** Las 9 conversiones dan la misma salida que el CLI: Belvedere `.oct` `8518efc0…` y `.octattrs`
  `20d08de0…`; Majadas `d2d95238…` y `285d7575…`.
- **(b) La memoria y OPFS bajan mucho.** En Belvedere el volcado a zonas pasa de 14,6 GB a 0 y el pico de RSS de 4,32 a
  2,92 GB. En Majadas el volcado baja de 111,1 GB (T0) a 15,4 GB (−86 %) y el pico de páginas de zona en uso, de
  129.662 a 23.261 (unas 5,6 veces menos páginas de zona en uso; la cuota OPFS de un navegador no se ha medido).
- **(c) El tiempo sube mucho: Belvedere ×1,36 (mediana emparejada; rango ×1,32–×1,41, 4 pares).** Casi todo está en la
  jerarquía (54,2 → 98,7 s, +44 s de +53 s); la partición sube 5,3 s y la escritura 4,6 s. En Majadas, 1280,9 s frente
  a 809,7 s de T0 (×1,58; otra revisión y otra sesión), con la jerarquía en 776,7 s frente a 381,5 s.
- **(d) El pico de RSS de Majadas sube:** 5,27 GB frente a 4,66 GB de T0, aunque la RAM de spools tope sigue en 2,15 GB.
  No se ha atribuido.
- En el nativo, la misma compresión costó +24 %, +20 % y +7 % de tiempo total según el dataset (#108,
  [registro](TEMPORALES_CLI_FASE_B_20-11-2026.md)). La causa de la diferencia en wasm (codificar,
  transponer planos o decodificar) no se ha medido: es una inferencia que hay que perfilar.

## Método

- Revisiones: A = `fc6c70a` (antes de la tarea 3), B = `cd2da20` (tarea 3a con su ronda de arreglos). A se compiló en
  un worktree temporal con su propio `CARGO_TARGET_DIR`; los dos con los bindings wasm del propio árbol.
- Sonda: [`tools/convert_parity/time-bindings.mjs`](../../../tools/convert_parity/time-bindings.mjs) (la de T0):
  `WasmCoreConverter` real en Node 22.23.1 (V8, no Chrome), un worker, presupuesto de spools de 2 GiB (el de la app web),
  zonas respaldadas por ficheros en disco (btrfs, NVMe). Tiempo por etapa de progreso; pico de RSS de la sonda
  (`peakRssBytes`).
- Belvedere: 4 pares intercalados A, B (`driver.sh`). Majadas: B una vez, sin A; se compara con la fila de T0.
- Carga al empezar: 1,16–2,06 (A) y 1,63–2,17 (B) en Belvedere; 1,00 en Majadas. Nadie más convertía ni compilaba.
- Equipo del propietario: AMD Ryzen AI 9 365, 4 núcleos Zen 5 (hasta 5,09 GHz) y 6 Zen 5c (hasta 3,32 GHz), SMT 2.
- Cifras válidas solo para estas revisiones, Node V8, datasets y equipo; Chrome no se ha medido.

## Belvedere, un worker, 2 GiB

| | A (mediana; mín.–máx.) | B (mediana; mín.–máx.) |
| --- | --- | --- |
| Total | 149,2 s (144,9–151,2) | 202,6 s (199,2–204,8) |
| Partición (`planning`) | 36,1 s | 41,4 s |
| Jerarquía | 54,2 s | 98,7 s |
| Escritura | 36,1 s | 40,7 s |
| Validación | 19,9 s | 19,1 s |
| Pico RSS | 4,32 GB | 2,92 GB |
| RAM de spools (pico) | 2,15 GB | 1,52 GB |
| Volcado a zonas | 14,6 GB (1589 spools, pico 22.914 páginas) | 0 |

B/A por par: ×1,318, ×1,351, ×1,414, ×1,365.

## Majadas, un worker, 2 GiB (B, 1 ejecución)

| | T0 (21-11-2026) | B |
| --- | --- | --- |
| Total | 809,7 s | 1280,9 s |
| Partición | 157,6 s | 187,1 s |
| Jerarquía | 381,5 s | 776,7 s |
| Escritura | 168,9 s | 213,4 s |
| Validación | 101,5 s | 103,6 s |
| Pico RSS | 4,66 GB | 5,27 GB |
| Volcado a zonas | 111,1 GB (55 zonas, pico 129.662 páginas) | 15,4 GB (8989 spools, pico 23.261 páginas) |

## Límites

- Majadas tiene una sola ejecución de B y ninguna de A en esta sesión; su comparación con T0 mezcla revisiones.
- No se ha perfilado la jerarquía en wasm; la atribución por etapas solo dice dónde crece el tiempo, no por qué.
- La subida del RSS de Majadas no se explica con los contadores de la sonda.
