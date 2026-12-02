import { describe, expect, test } from 'bun:test';
import { authorizeUrlFrom, mcpNeedsLogin, OAUTH_CALLBACK_PATH, oauthStartPath } from './mcpOAuth';

describe('the MCP login in the web', () => {
  test('starts a login at the route that names the server, escaped', () => {
    expect(oauthStartPath('figma')).toBe('/api/mcp/oauth/start/figma');
    // A server name is whatever the person wrote in mcp.json.
    expect(oauthStartPath('mi correo/a')).toBe('/api/mcp/oauth/start/mi%20correo%2Fa');
    expect(oauthStartPath('  figma  ')).toBe('/api/mcp/oauth/start/figma');
  });

  test('knows which servers are waiting for a login', () => {
    expect(mcpNeedsLogin('required')).toBe(true);
    expect(mcpNeedsLogin('authenticated')).toBe(false);
    expect(mcpNeedsLogin('not_required')).toBe(false);
    // A view that does not say anything about a login is not asked for one.
    expect(mcpNeedsLogin(undefined)).toBe(false);
  });

  test('reads the address to open out of the answer, and nothing else', () => {
    expect(authorizeUrlFrom({ authorizeUrl: 'https://auth.example.com/authorize?x=1' })).toBe(
      'https://auth.example.com/authorize?x=1',
    );
    expect(authorizeUrlFrom({})).toBeNull();
    expect(authorizeUrlFrom({ authorizeUrl: '   ' })).toBeNull();
    expect(authorizeUrlFrom({ error: 'no dynamic registration' })).toBeNull();
    expect(authorizeUrlFrom(null)).toBeNull();
  });

  test('finishes at the route the server can receive', () => {
    expect(OAUTH_CALLBACK_PATH).toBe('/api/mcp/oauth/callback');
  });
});
