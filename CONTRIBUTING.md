# Contribuir

## Toolchain

Rust **nightly obligatorio** (decisión del propietario, 28-10-2026), fijado en
`rust-toolchain.toml` como `nightly-2026-10-28` con `rustfmt`, `clippy` y el target
`wasm32-unknown-unknown`. rustup lo descarga en la primera ejecución (CI necesita rustup ≥ 1.28).
Subir la fecha es una decisión deliberada, no automática. Aún no se usa `#![feature]`: las
características inestables se adoptan solo con evidencia de benchmark.

## Checks

```sh
scripts/check.sh
```

Es el único punto de entrada (el resumen final lista cada paso con `ok` o `skip`; los pasos que dependen de Belvedere o del fuzz se omiten sin ellos): tests y clippy con features por defecto y con
`--all-features`, clippy `wasm32`, el núcleo `viewer_convert_core` para wasm32 (`cargo check`, clippy y `cargo tree` sin `laz-parallel`/`rayon`/`ctrlc`; alias `cargo check-core-web`), paridad wasm32/nativo bajo Node de bloques (`format parity wasm32`, y `format parity real blocks` si existe Belvedere) y de la conversión completa (`convert parity wasm32`, `tools/convert_parity`), `cargo doc` con `-D warnings`, `fmt`, tests Node, tres suites
Python, comprobación de enlaces (`scripts/check_docs_links.py`, excepciones en
`scripts/docs-links-allowlist.txt`), índices y líneas `Estado:` de ADR y planes (`scripts/check_docs_index.py`), organización del código (`scripts/check_layout.py`), literales de versión (`scripts/check_version_literals.sh`) y
`git diff --check HEAD`. Por defecto usa `--offline`; `CHECK_LOCKED=1` usa `--locked`.

**Sin CI** (decisión del propietario, 15-11-2026): es un proyecto personal y los checks se ejecutan
solo en local. No se añaden workflows de GitHub Actions; Actions solo ejecuta el despliegue gestionado de
GitHub Pages de la demo (acciones de GitHub, gratis en un repositorio público; [ADR 0045](docs/adr/0045-demo-experimental-publica-antes-de-la-1-0.md)).

Los recursos ausentes y sus variables de exclusión están en [Tests](#tests).

No cubre: GPU real (el gate solo exige un adaptador, también software), probes de navegador
([PROBES.md](examples/web-host/PROBES.md)) ni presentación visual. Para cambios en el host web, comprobar además con
Playwright los flujos afectados, consola y escritorio/móvil. Readback nativo no es evidencia de
presentación en todos los navegadores. Borrar de `target/` conversiones y temporales que ya no
hagan falta; conservar informes y muestras que documenten resultados.

### Fuzzing (opcional)

Objetivos `cargo-fuzz` para el lector de formato y el preflight LAS/LAZ; no se ejecutan en
`scripts/check.sh` ni en CI, pero `check.sh` sí comprueba que el crate compila, está formateado
y reproduce sus semillas ([Tests](#tests)). Uso y gestión de crashes: [fuzz/README.md](fuzz/README.md).

## Tests

Cada nivel responde a una pregunta distinta; durante una edición se ejecuta solo el más estrecho que la cubre
y `scripts/check.sh` cierra antes de un push. Los comandos usan `--profile fast` (hereda de `dev`, sin información de depuración); las duraciones de la auditoría se midieron con el perfil `dev` completo (debug) y features por defecto
(28-11-2026, esta máquina; [auditoría](docs/records/benchmarks/AUDITORIA_TESTS_28-11-2026.md)): sirven de orden de magnitud, no se trasladan.

| Nivel | Comando | Alcance | Duración | Requisitos |
| --- | --- | --- | --- | --- |
| Edición | `cargo test -p <crate> --lib --profile fast --offline <filtro>` | Tests unitarios de un crate, filtrados por nombre | segundos (los crates grandes: `viewer_wasm` lib 169 s, `viewer_render_wgpu` lib 100 s, `viewer_convert` lib 76 s, sin filtro) | Adaptador GPU para los tests con `adapter` en su ruta |
| Integración por crate | `cargo test -p <crate> --test <binario> --profile fast --offline` | Un binario de `crates/<crate>/tests/` por área (`viewer_format`, `viewer_core`; los demás crates solo tienen tests unitarios en `src/`) | segundos a minutos | Datos de prueba según el binario, ver la tabla de exclusiones |
| Workspace | `cargo test --workspace --offline` | Todo lo anterior | 6 min 58 s | Los de arriba |
| Gate completo | `scripts/check.sh` | Tests y clippy (nativo, `--all-features`, wasm32), paridades wasm32/nativo, docs, enlaces, índices, layout | minutos: ejecutar en segundo plano | Toolchain wasm32, `wasm-bindgen` CLI, Node, Python 3, adaptador GPU; los pasos de fuzz exigen nightly y toolchain C++ (o `FUZZ_CHECK=0`) |
| Pool de bloques | `node tools/convert_parity/run-pool.mjs` (paso `convert parity pool` de `check.sh`, tras `convert parity bindings`) | El pool de workers de bloques (`runBlockPool` con `worker_threads`) sobre `data/samples/`: N = 1, 2 y 4 dan los SHA-256 de `native_convert`; un worker que falla o una cancelación rechazan sin dejar ficheros. Con `--input FICHERO --block-workers N` imprime una línea JSON de medición | ≈9 s el 03-12-2026 en el equipo del propietario | `target/convert_parity/pkg` y `native_convert` (los construye `convert parity bindings`); `CHECK_WASM_BINDINGS=0` lo omite |
| Node | `node --test examples/web-host/tests/*.test.mjs` | Host web: protocolo, workers, métricas, conversor | 7 s | Node |
| Python | `python3 -m unittest discover -s <carpeta> -p 'test_*.py'` con `examples/web-host/tests`, `crates/viewer_convert/benchmarks` y `scripts/tests` | Empaquetado local, agregación de benchmarks, scripts del repositorio | segundos | Python 3 |
| Replay de fuzz | `cargo test --manifest-path fuzz/Cargo.toml --offline --release --tests` | Semillas versionadas y `fuzz/regressions/` contra los objetivos ([fuzz/README.md](fuzz/README.md)) | ver `check.sh` | Toolchain C++ para `libfuzzer-sys` |
| GPU | `cargo test --workspace --offline -- --skip adapter` excluye el grupo; sin `--skip`, se ejecuta | Tests que crean un dispositivo `wgpu`: llevan `adapter` en su ruta y fallan sin adaptador (vale uno software, p. ej. llvmpipe). Los tests de `hzb` necesitan un adaptador software | dentro del workspace | `REQUIRE_REAL_GPU=1` hace obligatorios los tests que solo valen con GPU real; sin ella imprimen `skipped` y pasan en un adaptador software |
| Probes de navegador | Por probe, en [PROBES.md](examples/web-host/PROBES.md) | Flujos y GPU en navegador real | manual | Chrome o Firefox con WebGPU, bindings recientes |

### Tests ignorados

`#[ignore]` marca tests que el gate no ejecuta; el motivo está en el atributo (`grep -rn '#\[ignore' crates tools`). El motivo dice qué necesita el test (datos, medición, un arreglo pendiente). Comando genérico: `cargo test -p <crate> --profile fast --offline -- --ignored <nombre>`, más la variable de entorno que nombre el motivo o la tabla de [Datos de prueba](#datos-de-prueba); algunos motivos añaden el comando o `--profile perf`.

| Grupo | Dónde | Cómo ejecutarlo |
| --- | --- | --- |
| Datos reales | `viewer_wasm` (`real_*`), `viewer_format`, `viewer_convert`, `laz_chunk_probe` | Con `--profile perf` o `fast` según el motivo del test; necesitan los datasets de [Datos de prueba](#datos-de-prueba) |
| Bench | `viewer_wasm` (`cells_stream_tests/bench.rs`), `viewer_format`, `viewer_core` (`lod/golden.rs`) | `-- --ignored --nocapture`; mediciones para su revisión y perfil, no para el gate |
| Diagnóstico | `viewer_wasm` (`cells_stream_tests/diagnostics.rs`), `viewer_render_wgpu` (`camera/t4_diagnosis.rs`) | `-- --ignored --nocapture`; imprimen, no afirman |
| Issue #114 | `viewer_convert` (`lib_tests/conversion.rs`, `planner.rs`, `workers.rs`, `spool_lifecycle.rs`), `viewer_convert_core` (`range_tests.rs`) | `-- --ignored`; fallan hasta que se arregle #114 (puntos coincidentes en el índice V8 paginado) |

### Datos de prueba

Un recurso ausente hace fallar, salvo una variable de exclusión explícita por recurso que el resumen de `check.sh` muestra como `skip`:

| Variable | Recurso | Efecto |
| --- | --- | --- |
| `R3_SKIP_REAL_DATA=1` | Datos de render (`RENDER_DATA_DIR`, por defecto `target/render-data`) | Los tests de datos reales de `viewer_wasm` imprimen `SKIP` y pasan; sin la variable, un fichero ausente los hace fallar |
| `CHECK_WASM_BINDINGS=0` | CLI `wasm-bindgen`, que debe coincidir con la versión de `Cargo.lock` (ausente o distinta falla y el mensaje da ambas) | Omite `convert parity bindings` y `convert parity pool` |
| `CHECK_REAL_BLOCKS=0` | LAZ de Belvedere (`FORMAT_PARITY_REAL_INPUT`, por defecto `data/datasets/belv_2009_digital-aerial_pcd_copc.laz`; solo cambia la ruta, si falta falla) | Omite `format parity real blocks` |
| `SKIP_AUTZEN_DATA=1` | Ficheros Autzen de `las-0.11.2` en el registro de cargo | Omite los casos Autzen de `laz_chunk_probe` y de `convert_parity/run.mjs`; el resumen muestra `skip autzen data` |
| `FUZZ_CHECK=0` | Toolchain del fuzz (nightly y C++) | Omite `fuzz fmt`, `fuzz check` y `fuzz corpus replay` |

Los tests `#[ignore]` leen además estas variables de entorno (no afectan al gate): `BELVEDERE_OCT` (`camera/t4_diagnosis.rs`), `LAS_REAL_FILES` (`lib_tests/conversion.rs`), `TWIN_POSES` y `TWIN_LATTICE_PX` (`cells_stream_tests/diagnostics.rs`), `P4_DUMP` (`cells_stream_tests/colour.rs`), `VIEWER_ATTRIBUTE_PROFILE_PATH` y `VIEWER_ATTRIBUTE_PROFILE_BLOCKS` (`attribute_codec_tests.rs`), `GOLDEN_DUMP` (`viewer_core` `lod/golden.rs`).

`CHECK_ONLY=bindings` o `CHECK_ONLY=real-blocks` con `scripts/check.sh` ejecuta solo esa decisión; cualquier otro valor falla con `unknown CHECK_ONLY value`.

## Features Cargo

Apagadas por defecto; lista y alcance en el [inventario](docs/reference/inventory.md#componentes-y-puntos-de-entrada).

## Compilar WASM

Detalle, API y probes: [host web](examples/web-host/README.md).

```sh
scripts/build-wasm-bindings.sh   # cargo + wasm-bindgen (versión de Cargo.lock) en pkg/
```

Paquete local para `file://`:

```sh
cargo build --release --offline -p viewer_wasm --target wasm32-unknown-unknown
wasm-bindgen --target web --out-dir pkg target/wasm32-unknown-unknown/release/viewer_wasm.wasm
python3 examples/web-host/package-local.py
```

`pkg/` y el HTML/ZIP exportado son artefactos: regenerar tras cambios.

## Convenciones

Fuente única de las reglas.

- Commits: [Conventional Commits](https://www.conventionalcommits.org/) (`docs:`, `build:`, `fix:`…).
- **Solo V8**: V8 es el único formato que se lee y se escribe ([referencia](docs/reference/format/FORMAT_V8.md),
  [plan de congelado](docs/records/archive/formato-v8-congelado.md)); los formatos anteriores dan el error «retirado, reconvierte».
  Un cambio de bytes de V8 necesita un ADR y el visto bueno del propietario.
- **Literales de versión**: `FormatVersion::V<n>` solo vive en `viewer_format`; el resto usa su
  API de capacidades (`DEFAULT_OUTPUT`, `WRITABLE`, `supports_block_checkpoint()`), así añadir una
  revisión no toca otros crates. Lo vigila `scripts/check_version_literals.sh`.
- **Registros inmutables**: lo de `docs/records/` no se edita (salvo corregir enlaces rotos y su
  [índice](docs/records/README.md), donde cada registro nuevo añade su fila);
  nueva evidencia va en un registro nuevo y fechado (`format-v7-evidence.md` es histórico y ya no se amplía).
- **Organización por componente**: fichero padre `x.rs` + carpeta `x/` (no `x/mod.rs` en código nuevo); tests en hermanos `x_tests.rs`
  con `#[path]`; un prefijo repetido en una carpeta plana pide una subcarpeta. `scripts/check_layout.py` vigila los `#[path]`,
  los prefijos ya retirados, que la política de CPU de `cells/` no use la GPU, que `pipeline` del núcleo de conversión no dependa de `spatial` y las aristas entre crates.
- **Sin interruptores de test en producción**: el código nuevo no añade ramas de comportamiento
  `#[cfg(test)]` al código de producción (solo accesores y contadores de diagnóstico); un fixture que necesita
  otro comportamiento cambia sus datos (p. ej. coloca las páginas falsas donde están los datos, no desactiva el
  tope por datos). Excepción vigente: `Judge::PerOctant` en `cells/pool/hold.rs`, oráculo antiguo que comparan
  los tests y cuyo borrado ya está planificado.
- **Fechas** `dd-mm-aaaa`; documentación en español salvo `README.md`, `SECURITY.md` y `examples/web-host/README.md` y `PROBES.md` (inglés).
- **Decisiones**: las de diseño duraderas se registran en [docs/adr/](docs/adr/README.md); una aceptada se sustituye con un ADR nuevo, no se edita.
- **Un hecho, un documento**: el resto enlaza; dónde va cada tipo de documento, en el
  [índice](docs/README.md#dónde-va-cada-cosa). El resumen de prioridades activas, en «Prioridades
  pendientes» de [docs/estado.md](docs/estado.md#prioridades-pendientes); las preguntas para el propietario, en
  [requisitos](docs/requirements.md#preguntas-abiertas) con su issue; lo pendiente, en
  [issues](#issues-y-prs).
- **Benchmarks**: las cifras no se trasladan entre revisiones, perfiles, navegadores, datasets ni
  equipos; registrar el perfil. `fast` es para tests; `perf` (`opt-level` 3, LTO thin) para
  benchmarks nativos; `release` (`opt-level` 3, LTO completo; desde el 02-11-2026, antes "s") es el de producción. No son
  intercambiables.
- **Clippy**: los lints viven en `[workspace.lints]` del `Cargo.toml` raíz y cada crate los hereda
  con `[lints] workspace = true`. Política: `pedantic` en `warn` con excepciones (`allow`)
  en el propio `Cargo.toml`, cada una con su motivo en un comentario (los `cast_*` comparten uno); lints de
  `restriction` elegidos uno a uno, nunca el grupo; `disallowed_methods`/`disallowed_types` en `deny` (su configuración sigue en el
  `clippy.toml` de cada crate). Una excepción local usa `#[expect(clippy::lint, reason = "…")]`;
  `#[allow(…, reason = "…")]` solo donde `expect` no puede funcionar (un lint que salta solo en
  algunos targets o binarios de test), y todo `unsafe` lleva un comentario `// SAFETY:`. `viewer_render_wgpu` y
  `viewer_wasm` se suman al terminar la fase 2b; hasta entonces no heredan los lints.

## Issues y PRs

Desde el 15-11-2026 el trabajo pendiente vive en GitHub
([`Mili-ssm/OctreeViewer`](https://github.com/Mili-ssm/OctreeViewer)); los `.md` guardan lo duradero
(requisitos, ADR, planes, registros) y enlazan la issue. Las reglas suponen un único propietario que trabaja con agentes LLM: las decisiones que le corresponden se etiquetan `pregunta-propietario`.

| Qué | Dónde | Regla |
| --- | --- | --- |
| Fallo, mejora o tarea pendiente | Issue (plantilla `fallo` o `mejora`) | Una por hallazgo, antes de cambiar código salvo arreglos triviales del mismo cambio; criterios de aceptación comprobables |
| Decisión que espera al propietario | Issue `pregunta-propietario` | Enlaza su `OQ-` de [requisitos](docs/requirements.md#preguntas-abiertas) o el plan o ADR de origen; la respuesta se registra allí o en un ADR y se cierra la issue |
| Iniciativa de varias tareas | Issue `proyecto` («Proyecto · …») con sub-issues | El diseño va en `docs/plans/`; la issue lleva el progreso |
| Evolutivo | PR a `main` desde `feat/…` | Cuerpo con `Closes #N`; una PR por intención |
| Experimento | Propuesta: issue con la plantilla `experimento` (opcional). Ejecución: PR **en borrador** desde `explore/…` o `experiment/…`, etiqueta `experimento` | La PR lleva hipótesis, método, resultado y decisión, enlaza su registro y cierra la issue de la propuesta si la hay. Descartado → cerrar sin fusionar (la rama queda); se integra solo con el visto bueno del propietario |
| Hallazgo de revisión de severidad baja que no se arregla | Issue `aparcado` | Una por tarea o plan, con la lista de puntos |

**Etiquetas** (una de cada grupo): área `formato` · `conversor` · `visor` · `web` · `api` · `docs` ·
`herramientas`; tipo `bug` · `enhancement` · `experimento`; prioridad `prioridad:alta` · `prioridad:media` ·
`prioridad:baja`. Especiales: `pregunta-propietario`, `proyecto`, `aparcado`.

**Agentes:** la regla de quién usa `gh` está en [AGENTS.md](AGENTS.md); si `gh` falla, anotar «issue
pendiente» en el commit.