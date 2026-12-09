import { describe, expect, test } from 'bun:test';
import { mount, target, tick, stubFetch } from '$lib/testing/svelte-client';
import type { ChatMessage } from '$lib/types';

// Lote 166: una llamada al envoltorio `workspace_exec` se pintaba como
// «workspace_exec» + sus argumentos JSON, que es el envoltorio y no la orden.
// Lo que el modelo ejecutó es `cargo test …`, y eso es lo que la tarjeta dice:
// la orden sola, con su salida plegable detrás, igual que se pinta `bash`.
//
// Se monta el componente real, como `MessageList.errorCard.test.ts`: los textos
// que se buscan son lo que una persona lee.

const MessageList = (await import('./MessageList.svelte')).default;

stubFetch();

function mountTurn(toolCalls: ChatMessage['toolCalls']): HTMLElement {
  const host = target();
  const message = {
    id: 'm1',
    role: 'assistant',
    content: '',
    timestamp: '12:00',
    done: true,
    toolCalls,
  } as ChatMessage;
  mount(MessageList, { target: host, props: { messages: [message] } });
  return host;
}

const shellCall = (name: string, args: unknown) => [
  {
    id: 't1',
    name,
    args: JSON.stringify(args),
    status: 'done' as const,
    output: 'ok. 3 passed; 0 failed',
  },
];

describe('the workspace_exec card', () => {
  test('paints the order alone, with the prompt, not the JSON wrapper', async () => {
    const host = mountTurn(
      shellCall('workspace_exec', {
        command: 'cargo test -p blazer-core',
        cwd: 'repo/blazer',
        profile: 'compile',
        timeout_ms: 600000,
      }) as ChatMessage['toolCalls']
    );
    await tick();

    const line = host.querySelector('.tool-shell-command');
    expect(line?.textContent).toBe('$ cargo test -p blazer-core');
    // The wrapper — the tool's name and the rest of the args — is not the row.
    expect(host.textContent ?? '').not.toContain('workspace_exec');
    expect(host.textContent ?? '').not.toContain('timeout_ms');
  });

  test('its output is still behind the fold', async () => {
    const host = mountTurn(
      shellCall('workspace_exec', { command: 'cargo test' }) as ChatMessage['toolCalls']
    );
    await tick();

    expect(host.querySelector('.tool-summary')?.getAttribute('aria-expanded')).toBe('false');
    const summary = host.querySelector('.tool-summary') as HTMLButtonElement;
    summary.click();
    await tick();
    expect(host.textContent ?? '').toContain('ok. 3 passed; 0 failed');
  });

  test('a bash call is painted the same way', async () => {
    const host = mountTurn(shellCall('bash', { command: 'cargo check' }) as ChatMessage['toolCalls']);
    await tick();

    expect(host.querySelector('.tool-shell-command')?.textContent).toBe('$ cargo check');
    expect(host.textContent ?? '').not.toContain('bash');
  });

  test('a tool that is not a shell keeps its name and its args', async () => {
    const host = mountTurn(
      shellCall('read_file', { path: 'src/main.rs' }) as ChatMessage['toolCalls']
    );
    await tick();

    expect(host.querySelector('.tool-shell-command')).toBeNull();
    expect(host.textContent ?? '').toContain('read_file');
    expect(host.textContent ?? '').toContain('src/main.rs');
  });
});
