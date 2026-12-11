# OCR endpoint (`POST /api/ocr`)

Dedicated text-extraction endpoint for **images and PDFs**. A plain HTTP
endpoint with no client coupling — **any blazer client can reuse it** (document
editors, desktop apps, or any tool that needs "image → text").

> Not to be confused with the agent's `image_analysis` **tool**. That one lets a
> text-only agent model delegate a visual question to a vision LLM. `/api/ocr` is
> product OCR: pure transcription, no agent loop, no tool-calling.

## Request

```jsonc
POST /api/ocr
{
  "images": ["data:image/png;base64,…"], // images, or a raw data:application/pdf URL
  "image":   "data:image/png;base64,…",   // convenience single-image field (merged into images)
  "prompt":  "Transcribe all text in this image.", // optional override
  "temperature": 0.1                        // optional; defaults low for determinism
}
```

Complete PDFs can be sent raw as `data:application/pdf;base64,…`. Blazer stages
them in a directory shared with the full `glmocr` container, which rasterises and
parses the document natively. Image inputs and client-rasterised page selections
continue through the configured llama.cpp OCR provider.

## Response

```jsonc
{
  "text": "all pages joined with blank lines",
  "pages": [{ "text": "page 1" }, { "text": "page 2" }],
  "provider_id": "ocr",
  "model": "ocr-model"
}
```

## Backend / configuration

Routes to a dedicated **`ocr_provider`** (config `[backend].ocr_provider`),
falling back to `vision_provider`, then the active provider. Point it at a
vision/OCR model exposing an OpenAI-compatible API:

```toml
[backend]
ocr_provider = "ocr"

[providers.ocr]
provider   = "openai_compat"
source     = "lan"
base_url   = "http://ocr:8080/v1"
model_name = "ocr-model"
models     = ["ocr-model"]
context_size = 16384
temperature  = 0.1
max_tokens   = 8192
top_p        = 0.95
stop_sequences = []
vision_supported = true   # REQUIRED — without it the server drops the image
```

`base_url` and `context_size` are the only fields a provider block must carry.
Everything else in that example has a default, and the sampling keys are
optional on purpose: when `temperature`, `max_tokens`, `top_p` or
`stop_sequences` are absent, the request omits them and the provider applies its
own default.

A file that exists but fails to parse is the trap: the server does not start
with half of it. It logs `CONFIG PARSE FAILED` with the reason and runs on the
built-in defaults, so every provider, model and OCR setting written in that file
is ignored until the file parses again.

`vision_supported = true` is what tells blazer to actually forward the image to
the model.

The endpoint is **engine-agnostic**: swapping one OCR model for another is just
a `base_url` change — clients never notice.

### A reference deployment

An OCR model runs as an `ocr` container on a GPU box
(`ggml-org/llama.cpp:server-cuda`, a quantised GGUF + mmproj,
`-ngl 99 --ctx-size 8192 -np 1 --flash-attn on --temp 0.1`), on the server's
Docker network so blazer reaches it at `http://ocr:8080/v1`. A small OCR model
like this one uses ~2.4GB VRAM.

> **`--flash-attn on` matters:** with it *off* the attention buffer balloons VRAM
> from ~2.4GB to ~6.7GB on this model, with no quality difference. (The upstream
> notes suggest disabling FA, but it works fine here.)
