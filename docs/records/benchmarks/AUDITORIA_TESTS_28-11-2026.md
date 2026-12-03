# Auditoría de la suite de tests (28-11-2026)

Revisión `3c8a654` (`main`) · toolchain `nightly-2026-10-28` · Node 22.23.1 · AMD Ryzen AI 9 365 (20 hilos), 30 GB ·
datos de render presentes en `target/render-data`.

## Conclusión

La suite pasa entera (0 fallos: 1.274 tests Rust pasan y 41 están ignorados; 269 tests Node) y es fuerte en corrupción de formato, paridad
wasm/nativo y hermeticidad del núcleo de conversión. Los defectos que importan son tres: tests que no ejercitan el
código publicado (`uncapped_wish`), tests que pasan sin ejecutarse (datos reales ausentes, paridad de bindings
omitida) y zonas sin tests (pegamento wasm32, RF-22, RF-25, corpus de fuzz).

## Método

Tres revisiones en paralelo (funcional, arquitectónica y organizativa) y una ejecución medida de la suite. Cada
hallazgo alto o medio se comprobó contra el código en esta revisión; la columna «Verif.» dice cuáles. `cargo-mutants`
no está instalado: no hubo pruebas de mutación.

## Tiempos medidos

`cargo test --workspace --offline`, perfil `debug` y features por defecto (el gate usa `--profile fast` y también
`--all-features`; esa combinación no se midió): **6 min 58 s** de reloj, 43 min 22 s de CPU.

| Binario | Pasan / ignorados | Tiempo |
| --- | --- | --- |
| `viewer_wasm` lib | 182 / 20 | 169,1 s |
| `viewer_render_wgpu` lib | 466 / 3 | 99,7 s |
| `viewer_convert` lib | 105 / 8 | 75,9 s |
| `viewer_convert_core` lib | 101 / 2 | 28,3 s |
| `viewer_format` `tests/corruption.rs` | 5 / 0 | 20,8 s |
| Resto de binarios | — | ≤ 6 s cada uno |
| Node `examples/web-host/tests/*.test.mjs` | 269 / 0 | 7,4 s |

Tests más lentos (`-Z unstable-options --report-time`): `sim_synthetic_pool_reset_and_driver_replaced_mid_load_converge`
165 s, `sim_synthetic_orbit…` 105 s, `sim_synthetic_dolly…` 100 s, `the_gpu_input_at_the_sample_poses_is_pinned` 90 s,
`pick_in_cell_mode_hits_the_drawn_cell` 85 s, `real_pages_with_drawn_nodes_are_not_evicted` 83 s,
`hybrid_store_matches_mem_store…` 58 s.

## Hallazgos funcionales

| Sev. | Hallazgo | Evidencia | Verif. |
| --- | --- | --- | --- |
| Alta | RF-22 (reproyección) y RF-25 (rechazo por disco) son «Funcional · Duro» y no tienen código ni tests; los requisitos no los marcan pendientes | `docs/requirements.md:68`, `:71`, `:239`, `:242`; grep sin resultados en `crates/` | sí |
| Alta | El defecto #114 (puntos coincidentes) solo lo guardan 7 tests `#[ignore]` que nada ejecuta; `a_single_point_converts` usa `ConvertOptions::default()` | `viewer_convert/src/lib_tests/conversion.rs:67`, `:338`, `:414`; `viewer_convert_core/src/range_tests.rs:335`, `:353` | sí (issue abierta) |
| Media | Ninguna conversión de test usa el límite de hojas de producción (64 000): las 37 llamadas a `leaf_new` piden entre 1 y 4 096 puntos (22 de ellas ≤ 16). El límite real solo lo cubren los SHA de `data/samples` | `viewer_convert/src/test_options.rs:1-12`, `lib_tests/pinned_output.rs:29`, `:50` | sí |
| Media | El fuzz solo compila (`fmt` y `check`); el corpus no se reproduce | `scripts/check.sh:80-81` | sí |
| Media | Las goldens de LOD son hashes FNV sin evidencia de haber fallado; `waiting` y `waiting-commit` tienen el mismo hash `0xd440_3332_9b70_966f` | `viewer_core/tests/lod_golden.rs:34-40` (y los otros tres escenarios) | sí |
| Baja | No hay tests de propiedades (`proptest` ausente); cada test de render reimplementa su oráculo `morton()` | grep de `proptest` en `Cargo.toml` | sí |
| Baja | `is_ok()` sin comprobar el valor (profundidad > 24) | `viewer_render_wgpu/src/cells/node_cells_tests.rs:540` | no |

Descartado: el salto silencioso de `v8_output_of_belvedere_is_pinned` (`pinned_output.rs:75`) no da verdes falsos,
porque el test ya lleva `#[ignore]`.

## Hallazgos arquitectónicos

| Sev. | Hallazgo | Evidencia | Verif. |
| --- | --- | --- | --- |
| Alta | Modo solo de test en el `CellPool` de producción: `#[cfg(test)] uncapped_wish` quita el tope por datos y el rig lo activa por defecto, así que la mayoría de los ~140 tests de `cells/pool/` no ejercitan el tope publicado | `viewer_render_wgpu/src/cells/pool/plan.rs:134-142`, `cells/pool.rs:602-608`, `cells/pool/tests.rs:56` | sí |
| Alta | Tests de datos reales sin `#[ignore]` leen `target/render-data`; si falta, imprimen `SKIP` y pasan salvo con `R3_REQUIRE_REAL_DATA=1` (un worktree con su propio `target/` no tiene esos datos). Cuestan 57–83 s cada uno | `viewer_wasm/src/lod_dataset/cells_stream_tests/real.rs:103`, `cells_stream_tests.rs:1461-1475` | sí |
| Alta | `viewer_wasm/src/bindings.rs` y `bindings/` (4 113 líneas) y el resto del pegamento wasm32 no tienen tests Rust; solo `convert parity bindings` ejercita la conversión, y se omite si la versión de `wasm-bindgen` no coincide y el gate termina igualmente con `all N steps passed` | `scripts/check.sh:54-61` | sí |
| Media | Las claves de stats del contrato JS↔Rust se copian a mano en tres sitios, sin comprobación de que coincidan | `viewer_wasm/src/bindings/cells.rs:174`, `examples/web-host/tests/cells-protocol.test.mjs:35-40`, `examples/web-host/probes/probe-cells-smoke.mjs:89` | sí |
| Media | Un solo nivel de gate: los tests de GPU (29 llamadas a `for_each_adapter`, más tests con adaptador en `hzb.rs`, `headless.rs`, `frame_timer_tests.rs` y `cells/pages_tests.rs`) viven en los binarios unitarios y exigen un adaptador (`assert!(ran > 0)`), contra lo que dice `AGENTS.md:15` («no cubre GPU»); no hay nivel rápido documentado | `viewer_render_wgpu/src/cells/render_tests.rs:130`, `scripts/check.sh:23-24` | sí |
| Baja | Fixtures duplicados: `viewer_format/src/test_support.rs` replica `tests/common/v8_fixture.rs` y ya diverge; dos `write_las` idénticos (`paged_tests.rs:17`, `global_frame_tests.rs:26`) y 6 variantes en `viewer_convert`; ~9 espías `Read + Seek` | — | no |
| Baja | Tests end-to-end en el binario unitario (`viewer_convert` `lib_tests`, unas 40 líneas con `convert_file`); `with_leaf_point_limit_for_tests` es API pública `#[doc(hidden)]` | `viewer_convert_core/src/options.rs:60-62` | no |

Puntos fuertes: el núcleo de conversión es hermético (reloj, spool y fuentes tras traits; 20 funciones de `std::fs`
prohibidos en `viewer_convert_core/clippy.toml`), `FakeGpu` estricto tras `CellTarget`, y `scripts/check_layout.py`
vigila las aristas entre crates y la política de celdas sin GPU.

## Hallazgos organizativos

| Sev. | Hallazgo | Evidencia | Verif. |
| --- | --- | --- | --- |
| Media | 53 ficheros con `mod tests {}` en línea frente a 23 hermanos con `#[path]`; `check_layout.py` no los cuenta. Mayores: `camera.rs`, `hzb.rs`, `pipeline/hybrid/store.rs`, `file_spool_store.rs`, `block_loading.rs` | grep de `mod tests` sin resultados en `scripts/check_layout.py` | sí |
| Media | `examples/web-host/tests/` es plana (~40 entradas): tests Node, 12 probes `*.browser.mjs` manuales, Python, HTML y un spike que no es test (`spike-cube-pool-synthetic.mjs`) | listado de la carpeta | sí |
| Media | Los 41 `#[ignore]` dan motivo, pero ningún nombre ni feature permite seleccionarlos por grupo (datos reales, GPU, bench, diagnóstico) y ningún documento los reúne | — | no |
| Baja | Prefijos planos: `viewer_core/tests/lod*.rs` (4) y `viewer_format/tests/*v8*.rs` (6). Ficheros grandes: `cells/cut_tests.rs` 2 881 líneas, `cells_stream_tests.rs` 2 667 | — | no |
| Baja | Comandos de test repetidos en `examples/web-host/README.md:107`, `:462`, además de `check.sh` | — | no |

Sin hallazgos en lo revisado: nombres que describen el comportamiento, ningún test comentado ni `.skip`, tests de formatos retirados
intencionados y documentados.

## Prioridades propuestas

| # | Acción | Esfuerzo |
| --- | --- | --- |
| 1 | Tests de datos reales: `#[ignore]` o fallo cuando falta el fichero, nunca pasar en silencio | S |
| 2 | Sacar `uncapped_wish` del código de producción (campo de `PoolConfig` o fixtures con páginas donde están los datos) | S → M |
| 3 | Que una paridad de bindings omitida sin `CHECK_WASM_BINDINGS=0` no cuente como aprobada | S |
| 4 | Una sola fuente para las claves de stats (JSON generado desde Rust, leído por Node) | S |
| 5 | Test que reproduce el corpus de fuzz por los lectores | S |
| 6 | Documentar el nivel rápido y separar los tests de GPU | S–M |
| 7 | Organización: `mod tests` en línea con trinquete, carpetas de `web-host/tests`, grupos de `#[ignore]`, fixtures compartidos | M |
| 8 | Producto, fuera de la refactorización de tests: arreglar #114 y fijar el estado de RF-22 y RF-25 | M |

Decisiones del propietario que condicionan 2, 3 y 6: si el plan sin tope es un modo válido del producto o un atajo de
fixtures; si el gate debe exigir un adaptador GPU; si una paridad omitida puede contar como aprobada.

## No examinado

Pruebas de mutación, cuerpos de las probes de navegador, contenido de los tests Python y de `benchmarks/`, rutas GPU
de `viewer_render_wgpu`, el corpus de fuzz y la ejecución con `--profile fast` y `--all-features`.
