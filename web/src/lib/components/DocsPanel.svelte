<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import type { IconName } from '$lib/components/ui/Icon.svelte';
  import { app } from '$lib/stores/app.svelte';

  const sections: { title: string; icon: IconName; items: { label: string; text: string; icon?: IconName }[] }[] = [
    {
      title: 'Quickstart',
      icon: 'rocket',
      items: [
        { label: 'Prerequisites', text: 'Rust (cargo), Bun, and an OpenAI-compatible LLM endpoint (local llama.cpp/Ollama or a free OpenRouter key).' },
        { label: 'Clone & run', text: 'git clone → cp examples/server.example.toml → cd web && bun install && bun run build → cargo build --release -p blazer-server → ./target/release/blazer-server → http://localhost:8080' },
        { label: 'Terminal UI', text: 'cargo build --release -p blazer-client → ./target/release/blazer' },
      ]
    },
    {
      title: 'Architecture',
      icon: 'layers',
      items: [
        { label: 'blazer-server', text: 'Agent core: loop, tools, memory, skills. Serves the web SPA and exposes /ws/chat.' },
        { label: 'web (SvelteKit)', text: 'Chat + live CodeMirror canvas. SPA built with adapter-static.' },
        { label: 'blazer (TUI)', text: 'Terminal client. direct mode embeds core; server mode talks to blazer-server.' },
        { label: 'Providers', text: 'Any OpenAI-compatible endpoint: local llama.cpp, Ollama, OpenRouter, MiniMax. Configured in [providers.*].' },
      ]
    },
    {
      title: 'How it learns',
      icon: 'brain',
      items: [
        { label: 'Memory', text: 'Layered, file-based. Index in system prompt, bodies loaded on demand. User/project/workspace/platform/global scopes.' },
        { label: 'Skills', text: 'Self-improving: auto-author after successful turns, score by real outcome, prune failures. Skills are plain Markdown with YAML frontmatter.' },
        { label: 'Teacher→student', text: 'When a stronger oracle model rescues a stuck turn, the fix is captured as a skill.' },
      ]
    },
    {
      title: 'Status',
      icon: 'chart',
      items: [
        { icon: 'check-circle', label: 'Working', text: 'Web app (chat + canvas), sessions, memory, blazer-server + /ws/chat, self-improving skills.' },
        { icon: 'settings', label: 'Rough edges', text: 'Terminal UI.' },
        { icon: 'construction', label: 'Built, not wired', text: 'Sandboxed web workspaces (bwrap jail).' },
        { icon: 'flask', label: 'Experimental', text: 'Browser tools (off by default), computer-use tools (off by default).' },
        { icon: 'construction', label: 'Infra', text: 'Auto-deploy, OCR endpoint.' },
      ]
    }
  ];
</script>

<div class="docs-panel">
  <div class="docs-scroll">
    {#each sections as section}
      <div class="doc-section">
        <h3 class="section-title"><Icon name={section.icon} size={16} /> {section.title}</h3>
        {#each section.items as item}
          <div class="doc-item">
            <div class="doc-label">{#if item.icon}<Icon name={item.icon} size={14} /> {/if}{item.label}</div>
            <div class="doc-text">{item.text}</div>
          </div>
        {/each}
      </div>
    {/each}

    <div class="doc-footer">
      <a href="https://fenixmotionsystems.com" target="_blank" rel="noopener" class="doc-link">
        More at fenixmotionsystems.com →
      </a>
    </div>
  </div>
</div>

<style>
.docs-panel {
  flex: 1; display: flex; flex-direction: column; overflow: hidden; padding: 0;
}
.docs-scroll {
  flex: 1; overflow-y: auto; padding: 8px 12px 16px;
}
.doc-section {
  margin-bottom: 16px;
}
.section-title {
  font-size: 12px; font-weight: 600; letter-spacing: 0.04em;
  color: var(--text-2); margin: 0 0 6px; padding: 0 0 4px;
  border-bottom: 1px solid var(--border);
}
.doc-item {
  padding: 5px 0; border-bottom: 1px solid rgba(255,255,255,0.03);
}
.doc-item:last-child { border-bottom: none; }
.doc-label {
  font-size: 11.5px; font-weight: 500; color: var(--text); margin-bottom: 2px;
}
.doc-text {
  font-size: 11px; color: var(--text-3); line-height: 1.45;
}
.doc-footer {
  padding: 12px 0 4px; border-top: 1px solid var(--border); margin-top: 4px;
}
.doc-link {
  font-size: 11.5px; color: var(--accent); text-decoration: none; font-weight: 500;
}
.doc-link:hover { text-decoration: underline; }
</style>
