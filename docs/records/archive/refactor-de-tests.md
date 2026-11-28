# Refactorización de la suite de tests

Estado: completado · 28-11-2026 · rama `refactor/tests`; tareas 1–11 hechas, `scripts/check.sh` completo en verde (26 pasos, sin exclusiones)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** que la suite pruebe lo que se publica, que ningún paso o test pase sin ejecutarse y que la organización
permita un ciclo rápido, según la [auditoría del 28-11-2026](../benchmarks/AUDITORIA_TESTS_28-11-2026.md).

**Architecture:** primero el gate deja de dar verdes falsos (datos reales, bindings, GPU); después se cierran huecos
de cobertura (fuzz, contrato de stats, tope del pool, hojas de producción); por último se reorganizan ficheros y se
documentan los niveles. Cada tarea es un commit independiente en `refactor/tests`.

**Tech Stack:** Rust nightly (`rust-toolchain.toml`), `cargo test --profile fast`, Node `node --test`, Python
`unittest`, bash, Playwright (solo tarea 10).

**Spec:** [registro de la auditoría](../benchmarks/AUDITORIA_TESTS_28-11-2026.md) (hallazgos con
`fichero:línea` en la revisión `3c8a654`).

## Decisiones del propietario (28-11-2026)

| Pregunta | Decisión | Tareas |
| --- | --- | --- |
| ¿Es el plan sin tope (`uncapped_wish`) un modo del producto? | No: es un atajo de fixtures. Los fixtures colocan las páginas donde están los datos y el campo desaparece | 4, 5 |
| ¿Puede contar como aprobada una paridad de bindings omitida? | No: falla salvo `CHECK_WASM_BINDINGS=0` explícito | 1 |
| ¿Debe el gate exigir un adaptador GPU? | Sí (vale uno software); los tests de GPU se agrupan para poder seleccionarlos por nombre | 7 |

**Criterio común** (derivado de la segunda decisión): un recurso ausente hace fallar, salvo una variable de exclusión
explícita **por recurso** que el resumen de `check.sh` muestra como `skip`. Variables: `R3_SKIP_REAL_DATA=1` (datos
de render), `CHECK_WASM_BINDINGS=0` (CLI `wasm-bindgen`), `FUZZ_CHECK=0` (toolchain del fuzz). Los tests que solo
valen con GPU real (no software) siguen el criterio «vale el software»: sin GPU real pasan diciendo `skipped`, y
`REQUIRE_REAL_GPU=1` los vuelve obligatorios (tarea 7).

Fuera de alcance: arreglar #114 y decidir el estado de RF-22/RF-25 (trabajo de producto; van por sus issues).

## Global Constraints

- `scripts/check.sh` es el único gate; sin CI ni workflows de GitHub Actions.
- Cargo siempre con `--offline`; nunca `cargo clean` ni borrar nada en `target/` (guarda 38 GB de datasets, incluido `target/render-data`).
- En un worktree, `CARGO_TARGET_DIR` propio y `RENDER_DATA_DIR=<checkout principal>/target/render-data`.
- Código, comentarios y commits en inglés; documentación en español (salvo `README.md`, `SECURITY.md`, `examples/web-host/README.md` y `PROBES.md`, en inglés); fechas `dd-mm-aaaa`.
- `FormatVersion::V<n>` solo dentro de `viewer_format`.
- Tests unitarios en hermanos `x_tests.rs` con `#[path]`; no `x/mod.rs` en código nuevo; `scripts/check_layout.py` debe pasar.
- Las particiones mecánicas de ficheros grandes se hacen por script y se comprueba que las líneas movidas son las mismas.
- Ningún test se debilita para obtener verde; un test que cambia de comportamiento lo dice en el commit.
- Todo paso «probar que falla» debe fallar **por la razón buscada** (mensaje o test esperado); si falla por otra, la tarea se rechaza.
- Los recuentos de tests se hacen con features por defecto y con `--all-features`.
- `docs/records/` es inmutable salvo enlaces rotos (se pueden corregir al mover ficheros).
- Bajo `set -u` de `check.sh`, toda variable opcional se lee como `${VAR:-}`.

## Review Focus

1. Un worktree sin `target/render-data`: la suite falla diciendo qué falta y cómo excluirlo, no pasa (tarea 1).
2. Una CLI `wasm-bindgen` ausente o de otra versión: `check.sh` falla con un mensaje que nombra `CHECK_WASM_BINDINGS=0` (tarea 1).
3. Un `FakeGpu` que deja de detectar una entrada de tabla cruzada tras mover las páginas (tarea 4).
4. Una clave de stats añadida o con otro tipo (incluido `null`) en Rust sin actualizar el JSON: fallan el test Rust y el Node (tarea 3).
5. Una probe movida cuyos imports o `fetch` relativos ya no resuelven (tarea 10).

---

### Task 1: Real data and wasm-bindgen never pass silently

**Files:**
- Modify: `crates/viewer_wasm/src/lod_dataset/cells_stream_tests.rs:1461-1480` (`real_path`), `crates/viewer_wasm/src/lod_dataset/cells_tests.rs:23-30`, razones `#[ignore = "…R3_REQUIRE_REAL_DATA=1…"]`
- Modify: `scripts/check.sh:50-64`; `CONTRIBUTING.md` («Checks»), `AGENTS.md` («Comprobar»)

**Interfaces:**
- Produces: `R3_SKIP_REAL_DATA=1` (sustituye a `R3_REQUIRE_REAL_DATA`); la tarea 11 la documenta en la tabla de niveles.

- [x] **Step 1:** `real_path` hace `panic!` si falta el fichero, con la ruta y «set RENDER_DATA_DIR or R3_SKIP_REAL_DATA=1»; con `R3_SKIP_REAL_DATA=1` conserva el `SKIP` actual. Retirar `R3_REQUIRE_REAL_DATA` de código, razones de `#[ignore]` y docs (`grep -rn R3_REQUIRE_REAL_DATA` sin resultados salvo `docs/records/`).
- [x] **Step 2:** `RENDER_DATA_DIR=/nonexistent cargo test -p viewer_wasm --profile fast --offline --lib` → FAIL con ese mensaje en `real_regraft_belvedere`, `real_streaming_ladder_belvedere`, `real_pages_with_drawn_nodes_are_not_evicted` y cualquier otro test no ignorado que llegue a `real_path`; anotar la lista.
- [x] **Step 3:** Lo mismo con `R3_SKIP_REAL_DATA=1` → PASS.
- [x] **Step 4 (inventario):** listar todos los caminos que pasan sin ejecutar en tests no ignorados y en scripts: `grep -rn -B3 'return;$'` y `grep -rn -i -E 'skip|REQUIRE_'` en `*.rs`, `*.mjs` y `scripts/check.sh` (casos conocidos: `viewer_wasm/src/lod_dataset/cells_tests.rs:23`, `tools/laz_chunk_probe/tests/chunk_ranges.rs:140`, `tools/convert_parity/run.mjs:103`, `scripts/check.sh:39-46`, `hzb.rs`, `cells/pages_tests.rs:987-993`, `frame_timer_tests.rs:105-112`). Escribir la tabla (camino, recurso, decisión) en el informe. En esta tarea solo se tratan los de datos reales de render; los de GPU van a la tarea 7; los demás se dejan con una línea de motivo en el informe (por ejemplo, el paso de bloques reales ya aparece como `skip` en el resumen).
- [x] **Step 5:** En `check.sh`, una CLI `wasm-bindgen` ausente o de otra versión imprime la versión encontrada, la esperada y «CHECK_WASM_BINDINGS=0 skips this step» y sale con código distinto de cero. Con `R3_SKIP_REAL_DATA=1` exportada, el resumen añade `skip real-data tests (R3_SKIP_REAL_DATA=1)`.
- [x] **Step 6:** Probar el bloque de bindings en su sitio, no en una copia (`check.sh` hace `cd` relativo a su ruta): extraer la decisión a una función `bindings_gate` que se pueda invocar sola (p. ej. `CHECK_ONLY=bindings scripts/check.sh`) y comprobar los tres casos: `PATH` sin `wasm-bindgen` → código ≠ 0 y el texto `CHECK_WASM_BINDINGS=0`; `CHECK_WASM_BINDINGS=0` → `skip`; versión correcta → ejecuta el paso.
- [x] **Step 7:** Actualizar «Checks» de `CONTRIBUTING.md` y «Comprobar» de `AGENTS.md` con las variables y su efecto.
- [x] **Step 8:** `cargo test -p viewer_wasm --profile fast --offline --lib` (con datos) → PASS; `bash -n scripts/check.sh`; `python3 scripts/check_docs_links.py` → OK.
- [x] **Step 9:** Commit `test: fail instead of passing when real data or wasm-bindgen is missing`.

### Task 2: Replay the tracked fuzz corpus as a regression test

**Files:**
- Create: `fuzz/src/lib.rs` (cuerpos de los tres objetivos); `fuzz/tests/corpus_replay.rs`; `fuzz/regressions/<objetivo>/.gitkeep`
- Modify: `fuzz/fuzz_targets/*.rs`, `fuzz/Cargo.toml` (`[lib]` si hace falta), `fuzz/.gitignore`, `scripts/check.sh:74-82`, `fuzz/README.md`

**Interfaces:**
- Produces: `pub fn format_reader(data: &[u8])`, `pub fn paged_reader(data: &[u8])`, `pub fn las_preflight(data: &[u8])` en `octree_viewer_fuzz`.

- [x] **Step 1:** Mover sin cambios el cuerpo de cada `fuzz_target!` a su función; el objetivo queda en una línea que la llama. `cargo check --manifest-path fuzz/Cargo.toml --offline` → OK.
- [x] **Step 2:** `corpus_replay.rs`, un test por objetivo (`format_reader_corpus_never_panics`, …): recorre solo los ficheros **seguidos por git** de `fuzz/corpus/<objetivo>/` (los nombres que admite `fuzz/.gitignore`: `seed-las-*`, `seed-laz-*`, `seed-sample*`) más todo `fuzz/regressions/<objetivo>/`, en orden de nombre; imprime cada nombre antes de procesarlo y afirma que hay al menos un fichero. Así el gate significa lo mismo en cualquier checkout; el corpus local completo (1 814 LAS, 354 s en debug) no entra.
- [x] **Step 3:** Probar que falla: `panic!` temporal en `format_reader` para la entrada de una semilla concreta → FAIL nombrando esa semilla; quitarlo.
- [x] **Step 4:** `cargo test --manifest-path fuzz/Cargo.toml --offline --release --tests` → PASS; anotar el tiempo (límite: el gate no crece más de 3 min).
- [x] **Step 5:** Paso `fuzz corpus replay` en `check.sh` (en `--release`, dentro del bloque `FUZZ_CHECK`); `fuzz/.gitignore` sigue `regressions/`; `fuzz/README.md` explica que una entrada que rompió un lector se copia a `fuzz/regressions/<objetivo>/` y que el replay comprueba el CRC (bajo `cfg(fuzzing)` no), así que protege de pánicos, no explora.
- [x] **Step 6:** Commit `test: replay the tracked fuzz corpus in the gate`.

### Task 3: One source for the cell stats keys

**Files:**
- Create: `crates/viewer_wasm/cell-stats-keys.json` (array de `{ "key": string, "type": "number" | "boolean" | "string", "nullable": bool }`)
- Modify: `crates/viewer_wasm/src/cells_glue.rs` (o su hermano de tests) y `crates/viewer_wasm/src/bindings/cells.rs:101-215` (`add_cells_stats`)
- Modify: `examples/web-host/tests/cells-protocol.test.mjs:35-46`, `:893`; `examples/web-host/probes/probe-cells-smoke.mjs:89`

**Interfaces:**
- Produces: `pub(crate) enum StatValue { Number(f64), Bool(bool), Text(String), Null }` y `pub(crate) fn cell_stats_entries(…) -> Vec<(&'static str, StatValue)>` en `cells_glue.rs`, que ya compila bajo `cfg(any(target_arch = "wasm32", test))` (`lib.rs:8-9`), así no aparece `dead_code` en el clippy nativo. `add_cells_stats` solo convierte cada entrada a `JsValue`.

- [x] **Step 1:** Test nativo `cell_stats_keys_match_the_shared_json`: con stats por defecto y con stats que rellenan todos los `Option`, el conjunto `(clave, tipo, nullable)` de `cell_stats_entries` coincide con el JSON (`include_str!`); el mensaje lista sobrantes y ausentes.
- [x] **Step 2:** Ejecutarlo → FAIL (la función no existe).
- [x] **Step 3:** Implementar `cell_stats_entries` y reescribir `add_cells_stats` sobre ella sin cambiar claves, valores ni orden; generar el JSON con las 26 claves que emite hoy `add_cells_stats` (`cutDigestAtRest`, `cutApply` y `continuityMinSide` son `nullable`).
- [x] **Step 4:** `cargo test -p viewer_wasm --profile fast --offline --lib cell_stats` → PASS; `cargo clippy -p viewer_wasm --all-targets --offline -- -D warnings` y `cargo clippy -p viewer_wasm --target wasm32-unknown-unknown --offline -- -D warnings` → OK.
- [x] **Step 5:** El test Node y la probe leen el JSON (`fs.readFileSync` relativo a `import.meta.url`); el mock `realCellStats` y la comparación de `:893` se construyen a partir del JSON, no de una lista. `node --test examples/web-host/tests/cells-protocol.test.mjs` → PASS. Probar que muerde: quitar una clave del JSON → fallan el test Rust y el Node; restaurarla.
- [x] **Step 6:** Commit `test: share the cell stats key contract between Rust and the web host`.

### Task 4: Fake pool levels keep page identity outside the page box

**Files:**
- Modify: `crates/viewer_render_wgpu/src/test_support.rs:88-110` (`fake_level`) y `:374-385` (comprobación de `FakeGpu`)
- Modify: `crates/viewer_render_wgpu/src/cells/pool/tests/data_bound.rs:19` (`put_pages_at`) si depende de la identidad
- Test: el fichero de tests de `test_support` (o `cells/pool/tests/`) para la mutación del paso 3

**Interfaces:**
- Produces: `fake_level(key, pages)` coloca las cajas de página dentro de los datos del nodo; `FakeGpu` identifica la página de un slot por un campo que el tope por datos no lee (o por el registro de subidas por slot). La tarea 5 consume esto.

- [x] **Step 1:** Recuento de referencia (features por defecto y `--all-features`) de `cargo test -p viewer_render_wgpu -p viewer_wasm --profile fast --offline -- --list`.
- [x] **Step 2:** Sacar la identidad de página de `box_max` a un campo o registro que no participe en el tope; `FakeGpu` compara esa identidad en lugar de las palabras `6..`.
- [x] **Step 3:** Test de mutación `fake_gpu_rejects_an_entry_that_points_at_another_page`: un rig que intercambia dos entradas de tabla hace fallar `FakeGpu` con «holds another page». Debe pasar antes y después del cambio de colocación.
- [x] **Step 4:** `fake_level` coloca las cajas donde están los datos del nodo; `uncapped_wish` **se conserva** en esta tarea.
- [x] **Step 5:** `cargo test -p viewer_render_wgpu --profile fast --offline --lib cells::` y `cargo test -p viewer_wasm --profile fast --offline --lib` (incluyen `cells/driver_tests.rs`, que usa `fake_level` y ya corre con tope, y los usuarios de `FakeGpu` en `viewer_wasm`) → PASS con el mismo recuento.
- [x] **Step 6 (criterio de parada):** si algún test de `driver_tests` o de `viewer_wasm` falla por el cambio, parar e informar (`BLOCKED — checkpoint`).
- [x] **Step 7:** Commit `test: keep fake page identity outside the page box and place fake pages at their data`.

### Task 5: Pool tests exercise the shipped data-bound cap

**Files:**
- Modify: `crates/viewer_render_wgpu/src/cells/pool.rs:602-608`, `:706`; `cells/pool/plan.rs:134-142`; `cells/pool/tests.rs:50-60`; `cells/pool/tests/data_bound.rs:110,139,180,328,359`
- Modify: `CONTRIBUTING.md` («Convenciones»)

**Interfaces:**
- Consumes: `fake_level_in(key, pages, bounds)` de la tarea 4 (cajas de página sobre el nodo; `fake_level` sigue en la esquina para `driver_tests`). Produces: `CellPool` sin `uncapped_wish`.

- [x] **Step 1 (ensayo):** poner el rig a `uncapped_wish = false` y ejecutar `cargo test -p viewer_render_wgpu --profile fast --offline --lib cells::`; clasificar cada fallo en (a) fixture, (b) test que depende de verdad del plan sin tope, (c) otro; tabla en el informe.
- [x] **Step 2 (punto de control):** algún fallo (b) o (c), o más de 20 de tipo (a) → parar e informar con la tabla.
- [x] **Step 3:** Quitar el campo, sus asignaciones y la rama `#[cfg(test)]` de `plan.rs`. Los tests de `data_bound.rs` que preparaban sin tope y lo activaban a mitad reescriben su preparación para llegar al mismo estado con el tope activo; cada uno conserva sus aserciones (comparar el diff de las líneas `assert`).
- [x] **Step 4:** Mismos comandos que la tarea 4, paso 5 → PASS con el mismo recuento.
- [x] **Step 5:** Probar que el tope se prueba: saltarse temporalmente el tope en `Ctx::depth` (`cells/pool/cache.rs`) → fallan tests de `data_bound.rs` con mensajes del tope; restaurar.
- [x] **Step 6:** «Convenciones» de `CONTRIBUTING.md`: el código de producción no lleva interruptores de comportamiento `#[cfg(test)]` (solo accesores de lectura); un fixture que necesita otro comportamiento cambia sus datos.
- [x] **Step 7:** Commit `test: drop the test-only uncapped pool plan`.

### Task 6: Close functional gaps found by the audit

**Files:**
- Test: `crates/viewer_convert/src/lib_tests/` (fichero existente de conversiones, o módulo nuevo hermano)
- Test: `crates/viewer_core/tests/lod_golden.rs`; `crates/viewer_render_wgpu/src/cells/node_cells_tests.rs:540`

- [x] **Step 1:** Test `default_options_build_a_multi_level_tree_above_the_leaf_limit`: 64 001 puntos sintéticos distintos con `ConvertOptions` de producción (sin `test_options`) → más de un nivel y ninguna hoja con más de 64 000 puntos. Si tarda más de 10 s con `--profile fast`, `#[ignore = "<comando>"]` y anotarlo.
- [x] **Step 2:** Averiguar por qué `waiting` y `waiting-commit` dan el mismo hash en los cuatro escenarios (`lod_golden.rs:34-98`). Si el commit no cambia la selección por diseño, comentarlo sobre la tabla; si el harness hashea lo mismo en ambos, corregirlo y regenerar solo esos hashes, explicándolo en el commit.
- [x] **Step 3:** Probar que las goldens muerden: invertir temporalmente un desempate de la prioridad LOD → falla al menos un golden; restaurar y anotar qué se alteró.
- [x] **Step 4:** `node_cells_tests.rs:540`: aserción sobre el valor devuelto en lugar de `is_ok()`.
- [x] **Step 5:** `cargo test -p viewer_convert -p viewer_core -p viewer_render_wgpu --profile fast --offline` → PASS.
- [x] **Step 6:** Commit `test: cover the production leaf limit and prove the LOD goldens can fail`.

### Task 7: GPU tests fail without an adapter and share a name token

**Files:**
- Modify: tests de `viewer_render_wgpu` que piden adaptador: `cells/render_tests.rs` y `cells/render_tests/*.rs` (`for_each_adapter`, 29 llamadas), `cells/pages_tests.rs:947-993`, `hzb.rs` (10 `else { return; }`), `headless.rs`, `frame_timer_tests.rs:103-113`, `camera.rs`
- Modify: `AGENTS.md:15`

**Interfaces:**
- Produces: token de nombre `adapter` en la ruta de todo test que pide adaptador; variable `REQUIRE_REAL_GPU=1` (sustituye a `CELL_POOL_REQUIRE_GPU` y `CELL_PAGES_REQUIRE_GPU`). La tarea 11 los documenta.

- [x] **Step 1:** Todo test que pide un adaptador, sea cual sea, **falla** si no hay ninguno (como `for_each_adapter` con `assert!(ran > 0)`); los `else { return; }` de `hzb.rs` y similares pasan a ese criterio.
- [x] **Step 2:** Los que solo valen con GPU real (`frame_timer_tests.rs`, la parte `real_ran` de `render_tests.rs:131-137` y de `pages_tests.rs:987-993`) siguen pasando con solo un adaptador software, imprimiendo `skipped`, salvo con `REQUIRE_REAL_GPU=1`, que los vuelve obligatorios.
- [x] **Step 3:** Renombrar los tests sin el token para que todos lleven `adapter` (muchos ya terminan en `_on_every_adapter`).
- [x] **Step 4:** Simular una máquina sin adaptadores y anotar cómo (p. ej. `VK_ICD_FILENAMES=/nonexistent` junto con desactivar GL/EGL; `render_tests.rs:100-104` usa `Backends::all()`, así que hay que comprobar que de verdad no queda ninguno con un test que liste adaptadores). Sin `--skip`: fallan exactamente los tests con el token. Con `-- --skip adapter`: PASS. Si no se consigue simular la ausencia, parar e informar: no se acepta el paso sin esa prueba.
- [x] **Step 5:** `AGENTS.md:15`: el gate sí ejecuta tests de GPU y exige un adaptador (software vale); no cubre presentación ni probes de navegador.
- [x] **Step 6:** `cargo test -p viewer_render_wgpu --profile fast --offline` (con la GPU de la máquina) → PASS; `REQUIRE_REAL_GPU=1` → PASS en la máquina del propietario (Radeon 880M).
- [x] **Step 7:** Commit `test: adapter tests fail without an adapter and are selectable by name`.

### Task 8: Move inline test modules out, with a ratchet

**Files:**
- Modify: `scripts/check_layout.py` (nuevo `check_inline_tests`) y su test en `scripts/tests/` si existe
- Modify: los cinco mayores con `mod tests {` en línea: `viewer_render_wgpu/src/camera.rs`, `viewer_render_wgpu/src/hzb.rs`, `viewer_convert_core/src/pipeline/hybrid/store.rs`, `viewer_convert/src/file_spool_store.rs`, `viewer_wasm/src/block_loading.rs`
- Create: sus hermanos `*_tests.rs`

- [x] **Step 1:** `check_inline_tests` cuenta los ficheros de `crates/` y `tools/` con `mod tests {` y falla si superan `MAX_INLINE_TEST_FILES` (el recuento tras esta tarea, con un comentario: solo baja).
- [x] **Step 2:** Partir los cinco ficheros por script: el bloque pasa a `x_tests.rs` con `#[cfg(test)] #[path = "x_tests.rs"] mod tests;`; el diff del bloque movido solo cambia la indentación.
- [x] **Step 3:** Si los hermanos `_tests.rs` cuentan contra `MAX_ALLOWED_PATHS` (`check_layout.py:31`), informar en lugar de subir el límite.
- [x] **Step 4:** `python3 scripts/check_layout.py` → OK; `cargo test --workspace --profile fast --offline` → mismo recuento que antes, PASS.
- [x] **Step 5:** Commit `refactor: move the largest inline test modules to sibling files; ratchet the rest`.

### Task 9: Consolidate integration tests and shared fixtures

**Files:**
- Modify: `crates/viewer_core/tests/lod*.rs` → un binario `tests/lod/` (`main.rs` + módulos); actualizar el comando de `lod_golden.rs:9`
- Modify: `crates/viewer_format/tests/*v8*.rs` → un binario `tests/v8/`
- Modify: `scripts/check_layout.py:35-44` (`ALLOWED_PATHS`: las rutas `common/…` cambian a `../common/…` desde `tests/v8/`)
- Modify: `crates/viewer_format/src/test_support.rs`, `crates/viewer_format/tests/common/v8_fixture.rs` (una copia)
- Modify: `crates/viewer_convert/src/paged_tests.rs:17`, `global_frame_tests.rs:26` y variantes de `write_las`

- [x] **Step 1:** Recuento de referencia de los tres crates, con features por defecto y con `--all-features` (hay tests bajo `#[cfg(feature)]`, p. ej. `reader_v8.rs:26`, `v8_codecs.rs:188`).
- [x] **Step 2:** Unir los cuatro `lod*.rs` y los seis `*v8*.rs` en un binario cada uno, sin cambiar nombres de test salvo el prefijo de módulo; editar `ALLOWED_PATHS` de forma explícita (sin entradas obsoletas).
- [x] **Step 3:** Una sola copia del fixture V8. Si se expone con una feature `test-support`, prohibido usar `required-features` en los binarios de test (el paso de features por defecto los saltaría en silencio); si hace falta una dev-dependency de sí mismo, añadir la arista a `ALLOWED_EDGES` y justificarla. Documentar qué divergencia había y cuál se conserva.
- [x] **Step 4:** Un único `write_las` parametrizado en `viewer_convert` para las variantes que solo cambian datos.
- [x] **Step 5:** Mismos recuentos que el paso 1; suite de los tres crates → PASS; `python3 scripts/check_layout.py` → OK.
- [x] **Step 6:** Commit `refactor: one binary per integration area and one copy of each fixture`.

### Task 10: Separate the web-host test kinds

**Files:**
- Move: `examples/web-host/tests/spike-cube-pool-synthetic.mjs` → `examples/web-host/probes/`
- Move: los 12 `examples/web-host/tests/*.browser.mjs` y sus `.html` → `examples/web-host/tests/browser/`
- Modify: `scripts/check.sh:66-67`, `examples/web-host/README.md`, `examples/web-host/PROBES.md`, `examples/web-host/probes/probe-surface-memory.mjs:78`, imports relativos (`../../../pkg/viewer_wasm.js`, `new URL("../sample-small.oct", import.meta.url)`, `../support/`) y enlaces de `docs/records/` (excepción de enlaces rotos)

- [x] **Step 1:** Listar con `grep -rn` todas las referencias a cada fichero que se mueve (incluido `docs/records/`) y moverlos con `git mv`; ajustar imports, URLs relativas, rutas fijas y enlaces.
- [x] **Step 2:** `node --test examples/web-host/tests/*.test.mjs` sigue encontrando los mismos 20 ficheros y 270 tests; ningún `.browser.mjs` queda en `tests/`.
- [x] **Step 3:** Verificar con Playwright, sirviendo el repo como lo describe `PROBES.md`, que cada probe movida carga sin errores de import ni `fetch` 404 en consola (no basta `node --check`, que no resuelve imports).
- [x] **Step 4:** Tabla en `PROBES.md` de las probes de `tests/browser/`: fichero, qué comprueba y cómo se ejecuta.
- [x] **Step 5:** `python3 scripts/check_docs_links.py` → OK.
- [x] **Step 6:** Commit `refactor: separate web-host browser probes and spikes from the node tests`.

### Task 11: Document the test tiers

**Files:**
- Modify: `CONTRIBUTING.md` (nueva sección «Tests»), `examples/web-host/README.md:107`, `:462`

- [x] **Step 1:** Sección «Tests» de `CONTRIBUTING.md`, con una tabla de niveles: comando, alcance, duración típica (de la auditoría o medida) y requisitos. Niveles: edición (`cargo test -p <crate> --lib --profile fast --offline <filtro>`), integración por crate, gate completo (`scripts/check.sh`), Node, Python, replay de fuzz, GPU (token `adapter`, `REQUIRE_REAL_GPU`), ignorados por grupo (datos reales, bench, diagnóstico, #114), probes de navegador. Las variables de exclusión aparecen solo aquí; «Checks» y `AGENTS.md` enlazan a esta sección.
- [x] **Step 2:** Los comandos repetidos del README del host enlazan a la sección nueva.
- [x] **Step 3:** `python3 scripts/check_docs_links.py` y `python3 scripts/check_docs_index.py` → OK; después `scripts/check.sh` completo en segundo plano → `all N steps passed`.
- [x] **Step 4:** Commit `docs: document the test tiers`.

## Criterios de parada

- La tarea 4 rompe algún test de `driver_tests` o de `viewer_wasm` → parar y replanificar la identidad de página.
- Intercambiar una entrada de página deja de hacer fallar `FakeGpu` → revertir la tarea 4.
- El gate crece más de 3 min tras la tarea 2 → reducir el replay.
- Un paso «probar que falla» falla por otra razón → rechazar la tarea.

## Al terminar

Cambiar la línea `Estado:` a `completado`, mover el plan a `docs/records/archive/` con sus enlaces entrantes
corregidos y cerrar o actualizar las issues que existan para estos hallazgos.
