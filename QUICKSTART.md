# Codex - Quick Start Guide

## 🚀 Setup en 5 Minutos

### 1. Extrae el Proyecto

```bash
tar -xzf codex-project.tar.gz
cd codex-project
```

### 2. Compila (Necesitas Rust 1.75+)

```bash
cargo build --release
```

Los binarios estarán en `target/release/`:
- `codex-server` - Servidor (GPU machine)
- `codex` - Cliente (tu PC)

### 3. Configurar el Servidor (Máquina con GPUs)

```bash
# 1. Instala Ollama
curl -fsSL https://ollama.com/install.sh | sh

# 2. Descarga el modelo
ollama pull april-v1.6
# O si prefieres:
# ollama pull glm-4-7b-flash

# 3. Inicia Ollama (se queda corriendo)
ollama serve
```

En otra terminal:

```bash
# 4. Inicia el servidor Codex
./target/release/codex-server

# Verás:
# [INFO] Starting Codex Server
# [INFO] WebSocket server listening on 0.0.0.0:8080
```

### 4. Ejecutar el Cliente (Tu PC Windows)

```bash
# Navega a tu proyecto
cd /path/to/tu/proyecto/rust

# Ejecuta codex (reemplaza la IP con la de tu servidor)
./target/release/codex --server ws://192.168.1.100:8080

# O si servidor y cliente están en la misma máquina:
./target/release/codex
```

### 5. ¡Empieza a Codear!

Una vez dentro verás la TUI:

```
╭─ CODEX • No Session • Press Ctrl+C to quit ───╮
│                                                │
│  Welcome to Codex!                             │
│  Connect to a workspace to begin.             │
│                                                │
├────────────────────────────────────────────────┤
│ ▸ Type your message...                        │
├────────────────────────────────────────────────┤
│ ● Ready                                        │
╰────────────────────────────────────────────────╯
```

Escribe tu primer mensaje:

```
Add PWM support to the motor driver
@src/motor.rs
```

El agente:
1. Leerá el archivo
2. Entenderá el contexto
3. Generará el código
4. Te mostrará los cambios
5. Pedirá tu aprobación
6. Ejecutará las modificaciones

## 🎯 Comandos Útiles

```
/mode rust_embedded    - Modo Rust embedded
/mode typescript       - Modo TypeScript
/mode debug           - Modo debugging
/mode architect       - Modo planning (solo lectura)

/sessions             - Ver todas las sesiones
/new proyecto-x       - Nueva sesión
/clear                - Limpiar chat
/stop                 - Detener generación

@src/main.rs          - Mencionar archivo
```

## 🎨 Atajos de Teclado

- `Ctrl+C` - Salir
- `Ctrl+N` - Nueva sesión (TODO)
- `Ctrl+S` - Cambiar sesión (TODO)
- `Ctrl+M` - Cambiar modo (TODO)
- `Enter` - Enviar mensaje
- `@` - Autocompletado de archivos (TODO)
- `/` - Paleta de comandos (TODO)

## 🔧 Configuración Avanzada

### Servidor

Copia el ejemplo y edita:

```bash
cp server.example.toml ~/.config/codex/server.toml
```

```toml
[llm]
provider = "ollama"
base_url = "http://localhost:11434"
model = "april-v1.6"
temperature = 0.2
max_tokens = 4096

[server]
host = "0.0.0.0"
port = 8080
```

### Cliente

Copia el ejemplo y edita:

```bash
cp client.example.toml ~/.config/codex/client.toml
```

```toml
[connection]
server_url = "ws://192.168.1.100:8080"

[ui]
theme = "default"

[modes]
default = "rust_embedded"
```

## 📝 Ejemplos de Uso

### Ejemplo 1: Añadir Funcionalidad

```
You: Add PWM control to motor.rs with 50Hz frequency
     @src/motor.rs