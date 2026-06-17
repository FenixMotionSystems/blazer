<script lang="ts">
  import { fly } from 'svelte/transition';
  import type { AttachType, Attachment } from '$lib/types';
  import { copyFor } from '$lib/i18n';
  import { app, ensureActiveChatSessionId, updateActiveChatSession } from '$lib/stores/app.svelte';
  import { conn, serverFetch } from '$lib/stores/connection.svelte';

  interface Props {
    onAttach: (att: Attachment) => void;
  }
  let { onAttach }: Props = $props();

  let open = $state(false);

  const items = $derived.by(() => {
    const isEn = app.locale === 'en';
    const list = [
      {
        type: 'code',
        iconD: 'M13.828 10.172a4 4 0 1 0-5.656-5.656L3.828 8.858a6 6 0 1 0 8.486 8.486L18.485 11a1 1 0 0 0-1.414-1.414l-6.172 6.172a4 4 0 1 1-5.656-5.656l4.343-4.343a2 2 0 1 1 2.829 2.829l-4.344 4.343a.5.5 0 0 1-.707-.707l4.344-4.344a1 1 0 0 0-1.414-1.414l-4.343 4.344a2.5 2.5 0 1 0 3.535 3.535l6.172-6.172z',
        label: isEn ? 'Any file' : 'Cualquier archivo',
        desc: isEn ? 'Upload any file from your device' : 'Sube cualquier archivo de tu dispositivo',
        accept: '*/*'
      },
      {
        type: 'img',
        iconD: 'M1 1.75c0-.966.784-1.75 1.75-1.75h10.5c.966 0 1.75.784 1.75 1.75v10.5c0 .966-.784 1.75-1.75 1.75h-10.5a1.75 1.75 0 0 1-1.75-1.75ZM2.75 1.5a.25.25 0 0 0-.25.25v7.586l2.354-2.354a1.75 1.75 0 0 1 2.474 0l1.233 1.234 1.732-1.733a1.75 1.75 0 0 1 2.475 0L13.5 9.243v-7.493a.25.25 0 0 0-.25-.25ZM13.5 11.232l-1.03-1.03a.25.25 0 0 0-.354 0L10.384 11.935a1.75 1.75 0 0 1-2.475 0L6.677 10.701a.25.25 0 0 0-.354 0l-2.073 2.074c.158.14.364.225.5.225h8.5c.103 0 .201-.018.293-.051ZM8.5 7a1.5 1.5 0 1 1 0-3 1.5 1.5 0 0 1 0 3Z',
        label: isEn ? 'Photos & Video' : 'Fotos y Vídeos',
        desc: isEn ? 'Images, screenshots, or clips' : 'Imágenes, capturas o clips',
        accept: 'image/*,video/*'
      },
      {
        type: 'doc',
        iconD: 'M4 0h5.27c.355 0 .71.14 1 .4l3.333 3.333c.26.26.4.615.4 1V14.25a1.75 1.75 0 0 1-1.75 1.75H4a1.75 1.75 0 0 1-1.75-1.75V1.75C2.25.784 3.034 0 4 0Zm1.25 1.75a.25.25 0 0 0-.25.25v12.25c0 .138.112.25.25.25h8.5a.25.25 0 0 0 .25-.25V5.5H10.25e-0a.75.75 0 0 1-.75-.75V1.75a.25.25 0 0 0-.25-.25Zm4.5 0v2.25H12.25Z',
        label: isEn ? 'Documents' : 'Documentos',
        desc: isEn ? 'PDF, Word, Excel, PPT' : 'PDF, Word, Excel, PPT',
        accept: '.pdf,.doc,.docx,.xls,.xlsx,.ppt,.pptx'
      },
      {
        type: 'md',
        iconD: 'M5.854 4.854a.5.5 0 1 0-.708-.708l-3.5 3.5a.5.5 0 0 0 0 .708l3.5 3.5a.5.5 0 0 0 .708-.708L2.707 8l3.147-3.146zm4.292 0a.5.5 0 0 1 .708-.708l3.5 3.5a.5.5 0 0 1 0 .708l-3.5 3.5a.5.5 0 0 1-.708-.708L13.293 8l-3.147-3.146z',
        label: isEn ? 'Code or Text' : 'Código o Texto',
        desc: isEn ? 'Source files and plain text' : 'Archivos fuente y texto plano',
        accept: '.md,text/*,.ts,.js,.py,.rs,.json,.html,.css'
      },
      {
        type: 'aud',
        iconD: 'M1 7.75A.75.75 0 0 1 1.75 7h12.5a.75.75 0 0 1 0 1.5H1.75A.75.75 0 0 1 1 7.75ZM8 3.25a.75.75 0 0 1 .75.75v3a.75.75 0 0 1-1.5 0v-3a.75.75 0 0 1 .75-.75ZM4.25 4.75a.75.75 0 0 1 .75.75v1.5a.75.75 0 0 1-1.5 0v-1.5a.75.75 0 0 1 .75-.75ZM11.75 4.75a.75.75 0 0 1 .75.75v1.5a.75.75 0 0 1-1.5 0v-1.5a.75.75 0 0 1 .75-.75ZM2.5 10a.75.75 0 0 1 .75-.75h9.5a.75.75 0 0 1 0 1.5h-9.5A.75.75 0 0 1 2.5 10Z',
        label: isEn ? 'Audio' : 'Audio',
        desc: isEn ? 'Music or voice recordings' : 'Música o grabaciones',
        accept: 'audio/*'
      }
    ];

    if (!conn.caps.vision) {
      return list.filter(item => item.type !== 'img' && item.type !== 'aud');
    }
    return list;
  });

  const copy = $derived(copyFor(app.locale));

  function formatBytes(bytes: number) {
    if (bytes === 0) return '0 B';
    const k = 1024, sizes = ['B', 'KB', 'MB', 'GB'], i = Math.floor(Math.log(bytes) / Math.log(k));
    return parseFloat((bytes / Math.pow(k, i)).toFixed(1)) + ' ' + sizes[i];
  }

  function pick(item: typeof items[0]) {
    open = false;
    const input = document.createElement('input');
    input.type = 'file';
    input.multiple = true;
    input.accept = item.accept;
    input.onchange = async (e) => {
      const files = (e.target as HTMLInputElement).files;
      if (!files || files.length === 0) return;

      if (!app.activeChatId) updateActiveChatSession();
      const sessionId = app.activeChatId ?? ensureActiveChatSessionId();
      if (!sessionId) return;

      const formData = new FormData();
      for (let i = 0; i < files.length; i++) {
        formData.append('file', files[i]);
      }

      try {
        const res = await serverFetch(`${conn.config.serverUrl.replace(/\/$/, '')}/api/files/upload/${sessionId}`, {
          method: 'POST',
          body: formData
        });
        if (!res.ok) throw new Error('Upload failed');
        const data = await res.json();
        for (const f of data.files) {
          const id = f.id;
          onAttach({
            id,
            type: classifyToAttachType(f.kind),
            name: f.originalName ?? f.original_name ?? 'upload',
            size: formatBytes(f.sizeBytes ?? f.size_bytes ?? 0),
            mimeType: f.mimeType ?? f.mime_type,
            kind: f.kind,
            relativePath: f.relativePath ?? f.relative_path,
            previewUrl: id ? `${conn.config.serverUrl.replace(/\/$/, '')}/api/files/download/${sessionId}/${id}` : undefined,
          });
        }
      } catch (err) {
        console.error('File upload err:', err);
      }
    };
    input.click();
  }

  function classifyToAttachType(backendKind: string): AttachType {
    const k = (backendKind || '').toLowerCase();
    switch (k) {
      case 'image': return 'img';
      case 'audio': return 'aud';
      case 'pdf': return 'pdf';
      case 'docx': return 'doc';
      case 'spreadsheet': return 'xls';
      case 'presentation': return 'ppt';
      case 'markdown': return 'md';
      case 'code': return 'code';
      default: return 'code';
    }
  }

  function toggle(e: MouseEvent) {
    e.stopPropagation();
    open = !open;
  }

  // Close on outside click
  function onDocClick() { open = false; }
</script>

<svelte:document onclick={onDocClick} />

<div class="wrap">
  <button class="attach-btn" onclick={toggle}>
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
      <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48"></path>
    </svg>
    {copy.attach}
    <svg viewBox="0 0 16 16" fill="currentColor" class="arr" style:transform={open ? 'rotate(180deg)' : ''}>
      <path d="M7.247 11.14 2.451 5.658C1.885 5.013 2.345 4 3.204 4h9.592a1 1 0 0 1 .753 1.659l-4.796 5.48a1 1 0 0 1-1.506 0z"/>
    </svg>
  </button>

  {#if open}
    <div class="popover" transition:fly={{ y: 8, duration: 240 }} onclick={(e) => e.stopPropagation()}>
      {#each items as item}
        <button class="pop-item" onclick={() => pick(item)}>
          <div class="pop-icon-box">
             <svg class="pop-icon" viewBox="0 0 16 16" fill="currentColor">
               <path d={item.iconD} />
             </svg>
          </div>
          <div class="pop-content">
            <span class="pop-label">{item.label}</span>
            <span class="pop-desc">{item.desc}</span>
          </div>
        </button>
      {/each}
    </div>
  {/if}
</div>

<style>
.wrap { position: relative; }

.attach-btn {
  display: flex; align-items: center; gap: 7px;
  padding: 6px 12px; border-radius: 12px;
  background: rgba(255, 255, 255, 0.03); border: 1px solid var(--border);
  color: var(--text-2); font-size: 13px; font-weight: 500; cursor: pointer;
  font-family: inherit; transition: all 0.2s cubic-bezier(0.4, 0, 0.2, 1);
}
.attach-btn:hover { background: var(--surface-2); color: var(--text); border-color: var(--accent); }
.attach-btn svg:first-child { width: 15px; height: 15px; opacity: 0.8; }
.arr { width: 10px !important; height: 10px !important; opacity: .4; transition: transform 0.2s cubic-bezier(0.4, 0, 0.2, 1); }

.popover {
  position: absolute;
  bottom: calc(100% + 12px); left: 0;
  background: color-mix(in srgb, var(--surface) 92%, transparent);
  backdrop-filter: blur(28px) saturate(180%);
  -webkit-backdrop-filter: blur(28px) saturate(180%);
  border: 1px solid rgba(255, 255, 255, 0.08);
  border-radius: 16px;
  padding: 8px; width: 280px;
  box-shadow: 
    0 20px 50px rgba(0,0,0,0.3),
    0 0 0 1px rgba(255,255,255,0.05) inset;
  z-index: 1000;
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.pop-item {
  display: flex; align-items: start; gap: 14px;
  padding: 10px 12px; border-radius: 10px; cursor: pointer;
  transition: all 0.2s cubic-bezier(0.4, 0, 0.2, 1);
  width: 100%; background: transparent; border: none; text-align: left;
  font-family: inherit;
}
.pop-item:hover { background: rgba(255, 255, 255, 0.04); }
.pop-item:hover .pop-icon-box { 
  background: var(--accent-soft); 
  color: var(--accent);
  transform: scale(1.05);
}
.pop-item:active { transform: scale(0.985); }

.pop-icon-box {
  width: 32px; height: 32px;
  border-radius: 8px;
  background: var(--surface-2);
  display: flex; align-items: center; justify-content: center;
  color: var(--text-3);
  transition: all 0.3s cubic-bezier(0.4, 0, 0.2, 1);
  flex-shrink: 0;
  margin-top: 1px;
}

.pop-icon {
  width: 18px; height: 18px;
}

.pop-content {
  display: flex; flex-direction: column; gap: 2px;
}

.pop-label {
  color: var(--text); font-size: 13.5px; font-weight: 600;
  line-height: 1.2;
}

.pop-desc {
  color: var(--text-3); font-size: 11.5px; font-weight: 400;
  line-height: 1.3;
}

@media (max-width: 768px) {
  .attach-btn {
    min-height: 44px;
    padding: 8px 14px;
    font-size: 13.5px;
    border-radius: 10px;
  }
}
</style>
