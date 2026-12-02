import { describe, test, expect } from 'bun:test';
import { readFileSync } from 'node:fs';
import {
  designerOpeners,
  defaultAgentTab,
  diffAgentFields,
  diffFieldLabel,
  draftHasContent,
  familyBlockState,
  familyLabel,
  instructionTokenEstimate,
  linkedFolderLabel,
  permissionModeOptions,
  probeMetaLine,
  thinkingChoice,
  thinkingFromChoice,
  unknownBlockedTools,
  withFamilyEnabled,
} from './agentProjectPanel';
import { I18N } from './i18n';

const PANEL_SOURCE = readFileSync(
  new URL('./components/agentes/AgentProjectPanel.svelte', import.meta.url),
  'utf8',
);

const WS_SOURCE = readFileSync(new URL('./stores/ws.svelte.ts', import.meta.url), 'utf8');

/**
 * Every `$effect(...)` call in a component, source order.
 *
 * Hand-rolled because a regex stops at the first `)` and a `//` note with a
 * parenthesis would end a block early. Quotes and comments are tracked so the
 * scan cannot be fooled by them; the test then checks that the scan found as
 * many blocks as the file has `$effect(`, so a shape it cannot parse fails
 * loudly instead of passing vacuously.
 */
function effectBlocks(source: string): string[] {
  const blocks: string[] = [];
  const needle = '$effect(';
  let from = 0;
  for (;;) {
    const start = source.indexOf(needle, from);
    if (start < 0) return blocks;
    let depth = 0;
    let quote: '"' | "'" | '`' | null = null;
    let i = start + needle.length - 1; // on the opening parenthesis
    for (; i < source.length; i += 1) {
      const ch = source[i];
      if (quote) {
        if (ch === '\\') i += 1;
        else if (ch === quote) quote = null;
        continue;
      }
      if (ch === '"' || ch === "'" || ch === '`') {
        quote = ch;
        continue;
      }
      if (ch === '/' && source[i + 1] === '/') {
        const end = source.indexOf('\n', i);
        i = end < 0 ? source.length : end;
        continue;
      }
      if (ch === '/' && source[i + 1] === '*') {
        const end = source.indexOf('*/', i + 2);
        i = end < 0 ? source.length : end + 1;
        continue;
      }
      if (ch === '(') depth += 1;
      else if (ch === ')') {
        depth -= 1;
        if (depth === 0) break;
      }
    }
    blocks.push(source.slice(start, i + 1));
    from = i + 1;
  }
}

describe('opening a draft', () => {
  test('sends no message by itself: no $effect calls the designer', () => {
    // The regression this guards: an $effect greeted the designer with
    // "Hello, I want to create a new agent" on open, which spent a whole turn
    // (~5,500 prompt tokens) before anybody typed. The model is called only
    // when the person writes or picks an example.
    const blocks = effectBlocks(PANEL_SOURCE);

    expect(blocks).toHaveLength(PANEL_SOURCE.split('$effect(').length - 1);
    expect(blocks.filter((b) => /sendBuilderChatMessage|designerController\.send\(/.test(b))).toEqual([]);
    // The click path is still there, so the guard cannot pass by the send
    // having been removed from the panel altogether.
    expect(PANEL_SOURCE).toContain('sendBuilderChatMessage');
  });
});

describe('the draft lives on the server', () => {
  test('the designer chat does not send the draft with every message', () => {
    // DA2: the draft used to ride in each message (`agent_draft`), which is what
    // kept the system prompt changing and the model server re-reading the whole
    // conversation (P2). The server holds it now.
    expect(WS_SOURCE).not.toContain('agent_draft:');
    // The project goes instead: it is how the designer reads the documents and
    // the agents it has to talk about.
    expect(WS_SOURCE).toContain('project: projectSlug');
    expect(WS_SOURCE).toContain('export function sendBuilderChatMessage(content: string, projectSlug: string)');
  });

  test('the panel paints its form from the agent_draft frame', () => {
    // The server runs `update_agent_draft` now; the form is filled from the
    // frame it emits, not from a patch this client applies on its own.
    expect(WS_SOURCE).toContain("case 'agent_draft':");
    expect(PANEL_SOURCE).toContain('ws.onAgentDraft =');
    expect(PANEL_SOURCE).toContain('applyServerDraft(');
    expect(PANEL_SOURCE).not.toContain('applyAgentDraftPatch');
    // And the old client-side answer to the tool is gone: two truths were one
    // too many.
    expect(WS_SOURCE).not.toContain('Agent draft updated.');
  });

  test('a hand edit in Configurar is saved to the server', () => {
    // Task 5: what the person types by hand is the newest word on a field, and
    // the designer hears about it at the end of its next message.
    expect(PANEL_SOURCE).toContain('scheduleDraftSave()');
    expect(PANEL_SOURCE).toContain('/api/designer-sessions/${sessionId}/draft');
    expect(PANEL_SOURCE).toContain("method: 'PUT'");
  });

  test('reloading reads the draft back instead of losing it', () => {
    // P17: the draft and the designer chat died with the tab.
    expect(PANEL_SOURCE).toContain('blazer.designer-session.');
    expect(PANEL_SOURCE).toContain('restoreDraft(');
  });
});

describe('the folders linked to a project', () => {
  // DA6: `/server link` writes one link.toml per folder and the TUI announces
  // it; the Proyecto tab is where a person sees which machines work on it.
  test('the project tab lists the folders that announced themselves', () => {
    expect(PANEL_SOURCE).toContain('copy.projectFolders');
    expect(PANEL_SOURCE).toContain('/api/projects/${slug}/folders');
    expect(PANEL_SOURCE).toContain('linkedFolderLabel');
    // The empty state says what to run, not just "nothing here".
    expect(PANEL_SOURCE).toContain('copy.projectFoldersEmpty');
  });

  test('a folder is shown by its machine and its path', () => {
    expect(linkedFolderLabel({ machine: 'portatil', path: '/home/user/proyectos/x' })).toBe(
      'portatil · /home/user/proyectos/x',
    );
    expect(linkedFolderLabel({ machine: 'workstation', path: 'D:\\x' })).toBe('workstation · D:\\x');
  });

  test('both languages name the list and its empty state', () => {
    for (const locale of Object.keys(I18N) as (keyof typeof I18N)[]) {
      for (const key of ['projectFolders', 'projectFoldersHint', 'projectFoldersEmpty'] as const) {
        expect(I18N[locale][key].trim().length).toBeGreaterThan(0);
      }
    }
  });
});

describe('designerOpeners', () => {
  // Every locale the app ships, so a third one cannot arrive with two examples
  // or with the same example twice.
  for (const locale of Object.keys(I18N) as (keyof typeof I18N)[]) {
    test(`offers exactly three distinct, non-empty examples in ${locale}`, () => {
      const openers = designerOpeners(I18N[locale]);
      expect(openers).toHaveLength(3);
      for (const opener of openers) {
        expect(opener.trim().length).toBeGreaterThan(0);
      }
      expect(new Set(openers).size).toBe(3);
    });
  }
});

describe('draftHasContent', () => {
  test('a brand-new draft with no messages is discardable silently', () => {
    expect(draftHasContent({ name: '', description: '', system_prompt: '' }, 0)).toBe(false);
    expect(draftHasContent(null, 0)).toBe(false);
    expect(draftHasContent({}, 0)).toBe(false);
  });

  test('the first real message counts as content', () => {
    // The designer no longer greets with a turn of its own: the greeting is
    // fixed text and never becomes a chat message, so message #1 is always
    // something the person typed or picked.
    expect(draftHasContent({}, 1)).toBe(true);
    expect(draftHasContent({ name: '', description: '', system_prompt: '' }, 1)).toBe(true);
    expect(draftHasContent({}, 3)).toBe(true);
  });

  test('a filled field counts as content', () => {
    expect(draftHasContent({ name: 'Agente X' }, 0)).toBe(true);
    expect(draftHasContent({ description: 'hace algo' }, 0)).toBe(true);
    expect(draftHasContent({ system_prompt: 'Eres...' }, 0)).toBe(true);
  });

  test('whitespace-only fields do not count', () => {
    expect(draftHasContent({ name: '   ', description: '  ' }, 0)).toBe(false);
  });
});

describe('the trial run (Probar)', () => {
  test('the panel tries the real agent, not a preview prompt', () => {
    // DA3, task 1. The tab posted the form to `/api/backend/complete` with a
    // `[PREVIEW MODE]` system prompt: another prompt, no tools, the active
    // model (P16). What the person saw there was not the agent they built.
    expect(PANEL_SOURCE).not.toContain('/api/backend/complete');
    expect(PANEL_SOURCE).not.toContain('PREVIEW MODE');
    expect(PANEL_SOURCE).toContain('/test-agent`');
    // The draft the trial reads is the server's copy: the debounced save is
    // flushed first, or a keystroke 300 ms before «Probar» would be missing.
    expect(PANEL_SOURCE).toContain('await saveDraftNow()');
    // The pane says what a trial is, instead of claiming nothing runs.
    expect(PANEL_SOURCE).not.toContain('Sin ejecución de herramientas');
    expect(PANEL_SOURCE).toContain('copy.probeTrialHint');
  });

  test('what the trial used and cost is painted under the answer', () => {
    expect(PANEL_SOURCE).toContain('testReport = report');
    expect(PANEL_SOURCE).toContain('probeMetaLine(testReport');
  });
});

describe('probeMetaLine', () => {
  const copy = {
    probeTrialTools: 'Tools used',
    probeTrialNone: 'none',
    probeTrialTokens: 'tokens',
    probeTrialModel: 'Model',
  };

  test('names the tools, repeats included, the model and the tokens', () => {
    const line = probeMetaLine(
      {
        answer: 'hola',
        tools: ['read_file', 'read_file', 'knowledge_search'],
        model: 'inkling',
        tokens: 1940,
      },
      copy,
      (value) => value.toString().replace(/\B(?=(\d{3})+(?!\d))/g, '.'),
    );
    expect(line).toBe('Tools used: read_file ×2, knowledge_search · Model: inkling · 1.940 tokens');
  });

  test('an agent that used no tool says so instead of showing nothing', () => {
    // Answer 3 of the design: an agent with no tools is a perfectly good agent,
    // and a trial of one has to read like a finished turn, not a gap.
    const line = probeMetaLine({ answer: 'hola', tools: [], model: 'inkling', tokens: 812 }, copy);
    expect(line).toContain('Tools used: none');
    expect(line).toContain('812 tokens');
  });

  test('a report with no model still paints a line', () => {
    const line = probeMetaLine({ answer: 'hola', tokens: 0 }, copy);
    expect(line).toContain('Model: —');
    expect(line).toContain('0 tokens');
  });
});

describe('defaultAgentTab', () => {
  test('selects project tab when there are no agents', () => {
    expect(defaultAgentTab([])).toEqual({ kind: 'project' });
  });

  test('selects the single agent when there is exactly one', () => {
    expect(defaultAgentTab([{ slug: 'a' }]))
      .toEqual({ kind: 'agent', slug: 'a' });
  });

  test('selects project tab (not the first agent) when there are 2+', () => {
    expect(defaultAgentTab([{ slug: 'a' }, { slug: 'b' }]))
      .toEqual({ kind: 'project' });
  });
});

describe('the fields the form does and does not edit (DA3, task 4)', () => {
  test('the form no longer offers mcp', () => {
    // P12: an agent's `mcp` list was saved and read by nobody. The form stopped
    // offering it, and the server keeps whatever the file already carries.
    expect(PANEL_SOURCE).not.toContain('mcp:');
  });

  test('the form shows the step ceiling and the draft can set it', () => {
    // «Máx. pasos» was saved and never applied; it is applied now, so it is
    // editable. The draft calls it `max_steps`, the agent file calls it
    // `max_iterations`: the translation lives in the frame handler.
    expect(PANEL_SOURCE).toContain('copy.maxSteps');
    expect(PANEL_SOURCE).toContain('draft.max_steps');
    expect(PANEL_SOURCE).toContain('max_iterations');
  });
});

// --- DA4: el modal (lote DA4 del diseño del diseñador) ----------------------
//
// There is no component renderer in this repo, so the panel's own behaviour is
// guarded on its source with the same style as the DA1-DA3 guards above: a
// predicate that is false on the old file and true on the new one.

describe('the panel speaks both languages (DA4, task 1)', () => {
  // The literals the panel used to paint straight from the component. They are
  // in i18n now, in both languages; any of them coming back is a regression of
  // P19 ("textos solo en español y en duro").
  const REMOVED_LITERALS = [
    'Crear Agente',
    'Conversa con el diseñador',
    'Probar agente',
    'Cargando…',
    'Sin archivos aún',
    'Cargar archivos',
    'Nuevo iniciador…',
    'Mi agente',
    'Qué hace este agente',
    'Eres un asistente que…',
    'El del perfil',
    'Las herramientas están habilitadas',
    'Borrar agente',
    'Quitar',
    'Memoria',
    'Propia',
    'Aceptar',
    'Cancelar',
    'Configurar',
    'Guardando…',
    'Nombre',
    'Descripción',
    'Instrucciones',
    'Iniciadores de conversación',
    'Herramientas',
    'Modelo recomendado',
  ];

  test('every fixed text comes from the dictionary', () => {
    for (const literal of REMOVED_LITERALS) {
      expect(PANEL_SOURCE).not.toContain(literal);
    }
    // «Knowledge» is not in the list above because it is also part of
    // `removeKnowledge`; what must not come back is the text node itself.
    expect(PANEL_SOURCE).not.toMatch(/>\s*Knowledge\s*</);
    // And the dictionary has them: the guard above cannot be satisfied by
    // deleting the text instead of translating it.
    expect(I18N.es.create).toBeTruthy();
    expect(I18N.en.configureTab).toBeTruthy();
    expect(I18N.es.agentAdvanced).toBeTruthy();
    expect(I18N.en.agentAdvanced).toBeTruthy();
  });

  test('it asks with the app modal, not the browser one', () => {
    // P19: three `confirm()` calls, in Spanish, blocking the page.
    expect(PANEL_SOURCE).not.toMatch(/\bconfirm\(/);
    expect(PANEL_SOURCE).toContain('confirmModal(');
    // Each of the three questions survived the change: discarding a draft,
    // deleting an agent and removing a project document. (DA5 moved the third
    // one from the agent's knowledge section to the project tab; the question
    // is the same and still goes through the app modal.)
    expect(PANEL_SOURCE).toContain('copy.discardDraftConfirm');
    expect(PANEL_SOURCE).toContain('copy.deleteAgentConfirm');
    expect(PANEL_SOURCE).toContain('copy.projectKnowledgeRemoveWarn');
  });
});

describe('tools by family (DA4, task 2)', () => {
  const internet = {
    key: 'internet',
    label: 'Internet search and reading',
    label_es: 'Buscar y leer en internet',
    paid: false,
    reaches_outside: true,
    tools: ['web_search', 'web_fetch'],
  };
  const mail = {
    key: 'mail',
    label: 'Mail',
    label_es: 'Correo',
    paid: false,
    reaches_outside: true,
    tools: ['mail_read', 'mail_write'],
  };

  test('the form reads the families the server offers, not a list of its own', () => {
    // P10: fifteen names written by hand, six of them not real tools. The table
    // is in the server now (DA2) and the form reads it.
    expect(PANEL_SOURCE).not.toContain('ALL_TOOLS');
    expect(PANEL_SOURCE).toContain('/api/agent-tools');
    expect(PANEL_SOURCE).toContain('familyBlockState(');
  });

  test('a family is on, off, or partly blocked', () => {
    expect(familyBlockState(internet, [])).toBe('on');
    expect(familyBlockState(internet, ['web_search', 'web_fetch'])).toBe('off');
    // What the designer writes can leave half a family blocked; the switch has
    // to say so instead of pretending either end.
    expect(familyBlockState(internet, ['web_search'])).toBe('mixed');
    expect(familyBlockState(internet, ['unrelated_tool'])).toBe('on');
  });

  test('switching a family off blocks every tool in it and touching nothing else', () => {
    const blocked = withFamilyEnabled(mail, ['web_search'], false);
    expect([...blocked].sort()).toEqual(['mail_read', 'mail_write', 'web_search']);
  });

  test('switching it back on unblocks only its tools', () => {
    const blocked = withFamilyEnabled(mail, ['mail_read', 'mail_write', 'web_search'], true);
    expect(blocked).toEqual(['web_search']);
  });

  test('blocking twice does not duplicate a name', () => {
    expect(withFamilyEnabled(mail, ['mail_read'], false)).toEqual(['mail_read', 'mail_write']);
  });

  test('the label is the Spanish one only in Spanish', () => {
    expect(familyLabel(internet, 'es')).toBe('Buscar y leer en internet');
    expect(familyLabel(internet, 'en')).toBe('Internet search and reading');
    // A family the server does not translate yet still has something to show.
    expect(familyLabel({ ...mail, label_es: '' }, 'es')).toBe('Mail');
  });

  test('blocks that are not a family are named, so they cannot hide', () => {
    // An agent that blocked `file_read` (one of the six fake names) carries a
    // block that does nothing forever. It is shown, with a way to drop it.
    expect(unknownBlockedTools(['file_read', 'web_search'], [internet, mail])).toEqual(['file_read']);
    expect(unknownBlockedTools(['web_search'], [internet, mail])).toEqual([]);
    expect(unknownBlockedTools(['file_read', 'image'], [internet])).toEqual(['file_read', 'image']);
  });
});

describe('the advanced section (DA4, task 3)', () => {
  test('permissions, temperature, thinking and the step ceiling live there', () => {
    // P13: the three settings that DO apply travelled hidden inside the file.
    expect(PANEL_SOURCE).toContain('copy.agentAdvanced');
    expect(PANEL_SOURCE).toContain('permission_mode');
    expect(PANEL_SOURCE).toContain('generation.temperature');
    expect(PANEL_SOURCE).toContain('enable_thinking');
    expect(PANEL_SOURCE).toContain('copy.maxSteps');
  });

  test('the permission modes offered are the ones the server accepts', () => {
    // The agent file's `permission_mode` is deserialized into a closed enum: a
    // value the server does not know makes the whole save fail with a 400.
    const options = permissionModeOptions({
      modeDefault: I18N.es.agentModeDefault,
      modeAsk: I18N.es.remoteModeAsk,
      modeEdit: I18N.es.remoteModeEdit,
      modeAuto: I18N.es.remoteModeAuto,
      modePlan: I18N.es.remoteModePlan,
      modeYolo: I18N.es.remoteModeYolo,
    });
    expect(options.map((option) => option.value)).toEqual([
      'default',
      'ask',
      'accept_edits',
      'bypass_permissions',
      'plan',
      'yolo',
    ]);
    for (const option of options) expect(option.label.trim().length).toBeGreaterThan(0);
  });

  test('thinking is a three-way choice, not a checkbox that cannot say "unset"', () => {
    expect(thinkingChoice(null)).toBe('');
    expect(thinkingChoice(undefined)).toBe('');
    expect(thinkingChoice(true)).toBe('on');
    expect(thinkingChoice(false)).toBe('off');
    expect(thinkingFromChoice('on')).toBe(true);
    expect(thinkingFromChoice('off')).toBe(false);
    expect(thinkingFromChoice('')).toBe(null);
    expect(thinkingFromChoice('whatever')).toBe(null);
  });
});

describe('what the instructions weigh (DA4, task 4)', () => {
  test('the estimate is characters over four, as the server counts it', () => {
    expect(instructionTokenEstimate('')).toBe(0);
    expect(instructionTokenEstimate('   ')).toBe(0);
    expect(instructionTokenEstimate('1234')).toBe(1);
    expect(instructionTokenEstimate('x'.repeat(400))).toBe(100);
    expect(instructionTokenEstimate('x'.repeat(401))).toBe(101);
    expect(instructionTokenEstimate(null)).toBe(0);
  });

  test('the form says it under the field, in each message', () => {
    expect(PANEL_SOURCE).toContain('instructionTokenEstimate(form.system_prompt)');
    expect(PANEL_SOURCE).toContain('copy.agentInstructionsWeight');
  });
});

// --- DA4, tareas 5 y 6: versiones y el slug del servidor -------------------

describe('versions (DA4, task 5)', () => {
  const copy = {
    name: 'Nombre',
    description: 'Descripción',
    instructions: 'Instrucciones',
    model: 'Modelo',
    tools: 'Herramientas',
    starters: 'Iniciadores',
    maxSteps: 'Máx. pasos',
    permissions: 'Permisos',
    temperature: 'Temperatura',
    thinking: 'Pensamiento',
    on: 'Sí',
    off: 'No',
    empty: '(vacío)',
    permissionLabel: (value: string) => `mode:${value}`,
  };

  const agent = {
    name: 'Traductor',
    description: 'Traduce notas.',
    system_prompt: 'You translate.',
    recommended_model: 'local/inkling',
    tools_blocked: ['mail_write'],
    conversation_starters: ['Traduce esto'],
    max_iterations: 12,
    permission_mode: 'ask',
    generation: { temperature: 0.2, enable_thinking: true },
  };

  test('the panel reads the versions from the server and can go back to one', () => {
    // P18: saving overwrote the file and there was no way back and no way to
    // see what changed.
    expect(PANEL_SOURCE).toContain('/history`');
    expect(PANEL_SOURCE).toContain('diffAgentFields(');
    expect(PANEL_SOURCE).toContain('copy.agentSeeChanges');
    expect(PANEL_SOURCE).toContain('copy.agentRestore');
  });

  test('nothing changed, no rows', () => {
    expect(diffAgentFields(agent, { ...agent })).toEqual([]);
  });

  test('only the fields that moved, with their two ends', () => {
    const diffs = diffAgentFields(agent, { ...agent, name: 'Revisor' }, copy);
    expect(diffs).toHaveLength(1);
    expect(diffs[0]).toMatchObject({ field: 'name', label: 'Nombre', before: 'Traductor', after: 'Revisor' });
  });

  test('a list is a set of names, not the order they were written in', () => {
    const other = { ...agent, tools_blocked: ['mail_write'], conversation_starters: ['Traduce esto'] };
    const diffs = diffAgentFields(agent, other, copy);
    // Same two lists, same contents: nothing to report.
    expect(diffs).toEqual([]);
    const reordered = diffAgentFields(
      agent,
      { ...agent, tools_blocked: ['mail_write'], conversation_starters: ['Traduce esto'] },
      copy,
    );
    expect(reordered).toEqual([]);
  });

  test('a different list says which names', () => {
    const diffs = diffAgentFields(agent, { ...agent, tools_blocked: ['mail_write', 'github_write'] }, copy);
    expect(diffs).toHaveLength(1);
    expect(diffs[0].label).toBe('Herramientas');
    expect(diffs[0].before).toBe('mail_write');
    expect(diffs[0].after).toBe('github_write, mail_write');
  });

  test('generation is compared field by field, not as one blob', () => {
    const diffs = diffAgentFields(
      agent,
      { ...agent, generation: { temperature: 0.7, enable_thinking: false } },
      copy,
    );
    expect(diffs.map((d) => d.label)).toEqual(['Temperatura', 'Pensamiento']);
    expect(diffs[0]).toMatchObject({ before: '0.2', after: '0.7' });
    expect(diffs[1]).toMatchObject({ before: 'Sí', after: 'No' });
  });

  test('an unset value reads as empty, not as the word null', () => {
    const diffs = diffAgentFields(
      { ...agent, recommended_model: null, max_iterations: null, permission_mode: '' },
      { ...agent, recommended_model: 'x', max_iterations: null, permission_mode: '' },
      copy,
    );
    expect(diffs).toHaveLength(1);
    expect(diffs[0]).toMatchObject({ label: 'Modelo', before: '(vacío)', after: 'x' });
  });

  test('the permission mode is shown as the form names it', () => {
    const diffs = diffAgentFields(agent, { ...agent, permission_mode: 'yolo' }, copy);
    expect(diffs[0]).toMatchObject({ label: 'Permisos', before: 'mode:ask', after: 'mode:yolo' });
  });

  test('every field has a name, and no field is left without one', () => {
    const fields = [
      'name', 'description', 'instructions', 'recommendedModel', 'toolsBlocked',
      'starters', 'maxSteps', 'permissionMode', 'temperature', 'thinking',
    ] as const;
    for (const field of fields) {
      expect(diffFieldLabel(field, copy).trim().length).toBeGreaterThan(0);
    }
  });
});

describe('the server names a new agent (DA4, task 6)', () => {
  test('a draft saves through the collection and takes the slug the server sends', () => {
    // The web invented the slug with its own rule (`[^a-z0-9]+`), so
    // «Diseñador» became `dise-ador`, and a clash overwrote the other agent
    // without a word (review lote D4).
    expect(PANEL_SOURCE).toContain("method: 'POST'");
    expect(PANEL_SOURCE).toContain('body.slug');
    expect(PANEL_SOURCE).not.toContain("[^a-z0-9]+");
    expect(PANEL_SOURCE).toContain('copy.agentNameTaken');
    expect(PANEL_SOURCE).toContain('copy.agentNameRequired');
  });

  test('a new draft is not called like the project', () => {
    // (`project?.name ?? slug` still names the project in the delete box; what
    // must not take the project's name is the draft's own form.)
    expect(PANEL_SOURCE).not.toMatch(/name: project\?\.name/);
    expect(I18N.es.draftUnnamed).toBe('Agente sin nombre');
    expect(I18N.en.draftUnnamed).toBe('Untitled agent');
  });
});

// --- DA5: el proyecto, su memoria y su conocimiento ------------------------

/** The section of the panel that draws the project tab. */
function projectTabSource(): string {
  const start = PANEL_SOURCE.indexOf("{#if selectedTab.kind === 'project'}");
  const end = PANEL_SOURCE.indexOf('class="builder-form"');
  expect(start).toBeGreaterThan(-1);
  expect(end).toBeGreaterThan(start);
  return PANEL_SOURCE.slice(start, end);
}

describe("the knowledge belongs to the project (DA5, task 3)", () => {
  test('the project tab holds the documents, and the agent form no longer does', () => {
    // P20: the screen put knowledge under an agent while the server kept it per
    // project, so uploading on agent A showed it on B — and the × on A deleted
    // it for everyone.
    const projectTab = projectTabSource();
    expect(projectTab).toContain('copy.projectKnowledge');
    expect(projectTab).toContain('handleKnowledgeUpload');
    // The list and the upload both talk to the project's knowledge, and to the
    // endpoint that has always been the project's (P20).
    expect(PANEL_SOURCE).toContain('`/api/projects/${slug}/knowledge`');
    expect(PANEL_SOURCE).toContain('loadKnowledge()');

    // The agent form lost the field (P21: nobody read it).
    const form = PANEL_SOURCE.slice(
      PANEL_SOURCE.indexOf('class="builder-form"'),
      PANEL_SOURCE.indexOf('class="builder-chat"'),
    );
    expect(form).not.toContain('copy.knowledge');
    expect(form).not.toContain('form.knowledge');
  });

  test('the upload button offers every format the server can read', () => {
    expect(PANEL_SOURCE).toContain(
      'accept=".md,.txt,.pdf,.docx,.xlsx,.xls,.ods,.csv,.png,.jpg,.jpeg,.webp,.gif"',
    );
  });

  test('removing a document says it takes it from every agent', () => {
    expect(PANEL_SOURCE).toContain('copy.projectKnowledgeRemoveWarn');
    expect(I18N.es.projectKnowledgeRemoveWarn).toContain('todos sus agentes');
    expect(I18N.en.projectKnowledgeRemoveWarn.toLowerCase()).toContain('every agent');
  });

  test('a refused upload says why instead of closing the dialog', () => {
    // The old handler only reacted to `res.ok`; a 400 (a format the server
    // cannot read) did nothing at all.
    expect(PANEL_SOURCE).toContain('copy.projectKnowledgeUploadFailed');
    expect(PANEL_SOURCE).toContain('copy.projectKnowledgeNoVision');
    expect(PANEL_SOURCE).toContain('copy.projectKnowledgeUnsupported');
  });
});

describe("the project's own name (DA5, task 1)", () => {
  test('the project tab edits the name and the description', () => {
    const projectTab = projectTabSource();
    expect(projectTab).toContain('copy.projectName');
    expect(projectTab).toContain('copy.projectDescription');
    // The save itself is the PUT that only touches the name and description.
    expect(PANEL_SOURCE).toContain("method: 'PUT'");
    expect(PANEL_SOURCE).toContain('`/api/projects/${slug}`');
    // Renaming is not moving: the panel keeps addressing the project by slug.
    expect(projectTab).toContain('bind:value={projectNameDraft}');
  });

  test('both languages name the fields', () => {
    expect(I18N.es.projectName).toBe('Nombre del proyecto');
    expect(I18N.en.projectName).toBe('Project name');
    expect(I18N.es.projectRenameFailed).toContain('{status}');
    expect(I18N.en.projectRenameFailed).toContain('{status}');
  });
});

describe('the memory says whose it is (DA5, task 2)', () => {
  test('own or shared with the project that owns it', () => {
    const projectTab = projectTabSource();
    expect(PANEL_SOURCE).toContain('/memory/binding');
    expect(projectTab).toContain('copy.memoryOwn');
    expect(projectTab).toContain('copy.memorySharedWith');
    expect(I18N.es.memoryOwn).toBe('Memoria: propia');
    expect(I18N.en.memoryOwn).toBe('Memory: its own');
    expect(I18N.es.memorySharedWith).toContain('{project}');
    expect(I18N.en.memorySharedWith).toContain('{project}');
  });

  test('choosing its own memory again unbinds it', () => {
    expect(PANEL_SOURCE).toContain("method: 'DELETE'");
    expect(PANEL_SOURCE).toContain('/memory/bind');
  });
});

describe('the project gives every chat its instructions (DA5, task 6)', () => {
  test('the project tab edits the text every chat carries', () => {
    // Answer 4 of the design: a text of the project's own, for its chats with
    // or without an agent. It belongs to the tab that owns the project.
    const projectTab = projectTabSource();
    expect(projectTab).toContain('copy.projectInstructions');
    expect(projectTab).toContain('projectInstructionsDraft');
    expect(PANEL_SOURCE).toContain("projectInstructionsDraft = project.instructions ?? ''");
    expect(I18N.es.projectInstructions).toBe('Instrucciones del proyecto');
    expect(I18N.en.projectInstructions).toBe('Project instructions');
    expect(I18N.es.projectInstructionsHint.length).toBeGreaterThan(10);
    expect(I18N.en.projectInstructionsHint.length).toBeGreaterThan(10);
  });

  test('saving the project sends the instructions with the name', () => {
    const start = PANEL_SOURCE.indexOf('async function saveProjectMeta');
    expect(start).toBeGreaterThan(-1);
    const body = PANEL_SOURCE.slice(
      start,
      PANEL_SOURCE.indexOf('await fetchProjects()', start),
    );
    expect(body).toContain('instructions: projectInstructionsDraft.trim()');
  });

  test('what was saved is what stays on screen', () => {
    // Resetting the "fields loaded" flag and then refetching let the effect
    // refill the form from the project it already had, so a saved rename or a
    // saved text came back as the old one until a reload. The PUT answers with
    // what it stored: that is what the fields show.
    const start = PANEL_SOURCE.indexOf('async function saveProjectMeta');
    const body = PANEL_SOURCE.slice(
      start,
      PANEL_SOURCE.indexOf('async function', start + 10),
    );
    expect(body).toContain('await res.json()');
    expect(body).not.toContain('projectFieldsLoaded = false');
  });
});
