# Conversión paralela, tarea 4b: pool de workers para la preparación de bloques (plan de implementación)

Estado: propuesto · 03-12-2026 · pendiente de confirmación del propietario; detalla la tarea 4b del [plan de conversión paralela](conversion-paralela.md)

> **For agentic workers:** REQUIRED SUB-SKILL: use superpowers:subagent-driven-development to implement this plan task by task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** el conversor del navegador prepara los bloques en N workers, cada uno con su instancia wasm, y escribe la misma salida byte a byte que con uno.

**Architecture:** el núcleo (`viewer_convert_core`) gana una conversión por pasos (`SteppedConversion`): planifica en una llamada y después entrega trabajos «preparar un bloque» y aplica sus resultados en el orden del plan. El coordinador (el worker de conversión actual) es dueño del almacén de spools, del escritor y del pool; los resultados que llegan antes de tiempo esperan en JS. `convert_serial` conduce la misma conversión por pasos ejecutando cada bloque en la propia llamada.

**Tech Stack:** Rust nightly fijado (`rust-toolchain.toml`), `wasm-bindgen`, módulos ES sin bundler, `node:test`, `worker_threads` de Node para la paridad.

**Spec:** [ADR 0063](../adr/0063-el-conversor-web-se-conduce-por-pasos.md) (decisiones 1–7) y la [puerta medida](../records/benchmarks/CONVERSION_PARALELA_T4B_PUERTA_03-12-2026.md).

## Global Constraints

- **Bytes idénticos (R1, RQ-08):** la salida no cambia con N ni frente al CLI. Los SHA fijados no se tocan (`crates/viewer_convert/src/lib_tests/pinned_output.rs`: muestras `bf05ba27…`/`88290810…` y `b39acec5…`/`cae9edbb…`; Belvedere `8518efc0…`/`20d08de0…`).
- **N = 1 no empeora más de un 3 %** en el navegador frente a la puerta medida (fase de bloques 35,96 s, Belvedere, Node V8); si lo hace, se revierte la decisión 6 del ADR.
- **Sin COOP/COEP ni `SharedArrayBuffer`.** Ninguna llamada wasm espera a un worker.
- **Solo el coordinador** abre OPFS, reserva ids, confirma y escribe. Los workers del pool guardan únicamente el contexto de la conversión.
- Los flotantes cruzan entre instancias con `to_bits`/`from_bits`; nunca como texto ni JSON.
- Un mensaje mal formado, un id desconocido, repetido o de otra época devuelve un error; nunca `panic`.
- `FormatVersion::V<n>` solo dentro de `viewer_format` (`scripts/check_version_literals.sh`). Tests unitarios nuevos en ficheros hermanos `x_tests.rs` (`scripts/check_layout.py`).
- Código, comentarios y commits en inglés; documentación en español; fechas `dd-mm-aaaa`. Los commits no mencionan herramientas de IA.
- Tras cada tarea: `scripts/check.sh --offline` en verde con `FORMAT_PARITY_REAL_INPUT` y `RENDER_DATA_DIR`. Nunca `cargo clean` ni borrar `target/`.

## Review Focus

1. **Resultado tardío tras cancelar o fallar:** llega un resultado de una época anterior → se descarta con error de protocolo y la conversión siguiente no se contamina (test en la tarea 4).
2. **Worker que muere a mitad de un bloque** con bloques anteriores aún en vuelo → la conversión falla con el error del bloque más bajo, se termina el pool y se borran los parciales (tests en las tareas 6 y 7).
3. **Bloque máximo** (64 MiB sin comprimir) con N = 4 → la ventana no deja que los bytes en vuelo superen su parte de `ram_budget`; el pool baja el paralelismo en vez de fallar (test en la tarea 4).
4. **Equipo con `hardwareConcurrency` = 2 o sin `Worker` anidado** → el pool queda en 1 y la conversión funciona por el camino en línea (test en la tarea 6).
5. **Spool compartido por varios bloques** cuyos resultados llegan desordenados → el spool se libera solo tras escribir su último bloque (test en la tarea 4).

---

### Task 1: Prepared block to bytes and back

**Files:**
- Create: `crates/viewer_format/src/prepared_bytes.rs`, `crates/viewer_format/src/prepared_bytes_tests.rs`
- Modify: `crates/viewer_format/src/lib.rs` (module), `crates/viewer_format/src/prepare.rs` (only if a field needs an accessor)

**Interfaces:**
- Produces: `impl PreparedPointBlock { pub fn to_bytes(&self, out: &mut Vec<u8>); pub fn from_bytes(bytes: &[u8]) -> Result<Self, FormatError>; }`. Formato interno con una cabecera de 4 bytes `PBK1`; entrada truncada, con bytes sobrantes o con cabecera distinta → `FormatError`.

- [ ] **Step 1:** test `a_prepared_block_written_from_bytes_gives_the_same_file`: convertir una nube sintética pequeña dos veces con `FormatWriter` sobre `Cursor<Vec<u8>>`, una con `write_prepared_block(prepared)` y otra con `write_prepared_block(PreparedPointBlock::from_bytes(&bytes)?)`; `assert_eq!` de la pareja de salidas completa. Cubrir un bloque LOD y uno de hoja, con atributos constantes, de diccionario y derivados.
- [ ] **Step 2:** test `malformed_prepared_bytes_are_an_error`: vacío, cabecera `PBK0`, truncado en cada campo, un byte de más; cada caso `is_err()` y ninguno entra en pánico.
- [ ] **Step 3:** ejecutar `cargo test -p viewer_format --profile fast --offline prepared_bytes` → falla por símbolo ausente.
- [ ] **Step 4:** implementar. `quantization_error` y los rangos con `to_bits`; longitudes como `u64` LE comprobadas contra el tamaño restante antes de reservar.
- [ ] **Step 5:** repetir el comando → pasa. Commit `feat(format): prepared blocks round-trip through bytes`.

### Task 2: Encoder that owns its metadata, and its context bytes

**Files:**
- Create: `crates/viewer_format/src/encoder_context.rs`, `crates/viewer_format/src/encoder_context_tests.rs`
- Modify: `crates/viewer_format/src/block_encoder.rs`, `crates/viewer_format/src/lib.rs`

**Interfaces:**
- Produces: `pub struct OwnedBlockEncoder` (posee `FormatMetadata`; `impl BlockEncoder` con `PreparedBlock = PreparedPointBlock`); `OwnedBlockEncoder::new(version: FormatVersion, metadata: FormatMetadata, options: FormatWriterOptions) -> Result<Self, FormatError>`; `pub fn context_bytes(&self, out: &mut Vec<u8>)`; `pub fn from_context_bytes(bytes: &[u8]) -> Result<Self, FormatError>`; `pub fn metadata(&self) -> &FormatMetadata`.
- El contexto lleva lo que `prepare` lee: versión, opciones del escritor, origen del dataset, jerarquía con su esquema de atributos, marco global, reglas de columnas (`lod_attribute_columns`, `display_colour_source`).

- [ ] **Step 1:** test `the_context_rebuilds_an_equal_metadata`: `assert_eq!(rebuilt.metadata(), original.metadata())` (`FormatMetadata: PartialEq`) sobre un dataset con marco global, bytes extra y fuente de color de visualización.
- [ ] **Step 2:** test `an_encoder_rebuilt_from_its_context_prepares_identical_bytes`: para cada bloque de la nube sintética, `to_bytes` del bloque preparado por el codificador original y por el reconstruido son iguales.
- [ ] **Step 3:** test `malformed_context_bytes_are_an_error` (mismos casos que la tarea 1).
- [ ] **Step 4:** ejecutar `cargo test -p viewer_format --profile fast --offline encoder_context` → falla.
- [ ] **Step 5:** implementar; `FormatBlockEncoder<'a>` se conserva y `OwnedBlockEncoder` delega en la misma función de preparación, sin duplicar lógica.
- [ ] **Step 6:** repetir → pasa. Commit `feat(format): block encoder that owns its metadata and travels as bytes`.

### Task 3: Block job bytes and the worker-side prepare

**Files:**
- Create: `crates/viewer_convert_core/src/block_job.rs`, `crates/viewer_convert_core/src/block_job_tests.rs`
- Modify: `crates/viewer_convert_core/src/pipeline/spool_store.rs` (trait nuevo e impl de `MemSpoolStore`), `crates/viewer_convert_core/src/pipeline/hybrid/store.rs` (impl), `crates/viewer_convert_core/src/spatial/block.rs` (separar la decodificación de filas de la lectura del almacén), `crates/viewer_convert_core/src/lib.rs`

**Interfaces:**
- Consumes: `OwnedBlockEncoder`, `PreparedPointBlock::to_bytes` (tareas 1 y 2).
- Produces:
  - `pub trait StoredRead: SpoolStore { fn read_stored(&self, id: SpoolId, extent: SpoolExtent, out: &mut Vec<u8>) -> Result<StoredExtent, ConvertError>; }` y `pub struct StoredExtent { pub framed: bool, pub skip: u64, pub len: u64 }`: añade a `out` las tramas guardadas que cubren `extent` (sin decodificar si `framed`), con `skip` bytes lógicos a descartar al principio. Mientras se lee, el spool queda anclado igual que con un lector.
  - `PlannedBlock::write_job<S: StoredRead>(&self, store: &S, out: &mut Vec<u8>) -> Result<(), ConvertError>`: cabecera `BJB1`, id del bloque, número de puntos, disposición del spool, `StoredExtent` y los bytes guardados.
  - `pub struct BlockWorker`; `BlockWorker::context_bytes(plan: &ConversionPlan, options: ConvertOptions, out: &mut Vec<u8>) -> Result<(), ConvertError>`; `BlockWorker::from_context(bytes: &[u8]) -> Result<Self, ConvertError>`; `pub fn prepare(&self, job: &[u8], out: &mut Vec<u8>) -> Result<(), ConvertError>` (decodifica las tramas, reconstruye el `SourcePointBlock`, lo prepara y escribe `to_bytes`). El contexto añade al del codificador el marco de coordenadas y los descriptores de bytes extra.

- [ ] **Step 1:** test `a_worker_prepares_every_block_like_the_direct_path`: planificar una nube sintética con varias divisiones; para cada bloque, `BlockWorker::prepare(job)` da los mismos bytes que `to_bytes` de `prepare_planned_block`. Ejecutarlo con `MemSpoolStore` y con `HybridSpoolStore` con un presupuesto que fuerce volcado a páginas.
- [ ] **Step 2:** test `blocks_sharing_a_frame_each_carry_it`: dos bloques vecinos de un mismo spool cuyo límite cae dentro de una trama; ambos trabajos se preparan bien por separado y en cualquier orden.
- [ ] **Step 3:** test `malformed_job_bytes_are_an_error` (casos de la tarea 1, más un `skip` mayor que la primera trama y un número de puntos que no coincide con los bytes).
- [ ] **Step 4:** ejecutar `cargo test -p viewer_convert_core --profile fast --offline block_job` → falla.
- [ ] **Step 5:** implementar. `PlannedBlock::read` pasa a componer `read_stored` con la decodificación compartida, para que el camino directo y el del worker usen el mismo código de filas.
- [ ] **Step 6:** repetir → pasa; `cargo clippy -p viewer_convert_core --target wasm32-unknown-unknown --offline` limpio. Commit `feat(convert): block jobs as bytes and a worker-side prepare`.

### Task 4: Stepped conversion in the core

**Files:**
- Create: `crates/viewer_convert_core/src/stepped.rs`, `crates/viewer_convert_core/src/stepped_tests.rs`
- Modify: `crates/viewer_convert_core/src/serial.rs` (`convert_serial` sobre `SteppedConversion`), `crates/viewer_convert_core/src/lib.rs`, el enum `ConvertError` (variante `PoolProtocol { reason: &'static str }`)

**Interfaces:**
- Consumes: `StoredRead`, `PlannedBlock::write_job`, `BlockWorker` (tarea 3); `PreparedPointBlock::from_bytes` (tarea 1).
- Produces:
  - `pub struct JobId { pub epoch: u32, pub index: u32 }`; `pub enum Step { Job(JobId), Wait, Done }`; `pub struct StepWindow { pub max_in_flight: u32, pub max_bytes: u64 }`.
  - `pub struct SteppedConversion<S, W>` (posee almacén, plan y escritor) con:
    - `pub fn plan<B: ByteSource, C: Clock>(input: &LasFactory<B>, store: S, clock: &C, options: ConvertOptions, geometry: W, attributes: W, epoch: u32, on_progress: &mut dyn FnMut(ConversionProgress) -> bool) -> Result<Self, ConvertError>` donde `S: PlanStore + StoredRead`, `W: Write + Seek`.
    - `pub fn worker_context(&self, out: &mut Vec<u8>) -> Result<(), ConvertError>`.
    - `pub fn next_job(&mut self, window: StepWindow, out: &mut Vec<u8>) -> Result<Step, ConvertError>`: escribe en `out` el siguiente trabajo en el orden del plan, o `Wait` si la ventana no lo admite, o `Done` cuando todo está aplicado.
    - `pub fn cursor(&self) -> Option<JobId>`: el único id cuyo resultado se acepta ahora.
    - `pub fn apply_result(&mut self, id: JobId, prepared: &[u8], on_progress: …) -> Result<(), ConvertError>`: exige `id == cursor()`; escribe el bloque y libera su spool si era el último que lo leía.
    - `pub fn step_inline(&mut self, on_progress: …) -> Result<Step, ConvertError>`: prepara y escribe el bloque del cursor sin pasar por bytes.
    - `pub fn fail(&mut self, id: JobId)`: tras esto `next_job` y `apply_result` devuelven error.
    - `pub fn finish(self) -> Result<SerialOutput<W>, ConvertError>`: error si quedan bloques sin aplicar.
  - La ventana cuenta, de los trabajos emitidos y no aplicados, los bytes de entrada más una cota de la salida (`encoded_payload_capacity_bytes` no está disponible antes de preparar: usar los bytes lógicos del bloque). Con cero trabajos en vuelo siempre admite uno.

- [ ] **Step 1:** test `stepping_inline_matches_the_pinned_bytes`: la nube de `v8_output_of_the_sample_las_files_is_pinned` convertida con `plan` + `step_inline` hasta `Done` + `finish` da los SHA fijados.
- [ ] **Step 2:** test `results_applied_from_a_pool_match_the_serial_bytes`: un conductor de test con 4 `BlockWorker` reconstruidos desde `worker_context` que completan los trabajos en orden inverso dentro de la ventana y los entrega cuando `cursor()` los pide; salida igual a la del paso 1.
- [ ] **Step 3:** tests de protocolo, cada uno espera `ConvertError::PoolProtocol` y ningún pánico: `a_result_out_of_order_is_refused`, `a_result_of_another_epoch_is_refused`, `a_repeated_result_is_refused`, `nothing_is_accepted_after_a_failure`, `finishing_early_is_refused`.
- [ ] **Step 4:** test `the_window_bounds_jobs_in_flight`: con `max_bytes` menor que dos bloques, `next_job` devuelve `Wait` tras el primero y vuelve a emitir tras aplicarlo; con `max_bytes = 0` sigue emitiendo de uno en uno.
- [ ] **Step 5:** test `a_shared_spool_is_released_after_its_last_block` (Review Focus 5): con resultados aplicados en orden, `store.live_ids()` conserva el spool hasta el último bloque que lo lee.
- [ ] **Step 6:** ejecutar `cargo test -p viewer_convert_core --profile fast --offline stepped` → falla.
- [ ] **Step 7:** implementar; `convert_serial` queda como `plan` + bucle de `step_inline` + `finish`, con la misma firma y los mismos eventos de progreso.
- [ ] **Step 8:** `cargo test -p viewer_convert_core -p viewer_convert --profile fast --offline` → pasa, incluidos `pinned_output` y `lib_tests/serial_core`. Commit `feat(convert): stepped conversion drives the block stage; convert_serial runs on it`.

### Task 5: wasm bindings for the coordinator and the block worker

**Files:**
- Modify: `crates/viewer_wasm/src/core_convert.rs`
- Create: `crates/viewer_wasm/src/block_worker.rs`, `crates/viewer_wasm/src/core_convert_steps_tests.rs` si hay lógica que probar fuera de wasm
- Modify: `crates/viewer_wasm/src/lib.rs`, `tools/convert_parity/run-bindings.mjs` (un caso nuevo)

**Interfaces:**
- Consumes: `SteppedConversion`, `StepWindow`, `JobId`, `BlockWorker`.
- Produces (nombres JS):
  - En `WasmCoreConverter`: `plan()`; `workerContext(): Uint8Array`; `nextJob(maxInFlight: number, maxBytes: number): { kind: "job", epoch, index, bytes: Uint8Array } | { kind: "wait" } | { kind: "done" }`; `cursor(): { epoch, index } | undefined`; `applyResult(epoch, index, bytes: Uint8Array)`; `stepInline(): "job" | "done"`; `fail(epoch, index)`; `finish()`: vacía los escritores, valida la salida y devuelve el mismo resumen que hoy `convert()`.
  - `convert()` se conserva: `plan()`, `stepInline()` hasta `"done"`, `finish()`.
  - `WasmBlockWorker`: `new(context: Uint8Array)`, `prepare(job: Uint8Array): Uint8Array`.
  - La época la fija el constructor de `WasmCoreConverter` con una opción `epoch` (por defecto 0).

- [ ] **Step 1:** en `run-bindings.mjs`, caso `stepped pool in one thread`: tras la conversión normal de cada caso, repetirla con `plan()`, dos `WasmBlockWorker` creados desde `workerContext()` en el mismo hilo y resultados entregados cuando `cursor()` los pide; comparar los SHA con los nativos como en las líneas existentes `if (oct !== native.oct) problems.push("oct differs")`.
- [ ] **Step 2:** ejecutar el paso `convert parity bindings` de `scripts/check.sh` (línea 42, copiar su orden) → falla por método ausente.
- [ ] **Step 3:** implementar. El estado entre llamadas vive en un `Option<SteppedConversion<HybridSpoolStore<JsRamTier, JsPageTier>, OpfsWriter>>` dentro de `WasmCoreConverter`; un método llamado en el estado equivocado devuelve un error de JS.
- [ ] **Step 4:** repetir el paso de paridad → pasa; `cargo clippy -p viewer_wasm --target wasm32-unknown-unknown --offline` limpio. Commit `feat(wasm): stepped converter and block worker bindings`.

### Task 6: Pool in the web host

**Files:**
- Create: `examples/web-host/block-pool.mjs`, `examples/web-host/block-worker.js`, `examples/web-host/tests/block-pool.test.mjs`
- Modify: `examples/web-host/converter-worker.js`, `examples/web-host/converter-ui.mjs` y su test (opción nueva), `examples/web-host/package-local.py` si el inicializador incrustado necesita el segundo worker, `examples/web-host/README.md`

**Interfaces:**
- Consumes: los métodos JS de la tarea 5.
- Produces:
  - `export async function runBlockPool({ converter, workers, spawn, wasmModule, ramBudgetBytes, jobTimeoutMs = 120_000 })`: conduce `nextJob`/`applyResult` hasta `"done"`; `spawn()` devuelve un objeto con `postMessage`, `terminate` y `addEventListener` (un `Worker` del navegador o un adaptador de `worker_threads`). Rechaza con el error del trabajo más bajo y termina todos los workers antes de rechazar.
  - Mensajes al worker de bloques: `{ type: "init", module, context }` (el `WebAssembly.Module` compilado una vez y el contexto transferido) y `{ type: "job", epoch, index, bytes }` (transferido). Respuestas: `{ type: "ready" }`, `{ type: "result", epoch, index, bytes }` (transferido), `{ type: "error", epoch, index, message }`.
  - Opción del conversor `blockWorkers` (entero ≥ 1). Por defecto 1 en esta tarea: el pool queda apagado hasta que la tarea 8 mida la memoria. Con 1, `converter-worker.js` llama a `convert()` como hoy.
  - `maxInFlight = 2 × workers`; `maxBytes = (ramBudgetBytes − presupuesto de spools) / 4`.

- [ ] **Step 1:** tests con `node:test` y un `FakeWorker` como el de `tests/converter-api.test.mjs`, con un conversor falso que registra las llamadas:
  - `results_are_applied_in_cursor_order_when_workers_answer_out_of_order`
  - `a_worker_error_fails_with_the_lowest_job_and_terminates_all` (Review Focus 2)
  - `a_job_without_answer_times_out`
  - `a_stale_result_from_another_epoch_is_ignored` (Review Focus 1)
  - `spawn_failure_falls_back_to_inline` (Review Focus 4): si `spawn()` lanza, se usa `stepInline()` hasta el final.
- [ ] **Step 2:** ejecutar `node --test examples/web-host/tests/block-pool.test.mjs` → falla.
- [ ] **Step 3:** implementar `block-pool.mjs` y `block-worker.js`; integrar en `converter-worker.js` (con `blockWorkers > 1`: `plan()`, `runBlockPool`, `finish()`; el camino de error existente cierra handles y borra parciales tras terminar el pool).
- [ ] **Step 4:** `node --test examples/web-host/tests/*.test.mjs` → pasa entero. Commit `feat(web-host): block worker pool behind the blockWorkers option`.
- [ ] **Step 5:** verificar en navegador (Playwright, Chrome): convertir la muestra del repositorio con `blockWorkers` 1 y 2 y comparar los SHA-256 de las dos salidas; cancelar a mitad con 2 y comprobar que no quedan ficheros `.partial` en OPFS. Guardar el script como sonda en `examples/web-host/tests/browser/` y anotarla en `PROBES.md`.

### Task 7: Pool parity harness in check.sh

**Files:**
- Create: `tools/convert_parity/run-pool.mjs`, `tools/convert_parity/pool-worker.mjs`
- Modify: `scripts/check.sh` (un `step "convert parity pool"` tras `convert parity bindings`), `CONTRIBUTING.md` («Tests»: una fila)

**Interfaces:**
- Consumes: `runBlockPool` (tarea 6) con un `spawn` sobre `worker_threads`; el paquete `target/convert_parity/pkg`.

- [ ] **Step 1:** `run-pool.mjs` sobre las muestras de `data/samples/`: N = 1, 2 y 4 → SHA iguales a los de `native_convert`; con un worker que lanza en su tercer trabajo → la conversión rechaza y no queda ningún fichero en el directorio de trabajo; con cancelación tras el primer resultado → igual. Con `--input FILE` ejecuta un solo caso e imprime una línea JSON como `time-bindings.mjs`, más `blockWorkers` y el tiempo de la fase de bloques.
- [ ] **Step 2:** añadir el paso a `scripts/check.sh` y ejecutarlo solo → pasa.
- [ ] **Step 3:** `scripts/check.sh --offline` completo → verde. Commit `test(parity): worker pool keeps the bytes for 1, 2 and 4 workers`.

### Task 8: Measure, record and bring the figures to the owner

**Files:**
- Create: `docs/records/benchmarks/CONVERSION_PARALELA_T4B_<fecha>.md` y su carpeta `data/`
- Modify: `docs/records/README.md`, `docs/plans/conversion-paralela.md` (casilla 4b), `docs/estado.md`

- [ ] **Step 1:** Node V8, Belvedere, 2 GiB de spools, 5 rondas alternadas por N = 1, 2, 4 con `run-pool.mjs --input`: fase de bloques, total, pico de RSS y SHA; N = 1 frente a los 35,96 s de la puerta (límite del 3 %).
- [ ] **Step 2:** Chrome con OPFS (sonda de la tarea 6), Belvedere, N = 1, 2, 4: tiempo por fase y memoria por worker añadido.
- [ ] **Step 3:** registro fechado con mediana y mínimo–máximo, revisión, perfil, navegador, dataset y equipo; conclusión frente a los criterios de parada del plan (N = 4 por debajo de ×1,5 en la fase de bloques; memoria con N = 2).
- [ ] **Step 4:** llevar las cifras al propietario: valor por defecto de `blockWorkers` y sí o no a la 4c. No se cambia el valor por defecto sin su respuesta.
