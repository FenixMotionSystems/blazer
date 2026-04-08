<script lang="ts">
  import type { AttachType, Attachment } from '$lib/types';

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

  function pick(item: typeof categories[0]['items'][0]) {
    onAttach({ type: item.type, name: `example.${item.ext.split(' ')[0].replace('.', '')}` });
    open = false;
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
    Attach
    <svg viewBox="0 0 16 16" fill="currentColor" class="arr" style:transform={open ? 'rotate(180deg)' : ''}>
      <path d="M7.247 11.14 2.451 5.658C1.885 5.013 2.345 4 3.204 4h9.592a1 1 0 0 1 .753 1.659l-4.796 5.48a1 1 0 0 1-1.506 0z"/>
    </svg>
  </button>

  {#if open}
    <div class="popover" onclick={(e) => e.stopPropagation()}>
      {#each categories as cat, ci}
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
  bottom: calc(100% + 8px); left: 0;
  background: var(--surface-2);
  border: 1px solid var(--border-2);
  border-radius: var(--r);
  padding: 6px; width: 240px;
  box-shadow: 0 8px 32px rgba(0,0,0,0.5);
  z-index: 100;
  animation: popIn 0.12s ease;
}

@keyframes popIn {
  from { opacity: 0; transform: translateY(5px); }
  to   { opacity: 1; transform: translateY(0); }
}

.cat-label {
  font-size: 10px; font-weight: 600; letter-spacing: 0.07em;
  text-transform: uppercase; color: var(--text-3);
  padding: 4px 8px 3px;
}
.sep { height: 1px; background: var(--border); margin: 4px 0; }

.pop-item {
  display: flex; align-items: center; gap: 9px;
  padding: 7px 9px; border-radius: 6px; cursor: pointer;
  transition: background 0.1s; color: var(--text-2); font-size: 12.5px;
  width: 100%; background: transparent; border: none; text-align: left;
  font-family: inherit;
}
.pop-item:hover { background: var(--surface-3); color: var(--text); }

.pop-icon {
  width: 26px; height: 26px; border-radius: 6px;
  display: flex; align-items: center; justify-content: center;
  font-size: 12px; font-family: var(--font); flex-shrink: 0;
}
.pop-ext {
  font-size: 10.5px; color: var(--text-3); margin-left: auto;
  font-family: var(--font-mono);
}
</style>
