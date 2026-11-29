/**
 * A signal that aborts after `ms`, or as soon as `signal` aborts. Built by hand because
 * `AbortSignal.any` (Chromium 116) and `AbortSignal.timeout` (Chromium 103) are missing from
 * the older CEF builds of OBS that load the dock and the overlay. The timer is cleared once
 * either side aborts.
 */
export function timeoutSignal(ms: number, signal?: AbortSignal): AbortSignal {
  const controller = new AbortController();
  const abort = (reason: unknown) => { clearTimeout(timer); signal?.removeEventListener('abort', follow); if (!controller.signal.aborted) controller.abort(reason); };
  const follow = () => abort(signal?.reason);
  const timer = setTimeout(() => abort(new DOMException('The operation timed out.', 'TimeoutError')), ms);
  if (signal?.aborted) follow();
  else signal?.addEventListener('abort', follow, { once: true });
  return controller.signal;
}
