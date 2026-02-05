# test/ — Archivos de prueba para Codex

Carpeta de ejercicio para las herramientas del agente durante desarrollo.

## Archivos

| Archivo | Propósito |
|---|---|
| `main.rs` | CLI con comandos greet/add/fib — buena diana para edits |
| `lib.rs` | Funciones matemáticas con tests — buena para busca/lee |
| `config.toml` | Configuración TOML — prueba de lectura de archivos de config |
| `README.md` | Este archivo |

## Pruebas rápidas en el TUI

```
lee test/main.rs            → ReadFile real (lee desde disco)
busca TODO                  → Search (ripgrep en el proyecto)
edita test/main.rs          → EditFile con aprobación (mockup)
@test/                      → @ mention popup filtra archivos
```

## Notas

- `main.rs` tiene un `fibonacci` recursivo sin memoización — buena oportunidad para pedir optimización al agente.
- `lib.rs` tiene dos `TODO` que aparecen en búsquedas.
- `config.toml` apunta a Ollama por defecto; ajusta `endpoint` y `model` según tu setup local.
