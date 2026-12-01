<script lang="ts">
  import Icon from '$lib/components/ui/Icon.svelte';
  import { app } from '$lib/stores/app.svelte';
  import NewProjectModal from '../agentes/NewProjectModal.svelte';
  import NewAgentUnboundModal from '../agentes/NewAgentUnboundModal.svelte';
  import AgentProjectPanel from '../agentes/AgentProjectPanel.svelte';
  import SettingsView from '../settings/SettingsView.svelte';
  import SpendModal from '../chat/SpendModal.svelte';
  import { requestMoveSessionToProject } from '$lib/stores/ws.svelte';
  import { copyFor } from '$lib/i18n';

  const copy = $derived(copyFor(app.locale));

  // A confirm shown over Settings (or a project panel) hands the slot back to
  // it when it closes, whichever button closed it.
  function close() {
    app.modal = app.modal?.type === 'confirm' ? (app.modal.returnTo ?? null) : null;
  }
  function onKey(e: KeyboardEvent) { if (e.key === 'Escape') close(); }
  function onOverlay(e: MouseEvent) { if (e.target === e.currentTarget) close(); }

  // Generate random-ish waveform heights for audio preview
  const waveBars = Array.from({ length: 52 }, (_, i) =>
    8 + Math.abs(Math.sin(i * 0.7) * 28 + Math.sin(i * 1.3) * 16)
  );
</script>

<svelte:document onkeydown={onKey} />

{#if app.modal}
  <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
  <div class="overlay" onclick={onOverlay}>
    <div class="modal" class:img-modal={app.modal.type === 'img' && !!app.modal.url} class:pdf-modal={app.modal.type === 'pdf' && !!app.modal.url} class:confirm-modal={app.modal.type === 'confirm'} class:agent-project-modal={app.modal.type === 'agentProject'} class:settings-modal={app.modal.type === 'settings'}>
      <div class="modal-head">
        <span class="modal-title">
          {#if app.modal.type === 'img'} {app.modal.name}
          {:else if app.modal.type === 'pdf'} {app.modal.name}
          {:else if app.modal.type === 'aud'} {app.modal.name}
          {:else if app.modal.type === 'code'} {app.modal.name}
          {:else if app.modal.type === 'newProject'} {copy.newProject}
          {:else if app.modal.type === 'confirm'} {copy.confirmTitle}
          {:else if app.modal.type === 'agentProject'} {copy.projectAndAgent}
          {:else if app.modal.type === 'moveSessionToProject'} {copy.moveToProject ?? 'Mover a proyecto'}
          {:else if app.modal.type === 'newAgentUnbound'} {copy.newAgent ?? 'Nuevo agente'}
          {:else if app.modal.type === 'settings'} {copy.settings}
          {:else if app.modal.type === 'cost'} {copy.spendTitle}
          {/if}
        </span>
        <button class="close-btn" onclick={close}>×</button>
      </div>

      <div class="modal-body">

        {#if app.modal.type === 'img'}
          <div class="img-wrap">
            {#if app.modal.url}
              <img class="img-preview" src={app.modal.url} alt={app.modal.name} />
            {:else}
              <div class="img-placeholder">
                <svg viewBox="0 0 16 16" fill="currentColor">
                  <path d="M6.002 5.5a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0"/>
                  <path d="M2.002 1a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V3a2 2 0 0 0-2-2zm12 1a1 1 0 0 1 1 1v6.5l-3.777-1.947a.5.5 0 0 0-.577.093l-3.71 3.71-2.66-1.772a.5.5 0 0 0-.63.062L1.002 12V3a1 1 0 0 1 1-1z"/>
                </svg>
                <span>{app.modal.name} · preview</span>
              </div>
            {/if}
          </div>

        {:else if app.modal.type === 'pdf'}
          {#if app.modal.url}
            <iframe class="pdf-frame" src="{app.modal.url}#toolbar=1&view=FitH" title={app.modal.name}></iframe>
            <a class="pdf-open" href={app.modal.url} target="_blank" rel="noopener">Abrir en pestaña nueva ↗</a>
          {:else}
            <div class="pdf-body">
              <p>No se puede previsualizar este PDF.</p>
            </div>
          {/if}

        {:else if app.modal.type === 'aud'}
          <div class="audio-body">
            <div class="audio-info">Recorded · 12 seconds · 22kHz mono · Transcribed</div>
            {#if app.modal.url}
              <audio class="audio-preview" controls src={app.modal.url}></audio>
            {/if}
            <div class="waveform">
              {#each waveBars as h}
                <div class="bar" style:height="{h}px" style:opacity={0.35 + h / 100}></div>
              {/each}
            </div>
            <div class="audio-controls">
              <button class="play-btn">
                <svg viewBox="0 0 16 16" fill="white">
                  <path d="M11.596 8.697l-6.363 3.692c-.54.313-1.233-.066-1.233-.697V4.308c0-.63.692-1.01 1.233-.696l6.363 3.692a.802.802 0 0 1 0 1.393"/>
                </svg>
              </button>
              <div class="progress">
                <div class="progress-fill" style:width="35%"></div>
              </div>
              <span class="time">0:04 / 0:12</span>
            </div>
            <div class="transcription">
              <div class="trans-label">Transcription</div>
              <p>Yeah the Redis thing is intentional, next sprint. Just focus on the endpoint mismatch — where exactly do I fix it?</p>
            </div>
          </div>
        {:else if app.modal.type === 'newProject'}
          <NewProjectModal />

        {:else if app.modal.type === 'confirm'}
          <div class="confirm-body">
            <p class="confirm-message">{app.modal.message}</p>
            <div class="confirm-actions">
              <button class="confirm-cancel" onclick={close}>{copy.cancel}</button>
              <button
                class="confirm-accept"
                onclick={() => {
                  const confirm = app.modal;
                  if (confirm?.type !== 'confirm') return;
                  confirm.onConfirm();
                  // Unless the action opened something else, go back to what
                  // the confirm covered.
                  if (app.modal === confirm) app.modal = confirm.returnTo ?? null;
                }}
              >
                {app.modal.confirmLabel ?? copy.accept}
              </button>
            </div>
          </div>
        {:else if app.modal.type === 'agentProject'}
          <AgentProjectPanel slug={app.modal.slug} />
        {:else if app.modal.type === 'moveSessionToProject'}
          <div class="project-picker-modal">
            <p class="picker-help">Selecciona el proyecto al que quieres mover esta conversación:</p>
            <div class="picker-list">
              <button
                class="picker-option recent-option"
                onclick={() => {
                  if (app.modal?.type === 'moveSessionToProject') {
                    requestMoveSessionToProject(app.modal.sessionId, null);
                  }
                  close();
                }}
              >
                <Icon name="folder" size={14} /> Recientes (quitar de proyecto)
              </button>
              {#each app.projects as proj}
                <button
                  class="picker-option"
                  onclick={() => {
                    if (app.modal?.type === 'moveSessionToProject') {
                      requestMoveSessionToProject(app.modal.sessionId, proj.slug);
                    }
                    close();
                  }}
                >
                  <Icon name="folder-open" size={14} /> {proj.name}
                </button>
              {/each}
            </div>
          </div>
        {:else if app.modal.type === 'newAgentUnbound'}
          <NewAgentUnboundModal />
        {:else if app.modal.type === 'settings'}
          <SettingsView />
        {:else if app.modal.type === 'cost'}
          <SpendModal />
        {/if}

      </div>
    </div>
  </div>
{/if}

<style>
.overlay {
  position: fixed; inset: 0;
  background: rgba(0,0,0,0.75);
  backdrop-filter: blur(8px);
  z-index: 200;
  display: flex; align-items: center; justify-content: center;
  padding: 32px;
  animation: fadeIn 0.12s ease;
}

@keyframes fadeIn { from { opacity: 0; } to { opacity: 1; } }

.modal {
  background: var(--surface);
  border: 1px solid var(--border-2);
  border-radius: var(--r-lg);
  max-width: 720px; width: 100%;
  max-height: 80vh;
  display: flex; flex-direction: column;
  overflow: hidden;
  box-shadow: 0 24px 64px rgba(0,0,0,0.6);
  animation: slideUp 0.15s ease;
}

@keyframes slideUp {
  from { opacity: 0; transform: translateY(10px) scale(0.98); }
  to   { opacity: 1; transform: translateY(0)   scale(1); }
}

.modal-head {
  display: flex; align-items: center; gap: 10px;
  padding: 13px 16px; border-bottom: 1px solid var(--border); flex-shrink: 0;
}
.modal-title { font-size: 13.5px; font-weight: 600; flex: 1; }
.close-btn {
  background: transparent; border: none; color: var(--text-3);
  cursor: pointer; width: 26px; height: 26px; border-radius: 6px;
  display: flex; align-items: center; justify-content: center;
  font-size: 18px; line-height: 1; transition: all 0.1s;
}
.close-btn:hover { background: var(--surface-2); color: var(--text); }

.modal-body { flex: 1; overflow: auto; }

/* Image — let the modal shrink-wrap a large preview (75% of the viewport in the
   dominant dimension; the aspect ratio is preserved via object-fit). */
.modal.img-modal {
  max-width: 90vw; width: auto; max-height: 92vh;
}
.modal.img-modal .img-wrap { padding: 12px; min-height: 0; background: var(--bg); }
.modal.img-modal .img-preview { max-width: 75vw; max-height: 75vh; }

.img-wrap {
  display: flex; align-items: center; justify-content: center;
  padding: 24px; background: var(--bg); min-height: 220px;
}
.img-placeholder {
  width: 100%; height: 300px;
  background: linear-gradient(135deg, var(--surface-2), var(--surface-3));
  border-radius: var(--r);
  display: flex; flex-direction: column; align-items: center; justify-content: center;
  gap: 10px; color: var(--text-3); font-size: 13px;
}
.img-placeholder svg { width: 44px; height: 44px; opacity: .25; }
.img-preview {
  display: block;
  max-width: 100%;
  max-height: 68vh;
  object-fit: contain;
  border-radius: var(--r);
  background: var(--surface-2);
}

/* Agent Project */
.modal.agent-project-modal { max-width: 1100px; height: 85vh; }
.modal.agent-project-modal .modal-body { display: flex; }

/* Settings */
.modal.settings-modal { max-width: 900px; width: 95vw; height: 85vh; }
.modal.settings-modal .modal-body { display: flex; overflow: hidden; }

/* Confirm */
.modal.confirm-modal { max-width: 420px; }
.confirm-body { padding: 20px; display: flex; flex-direction: column; gap: 18px; }
.confirm-message { font-size: 13.5px; line-height: 1.5; color: var(--text-2); margin: 0; }
/* `flex: 1` zeroes the basis but leaves min-width at auto, so a long title
   refused to shrink and pushed the close button past the right edge — a modal
   you cannot close on a phone. The title truncates; the way out never does. */
.modal-title { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.close-btn { flex-shrink: 0; }
.confirm-actions { display: flex; justify-content: flex-end; gap: 10px; flex-wrap: wrap; }
.confirm-cancel, .confirm-accept {
  padding: 8px 16px; border-radius: var(--r-sm); font-size: 13px; font-weight: 500;
  cursor: pointer; font-family: inherit; border: 1px solid var(--border);
  background: var(--surface-2); color: var(--text);
}
.confirm-cancel:hover { border-color: var(--border-2); }
.confirm-accept { background: var(--accent); border-color: var(--accent); color: #fff; }
.confirm-accept:hover { filter: brightness(1.1); }

/* PDF */
.modal.pdf-modal { max-width: 90vw; width: 900px; }
.pdf-frame {
  width: 100%;
  height: 78vh;
  border: 0;
  background: var(--bg);
}
.pdf-open {
  display: inline-block;
  margin: 10px 4px 2px;
  font-size: 12px;
  color: var(--accent);
  text-decoration: none;
}
.pdf-open:hover { text-decoration: underline; }
.pdf-body { padding: 20px; }
.pdf-pages { font-size: 11.5px; color: var(--text-3); margin-bottom: 12px; }
.pdf-body h4 { font-size: 14px; font-weight: 600; margin-bottom: 10px; }
.pdf-body p { font-size: 13px; line-height: 1.7; color: var(--text-2); margin-bottom: 10px; }
.pdf-body code { font-family: var(--font-mono); font-size: 12px; background: rgba(255,255,255,0.06); padding: 1px 5px; border-radius: 3px; }
.pdf-nav { display: flex; align-items: center; gap: 10px; margin-top: 16px; padding-top: 14px; border-top: 1px solid var(--border); }
.nav-btn { background: var(--surface-2); border: 1px solid var(--border); color: var(--text-2); padding: 5px 12px; border-radius: var(--r-xs); cursor: pointer; font-size: 12px; font-family: inherit; }
.nav-btn:hover { border-color: var(--border-2); }
.page-info { font-size: 12px; color: var(--text-3); }

/* Audio */
.audio-body { padding: 22px 20px; }
.audio-info { font-size: 12.5px; color: var(--text-3); margin-bottom: 14px; }
.audio-preview { width: 100%; margin-bottom: 14px; }
.waveform {
  height: 56px; background: var(--bg); border: 1px solid var(--border);
  border-radius: var(--r-sm); margin-bottom: 14px;
  display: flex; align-items: center; gap: 2px; padding: 0 12px; overflow: hidden;
}
.bar { background: var(--accent); border-radius: 2px; width: 3px; flex-shrink: 0; }
.audio-controls { display: flex; align-items: center; gap: 10px; }
.play-btn {
  width: 34px; height: 34px; background: var(--accent); border: none;
  border-radius: 50%; cursor: pointer; display: flex; align-items: center; justify-content: center;
  flex-shrink: 0;
}
.play-btn svg { width: 12px; height: 12px; }
.progress { flex: 1; height: 3px; background: var(--border-2); border-radius: 2px; }
.progress-fill { height: 100%; background: var(--accent); border-radius: 2px; }
.time { font-size: 12px; color: var(--text-3); font-family: var(--font-mono); white-space: nowrap; }
.transcription { margin-top: 18px; padding-top: 14px; border-top: 1px solid var(--border); }
.trans-label { font-size: 10.5px; font-weight: 600; color: var(--text-3); text-transform: uppercase; letter-spacing: 0.06em; margin-bottom: 7px; }
.transcription p { font-size: 13px; line-height: 1.65; color: var(--text-2); }

/* Project Picker Modal */
.project-picker-modal {
  padding: 16px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.picker-help {
  font-size: 13.5px;
  color: var(--text-2);
  margin: 0;
}
.picker-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
  max-height: 240px;
  overflow-y: auto;
}
.picker-option {
  display: flex;
  align-items: center;
  padding: 10px 12px;
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text);
  font-size: 13px;
  cursor: pointer;
  text-align: left;
  transition: all 0.15s ease;
}
.picker-option:hover {
  background: var(--surface-3);
  border-color: var(--accent);
}
.recent-option {
  font-weight: 500;
  border-style: dashed;
}
</style>
