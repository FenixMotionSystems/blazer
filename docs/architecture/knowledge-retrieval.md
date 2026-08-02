# Recuperación de conocimiento (RAG)

**Estado:** implementado 2026-08-02

`knowledge_search` no contesta preguntas: **devuelve pistas**. El modelo las usa
para decidir qué abrir después con `knowledge_read`. Todo lo que sigue está
diseñado alrededor de esa idea, y varias decisiones sólo tienen sentido con ella
delante — si el resultado es un lote para orientar lecturas, lo que importa es
que el chunk bueno **esté en el lote**, no que salga el primero. Es recall, no
precisión en la cabeza.

## Las dos búsquedas

El store corre **las dos mitades y las fusiona** con reciprocal rank fusion
(BM25 + vectorial, nativo de LanceDB):

| | acierta en | falla en |
|---|---|---|
| **Vectorial** | vocabulario distinto — "dispositivos físicos" encuentra un documento que dice "surfaces" | **tokens raros**: los comprime junto a todo lo demás |
| **BM25** | nombres propios, formatos, identificadores | paráfrasis: no encuentra lo que no se nombra |

Fallan en direcciones opuestas, y ese es el motivo de tenerlas juntas. Lo raro
es lo que más señal lleva en documentación técnica, y es precisamente lo que un
embedding tira. Medido sobre 4.269 chunks de un proyecto real:

| consulta | sólo vectorial | híbrido |
|---|---|---|
| decompilación con `ILSpy` | 23 | **4** |
| estado del importador de SimHub | fuera de los 200 | **3** |
| presupuesto de memoria del volante | no aparecía | **2** |

El tercero es el más ilustrativo: ese chunk **estaba indexado todo el tiempo**.
La respuesta era una tabla de presupuesto, y las tablas pierden contra la prosa
cuando la pregunta está parafraseada.

Hay un test que lo verifica contra un embedder real
(`crates/blazer-rag/tests/real_embedder.rs`); se salta solo si no se le dan
`BLAZER_RAG_E2E_URL` y `BLAZER_RAG_E2E_DOCS`.

**Degrada, no rompe.** Sin índice BM25, con consulta vacía, o si la consulta
híbrida falla, cae a vectorial pura. Un store creado antes de este cambio sigue
funcionando sin tocarlo.

## Qué no esperar

- **Los resúmenes puntúan por debajo de los pasajes concretos.** Un párrafo de
  introducción o una tabla comparativa son abstractos; la consulta hace match
  con lo concreto. Por eso una pregunta amplia ("qué tipos de X hay") necesita
  más `top_k` que una estrecha, y por eso el defecto es 12 y no 5.
- **No encontrar algo no prueba que no esté.** Es la forma en que una búsqueda
  engaña, y la descripción de la tool lo dice explícitamente.
- **Un identificador que ya conoces se encuentra antes con `grep`.** Esta
  herramienta es para cuando no sabes cómo lo llama el proyecto.

## Aislamiento: `IndexKey(proyecto, scope)`

Una tabla por clave, y el nombre lleva un **hash FNV-1a estable de las entradas
exactas**.

El slug crudo no vale como identidad: `slugify` pliega `"Fenix Mixer"`,
`"Fénix-Mixer"` y `"fenix.mixer"` sobre el mismo `fenix-mixer`, y un host que no
sea el servidor (uno local, indexando por nombre de carpeta) no garantiza
unicidad ninguna. Dos proyectos compartiendo tabla es el peor fallo disponible:
no salta nada, la búsqueda sigue funcionando y contesta con los documentos del
otro repositorio.

FNV y no `DefaultHasher` **a propósito**: ese valor acaba siendo un nombre de
directorio en disco, y la salida de `DefaultHasher` no es estable entre
versiones de Rust — una actualización de toolchain dejaría huérfano cada índice.
Un test fija el dígito para que cambiar el algoritmo tenga que ser deliberado.

**Scopes:** `knowledge` (documentación del proyecto) y `memory` (notas y
decisiones del agente). Van separados porque responden a preguntas distintas y
una nota suelta nunca debe contestar una pregunta sobre el código.
`knowledge_search` consulta **ambos en una sola llamada** —hacer que el agente
adivine cuál mirar le costaría un turno— pero los devuelve en secciones
etiquetadas: lo que el modelo necesita es **procedencia**, no dos herramientas.
La memoria se lleva un cuarto del lote (tope 5): debe informar la respuesta, no
taparla.

## Troceado

Cortar por presupuesto de bytes parte palabras: `"hola"` llega como `"ho"`. El
corte baja una escalera de fronteras — **párrafo → línea → frase → cláusula →
palabra** — y sólo entonces corta duro (base64, una línea minificada, una URL).

Cada nivel tiene su relleno mínimo propio, porque un trozo corto sólo compensa
si la frontera aporta algo: un salto de párrafo es una unidad semántica real y
merece tomarse al 25% del presupuesto; una frontera de palabra no aporta nada
extra y tiene que caer cerca del final.

Detalles que importan:

- **Fin de frase exige espacio detrás**, o `v1.2` y `main.rs` se leen como final
  de frase y el corte cae dentro del número de versión.
- **Cada ventana repite su cabecera**, salvo que la cabecera se coma el
  presupuesto que debe etiquetar. Antes sólo la primera la llevaba, así que un
  chunk recuperado de la mitad de una sección llegaba sin decir de dónde era.
- **Una cabecera sin cuerpo se fusiona con la sección siguiente** como miga de
  pan. Sola se convertía en un chunk que puntuaba alto en cualquier consulta del
  tema (es *todo* título) sin contestar nada: una plaza del lote desperdiciada.

`truncate_on_boundary` aplica la misma escalera a cualquier texto que se recorte
antes de llegar al modelo. Ahí la regla se invierte: truncar ocurre **una vez y
no se reanuda**, así que un corte corto y limpio siempre gana a uno largo y
roto, y cuando la escalera se agota retrocede a la última palabra entera.

## El techo del embedder

**Lo que limita el tamaño de chunk es el batch físico, no el contexto.**
llama.cpp recorta `n_ubatch` a `n_batch`, y `-b` vale **2048** por defecto.
Subir `--ctx-size` (o `-ub` a solas) no cambia nada:

```
input (7503 tokens) is too large to process.
increase the physical batch size (current batch size: 2048)
```

Medido contra granite-embed: 2003 tokens pasan, 2600 falla. De ahí que
`DEFAULT_MAX_CHUNK_TOKENS` sea 1024 — la mitad del batch de un servidor sin
tocar. Se sube con `BLAZER_RAG_MAX_CHUNK_TOKENS` cuando el servidor arranque con
un `-b`/`-ub` acorde, pero **con cuidado**: un modelo de embeddings
bidireccional reserva un buffer de atención cuadrático en `-ub`.

**Un chunk denso ya no tira el documento entero.** `CHARS_PER_TOKEN` es una
estimación y las estimaciones fallan en la cola — una tabla de números puede ser
el doble de densa que la prosa. Antes ese error se propagaba y el documento
desaparecía del índice **en silencio**, porque seguía listado por nombre. Ahora
el rechazo se acota: se reintenta de uno en uno para localizar al culpable y
sólo a ése se le recorta. Si el embedder rechaza hasta un trozo pequeño, sigue
fallando alto — eso ya no es un problema de tamaño.

## Coste de ingesta

**Es lineal en el número de documentos, y no lo era.** Cada upsert borra las
filas de la fuente que reemplaza, y ese borrado escanea la tabla entera: con N
documentos, cada uno pagaba por todos los anteriores. Medido con un embedder de
juguete, para cronometrar sólo el almacenamiento:

| documentos | antes | ahora |
|---|---|---|
| 200 | 97 ms/doc | ~6 ms/doc |
| 400 | 120 ms/doc | ~6 ms/doc |

Que el coste **por documento** se doblara al doblar el corpus es la señal de que
era cuadrático. El store lleva ahora qué fuentes contiene cada tabla —sembrado
de la propia tabla la primera vez que se toca, así que un proceso recién
arrancado nunca se equivoca— y se salta el borrado cuando la fuente no está. Un
índice escalar sobre `source` se probó primero y **no sirvió**: las filas
añadidas después de crear el índice no entran en él hasta un `optimize`.

Asume **un solo escritor por store**, que es lo que hace Blazer. Si dejara de
serlo, el precio de equivocarse son filas duplicadas de una fuente, que la
siguiente reingesta de esa fuente limpia.

En un backfill real la ganancia es menor de lo que sugiere ese banco —217
documentos pasaron de 206s a 186s— porque **el cuello es el embedder**, no el
disco. Lo que importa es la forma: lo cuadrático ya no acecha con un corpus
varias veces mayor.

## Referencias

- `crates/blazer-rag/src/chunk.rs` — escalera de corte y truncado
- `crates/blazer-rag/src/store.rs` — `IndexKey`, híbrido, índice BM25
- `crates/blazer-rag/src/engine.rs` — presupuesto de chunk e ingesta tolerante
- `crates/blazer-server/src/knowledge_search_impl.rs` — secciones etiquetadas
- `crates/blazer-server/src/agentes.rs` — backfills de conocimiento y memoria
