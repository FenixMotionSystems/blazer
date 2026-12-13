import { describe, test, expect } from 'bun:test';
import { parseSlash, runSlash, type SlashDeps } from './commands';

function deps(overrides: Partial<SlashDeps> = {}): SlashDeps & { calls: string[] } {
  const calls: string[] = [];
  return {
    calls,
    isServerMode: () => true,
    activeProviderId: () => 'primalabs',
    activeModel: () => 'mimo-v2.6-pro',
    setServerModel: async (m) => void calls.push(`setServerModel(${m})`),
    setServerProvider: async (p) => void calls.push(`setServerProvider(${p})`),
    setDirectModel: (m) => void calls.push(`setDirectModel(${m})`),
    setEffort: async (v) => void calls.push(`setEffort(${v})`),
    setConnectionMode: (m) => void calls.push(`setConnectionMode(${m})`),
    sessionStatus: async () => null,
    sessionPair: () => ({ providerId: null, model: null }),
    sessionSpend: async () => null,
    compactSession: () => void calls.push('compactSession'),
    renameChat: async (title) => ({ ok: true as const, title }),
    recapChat: async () => null,
    currentChatMode: () => 'chat',
    setChatMode: (m) => void calls.push(`setChatMode(${m})`),
    newChat: () => void calls.push('newChat'),
    isBusy: () => false,
    ...overrides,
  };
}

describe('parseSlash', () => {
  test('splits name and argument', () => {
    expect(parseSlash('/model  mimo-v2.6-flash')).toEqual({ name: '/model', arg: 'mimo-v2.6-flash' });
    expect(parseSlash('/help')).toEqual({ name: '/help', arg: '' });
    expect(parseSlash('/?')).toEqual({ name: '/?', arg: '' });
  });

  test('a message that is not a command is passthrough', () => {
    expect(parseSlash('hola, ¿qué tal?')).toBeNull();
    expect(parseSlash('ls /foo')).toBeNull();
    expect(parseSlash('')).toBeNull();
  });

  test('a path pasted at the start of a message is not a command', () => {
    expect(parseSlash('/etc/hosts no resuelve, ¿por qué?')).toBeNull();
    expect(parseSlash('/home/user/x.txt')).toBeNull();
    expect(parseSlash('/etc/hosts?')).toBeNull();
    expect(parseSlash('/notas.txt se corrompió')).toBeNull();
    expect(parseSlash('/')).toBeNull();
  });

  test('command names are letters, with dashes allowed inside', () => {
    expect(parseSlash('/foo-bar x')).toEqual({ name: '/foo-bar', arg: 'x' });
  });
});

describe('runSlash', () => {
  test('unknown commands answer instantly instead of reaching the model', async () => {
    const d = deps();
    const r = await runSlash('/shrug', d);
    expect(r.kind).toBe('answer');
    expect((r as { text: string }).text).toContain('/shrug');
    expect(d.calls).toEqual([]);
  });

  // Lote 222, punto 8: a near miss suggests the order it looks like, and the
  // same line submitted again goes to the model as typed. The note says so;
  // the insisting is ChatInput's to remember.
  test('a near miss of an order suggests it instead of just refusing', async () => {
    const d = deps();
    const r = await runSlash('/mdoe auto', d);
    expect(r.kind).toBe('near-miss');
    expect((r as { name: string }).name).toBe('/mdoe');
    expect((r as { text: string }).text).toContain('/mode');
    expect((r as { text: string }).text).toContain('Enter');
    expect(d.calls).toEqual([]);
  });

  test('a command that resembles nothing stays a plain unknown', async () => {
    const d = deps();
    const r = await runSlash('/shrug', d);
    expect(r.kind).toBe('answer');
  });

  test('a path at the start of a message goes to the model as chat', async () => {
    const d = deps();
    for (const msg of ['/etc/hosts no resuelve, ¿por qué?', '/home/user/x.txt', '/etc/hosts?']) {
      const r = await runSlash(msg, d);
      expect(r.kind).toBe('passthrough');
    }
    expect(d.calls).toEqual([]);
  });

  test('model switches land through the right path for the mode', async () => {
    const server = deps();
    const r = await runSlash('/model mimo-v2.6-flash', server);
    expect(server.calls).toEqual(['setServerModel(mimo-v2.6-flash)']);
    expect((r as { text: string }).text).toContain('mimo-v2.6-flash');

    const direct = deps({ isServerMode: () => false });
    await runSlash('/lm qwen3', direct);
    expect(direct.calls).toEqual(['setDirectModel(qwen3)']);
  });

  test('model without argument opens the picker instead of answering', async () => {
    const r = await runSlash('/model', deps());
    expect(r.kind).toBe('open-model');
  });

  test('effort validates its level and clears on auto', async () => {
    const d = deps();
    await runSlash('/effort xhigh', d);
    expect(d.calls).toEqual(['setEffort(xhigh)']);
    await runSlash('/e auto', d);
    expect(d.calls).toEqual(['setEffort(xhigh)', 'setEffort()']);
    const bad = await runSlash('/effort turbo', deps());
    expect((bad as { text: string }).text).toContain('/effort');
  });

  test('effort accepts the whole ladder models publish, not only the middle of it', async () => {
    // Inkling's template takes none/minimal/low/medium/high/xhigh/max; the web
    // used to answer «Uso: /effort …» to max, minimal and none.
    const d = deps();
    for (const level of ['none', 'minimal', 'max']) await runSlash(`/effort ${level}`, d);
    expect(d.calls).toEqual(['setEffort(none)', 'setEffort(minimal)', 'setEffort(max)']);
  });

  test('effort without argument opens the control and changes nothing', async () => {
    // It used to answer with the current level and the usage line. The order
    // configures, so it opens the selector it configures (decided 02-12), and
    // opening it must never be read as «auto».
    const d = deps();
    const r = await runSlash('/effort', d);
    expect(r).toEqual({ kind: 'open-model', focus: 'effort' });
    expect(d.calls).toEqual([]);
  });

  test('effort in direct mode says the mode has none — and names no tool', async () => {
    const d = deps({ isServerMode: () => false });
    const r = await runSlash('/effort high', d);
    expect((r as { text: string }).text).toContain('directo');
    expect(d.calls).toEqual([]);
  });

  test('connection mode switches answer instantly', async () => {
    const d = deps();
    await runSlash('/direct', d);
    await runSlash('/server', d);
    expect(d.calls).toEqual(['setConnectionMode(direct)', 'setConnectionMode(server)']);
  });

  test('mid-generation answers say the change lands next turn', async () => {
    const d = deps({ isBusy: () => true });
    const r = await runSlash('/model mimo-v2.6-flash', d);
    const text = (r as { text: string }).text;
    expect(text).toContain('siguiente turno');
  });

  test('quiet when idle: the change lands now', async () => {
    const r = await runSlash('/model mimo-v2.6-flash', deps({ isBusy: () => false }));
    expect((r as { text: string }).text).not.toContain('siguiente turno');
  });

  test('help and unknown never go to the model, aliases included', async () => {
    for (const cmd of ['/help', '/h', '/?', '/clear', '/c', '/new', '/n']) {
      const d = deps();
      const r = await runSlash(cmd, d);
      expect(r.kind).toBe('answer');
    }
  });

  test('/clear starts a new chat, like /new (it does not just empty the screen)', async () => {
    const d = deps();
    const r = await runSlash('/clear', d);
    expect(d.calls).toEqual(['newChat']);
    expect((r as { text: string }).text).toContain('Chat nuevo');
    await runSlash('/c', d);
    await runSlash('/n', d);
    expect(d.calls).toEqual(['newChat', 'newChat', 'newChat']);
  });

  test('help names /clear next to /new', async () => {
    const r = await runSlash('/help', deps());
    expect((r as { text: string }).text).toContain('/clear, /new');
  });

  test('a plain message is passthrough', async () => {
    const r = await runSlash('explica el IRS2092', deps());
    expect(r.kind).toBe('passthrough');
  });
});

describe('runSlash /status and /cost', () => {
  const status = {
    mode: 'chat', messages: 4, usedTokens: 1_000, real: true,
    estimatedTokens: 1_000, maxContextTokens: 200_000, autoCompactAtTokens: 180_000,
    lastInputTokens: 1_000,
  };

  test('/status draws a card with the pair, the context and the mode — and never asks the model', async () => {
    const d = deps({
      sessionStatus: async () => status,
      sessionPair: () => ({ providerId: 'primalabs', model: 'mimo-v2.6-pro' }),
    });
    const r = await runSlash('/status', d);
    expect(r.kind).toBe('card');
    const card = (r as { card: { rows: { label: string; value: string }[] } }).card;
    expect(card.rows.map((row) => row.label)).toEqual(['Proveedor', 'Modelo', 'Contexto', 'Mensajes', 'Modo']);
    expect(d.calls).toEqual([]);
  });

  test('/cost draws the session spend from the ledger', async () => {
    const d = deps({
      sessionSpend: async () => ({ enabled: true, calls: 3, costUsd: 0.5, inputTokens: 2_000, outputTokens: 100, cachedTokens: 0 }),
    });
    const r = await runSlash('/cost', d);
    expect(r.kind).toBe('card');
    expect((r as { card: { rows: unknown[] } }).card.rows.length).toBe(3);
    expect(d.calls).toEqual([]);
  });

  test('neither has figures in direct mode, and says why', async () => {
    const d = deps({ isServerMode: () => false });
    for (const cmd of ['/status', '/cost']) {
      const r = await runSlash(cmd, d);
      expect(r.kind).toBe('answer');
      expect((r as { text: string }).text).toContain('servidor');
    }
    expect(d.calls).toEqual([]);
  });
});

describe('runSlash /rename', () => {
  test('rename asks for the title the sidebar pencil would save', async () => {
    const d = deps({ renameChat: async (title) => ({ ok: true, title: title.trim() }) });
    const r = await runSlash('/rename Presupuesto del NAS', d);
    expect((r as { text: string }).text).toContain('Presupuesto del NAS');
  });

  test('rename with no title explains how it is used', async () => {
    const d = deps();
    const r = await runSlash('/rename', d);
    expect((r as { text: string }).text).toContain('/rename');
    expect(d.calls).toEqual([]);
  });

  test('a chat that runs on the other computer keeps its title there', async () => {
    const d = deps({ renameChat: async () => ({ ok: false, reason: 'remote' as const }) });
    const r = await runSlash('/rename Otro título', d);
    expect((r as { text: string }).text).toContain('otro equipo');
  });
});

describe('runSlash /recap', () => {
  test('recap shows the summary and the next step the server wrote', async () => {
    const d = deps({ recapChat: async () => ({ summary: 'Vas por el login.', nextAction: 'Probar el token' }) });
    const r = await runSlash('/recap', d);
    const text = (r as { text: string }).text;
    expect(text).toContain('Vas por el login.');
    expect(text).toContain('Probar el token');
  });

  test('a conversation too short to recap says so instead of calling a model', async () => {
    const d = deps({ recapChat: async () => ({ summary: null, nextAction: null, reason: 'too_short' }) });
    const r = await runSlash('/recap', d);
    expect((r as { text: string }).text).toContain('corta');
  });

  test('recap needs the server that holds the transcript', async () => {
    const d = deps({ isServerMode: () => false });
    const r = await runSlash('/recap', d);
    expect((r as { text: string }).text).toContain('servidor');
    expect(d.calls).toEqual([]);
  });
});

describe('runSlash /compact', () => {
  test('compact asks the server to compact this chat, and says nothing to the model', async () => {
    const d = deps();
    const r = await runSlash('/compact', d);
    expect(r.kind).toBe('compact');
    expect(d.calls).toEqual(['compactSession']);
  });

  test('direct mode has no session on a server to compact', async () => {
    const d = deps({ isServerMode: () => false });
    const r = await runSlash('/compact', d);
    expect(r.kind).toBe('answer');
    expect((r as { text: string }).text).toContain('servidor');
    expect(d.calls).toEqual([]);
  });

  test('help names every order of this lote', async () => {
    const text = ((await runSlash('/help', deps())) as { text: string }).text;
    expect(text).toContain('/status');
    expect(text).toContain('/cost');
    expect(text).toContain('/compact');
    expect(text).toContain('/rename');
    expect(text).toContain('/recap');
  });
});

describe('runSlash /mode', () => {
  test('mode with no argument opens the picker above the composer instead of the settings', async () => {
    // Decided 13-12 (lote 39, tanda A6): like the TUI — a small selector on
    // the spot, the current mode marked, never Settings and never a paragraph.
    const d = deps({ currentChatMode: () => 'chat' });
    const r = await runSlash('/mode', d);
    expect(r).toEqual({ kind: 'open-mode-menu' });
    expect(d.calls).toEqual([]);
  });

  test('mode sets the mode the next turn travels with', async () => {
    const d = deps({ currentChatMode: () => 'chat' });
    const r = await runSlash('/mode auto', d);
    expect(d.calls).toEqual(['setChatMode(auto)']);
    expect((r as { text: string }).text).toContain('auto');
  });

  test('a mode the web does not have is refused, and the answer lists the ones it has', async () => {
    const d = deps();
    const r = await runSlash('/mode yolo', d);
    const text = (r as { text: string }).text;
    expect(d.calls).toEqual([]);
    expect(text).toContain('chat, ask, edit, auto, plan');
  });

  test('mode in direct mode says the server is the one that applies it', async () => {
    const d = deps({ isServerMode: () => false });
    const r = await runSlash('/mode auto', d);
    expect(d.calls).toEqual([]);
    expect((r as { text: string }).text).toContain('directo');
    // And with no argument there is still nothing to configure: the answer says
    // why, rather than opening a section that would not do anything.
    const bare = await runSlash('/mode', deps({ isServerMode: () => false }));
    expect(bare.kind).toBe('answer');
  });

  test('help names /mode', async () => {
    const r = await runSlash('/help', deps());
    expect((r as { text: string }).text).toContain('/mode');
  });
});

describe('the orders that configure open the control, with no argument', () => {
  test('/model opens the model picker on the model list', async () => {
    const d = deps();
    expect(await runSlash('/model', d)).toEqual({ kind: 'open-model', focus: 'model' });
    expect(d.calls).toEqual([]);
  });

  test('/provider opens the same selector on the provider column', async () => {
    const d = deps();
    expect(await runSlash('/provider', d)).toEqual({ kind: 'open-model', focus: 'provider' });
    expect(d.calls).toEqual([]);
  });

  test('/effort opens the selector with the effort menu, and writes nothing', async () => {
    const d = deps();
    expect(await runSlash('/effort', d)).toEqual({ kind: 'open-model', focus: 'effort' });
    // Opening the menu must never be read as «auto»: it used to reset the level.
    expect(d.calls).toEqual([]);
  });

  test('with an argument the same orders still apply it, and answer', async () => {
    const d = deps();
    const model = await runSlash('/model maybe-a-model', d);
    const provider = await runSlash('/provider some-provider', d);
    const effort = await runSlash('/effort high', d);
    const mode = await runSlash('/mode ask', d);
    expect(d.calls).toEqual([
      'setServerModel(maybe-a-model)',
      'setServerProvider(some-provider)',
      'setEffort(high)',
      'setChatMode(ask)',
    ]);
    for (const r of [model, provider, effort, mode]) expect(r.kind).toBe('answer');
  });

  test('/btw opens the margin, with the question when one came along', async () => {
    const d = deps();
    expect(await runSlash('/btw ¿por qué falló el login?', d)).toEqual({
      kind: 'aside',
      question: '¿por qué falló el login?',
    });
    // Without a question the panel opens with the box focused: the order is
    // the way in, not a message.
    expect(await runSlash('/btw', d)).toEqual({ kind: 'aside', question: '' });
    expect(d.calls).toEqual([]);
  });

  test('/btw is answered, not opened, where there is no transcript to copy', async () => {
    const direct = deps({ isServerMode: () => false });
    const r = await runSlash('/btw ¿por qué?', direct);
    expect(r.kind).toBe('answer');
    expect((r as { text: string }).text).toContain('margen');
  });

  test('direct mode answers instead of opening a selector it cannot use', async () => {
    const direct = deps({ isServerMode: () => false });
    expect((await runSlash('/provider', direct)).kind).toBe('answer');
    expect((await runSlash('/effort', direct)).kind).toBe('answer');
  });
});
