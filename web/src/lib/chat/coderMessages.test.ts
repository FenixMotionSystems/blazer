import { describe, test, expect } from 'bun:test';
import { askFromProgressLine, coderMessagesToChat, coderIsCompacting, doneFromProgressLine, pendingQuestionFromProgressLine } from './coderMessages';

// Design point E (2026-09-28, compaction redesign): the coder used to drop
// `Compacting`/`Compacted` events entirely (`_ => {}` in coder.rs), so a job
// that hit the compaction ladder went quiet with no line in the log. The
// server now forwards them as `[compacting]` and
// `[compacted:{rung}:{tokensBefore}:{tokensAfter}]` progress strings (same
// bracket-tag convention as `[tool:...]`/`[ask:...]`).
describe('coderIsCompacting', () => {
  test('false with no compaction events at all', () => {
    expect(coderIsCompacting(['[tool:bash] {}'])).toBe(false);
  });

  test('true right after a [compacting] with no matching finish yet', () => {
    expect(coderIsCompacting(['[tool:bash] {}', '[compacting]'])).toBe(true);
  });

  test('false again once the matching [compacted:...] lands', () => {
    expect(
      coderIsCompacting(['[compacting]', '[compacted:auto:182000:41000]']),
    ).toBe(false);
  });

  test('true again for a SECOND compaction later in the same job', () => {
    expect(
      coderIsCompacting([
        '[compacting]',
        '[compacted:auto:182000:41000]',
        '[tool:bash] {}',
        '[compacting]',
      ]),
    ).toBe(true);
  });
});

describe('coderMessagesToChat — compaction markers', () => {
  test('[compacting] renders no message — the spinner conveys it instead', () => {
    const messages = coderMessagesToChat(['[compacting]']);
    expect(messages).toHaveLength(0);
  });

  test('[compacted:auto:182000:41000] becomes a compaction marker naming the rung and tokens', () => {
    const messages = coderMessagesToChat(['[compacted:auto:182000:41000]']);
    const marker = messages.find((m) => m.id === 'coder-0');
    expect(marker?.kind).toBe('compaction');
    expect(marker?.content).toContain('182');
    expect(marker?.content).toContain('41');
  });

  test('[compacted:micro:...] and [compacted:emergency:...] are told apart in the content', () => {
    const micro = coderMessagesToChat(['[compacted:micro:90000:70000]'])[0];
    const emergency = coderMessagesToChat(['[compacted:emergency:200000:5000]'])[0];
    expect(micro.content).not.toEqual(emergency.content);
  });

  test('an unrelated tool marker is unaffected by the new patterns', () => {
    const messages = coderMessagesToChat(['[tool:bash] {"command":"ls"}']);
    expect(messages[0].kind).toBe('tool');
  });
});

// Lote 260: a compaction notice travels as data and the web words it in the
// reader's language — the old text was one bilingual "es / en" string.
describe('coderMessagesToChat — compaction notices', () => {
  test('[compaction_notice:tail_condensed] is worded in Spanish for an es reader', () => {
    const messages = coderMessagesToChat(
      ['[compaction_notice:{"kind":"tail_condensed","stubbed_results":30,"chars_removed":12000}]'],
      undefined,
      undefined,
      'es',
    );
    const notice = messages.find((m) => m.kind === 'notice');
    expect(notice?.content).toContain('conservó enteros');
    expect(notice?.content).toContain('30');
    expect(notice?.content).not.toContain('Compaction kept');
    expect(notice?.content).not.toContain(' / ');
  });

  test('[compaction_notice:tail_condensed] is worded in English for an en reader', () => {
    const messages = coderMessagesToChat(
      ['[compaction_notice:{"kind":"tail_condensed","stubbed_results":30,"chars_removed":12000}]'],
      undefined,
      undefined,
      'en',
    );
    const notice = messages.find((m) => m.kind === 'notice');
    expect(notice?.content).toContain('Compaction kept');
    expect(notice?.content).toContain('30');
    expect(notice?.content).not.toContain('conservó enteros');
  });

  test('[compaction_notice:summary_cut] carries the finish reason, in either language', () => {
    const line = '[compaction_notice:{"kind":"summary_cut","finish_reason":"length"}]';
    const es = coderMessagesToChat([line], undefined, undefined, 'es').find((m) => m.kind === 'notice');
    const en = coderMessagesToChat([line], undefined, undefined, 'en').find((m) => m.kind === 'notice');
    expect(es?.content).toContain('length');
    expect(es?.content).toContain('no se aplicó');
    expect(en?.content).toContain('length');
    expect(en?.content).toContain('not applied');
  });
});

// Live 2026-11-30: a job that failed said so only in the side panel, and only
// while it was open. The conversation is what the person reads, so the failure
// belongs in it, last, where the log stopped.
describe('coderMessagesToChat — the job error', () => {
  test('a failed job ends the conversation with its error', () => {
    const messages = coderMessagesToChat(
      ['[tool:bash] {"command":"ls"}', 'He encontrado el fallo.'],
      'Arregla la suma',
      { type: 'error', message: 'No GitHub account connected.' },
    );

    const last = messages.at(-1);
    expect(last?.kind).toBe('error');
    expect(last?.role).toBe('system');
    expect(last?.content).toBe('No GitHub account connected.');
  });

  test('a job that has not failed adds no error line', () => {
    const messages = coderMessagesToChat(['hola'], 'Arregla la suma', 'running');
    expect(messages.some((m) => m.kind === 'error')).toBe(false);
  });

  test('a done job adds no error line', () => {
    const messages = coderMessagesToChat(['hola'], 'Arregla la suma', { type: 'done' });
    expect(messages.some((m) => m.kind === 'error')).toBe(false);
  });
});

// 2026-12-01: the label the server wrote around a question's options existed
// only in Spanish ("Opciones:"), so an English web read Spanish. The line now
// carries the question and its options as data and the card words the list.
describe('the question an agent asks, in either language', () => {
  const line =
    '[ask:{"question":"¿Keep a Changelog o formato libre?","options":["Keep a Changelog","Formato libre"]}]';

  test('the options are data, not a sentence with a label', () => {
    expect(askFromProgressLine(line)).toEqual({
      question: '¿Keep a Changelog o formato libre?',
      options: ['Keep a Changelog', 'Formato libre'],
    });
  });

  test('the card says "Opciones:" in Spanish and "Options:" in English', () => {
    const es = coderMessagesToChat([line], undefined, undefined, 'es')[0];
    const en = coderMessagesToChat([line], undefined, undefined, 'en')[0];
    expect(es.content).toContain('¿Keep a Changelog o formato libre?');
    expect(es.content).toContain('Opciones: Keep a Changelog · Formato libre');
    expect(en.content).toContain('Options: Keep a Changelog · Formato libre');
  });

  test('a question with no options stays the question', () => {
    expect(coderMessagesToChat(['[ask:{"question":"¿Sigo?","options":[]}]'], undefined, undefined, 'en')[0].content)
      .toBe('¿Sigo?');
  });

  // Lines written before the change, and every line the server already wrote to
  // a transcript on disk: a sentence with the old label inside. Shown as it is.
  test('an older line is read as the sentence it is', () => {
    const old = '[ask:¿Y ahora?\n\nOpciones: Keep a Changelog · Formato libre]';
    expect(askFromProgressLine(old)).toEqual({
      question: '¿Y ahora?\n\nOpciones: Keep a Changelog · Formato libre',
      options: [],
    });
  });

  test('a line that is not a question is not one', () => {
    expect(askFromProgressLine('[tool:bash] {}')).toBeNull();
  });
});

// The live frame and the poll have to leave the job waiting on the same thing.
// The poll answers `pending_question` (the question, nothing else); the live
// `[ask:…]` line stored its raw payload instead, so the tab that watched the
// question and a reloaded one disagreed.
describe('the question a live line leaves the job waiting on', () => {
  const line =
    '[ask:{"question":"¿Keep a Changelog o formato libre?","options":["Keep a Changelog","Formato libre"]}]';

  test('the question alone, with none of the line scaffolding', () => {
    expect(pendingQuestionFromProgressLine(line)).toBe('¿Keep a Changelog o formato libre?');
  });

  test('it is what the poll would have answered for the same question', () => {
    const asked = pendingQuestionFromProgressLine(line);
    expect(asked).not.toContain('{');
    expect(asked).not.toContain('options');
    expect(asked).not.toContain('Opciones:');
  });

  test('a question with no options is still the question', () => {
    expect(pendingQuestionFromProgressLine('[ask:{"question":"¿Sigo?","options":[]}]')).toBe('¿Sigo?');
  });

  // A line written before the payload: the sentence is all there is.
  test('an older line leaves the sentence it carries', () => {
    expect(pendingQuestionFromProgressLine('[ask:¿Y ahora?]')).toBe('¿Y ahora?');
  });

  test('any other line leaves nothing to wait on', () => {
    expect(pendingQuestionFromProgressLine('[tool:bash] {}')).toBeNull();
    expect(pendingQuestionFromProgressLine('texto del agente')).toBeNull();
  });
});

// The same for a job cut short by a restart: the sentence is the server's, the
// words are ours.
describe('a failure the server worded', () => {
  const restart = {
    type: 'error' as const,
    message: 'Server restarted while this coder job was running; the transcript was preserved, but the process is no longer attached.',
    code: 'coder_server_restarted',
  };

  test('the conversation says it in the reader language', () => {
    const es = coderMessagesToChat([], undefined, restart, 'es').at(-1);
    const en = coderMessagesToChat([], undefined, restart, 'en').at(-1);
    expect(es?.content).toContain('El servidor se reinició');
    expect(en?.content).toContain('The server restarted');
    expect(es?.kind).toBe('error');
  });

  test('a real agent error is shown as it came, whatever the language', () => {
    const agent = { type: 'error' as const, message: 'Agent error (provider: local): HTTP 401' };
    expect(coderMessagesToChat([], undefined, agent, 'es').at(-1)?.content)
      .toBe('Agent error (provider: local): HTTP 401');
  });
});

// 2026-12-01, the same day the question's label was fixed: the line that says
// the job stopped existed only in Spanish ("Parado. Tus cambios quedan…"), so an
// English web read Spanish. It travels as data with its key now.
describe('the line that says the job stopped', () => {
  const line =
    '[stopped:{"code":"coder_stopped","message":"Parado. Tus cambios quedan en el workspace del runner, listos para retomar o redirigir."}]';

  test('the words are ours, in either language', () => {
    const es = coderMessagesToChat([line], undefined, undefined, 'es')[0];
    const en = coderMessagesToChat([line], undefined, undefined, 'en')[0];
    expect(es.kind).toBe('stopped');
    expect(es.content).toContain('Parado');
    expect(en.kind).toBe('stopped');
    expect(en.content).toContain('Stopped');
    expect(en.content).not.toContain('Parado');
  });

  test('a key this build does not know keeps the sentence the server sent', () => {
    const unknown = coderMessagesToChat(
      ['[stopped:{"code":"coder_stopped_from_the_future","message":"Alto."}]'],
      undefined,
      undefined,
      'en',
    )[0];
    expect(unknown.content).toBe('Alto.');
  });

  test('a line written before the change is read as the sentence it is', () => {
    const old = coderMessagesToChat(['[stopped] Parado. Tus cambios quedan ahí.'], undefined, undefined, 'en')[0];
    expect(old.kind).toBe('stopped');
    expect(old.content).toBe('Parado. Tus cambios quedan ahí.');
  });
});

// The markers a finished compaction leaves in the log were composed in the web
// with Spanish words only ("Sesión compactada · poda de herramientas").
describe('a compaction marker, in either language', () => {
  test('Spanish names the rung in Spanish', () => {
    const es = coderMessagesToChat(['[compacted:micro:90000:70000]'], undefined, undefined, 'es')[0];
    expect(es.content).toContain('Sesión compactada');
    expect(es.content).toContain('poda de herramientas');
    expect(es.content).toContain('90.0k');
    expect(es.content).toContain('70.0k');
  });

  test('English names it in English, with no Spanish left', () => {
    const en = coderMessagesToChat(['[compacted:micro:90000:70000]'], undefined, undefined, 'en')[0];
    expect(en.content).toContain('Session compacted');
    expect(en.content).toContain('tool pruning');
    expect(en.content).not.toContain('Sesión');
    expect(en.content).not.toContain('poda');
  });

  test('the three rungs are still told apart', () => {
    const auto = coderMessagesToChat(['[compacted:auto:1000:900]'], undefined, undefined, 'en')[0];
    const micro = coderMessagesToChat(['[compacted:micro:1000:900]'], undefined, undefined, 'en')[0];
    const emergency = coderMessagesToChat(['[compacted:emergency:1000:900]'], undefined, undefined, 'en')[0];
    expect(auto.content).not.toBe(micro.content);
    expect(micro.content).not.toBe(emergency.content);
  });
});

// Batch 125, item 10: the ends of a job without a PR arrived as Spanish
// sentences from coder.rs (`no_pr_message`), inside an interface that is
// translated. The server now sends the case and the count, and the sentence is
// ours, in the reader's language — the same shape `[stopped:…]` and
// `[compacted:…]` already use.
describe('doneFromProgressLine — the end of a job without a PR', () => {
  test('no changes: one sentence per language', () => {
    expect(doneFromProgressLine('[done:no-changes]', 'es')).toBe(
      'El agente terminó sin proponer cambios: no hay commits nuevos sobre la rama base.',
    );
    expect(doneFromProgressLine('[done:no-changes]', 'en')).toBe(
      'The agent finished without proposing changes: no new commits on the base branch.',
    );
  });

  test('commits but no PR: the count is data', () => {
    expect(doneFromProgressLine('[done:no-pr:3]', 'es')).toContain('3 commit(s)');
    expect(doneFromProgressLine('[done:no-pr:3]', 'es')).toContain('no se abrió ninguna PR');
    expect(doneFromProgressLine('[done:no-pr:3]', 'en')).toContain('3 commit(s)');
    expect(doneFromProgressLine('[done:no-pr:3]', 'en')).toContain('no pull request');
  });

  test('the count missing still says the job ended', () => {
    expect(doneFromProgressLine('[done:no-pr]', 'en')).toContain('The agent finished');
    expect(doneFromProgressLine('[done:no-pr]', 'es')).toContain('El agente terminó');
  });

  test('anything else is not a done line', () => {
    expect(doneFromProgressLine('[tool:bash] {}', 'en')).toBeNull();
    expect(doneFromProgressLine('plain text', 'en')).toBeNull();
    // An old job's Spanish sentence, already in the transcript: left as it is.
    expect(doneFromProgressLine('[done] El agente terminó.', 'en')).toBeNull();
  });

  test('the rendered transcript carries the sentence, not the marker', () => {
    const messages = coderMessagesToChat(['[done:no-pr:2]'], undefined, undefined, 'en');
    expect(messages).toHaveLength(1);
    expect(messages[0].kind).toBe('done');
    expect(messages[0].content).toContain('2 commit(s)');
    expect(messages[0].content).not.toContain('[done:');
  });
});

// Lote 167: the Coder view left every "Thinking" block spinning — the job was
// finished, its PR open, and the thoughts kept turning. `MessageList` spins a
// thought while `!msg.done && !msg.isThinkingDone`, and this mapping set
// neither, so a thought was "in progress" forever: live, when the job ended,
// and again after a reload, when the transcript is read back from disk.
// A thought only turns while its turn is alive; anything else is closed and
// keeps its text behind the same fold.
describe('coderMessagesToChat — a thought only turns while its turn is alive', () => {
  // The tags the server wraps a thought in, spelled in halves: written whole,
  // the opening one is a control token and some tooling swallows it.
  const OPEN = '<' + 'think>';
  const CLOSE = '<' + '/' + 'think>';
  const think = (text: string) => `${OPEN}Razonamiento: ${text}${CLOSE}`;

  test('a thought with something after it is closed, even mid-job', () => {
    // The turn moved on: the server flushed this thought because an answer or a
    // tool call came next.
    const messages = coderMessagesToChat(
      [think('leo el repo'), '[tool:read_file]', 'Ya sé dónde está la suma.'],
      'Arregla la suma',
      'running',
    );
    const thought = messages.find((m) => m.isThinking);
    expect(thought?.isThinkingDone).toBe(true);
  });

  test('the last thought of a live job is the one still turning', () => {
    const messages = coderMessagesToChat(
      [think('leo el repo'), '[tool:read_file]', think('escribo el test')],
      'Arregla la suma',
      'running',
    );
    const thoughts = messages.filter((m) => m.isThinking);
    expect(thoughts).toHaveLength(2);
    expect(thoughts[0].isThinkingDone).toBe(true);
    expect(thoughts[1].isThinkingDone).toBeFalsy();
  });

  test('a job that ended closes every thought, the last one included', () => {
    for (const status of [
      { type: 'done' as const, pr_url: 'https://github.com/o/r/pull/7' },
      { type: 'done' as const },
      { type: 'error' as const, message: 'HTTP 401' },
      'cancelled' as const,
    ]) {
      const messages = coderMessagesToChat(
        [think('leo el repo'), '[tool:read_file]', think('escribo el test')],
        'Arregla la suma',
        status,
      );
      const thoughts = messages.filter((m) => m.isThinking);
      expect(thoughts).toHaveLength(2);
      for (const thought of thoughts) expect(thought.isThinkingDone).toBe(true);
    }
  });

  test('a transcript read back from a closed session paints every thought closed', () => {
    // What the reload gets: `coder_agent_messages_from_session` always hands the
    // reasoning over as a complete ` thinking…</think>` block, so nothing in it
    // is still being written.
    const fromDisk = [
      think('leo el repo'),
      '[tool:read_file]',
      'Hecho: 4 faltas corregidas, commit y PR abierta.',
      '[pr] https://github.com/o/r/pull/7',
    ];
    const messages = coderMessagesToChat(fromDisk, 'Corrige el README', {
      type: 'done',
      pr_url: 'https://github.com/o/r/pull/7',
    });
    const thought = messages.find((m) => m.isThinking);
    expect(thought?.isThinkingDone).toBe(true);
    // The content is still there, behind the fold.
    expect(thought?.thinkingContent).toContain('leo el repo');
  });
});

// Decision of 13-12-2026 (tanda A2): where nobody can be asked — a coder job —
// the approval is still granted, and the agent's loop leaves one line saying
// so. The server forwards it as `[notice] <sentence>` (coder.rs, the SkillNotice
// arm), and it is a note in the transcript, not an answer from the model.
describe('coderMessagesToChat — notices the agent loop asked for', () => {
  test('[notice] becomes a system note with the sentence, not assistant text', () => {
    const line =
      '[notice] Se aprobó sin preguntar (no había a quién): `bash` — esta ejecución no tiene canal para preguntar. It was approved without asking (there was nobody to ask): `bash` — this run has no channel to ask on';
    const [message] = coderMessagesToChat([line]);
    expect(message.role).toBe('system');
    expect(message.kind).toBe('notice');
    expect(message.content).toContain('Se aprobó sin preguntar');
    expect(message.content).toContain('bash');
    expect(message.content).not.toContain('[notice]');
  });

  test('a job that never needed one has no notice in it', () => {
    const messages = coderMessagesToChat(['[tool:bash] {"command":"ls"}']);
    expect(messages.some((message) => message.kind === 'notice')).toBe(false);
  });
});
