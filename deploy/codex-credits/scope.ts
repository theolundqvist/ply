import {
  AuthGatewayClientTable,
  hashAuthGatewayToken,
  type AuthGatewayRouter,
} from '@oh-my-pi/pi-ai/auth-gateway';
import type { AuthStorage } from '@oh-my-pi/pi-ai/auth-storage';
import { type Account, astra, provider, select } from './policy';

// Grants apply to the model resolved from the actual body and every account
// OMP may rotate into. The stream retains its own lease after route() returns.
export async function route(
  router: AuthGatewayRouter,
  sessions: AuthStorage['sessions'],
  req: Request,
  accounts: Account[],
  optedIn: boolean,
) {
  const selected = select(accounts, optedIn);
  if (!selected.accounts.length)
    return Response.json(
      { error: 'No confirmed Codex plan capacity or permitted credits. Check Usage.' },
      { status: 429 },
    );
  const clients = new AuthGatewayClientTable(sessions, []);
  const ticket = crypto.randomUUID();
  clients.set([
    {
      name: selected.paid ? 'ply-astra-credits' : 'ply-plan',
      tokenSha256: hashAuthGatewayToken(ticket),
      models: selected.paid ? [astra] : [`${provider}/*`],
      accounts: { [provider]: selected.accounts.map((a) => a.key) },
    },
  ]);
  const client = clients.authenticate(ticket)!;
  const release = client.retain();
  try {
    return await router.route(req, 'ply', client);
  } finally {
    release();
    clients.close();
  }
}
