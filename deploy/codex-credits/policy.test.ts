import { test, expect } from 'bun:test';
import { createAuthGatewayRouter } from '@oh-my-pi/pi-ai/auth-gateway';
import { getBundledModel } from '@oh-my-pi/pi-catalog';
import { astra, provider, reading, select, type Account } from './policy';
import { route } from './scope';

function account(key: string, exhausted: boolean, balance: unknown, extra = {}) {
  const raw = {
    rate_limit: {
      allowed: !exhausted,
      limit_reached: exhausted,
      primary_window: { used_percent: exhausted ? 100 : 70 },
    },
    credits: { balance, has_credits: true, ...extra },
  };
  return { key, id: key, ...reading(raw, true) };
}
const plan = account('plan', false, '42.625');
const paid = account('paid', true, '42.625');
const empty = account('empty', true, '0');

test('provider permission alone never spends; use the last plan first, then return to it after reset', () => {
  expect(paid.balance).toBe(42.625);
  expect(select([paid], false).accounts).toEqual([]);
  expect(select([paid, empty, plan], true).accounts).toEqual([plan]);
  expect(select([paid, empty], true).accounts).toEqual([paid]);
  expect(select([paid, { ...plan, used: 100 }], true).paid).toBe(false);
});
test('unknown usage, invalid amounts, unlimited plans and spending caps fail closed', () => {
  const unknown = { key: 'missing', id: 'missing', ...reading(undefined, undefined) };
  expect(select([paid, unknown], true).accounts).toEqual([]);
  for (const amount of [null, undefined, '', -1, 'Infinity', 'abc', '0', false])
    expect(account('a', true, amount).paid).toBe(false);
  for (const flag of [{ overage_limit_reached: true }, { unlimited: true }, { has_credits: false }])
    expect(account('a', true, 42, flag).paid).toBe(false);
  expect(select([empty], true).accounts).toEqual([]);
});

test('the actual OMP gateway checks the resolved model and account restriction before lookup', async () => {
  // Stop at lookup, without a provider or any real account.
  const scopes = new Map<string, string[]>();
  const lookups: string[][] = [];
  const storage = {
    sessions: {
      restrict(_: string, id: string, keys: string[]) {
        scopes.set(id, keys);
      },
      unrestrict(_: string, id: string) {
        scopes.delete(id);
      },
    },
    keys: {
      async getWithCredential(_: string, id: string) {
        lookups.push(scopes.get(id)!);
        return undefined;
      },
    },
  };
  const router = createAuthGatewayRouter({
    storage: storage as any,
    resolveModel: (id) => getBundledModel(provider, id.split('/')[1]),
  });
  async function send(modelId: string, accounts: Account[], on: boolean) {
    const req = new Request('http://localhost/v1/pi/stream', {
      method: 'POST',
      body: JSON.stringify({ modelId, stream: true, context: { messages: [] } }),
    });
    const res = await route(router, storage.sessions as any, req, accounts, on);
    expect(scopes.size).toBe(0);
    return res.status;
  }
  try {
    expect(await send(astra, [paid], false)).toBe(429);
    expect(await send(`${provider}/gpt-6.2-sol`, [paid], true)).toBe(404);
    expect(await send(`${provider}/gpt-6.2-astra`, [paid], true)).toBe(404);
    expect(lookups).toEqual([]);
    expect(await send(astra, [paid, empty], true)).toBe(401);
    expect(await send(astra, [plan, paid], true)).toBe(401);
    expect(await send(`${provider}/gpt-6.2-sol`, [paid, plan], false)).toBe(401);
    expect(lookups).toEqual([['paid'], ['plan'], ['plan']]);
  } finally {
    router.close();
  }
});
