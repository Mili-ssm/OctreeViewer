# Estado del proyecto

Estado: vivo · 03-12-2026

Resumen de decisiones vigentes, estado por línea de trabajo y prioridades. El repositorio es público
desde el 15-11-2026 como proyecto experimental pre-1.0 de un solo propietario; la portada está en el
[README](../README.md) (inglés) y el índice de documentos en [docs/README.md](README.md). El trabajo
pendiente vive en [issues](https://github.com/Mili-ssm/OctreeViewer/issues) (lista actual con `gh issue list`). La demo experimental está publicada en V8 desde `82416ae` (21-11-2026; antes, con una muestra V7: [plan](records/archive/muestra-de-la-demo-en-v7.md)); aviso transitorio de pérdida del dispositivo al cargar: [#36](https://github.com/Mili-ssm/OctreeViewer/issues/36). El LOD por celda ([ADR 0050](adr/0050-nivel-por-celda-segun-distancia.md)) es el único modo ([ADR 0056](adr/0056-se-retira-el-modo-octante.md)); su fase 2c está medida y espera la respuesta de OQ-17 ([#99](https://github.com/Mili-ssm/OctreeViewer/issues/99)). El selector de tamaño mínimo ([ADR 0049](adr/0049-tamano-minimo-del-voxel.md)) está en la demo (`setMinLength`, `setContinuity`).

## Estado actual

- **Decisiones del propietario del 30-10-2026** registradas en [requisitos](requirements.md) y
  los ADR [0018](adr/0018-worker-de-construccion-por-defecto.md)–[0026](adr/0026-api-publica-licencia-y-version-1.md);
  entre ellas ya están implementadas la activación del worker por defecto y la licencia. Navegadores: Chrome/Edge de escritorio son el objetivo; Firefox, mejor
  esfuerzo; Safari y móvil, fuera de alcance (CON-01). Licencia: MIT OR Apache-2.0
  ([ADR 0026](adr/0026-api-publica-licencia-y-version-1.md); [README](../README.md#license)).

- **La V8 está congelada y es el único formato** (D4, 21-11-2026): la lee y la escribe todo el producto, con `.oct` y `.octattrs` separados
  ([referencia](reference/format/FORMAT_V8.md); [ADR 0058](adr/0058-formato-v8-experimental.md),
  [0060](adr/0060-v8-solo-lz4.md) solo LZ4 y [0061](adr/0061-ept-y-checkpoints-se-retiran-con-la-v8.md) sin EPT ni
  checkpoints; [plan](records/archive/formato-v8-congelado.md)). V5, v6, v7 y todas las revisiones previas, la entrada EPT, los
  checkpoints y zstd se retiraron: abrir un fichero antiguo da un error que pide reconvertir desde el LAS/LAZ, y el
  conversor rechaza sus opciones (`--format-version`, `--checkpoint`, `--resume`, `--attr-codec`, `--row-order`,
  `--points-per-block`, `--spatial-divisions`). Salida −35 a −41 % frente a v7 en las tres nubes medidas
  ([registro](records/benchmarks/FORMATO_V8_PRE1_20-11-2026.md)). Las especificaciones antiguas se conservan como históricas
  ([índice](README.md)); los checkpoints volverán sobre V8 solo con una decisión nueva (RF-26).
- El subcomando `viewer_convert verify`, la lectura paginada local y por HTTP Range y los flags LAS y Extra Bytes (RF-24)
  son de V8. Medido en RED-REF sobre su base v7.5-pre: primer frame 370–390 ms y 4 px ≤ 1,3 s, dentro de RQ-04
  ([registro](records/benchmarks/R5_P4_HTTP_RANGE_02-11-2026.md)). El perfil `release` usa `opt-level = 3`
  ([conversor](records/benchmarks/EXPLORE_OPT_LEVEL_02-11-2026.md), [WASM](records/benchmarks/EXPLORE_OPT_LEVEL_WASM_02-11-2026.md)).
- Lectura: el reader async nativo admite concurrencia con cuota compartida; el viewer web
  solapa lecturas Blob priorizadas por LOD. Falta la caché del viewer y medir navegación
  concurrente.
- La ruta LOD voxelizada usa celdas diádicas enteras sin solapamiento entre generaciones; los
  huecos de la fuente no se rellenan. El invariante aún necesita cobertura en todos los
  consumidores de bloques ([contrato](explanation/REGIONAL_VOXEL_LOD.md)).
- **wgpu/naga 30 y glam 0.34** compilan en nativo/WASM y pasan checks nativos y readback por
  software; la validación de navegador sigue parcial por pérdida de dispositivo
  ([límites](records/archive/RENDERER_DEPENDENCIES.md)).
- `createViewer` libera worker y recursos si falla la inicialización (el rechazo de presupuestos EPT es histórico: EPT se retiró, [ADR 0061](adr/0061-ept-y-checkpoints-se-retiran-con-la-v8.md)). No certifican GPU ni un límite RSS.
- Límites de lectura por defecto (p. ej. 256 atributos; mayores requieren
  `FormatReader::with_limits`): [inventario](reference/inventory.md#límites). Las métricas
  son resultados de ejecuciones concretas, no límites garantizados ni objetivos cumplidos.

## Prioridades pendientes

### En curso y siguiente (03-12-2026)

- **LOD por celda, fase 2c** ([plan](plans/nivel-pedido-y-lod-por-celda.md), [registro](records/benchmarks/R3_FASE2C_TRANSICIONES_19-11-2026.md)): medida; su cierre espera [OQ-17](requirements.md#preguntas-abiertas) ([#99](https://github.com/Mili-ssm/OctreeViewer/issues/99)): aceptar las puertas espacial y temporal o investigar antes. Los huecos transitorios del conjunto activo que cuenta el oráculo se aceptan ([cierre](records/benchmarks/R3_CIERRE_RANGO_POR_NODO_19-11-2026.md)).
- **Conversión paralela** en CLI y navegador (rama `feat/conversion-paralela`, [PR #122](https://github.com/Mili-ssm/OctreeViewer/pull/122) en borrador; plan en la rama, `docs/plans/conversion-paralela.md`): tareas 0–3 hechas (28-11-2026); sigue la 4a, el ADR del conductor por pasos, que necesita el visto bueno del propietario. Abiertas: pico de memoria estimado con rangos en Majadas ([#120](https://github.com/Mili-ssm/OctreeViewer/issues/120)) y pico de RSS de Majadas con spools comprimidos en el navegador ([#126](https://github.com/Mili-ssm/OctreeViewer/issues/126)).
- **Temporales del CLI** ([diseño](plans/temporales-del-conversor.md), RQ-06): la fase B (spools comprimidos) está fusionada ([PR #108](https://github.com/Mili-ssm/OctreeViewer/pull/108), [registro](records/benchmarks/TEMPORALES_CLI_FASE_B_20-11-2026.md)); la fase A (escritura por subárbol, [plan](plans/temporales-del-conversor-fase-a.md)) está aparcada por el propietario ([#109](https://github.com/Mili-ssm/OctreeViewer/issues/109)); después, la carga de varias nubes (RF-01).
- **Después** (propietario): una nube densa y pesada para probar el render ([#112](https://github.com/Mili-ssm/OctreeViewer/issues/112)); las issues abiertas de la D4 [#113](https://github.com/Mili-ssm/OctreeViewer/issues/113)–[#117](https://github.com/Mili-ssm/OctreeViewer/issues/117); más adelante, el resto del [proyecto API pública](https://github.com/Mili-ssm/OctreeViewer/issues/27) (RF-10 a RF-15; la demo todavía no usa solo la API, RF-11) y el p95 de la fase 1 ([#54](https://github.com/Mili-ssm/OctreeViewer/issues/54)).
- **Experimentos**: [PR #88](https://github.com/Mili-ssm/OctreeViewer/pull/88), en borrador, aparcada y en rojo (tramo único como fuente de la emisión y borrado de la maquinaria por octante); [#46](https://github.com/Mili-ssm/OctreeViewer/issues/46), granularidad de las hojas ([ADR 0051](adr/0051-granularidad-de-hojas-configurable.md), RF-30).
- **Preguntas del propietario que aún no tocan** (su condición no se cumple): OQ-01 a OQ-04 y OQ-07 ([#21](https://github.com/Mili-ssm/OctreeViewer/issues/21)–[#25](https://github.com/Mili-ssm/OctreeViewer/issues/25)).

Lo pendiente vive en issues y las ramas en [PRs](https://github.com/Mili-ssm/OctreeViewer/pulls) ([reglas](../CONTRIBUTING.md#issues-y-prs)); los experimentos son PRs en borrador con la etiqueta `experimento`. El historial fechado del trabajo terminado está en los [registros](records/README.md), los [planes archivados](records/archive/) y git; el orden de trabajo acordado, en los [requisitos](requirements.md#orden-de-trabajo-acordado).

### Pendientes anteriores

<details>
<summary>Pendientes anteriores conservados para después de V7 y como escenarios de regresión</summary>

El [inventario por componente](reference/inventory.md) conserva el mapa del proyecto.
Las entregas cerradas están en [el archivo del 14-10-2026](records/archive/DELIVERIES_2026-10-14.md).
Las filas V6 siguientes describen el punto de partida histórico; su evolución se absorbe en V7.

| Orden | Trabajo abierto y componentes | Siguiente paso / criterio de cierre |
| --- | --- | --- |
| 1 | **Corrección visual y transición LOD** — core, render, WASM. | El planificador admite un hijo directo residente junto al padre Replacement cuando su frontera coincide con la grilla y no supera la resolución de los representantes del padre. Durante una carga, conserva por región el último corte visible con cobertura completa tanto en Replacement como en Additive; al completar el objetivo publica solo el corte nuevo. Los payloads retenidos respetan el presupuesto de caché: si no cabe el bloque nuevo, la inserción se rechaza y la escena queda visible hasta que otro objetivo residente cierre la transición o se reinicie el dataset. El builder omite los puntos del padre dentro de la región del hijo y conserva RGB/atributos propios. Firefox headless presentó un `.oct` real de 55 bloques, conservó el corte visible tras un checksum fallido y recuperó la carga al abrir el archivo sano; [protocolo y límites](explanation/REGIONAL_VOXEL_LOD.md). Faltan zoom, más cámaras/cargas, Chrome/GPU objetivo y memoria/presentación representativa. `sync_visible_blocks` solo vacía la escena en WASM; el corte voxelizado se publica con `upload_voxel_cut`. |
| 2 | **Validación de navegador** — WASM y host. | Firefox 158 y Chrome 156 local con AMD Radeon 880M/RDNA3 presentaron clear y muestra WASM. Chrome completó picking, recentrado, resize, carga del host a 4 px y cambio de vista con `W` en modo pájaro; a 390 px no hubo desbordamiento horizontal. [Entorno, pasos y límites](records/archive/RENDERER_DEPENDENCIES.md). Faltan pérdida de dispositivo reproducible y recuperación observada, móvil físico y teclado físico. La limpieza de `createViewer` ante fallo síncrono tiene regresiones Node ([evaluación](records/archive/CODE_ASSESSMENT_2026-10-24.md)); readback/picking no cierran por sí solos la presentación. |
| 3 | **Pico conjunto de memoria** — core, render, WASM. | Repeticiones independientes de Firefox 158 en Belvedere a 8 px y Additive real parcial completan el corte y el cambio de cámara. En tres Belvedere actuales el PSS muestreado llega a 3,47–3,49 GB (RSS 4,28–4,30 GB); el A/B con el planner anterior también llega a 3,56 GB. `smaps` encuentra páginas anónimas, sin identificar su dueño; el pico no se atribuye al cambio LOD. [Medidas, A/B y límites](records/benchmarks/WEB_PERFORMANCE_BENCH.md). Falta explicar esa memoria y capturar asignaciones transitorias con más resolución, repetir Additive ramificado representativo y evaluar acumulación persistente. |
| 4 | **Conversión y escala de extremo a extremo** — convert y host. | Se repitieron las conversiones v5 actuales de Albuera (354→449 s) y Majadas (299→318 s); ambos pares `.oct`/`.octattrs` conservaron hashes idénticos. Firefox 158 repitió Majadas a 4 px: 54,0 s, 239 bloques, 0 pendientes; PSS/RSS observados 0,97/1,77 GB frente a 3,73/4,54 GB antes, variación no explicada que no se atribuye a una mejora. [Conversión y límites](records/benchmarks/V5_MEMORY_BENCH.md#repetición-de-conversión-v5-actual-24-10-2026), [host](records/benchmarks/WEB_PERFORMANCE_BENCH.md). Belvedere mostró primer frame grueso en 28 ms, pero tras 600 s a 4 px aún tenía 783 bloques pendientes y 87 expulsiones; PSS llegó a 2,59 GB. Sigue pendiente completar Belvedere a 4 px y repetir Albuera en host; separar apertura, I/O, temporales y memoria. El rechazo temprano del presupuesto estimado EPT tiene regresiones; falta medir RSS y escala real ([evaluación](records/archive/CODE_ASSESSMENT_2026-10-24.md)). Más de 500 GB y comparación con Potree requieren hardware, calidad y tareas equivalentes. |
| 5 | **Requisitos de producto y soporte** — transversal. | Resuelto el 30-10-2026 en [docs/requirements.md](requirements.md). |
| 6 | **Almacenamiento v6: lectura selectiva y transporte** — format, core y WASM. | El trabajo V7 ya conecta el Blob async al worker; la tabla histórica sigue documentando la ruta V6 previa, mientras cuotas, concurrencia y cancelación lógica coherentes quedan en la prioridad 3. No se desarrollarán nuevas revisiones V6. |
| 7 | **Siguientes candidatos v6** — core y format. | Perfilar selector de codecs; comparar grupos RGB exactos, bitpacking por rango y resúmenes/diccionarios con los codecs pre3/pre4 en la misma envoltura. Exigir parejas válidas, lectura selectiva, precisión, corrupción, checkpoints y WASM antes de otra revisión incompatible; mantener v6 final rechazado. |
| 8 | **Grilla física y varias nubes** — core y format. | Decidida en [ADR 0021](adr/0021-rejilla-global-determinista-y-crs.md) (rejilla global determinista); implementación en R4. Probar negativos, límites y nubes convertidas por separado, independientemente del orden de carga. La ocupación cuantizada por bloque de pre2/pre4 no resuelve este contrato. |
| 9 | **Avisos upstream de seguridad (backlog)** — las/laz. | Aplazado; seguimiento como OQ-03 de los [requisitos](requirements.md#preguntas-abiertas). `las` `raw/vlr.rs:86` redimensiona los datos EVLR con el u64 de la cabecera; `las` `raw/header.rs:358-359` desborda en debug `puntos × record_len` y la suma `offset_to_point_data + puntos × record_len` (también en LAZ); `laz` `chunk_table.rs:154` hace `with_capacity(number_of_chunks)`, con entradas i32 extendidas con signo y `chunk_size` fijo que dimensionan capacidad/`resize` en `parallel/decompression.rs:70/:149/:196/:234`. Mitigaciones propias: `viewer_core::las::preflight_las` y la comprobación de la tabla de chunks en `viewer_convert::las_source` ([ADR 0012](adr/0012-validacion-previa-de-cabeceras-las-laz.md)). Decisión 28-10-2026: reportar más adelante y mantener las guardas propias. Añadidos 29-10-2026: pánicos del decodificador `laz` con datos corruptos y `LasZipDecompressor::seek` incorrecto con chunks de tamaño variable (`sequential/decompression.rs:~203`); `lz4_flex` 0.14 codifica distinto en wasm32 que en 64 bits (`block/hashtable.rs:26-50`). |

Estos pendientes se conservan; V7 concentra ahora el desarrollo. Los avances de almacenamiento
no cierran la validación visual ni la memoria conjunta. El detalle y los límites están en los
[benchmarks web](records/benchmarks/WEB_PERFORMANCE_BENCH.md), de
[vóxeles](records/benchmarks/VOXEL_BUILD_BENCH.md) y de [almacenamiento](records/benchmarks/STORAGE_BENCH.md).
Caras expuestas/agrupadas, índice exterior compacto y otros añadidos se mantienen como propuestas
condicionadas en el inventario, sin convertirlos en compromisos nuevos.

</details>

## Uso y formato

```sh
cargo run --profile perf -p viewer_convert -- INPUT.laz OUTPUT.oct
# Siempre escribe V8 (64 000 puntos por bloque, 2 divisiones, LZ4); entrada LAS, LAZ o COPC. Sin EPT, --checkpoint, --resume ni --format-version: docs/reference/inventory.md, «Entrada, checkpoints y formato».
```

Referencia vigente: [FORMAT_V8](reference/format/FORMAT_V8.md). Las especificaciones de V5, v7 y las revisiones previas son históricas ([índice](README.md)).

| Archivo | Contenido | Uso |
| --- | --- | --- |
| `OUTPUT.oct` | XYZ cuantizado a `u32`, marco local, jerarquía e índice común. | Se abre sin atributos; se visualiza en gris. |
| `OUTPUT.octattrs` | RGB de presentación y columnas numéricas tipadas, alineadas por bloque/fila. | Opcional; habilita RGB, intensidad, clasificación y componentes numéricos. |

La publicación de los dos archivos no es atómica; el conversor valida candidatos y publica
atributos antes de coordenadas. En la demo, abrir `.oct` y seleccionar después su `.octattrs`, o
asociar el acompañante antes. Para desarrollo, servir el repositorio por HTTP
(`python3 -m http.server 8000 --bind 127.0.0.1`, abrir `/examples/web-host/index.html`); para
doble clic, `artifacts/visor-web-local/index.html`. Contrato, regeneración y pruebas:
[README del host web](../examples/web-host/README.md).

La conversión conserva intensidad, clasificación, retornos, ángulo, user data y point source ID;
si existen, GPS time, RGB16 y NIR. Los flags LAS y los Extra Bytes se conservan; para
el CRS las omisiones se notifican. El `.oct` conserva marco local `f64` y error de cuantización acotado; el
render reconstruye posiciones locales `f32`.

## Arquitectura

| Área | Responsabilidad | Límite relevante |
| --- | --- | --- |
| `viewer_core` | Geometría, jerarquía, LOD, caché y contratos compartidos (incluido el contrato LAS en `las`). | El índice residente y la memoria estimada no equivalen a RSS. |
| `viewer_format` | Formatos `.oct`/`.octattrs` (revisiones y versiones vigentes en el [inventario](reference/inventory.md#contrato-de-almacenamiento-y-atributos)); política de versiones, cuantización, codecs, checksums, lectura selectiva. | XYZ lógico ocupa 12 bytes/punto; los enteros de 64 bits conservan bits en disco, pero su proyección de color puede perder precisión. |
| `viewer_convert_core` | Núcleo puro de la conversión (planificador, bloques, partición por rangos, API serie `convert_serial`); compila para wasm32. | Sin `fs`, hilos, reloj ni libm: lo vigila un lint de clippy y `check.sh`. |
| `viewer_convert` | Shell nativo: CLI, ficheros, hilos, spools y publicación. | Entrada LAS/LAZ/COPC; sin EPT ni checkpoints (ADR 0061). |
| `viewer_render_wgpu` | Cámara, voxelización, buffers GPU, HZB y presentación. | Los presupuestos propios no representan toda la VRAM. |
| `viewer_wasm` | Worker, carga LOD y conversión web (`WasmCoreConverter` sobre `viewer_convert_core`, spools en segmentos de JS y zonas OPFS). | Lectura async por bloques con scheduler; convertir cientos de GB en navegador no es requisito. |
| `examples/web-host` | Demo, API embebible, carga y descarga de archivos. | OPFS/cuota, pérdida de GPU, picking y cancelación requieren validación en navegadores objetivo. |

Mapa de código, herramientas y límites por componente: [inventario](reference/inventory.md).
