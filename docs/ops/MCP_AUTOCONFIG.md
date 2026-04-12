# MCP Auto-Config

Blazer usa una TUI como interfaz principal. La forma preferida de configurar MCP es mediante slash commands desde la propia TUI.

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
