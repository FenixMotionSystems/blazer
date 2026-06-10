# MCP Auto-Config

Blazer usa una TUI como interfaz principal. La forma preferida de configurar MCP es mediante slash commands desde la propia TUI.

## Estado real del runtime

- `stdio`: soportado de punta a punta hoy.
- `http` / `sse`: la configuración existe y se persiste, pero el runtime compartido todavía no los conecta de verdad. Si se configuran, el error actual debería dejarlo claro.

Si quieres usar un MCP potente hoy mismo, como uno de KiCad, la ruta recomendada es empaquetarlo como servidor `stdio`.

## Topologías MCP que queremos soportar

No todos los MCP deben vivir en el mismo sitio:

- **Server-side MCP**: buenos para servicios compartidos, headless y ligeros.
  Ejemplos: docs, GitHub, buscadores, indexadores, automatizaciones de backend, utilidades de servidor.
- **Client-side / app-local MCP**: mejores cuando dependen de software pesado o UI local.
  Ejemplos: KiCad, CAD, DCC, herramientas creativas, automatización del navegador local, integración con apps instaladas en el PC.

Regla práctica:
- si el MCP depende de un binario/servicio que tiene sentido en el host compartido, puede vivir en `blazer-server`
- si el MCP depende de software grande instalado en la máquina del usuario o de una sesión gráfica local, debe vivir en el **core embebido por la app cliente** (TUI/Tauri/Hypr-Link), no en el server remoto

Hoy el camino más maduro es:
- `stdio` local para MCPs cliente-side
- `stdio` headless para MCPs server-side

`http/sse` siguen siendo una siguiente fase del runtime compartido.

## Ruta de config

La configuración persistente vive en:

`~/.blazer/mcp.json`

## Comandos recomendados

- `/mcp`
- `/mcp registry`
- `/mcp file`
- `/mcp reload`
- `/mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]`
- `/mcp add http <name> <url>`
- `/mcp add sse <name> <url>`
- `/mcp remove <name>`
- `/mcp connect <name>`
- `/mcp disconnect <name>`
- `/mcp restart <name>`
- `/mcp resources [name]`
- `/mcp prompts [name]`

## Ejemplos

```text
/mcp add stdio fs npx your-mcp-server /ruta/al/proyecto
/mcp add stdio github uvx your-mcp-server --env GITHUB_TOKEN=xxx
/mcp add http docs https://localhost:8081/mcp
/mcp add sse remote https://localhost:3000/sse
/mcp reload
```

## Guía para agentes

Si el usuario pide añadir un MCP nuevo:

1. Consulta `host_capabilities("mcp")` para ver la ruta de config, la documentación disponible y la sintaxis soportada.
2. Si el usuario está interactuando con la TUI, prioriza indicar o usar la ruta `/mcp add ...`.
3. Si estás en un entorno con herramientas de archivo y el usuario quiere que lo dejes preparado automáticamente, puedes editar `~/.blazer/mcp.json` directamente.
4. Después de editar el JSON a mano, aplica los cambios con `/mcp reload`.

## Formato mínimo

```json
{
  "mcpServers": {
    "example": {
      "name": "example",
      "server_type": "stdio",
      "command": "npx",
      "args": ["your-mcp-server"],
      "env": {}
    }
  }
}
```

Usa `server_type = "http"` o `server_type = "sse"` junto con `url` para transportes remotos.
