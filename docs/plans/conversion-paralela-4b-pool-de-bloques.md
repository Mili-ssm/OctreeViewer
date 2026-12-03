# Conversión paralela, tarea 4b: pool de workers para la preparación de bloques (plan de implementación)

Estado: cerrado · 03-12-2026 · ejecutado entero (12 tareas; cifras en el [registro](../records/benchmarks/CONVERSION_PARALELA_T4B_03-12-2026.md), decisiones del propietario en la tarea 12); detalla la tarea 4b del [plan de conversión paralela](conversion-paralela.md); pre-mortem hecho (enmiendas incorporadas)

> **For agentic workers:** REQUIRED SUB-SKILL: use superpowers:subagent-driven-development to implement this plan task by task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** el conversor del navegador prepara los bloques en N workers, cada uno con su instancia wasm, y escribe la misma salida byte a byte que con uno.

**Architecture:** el núcleo (`viewer_convert_core`) gana una conversión por pasos (`SteppedConversion`): planifica en una llamada y después entrega trabajos «preparar un bloque» y aplica sus resultados en el orden del plan. El coordinador (el worker de conversión actual) es dueño del almacén de spools, del escritor y del pool; los resultados que llegan antes de tiempo esperan en JS. `convert_serial` conduce la misma conversión por pasos ejecutando cada bloque en la propia llamada. El CLI nativo no cambia.

**Tech Stack:** Rust nightly fijado (`rust-toolchain.toml`), `wasm-bindgen`, módulos ES sin bundler, `node:test`, `worker_threads` de Node para la paridad, Playwright para las sondas de navegador.

**Spec:** [ADR 0063](../adr/0063-el-conversor-web-se-conduce-por-pasos.md) (decisiones 1–7) y la [puerta medida](../records/benchmarks/CONVERSION_PARALELA_T4B_PUERTA_03-12-2026.md).

## Global Constraints

- **Bytes idénticos (R1, RQ-08):** la salida no cambia con N ni frente al CLI. Los SHA fijados no se tocan (`crates/viewer_convert/src/lib_tests/pinned_output.rs`: muestras `bf05ba27…`/`88290810…` y `b39acec5…`/`cae9edbb…`; Belvedere `8518efc0…`/`20d08de0…`).
- **El CLI nativo no cambia de camino:** `PlannedBlock::read` sigue leyendo por `store.reader()`, trama a trama. El CLI con W = 1 y el navegador con N = 1 no empeoran más de un 3 % (navegador: fase de bloques 35,96 s en Belvedere, Node V8); si lo hacen, se revierte el cambio que lo cause.
- **Sin COOP/COEP ni `SharedArrayBuffer`.** Ninguna llamada wasm espera a un worker.
- **Solo el coordinador** abre OPFS, reserva ids, confirma y escribe. Los workers del pool guardan únicamente el contexto de la conversión.
- Los flotantes cruzan entre instancias con `to_bits`/`from_bits`; nunca como texto ni JSON.
- Todo decodificador de bytes llegados de otra instancia valida longitudes y coherencia **antes** de reservar memoria o indexar; una entrada mal formada devuelve un error, nunca `panic`.
- Un worker que ha fallado se termina y no se reutiliza.
- `FormatVersion::V<n>` solo dentro de `viewer_format` (`scripts/check_version_literals.sh`). Tests unitarios nuevos en ficheros hermanos `x_tests.rs` (`scripts/check_layout.py`).
- Código, comentarios y commits en inglés; documentación en español; fechas `dd-mm-aaaa`. Los commits no mencionan herramientas de IA.
- Tras cada tarea: `scripts/check.sh --offline` en verde con `FORMAT_PARITY_REAL_INPUT` y `RENDER_DATA_DIR`. Nunca `cargo clean` ni borrar `target/`.

## Review Focus

1. **Resultado tardío tras cancelar o fallar:** llega un resultado de una época anterior → se descarta y la conversión siguiente no se contamina (tests en las tareas 7 y 9).
2. **Worker que muere a mitad de un bloque** con bloques anteriores aún en vuelo → la conversión falla con el error del bloque más bajo, se termina el pool y se borran los parciales (tests en las tareas 9 y 11).
3. **Bloque máximo** (64 MiB sin comprimir) con N = 4 → la ventana no deja que los bytes en vuelo superen su parte de `ram_budget`; el pool baja el paralelismo en vez de fallar (test en la tarea 7).
4. **Equipo con `hardwareConcurrency` = 2, poca RAM o un worker que no arranca** → el N efectivo baja, hasta 1 si hace falta, y se informa; la conversión termina por el camino en línea (tests en la tarea 9).
5. **Spool compartido por varios bloques** con resultados que llegan desordenados → el spool se libera solo tras escribir su último bloque (test en la tarea 7).

## Criterios de parada

- Una diferencia de SHA con N = 1, o entre `MemSpoolStore` y `HybridSpoolStore`, tras la tarea 6 → parar.
- La sonda de la tarea 1 no puede crear workers anidados en Chrome → volver a planificar con los workers creados desde la página.
- El códec de metadatos de la tarea 3 pasa de unas 600 líneas → cambiar a una estructura mínima con solo lo que lee `prepare`, y llevarlo al propietario.
- La memoria wasm del coordinador crece con N, o la PSS con N = 2 supera `ram_budget` → pool apagado por defecto y se lleva al propietario.

---

### Task 1: Browser probe for nested workers and module transfer

**Files:**
- Create: `examples/web-host/tests/browser/nested-worker.browser.mjs` y su página o fixture mínima en la misma carpeta
- Modify: `examples/web-host/PROBES.md` (una entrada)

**Interfaces:**
- Produces: un resultado por navegador con cuatro respuestas sí o no: un worker de módulo crea otro worker de módulo; un worker clásico creado desde un `Blob` crea otro worker desde un `Blob`; un `WebAssembly.Module` llega íntegro por `postMessage` a un worker anidado y se instancia; un `ArrayBuffer` transferido llega con longitud correcta y queda separado en el origen.

- [x] **Step 1:** escribir la sonda siguiendo el patrón de las existentes en `tests/browser/` (leer una y `PROBES.md` antes).
- [x] **Step 2:** ejecutarla en Chrome y en Firefox con Playwright; anotar el resultado y la versión de cada navegador en `PROBES.md`.
- [x] **Step 3:** si Chrome falla alguna de las cuatro → parar (criterio de parada). Si solo falla Firefox, anotarlo: Firefox es mejor esfuerzo (CON-01) y usará N = 1. Resultado (03-12-2026): Chromium 159 responde sí a todo con los dos tipos de worker; Firefox no se pudo ejecutar (falta el binario que pide Playwright), queda sin confirmar y usará N = 1.
- [x] **Step 4:** commit `test(web-host): probe nested workers and wasm module transfer`.

### Task 2: Prepared block to bytes and back

**Files:**
- Create: `crates/viewer_format/src/prepared_bytes.rs`, `crates/viewer_format/src/prepared_bytes_tests.rs`
- Modify: `crates/viewer_format/src/lib.rs`

**Interfaces:**
- Produces: `impl PreparedPointBlock { pub fn to_bytes(&self, out: &mut Vec<u8>); pub fn from_bytes(bytes: &[u8]) -> Result<Self, FormatError>; }`. Formato interno con cabecera de 4 bytes `PBK1`.
- `from_bytes` rechaza, además de lo truncado o sobrante: una tabla de cargas que no sea contigua, que no empiece en el desplazamiento 0 o que no termine en `bytes.len()`. `write_prepared_block` indexa con esos valores sin comprobarlos (`writer.rs`, `bytes[split_at..]` y `payload.offset - split_at`).

- [x] **Step 1:** test `a_prepared_block_written_from_bytes_gives_the_same_file`: escribir una nube sintética pequeña dos veces con `FormatWriter` sobre `Cursor<Vec<u8>>`, una con `write_prepared_block(prepared)` y otra con `write_prepared_block(PreparedPointBlock::from_bytes(&bytes)?)`; `assert_eq!` de la pareja de salidas completa. Cubrir un bloque LOD y uno de hoja, con columnas constantes, de diccionario y derivadas.
- [x] **Step 2:** test `malformed_prepared_bytes_are_an_error`: vacío, cabecera `PBK0`, truncado en cada campo, un byte de más, tabla de cargas con hueco, con solape, con primer desplazamiento distinto de 0 y con final distinto de la longitud; cada caso `is_err()`.
- [x] **Step 3:** `cargo test -p viewer_format --profile fast --offline prepared_bytes` → falla por símbolo ausente.
- [x] **Step 4:** implementar. `quantization_error` y los rangos con `to_bits`; longitudes como `u64` LE comprobadas contra los bytes restantes antes de reservar.
- [x] **Step 5:** repetir → pasa. Commit `feat(format): prepared blocks round-trip through bytes`.

### Task 3: Format metadata to bytes and back

**Files:**
- Create: `crates/viewer_format/src/metadata_bytes.rs`, `crates/viewer_format/src/metadata_bytes_tests.rs`
- Modify: `crates/viewer_format/src/lib.rs`

**Interfaces:**
- Produces: `impl FormatMetadata { pub fn to_context_bytes(&self, out: &mut Vec<u8>); pub fn from_context_bytes(bytes: &[u8]) -> Result<Self, FormatError>; }`, cabecera `FMD1`.
- Lleva la lista completa de nodos (la caja de un bloque se resuelve sobre todos ellos), el esquema de atributos, el origen, el marco global, CRS, bytes extra y reglas de columnas. El índice paginado del fichero no sirve: necesita los desplazamientos de los bloques. Se reutilizan de `index_codec.rs` las piezas de CRS, tipo de atributo y cadenas.
- Los nodos se emiten **en preorden por `child_ids`**: el vector de hijos conserva el orden de entrada y de él depende la igualdad. El marco se reconstruye con `GlobalFrame::new` y `with_global_frame`.

- [x] **Step 1:** test `the_bytes_rebuild_an_equal_metadata`: `assert_eq!(FormatMetadata::from_context_bytes(&bytes)?, original)` sobre cuatro datasets: solo posiciones; RGB e intensidad con bloques LOD; con bytes extra; con CRS no local (cambia la base de la retícula del marco global).
- [x] **Step 2:** test `malformed_metadata_bytes_are_an_error` (truncado en cada sección, cabecera distinta, bytes sobrantes, un hijo que apunta a un nodo inexistente, un número de nodos mayor que los bytes restantes).
- [x] **Step 3:** `cargo test -p viewer_format --profile fast --offline metadata_bytes` → falla.
- [x] **Step 4:** implementar. Si el fichero pasa de unas 600 líneas → parar (criterio de parada).
- [x] **Step 5:** repetir → pasa. Commit `feat(format): format metadata round-trips through bytes`.

### Task 4: Block encoder that owns its metadata

**Files:**
- Modify: `crates/viewer_format/src/block_encoder.rs`, `crates/viewer_format/src/lib.rs`
- Create: `crates/viewer_format/src/block_encoder_owned_tests.rs`

**Interfaces:**
- Consumes: `FormatMetadata::{to_context_bytes, from_context_bytes}` (tarea 3).
- Produces: `pub struct OwnedBlockEncoder` (posee `FormatMetadata`; `impl BlockEncoder` con `PreparedBlock = PreparedPointBlock`); `OwnedBlockEncoder::new(version: FormatVersion, metadata: FormatMetadata, options: FormatWriterOptions) -> Result<Self, FormatError>`; `pub fn context_bytes(&self, out: &mut Vec<u8>)` (cabecera `ENC1`: versión, opciones del escritor y los bytes de metadatos); `pub fn from_context_bytes(bytes: &[u8]) -> Result<Self, FormatError>`; `pub fn metadata(&self) -> &FormatMetadata`.

- [x] **Step 1:** test `an_encoder_rebuilt_from_its_context_prepares_identical_bytes`: para cada bloque de los cuatro datasets de la tarea 3, `to_bytes` del bloque preparado por `FormatBlockEncoder` y por un `OwnedBlockEncoder` reconstruido son iguales.
- [x] **Step 2:** test `malformed_encoder_context_is_an_error`.
- [x] **Step 3:** `cargo test -p viewer_format --profile fast --offline block_encoder_owned` → falla.
- [x] **Step 4:** implementar; ambos codificadores delegan en la misma función de preparación, sin duplicar lógica.
- [x] **Step 5:** repetir → pasa. Commit `feat(format): block encoder that owns its metadata and travels as bytes`.

### Task 5: Block job bytes and the worker-side prepare

**Files:**
- Modify: `crates/viewer_convert_core/src/spatial/block.rs` (`rows_from`, `write_job`), `crates/viewer_convert_core/src/spatial/spool.rs` (`SpoolLayout` a bytes), `crates/viewer_convert_core/src/pipeline/spool_store.rs` (trait `StoredRead` e impl de `MemSpoolStore`), `crates/viewer_convert_core/src/pipeline/hybrid/store.rs` (impl), `crates/viewer_convert_core/src/pipeline/spool_frame.rs` (`impl ReadAt` para una rebanada de bytes), `crates/viewer_convert_core/src/blocks.rs` (`writer_options`), `crates/viewer_convert_core/src/lib.rs`
- Create: `crates/viewer_convert_core/src/block_worker.rs`, `crates/viewer_convert_core/src/block_worker_tests.rs`

**Interfaces:**
- Consumes: `OwnedBlockEncoder`, `PreparedPointBlock::to_bytes`.
- Produces:
  - `PlannedBlock::rows_from<R: Read>(&self, reader: R, frame: CoordinateFrame) -> Result<SourcePointBlock, ConvertError>`: la decodificación de filas, separada de la lectura. `PlannedBlock::read` pasa a ser `self.rows_from(store.reader(self.spool, extent)?, frame)`: mismo camino y mismo coste que hoy para el CLI.
  - `pub trait StoredRead: SpoolStore { fn read_stored(&self, id: SpoolId, extent: SpoolExtent, out: &mut Vec<u8>) -> Result<StoredExtent, ConvertError>; }` y `pub struct StoredExtent { pub framed: bool, pub skip: u64, pub len: u64 }`: añade a `out` las tramas guardadas que cubren `extent`, localizadas como en `FrameReader::open`, para spools en RAM, en páginas y para el spool sin tramas. No se implementa para `FileSpoolStore`.
  - `SpoolLayout::write_bytes(self, out: &mut Vec<u8>)` y `SpoolLayout::from_bytes(bytes: &[u8]) -> Result<(Self, usize), ConvertError>` (devuelve los bytes consumidos).
  - `PlannedBlock::write_job<S: StoredRead>(&self, store: &S, out: &mut Vec<u8>) -> Result<(), ConvertError>` en `spatial/block.rs` (los campos son `pub(super)`): cabecera `BJB1`, id del bloque, número de puntos, disposición, `StoredExtent` y los bytes guardados.
  - `pub fn writer_options(options: ConvertOptions) -> Result<FormatWriterOptions, ConvertError>`, extraída de `output_writer`, que pasa a llamarla.
  - `pub struct BlockWorker`; `BlockWorker::context_bytes(plan: &ConversionPlan, options: ConvertOptions, out: &mut Vec<u8>) -> Result<(), ConvertError>`; `BlockWorker::from_context(bytes: &[u8]) -> Result<Self, ConvertError>`; `pub fn prepare(&self, job: &[u8], out: &mut Vec<u8>) -> Result<(), ConvertError>`. El contexto añade al del codificador el marco de coordenadas y los descriptores de bytes extra.
  - `prepare` comprueba, antes de reservar: que número de puntos × bytes por registro es igual a `len`; que `skip` cabe en la primera trama; que los bytes extra de la disposición no superan el máximo por punto y suman lo que dicen los descriptores.

- [x] **Step 1:** test `a_worker_prepares_every_block_like_the_direct_path`: planificar una nube sintética con varias divisiones; para cada bloque, `BlockWorker::prepare(job)` da los mismos bytes que `to_bytes` de `prepare_planned_block`. Con `MemSpoolStore`, y con `HybridSpoolStore` y un presupuesto que deje `stats().spilled_spools > 0` con al menos un spool todavía en RAM (afirmar ambas cosas).
- [x] **Step 2:** test `blocks_sharing_a_frame_each_carry_it`: dos bloques vecinos de un mismo spool cuyo límite cae dentro de una trama; afirmar `skip > 0` en uno de los trabajos y que ambos se preparan bien en cualquier orden.
- [x] **Step 3:** test `malformed_job_bytes_are_an_error`: los casos de la tarea 2 más los tres de coherencia de arriba.
- [x] **Step 4:** `cargo test -p viewer_convert_core --profile fast --offline block_worker` → falla.
- [x] **Step 5:** implementar.
- [x] **Step 6:** repetir → pasa; `cargo test -p viewer_convert --profile fast --offline` sigue en verde (el CLI no cambia); `cargo clippy -p viewer_convert_core --target wasm32-unknown-unknown --offline` limpio. Commit `feat(convert): block jobs as bytes and a worker-side prepare`.

### Task 6: Stepped conversion, inline, under convert_serial

**Files:**
- Create: `crates/viewer_convert_core/src/stepped.rs`
- Modify: `crates/viewer_convert_core/src/serial.rs`, `crates/viewer_convert_core/src/pipeline/spool_store.rs` (impls para `&T`), `crates/viewer_convert_core/src/lib.rs`, `crates/viewer_convert/src/lib_tests/serial_core.rs` (tests: ahí están las muestras y el SHA-256)

**Interfaces:**
- Produces:
  - `impl<T: ?Sized + SpoolStore> SpoolStore for &T`, reenviando **todos** los métodos, también `hint_retained` y `hint_consume_rank` (sin ellos el orden de volcado del almacén híbrido cambia en silencio), y lo mismo para `SpoolAccounting` y `StoredRead`.
  - `pub struct JobId { pub epoch: u32, pub index: u32 }`; `pub enum Step { Job(JobId), Wait, Done }`.
  - `pub struct SteppedConversion<S, W>` (posee almacén, plan, escritor y codificador) con, para `S: PlanStore`, `W: Write + Seek`:
    - `pub fn plan<B: ByteSource, C: Clock>(input: &LasFactory<B>, store: S, clock: &C, options: ConvertOptions, geometry: W, attributes: W, epoch: u32, on_progress: &mut dyn FnMut(ConversionProgress) -> bool) -> Result<Self, ConvertError>`
    - `pub fn step_inline(&mut self, on_progress: &mut dyn FnMut(ConversionProgress) -> bool) -> Result<Step, ConvertError>`: prepara y escribe el bloque del cursor sin pasar por bytes; `Done` cuando no quedan.
    - `pub fn store(&self) -> &S`
    - `pub fn finish(self) -> Result<SerialOutput<W>, ConvertError>`
  - `convert_serial` conserva firma (`store: &S`) y queda como `plan(…, store, …)` + bucle de `step_inline` + `finish`. El orden interno no cambia: opciones del escritor, escritor, codificador, evento de progreso inicial de la fase de bloques; después la comprobación del número de puntos y `finish_pair`.

- [x] **Step 1:** en `serial_core.rs`, test `stepping_inline_matches_the_pinned_bytes`: las dos muestras fijadas convertidas con `plan` + `step_inline` + `finish` dan sus SHA; y test `stepping_inline_reports_the_same_progress`: la secuencia de eventos de progreso es igual a la de `convert_serial` antes del cambio (capturarla primero con el código actual y fijarla en el test).
- [x] **Step 2:** `cargo test -p viewer_convert --profile fast --offline serial_core` → falla.
- [x] **Step 3:** implementar.
- [x] **Step 4:** `cargo test -p viewer_convert_core -p viewer_convert --profile fast --offline` → pasa entero, con `pinned_output`, `range_tests` (su almacén `Recording` solo implementa `SpoolStore` y `SpoolAccounting`) y `serial_core`. Commit `refactor(convert): convert_serial runs on the stepped conversion`.
- [x] **Step 5:** medir N = 1 en Node con `tools/convert_parity/time-bindings.mjs` sobre Belvedere, 3 rondas: fase de bloques dentro del 3 % de 35,96 s. Fuera del límite → revertir y parar. Resultado (03-12-2026): la primera versión daba +6 % (38,6 s): `prepare_planned_block` se integraba en `convert_serial` y el bucle de decodificación compilaba peor; con `#[inline(never)]` la fase queda en 36,25–36,50 s (+0,8 a +1,5 %; rondas emparejadas con `ecb768e`: +1,0 % y −0,9 %; SHA `8518efc0`).

### Task 7: Pool protocol of the stepped conversion

**Files:**
- Modify: `crates/viewer_convert_core/src/stepped.rs`, el enum `ConvertError` (variante `PoolProtocol { reason: &'static str }`)
- Create: `crates/viewer_convert_core/src/stepped_tests.rs`

**Interfaces:**
- Consumes: `StoredRead`, `PlannedBlock::write_job`, `BlockWorker`, `PreparedPointBlock::from_bytes`.
- Produces, en un `impl<S: PlanStore + StoredRead, W: Write + Seek> SteppedConversion<S, W>` aparte:
  - `pub struct StepWindow { pub max_in_flight: u32, pub max_bytes: u64 }`
  - `pub fn worker_context(&self, out: &mut Vec<u8>) -> Result<(), ConvertError>`
  - `pub fn next_job(&mut self, window: StepWindow, out: &mut Vec<u8>) -> Result<Step, ConvertError>`: escribe el siguiente trabajo en el orden del plan, o `Wait` si la ventana no lo admite, o `Done` cuando todo está aplicado. Con cero trabajos en vuelo siempre admite uno.
  - `pub fn cursor(&self) -> Option<JobId>`: el único id cuyo resultado se acepta ahora.
  - `pub fn apply_result(&mut self, id: JobId, prepared: &[u8], on_progress: &mut dyn FnMut(ConversionProgress) -> bool) -> Result<(), ConvertError>`: exige `id == cursor()`.
  - `pub fn fail(&mut self, id: JobId)`: después, `next_job` y `apply_result` devuelven error.
  - `step_inline` con trabajos en vuelo devuelve `PoolProtocol`; `finish` con bloques sin aplicar, también.
  - La ventana cuenta, de los trabajos emitidos y no aplicados, sus bytes de entrada más sus bytes lógicos como cota de la salida.

- [x] **Step 1:** test `results_applied_from_a_pool_match_the_serial_bytes`: 4 `BlockWorker` reconstruidos desde `worker_context` completan los trabajos en orden inverso dentro de la ventana y se entregan cuando `cursor()` los pide; salida igual a la de `convert_serial`. Con `MemSpoolStore` y con `HybridSpoolStore`.
- [x] **Step 2:** tests de protocolo, cada uno espera `ConvertError::PoolProtocol` y ningún pánico: `a_result_out_of_order_is_refused`, `a_result_of_another_epoch_is_refused`, `a_repeated_result_is_refused`, `nothing_is_accepted_after_a_failure`, `finishing_early_is_refused`, `stepping_inline_with_jobs_in_flight_is_refused`.
- [x] **Step 3:** test `the_window_bounds_jobs_in_flight`: con `max_bytes` menor que dos bloques, `Wait` tras el primero y nueva emisión tras aplicarlo; con `max_bytes = 0`, de uno en uno (Review Focus 3).
- [x] **Step 4:** test `a_shared_spool_is_released_after_its_last_block` (Review Focus 5): `store.stats().live_spools` no baja hasta aplicar el último bloque que lee el spool.
- [x] **Step 5:** `cargo test -p viewer_convert_core --profile fast --offline stepped` → falla; implementar; repetir → pasa. Commit `feat(convert): pool protocol of the stepped conversion`.

### Task 8: wasm bindings for the coordinator and the block worker

**Files:**
- Modify: `crates/viewer_wasm/src/core_convert.rs`, `crates/viewer_wasm/src/lib.rs`, `tools/convert_parity/run-bindings.mjs`
- Create: `crates/viewer_wasm/src/block_worker.rs`

**Interfaces:**
- Consumes: `SteppedConversion`, `StepWindow`, `JobId`, `BlockWorker`.
- Produces (nombres JS):
  - En `WasmCoreConverter`: `plan()`; `workerContext(): Uint8Array`; `nextJob(maxInFlight: number, maxBytes: number): { kind: "job", epoch, index, bytes: Uint8Array } | { kind: "wait" } | { kind: "done" }`; `cursor(): { epoch, index } | undefined`; `applyResult(epoch, index, bytes: Uint8Array)`; `stepInline(): "job" | "done"`; `fail(epoch, index)`; `finish()`: vacía los escritores, valida la salida y devuelve el mismo resumen que hoy `convert()`, con las estadísticas del almacén tomadas de `store()` antes de consumir la conversión; `memoryBytes(): number` (tamaño actual de la memoria wasm, para la tarea 12).
  - `convert()` se conserva: `plan()`, `stepInline()` hasta `"done"`, `finish()`.
  - `WasmBlockWorker`: `new(context: Uint8Array)`, `prepare(job: Uint8Array): Uint8Array`, `memoryBytes(): number`.
  - Todo `Uint8Array` devuelto es una **copia propia** (`Vec<u8>`), nunca una vista de la memoria wasm: una vista no se puede transferir.
  - La época llega por la opción `epoch` del constructor (por defecto 0).

- [x] **Step 1:** en `run-bindings.mjs`, caso `stepped pool in one thread`: tras la conversión normal de cada caso, repetirla con `plan()`, dos `WasmBlockWorker` creados desde `workerContext()` en el mismo hilo y resultados entregados cuando `cursor()` los pide; comparar los SHA con los nativos igual que las líneas existentes (`if (oct !== native.oct) problems.push("oct differs")`).
- [x] **Step 2:** ejecutar el paso `convert parity bindings` de `scripts/check.sh` (copiar su orden) → falla por método ausente.
- [x] **Step 3:** implementar. El estado entre llamadas vive en un `Option<SteppedConversion<HybridSpoolStore<JsRamTier, JsPageTier>, OpfsWriter>>`; un método llamado en el estado equivocado devuelve un error de JS.
- [x] **Step 4:** repetir → pasa; `cargo clippy -p viewer_wasm --target wasm32-unknown-unknown --offline` limpio. Commit `feat(wasm): stepped converter and block worker bindings`.

### Task 9: Pool logic for the host

**Files:**
- Create: `examples/web-host/block-pool.mjs`, `examples/web-host/tests/block-pool.test.mjs`

**Interfaces:**
- Consumes: los métodos JS de la tarea 8, a través de un objeto `converter`.
- Produces:
  - `export function effectiveBlockWorkers({ requested, hardwareConcurrency, ramBudgetBytes, spoolBudgetBytes, workerPeakBytes }): number`: mínimo de lo pedido, `hardwareConcurrency − 1` y los workers que caben en la RAM libre tras los spools; nunca menos de 1. `workerPeakBytes` por defecto 256 MiB hasta que la tarea 12 lo mida.
  - `export async function runBlockPool({ converter, workers, spawn, wasmModule, maxBytes, jobTimeoutMs = 120_000, signal })`: crea los workers, espera `ready` de cada uno y **solo entonces** llama a `converter.plan()`; conduce `nextJob`/`applyResult` hasta `"done"`. Devuelve `{ workersUsed }`.
  - `spawn()` devuelve un objeto con `postMessage`, `terminate` y `addEventListener` (un `Worker` o un adaptador de `worker_threads`).
  - Mensajes al worker: `{ type: "init", module, context }` y `{ type: "job", epoch, index, bytes }` (bytes transferidos). Respuestas: `{ type: "ready" }`, `{ type: "result", epoch, index, bytes }`, `{ type: "error", epoch, index, message }`.
  - Un worker que no llega a `ready` (evento `error` o plazo) se descarta; si no queda ninguno, se usa `stepInline()` hasta el final y `workersUsed` es 1.
  - Tras un fallo: `converter.fail`, se terminan **todos** los workers, y la promesa rechaza con el error del trabajo más bajo. Con `signal` abortada: lo mismo, con `AbortError`; un error pendiente gana a la cancelación.
  - `maxInFlight = 2 × workers`.

- [x] **Step 1:** tests con `node:test` y un `FakeWorker` como el de `tests/converter-api.test.mjs`, con un conversor falso que registra las llamadas:
  - `results_are_applied_in_cursor_order_when_workers_answer_out_of_order`
  - `a_worker_error_fails_with_the_lowest_job_and_terminates_all` (Review Focus 2)
  - `a_job_without_answer_times_out`
  - `a_stale_result_from_another_epoch_is_ignored` (Review Focus 1)
  - `a_worker_that_never_becomes_ready_is_dropped_and_the_rest_run`
  - `no_ready_worker_falls_back_to_inline` (Review Focus 4)
  - `an_abort_terminates_all_and_rejects_with_abort_error`
  - `effective_workers_follow_cores_and_memory`: `hardwareConcurrency` 2 → 1; RAM para dos workers con 8 pedidos → 2 (Review Focus 4).
- [x] **Step 2:** `node --test examples/web-host/tests/block-pool.test.mjs` → falla; implementar; repetir → pasa. Commit `feat(web-host): block pool logic`. Desviación (03-12-2026): `workerContext()` exige una conversión planificada, así que `runBlockPool` llama a `plan()` primero y después arranca los workers; arrancar después cuesta milisegundos frente a la planificación.

### Task 10: Host integration, packaged build and browser check

**Files:**
- Create: `examples/web-host/block-worker.js`
- Modify: `examples/web-host/converter-worker.js`, `examples/web-host/converter-ui.mjs` y su test, `examples/web-host/package-local.py`, `examples/web-host/README.md`, `examples/web-host/PROBES.md`, los tests `tests/converter-worker*.test.mjs` que cargan el worker con `vm`

**Interfaces:**
- Consumes: `runBlockPool`, `effectiveBlockWorkers`.
- Produces:
  - Opción del conversor `blockWorkers` (entero ≥ 1), **1 por defecto**: el pool queda apagado hasta que el propietario vea las cifras de la tarea 12. Con 1, `converter-worker.js` llama a `convert()` como hoy.
  - `initWasm` compila el módulo una vez (`WebAssembly.compileStreaming` o `compile`), lo guarda y llama a `init({ module_or_path: module })`.
  - El mensaje `complete` añade `blockWorkers: workersUsed`; un mensaje `warning` avisa cuando el N efectivo es menor que el pedido.
  - La limpieza de handles y parciales pasa a una función `cleanup` compartida que también termina el pool, para que el arnés de la tarea 11 ejecute ese mismo código.
  - `package-local.py`: `block-pool.mjs` se incrusta en el worker del conversor y el worker de bloques se crea desde un `Blob` con sus bytes incrustados; el paquete `file://` sigue funcionando con `blockWorkers` 1 y con 2.

- [x] **Step 1:** tests en `tests/converter-worker-core.test.mjs`: `block_workers_one_keeps_the_single_call`, `block_workers_two_plans_runs_the_pool_and_finishes`, `a_pool_failure_closes_handles_and_removes_partials`.
- [x] **Step 2:** `node --test examples/web-host/tests/*.test.mjs` → fallan los nuevos; implementar; repetir → pasa entero. Ejecutar los tests de Python del web host que cubren `package-local.py` (los que `scripts/check.sh` llama «python web-host tests») → pasan.
- [x] **Step 3:** navegador, con Playwright en Chrome: convertir la muestra del repositorio con `blockWorkers` 1 y 2 desde `http.server` y desde el paquete `file://`; los cuatro SHA-256 de salida son iguales. Cancelar a mitad con 2: no quedan ficheros `.partial` en OPFS. Guardar el script como sonda en `tests/browser/` y anotarla en `PROBES.md`.
- [x] **Step 4:** commit `feat(web-host): block worker pool behind the blockWorkers option`.

### Task 11: Pool parity harness in check.sh

**Files:**
- Create: `tools/convert_parity/run-pool.mjs`, `tools/convert_parity/pool-worker.mjs`
- Modify: `scripts/check.sh` (un `step "convert parity pool"` tras `convert parity bindings`), `CONTRIBUTING.md` («Tests»: una fila)

**Interfaces:**
- Consumes: `runBlockPool` con un `spawn` sobre `worker_threads`; la función `cleanup` de la tarea 10; el paquete `target/convert_parity/pkg`.

- [x] **Step 1:** `run-pool.mjs` sobre las muestras de `data/samples/`: N = 1, 2 y 4 → SHA iguales a los de `native_convert`; con un worker que lanza en su tercer trabajo → la conversión rechaza con ese error y no queda ningún fichero en el directorio de trabajo; con `signal` abortada tras el primer resultado → `AbortError` y directorio vacío. Con `--input FILE --block-workers N` ejecuta un solo caso e imprime una línea JSON como `time-bindings.mjs`, más `blockWorkers`, el tiempo de la fase de bloques, `memoryBytes` del coordinador y el máximo `memoryBytes` de los workers.
- [x] **Step 2:** añadir el paso a `scripts/check.sh` y ejecutarlo solo → pasa.
- [x] **Step 3:** `scripts/check.sh --offline` completo → verde. Commit `test(parity): worker pool keeps the bytes for 1, 2 and 4 workers`.

### Task 12: Measure, record and bring the figures to the owner

**Files:**
- Create: `docs/records/benchmarks/CONVERSION_PARALELA_T4B_<fecha>.md` y su carpeta `data/`
- Modify: `docs/records/README.md`, `docs/plans/conversion-paralela.md` (casilla 4b), `docs/estado.md`

- [x] **Step 1:** Node V8, Belvedere, 2 GiB de spools, 5 rondas alternadas por N = 1, 2, 4 con `run-pool.mjs --input`: fase de bloques, total, pico de RSS, memoria wasm del coordinador y por worker, y SHA. N = 1 frente a los 35,96 s de la puerta (límite del 3 %).
- [x] **Step 2:** Chrome con OPFS (sonda de la tarea 10), Belvedere, N = 1, 2, 4: tiempo por fase y memoria añadida por worker (diferencia entre N = 2 y N = 1, además del valor absoluto).
- [x] **Step 3:** registro fechado con mediana y mínimo–máximo, revisión, perfil, navegador, dataset y equipo; conclusión frente a los criterios de parada del plan de conversión paralela (N = 4 por debajo de ×1,5 en la fase de bloques; memoria con N = 2) y frente a «Revisar si» del ADR 0063 (la memoria wasm del coordinador no crece con N).
- [x] **Step 4:** llevar las cifras al propietario: valor por defecto de `blockWorkers`, valor medido para `workerPeakBytes`, si reciclar workers tras bloques grandes hace falta, y sí o no a la 4c. No se cambia ningún valor por defecto sin su respuesta. Decisión del propietario (03-12-2026): `blockWorkers` por defecto 4 (automático, recortado por núcleos y RAM), `workerPeakBytes` 128 MiB, sin reciclar workers, y sí a la 4c con un plan previo que aprueba antes de implementar.
