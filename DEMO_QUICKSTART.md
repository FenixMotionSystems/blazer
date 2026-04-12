# 🚀 Prueba el Demo en Windows AHORA

## Pasos Super Rápidos

### 1. ¿Tienes Rust?

```powershell
# Comprueba si lo tienes
cargo --version

# Si no lo tienes, descarga e instala desde:
# https://rustup.rs
# Descarga rustup-init.exe y ejecútalo
# Reinicia la terminal después
```

### 2. Extrae el Proyecto

```powershell
# Extrae el archivo
tar -xzf codex-project.tar.gz
cd codex-project
```

### 3. Lanza el Demo

**Opción A - Script Batch (doble click)**:
```
demo.bat
```
Simplemente haz doble click en `demo.bat` en el explorador de archivos.

**Opción B - PowerShell**:
```powershell
.\demo.ps1
```

**Opción C - Manual**:
```powershell
cargo build --release --features demo
.\target\release\codex.exe --demo
```

## ¡Eso es Todo!

Verás una UI hermosa como esta:

```
╭─ CODEX • esp32-motor • rust_embedded • Demo Mode ──╮
│                                       You • 11:24   │
│               ┌──────────────────────────────┐      │
│               │ Add PWM to motor.rs          │      │
│               └──────────────────────────────┘      │
│                                                     │
│  Assistant • 11:24                                  │
│  ┌───────────────────────────────────────────────┐ │
│  │ I'll add PWM functionality...                 │ │
│  │                                               │ │
│  │ ╭─ ✓ read_file ─────────── 450ms ─╮         │ │
│  │ ╰───────────────────────────────────╯         │ │
│  └───────────────────────────────────────────────┘ │
│                                                     │
│  ▸ Type your message...▏                           │
├─────────────────────────────────────────────────────┤
│ ● 2450/16384 tok • Demo Mode                       │
╰─────────────────────────────────────────────────────╯
```

## Prueba Estos Comandos

Escribe en el input:

- `help` - Ver comandos disponibles
- `example` - Ver conversación completa con tools
- `tool` - Ver ejecución de herramienta animada
- `thinking` - Ver bloque de pensamiento
- Cualquier texto - Ver cómo se renderiza

## Atajos

- **Ctrl+C** - Salir
- **Ctrl+T** - Expandir/colapsar thinking
- **Ctrl+H** - Ayuda rápida
- **Enter** - Enviar mensaje

## ¿Problemas?

### "cargo: command not found"
→ Instala Rust desde https://rustup.rs y reinicia la terminal

### "error: linking with `link.exe` failed"
→ Instala Visual Studio Build Tools:
   https://visualstudio.microsoft.com/downloads/
   Selecciona "Desktop development with C++"

### La UI se ve rota
→ Usa Windows Terminal (mejor que cmd.exe):
   ```powershell
   winget install Microsoft.WindowsTerminal
   ```

### Compilación lenta
→ Es normal la primera vez (2-5 minutos)
→ Las siguientes compilaciones son mucho más rápidas

## Next Steps

Si te gusta la UI y quieres el sistema completo:

1. Lee `WINDOWS.md` para setup completo
2. Lee `README.md` para entender la arquitectura
3. Lee `docs/roadmaps/TODO.md` para ver qué falta por implementar

## Modificar el Demo

Para cambiar los mensajes o añadir nuevos escenarios:

1. Edita `crates/codex-client/src/demo.rs`
2. Busca la función `generate_mock_response`
3. Añade tu lógica
4. Recompila: `cargo build --release --features demo`

Para cambiar colores:

1. Edita `themes/default.toml`
2. Cambia los valores RGB
3. Recompila

---

**¡Disfruta probando la UI!** 🎨

Si encuentras bugs o tienes sugerencias de diseño, anota tus ideas para cuando implementes el resto del sistema.
