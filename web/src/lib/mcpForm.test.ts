import { describe, expect, test } from 'bun:test';
import { buildMcpServerBody, mcpFormProblem } from './mcpForm';

// What the form sends decides which kind of server Blazer runs: a command
// starts a process on the machine, a url points at one that is already
// running. Getting that wrong in either direction fails in a way the person
// cannot see from the form.

const empty = { name: '', command: '', args: '', url: '', tokenEnv: '', trustReadOnlyHints: false };

describe('which kind of server the form describes', () => {
  test('a command is a local server, and its arguments are split on spaces', () => {
    const body = buildMcpServerBody({
      ...empty,
      name: 'files',
      command: ' npx ',
      args: '  -y  @modelcontextprotocol/server-filesystem /tmp ',
    });

    expect(body).toEqual({
      name: 'files',
      serverType: 'stdio',
      command: 'npx',
      args: ['-y', '@modelcontextprotocol/server-filesystem', '/tmp'],
    });
  });

  test('a url is a remote server, and it wins over a command left behind', () => {
    const body = buildMcpServerBody({
      ...empty,
      name: 'mail',
      command: 'npx',
      url: ' https://mcp.example.com/mcp ',
    });

    expect(body).toEqual({
      name: 'mail',
      serverType: 'http',
      url: 'https://mcp.example.com/mcp',
    });
  });

  test('the variable of the key travels with a remote server', () => {
    const body = buildMcpServerBody({
      ...empty,
      name: 'mail',
      url: 'https://mcp.example.com/mcp',
      tokenEnv: ' MAIL_MCP_KEY ',
    });

    expect(body).toEqual({
      name: 'mail',
      serverType: 'http',
      url: 'https://mcp.example.com/mcp',
      bearerTokenEnv: 'MAIL_MCP_KEY',
    });
  });

  test('a local server carries no key variable', () => {
    const body = buildMcpServerBody({
      ...empty,
      name: 'files',
      command: 'run-me',
      tokenEnv: 'MAIL_MCP_KEY',
    });

    expect(body).not.toHaveProperty('bearerTokenEnv');
  });

  test('an empty argument box is no arguments at all', () => {
    const body = buildMcpServerBody({ ...empty, name: 'files', command: 'run-me', args: '   ' });

    expect(body).not.toHaveProperty('args');
  });
});

describe('what still stops the form from being saved', () => {
  test('a server with no name has nothing to be called', () => {
    expect(mcpFormProblem({ ...empty })).toBe('mcpNeedName');
  });

  test('a server with neither command nor url is neither kind', () => {
    expect(mcpFormProblem({ ...empty, name: 'x' })).toBe('mcpNeedTarget');
  });

  test('a url that is not http cannot be reached', () => {
    expect(mcpFormProblem({ ...empty, name: 'x', url: 'mcp.example.com/mcp' })).toBe('mcpNeedUrl');
    expect(mcpFormProblem({ ...empty, name: 'x', url: 'ftp://example.com' })).toBe('mcpNeedUrl');
  });

  test('a command is enough, and an https url is enough', () => {
    expect(mcpFormProblem({ ...empty, name: 'x', command: 'run-me' })).toBeNull();
    expect(mcpFormProblem({ ...empty, name: 'x', url: 'https://example.com/mcp' })).toBeNull();
  });
});

// Decision of 11-12, question 23.4: «trust its “read-only”» is a box in the
// form, off by default, and it only travels when the person checks it. The
// server keeps its own answer when the form says nothing.
describe('whether the server’s read-only hint is believed', () => {
  test('a box left alone sends nothing, so the server keeps what it had', () => {
    const body = buildMcpServerBody({ ...empty, name: 'files', command: 'run-me' });

    expect(body).not.toHaveProperty('trustReadOnlyHints');
  });

  test('a checked box travels with a local server', () => {
    const body = buildMcpServerBody({
      ...empty,
      name: 'files',
      command: 'run-me',
      trustReadOnlyHints: true,
    });

    expect(body.trustReadOnlyHints).toBe(true);
  });

  test('a checked box travels with a remote server too', () => {
    const body = buildMcpServerBody({
      ...empty,
      name: 'mail',
      url: 'https://mcp.example.com/mcp',
      trustReadOnlyHints: true,
    });

    expect(body.trustReadOnlyHints).toBe(true);
    expect(body.bearerTokenEnv).toBeUndefined();
  });
});
