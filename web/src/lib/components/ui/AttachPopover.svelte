<script lang="ts">
  import { fly } from 'svelte/transition';
  import type { AttachType, Attachment } from '$lib/types';
  import { copyFor } from '$lib/i18n';
  import { app, updateActiveChatSession } from '$lib/stores/app.svelte';
  import { conn } from '$lib/stores/connection.svelte';

  interface Props {
    onAttach: (att: Attachment) => void;
  }
  let { onAttach }: Props = $props();

  let open = $state(false);

  const categories = [
    {
      label: 'Media',
      items: [
        { type: 'img'  as AttachType, icon: '🖼', label: 'Image / Video', ext: 'png jpg mp4…', bg: 'rgba(74,222,128,0.1)',  color: 'var(--green)' },
        { type: 'aud'  as AttachType, icon: '🎤', label: 'Audio',         ext: 'mp3 wav m4a…', bg: 'rgba(96,165,250,0.1)',  color: 'var(--blue)'  },
      ]
    },
    {
      label: 'Documents',
      items: [
        { type: 'pdf'  as AttachType, icon: '📄', label: 'PDF',        ext: '.pdf',  bg: 'rgba(251,191,36,0.1)', color: 'var(--yellow)' },
        { type: 'doc'  as AttachType, icon: '📝', label: 'Word',       ext: '.docx', bg: 'rgba(96,165,250,0.1)', color: '#93c5fd'      },
        { type: 'xls'  as AttachType, icon: '📊', label: 'Excel',      ext: '.xlsx', bg: 'rgba(74,222,128,0.1)', color: 'var(--green)'  },
        { type: 'ppt'  as AttachType, icon: '📋', label: 'PowerPoint', ext: '.pptx', bg: 'rgba(248,113,113,0.1)',color: 'var(--red)'    },
      ]
    },
    {
      label: 'Code & Text',
      items: [
        { type: 'code' as AttachType, icon: '💻', label: 'Any file',  ext: 'rs ts py…', bg: 'rgba(124,106,247,0.1)', color: 'var(--accent)' },
        { type: 'md'   as AttachType, icon: 'Md', label: 'Markdown',  ext: '.md',       bg: 'rgba(255,255,255,0.05)', color: 'var(--text-2)' },
      ]
    },
  ];

  const filteredCategories = $derived.by(() => {
    return categories.map(cat => {
      // If we don't have vision, remove image and audio types
      if (!conn.caps.vision) {
        return {
          ...cat,
          items: cat.items.filter(item => item.type !== 'img' && item.type !== 'aud')
        };
      }
      return cat;
    }).filter(cat => cat.items.length > 0);
  });

  const copy = $derived(copyFor(app.locale));

  function mapExtToAccept(type: string) {
    if (type === 'img') return 'image/*,video/*';
    if (type === 'aud') return 'audio/*';
    if (type === 'pdf') return '.pdf';
    if (type === 'doc') return '.doc,.docx';
    if (type === 'xls') return '.xls,.xlsx';
    if (type === 'ppt') return '.ppt,.pptx';
    if (type === 'md')  return '.md';
    return '*/*';
  }

  function formatBytes(bytes: number) {
    if (bytes === 0) return '0 B';
    const k = 1024, sizes = ['B', 'KB', 'MB', 'GB'], i = Math.floor(Math.log(bytes) / Math.log(k));
    return parseFloat((bytes / Math.pow(k, i)).toFixed(1)) + ' ' + sizes[i];
  }

  function pick(item: typeof categories[0]['items'][0]) {
    open = false;
    const input = document.createElement('input');
    input.type = 'file';
    input.multiple = true;
    input.accept = mapExtToAccept(item.type);
    input.onchange = async (e) => {
      const files = (e.target as HTMLInputElement).files;
      if (!files || files.length === 0) return;

      if (!app.activeChatId) updateActiveChatSession();
      const sessionId = app.activeChatId;
      if (!sessionId) return;

      const formData = new FormData();
      for (let i = 0; i < files.length; i++) {
        formData.append('file', files[i]);
      }

      try {
        const res = await fetch(`${conn.config.serverUrl.replace(/\/$/, '')}/api/files/upload/${sessionId}`, {
          method: 'POST',
          body: formData
        });
        if (!res.ok) throw new Error('Upload failed');
        const data = await res.json();
        for (const f of data.files) {
          onAttach({
            type: classifyToAttachType(f.kind),
            name: f.originalName ?? f.original_name ?? 'upload',
            size: formatBytes(f.sizeBytes ?? f.size_bytes ?? 0)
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
    <svg viewBox="0 0 16 16" fill="currentColor">
      <path d="M4.5 3a2.5 2.5 0 0 1 5 0v9a1.5 1.5 0 0 1-3 0V5a.5.5 0 0 1 1 0v7a.5.5 0 0 0 1 0V3a1.5 1.5 0 1 0-3 0v9a2.5 2.5 0 0 0 5 0V5a.5.5 0 0 1 1 0v7a3.5 3.5 0 1 1-7 0z"/>
    </svg>
    {copy.attach}
    <svg viewBox="0 0 16 16" fill="currentColor" class="arr" style:transform={open ? 'rotate(180deg)' : ''}>
      <path d="M7.247 11.14 2.451 5.658C1.885 5.013 2.345 4 3.204 4h9.592a1 1 0 0 1 .753 1.659l-4.796 5.48a1 1 0 0 1-1.506 0z"/>
    </svg>
  </button>

  {#if open}
    <div class="popover" transition:fly={{ y: 10, duration: 200 }} onclick={(e) => e.stopPropagation()}>
      {#each filteredCategories as cat, ci}
        {#if ci > 0}<div class="sep"></div>{/if}
        <div class="cat-label">{cat.label}</div>
        {#each cat.items as item}
          <button class="pop-item" onclick={() => pick(item)}>
            <span class="pop-icon" style:background={item.bg} style:color={item.color}>
              {item.icon}
            </span>
            {item.label}
            <span class="pop-ext">{item.ext}</span>
          </button>
        {/each}
      {/each}
    </div>
  {/if}
</div>

<style>
.wrap { position: relative; }

.attach-btn {
  display: flex; align-items: center; gap: 5px;
  padding: 4px 9px; border-radius: 5px;
  background: transparent; border: none;
  color: var(--text-3); font-size: 12px; cursor: pointer;
  font-family: inherit; transition: all 0.1s;
}
.attach-btn:hover { background: var(--surface-2); color: var(--text-2); }
.attach-btn svg { width: 13px; height: 13px; }
.arr { width: 9px !important; height: 9px !important; opacity: .5; transition: transform 0.15s; }

.popover {
  position: absolute;
  bottom: calc(100% + 10px); left: 0;
  background: rgba(30, 30, 34, 0.75);
  backdrop-filter: blur(16px);
  -webkit-backdrop-filter: blur(16px);
  border: 1px solid rgba(255, 255, 255, 0.08);
  border-radius: 14px;
  padding: 8px; width: 240px;
  box-shadow: 0 14px 44px rgba(0,0,0,0.5), 0 0 0 1px rgba(124,106,247,0.1);
  z-index: 100;
}

.cat-label {
  font-size: 10px; font-weight: 600; letter-spacing: 0.07em;
  text-transform: uppercase; color: var(--text-3);
  padding: 6px 10px 4px;
}
.sep { height: 1px; background: rgba(255,255,255,0.05); margin: 6px 4px; }

.pop-item {
  display: flex; align-items: center; gap: 10px;
  padding: 8px 10px; border-radius: 8px; cursor: pointer;
  transition: all 0.15s ease; color: var(--text-2); font-size: 12.5px;
  width: 100%; background: transparent; border: none; text-align: left;
  font-family: inherit;
}
.pop-item:hover { background: rgba(255,255,255,0.06); color: var(--text); transform: translateX(2px); }

.pop-icon {
  width: 28px; height: 28px; border-radius: 8px;
  display: flex; align-items: center; justify-content: center;
  font-size: 13px; font-family: var(--font); flex-shrink: 0;
  box-shadow: inset 0 0 0 1px rgba(255,255,255,0.1);
}
.pop-ext {
  font-size: 10.5px; color: var(--text-3); margin-left: auto;
  font-family: var(--font-mono);
}
</style>
