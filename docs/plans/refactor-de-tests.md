# Refactorización de la suite de tests

Estado: pendiente · 28-11-2026 · rama `refactor/tests`; espera el pre-mortem y la revisión del propietario; ninguna tarea hecha

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** que la suite pruebe lo que se publica, que ningún paso o test pase sin ejecutarse y que la organización
permita un ciclo rápido, según la [auditoría del 28-11-2026](../records/benchmarks/AUDITORIA_TESTS_28-11-2026.md).

**Architecture:** primero el gate (`scripts/check.sh`) deja de dar verdes falsos; después se cierran huecos de
cobertura (fuzz, contrato de stats, tope del pool, hojas de producción); por último se reorganizan ficheros y se
documentan los niveles. Cada tarea es un commit independiente en `refactor/tests`.

**Tech Stack:** Rust nightly (`rust-toolchain.toml`), `cargo test --profile fast`, Node `node --test`, Python
`unittest`, bash.

**Spec:** [registro de la auditoría](../records/benchmarks/AUDITORIA_TESTS_28-11-2026.md) (hallazgos con
`fichero:línea` en la revisión `3c8a654`).

## Decisiones del propietario (28-11-2026)

| Pregunta | Decisión | Tarea |
| --- | --- | --- |
| ¿Es el plan sin tope (`uncapped_wish`) un modo del producto? | No: es un atajo de fixtures. Los fixtures colocan las páginas donde están los datos y el campo desaparece | 4 |
| ¿Puede contar como aprobada una paridad de bindings omitida? | No: falla salvo `CHECK_WASM_BINDINGS=0` explícito | 1 |
| ¿Debe el gate exigir un adaptador GPU? | Sí (vale uno software); los tests de GPU se agrupan para poder seleccionarlos por nombre | 9 |

Criterio derivado de la segunda decisión, que se aplica igual a los datos reales (tarea 1): un recurso ausente
hace fallar, salvo una variable de exclusión explícita que el resumen de `check.sh` muestra como `skip`.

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
- `docs/records/` es inmutable.

## Review Focus

1. Un worktree sin `target/render-data`: la suite debe fallar diciendo qué falta y cómo excluirlo, no pasar (tarea 1).
2. Una CLI `wasm-bindgen` ausente o de otra versión: `check.sh` falla con un mensaje que nombra `CHECK_WASM_BINDINGS=0` (tarea 1).
3. Una clave de stats añadida en Rust sin actualizar el JSON: un test nativo falla (tarea 3).
4. Fixtures del pool cambiados de modo que los tests del tope ya no lo distinguen: los tests de `data_bound.rs` deben fallar si se desactiva el tope (tarea 4).
5. Una entrada del corpus que hace entrar en pánico a un lector: el replay falla nombrando el fichero (tarea 2).

---

### Task 1: The gate never passes silently

**Files:**
- Modify: `crates/viewer_wasm/src/lod_dataset/cells_stream_tests.rs:1461-1480` (`real_path`)
- Modify: `crates/viewer_wasm/src/lod_dataset/cells_tests.rs:25` (`render_data_dir`) y los textos `#[ignore = "…R3_REQUIRE_REAL_DATA=1…"]`
- Modify: `scripts/check.sh:50-64`
- Modify: `CONTRIBUTING.md` («Checks»), `AGENTS.md` («Comprobar»)

**Interfaces:**
- Produces: variable `R3_SKIP_REAL_DATA=1` (sustituye a `R3_REQUIRE_REAL_DATA`); las tareas 5 y 9 la documentan.

- [ ] **Step 1:** Hacer que `real_path` falle si falta el fichero: `panic!` con la ruta y el texto «set RENDER_DATA_DIR or R3_SKIP_REAL_DATA=1», salvo con `R3_SKIP_REAL_DATA=1`, que conserva el `SKIP` actual. Retirar `R3_REQUIRE_REAL_DATA` de código, razones de `#[ignore]` y docs (`grep -rn R3_REQUIRE_REAL_DATA`).
- [ ] **Step 2:** Comprobar que falla sin datos: `RENDER_DATA_DIR=/nonexistent cargo test -p viewer_wasm --profile fast --offline --lib` → FAIL en `real_regraft_belvedere`, `real_streaming_ladder_belvedere`, `real_pages_with_drawn_nodes_are_not_evicted` y cualquier otro test no ignorado que llegue a `real_path`; anotar la lista en el informe.
- [ ] **Step 3:** Comprobar la exclusión: `RENDER_DATA_DIR=/nonexistent R3_SKIP_REAL_DATA=1 cargo test -p viewer_wasm --profile fast --offline --lib` → PASS.
- [ ] **Step 4:** Buscar en todo el workspace otros tests no ignorados que vuelvan en verde cuando falta un recurso (`grep -rn -i -E 'skip(ped)?:' --include=*.rs`, p. ej. `tools/laz_chunk_probe/tests/chunk_ranges.rs:140`, `viewer_wasm/src/lod_dataset/cells_tests.rs:23`) y aplicarles el mismo criterio con la misma variable, o justificar en el informe por qué no aplica.
- [ ] **Step 5:** En `check.sh`, una CLI `wasm-bindgen` ausente o de otra versión ya no añade un `skip`: imprime la versión encontrada, la esperada y «CHECK_WASM_BINDINGS=0 skips this step» y sale con código distinto de cero. Con `R3_SKIP_REAL_DATA=1` exportada, el resumen añade `skip real-data tests (R3_SKIP_REAL_DATA=1)`.
- [ ] **Step 6:** Verificar los tres casos de bindings sin ejecutar la suite entera: con `PATH` sin `wasm-bindgen` el script falla en ese paso (ejecutar una copia temporal del bloque o comentar los pasos anteriores en la copia); con `CHECK_WASM_BINDINGS=0` lo salta; con la versión correcta lo ejecuta.
- [ ] **Step 7:** Actualizar «Checks» de `CONTRIBUTING.md` y «Comprobar» de `AGENTS.md`: las dos variables de exclusión, qué hacen y que sin ellas el recurso ausente hace fallar.
- [ ] **Step 8:** `cargo test -p viewer_wasm --profile fast --offline --lib` (con datos) → PASS; `bash -n scripts/check.sh`; `python3 scripts/check_docs_links.py`.
- [ ] **Step 9:** Commit `test: fail instead of passing when real data or wasm-bindgen is missing`.

### Task 2: Replay the fuzz corpus as a regression test

**Files:**
- Create: `fuzz/src/lib.rs` (cuerpos de los tres objetivos)
- Modify: `fuzz/fuzz_targets/fuzz_format_reader.rs`, `fuzz_paged_reader.rs`, `fuzz_las_preflight.rs` (cada uno llama a la lib)
- Create: `fuzz/tests/corpus_replay.rs`
- Modify: `fuzz/Cargo.toml` (`[lib]` si hace falta), `scripts/check.sh:74-82`, `fuzz/README.md`

**Interfaces:**
- Produces: `pub fn format_reader(data: &[u8])`, `pub fn paged_reader(data: &[u8])`, `pub fn las_preflight(data: &[u8])` en `octree_viewer_fuzz`.

- [ ] **Step 1:** Mover sin cambios el cuerpo de cada `fuzz_target!` a su función de la lib; los objetivos quedan en `fuzz_target!(|data: &[u8]| octree_viewer_fuzz::format_reader(data));`. `cargo check --manifest-path fuzz/Cargo.toml --offline` → OK.
- [ ] **Step 2:** Escribir `corpus_replay.rs` con un test por objetivo (`format_reader_corpus_never_panics`, `paged_reader_corpus_never_panics`, `las_preflight_corpus_never_panics`): recorre `fuzz/corpus/<objetivo>/` en orden de nombre, imprime el fichero antes de procesarlo (para que un pánico lo identifique) y afirma que el directorio tiene al menos 1 fichero.
- [ ] **Step 3:** Probar que puede fallar: añadir temporalmente un `panic!` en `format_reader` para entradas que empiecen por los 4 primeros bytes de un fichero del corpus → FAIL nombrando ese fichero; quitarlo.
- [ ] **Step 4:** `cargo test --manifest-path fuzz/Cargo.toml --offline --tests` → PASS; medir el tiempo. Si pasa de 120 s, usar `--release` en el paso del gate y anotar las dos cifras.
- [ ] **Step 5:** Añadir el paso `fuzz corpus replay` en `check.sh`, dentro del bloque de `FUZZ_CHECK`; en `fuzz/README.md`, que el corpus es una regresión del gate y que bajo `cfg(fuzzing)` el CRC no se comprueba pero en el replay sí (la mayoría de entradas se rechazan pronto; el replay protege de pánicos, no explora).
- [ ] **Step 6:** Commit `test: replay the fuzz corpus in the gate`.

### Task 3: One source for the cell stats keys

**Files:**
- Create: `crates/viewer_wasm/cell-stats-keys.json` (array de `{ "key": string, "type": "number" | "boolean" | "string" }`)
- Create or modify: un módulo nativo (no limitado a wasm32) de `viewer_wasm` con `cell_stats_entries`, más su hermano `_tests.rs`
- Modify: `crates/viewer_wasm/src/bindings/cells.rs:101-215` (`add_cells_stats`)
- Modify: `examples/web-host/tests/cells-protocol.test.mjs:35-40`, `examples/web-host/probes/probe-cells-smoke.mjs:89`

**Interfaces:**
- Produces: `pub(crate) enum StatValue { Number(f64), Bool(bool), Text(String) }` y `pub(crate) fn cell_stats_entries(…) -> Vec<(&'static str, StatValue)>` con los mismos argumentos que hoy usa `add_cells_stats`; `add_cells_stats` solo convierte cada entrada a `JsValue`.

- [ ] **Step 1:** Test nativo `cell_stats_keys_match_the_shared_json`: llama a `cell_stats_entries` con stats por defecto y compara el conjunto de `(clave, tipo)` con el JSON (`include_str!`), ordenados, con un mensaje que lista las claves sobrantes y las que faltan.
- [ ] **Step 2:** Ejecutarlo → FAIL (la función no existe).
- [ ] **Step 3:** Implementar `cell_stats_entries` y reescribir `add_cells_stats` sobre ella, sin cambiar claves, tipos ni orden de inserción; generar el JSON con todas las claves que hoy emite `add_cells_stats` (comprobar contra el código; `REAL_CELL_STATS_KEYS` del test JS tiene 19 y puede estar incompleta).
- [ ] **Step 4:** `cargo test -p viewer_wasm --profile fast --offline --lib cell_stats` → PASS; `cargo clippy -p viewer_wasm --target wasm32-unknown-unknown --offline -- -D warnings` → OK.
- [ ] **Step 5:** El test Node y la probe leen las claves del JSON (`fs.readFileSync` con ruta relativa a `import.meta.url`) en lugar de la lista copiada; `node --test examples/web-host/tests/cells-protocol.test.mjs` → PASS. Probar que el contrato muerde: quitar una clave del JSON → fallan el test Rust y el Node; restaurarla.
- [ ] **Step 6:** Commit `test: share the cell stats key contract between Rust and the web host`.

### Task 4: Pool tests exercise the shipped data-bound cap

**Files:**
- Modify: `crates/viewer_render_wgpu/src/cells/pool.rs:602-608`, `:706`; `cells/pool/plan.rs:134-142`
- Modify: `crates/viewer_render_wgpu/src/cells/pool/tests.rs:50-60` (rig y niveles falsos) y los ficheros de `cells/pool/tests/` que fallen
- Modify: `CONTRIBUTING.md` («Convenciones»)

**Interfaces:**
- Consumes: nada de otras tareas. Produces: `CellPool` sin el campo `uncapped_wish`.

- [ ] **Step 1 (ensayo):** Cambiar solo `pool.uncapped_wish = true` por `false` en el rig y ejecutar `cargo test -p viewer_render_wgpu --profile fast --offline --lib cells::pool`; clasificar cada fallo en (a) fixture con páginas en la esquina de la rejilla, (b) test que depende de verdad del plan sin tope, (c) otro. Escribir la tabla en el informe.
- [ ] **Step 2 (punto de control):** Si hay algún fallo de tipo (b) o (c), o más de 40 de tipo (a) que no se arreglen cambiando el generador común de niveles falsos, parar e informar con la tabla (`BLOCKED — checkpoint`).
- [ ] **Step 3:** Hacer que el generador de niveles falsos coloque las cajas de página donde están los datos del nodo, de modo que el tope por datos sea correcto; quitar el campo, las asignaciones en tests y la rama `#[cfg(test)]` de `plan.rs` (queda `capped: true` o se elimina si siempre es cierto).
- [ ] **Step 4:** `cargo test -p viewer_render_wgpu --profile fast --offline --lib cells::pool` → PASS con el mismo número de tests que antes (comparar con `-- --list`).
- [ ] **Step 5:** Probar que los tests del tope muerden: forzar temporalmente `capped: false` en `plan.rs` → fallan tests de `cells/pool/tests/data_bound.rs`; restaurar.
- [ ] **Step 6:** Añadir a «Convenciones» de `CONTRIBUTING.md`: el código de producción no lleva interruptores de comportamiento `#[cfg(test)]` (solo accesores de lectura); un fixture que necesita otro comportamiento cambia sus datos.
- [ ] **Step 7:** Commit `test: drop the test-only uncapped pool plan; fixtures place pages at their data`.

### Task 5: Close functional gaps found by the audit

**Files:**
- Test: `crates/viewer_convert/src/lib_tests/` (fichero existente que agrupe conversiones; nuevo módulo si no encaja)
- Test: `crates/viewer_core/tests/lod_golden.rs`
- Test: `crates/viewer_render_wgpu/src/cells/node_cells_tests.rs:540`

- [ ] **Step 1:** Test `default_options_build_a_multi_level_tree_above_the_leaf_limit`: convierte 64 001 puntos sintéticos distintos con `ConvertOptions` de producción (sin `test_options`) y afirma más de un nivel y que cada hoja tiene como mucho 64 000 puntos. Si tarda más de 10 s con `--profile fast`, marcarlo `#[ignore = "…"]` con el comando en la razón.
- [ ] **Step 2:** Goldens de LOD: averiguar por qué `waiting` y `waiting-commit` dan el mismo hash en los cuatro escenarios (`lod_golden.rs:34-98`). Si el paso de commit no cambia la selección por diseño, documentarlo en un comentario sobre la tabla; si es un defecto del harness (ambos hashean lo mismo), corregirlo y regenerar solo esos hashes, explicándolo en el commit.
- [ ] **Step 3:** Probar que las goldens muerden: alterar temporalmente el orden de prioridad en la selección LOD (p. ej. invertir un desempate) → al menos un golden falla; restaurar y anotar qué se alteró.
- [ ] **Step 4:** `node_cells_tests.rs:540`: sustituir `assert!(x.is_ok())` por una aserción sobre el valor devuelto.
- [ ] **Step 5:** `cargo test -p viewer_convert -p viewer_core -p viewer_render_wgpu --profile fast --offline` → PASS.
- [ ] **Step 6:** Commit `test: cover the production leaf limit and prove the LOD goldens can fail`.

### Task 6: Move inline test modules out, with a ratchet

**Files:**
- Modify: `scripts/check_layout.py` (nuevo `check_inline_tests`), `scripts/tests/` (su test, si existe uno para `check_layout`)
- Modify: los cinco mayores con `mod tests {` en línea: `viewer_render_wgpu/src/camera.rs`, `viewer_render_wgpu/src/hzb.rs`, `viewer_convert_core/src/pipeline/hybrid/store.rs`, `viewer_convert/src/file_spool_store.rs`, `viewer_wasm/src/block_loading.rs`
- Create: sus hermanos `*_tests.rs`

- [ ] **Step 1:** `check_inline_tests`: cuenta los ficheros de `crates/` y `tools/` con `mod tests {` y falla si superan `MAX_INLINE_TEST_MODULES`, una constante con el recuento tras esta tarea y un comentario que dice que solo baja.
- [ ] **Step 2:** Partir los cinco ficheros por script: el bloque `mod tests { … }` pasa a `x_tests.rs` con `#[cfg(test)] #[path = "x_tests.rs"] mod tests;`; comprobar que las líneas movidas coinciden (diff del bloque antes y después, sin cambios salvo la indentación).
- [ ] **Step 3:** Si `check_layout.py` limita los `#[path]` permitidos (`MAX_ALLOWED_PATHS`), confirmar que los hermanos `_tests.rs` no cuentan; si cuentan, informar en lugar de subir el límite.
- [ ] **Step 4:** `python3 scripts/check_layout.py` → OK; `cargo test --workspace --profile fast --offline` → PASS con el mismo número de tests que antes.
- [ ] **Step 5:** Commit `refactor: move the largest inline test modules to sibling files; ratchet the rest`.

### Task 7: Separate the web-host test kinds

**Files:**
- Move: `examples/web-host/tests/spike-cube-pool-synthetic.mjs` → `examples/web-host/probes/`
- Move: los 12 `examples/web-host/tests/*.browser.mjs` y sus `.html` → `examples/web-host/tests/browser/`
- Modify: `scripts/check.sh:66-67`, `examples/web-host/README.md`, `examples/web-host/PROBES.md`, todo enlace o import que apunte a las rutas movidas

- [ ] **Step 1:** Listar referencias a cada fichero que se mueve (`grep -rn` del nombre en todo el repo salvo `target/` y `docs/records/`) y moverlos con `git mv`; ajustar imports relativos (`../support/`).
- [ ] **Step 2:** Comprobar que `node --test examples/web-host/tests/*.test.mjs` sigue encontrando los mismos 20 ficheros (269 tests) y que ningún `.browser.mjs` queda en `tests/`.
- [ ] **Step 3:** Añadir a `PROBES.md` una tabla de las probes de `tests/browser/`: fichero, qué comprueba y cómo se ejecuta.
- [ ] **Step 4:** `python3 scripts/check_docs_links.py`; ejecutar una probe movida con `node --check` para validar la sintaxis de sus imports.
- [ ] **Step 5:** Commit `refactor: separate web-host browser probes and spikes from the node tests`.

### Task 8: Consolidate integration tests and shared fixtures

**Files:**
- Modify: `crates/viewer_core/tests/lod*.rs` → `crates/viewer_core/tests/lod/` (un binario: `main.rs` + módulos)
- Modify: `crates/viewer_format/tests/*v8*.rs` → un binario `tests/v8/` con módulos
- Modify: `crates/viewer_format/src/test_support.rs`, `crates/viewer_format/tests/common/v8_fixture.rs` (una sola copia)
- Modify: `crates/viewer_convert/src/paged_tests.rs:17`, `global_frame_tests.rs:26` y variantes de `write_las` → un único constructor en `crates/viewer_convert/src/test_options.rs` o un hermano de test

- [ ] **Step 1:** Recuento de referencia: `cargo test -p viewer_core -p viewer_format -p viewer_convert --profile fast --offline -- --list | grep -c ': test$'`.
- [ ] **Step 2:** Unir los cuatro `lod*.rs` y los seis `*v8*.rs` en un binario cada uno, sin cambiar nombres de test salvo el prefijo de módulo; `scripts/check_layout.py` y su allowlist de `mod.rs` deciden si se usa `main.rs` + `x.rs`.
- [ ] **Step 3:** Dejar una sola copia del fixture V8: la de `src/test_support.rs` expuesta a los tests de integración con una feature `test-support` (patrón ya usado en `viewer_render_wgpu`), o la inversa si es más simple; documentar qué divergencia había y cuál se conserva.
- [ ] **Step 4:** Un único `write_las` parametrizado en `viewer_convert` para las seis variantes que solo cambian datos; las que cambian formato o cabecera se quedan si unirlas complica el constructor.
- [ ] **Step 5:** Mismo recuento que el paso 1 → igual; suite de los tres crates → PASS.
- [ ] **Step 6:** Commit `refactor: one binary per integration area and one copy of each fixture`.

### Task 9: Group GPU tests and document the test tiers

**Files:**
- Modify: tests de `viewer_render_wgpu` que piden adaptador (`cells/render_tests*.rs`, `cells/pages_tests.rs:947`, `hzb.rs`, `headless.rs`, `frame_timer_tests.rs`, `camera.rs`)
- Modify: `CONTRIBUTING.md` (nueva sección «Tests»), `AGENTS.md:15`, `examples/web-host/README.md:107`, `:462`

- [ ] **Step 1:** Elegir un token que todo test que pide adaptador lleve en su ruta (`adapter`, el sufijo `_on_every_adapter` que ya usan muchos) y renombrar los que no lo lleven.
- [ ] **Step 2:** Probarlo en una máquina sin adaptador simulado (anotar cómo: variable de wgpu, `VK_ICD_FILENAMES` vacío u otro método): `cargo test -p viewer_render_wgpu --profile fast --offline --lib -- --skip adapter` → PASS y sin el `--skip` → FAIL solo en tests con el token.
- [ ] **Step 3:** Sección «Tests» de `CONTRIBUTING.md`, con una tabla de niveles: comando, alcance, duración típica (de la auditoría) y requisitos. Niveles: edición (`cargo test -p <crate> --lib --profile fast --offline <filtro>`), integración por crate, gate completo (`scripts/check.sh`), Node, Python, replay de fuzz, GPU (token y adaptador software), ignorados por grupo (datos reales, bench, diagnóstico, #114), probes de navegador. Una fila por nivel; las variables de exclusión de la tarea 1 en un único sitio.
- [ ] **Step 4:** Corregir `AGENTS.md:15` (el gate sí ejecuta tests de GPU y exige un adaptador; no cubre presentación ni probes de navegador) ; los comandos repetidos del README del host enlazan a la sección nueva.
- [ ] **Step 5:** `python3 scripts/check_docs_links.py`, `python3 scripts/check_docs_index.py` → OK; después `scripts/check.sh` completo en segundo plano → `all N steps passed`.
- [ ] **Step 6:** Commit `docs: document the test tiers and group adapter tests by name`.

## Al terminar

Cambiar la línea `Estado:` a `completado`, mover el plan a `docs/records/archive/` con sus enlaces entrantes
corregidos y cerrar o actualizar las issues que existan para estos hallazgos.
