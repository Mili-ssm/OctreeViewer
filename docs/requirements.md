# Requisitos del producto

**Estado:** acordados con el propietario el 30-10-2026 (entrevista de 13 rondas). Documento **vivo**:
fuente de verdad de requisitos; las decisiones con alternativas están en los ADR 0018–0026. Un
cambio de requisito se anota aquí con fecha y, si cambia una decisión, con un ADR nuevo.

## Propósito y usuarios

Visor de nubes LiDAR en el navegador (Rust, WASM, WebGPU) y conversor nativo/web a un formato
jerárquico propio, para navegar cientos de GB de LAZ con memoria acotada, cubos de 1–8 px en
pantalla y carga continua (sin saltos a grueso, huecos ni bloqueos de frame).

| Usuario | Necesidad |
| --- | --- |
| Integrador | Librería embebible: construir aplicaciones sobre una API pública componible. |
| Usuario de la app web pública | Abrir nubes locales o remotas sin instalar nada. |
| Propietario / investigación | Sus datasets y equipos; evidencia medida. |

No es objetivo una demostración técnica sin uso real ni convertir cientos de GB en el navegador.

**Prioridad cuando chocan:** fidelidad > fluidez > escala > memoria > velocidad de conversión.

## Escenarios de referencia

| Id | Escenario | Rol |
| --- | --- | --- |
| ESC-1 | Una nube de **400–500 GB de LAZ** (~10¹¹ puntos, ASM-01) | Puerta de escala |
| ESC-2 | Varias nubes simultáneas de 50–200 GB, **hasta ~100 nubes**, total **< 1 TB** de LAZ | Referencia de uso, no límite |
| EQ-REF | GPU o iGPU con **≥ 4 GB** disponibles para WebGPU + **16 GB de RAM** (p. ej. Radeon 880M con su memoria compartida configurada a ≥ 4 GB), Chrome/Edge de escritorio. Sustituye a los ~2 GB de P2 (05-11-2026) | Equipo de las puertas |
| RED-REF | **100 Mbit/s, 50 ms de RTT** simulados | Red de las puertas remotas |

Demostración (RQ-11): un dataset real ≥ 50 GB y una réplica sintética en mosaico hasta ESC-1, en EQ-REF.

## Requisitos funcionales

### Visor

| Id | Requisito (EARS) | Fuente |
| --- | --- | --- |
| RF-01 | El visor deberá cargar y dibujar a la vez varias nubes convertidas, leyendo de varios archivos simultáneamente, con un único presupuesto de memoria y GPU. | Propietario |
| RF-02 | Si se carga una nube cuyo CRS difiere del de las nubes abiertas, entonces el visor deberá rechazarla con un mensaje que nombre ambos CRS. | Propietario, ADR 0021 |
| RF-03 | El visor deberá dibujar cada celda como un **cubo 3D** alineado con la rejilla global. | P1, ADR 0019 |
| RF-04 | Mientras el modo de huecos sea **literal** (predeterminado), el visor no deberá dibujar cubos donde la fuente no tiene puntos. | P4 |
| RF-05 | Donde el usuario active la **continuidad** en una nube, el visor deberá aplicar a toda esa nube un tamaño mínimo de cubo derivado de su densidad global (no por región). Pasa a ser una opción del filtro de tamaño mínimo en longitud (desactivado, m/cm/mm o espaciado de la nube), que actúa junto al mínimo en px: en cada celda gana el mayor ([ADR 0049](adr/0049-tamano-minimo-del-voxel.md), revisión del 16-11-2026; implementado en la demo el 18-11-2026 con `setMinLength` y `setContinuity`; la unidad del CRS no se lee: se asumen metros). | P4 |
| RF-06 | Mientras el modo de px sea **fijo** (predeterminado), el visor deberá refinar de forma progresiva hacia el objetivo elegido, dibujando lo residente sin esperar a completarlo. | P5 |
| RF-07 | Donde el modo de px **dinámico** esté activo, el visor deberá ajustar el objetivo de px para sostener 16,7 ms por frame, con histéresis. | P5 |
| RF-08 | Mientras la cámara se mueve, el visor deberá reconstruir con la última vista y dibujar la escena anterior hasta que llegue la nueva. | P7, ADR 0018 |
| RF-09 | El visor deberá leer datasets locales (`Blob`) y remotos (HTTP Range). | P6, ADR 0023 |
| RF-10 | El visor deberá ofrecer medición (distancias, alturas, áreas), filtro por clasificación y rangos de atributos, recorte por caja o plano y exportación de la selección a LAS/LAZ. | Propietario |
| RF-31 | Mientras el visor refina o engrosa una zona, el nivel dibujado en cada punto deberá cambiar como mucho un nivel entre dos frames consecutivos y dos celdas vecinas dibujadas diferir como mucho en uno, construyendo los niveles intermedios que la cadena no guarda; en la cola bajo la separación de la nube, pendiente de revisión ([ADR 0053](adr/0053-transiciones-de-un-nivel.md), pendiente de implementar en la fase 2b). **Cambia (propietario, 18-11-2026):** el fin es que no se vean saltos; «un nivel por frame» es un medio, y se juzga en la demo sin la ventana por frame ([ADR 0055](adr/0055-la-gpu-decide-el-nivel-la-cpu-la-residencia.md)). | Propietario |

### API pública

| Id | Requisito (EARS) | Fuente |
| --- | --- | --- |
| RF-11 | Cada función del visor deberá estar disponible a través de la API pública; la app de demostración deberá usar solo esa API. | Propietario, ADR 0026 |
| RF-12 | La API deberá exponer operaciones y estado (nubes, cámara, modos de px, filtros, recorte, medición, exportación). | Propietario |
| RF-13 | La API deberá emitir eventos de progreso de carga, picking, cambios de cámara, errores y métricas. | Propietario |
| RF-14 | La API deberá permitir consultar puntos y atributos de una región o bajo el cursor. | Propietario |
| RF-15 | La API deberá permitir capas de render propias en el mismo canvas WebGPU. | Propietario |

### Conversor

| Id | Requisito (EARS) | Fuente |
| --- | --- | --- |
| RF-20 | El CLI deberá aceptar una lista de archivos LAS/LAZ o una carpeta. | Propietario |
| RF-21 | Cuando reciba varias entradas, el CLI deberá, según una opción, fusionarlas en una nube o generar una nube por archivo. | Propietario |
| RF-22 | Donde se indique un CRS de destino, el CLI nativo deberá reproyectar las entradas a ese CRS ([#127](https://github.com/Mili-ssm/OctreeViewer/issues/127), pendiente). | Propietario, ADR 0021 |
| RF-23 | El conversor deberá cuantizar sobre una **rejilla global determinista**: dos nubes con el mismo CRS, convertidas en cualquier lugar o momento, deberán producir celdas coincidentes en todos los niveles. | Propietario, ADR 0021 |
| RF-24 | El formato deberá conservar CRS (WKT/GeoTIFF), flags LAS (withheld, synthetic, keypoint, overlap) y Extra Bytes, y la exportación deberá devolverlos. Waveform queda fuera. Excepción: los puntos fundidos por M toman los del primer punto ([ADR 0051](adr/0051-granularidad-de-hojas-configurable.md)). | Propietario, ADR 0022 |
| RF-25 | Si el disco temporal estimado no cabe en el destino, entonces el CLI deberá rechazar la conversión antes de empezar ([#127](https://github.com/Mili-ssm/OctreeViewer/issues/127), pendiente). | Propietario |
| RF-26 | El CLI deberá identificar la fuente de un checkpoint por ruta, tamaño y `mtime` y, donde se pase `--verify-source`, también por hash del contenido. **No aplica** mientras no existan checkpoints: se retiraron con la V8 y volverán, si vuelven, con una decisión nueva ([ADR 0061](adr/0061-ept-y-checkpoints-se-retiran-con-la-v8.md)). | Propietario |
| RF-27 | Si el esquema supera 256 atributos, entonces el escritor deberá rechazar la conversión con un mensaje claro. | Propietario, ADR 0007 |
| RF-28 | La UI de conversión web deberá anunciar «validado hasta Majadas (~1,3 GB de LAZ)» y mostrar la estimación de RAM y OPFS antes de empezar; lo mayor se deriva al CLI. | Propietario |
| RF-29 | Si en Firefox la conversión necesita más cuota de la concedida sin `persist()`, entonces la UI deberá pedir `persist()` y explicar el límite. | W2 |
| RF-30 | El conversor deberá aceptar, como referencias configurables, los puntos máximos por hoja (N), el lado mínimo de hoja (S) y una distancia de fusión de puntos (M; activada por defecto y adaptativa, ~1 % de puntos fundidos), redondeando S y M a potencias de dos de la rejilla global ([ADR 0051](adr/0051-granularidad-de-hojas-configurable.md), pendiente). | Propietario |

## Requisitos de calidad

| Id | Requisito | Puerta |
| --- | --- | --- |
| RQ-01 | Intervalo entre respuestas de frame del worker al hilo principal: **p95 < 33 ms y máximo < 100 ms** durante la carga y una órbita de 10 s. | ESC-1, EQ-REF |
| RQ-02 | La etapa LOD publicada nunca sube durante una órbita; sin aumento de nodos sin cubrir ni píxeles vacíos frente a la línea base. | Cada cambio de render |
| RQ-03 | En local: **primer frame ≤ 5 s** y **objetivo de 4 px en la vista inicial ≤ 60 s**. | ESC-1, EQ-REF |
| RQ-04 | En remoto: **primer frame ≤ 10 s** y **objetivo de 4 px ≤ 120 s**. | ESC-1, RED-REF |
| RQ-05 | PSS de la pestaña del visor **≤ 8 GiB**. | ESC-1 y ESC-2, EQ-REF |
| RQ-06 | Disco temporal del CLI **≤ 2 × el tamaño del LAZ de entrada** (objetivo; ASM-03). | Conversión ESC-1 |
| RQ-07 | (histórico: medido para V7; V8 lo midió en V4) V7 final frente a V5: latencia de lectura y navegación igual o mejor; conversión con tiempo ≤ 2,1× y RSS pico ≤ +40 % ([ADR 0043](adr/0043-coste-de-conversion-de-v7-frente-a-v5.md); era ≤ +30 % hasta el 15-11-2026); disco, solo lo que añada la pirámide densa (+15–35 % estimado). | Promoción de V7 |
| RQ-08 | La conversión web produce los mismos bytes que el CLI (referencias R1). | Cada cambio del conversor |
| RQ-09 | Ningún cubo por **debajo** del objetivo de px (el objetivo es el tamaño mínimo en pantalla; los cubos miden entre el objetivo y el doble) ni del tamaño mínimo en longitud (por defecto el p5 del fichero si lo trae, si no 0,1 mm; [ADR 0059](adr/0059-minimo-por-defecto-desde-p5.md)), salvo que la fuente no tenga un nivel más grueso; si el corte no cabe en memoria, sube el objetivo de px efectivo de toda la nube ([ADR 0054](adr/0054-el-objetivo-de-px-es-el-tamano-minimo.md), 16-11-2026; antes: ningún cubo por encima). Con la cámara dentro del dataset, la ruta de celdas admite ≤ 0,5 % de celdas en pantalla fuera de la regla ([ADR 0034](adr/0034-nivel-por-octante-con-arista-real.md)). | Cada cambio de render |
| RQ-10 | Los controles de la app pública cumplen **WCAG 2.2 AA** (teclado completo, foco visible, contraste, etiquetas), verificado con axe y Playwright. El lienzo 3D queda fuera. | App pública |
| RQ-11 | La escala se demuestra con un dataset real ≥ 50 GB y una réplica sintética hasta ESC-1, midiendo RQ-01 a RQ-05. | 1.0 |

## Restricciones

| Id | Restricción | Fuente |
| --- | --- | --- |
| CON-01 | Navegadores: **Chrome/Edge de escritorio** con puertas. Firefox de escritorio, **mejor esfuerzo** (se conserva lo que funciona y se informa de sus límites, sin puertas). Safari y móvil fuera de alcance. | Propietario |
| CON-02 | No se exige COOP/COEP; si el sitio las sirve, se usan hilos wasm con memoria compartida. | Propietario, ADR 0024 |
| CON-03 | Licencia **MIT OR Apache-2.0**. | Propietario, ADR 0026 |
| CON-04 | La API es un paquete npm en TypeScript tipado; los crates de Rust son internos, sin descartar publicarlos en el futuro. | Propietario, ADR 0026 |
| CON-05 | Nada se publica (npm ni app pública) hasta la **1.0**: RQ-11 superado, V8 congelado y API con RF-10 a RF-15, con la demo construida solo sobre ella. La demo experimental de GitHub Pages es la excepción ([ADR 0045](adr/0045-demo-experimental-publica-antes-de-la-1-0.md)). | Propietario, ADR 0026 |
| CON-06 | La UI y los mensajes de la API, solo en inglés. | Propietario |
| CON-07 | Nightly con fecha fija se mantiene: los hilos wasm opcionales necesitan `build-std` con atomics. | Propietario, ADR 0011, ADR 0024 |
| CON-08 | La conversión de cientos de GB solo es nativa (CLI); en el navegador, hasta Majadas. | Propietario |
| CON-09 | El codificador LZ4 es propio, en `viewer_format`. | Propietario, ADR 0025 |
| CON-10 | Siguen vigentes: pareja `.oct`/`.octattrs` (ADR 0001), núcleo de conversión sin I/O (ADR 0014), norma portátil (ADR 0016). | ADR |

## Supuestos (sin verificar)

| Id | Supuesto | Se comprueba en |
| --- | --- | --- |
| ASM-01 | 500 GB de LAZ son ~10¹¹ puntos. | Dataset real de RQ-11 |
| ASM-02 | Una vista de 4 px a 1080p necesita decenas de MB con la pirámide densa. | R5 (remoto) |
| ASM-03 | ≤ 2 × LAZ de temporales es alcanzable con spools comprimidos y fusión por fases. | Spike de temporales del CLI |
| ASM-04 | Las nubes reales tienen menos de 30 atributos. | Corpus de RQ-11 |

## Orden de trabajo acordado

1. W1: la etapa 4 está integrada en `main`, sin evidencia registrada del chequeo previo a la integración.
2. Escala: R4 (pirámide densa y rejilla global) → R3 (cubos en GPU; [ADR 0028](adr/0028-r4-antes-que-r3.md), 01-11-2026) → R5 (jerarquía paginada y
   remoto) → congelar V7 final ([plan de render](records/archive/render-y-carga-escala.md)).
3. API pública y funciones RF-10 a RF-15.
4. Conversión paralela en el CLI y en el navegador (plan `docs/plans/conversion-paralela.md`, en la rama `feat/conversion-paralela`, [PR #122](https://github.com/Mili-ssm/OctreeViewer/pull/122)); el pool de workers ya no depende de M6 ([resolución del 21-11-2026](#resoluciones-del-21-11-2026)).

## Resoluciones del 30-10-2026

Opciones y recomendación originales de cada pregunta: `git show 10e5074^:docs/explanation/preguntas-propietario.md`.

| Pregunta | Resolución | Registro |
| --- | --- | --- |
| W1 | Fusionar tras `check.sh`; etapa 4 integrada, sin evidencia registrada del chequeo previo. | Orden de trabajo |
| W2 | Pedir `persist()` con mensaje; Firefox es mejor esfuerzo. | RF-29, CON-01 |
| P1 | Cubos 3D obligatorios. | ADR 0019 |
| P2 | ~~iGPU 2 GB + 16 GB RAM.~~ Sustituida el 05-11-2026: ≥ 4 GB de GPU. | EQ-REF |
| P3 | Pirámide densa en V7. | ADR 0020 |
| P4 | Literal por defecto; continuidad opcional por nube. | RF-04, RF-05, ADR 0019 |
| P5 | Fijo progresivo por defecto; dinámico a 60 fps. | RF-06, RF-07, ADR 0019 |
| P6 | Local y remoto; COOP/COEP opcional. | ADR 0023, ADR 0024 |
| P7 | Última vista; se dibuja la escena anterior. | ADR 0018 |
| P8 | Worker de construcción por defecto. | ADR 0018 |
| Volumen | LAZ; ESC-1 y ESC-2. | Escenarios |
| Rejilla y CRS | Rejilla global determinista; el CLI reproyecta y el visor rechaza la mezcla. | ADR 0021 |
| Orden de V7 final | Incluye R4, R5 y la rejilla global. | ADR 0022 |
| LZ4 | Codificador propio. | ADR 0025 |
| Límite de atributos | El escritor rechaza más de 256. | ADR 0007 |
| Plan de render | Cancelar R1-T2; R2b absorbida por R4; R1-T6 dentro de R5; R1-T1b pasa a modos de px. | [Plan de render](records/archive/render-y-carga-escala.md) |
| Pool web | Medir M6 con un worker antes de M4/M5. | [Spec](plans/conversor-web-paralelo.md) |
| Potree | Paridad cualitativa; abierta a métricas. | OQ-02 |

## Resoluciones del 01-11-2026

| Pregunta | Resolución | Registro |
| --- | --- | --- |
| Orden de escala | R4 antes que R3. | ADR 0028 |
| R4-Q1 a R4-Q4 | Coordenadas enteras globales de cuanto 2⁻¹⁵ con octree implícito en sus bits (ADR 0029); límite de hoja medido (16/32/64 k); espaciado ÷2 por nivel; PROJ fuera de `v7.4-pre`. | [Plan de R4](records/archive/render-r4-piramide-densa.md#resoluciones-del-propietario-01-11-2026) |

## Resoluciones del 05-11-2026

| Pregunta | Resolución | Registro |
| --- | --- | --- |
| GPU mínima | GPU o iGPU con ≥ 4 GB disponibles para WebGPU; sustituye a P2. | [ADR 0033](adr/0033-gpu-minima-4-gb-y-corte-ajustado-al-pool.md), EQ-REF |
| R3: hojas, claves e instancia | Continuación adaptativa de hojas, clave regional más allá de 21 bits e instancia de 12 B. | ADR 0032, R3-Q7 y R3-Q8 |
| R3: hoja separada | No se refina más; entra en la excepción «densidad de la fuente» de RQ-09. **Cambia (propietario, 15-11-2026):** el render sigue refinando por debajo del espaciado ([ADR 0048](adr/0048-el-render-dibuja-el-nivel-pedido.md), implementado en la fase 1, 16-11-2026). | R3-Q9 |
| R3: saltos de pose | Con `DescendantTooFine` se retiene el corte anterior hasta completar el nuevo. | ADR 0033, R3-Q10 |
| R3: corte mayor que el pool | Los nodos más lejanos bajan a un nivel más grueso, como etapa contada, hasta que el corte quepa. **Con el LOD por celda:** sube el objetivo de px efectivo de toda la nube, para que siga homogénea ([ADR 0052](adr/0052-retencion-y-ajuste-al-pool-por-celda.md)). | ADR 0033, R3-Q11 |
| R3: error proyectado | Nivel por octante con la arista proyectada real (histórico: el modo octante se retiró el 18-11-2026, [ADR 0056](adr/0056-se-retira-el-modo-octante.md); las cifras no se reproducen); ≤ 2× la CPU a 2–8 px y ≤ 2,5× a 1 px en la pose rasante. | ADR 0034, R3-Q12 |
| RQ-09 con la cámara dentro | Tolerancia de ≤ 0,5 % de celdas en pantalla por encima del objetivo. **Cambia (propietario, 16-11-2026):** el objetivo de px es un mínimo ([ADR 0054](adr/0054-el-objetivo-de-px-es-el-tamano-minimo.md)); la tolerancia se aplica al nuevo sentido. | ADR 0034, R3-Q13 |
| R3: instancia | 16 B con W = 16, en lugar de 12 B con W = 10. | [ADR 0035](adr/0035-instancia-de-16-b-con-w-16.md), R3-Q14 |
| R3: compactación y oclusión | Tarea 16 obligatoria antes de la 6; raymarching solo si no basta. | ADR 0035, R3-Q15 |
| R3: técnica de oclusión | Hi-Z por celda en dos fases, con caja ajustada por página; el Hi-Z solo por página no aporta. | [ADR 0036](adr/0036-hi-z-por-celda.md), R3-Q16 |
| R3: coste de CPU del pool | La regla de 2 ms por frame decide a 4 px; Majadas a 1 px es prueba de carga. | R3-Q17 |
| R3: nivel por octante en movimiento (histórico: modo retirado, [ADR 0056](adr/0056-se-retira-el-modo-octante.md)) | Hasta ~5 % por encima del objetivo de px con la cámara en movimiento; exacto con la cámara quieta. **Cambia (propietario, 16-11-2026):** el objetivo de px es un mínimo ([ADR 0054](adr/0054-el-objetivo-de-px-es-el-tamano-minimo.md)); la tolerancia se aplica al nuevo sentido. | R3-Q18 |
| R3: aplicar un corte de celdas | Sin huecos y con retención local: el antepasado dibuja la zona de un nodo hasta que el nivel del nodo está en GPU, y lo que falta en una zona no bloquea las demás. Carga de grueso a fino. **Con el LOD por celda:** por zona ([ADR 0052](adr/0052-retencion-y-ajuste-al-pool-por-celda.md)). | R3-Q19 |
| R3: nodos nuevos sin respaldo | Se precarga su nivel más grueso y entran al ser residentes, sin bloquear el resto; al alejar, los descendientes que ya se dibujaban cubren la zona hasta entonces; se retiene el corte anterior solo si la zona no se puede cubrir. | R3-Q20 |
| R3: la imagen solo se refina | El antepasado dibuja la zona de un hijo hasta que el hijo dibuja ahí un nivel al menos tan fino como el del antepasado o el pedido, el más grueso de los dos, por nodo entero; dentro de un nodo se dibuja el residente más cercano al deseado. **Confirmado (propietario, 16-11-2026):** mientras llega el nivel pedido se dibuja el residente más cercano a él, el más fino si empatan, aunque eso engrose un momento la imagen. **Con el LOD por celda:** por celda; la celda se mantiene hasta que cargan sus hijos (los hijos provisionales con el color del padre son opcionales, solo si el dato ya está disponible; [ADR 0052](adr/0052-retencion-y-ajuste-al-pool-por-celda.md)). **Cambia (propietario, 18-11-2026):** en modo celda no se activa un nivel si entre él y lo que ya se dibuja falta un nivel residente; lo ya dibujado no se suelta ([ADR 0055](adr/0055-la-gpu-decide-el-nivel-la-cpu-la-residencia.md)). | R3-Q21 |
| R3: padres primero | Antes de construir un nodo se construye su padre; la escalera de px solo arranca al abrir o tras un salto de cámara, no al orbitar. | R3-Q22 |
| R3: celdas y modos de color | Hasta la Tarea 12, otro modo de color vuelve a la ruta CPU y volver a RGB reactiva las celdas. | R3-Q23 |
| R3: celdas sin worker de construcción | Sin el worker de construcción se usa la ruta CPU y `cellPath` lo indica (`needsBuildWorker`). | R3-Q24 |

## Resoluciones del 15-11-2026

| Pregunta | Resolución | Registro |
| --- | --- | --- |
| C4 / RQ-07: coste de conversión de V7 | Se revisa la cifra de conversión de [RQ-07](#requisitos-de-calidad); TC5 no se planifica. | [ADR 0043](adr/0043-coste-de-conversion-de-v7-frente-a-v5.md) |
| Congelado de V7 (D3c) | **Sustituido por la V8 (D4, 21-11-2026).** V7 final sobre v7.5-pre, escritor híbrido fijo, salida predeterminada; después se retiró con el resto de formatos ([FORMAT_V8](reference/format/FORMAT_V8.md)). | [ADR 0044](adr/0044-v7-final-congelada-y-predeterminada.md) |
| Integración continua | Sin CI: los checks se ejecutan en local con `scripts/check.sh`; se retira `.github/workflows/ci.yml`; Actions queda solo para el despliegue gestionado de Pages (ADR 0045). | [CONTRIBUTING](../CONTRIBUTING.md#checks) |
| Integración de `feat/r3-v75` | Remoto `origin` = `github.com/Mili-ssm/OctreeViewer`; integrada en `main` por la [PR #1](https://github.com/Mili-ssm/OctreeViewer/pull/1) (15-11-2026). | [Plan](records/archive/mejoras-pendientes-13-11-2026.md#cómo-retomar-15-11-2026) |

## Resoluciones del 18-11-2026

| Pregunta | Resolución | Registro |
| --- | --- | --- |
| «Un nivel por frame» (OQ-11) | El fin es que no se vean saltos; el «por frame» es un medio. Se prueba sin la ventana por frame y se juzga en la demo. Predeterminado `contiguous` desde el 18-11-2026 (propietario, #66, tras #87); `window` se retira el 19-11-2026 (propietario): `contiguous` queda como única regla. | RF-31, [ADR 0055](adr/0055-la-gpu-decide-el-nivel-la-cpu-la-residencia.md) |
| Modo octante (OQ-12) | Retirado el 18-11-2026; el modo celda es el único. | [ADR 0056](adr/0056-se-retira-el-modo-octante.md); [#59](https://github.com/Mili-ssm/OctreeViewer/issues/59) se cierra sin arreglo al fusionar |
| Aspecto de cerca (OQ-13) | Literal por defecto (mínimo en longitud: el p5 del fichero si lo trae, si no 0,1 mm; cada punto su cubo); el espaciado de la nube es una opción del filtro de longitud, con factor (propietario, 18-11-2026). | RF-05, [ADR 0054](adr/0054-el-objetivo-de-px-es-el-tamano-minimo.md), [ADR 0059](adr/0059-minimo-por-defecto-desde-p5.md) |
| Tramo contiguo mayor que el pool (OQ-14) | Sube el objetivo de px efectivo de toda la nube, midiendo antes en Majadas. | R3-Q11, [ADR 0052](adr/0052-retencion-y-ajuste-al-pool-por-celda.md) |
| La GPU decide el nivel (OQ-15) | Aceptado: la CPU decide solo la residencia. | [ADR 0055](adr/0055-la-gpu-decide-el-nivel-la-cpu-la-residencia.md) |
| Planes cerrados | Pasan a `docs/records/archive/`, corrigiendo los enlaces. | [Cómo retomar](records/archive/retomar-18-11-2026.md#respuestas-del-propietario-18-11-2026) |

## Resoluciones del 19-11-2026

| Pregunta | Resolución | Registro |
| --- | --- | --- |
| Visor nativo o sin cabeza (OQ-10) | Solo web por ahora: la política de LOD y de carga se queda en `viewer_wasm` (TA4 no se hace); se reabre si aparece una necesidad nativa o sin cabeza. | [#18](https://github.com/Mili-ssm/OctreeViewer/issues/18) |
| `opt-level` de `release` | Se acepta `opt-level = 3` (velocidad). | [ADR 0057](adr/0057-release-optimiza-velocidad.md), [#20](https://github.com/Mili-ssm/OctreeViewer/issues/20) |
| ≤ 16,7 ms sin tiempo de GPU (R3-Q31) | Donde el navegador mide el tiempo de GPU (`timestamp-query`) se usa ese tiempo; donde no, el p95 del intervalo entre frames (`requestAnimationFrame`) ≤ 16,7 ms a 60 Hz. | [#19](https://github.com/Mili-ssm/OctreeViewer/issues/19) |
| Factor de continuidad (RF-05) | Se mantiene 1 × el espaciado; la demo deja cambiar el factor. | [#17](https://github.com/Mili-ssm/OctreeViewer/issues/17) |
| Catálogo funcional/técnico | Aceptado; las filas «Por confirmar» se deciden abajo (RF-06, RF-25, RQ-08, CON-06, CON-10). | [#26](https://github.com/Mili-ssm/OctreeViewer/issues/26) |

## Resoluciones del 21-11-2026

| Pregunta | Resolución | Registro |
| --- | --- | --- |
| Compresión de V8 (D3) | Solo LZ4; zstd y `--attr-codec` fuera. | [ADR 0060](adr/0060-v8-solo-lz4.md) |
| Solo V8 (D4) | V8 congelada sobre `v8.1-pre` y único formato: se retiran v5, v6, v7, las revisiones previas, la entrada EPT y los checkpoints (RF-26 no aplica hasta que vuelvan). Un fichero antiguo da un error que pide reconvertir. | [Plan](records/archive/formato-v8-congelado.md), [ADR 0058](adr/0058-formato-v8-experimental.md), [ADR 0061](adr/0061-ept-y-checkpoints-se-retiran-con-la-v8.md), [referencia](reference/format/FORMAT_V8.md) |
| Requisitos V1–V5 del diseño de V8 | Cumplidos: V1 (equivalencia de datos con v7, 0 diferencias; compara datos, no píxeles) en el [registro de equivalencia](records/benchmarks/V1_EQUIVALENCIA_V8_PRE1_21-11-2026.md); V2 (−34,8 a −40,6 % de salida) y V4 (el registro mide el tiempo de conversión de v7 frente a v8.1-pre con el mismo binario; el propietario lo aceptó como V4 el 21-11-2026, tarea 0 del plan) en el [registro de medida](records/benchmarks/FORMATO_V8_PRE1_20-11-2026.md); V3 (mismos bytes web y CLI) por las puertas de paridad de `scripts/check.sh`; V5 (distancia reproducible con semilla fija) en [FORMAT_V8](reference/format/FORMAT_V8.md#bloque-de-metadatos). | [Diseño](records/archive/formato-v8.md#requisitos) |
| Conversión paralela | El plan de conversión paralela en el CLI y en el navegador (`docs/plans/conversion-paralela.md`, rama `feat/conversion-paralela`) sustituye al del conversor web paralelo y deja sin efecto «M4/M5 solo si M6 supera 60 min» (30-10-2026); confirmado por el propietario el 03-12-2026. | [PR #122](https://github.com/Mili-ssm/OctreeViewer/pull/122), [plan sustituido](plans/conversor-web-paralelo.md) |

## Catálogo: funcional o técnico, duro o blando (aceptado 19-11-2026)

**Aceptado por el propietario el 19-11-2026** (propuesta del 14-11-2026). Funcional: lo que el producto debe lograr (el fin). Técnico: el medio elegido. Duro: necesidad real (usuario, producto, legal, seguridad o resultado fijado por el propietario) que solo cambia con una decisión suya. Blando: medio elegido o medida temporal que se puede abandonar cuando la ganancia supere el coste; «Revisar si» da la condición. «Por confirmar» marca la dureza dudosa. Los ASM-* son supuestos, no requisitos: no se clasifican. Los umbrales numéricos de los RQ son objetivos medibles de un fin duro; su cifra concreta es revisable.

| ID | Funcional o técnico | Duro o blando | Por qué | Revisar si |
| --- | --- | --- | --- | --- |
| RF-01 | Funcional | Duro | Caso de uso central (varias nubes) | — |
| RF-02 | Funcional | Duro | Evita mezclar geometrías incoherentes (ADR 0021) | — |
| RF-03 | Funcional | Duro | P1: cubos 3D obligatorios | — |
| RF-04 | Funcional | Duro | Fidelidad: no inventar datos | — |
| RF-05 | Funcional | Blando | Opcional por nube; mejora visual | Un modo mejor lo sustituya |
| RF-06 | Funcional | Duro el comportamiento; blando que el modo fijo sea el predeterminado | Ver algo enseguida y que el detalle llegue poco a poco es la necesidad, en cualquier modo (propietario, 19-11-2026) | Otro modo pase a ser el predeterminado |
| RF-07 | Funcional | Blando | Opcional; 16,7 ms es la meta de fluidez | Cambie la meta de fotogramas |
| RF-08 | Técnico | Blando | Medio para no bloquear el frame (ADR 0018) | Otra estrategia dé la misma fluidez |
| RF-09 | Funcional | Duro | Nubes locales y remotas (P6) | — |
| RF-10 | Funcional | Duro | Funciones de producto | — |
| RF-31 | Funcional | Duro en su fin (sin saltos visibles); blandos el «por frame» (propietario, 18-11-2026) y la cola | Suavidad visual y tiempo de carga; la cola bajo la separación queda pendiente de medir | La medida de la cola muestre que no cabe o no compensa |
| RF-11 | Funcional | Duro | Integrador, resolución del propietario (ADR 0026) | — |
| RF-12–RF-15 | Funcional | Duro | Superficie de la API para el integrador | — |
| RF-20, RF-21 | Funcional | Duro | Entradas y fusión del conversor | — |
| RF-22 | Funcional | Duro | Mezclar CRS exige reproyección (ADR 0021) | — |
| RF-23 | Técnico | Duro | Resolución del propietario; sustenta RF-02 y la fusión | Otra técnica dé celdas coincidentes |
| RF-24 | Funcional | Duro | Sin pérdida de metadatos LAS (ADR 0022) | — |
| RF-25 | Funcional | Duro | Fallar tras horas por falta de disco es un fallo de producto; la cifra de la estimación es revisable (propietario, 19-11-2026) | — |
| RF-26 | Técnico | Blando | Mecanismo de identidad de checkpoint | Otro mecanismo detecte fuentes cambiadas |
| RF-27 | Técnico | Blando | Límite del formato (ADR 0007) | El formato admita más atributos |
| RF-28 | Funcional | Blando | Refleja el alcance validado hoy (Majadas) | Se valide un tamaño mayor |
| RF-29 | Técnico | Blando | Apaño del límite de cuota de Firefox | Firefox deje de ser mejor esfuerzo o cambie la cuota |
| RF-30 | Funcional | Blando | Nubes densas y pequeñas, carga gradual y fusión entre nubes; los valores son referencias | El experimento #46 no mida mejora |
| RQ-01–RQ-05 | Funcional | Duro | Fluidez, escala y memoria acotada (propósito) | Cifras: cambie el equipo o la red de referencia |
| RQ-06 | Técnico | Blando | Objetivo; medido el 20-11-2026 (3,5 × en Albuera tras la fase B) | La fase A del [plan de temporales](plans/temporales-del-conversor.md) lo mida (aparcada, [#109](https://github.com/Mili-ssm/OctreeViewer/issues/109)) |
| RQ-07 | Técnico | Blando | Protege coste de conversión; cifra revisada por el propietario (ADR 0043) | Ver «Revisar si» del ADR 0043 |
| RQ-08 | Técnico | Duro | Un fichero sale igual se convierta donde se convierta: reproducibilidad y confianza en los datos (propietario, 19-11-2026) | — |
| RQ-09 | Funcional | Duro | Fidelidad de nivel de detalle; la tolerancia del 0,5 % es blanda (ADR 0034) | La tolerancia cueste más que lo que gana |
| RQ-10 | Funcional | Duro | Accesibilidad de la app pública | — |
| RQ-11 | Funcional | Duro | Demuestra la puerta de escala | — |
| CON-01 | Funcional | Duro | Alcance de plataformas fijado por el propietario | El propietario amplíe el alcance |
| CON-02 | Técnico | Blando | Sin exigir cabeceras del servidor (ADR 0024) | Los hilos wasm pasen a ser necesarios |
| CON-03 | Funcional | Duro | Licencia (legal) | — |
| CON-04 | Técnico | Duro | Resolución del propietario (ADR 0026) | Decisión del propietario |
| CON-05 | Funcional | Duro | Criterio de publicación del propietario | — |
| CON-06 | Funcional | Blando | Inglés como único idioma mientras nadie pida otro; evita montar traducción antes de la 1.0 (propietario, 19-11-2026) | Se plantee traducir la UI o la API |
| CON-07 | Técnico | Blando | Atomics requieren nightly (ADR 0011, 0024) | Estabilice `build-std` con atomics |
| CON-08 | Técnico | Blando | Límite práctico del navegador | Se valide la conversión web a mayor escala |
| CON-09 | Técnico | Blando | Elección de implementación (ADR 0025) | Una dependencia externa sea mejor |
| CON-10 | Técnico | Blando | Cada ADR citado tiene su propia razón (propietario, 19-11-2026) | Un ADR citado se sustituya |
| ~~**Orden de filas de la fuente dentro de cada bloque**~~ (`crates/viewer_format/src/contracts.rs:11,28`; `occupied_point_block.rs`, `occupied_cell_index.rs` en `viewer_core`) | Técnico | Blando | **Retirado** (propietario, 14-11-2026, [ADR 0041](adr/0041-orden-de-filas-libre-por-bloque.md)): se cumplió la condición de revisión; el orden Morton por bloque, cuando reduce la geometría, deja el `.oct` un 35 % más pequeño en Belvedere v7.5 ([registro](records/benchmarks/OQ09_MORTON_ORDER_14-11-2026.md)). La estimación previa (0,63 %) solo contaba quitar el índice de filas | Ver «Revisar si» del ADR 0041 |
| **Instancia de 16 B** (ADR 0035) | Técnico | Blando | Medio de la ruta de celdas | Cambie la compactación o la oclusión |
| **Pool de celdas de 512 MiB** (ADR 0040) | Técnico | Blando | Medio dentro de la GPU mínima de 4 GB | Un adaptador objetivo no lo admita |
| **Presupuesto de CPU de 512 MiB en wasm** (ADR 0037) | Técnico | Blando | Medio para acotar memoria wasm | Se mida que un presupuesto mayor no cuesta memoria |

## Preguntas abiertas

| Id | Pregunta | Por qué se aplaza | Revisar cuando |
| --- | --- | --- | --- |
| OQ-01 ([#21](https://github.com/Mili-ssm/OctreeViewer/issues/21)) | Dónde se publican la app y la librería (GitHub Pages o servidor/CDN propio) | Sin decidir por el propietario | La API cubra RF-10 a RF-15 |
| OQ-02 ([#22](https://github.com/Mili-ssm/OctreeViewer/issues/22)) | Métricas frente a Potree 2 y COPC | Basta paridad cualitativa por ahora | RQ-11 superado |
| OQ-03 ([#23](https://github.com/Mili-ssm/OctreeViewer/issues/23)) | Avisos upstream de seguridad de `las`/`laz` (README, prioridad 9) | Decisión del 28-10-2026: más adelante | Antes de publicar la 1.0 (propuesto) |
| OQ-04 ([#24](https://github.com/Mili-ssm/OctreeViewer/issues/24)) | Techo de temporales definitivo | RQ-06 medido el 20-11-2026: Albuera 11,1 × el LAZ en `dc98e5a` y 3,5 × con spools comprimidos ([registro](records/benchmarks/TEMPORALES_CLI_FASE_B_20-11-2026.md)) | Fase A del [plan de temporales](plans/temporales-del-conversor.md), aparcada ([#109](https://github.com/Mili-ssm/OctreeViewer/issues/109)) |
| OQ-05 | ~~Compresión de cadenas de nodos con un solo hijo (propietario, 02-11-2026)~~ | Rechazada en [ADR 0030](adr/0030-jerarquia-paginada-por-anclas.md): 6 y 9 nodos con un solo hijo; ahorraría < 6 KB | Más del 1 % de nodos con un solo hijo |
| OQ-06 | ~~Direccionamiento compacto de nodos: nivel `u8` + camino relativo `u16` (5 niveles × 3 bits) con nodos ancla de prefijo completo cada 5 niveles (propietario, 02-11-2026)~~ | Adoptado en [ADR 0030](adr/0030-jerarquia-paginada-por-anclas.md): nodos de página por (profundidad relativa `u8`, camino `u16`) bajo un ancla de prefijo completo | — |
| OQ-07 ([#25](https://github.com/Mili-ssm/OctreeViewer/issues/25)) | Profundidad del visor por encima de 24: claves `u64` en CPU y posiciones relativas a un ancla cercana en GPU (WGSL no tiene `u64`) | Majadas y Belvedere llegan a ~22 y las nubes locales ya tienen raíz ajustada | Una nube real necesita una profundidad mayor de 24 (R3 se cerró el 14-11-2026 sin necesitarla) |
| OQ-08 | ~~No dibujar celdas ocultas: HZB en dos pasadas por página (Tarea 16), raymarching por píxel o un híbrido ([opciones](records/benchmarks/R3_OCCLUSION_OPTIONS_05-11-2026.md); propietario, 05-11-2026)~~ | Resuelta en [ADR 0036](adr/0036-hi-z-por-celda.md): Hi-Z por celda en dos fases, sin raymarching ([registro](records/benchmarks/R3_T16_OCCLUSION_05-11-2026.md)). La condición de revisión («la Tarea 16b o la 17 superan 16,7 ms en Majadas dentro de una hoja a 4 px») no se dio y R3 se cerró el 14-11-2026; cerrada por el propietario el 03-12-2026 | — |
| OQ-09 | ~~¿Debe conservarse el orden de filas de la fuente dentro de cada bloque en V7 final? El orden Morton quitaría el índice de fila por punto del códec de ocupación ([revisión, TF1](records/benchmarks/REVIEW_TECHNIQUES_13-11-2026.md#formato))~~ | Resuelta (propietario, 14-11-2026): requisito técnico blando; se mantiene el orden mientras el ahorro medido (0,63 %) no compense el coste ([catálogo](#catálogo-funcional-o-técnico-duro-o-blando-aceptado-19-11-2026)). **Revisada el mismo día** con la medida del orden híbrido (−35 % en el `.oct`, [registro](records/benchmarks/OQ09_MORTON_ORDER_14-11-2026.md)): V7 deja el orden libre por bloque y el escritor elige el más pequeño ([ADR 0041](adr/0041-orden-de-filas-libre-por-bloque.md)) | — |
| OQ-10 ([#18](https://github.com/Mili-ssm/OctreeViewer/issues/18)) | ~~¿Se prevé un visor nativo o sin cabeza? Decide si la política de LOD y de carga sale de `viewer_wasm` ([revisión, TA4](records/benchmarks/REVIEW_TECHNIQUES_13-11-2026.md#arquitectura-y-patrones))~~ | Resuelta (propietario, 19-11-2026): solo web por ahora; la política se queda en `viewer_wasm` | Aparezca una necesidad nativa o sin cabeza |
| OQ-11 ([#66](https://github.com/Mili-ssm/OctreeViewer/issues/66)) | ~~¿«Máximo un nivel de diferencia por frame» (RF-31, [ADR 0053](adr/0053-transiciones-de-un-nivel.md)) es literal, o el fin es que no se vean saltos? ([Q1](records/archive/retomar-18-11-2026.md#preguntas-de-requisitos-q1q5))~~ | Resuelta (propietario, 18-11-2026): el fin es la suavidad; se porta el experimento sin ventana y se juzga en la demo; si se ven saltos, vuelve la ventana. Predeterminado `contiguous` desde el 18-11-2026 (propietario, #66, tras #87); `window` se retira el 19-11-2026 (propietario, #66): las dos reglas acaban en la misma imagen en todas las pruebas, `window` tuvo el defecto #87 y conserva dos huecos sin arreglar, y el paso por nodo de la tarea 10 del [plan del ADR 0055](records/archive/adr-0055-rango-por-nodo.md) solo lo necesitaba ella | — |
| OQ-12 ([#67](https://github.com/Mili-ssm/OctreeViewer/issues/67)) | ~~¿Se retira el modo octante y el modo celda pasa a ser el predeterminado de la librería? ([Q2](records/archive/retomar-18-11-2026.md#preguntas-de-requisitos-q1q5))~~ | Resuelta (propietario, 18-11-2026): se retira tras validar la fase 2b en el navegador (validada por el propietario el 18-11-2026: se retira ya); el modo celda pasa a ser el predeterminado de la librería, con un ADR nuevo | [ADR 0056](adr/0056-se-retira-el-modo-octante.md) (retirado; se cierra #67 al fusionar) |
| OQ-13 ([#68](https://github.com/Mili-ssm/OctreeViewer/issues/68)) | ~~Cerca del ojo cada punto es un cubo suelto de 4–8 px con huecos: ¿es el aspecto buscado, o los cubos no deberían bajar del espaciado de la nube? ([Q3](records/archive/retomar-18-11-2026.md#preguntas-de-requisitos-q1q5))~~ | Resuelta (propietario, 18-11-2026): se mantiene el aspecto literal por defecto; el espaciado de la nube queda como opción del selector de tamaño mínimo ([evidencia en #68](https://github.com/Mili-ssm/OctreeViewer/issues/68)) | — |
| OQ-14 ([#69](https://github.com/Mili-ssm/OctreeViewer/issues/69)) | ~~Si el tramo contiguo de niveles no cabe en el pool de 512 MiB, ¿sube el objetivo de px de toda la nube o se amplía el pool? ([Q4](records/archive/retomar-18-11-2026.md#preguntas-de-requisitos-q1q5))~~ | Resuelta (propietario, 18-11-2026): sube el objetivo de px de toda la nube (R3-Q11), midiendo antes el caso real en Majadas. Medido el 18-11-2026: cabe, 361 MiB de pico a 1 px dentro de una hoja ([registro](records/benchmarks/R3_MAJADAS_RESIDENCIA_18-11-2026.md)) | — |
| OQ-15 ([#70](https://github.com/Mili-ssm/OctreeViewer/issues/70)) | ~~¿Se acepta el [ADR 0055](adr/0055-la-gpu-decide-el-nivel-la-cpu-la-residencia.md) y se revisan RF-31, R3-Q21 y el texto de R3-Q13 como propone el replanteamiento? ([Q5](records/archive/retomar-18-11-2026.md#preguntas-de-requisitos-q1q5))~~ | Resuelta (propietario, 18-11-2026): [ADR 0055](adr/0055-la-gpu-decide-el-nivel-la-cpu-la-residencia.md) aceptado | — |
| OQ-16 ([#80](https://github.com/Mili-ssm/OctreeViewer/issues/80)) | ~~En modo celda, ¿hasta qué nivel se residen los nodos que contienen el ojo? La regla de la GPU pide hasta el último nivel en puntos sin datos junto al recorte cercano ([medida](records/benchmarks/R3_RANGO_GEMELO_18-11-2026.md))~~ | Resuelta (propietario, 18-11-2026): el extremo fino del rango se limita por la distancia a la celda ocupada más cercana, midiendo antes su coste en páginas | — |
| OQ-17 ([#99](https://github.com/Mili-ssm/OctreeViewer/issues/99)) | ¿Se aceptan las puertas del ADR 0053 tal como las mide la fase 2c ([registro](records/benchmarks/R3_FASE2C_TRANSICIONES_19-11-2026.md)): espacial, 0 pares vecinos visibles con más de un nivel en Belvedere y 48–855 por simulación en el octree sintético del arnés; temporal, 280 saltos de más de un nivel dentro del nodo en una órbita de Belvedere y 62–1338 por simulación en el sintético; o se investiga antes de cerrar el [plan del LOD por celda](plans/nivel-pedido-y-lod-por-celda.md)? | El plan pide preguntar si la puerta no se cumple; el fin (RF-31) lo juzga el propietario en la demo | Responda el propietario |
