# 0063 El conversor web se conduce por pasos: el coordinador pide trabajo y recibe resultados

Estado: Aceptada · Fecha: 03-12-2026 · Decide: propietario (aprobada el 03-12-2026, con la tarea 4b a continuación como dice el plan) · Precisa el [ADR 0015](0015-pool-de-workers-sin-memoria-compartida.md) (quién es dueño de qué en el pool) y el [ADR 0017](0017-zonas-opfs-paginadas-para-spools-web.md) (sus zonas no cambian)

## Contexto
- El navegador convierte hoy en **una llamada wasm síncrona** (`WasmCoreConverter::convert` → `convert_serial`, `crates/viewer_wasm/src/core_convert.rs`). Dentro de una llamada no se puede esperar a otro worker: sin `SharedArrayBuffer` no hay `Atomics.wait`, y GitHub Pages no envía COOP/COEP ([ADR 0024](0024-hilos-wasm-opcionales-con-coop-coep.md)).
- El pool de workers ([ADR 0015](0015-pool-de-workers-sin-memoria-compartida.md)) da a cada worker su instancia wasm. Los spools viven en segmentos de JS y zonas OPFS del coordinador ([ADR 0017](0017-zonas-opfs-paginadas-para-spools-web.md)); otro worker no los ve.
- Repartir bloques no cambia los bytes: el codificador no guarda estado entre bloques (`BlockEncoder::prepare(&self, …)`, `crates/viewer_format/src/contracts.rs`), el escritor asigna los desplazamientos al escribir, y el CLI ya prepara desordenado y escribe en orden con el mismo SHA para todo W. Los ids de nodo y de bloque se asignan solo al confirmar (*commit*) en preorden (R1, RQ-08).
- `convert_serial` solo lo usan el navegador, los tests y las herramientas de paridad; el CLI escribe por `stream_blocks` (`crates/viewer_convert/src/las_source.rs`).
- Medido con un worker y spools comprimidos ([T3](../records/benchmarks/CONVERSION_PARALELA_T3_28-11-2026.md), Belvedere, 2 GiB, Node V8, equipo del propietario): partición 41,4 s, jerarquía 98,7 s, escritura 40,7 s y validación 19,1 s de 202,6 s. La preparación de bloques es parte de la escritura (el 20 % del total); la jerarquía es la mitad.
- El propietario dejó sin efecto «M4/M5 solo si M6 supera 60 min» (21-11-2026, confirmado el 03-12-2026: [resolución](../requirements.md#resoluciones-del-21-11-2026)); el pool ya no espera a M6.
- **Supuestos sin medir** (los mide la tarea 4b antes de construir el pool): copiar un bloque entre memorias wasm cuesta menos que lo que ahorra repartirlo; la parte del coordinador (leer el spool, copiar, escribir) es pequeña frente a preparar el bloque; un worker puede crear workers en Chrome y en Firefox.

## Decisión
1. **Conductor por pasos en el núcleo** (`viewer_convert_core`, sin E/S): una máquina de estados con tres operaciones. `siguiente` devuelve un trabajo con su id, «espera» (hay trabajos en vuelo y nada más que emitir) o «fin»; `resultado` entrega la salida de un trabajo; `fallo` entrega su error. Ninguna llamada wasm espera a un worker: quien espera es el JS del coordinador, entre llamadas.
2. **El coordinador es el único dueño** de la reserva de ids, el cursor de *commit*, el escritor, el almacén de spools con sus zonas y los handles de OPFS; él crea y termina el pool. Cada worker recibe una vez por conversión el contexto del codificador (metadatos en binario, con los flotantes bit a bit) y lo guarda hasta que la conversión acaba; no guarda nada más entre trabajos.
3. **Los bytes viajan en trozos acotados**, como `ArrayBuffer` transferidos: la entrada de un trabajo son las tramas del spool tal como están almacenadas (comprimidas), que el worker decodifica; la salida es el bloque preparado. El conductor no emite un trabajo si la ventana no lo admite. La ventana cuenta los bytes de entrada y de salida en vuelo, los resultados pendientes de confirmar (que esperan en `ArrayBuffer` de JS, fuera de la memoria wasm del coordinador) y N × el pico medido de memoria wasm por worker, contra su parte de `ram_budget`.
4. **Orden de la serie**: los resultados se aplican por el cursor en el orden del plan; el que llega antes espera en la ventana.
5. **Alcance por tareas**: en la 4b el único tipo de trabajo es «preparar un bloque», descrito por su `PlannedBlock`; el formato del resultado es interno, con versión y con un test de ida y vuelta que compara los bytes escritos con los del camino directo. La planificación sigue siendo una llamada síncrona del coordinador. La 4c añade tipos de trabajo (rango de partición, nodo) al mismo protocolo sin cambiar los puntos 1–4; su modelo de zonas se decide entonces.
6. **Un solo camino**: `convert_serial` pasa a conducir el mismo conductor ejecutando cada trabajo en la propia llamada, sin copias. Así el oráculo de los tests y de la paridad es el código que el navegador ejecuta con N = 1. El CLI con hilos conserva su ejecutor, que no necesita pasos.
7. **Errores y cancelación**: cada conversión lleva una época; un id desconocido, repetido o de otra época devuelve un error de protocolo y nunca un `panic`. Un worker que muere es el error de su trabajo, que se declara cuando los trabajos anteriores en el orden del plan están resueltos; gana el error del trabajo más bajo y una cancelación pierde frente a un error (la regla del ejecutor nativo). No hay reintentos. Un trabajo sin respuesta en un plazo es un fallo. Tras un fallo o una cancelación el conductor no emite más, y el coordinador termina el pool y borra los parciales.

## Alternativas
| Opción | Descartada porque |
| --- | --- |
| Esperar dentro de la llamada con JSPI | Chrome y Edge 137 lo traen; las fuentes se contradicen sobre Firefox y Safari, y `wasm-bindgen` no lo soporta (solo hay una propuesta). Consultado el 03-12-2026; no confirmado en workers. |
| Esperar dentro de la llamada con Asyncify | Emscripten cita en torno a un 50 % más de tiempo y binarios mayores; sin datos para Rust con `wasm-bindgen`. |
| Hilos wasm con memoria compartida | Exigen COOP/COEP; siguen siendo la vía opcional del [ADR 0024](0024-hilos-wasm-opcionales-con-coop-coep.md). |
| Workers que leen las zonas OPFS directamente | Evita copias, pero un handle síncrono es exclusivo por fichero: exige zonas por worker y rehacer su modelo. Queda para la 4c, tras un spike en Chrome y Firefox. |
| Enviar al worker las filas ya decodificadas | La decodificación de tramas se quedaría en serie en el coordinador y viajarían más bytes. |
| Conducir el plan desde JS | Duplica fuera del núcleo la lógica que garantiza bytes idénticos. |
| Rehacer también el ejecutor nativo sobre el conductor | Arriesga el límite del 3 % con W = 1 sin ganancia: los hilos ya comparten memoria. |

## Consecuencias
- Precisa el ADR 0015: además de único escritor, el coordinador es dueño de ids, *commit*, spools y pool. No cambia el ADR 0017: «trabajos por pasos» se descartó allí como forma de volcar spools; aquí reparte trabajo y las zonas siguen como están.
- El núcleo gana una máquina de estados, un codificador que posee sus metadatos (hoy los toma prestados) y un formato serializable de trabajo y de resultado.
- **Techo de la 4b**: la escritura es el 20 % del total en Belvedere, así que repartir solo la preparación de bloques ahorra menos de un 20 % aunque N crezca. La ganancia grande está en la jerarquía, que es la 4c.
- Cada bloque se copia al menos cuatro veces (entra y sale de dos memorias wasm) y el coordinador sigue en serie al leer el spool y al escribir.
- Hay dos conductores del mismo plan (pasos y hilos nativos). Los mantiene iguales el arnés de paridad de `check.sh` (N = 1, 2, 4, fallo de un worker y cancelación).

## Revisar si
- Antes de construir el pool, el tiempo del coordinador por bloque (leer, copiar, escribir) es 2/3 o más del tiempo serie por bloque: ×1,5 en la fase de bloques es inalcanzable.
- Con N = 4 la fase de bloques baja menos de 1,5× (criterio de parada del [plan](../plans/conversion-paralela.md)).
- El navegador con N = 1 empeora más de un 3 % frente a [T3c](../records/benchmarks/CONVERSION_PARALELA_T3C_28-11-2026.md): el punto 6 se revierte.
- Hay una diferencia de bytes entre el conductor con N = 1 y los SHA fijados.
- La memoria wasm del coordinador crece con N: la ventana no acota.
- `wasm-bindgen` soporta JSPI y Chrome, Firefox y Safari lo traen por defecto en workers, o la entrega admite COOP/COEP.

## Evidencia
[Plan de conversión paralela](../plans/conversion-paralela.md) (tarea 4) · [T3](../records/benchmarks/CONVERSION_PARALELA_T3_28-11-2026.md) · [JSPI en V8](https://v8.dev/blog/jspi) · [Asyncify en Emscripten](https://emscripten.org/docs/porting/asyncify.html) · [`SharedArrayBuffer` en MDN](https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Global_Objects/SharedArrayBuffer)

## Revisión 03-12-2026
La primera condición de «Revisar si» está medida y no se da: el coordinador se queda con el 2,2 % del tiempo por bloque (límite 2/3) y las cuatro copias cuestan 0,05 ms por bloque frente a 9,1 ms ([registro](../records/benchmarks/CONVERSION_PARALELA_T4B_PUERTA_03-12-2026.md); Node V8, Belvedere, no Chrome). Con esa revisión la fase de bloques es el 22 % del total, no el 20 % del contexto.

## Revisión 03-12-2026: precisiones de la implementación
La implementación precisa tres decisiones sin cambiarlas.
- **Decisión 1, `fallo`**: no lleva el error al núcleo. `fail(id)` valida el id (época y trabajo en vuelo) y cierra la conversión; el error se queda en el coordinador de JS (`fail` en [`stepped.rs`](../../crates/viewer_convert_core/src/stepped.rs)).
- **Decisión 3, ventana**: admite un trabajo cuando no hay ninguno en vuelo; con trabajos en vuelo cuenta los bytes de entrada más los bytes lógicos de cada trabajo. El navegador usa una ventana mínima de 64 MiB y 256 MiB provisionales por worker hasta que la tarea 12 del plan mida el pico ([`block-pool.mjs`](../../examples/web-host/block-pool.mjs), [`converter-worker.js`](../../examples/web-host/converter-worker.js)).
- **Orden de arranque**: el pool llama a `plan()` antes de arrancar los workers, porque el contexto del worker necesita una conversión planificada (desviación anotada en la tarea 9 del plan).

La cifra del 20 % de «Consecuencias» la sustituye el 22 % de la revisión anterior.
