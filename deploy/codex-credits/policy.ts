export const provider = 'openai-codex';
export const astra = `${provider}/gpt-6.3-astra`;

// Keep the plan verdict separate from OMP's effective verdict: OMP folds
// permission to use overage into metadata.allowed even on a spent plan.
export function reading(raw: any, effectiveAllow: unknown) {
  const credits = raw?.credits;
  const value = credits?.balance;
  const amount = typeof value === 'string' && /^\d+(\.\d+)?$/.test(value) ? Number(value) : value;
  const balance = Number.isFinite(amount) && amount >= 0 ? (amount as number) : null;
  const limit = raw?.rate_limit;
  const windows = [limit?.primary_window, limit?.secondary_window].filter(Boolean);
  const used = Math.max(...windows.map((w) => w.used_percent));
  const known =
    windows.length > 0 && windows.every((w) => Number.isFinite(w.used_percent) && w.used_percent >= 0);
  const exhausted = known && limit.limit_reached === true;
  const plan = known && limit.allowed === true && limit.limit_reached === false;
  const paid =
    exhausted &&
    effectiveAllow === true &&
    balance !== null &&
    balance > 0 &&
    credits.has_credits === true &&
    credits.unlimited !== true &&
    credits.overage_limit_reached !== true &&
    raw.spend_control?.reached !== true;
  return { balance, plan, exhausted, paid, used };
}

export type Account = ReturnType<typeof reading> & { id: string; key: string };

export function select(accounts: Account[], optedIn: boolean) {
  // Codex rounds the displayed percentage. Prefer accounts with headroom;
  // never infer exhaustion (and thus consent to fall back) from rounding.
  const plan = accounts.filter((a) => a.plan);
  const comfortable = plan.filter((a) => a.used < 95);
  if (comfortable.length) return { accounts: comfortable, paid: false };
  const room = plan.filter((a) => a.used < 100);
  if (plan.length) return { accounts: room.length ? room : plan, paid: false };
  // Unknown/unavailable accounts cannot prove all subscriptions are spent.
  const eligible = optedIn && accounts.every((a) => a.exhausted) ? accounts.filter((a) => a.paid) : [];
  return { accounts: eligible, paid: true };
}
