import { useCallback, useEffect, useRef, useState } from 'react';
import { api, isDesktop, statusEvents } from './api';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { parseCommandResult } from './validation';
import { createCommandScheduler } from './commandScheduler';
import { acceptsStatus, commandProblem, describeError, hotkeyBinding, hotkeyCommand, joinProblems, mergeProblem, nativeProblems, nextBackoff, routesNeedRefresh, shouldHandleHotkey } from './engineLogic';
import type { Problem } from './engineLogic';
import type { Command, Preferences, RouteConfig, Status } from './types';
/**
 * `interceptHotkey`: browser shortcuts (dock / browser; the desktop registers them natively)
 * go through it first; returning true means it handled the command (e.g. Cut and Panic are
 * only armed, and need a second press).
 */
export function useEngine({ interceptHotkey }: { interceptHotkey?: (command: Omit<Command, 'id'>) => boolean } = {}) {
  const intercept = useRef(interceptHotkey);
  useEffect(() => { intercept.current = interceptHotkey; });
  const [status, setStatus] = useState<Status | null>(null);
  const [preferences, setPreferences] = useState<Preferences | null>(null);
  const [routes, setRoutes] = useState<RouteConfig[]>([]);
  // Configuration revision the route list was read at (F3); null for older engines.
  const [routesRevision, setRoutesRevision] = useState<string | null>(null);
  const [error, setError] = useState<Problem | null>(null);
  const [transportError, setTransportError] = useState<Problem | null>(null);
  const [nativeError, setNativeError] = useState<Problem | null>(null);
  const [busy, setBusy] = useState(false);
  // When the last engine status was accepted (Help › Status: "last update N s ago").
  const [updatedAt, setUpdatedAt] = useState<number | null>(null);
  const acceptedStatus = useRef<Status | null>(null);
  const mounted = useRef(false);
  const lifecycle = useRef(0);
  const refreshId = useRef(0);
  const refreshController = useRef<AbortController | null>(null);
  const routeController = useRef<AbortController | null>(null);
  const routesRequest = useRef(0);
  const offline = useRef(false);
  const batchProblem = useRef<Problem | null>(null);
  const scheduler = useRef(createCommandScheduler(command => api.command(command)));
  // Status (`instance:sequence`) the route list was last reloaded for (F3); null asks again.
  const lastRouteCheck = useRef<string | null>(null);
  // AGY-I18: bumped after a failed route read so the check runs again without a new status.
  const [routeRetry, setRouteRetry] = useState(0);
  const reloadRoutes = useCallback(async () => {
    // AGY-I18: a newer reload supersedes the one in flight instead of being dropped.
    routeController.current?.abort();
    const controller = new AbortController();
    routeController.current = controller;
    const request = ++routesRequest.current;
    const epoch = lifecycle.current;
    try {
      const next = await api.routeList(controller.signal);
      if (mounted.current && lifecycle.current === epoch && request === routesRequest.current) { setRoutes(next.routes); setRoutesRevision(next.revision); }
    } catch (cause) {
      if (!controller.signal.aborted) {
        console.warn('Open-Delay: route list refresh failed', cause);
        lastRouteCheck.current = null;
        setTimeout(() => { if (mounted.current && lifecycle.current === epoch) setRouteRetry(value => value + 1); }, 2000);
      }
    } finally {
      if (routeController.current === controller) routeController.current = null;
    }
  }, []);
  const applyStatus = useCallback((next: Status) => {
    const old = acceptedStatus.current;
    if (!acceptsStatus(old, next, offline.current)) return;
    const snapshot = offline.current ? next : { ...next, version: next.version ?? old?.version, endpoints: next.endpoints ?? old?.endpoints };
    acceptedStatus.current = snapshot;
    setStatus(snapshot);
    setUpdatedAt(Date.now());
    setPreferences(old => JSON.stringify(old) === JSON.stringify(next.preferences) ? old : next.preferences);
    setTransportError(null);
    // Routes are only loaded by refresh(): reload them once the engine is reachable again.
    if (offline.current) { offline.current = false; void reloadRoutes(); }
  }, [reloadRoutes]);
  const refresh = useCallback(async () => {
    const epoch = lifecycle.current;
    const requestId = ++refreshId.current;
    const routeRequest = ++routesRequest.current;
    refreshController.current?.abort();
    const controller = new AbortController(); refreshController.current = controller;
    try {
      const [nextStatus, nextRoutes] = await Promise.all([api.status(controller.signal), api.routeList(controller.signal)]);
      if (!mounted.current || controller.signal.aborted || lifecycle.current !== epoch || requestId !== refreshId.current) return;
      if (routeRequest === routesRequest.current) { setRoutes(nextRoutes.routes); setRoutesRevision(nextRoutes.revision); }
      applyStatus(nextStatus);
    } catch (cause) {
      if (!controller.signal.aborted) throw cause;
    }
  }, [applyStatus]);
  const reconnect = useCallback(async () => {
    lifecycle.current += 1;
    acceptedStatus.current = null;
    lastRouteCheck.current = null;
    setStatus(null);
    await refresh();
  }, [refresh]);
  useEffect(() => {
    mounted.current = true;
    lifecycle.current += 1;
    const abort = new AbortController();
    let pollTimer: ReturnType<typeof setTimeout> | undefined;
    let streamTimer: ReturnType<typeof setTimeout> | undefined;
    let stopped = false;
    let streaming = false;
    let polling = false;
    let streamInterrupted = false;
    let attempt = 0;
    async function poll() {
      polling = true;
      const epoch = lifecycle.current;
      const previous = acceptedStatus.current;
      try {
        const next = await api.status(abort.signal);
        if (!stopped && epoch === lifecycle.current) applyStatus(next);
      } catch (cause) {
        if (!stopped && epoch === lifecycle.current && previous === acceptedStatus.current) {
          setStatus(null); offline.current = true; setTransportError(describeError(cause));
        }
      }
      polling = false;
      if (!stopped && !streaming) pollTimer = setTimeout(() => void poll(), document.hidden ? 5000 : 1000);
    }
    function connectStream() {
      if (stopped) return;
      void statusEvents(abort.signal, next => {
        if (stopped) return;
        streaming = true;
        attempt = 0;
        clearTimeout(pollTimer);
        applyStatus(next);
        if (streamInterrupted) { streamInterrupted = false; void reloadRoutes(); }
      }).catch(cause => {
        if (stopped) return;
        // Keep the cause (S11) and fall back to polling while the stream reconnects with backoff.
        console.warn('Open-Delay: status event stream interrupted; polling until it reconnects', cause);
        streaming = false;
        streamInterrupted = true;
        if (!polling) { clearTimeout(pollTimer); void poll(); }
        streamTimer = setTimeout(connectStream, nextBackoff(attempt++));
      });
    }
    void refresh().catch(cause => { if (!stopped && !acceptedStatus.current) { offline.current = true; setTransportError(describeError(cause)); } });
    connectStream();
    return () => {
      stopped = true;
      mounted.current = false;
      lifecycle.current += 1;
      refreshController.current?.abort();
      routeController.current?.abort();
      routeController.current = null;
      abort.abort();
      clearTimeout(pollTimer);
      clearTimeout(streamTimer);
    };
  }, [refresh, applyStatus, reloadRoutes]);
  useEffect(() => {
    // A route saved or removed elsewhere (desktop, another dock) changes the engine status first.
    // AGY-I18: keyed on the instance too: a restarted engine counts its sequence again.
    const check = status ? `${status.instance_id ?? ''}:${status.sequence}` : null;
    if (!status || check === lastRouteCheck.current || !routesNeedRefresh(status, routes, routesRevision)) return;
    lastRouteCheck.current = check;
    void reloadRoutes();
  }, [status, routes, routesRevision, reloadRoutes, routeRetry]);
  useEffect(() => {
    if (!isDesktop()) return;
    let stopped = false;
    const remove: (() => void)[] = [];
    let nativeRevision = 0;
    const desktopState = (value: unknown) => {
      // Coded diagnostics are translated (U-I4); older desktop builds still send plain text.
      const problem = joinProblems(nativeProblems(value));
      if (!stopped) setNativeError(problem);
    };
    async function attach() {
      const statusRemove = await listen<unknown>('desktop-status', event => { nativeRevision++; try { desktopState(event.payload); } catch (cause) { if (!stopped) setNativeError(describeError(cause)); } });
      if (stopped) { statusRemove(); return; } remove.push(statusRemove);
      const commandRemove = await listen<unknown>('command-result', event => {
        if (stopped) return;
        try {
          const result = parseCommandResult(event.payload);
          if (!offline.current) applyStatus(result.status);
          const refused = commandProblem(result);
          if (refused) setError(refused);
        } catch (cause) { setError(describeError(cause)); }
      });
      if (stopped) { commandRemove(); return; } remove.push(commandRemove);
      const revision = nativeRevision;
      const initial = await invoke('desktop_status');
      if (!stopped && revision === nativeRevision) desktopState(initial);
    }
    void attach().catch(cause => { if (!stopped) setNativeError(describeError(cause)); });
    return () => { stopped = true; remove.forEach(unlisten => unlisten()); };
  }, [applyStatus]);
  const run = useCallback(async (command: Omit<Command, 'id'>) => {
    // Commands overlapping in time form a batch: its most serious failure stays visible.
    if (scheduler.current.pending === 0) batchProblem.current = null;
    const epoch = lifecycle.current;
    setBusy(true);
    let failure: Problem | null = null;
    try {
      const outcome = await scheduler.current.run(command);
      if (outcome.kind === 'done') {
        if (mounted.current && epoch === lifecycle.current && !offline.current) applyStatus(outcome.result.status);
        failure = commandProblem(outcome.result);
      }
    } catch (cause) {
      failure = describeError(cause, { command: true });
      // The outcome is unknown: show what the engine actually did right away.
      if (mounted.current && epoch === lifecycle.current) {
        void api.status().then(next => { if (mounted.current && epoch === lifecycle.current) applyStatus(next); }).catch(() => undefined);
      }
    } finally {
      batchProblem.current = mergeProblem(batchProblem.current, failure);
      if (mounted.current) {
        const idle = scheduler.current.pending === 0;
        setBusy(!idle);
        if (failure || idle) setError(batchProblem.current);
      }
    }
  }, [applyStatus]);
  useEffect(() => {
    if (isDesktop() || !preferences) return;
    const keydown = (event: KeyboardEvent) => {
      if (!shouldHandleHotkey(event)) return;
      const command = hotkeyCommand(hotkeyBinding(event), preferences);
      if (command) { event.preventDefault(); if (!intercept.current?.(command)) void run(command); }
    };
    document.addEventListener('keydown', keydown);
    return () => document.removeEventListener('keydown', keydown);
  }, [preferences, run]);
  return { status, preferences, routes, error: mergeProblem(mergeProblem(nativeError, transportError), error), transportError, busy, updatedAt, run, refresh, reconnect, setError };
}
