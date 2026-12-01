# MCP Auto-Config

Blazer usa una TUI como interfaz principal. La forma preferida de configurar MCP es mediante slash commands desde la propia TUI.

## Estado real del runtime

- `stdio`: soportado de punta a punta. Blazer arranca el servidor como proceso
  hijo y le habla por la entrada y la salida estándar.
- `http`: soportado de punta a punta, con el transporte **Streamable HTTP** del
  protocolo: un POST por mensaje, respuesta en JSON o en eventos, y la sesión
  que el servidor abre en el saludo (`Mcp-Session-Id`) viajando en cada
  petición después.
- `sse`: es el nombre antiguo del mismo transporte remoto, y se acepta tal
  cual: una entrada `"type": "sse"` con su `url` conecta igual que `http`.

Un servidor remoto se supervisa como uno local: si deja de contestar, la
llamada falla, se anuncia en el chat («se ha caído») y se reintenta con
espera creciente; si vuelve, se anuncia que ha vuelto.

**OAuth todavía no.** Un servidor que exija un flujo OAuth (autorización en el
navegador, refresco de token) no se puede usar aún; para esos, espera al lote
siguiente. Lo que sí hay es una clave estática, que es lo que cubre esta guía.

## MCP remoto con clave

La clave **no se escribe en `mcp.json`**. Se escribe el nombre de la variable
de entorno que la tiene, y Blazer la lee al conectar:

```json
{
  "mcpServers": {
    "correo": {
      "type": "http",
      "url": "http://server:8081/mcp",
      "bearerTokenEnv": "BLAZER_MAIL_MCP_KEY"
    }
  }
}
```

Lo que pasa con eso:

- al conectar, Blazer lee `BLAZER_MAIL_MCP_KEY` del entorno del proceso que
  habla con el servidor (el de `blazer-server` en la web; el tuyo en la TUI) y
  manda `Authorization: Bearer <valor>` en cada petición;
- si la variable no está puesta, la conexión falla en el acto y el error dice
  cuál falta, en vez de mandar la petición sin clave y comerse un 401 sin
  explicación;
- el valor **nunca** se escribe en el fichero, ni en los logs, ni en una
  respuesta de la API, ni en la web: la configuración que se guarda lleva el
  nombre de la variable, y lo que se imprime va enmascarado.

Desde la web (Ajustes → MCP) el formulario pide el nombre y, si el servidor es
remoto, la URL y **la variable de la clave**, nunca la clave.

### Otras cabeceras

Para un servidor que pida otra cabecera en vez de `Authorization`, o además de
ella:

```json
{
  "mcpServers": {
    "privado": {
      "type": "http",
      "url": "https://mcp.ejemplo.com/mcp",
      "headers": { "X-Api-Key": "${BLAZER_PRIVATE_MCP_KEY}" }
    }
  }
}
```

`${VAR}` dentro de una cabecera se sustituye al conectar, así que el valor
sigue sin estar en el fichero. Una cabecera `Authorization` escrita a mano
manda sobre `bearerTokenEnv`.

### Comprobarlo

```text
/mcp add http correo http://server:8081/mcp
/mcp connect correo
/mcp
```

`/mcp add http` escribe la entrada con su `url` y sin clave; la variable se
añade a mano en `~/.blazer/mcp.json` (o desde Ajustes → MCP) y se recarga con
`/mcp reload`.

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

Usa `server_type = "http"` o `server_type = "sse"` junto con `url` para
transportes remotos, y añade `bearerTokenEnv` (o `headers`) si el servidor
pide una clave.

## Un servidor de mentira, para probar

Cualquier servidor MCP que hable Streamable HTTP vale. Para una prueba sin
depender de nadie, un `axum` o un `express` de veinte líneas que conteste
`initialize`, `tools/list` y `tools/call` basta: es exactamente lo que hacen
las pruebas de `crates/blazer-mcp` (`src/http_transport_tests.rs`), que
levantan el suyo en un puerto libre dentro de la propia prueba y no tocan
ningún servicio real.
