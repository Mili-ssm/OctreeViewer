# 0063 El conversor web se conduce por pasos: el coordinador pide trabajo y recibe resultados

Estado: Propuesta · Fecha: 03-12-2026 · Decide: propietario · Precisa el [ADR 0015](0015-pool-de-workers-sin-memoria-compartida.md) (quién es dueño de qué en el pool) y el [ADR 0017](0017-zonas-opfs-paginadas-para-spools-web.md) (sus zonas no cambian)

## Contexto
- El navegador convierte hoy en **una llamada wasm síncrona** (`WasmCoreConverter::convert` → `convert_serial`, `crates/viewer_wasm/src/core_convert.rs`). Dentro de una llamada no se puede esperar a otro worker: sin `SharedArrayBuffer` no hay `Atomics.wait`, y GitHub Pages no envía COOP/COEP ([ADR 0024](0024-hilos-wasm-opcionales-con-coop-coep.md)).
- El pool de workers ([ADR 0015](0015-pool-de-workers-sin-memoria-compartida.md)) da a cada worker su instancia wasm. Los spools viven en segmentos de JS y zonas OPFS del coordinador ([ADR 0017](0017-zonas-opfs-paginadas-para-spools-web.md)); otro worker no los ve.
- Los ids de nodo y de bloque se asignan solo al confirmar (*commit*) en preorden (`commit_job`, `crates/viewer_convert_core/src/spatial/builder.rs`), y los bloques se escriben en el orden del plan: la salida ya no depende de qué trabajo termina antes (R1, RQ-08).
- El núcleo no tiene cola propia: la cola de listos es del CLI (`crates/viewer_convert/src/executor.rs`, hilos con memoria compartida) y el camino serie es recursión.
- Medido con un worker ([T0](../records/benchmarks/CONVERSION_PARALELA_T0_21-11-2026.md), Node V8, equipo del propietario): partición, jerarquía, escritura y validación cuestan 36 / 48 / 34 / 20 s en Belvedere y 158 / 377 / 171 / 102 s en Majadas. La preparación de bloques es parte de la escritura; la jerarquía es la fase mayor.
- El propietario dejó sin efecto «M4/M5 solo si M6 supera 60 min» (21-11-2026, confirmado el 03-12-2026: [resolución](../requirements.md#resoluciones-del-21-11-2026)); el pool ya no espera a M6.
- **Supuesto:** copiar los bytes de un trabajo entre memorias wasm cuesta menos que lo que ahorra repartirlo. No está medido; lo mide la tarea 4b.

## Decisión
1. **Conductor por pasos en el núcleo** (`viewer_convert_core`, sin E/S): una máquina de estados con tres operaciones. `siguiente` devuelve un trabajo con su id, «espera» (hay trabajos en vuelo y nada más que emitir) o «fin»; `resultado` entrega la salida de un trabajo; `fallo` entrega su error. Ninguna llamada wasm espera a un worker: quien espera es el JS del coordinador, entre llamadas.
2. **El coordinador es el único dueño** de la reserva de ids, el cursor de *commit*, el escritor y el almacén de spools con sus zonas. Los workers del pool no guardan estado entre trabajos y no abren OPFS.
3. **Los bytes viajan en trozos acotados**: el coordinador lee del spool la entrada de un trabajo y la transfiere como `ArrayBuffer`; el worker devuelve su salida igual. El conductor no emite un trabajo si los bytes en vuelo más los resultados pendientes de confirmar superan su parte de `ram_budget`: esa ventana es la contrapresión.
4. **Orden de la serie**: los resultados se aplican por el cursor en el orden del plan; el que llega antes espera en la ventana.
5. **Alcance por tareas**: en la 4b el único tipo de trabajo es «preparar un bloque» (entrada: las filas del bloque; salida: el bloque preparado); la planificación sigue siendo una llamada síncrona del coordinador. La 4c añade tipos de trabajo (rango de partición, nodo) al mismo protocolo sin cambiar los puntos 1–4; su modelo de zonas se decide entonces.
6. **Un solo camino en el navegador**: con N = 1 el mismo conductor ejecuta el trabajo en el coordinador, sin copias. `convert_serial` sigue siendo el oráculo y el camino serie del CLI; el CLI con hilos conserva su ejecutor, que no necesita pasos.
7. **Errores y cancelación**: gana el error del trabajo más bajo en el orden del plan (la regla del ejecutor nativo); tras un fallo o una cancelación el conductor no emite más, y el host termina los workers y borra los parciales.

## Alternativas
| Opción | Descartada porque |
| --- | --- |
| Esperar dentro de la llamada con JSPI | Chrome y Edge 137 lo traen; las fuentes se contradicen sobre Firefox y Safari, y `wasm-bindgen` no lo soporta (solo hay una propuesta). Consultado el 03-12-2026; no confirmado en workers. |
| Esperar dentro de la llamada con Asyncify | Emscripten cita en torno a un 50 % más de tiempo y binarios mayores; sin datos para Rust con `wasm-bindgen`. |
| Hilos wasm con memoria compartida | Exigen COOP/COEP; siguen siendo la vía opcional del [ADR 0024](0024-hilos-wasm-opcionales-con-coop-coep.md). |
| Workers que leen las zonas OPFS directamente | Evita copias, pero un handle síncrono es exclusivo por fichero: exige zonas por worker y rehacer su modelo. Queda para la 4c, tras un spike en Chrome y Firefox. |
| Conducir el plan desde JS | Duplica fuera del núcleo la lógica que garantiza bytes idénticos. |
| Rehacer también el ejecutor nativo sobre el conductor | Arriesga el límite del 3 % con W = 1 sin ganancia: los hilos ya comparten memoria. |

## Consecuencias
- Precisa el ADR 0015: además de único escritor, el coordinador es dueño de ids, *commit* y spools. No cambia el ADR 0017: «trabajos por pasos» se descartó allí como forma de volcar spools; aquí reparte trabajo y las zonas siguen como están.
- El núcleo gana una máquina de estados y un tipo de trabajo serializable. La planificación por recursión no se toca hasta la 4c, donde convertirla en estado explícito es el coste mayor.
- Hay tres conductores del mismo plan (serie, hilos nativos, pasos). Los mantiene iguales el arnés de paridad de `check.sh` (N = 1, 2, 4, fallo de un worker y cancelación).
- Cada bloque se copia dos veces (ida y vuelta) y el escritor único puede limitar la escala; ambas cosas se miden en la 4b.

## Revisar si
- Con N = 4 la fase de bloques baja menos de 1,5× (criterio de parada del [plan](../plans/conversion-paralela.md)): la copia o el escritor dominan y toca reconsiderar la lectura directa de zonas.
- La PSS con N = 2 supera `ram_budget`.
- `wasm-bindgen` soporta JSPI y Chrome, Firefox y Safari lo traen por defecto en workers.
- La entrega admite COOP/COEP.
- Los tres conductores divergen en bytes o en la regla de errores.

## Evidencia
[Plan de conversión paralela](../plans/conversion-paralela.md) (tarea 4) · [T0](../records/benchmarks/CONVERSION_PARALELA_T0_21-11-2026.md) · [JSPI en V8](https://v8.dev/blog/jspi) · [Asyncify en Emscripten](https://emscripten.org/docs/porting/asyncify.html) · [`SharedArrayBuffer` en MDN](https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Global_Objects/SharedArrayBuffer)
