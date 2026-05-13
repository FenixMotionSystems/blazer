# Despliegue en server — Codex + llama.cpp (MI50)

## Hardware objetivo

| GPU | Dispositivo | Uso |
|-----|-------------|-----|
| AMD Radeon Vega 11 (iGPU, 2.6 GB) | — | Ignorar |
| AMD Radeon MI50 32 GB (gfx906) | renderDXXX | llama.cpp |
| Tesla P100 16 GB | renderDYYY | Otros servicios — NO tocar |

---

## 1. Identificar el renderD correcto de la MI50

La MI50 es un dispositivo ROCm gfx906. Ejecuta en server:

```bash
# Listar todos los renderD y sus GPUs asociadas
for card in /sys/class/drm/card*/; do
    drm=$(basename "$card")
    render=$(ls /sys/class/drm/${drm}/device/drm/ 2>/dev/null | grep render | head -1)
    vendor=$(cat /sys/class/drm/${drm}/device/vendor 2>/dev/null)
    device=$(cat /sys/class/drm/${drm}/device/device 2>/dev/null)
    echo "$drm -> /dev/dri/$render  vendor=$vendor device=$device"
done
```

Busca el que tenga `device=0x687f` (ID de la MI50/Vega20). El renderD asociado
es el que debes usar.

Alternativamente con `rocm-smi` si está instalado:

```bash
rocm-smi --showproductname
# busca la línea que diga "Radeon Instinct MI50"
```

O con `clinfo`:

```bash
clinfo | grep -A5 "Vega20\|MI50\|gfx906"
```

Una vez identificado (p.ej. `renderD129`), anota el índice ROCm de esa GPU:

```bash
# Listar orden de dispositivos ROCm (índice 0, 1, 2...)
ls /sys/class/drm/renderD*/device/vendor | xargs -I{} sh -c \
  'echo "$(basename $(dirname $(dirname {}))): $(cat {})"'
```

El índice `ROCR_VISIBLE_DEVICES` es la posición de la MI50 en esa lista
(0-based, contando solo GPUs ROCm/AMD).

---

## 2. Configurar variables de entorno

Crea el fichero `deploy/.env` (no lo comitees):

```bash
# Dispositivo renderD de la MI50 en server
MI50_RENDER_DEVICE=/dev/dri/renderD129   # <-- ajustar

# Índice ROCm de la MI50 (para aislarla de la P100 y la iGPU)
MI50_ROCR_INDEX=1                        # <-- ajustar según el paso anterior

# Nombre del fichero .gguf dentro de /srv/models/
LLAMA_MODEL=Qwen3.6-35B-A3B-IQ4_NL.gguf
```

---

## 3. Preparar el modelo GGUF

El modelo debe estar en `/srv/models/` en server (montado como volumen):

```bash
sudo mkdir -p /srv/models
# Descargar Qwen3.6-35B-A3B IQ4_NL (~20 GB) desde HuggingFace:
sudo huggingface-cli download \
    bartowski/Qwen3-35B-A3B-GGUF \
    Qwen3-35B-A3B-IQ4_NL.gguf \
    --local-dir /srv/models/

# O con wget si el modelo ya está en otra máquina:
# scp user@dev:/path/to/model.gguf /srv/models/
```

Asegúrate de que el nombre del fichero coincide con `LLAMA_MODEL` en `.env`.

---

## 4. Construir la imagen de codex-server

Desde el directorio raíz del repo en server (o después de hacer `git pull`):

```bash
cd /home/user/proyectos/codex
docker compose -f deploy/docker-compose.yml build codex-server
```

La compilación Rust tarda ~5-10 min la primera vez. Las siguientes serán mucho
más rápidas gracias a la caché de capas de Docker.

---

## 5. Arrancar los servicios

```bash
cd /home/user/proyectos/codex/deploy
docker compose up -d
```

El orden de arranque es:
1. `llama-mi50` arranca primero y carga el modelo (~2-3 min).
2. `codex-server` espera hasta que llama-mi50 pase el healthcheck.

---

## 6. Ver logs

```bash
# Ambos servicios
docker compose -f deploy/docker-compose.yml logs -f

# Solo llama.cpp (carga del modelo, peticiones)
docker compose -f deploy/docker-compose.yml logs -f llama-mi50

# Solo codex-server
docker compose -f deploy/docker-compose.yml logs -f codex-server
```

Señales de buen funcionamiento en los logs de llama.cpp:
```
llama_model_load: model loaded
srv  start: ...
```

---

## 7. Verificar que funciona

```bash
# Health de llama.cpp
curl http://localhost:8080/health

# Listar modelos cargados
curl http://localhost:8080/v1/models | jq .

# Health de codex-server
curl http://localhost:3000/health

# Test de inferencia rápida
curl http://localhost:8080/v1/chat/completions \
  -H "Content-Type: application/json" \
  -d '{"model":"Qwen3.6-35B-A3B-IQ4_NL","messages":[{"role":"user","content":"Hola"}],"max_tokens":64}'
```

---

## 8. Actualizar llama.cpp (nuevo build diario)

La imagen `mixa3607/llama.cpp-gfx906` publica builds diarios. Para actualizar:

```bash
cd /home/user/proyectos/codex/deploy

# Parar el servicio llama.cpp (codex-server también para evitar errores)
docker compose stop codex-server llama-mi50

# Editar docker-compose.yml y cambiar el tag de fecha:
# image: docker.io/mixa3607/llama.cpp-gfx906:b5710-rocm-7.2.1
# por el tag del nuevo build, p.ej.:
# image: docker.io/mixa3607/llama.cpp-gfx906:b5750-rocm-7.2.1
#
# Para ver los tags disponibles:
#   docker search mixa3607/llama.cpp-gfx906
# O en https://hub.docker.com/r/mixa3607/llama.cpp-gfx906/tags

# Descargar la nueva imagen
docker pull docker.io/mixa3607/llama.cpp-gfx906:NUEVO_TAG

# Arrancar de nuevo
docker compose up -d
```

Alternativamente, si prefieres usar el tag `latest-rocm-7.2.1` (siempre el
último build):

```bash
docker compose pull llama-mi50
docker compose up -d
```

---

## 9. Actualizar codex-server (nuevo código)

```bash
cd /home/user/proyectos/codex
git pull
docker compose -f deploy/docker-compose.yml build codex-server
docker compose -f deploy/docker-compose.yml up -d codex-server
```

---

## 10. Parar todo

```bash
cd /home/user/proyectos/codex/deploy
docker compose down
```

Los datos de sesiones persisten en los volúmenes Docker `codex-sessions`,
`codex-shadow-git` y `codex-worktrees`. El modelo GGUF está en `/srv/models/`
del host y no se toca.

---

## Troubleshooting

### llama.cpp no usa la GPU

Verificar que el renderD pasado es el correcto y que el usuario que ejecuta
Docker pertenece a los grupos `video` y `render`:

```bash
groups $USER   # debe incluir video y render
sudo usermod -aG video,render $USER && newgrp video
```

### Error HSA_STATUS_ERROR_INVALID_ISA

La imagen gfx906 solo funciona con la MI50. Confirmar que `MI50_RENDER_DEVICE`
apunta al renderD de la MI50 y no al de la P100 o la iGPU.

### codex-server no arranca (no se conecta a llama-mi50)

El `depends_on: condition: service_healthy` hace que codex-server espere a que
llama.cpp pase el healthcheck. Si el modelo tarda más de 3 min en cargar,
aumentar `start_period` en el healthcheck de `llama-mi50` en docker-compose.yml.

### Ver cuánta VRAM usa el modelo

```bash
docker exec llama-mi50 rocm-smi --showmeminfo vram 2>/dev/null || \
  rocm-smi --showmeminfo vram
```
