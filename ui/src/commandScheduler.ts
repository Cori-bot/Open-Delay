import type { Command, CommandResult } from './types';

type Request = Omit<Command, 'id'>;
export type Outcome = { kind: 'done'; result: CommandResult } | { kind: 'skipped' };

export function isLiveCommand(command: Request) {
  return command.action === 'go_live' || command.action === 'panic' || command.action === 'cancel_drain' || ((command.action === 'set_delay' || command.action === 'prepare_delay') && command.delay_ms === 0);
}
const delaysOutput = (command: Request) => ['set_delay', 'prepare_delay', 'toggle_delay'].includes(command.action) && command.delay_ms !== 0;
const settle = (promise: Promise<unknown>) => promise.then(() => undefined, () => undefined);
const applied = (result: CommandResult) => result.success || result.results?.some(route => route.success);

/**
 * Ordinary commands are dispatched in click order. A return to live never waits behind them:
 * it is sent at once, drops commands that were still queued, and is sent again if a delay
 * request already in flight turns out to have been applied after it.
 */
export function createCommandScheduler(send: (command: Request) => Promise<CommandResult>) {
  let tail: Promise<unknown> = Promise.resolve();
  let active = 0;
  let latestLive: { command: Request; result: Promise<CommandResult> } | undefined;
  let supersede = () => {};
  let superseded = new Promise<void>(resolve => { supersede = resolve; });
  function runLive(command: Request): Promise<Outcome> {
    supersede();
    superseded = new Promise<void>(resolve => { supersede = resolve; });
    active += 1;
    const result = Promise.resolve().then(() => send(command));
    latestLive = { command, result };
    const job = result.then((value): Outcome => ({ kind: 'done', result: value })).finally(() => { active -= 1; });
    tail = Promise.all([settle(tail), settle(job)]);
    return job;
  }
  function run(command: Request): Promise<Outcome> {
    if (isLiveCommand(command)) return runLive(command);
    const liveBefore = latestLive;
    const previous = tail;
    const gate = superseded;
    const waiting = active > 0;
    active += 1;
    const job = (async (): Promise<Outcome> => {
      try {
        if (waiting) {
          await Promise.race([previous, gate]);
          if (liveBefore !== latestLive) return { kind: 'skipped' };
        }
        const result = await send(command);
        const live = latestLive;
        if (applied(result) && delaysOutput(command) && live && live !== liveBefore) {
          const liveResult = await live.result.catch(() => undefined);
          if (live === latestLive && liveResult && applied(liveResult) && result.status.sequence > liveResult.status.sequence) {
            const repaired = await send(live.command);
            return { kind: 'done', result: repaired.success && !result.success ? { ...result, status: repaired.status } : repaired };
          }
        }
        return { kind: 'done', result };
      } finally { active -= 1; }
    })();
    tail = Promise.all([settle(previous), settle(job)]);
    return job;
  }
  return { run, get pending() { return active; } };
}
