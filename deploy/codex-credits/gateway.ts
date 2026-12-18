// A private, Codex-only OMP router. Never hand a request to an unrestricted
// gateway: OMP can rotate accounts on a retry, including into paid overage.
import { readFileSync, renameSync, writeFileSync, rmSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { resolveCredentialIdentityKey } from '@oh-my-pi/pi-ai';
import { discoverAuthStorage } from '@oh-my-pi/pi-ai/auth-broker/discover';
import { buildUsageCredential } from '@oh-my-pi/pi-ai/auth/usage-cache';
import { createAuthGatewayRouter } from '@oh-my-pi/pi-ai/auth-gateway';
import { getBundledModel } from '@oh-my-pi/pi-catalog';
import { type Account, astra, provider, reading } from './policy';
import { route } from './scope';

const dir = join(process.env.PLY_HOME || join(homedir(), '.ply'), 'codex-credits');
const socket = join(dir, 'gateway.sock');
const storage = await discoverAuthStorage({ retryUnreachableBroker: false });
const usage = storage.usage.providerFor(provider)!;
const router = createAuthGatewayRouter({
  storage,
  resolveModel(id) {
    if (id.startsWith(`${provider}/`)) return getBundledModel(provider, id.slice(provider.length + 1));
  },
});

async function sample() {
  await storage.credentials.poll();
  const rows = storage.credentials
    .list(provider)
    .filter((r) => !r.disabledCause && r.credential.type === 'oauth');
  const accounts: Account[] = await Promise.all(
    rows.map(async ({ credential }) => {
      const key = resolveCredentialIdentityKey(provider, credential);
      if (!key || credential.type !== 'oauth' || !credential.accountId) throw Error('Missing Codex identity');
      const id = new Bun.CryptoHasher('sha256')
        .update(provider + credential.accountId)
        .digest('hex')
        .slice(0, 24);
      const report = await usage
        .fetchUsage(
          { provider, credential: buildUsageCredential(credential), signal: AbortSignal.timeout(10_000) },
          { fetch },
        )
        .catch(() => null);
      return { id, key, ...reading(report?.raw, report?.metadata?.allowed) };
    }),
  );
  if (
    new Set(accounts.map((a) => a.key)).size !== accounts.length ||
    new Set(accounts.map((a) => a.id)).size !== accounts.length
  )
    throw Error('Ambiguous Codex identities');
  const sampled = Date.now();
  // Only the same opaque IDs used by Ply and numeric balances leave this process.
  const balances = Object.fromEntries(accounts.map((a) => [a.id, a.balance]));
  writeFileSync(join(dir, 'snapshot.tmp'), JSON.stringify({ sampled, balances }), { mode: 0o600 });
  renameSync(join(dir, 'snapshot.tmp'), join(dir, 'snapshot.json'));
  return { sampled, accounts };
}

let last: Awaited<ReturnType<typeof sample>> | undefined;
let pending: ReturnType<typeof sample> | undefined;
function refresh() {
  return (pending ??= sample()
    .then((data) => (last = data))
    .finally(() => (pending = undefined)));
}
function optedIn() {
  try {
    return readFileSync(join(dir, 'allow-astra'), 'utf8') === astra;
  } catch {
    return false;
  }
}

async function dispatch(req: Request) {
  if (req.method !== 'POST' || new URL(req.url).pathname !== '/v1/pi/stream')
    return new Response(null, { status: 404 });
  // Coalesce simultaneous probes. Near the end of quota and on paid requests
  // always recheck; a reset must return new requests to the subscription.
  const data =
    last && Date.now() - last.sampled < 30_000 && last.accounts.some((a) => a.plan && a.used < 95)
      ? last
      : await refresh();
  return route(router, storage.sessions, req, data.accounts, optedIn());
}

await refresh();
setInterval(() => {
  if (!last || Date.now() - last.sampled >= 240_000)
    void refresh().catch(() => console.warn('Codex usage unavailable'));
}, 60_000);
rmSync(socket, { force: true });
// @ts-expect-error Bun 1.4 honors idleTimeout on Unix sockets but declares it only for TCP.
Bun.serve({
  unix: socket,
  // Bun can reapply its default idle timeout once the response starts streaming.
  // Match OMP's server-wide limit so silent reasoning doesn't cut the stream short.
  idleTimeout: 255,
  fetch: dispatch,
  error: () => Response.json({ error: 'Codex usage unavailable; credit routing paused.' }, { status: 503 }),
});
