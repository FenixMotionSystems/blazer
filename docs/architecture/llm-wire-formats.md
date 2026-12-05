# Formatos de API de LLM en Blazer

**Estado:** implementado 2026-08-01

Blazer habla **tres formatos de cable**. No son variantes de uno solo: se
eligen por nombre en `ProviderKind::from_str`, y cada uno tiene su cliente.

| Formato | `provider` en config | Cliente | Endpoint |
|---|---|---|---|
| OpenAI Chat Completions | (por defecto) | `OpenAiCompatClient` | `{base}/chat/completions` |
| Anthropic Messages | `anthropic`, `anthropic_compat` | `AnthropicCompatClient` | `{base}/v1/messages` |
| OpenAI Responses | `responses`, `openai_responses`, `codex` | `OpenAiResponsesClient` | `{base}/responses` |

## Por qué los tres, y no uno

Chat Completions **no está deprecado**. OpenAI recomienda Responses para
proyectos nuevos, pero lo que sí muere es la Assistants API (26-ago-2026). Y es
el único formato que hablan *todos* los runtimes locales: llama.cpp, vLLM,
SGLang y cualquier relay compatible.

Anthropic Messages va en dirección contraria a lo que suele suponerse:
**llama.cpp lo implementó en enero de 2026** (PR #17570) precisamente para que
Claude Code y clientes compatibles funcionen contra modelos locales. SGLang
también lo tiene, aunque con fallos conocidos (se traga los bloques de
razonamiento; emite `text_delta` sobre un `tool_use` abierto y rompe el SDK).

Responses es obligatorio para GPT-5 y para llegar a modelos vía suscripción de
ChatGPT. vLLM lo soporta; **llama.cpp no** (issue #19138 abierta).

Conclusión: ninguno de los tres cubre a los otros dos.

## Lo que cambia de verdad entre ellos

### Turnos y sistema

- **Chat Completions**: todo en `messages`, el sistema como un mensaje más.
- **Anthropic**: `messages` + `system` como campo aparte.
- **Responses**: `input` para los turnos, `instructions` para el sistema. Los
  turnos de asistente usan `output_text` y el resto `input_text`; mandar el tipo
  equivocado para el rol es un error.

### Fin de turno

- **Chat Completions**: se infiere de `[DONE]` más un `finish_reason`.
- **Responses**: evento terminal explícito. `response.completed` trae el `usage`,
  y `response.incomplete` **dice por qué** en `incomplete_details.reason`. Es la
  única de las tres que distingue "terminó" de "lo cortaron y por esto".

### Razonamiento

Aquí está el patrón más importante, y es común a los tres proveedores:

> **Si no pides explícitamente el resumen, el razonamiento se factura y no se
> devuelve.**

- **Anthropic**: `thinking: {type: "adaptive", display: "summarized"}`. El
  `display` es opt-in y por defecto viene **omitido** en la familia 5, así que
  sin él los bloques llegan vacíos. La cadena cruda no se devuelve nunca.
- **OpenAI Responses**: `reasoning: {effort, summary: "auto"}`. Sin `summary`,
  igual.
- **Google Gemini**: `thinkingConfig: {includeThoughts: true, ...}`. Sin
  `includeThoughts`, igual.

Tres proveedores independientes, el mismo default hostil. Blazer los pide
siempre (`crates/blazer-common/src/reasoning.rs`).

### Niveles de esfuerzo

Un nivel abstracto (`none|minimal|low|medium|high|xhigh|max`) se traduce por
proveedor. Detalles que muerden:

- **Anthropic**: `budget_tokens` está deprecado desde 4.6 y **devuelve 400 desde
  4.7**. Los modelos adaptativos llevan el nivel en `output_config.effort`, que
  es un campo *separado* de `thinking` — `adaptive` decide **si** pensar, el
  effort dice **cuánto**. Desactivar debe ser explícito (`{type: "disabled"}`),
  porque omitir `thinking` ejecuta adaptive; y `disabled` solo se acepta con
  effort `high` o menor. Fable 5 siempre piensa y rechaza la forma explícita.
- **OpenAI**: `xhigh` existe desde GPT-5.2; 5.1 cambió `minimal` por `none`.
  DeepSeek-v4 devuelve **400** ante un `"none"` literal, así que "desactivar"
  se implementa **omitiendo** el campo.
- **Gemini**: Gemini 3 usa `thinkingLevel` (nombres), anteriores
  `thinkingBudget` (tokens). Los niveles varían por variante: flash llega a
  `minimal`, pro empieza en `low`, pro-image solo acepta `high`.
- **llama.cpp local**: on/off vía `chat_template_kwargs.enable_thinking` y, si
  la plantilla lo soporta, una escalera propia en
  `chat_template_kwargs.reasoning_effort` — la que anuncia `/props`, o la de la
  ficha del modelo cuando la conocemos (Qwen4: `off`, `low`, `high`, `xhigh`, y
  no hay `medium`). Ver `docs/local-model-reasoning.md` (en inglés).
- **MiniMax m2.x**: es *thinking-only*. No expone ningún control.

Los niveles que se ofrecen en la UI salen de `valid_efforts_with_caps`, que
**consulta al endpoint antes que a la tabla escrita a mano**: un servidor
llama.cpp responde a `/props` diciendo si su plantilla tiene el toggle.

### Caché de prompt

- **Anthropic**: explícita. `cache_control: {type: "ephemeral"}` en bloques, máx.
  4 puntos, y cachea por prefijo exacto en orden de render (tools → system →
  messages). Blazer pone 2 puntos (fin de tools, fin de system) y deja 2 libres.
  Leer de caché cuesta ~1/10; **escribir cuesta más que leer fresco**, así que
  una caché que nunca se lee es una pérdida neta. Por eso se reportan
  `cache_read_input_tokens` y `cache_creation_input_tokens`, que vienen aparte
  de `input_tokens`.
- **OpenAI**: automática por prefijo. **Es independiente de `store`** — guarda
  tensores KV cifrados en GPU con expiración de 24h, sin texto crudo, y por eso
  es compatible con retención cero.

### Estado de la conversación

Responses guarda la conversación en el servidor por defecto (`store: true`, 30
días de retención) para poder encadenar con `previous_response_id`. **Blazer
manda `store: false`**: la transcripción ya es nuestra, y activar las dos cosas
partiría la fuente de verdad. No afecta a la caché.

## Autenticación

- **API key** en los tres, por cabecera.
- **ChatGPT (suscripción)**, **experimental y pendiente de permiso de OpenAI**:
  el código se queda, pero no se anuncia como disponible ni se presenta como
  ruta soportada hasta que OpenAI dé permiso. Es OAuth 2.0 + PKCE, adaptado de
  `codex-rs/login` (Apache-2.0). Callback en
  `http://localhost:1455/auth/callback` — el puerto es fijo porque la
  allow-list del emisor solo acepta ese. Para hosts sin navegador hay
  device-code, que **no es RFC 8628**: usa endpoints propios
  (`/deviceauth/usercode`, `/deviceauth/token`) y señala "aún no aprobado" con
  **403/404** en vez de un cuerpo `authorization_pending`. Una implementación del
  estándar abortaría el login en el primer sondeo.
- **Anthropic**: solo API key. El login por suscripción no se implementa; sus
  políticas no lo permiten.
- **Google**: AI Studio usa API key (`AIza…`); Vertex **no acepta API keys** —
  requiere service account, ADC u OAuth de Google Cloud. Blazer implementa AI
  Studio.

## Dónde vive cada cosa

- Traducción de razonamiento y caché: `crates/blazer-common/src/reasoning.rs`
- Clientes Chat Completions y Anthropic: `crates/blazer-common/src/llm.rs`
- Cliente Responses: `crates/blazer-common/src/responses.rs`
- Login de ChatGPT: `crates/blazer-common/src/chatgpt_oauth.rs`
- Niveles válidos por modelo: `valid_efforts_with_caps` en `llm.rs`
